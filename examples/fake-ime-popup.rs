//! IME popup position tracking regression client.
//!
//! Opens two independent Wayland connections in one process:
//! - an application connection creating an XDG toplevel and a text-input-v3
//!   object, enabling text input and committing a cursor rectangle;
//! - an input-method connection creating a `zwp_input_popup_surface_v2` popup
//!   surface and recording the compositor's `text_input_rectangle` events.
//!
//! A control file (JSON `{id, command, ...}`) drives cursor moves,
//! text-input disable and popup destruction. The combined state is written to
//! `FAKE_IME_POPUP_STATE` for E2E assertions.

use std::{
    fs::{self, File},
    io::{Seek, SeekFrom, Write},
    os::fd::{AsFd, AsRawFd, FromRawFd},
    path::PathBuf,
    time::{Duration, Instant},
};

use wayland_client::{
    delegate_noop,
    protocol::{wl_buffer, wl_compositor, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface},
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::{
    wp::text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3,
        zwp_text_input_v3::ZwpTextInputV3,
    },
    xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
    zwp_input_popup_surface_v2::{self, ZwpInputPopupSurfaceV2},
};

const DEFAULT_STATE_PATH: &str = "/tmp/fake-ime-popup.state";
const APP_WIDTH: u32 = 400;
const APP_HEIGHT: u32 = 300;
const POPUP_WIDTH: u32 = 120;
const POPUP_HEIGHT: u32 = 40;

struct KeepAlive {
    _file: File,
    _pool: wl_shm_pool::WlShmPool,
    _buffer: wl_buffer::WlBuffer,
}

fn create_shm_buffer<D>(
    shm: &wl_shm::WlShm,
    width: u32,
    height: u32,
    qh: &QueueHandle<D>,
) -> Option<(File, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer)>
where
    D: Dispatch<wl_shm::WlShm, ()>
        + Dispatch<wl_shm_pool::WlShmPool, ()>
        + Dispatch<wl_buffer::WlBuffer, ()>
        + 'static,
{
    let width = width.max(1) as usize;
    let height = height.max(1) as usize;
    let stride = width * 4;
    let size = stride * height;
    let fd = unsafe { libc::memfd_create(c"misty-fake-ime-popup".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.set_len(size as u64).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    file.write_all(&vec![0x60_u8; size]).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride as i32,
        wl_shm::Format::Xrgb8888,
        qh,
        (),
    );
    Some((file, pool, buffer))
}

type QueueHandleApp = QueueHandle<AppState>;
type QueueHandleIme = QueueHandle<ImeState>;

struct AppState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    _toplevel: Option<xdg_toplevel::XdgToplevel>,
    text_input: Option<ZwpTextInputV3>,
    keepalive: Option<KeepAlive>,
    configured: bool,
    committed: bool,
    entered: bool,
    leave_count: u32,
    cursor_rect: Option<[i32; 4]>,
    rect_history: Vec<[i32; 4]>,
    disabled: bool,
    control_path: Option<PathBuf>,
    control_id: Option<u64>,
    error: Option<String>,
}

impl AppState {
    fn new() -> Self {
        Self {
            compositor: None,
            shm: None,
            seat: None,
            wm_base: None,
            text_input_manager: None,
            surface: None,
            xdg_surface: None,
            _toplevel: None,
            text_input: None,
            keepalive: None,
            configured: false,
            committed: false,
            entered: false,
            leave_count: 0,
            cursor_rect: None,
            rect_history: Vec::new(),
            disabled: false,
            control_path: std::env::var_os("FAKE_IME_POPUP_APP_CONTROL").map(PathBuf::from),
            control_id: None,
            error: None,
        }
    }

    fn try_create_root(&mut self, qh: &QueueHandleApp) {
        if self.surface.is_some() {
            return;
        }
        let (Some(compositor), Some(wm_base)) = (self.compositor.as_ref(), self.wm_base.as_ref())
        else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, qh, ());
        let toplevel = xdg_surface.get_toplevel(qh, ());
        toplevel.set_title("fake-ime-popup-app".to_string());
        toplevel.set_app_id("misty.fake.ime-popup.app".to_string());
        surface.commit();
        self.surface = Some(surface);
        self.xdg_surface = Some(xdg_surface);
        self._toplevel = Some(toplevel);
    }

    fn try_create_text_input(&mut self, qh: &QueueHandleApp) {
        if self.text_input.is_some() {
            return;
        }
        let (Some(manager), Some(seat)) = (self.text_input_manager.as_ref(), self.seat.as_ref())
        else {
            return;
        };
        let text_input = manager.get_text_input(seat, qh, ());
        self.text_input = Some(text_input);
    }

    fn commit_window(&mut self, qh: &QueueHandleApp) {
        if self.configured {
            return;
        }
        let (Some(surface), Some(shm)) = (self.surface.as_ref(), self.shm.as_ref()) else {
            return;
        };
        let Some((file, pool, buffer)) = create_shm_buffer(shm, APP_WIDTH, APP_HEIGHT, qh) else {
            self.error = Some("failed to create app buffer".to_string());
            return;
        };
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, APP_WIDTH as i32, APP_HEIGHT as i32);
        surface.commit();
        self.keepalive = Some(KeepAlive {
            _file: file,
            _pool: pool,
            _buffer: buffer,
        });
        self.configured = true;
    }

    fn enable_with_rect(&mut self, rect: [i32; 4]) {
        let Some(text_input) = self.text_input.as_ref() else {
            return;
        };
        text_input.enable();
        text_input.set_surrounding_text("hello".to_string(), 5, 5);
        text_input.set_cursor_rectangle(rect[0], rect[1], rect[2], rect[3]);
        text_input.commit();
        self.committed = true;
        self.cursor_rect = Some(rect);
        self.rect_history.push(rect);
    }

    fn move_cursor(&mut self, rect: [i32; 4]) {
        let Some(text_input) = self.text_input.as_ref() else {
            return;
        };
        text_input.set_cursor_rectangle(rect[0], rect[1], rect[2], rect[3]);
        text_input.commit();
        self.cursor_rect = Some(rect);
        self.rect_history.push(rect);
    }

    fn disable(&mut self) {
        if let Some(text_input) = self.text_input.as_ref() {
            text_input.disable();
            text_input.commit();
            self.disabled = true;
        }
    }

    fn process_control(&mut self) {
        let Some(path) = self.control_path.as_ref() else {
            return;
        };
        let Ok(contents) = fs::read_to_string(path) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&contents) else {
            return;
        };
        let Some(id) = value.get("id").and_then(serde_json::Value::as_u64) else {
            return;
        };
        if self.control_id.is_some_and(|last| id <= last) {
            return;
        }
        self.control_id = Some(id);
        match value
            .get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
        {
            "move" => {
                let rect = [
                    value
                        .get("x")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(80) as i32,
                    value
                        .get("y")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(40) as i32,
                    value
                        .get("width")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(2) as i32,
                    value
                        .get("height")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(20) as i32,
                ];
                self.move_cursor(rect);
            }
            "disable" => self.disable(),
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for AppState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleApp,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "wl_shm" => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                }
                "zwp_text_input_manager_v3" => {
                    state.text_input_manager = Some(registry.bind::<ZwpTextInputManagerV3, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                _ => return,
            }
            state.try_create_root(qh);
            state.try_create_text_input(qh);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for AppState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleApp,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for AppState {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleApp,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.commit_window(qh);
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleApp,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                state.entered = true;
                if !state.committed && !state.disabled {
                    state.enable_with_rect([24, 14, 2, 18]);
                }
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                state.leave_count = state.leave_count.saturating_add(1);
            }
            _ => {}
        }
    }
}

struct ImeState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    manager: Option<ZwpInputMethodManagerV2>,
    im: Option<ZwpInputMethodV2>,
    surface: Option<wl_surface::WlSurface>,
    popup: Option<ZwpInputPopupSurfaceV2>,
    keepalive: Option<KeepAlive>,
    popup_created: bool,
    popup_destroyed: bool,
    active: bool,
    activate_count: u32,
    deactivate_count: u32,
    done_count: u32,
    rect_events: Vec<[i32; 4]>,
    control_path: Option<PathBuf>,
    control_id: Option<u64>,
    error: Option<String>,
}

impl ImeState {
    fn new() -> Self {
        Self {
            compositor: None,
            shm: None,
            seat: None,
            manager: None,
            im: None,
            surface: None,
            popup: None,
            keepalive: None,
            popup_created: false,
            popup_destroyed: false,
            active: false,
            activate_count: 0,
            deactivate_count: 0,
            done_count: 0,
            rect_events: Vec::new(),
            control_path: std::env::var_os("FAKE_IME_POPUP_IME_CONTROL").map(PathBuf::from),
            control_id: None,
            error: None,
        }
    }

    fn try_create_im(&mut self, qh: &QueueHandleIme) {
        if self.im.is_some() {
            return;
        }
        let (Some(manager), Some(seat)) = (self.manager.as_ref(), self.seat.as_ref()) else {
            return;
        };
        let im = manager.get_input_method(seat, qh, ());
        self.im = Some(im);
        self.try_create_popup(qh);
    }

    fn try_create_popup(&mut self, qh: &QueueHandleIme) {
        if self.popup.is_some() || self.popup_destroyed {
            return;
        }
        let (Some(im), Some(compositor), Some(shm)) = (
            self.im.as_ref(),
            self.compositor.as_ref(),
            self.shm.as_ref(),
        ) else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let popup = im.get_input_popup_surface(&surface, qh, ());
        let Some((file, pool, buffer)) = create_shm_buffer(shm, POPUP_WIDTH, POPUP_HEIGHT, qh)
        else {
            self.error = Some("failed to create popup buffer".to_string());
            return;
        };
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, POPUP_WIDTH as i32, POPUP_HEIGHT as i32);
        surface.commit();
        self.surface = Some(surface);
        self.popup = Some(popup);
        self.keepalive = Some(KeepAlive {
            _file: file,
            _pool: pool,
            _buffer: buffer,
        });
        self.popup_created = true;
    }

    fn destroy_popup(&mut self) {
        if let Some(popup) = self.popup.take() {
            popup.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.keepalive = None;
        self.popup_destroyed = true;
    }

    fn process_control(&mut self) {
        let Some(path) = self.control_path.as_ref() else {
            return;
        };
        let Ok(contents) = fs::read_to_string(path) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&contents) else {
            return;
        };
        let Some(id) = value.get("id").and_then(serde_json::Value::as_u64) else {
            return;
        };
        if self.control_id.is_some_and(|last| id <= last) {
            return;
        }
        self.control_id = Some(id);
        if value
            .get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            == "destroy-popup"
        {
            self.destroy_popup();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ImeState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleIme,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "wl_shm" => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ()));
                }
                "zwp_input_method_manager_v2" => {
                    state.manager = Some(registry.bind::<ZwpInputMethodManagerV2, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                _ => return,
            }
            state.try_create_im(qh);
        }
    }
}

impl Dispatch<ZwpInputMethodManagerV2, ()> for ImeState {
    fn event(
        _: &mut Self,
        _: &ZwpInputMethodManagerV2,
        _: <ZwpInputMethodManagerV2 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleIme,
    ) {
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for ImeState {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleIme,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => {
                state.active = true;
                state.activate_count = state.activate_count.saturating_add(1);
            }
            zwp_input_method_v2::Event::Deactivate => {
                state.active = false;
                state.deactivate_count = state.deactivate_count.saturating_add(1);
            }
            zwp_input_method_v2::Event::Done => {
                state.done_count = state.done_count.saturating_add(1);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for ImeState {
    fn event(
        state: &mut Self,
        _: &ZwpInputPopupSurfaceV2,
        event: zwp_input_popup_surface_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleIme,
    ) {
        if let zwp_input_popup_surface_v2::Event::TextInputRectangle {
            x,
            y,
            width,
            height,
        } = event
        {
            state.rect_events.push([x, y, width, height]);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleApp,
    ) {
        if let wl_seat::Event::Capabilities { .. } = event {
            state.try_create_text_input(qh);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ImeState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleIme,
    ) {
    }
}

delegate_noop!(AppState: ignore wl_compositor::WlCompositor);
delegate_noop!(AppState: ignore wl_shm::WlShm);
delegate_noop!(AppState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(AppState: ignore wl_buffer::WlBuffer);
delegate_noop!(AppState: ignore wl_surface::WlSurface);
delegate_noop!(AppState: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(AppState: ignore ZwpTextInputManagerV3);

delegate_noop!(ImeState: ignore wl_compositor::WlCompositor);
delegate_noop!(ImeState: ignore wl_shm::WlShm);
delegate_noop!(ImeState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(ImeState: ignore wl_buffer::WlBuffer);
delegate_noop!(ImeState: ignore wl_surface::WlSurface);

fn write_state(app: &AppState, ime: &ImeState) {
    let path = std::env::var("FAKE_IME_POPUP_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_STATE_PATH));
    let ready = app.configured && app.entered && app.committed && ime.popup_created;
    let value = serde_json::json!({
        "ready": ready,
        "configured": app.configured,
        "entered": app.entered,
        "committed": app.committed,
        "leaveCount": app.leave_count,
        "cursorRect": app.cursor_rect,
        "rectHistory": app.rect_history,
        "disabled": app.disabled,
        "popupCreated": ime.popup_created,
        "popupDestroyed": ime.popup_destroyed,
        "popupRectEvents": ime.rect_events,
        "imeActive": ime.active,
        "activateCount": ime.activate_count,
        "deactivateCount": ime.deactivate_count,
        "doneCount": ime.done_count,
        "appError": app.error,
        "imeError": ime.error,
    });
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

fn main() {
    let app_conn = Connection::connect_to_env().expect("connect app to compositor");
    let ime_conn = Connection::connect_to_env().expect("connect ime to compositor");
    let mut app_queue = app_conn.new_event_queue::<AppState>();
    let app_qh = app_queue.handle();
    let mut ime_queue = ime_conn.new_event_queue::<ImeState>();
    let ime_qh = ime_queue.handle();
    app_conn.display().get_registry(&app_qh, ());
    ime_conn.display().get_registry(&ime_qh, ());
    let mut app = AppState::new();
    let mut ime = ImeState::new();

    if let Err(error) = app_queue.roundtrip(&mut app) {
        app.error = Some(format!("app registry roundtrip failed: {error}"));
    }
    if let Err(error) = ime_queue.roundtrip(&mut ime) {
        ime.error = Some(format!("ime registry roundtrip failed: {error}"));
    }
    app.try_create_root(&app_qh);
    app.try_create_text_input(&app_qh);
    ime.try_create_im(&ime_qh);
    write_state(&app, &ime);

    let timeout = std::env::var("FAKE_IME_POPUP_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(30);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let app_fd = app_queue.as_fd().as_raw_fd();
    let ime_fd = ime_queue.as_fd().as_raw_fd();
    while Instant::now() < deadline {
        let mut fds = [
            libc::pollfd {
                fd: app_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: ime_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: fds points to two valid pollfd entries for the call duration.
        unsafe { libc::poll(fds.as_mut_ptr(), 2, 20) };
        if fds[0].revents & libc::POLLIN != 0 {
            if let Err(error) = app_queue.blocking_dispatch(&mut app) {
                app.error = Some(format!("app dispatch failed: {error}"));
                break;
            }
        } else {
            let _ = app_queue.dispatch_pending(&mut app);
        }
        if fds[1].revents & libc::POLLIN != 0 {
            if let Err(error) = ime_queue.blocking_dispatch(&mut ime) {
                ime.error = Some(format!("ime dispatch failed: {error}"));
                break;
            }
        } else {
            let _ = ime_queue.dispatch_pending(&mut ime);
        }
        app.process_control();
        ime.process_control();
        let _ = app_conn.flush();
        let _ = ime_conn.flush();
        write_state(&app, &ime);
    }
    write_state(&app, &ime);
}
