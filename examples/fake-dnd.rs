//! Client DnD protocol regression client.
//!
//! Opens two Wayland connections:
//! - source: maps a toplevel, waits for a pointer button press, then starts a
//!   client-initiated drag with `wl_data_device.start_drag` using the button
//!   serial (the implicit click grab);
//! - target: maps a second toplevel and accepts the drag offer.
//!
//! The combined state JSON records drag start, offer enter/accept/actions,
//! drop and source finish/cancel events.

use std::{
    fs::{self, File},
    io::{Seek, SeekFrom, Write},
    os::fd::{AsFd, AsRawFd, FromRawFd},
    path::PathBuf,
    time::{Duration, Instant},
};

use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor,
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager, wl_data_offer, wl_data_source, wl_pointer, wl_registry, wl_seat,
        wl_shm, wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

const APP_WIDTH: u32 = 400;
const APP_HEIGHT: u32 = 300;
const MIME: &str = "text/plain;charset=utf-8";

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
    let fd = unsafe { libc::memfd_create(c"misty-fake-dnd".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.set_len(size as u64).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    file.write_all(&vec![0x50_u8; size]).ok()?;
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

type QueueHandleSource = QueueHandle<SourceState>;
type QueueHandleTarget = QueueHandle<TargetState>;

struct SourceState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    data_device_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    pointer: Option<wl_pointer::WlPointer>,
    data_device: Option<wl_data_device::WlDataDevice>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    _toplevel: Option<xdg_toplevel::XdgToplevel>,
    data_source: Option<wl_data_source::WlDataSource>,
    keepalive: Option<KeepAlive>,
    configured: bool,
    button_press_count: u32,
    last_button_serial: Option<u32>,
    drag_started: bool,
    cancelled_count: u32,
    drop_performed_count: u32,
    finished_count: u32,
    last_action: Option<String>,
    error: Option<String>,
}

impl SourceState {
    fn new() -> Self {
        Self {
            compositor: None,
            shm: None,
            seat: None,
            wm_base: None,
            data_device_manager: None,
            pointer: None,
            data_device: None,
            surface: None,
            xdg_surface: None,
            _toplevel: None,
            data_source: None,
            keepalive: None,
            configured: false,
            button_press_count: 0,
            last_button_serial: None,
            drag_started: false,
            cancelled_count: 0,
            drop_performed_count: 0,
            finished_count: 0,
            last_action: None,
            error: None,
        }
    }

    fn try_create(&mut self, qh: &QueueHandleSource) {
        if self.surface.is_none() {
            if let (Some(compositor), Some(wm_base)) =
                (self.compositor.as_ref(), self.wm_base.as_ref())
            {
                let surface = compositor.create_surface(qh, ());
                let xdg_surface = wm_base.get_xdg_surface(&surface, qh, ());
                let toplevel = xdg_surface.get_toplevel(qh, ());
                toplevel.set_title("fake-dnd-source".to_string());
                toplevel.set_app_id("misty.fake.dnd.source".to_string());
                surface.commit();
                self.surface = Some(surface);
                self.xdg_surface = Some(xdg_surface);
                self._toplevel = Some(toplevel);
            }
        }
        if self.pointer.is_none() {
            if let Some(seat) = self.seat.as_ref() {
                self.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
        if self.data_device.is_none() {
            if let (Some(manager), Some(seat)) =
                (self.data_device_manager.as_ref(), self.seat.as_ref())
            {
                self.data_device = Some(manager.get_data_device(seat, qh, ()));
            }
        }
    }

    fn commit_window(&mut self, qh: &QueueHandleSource) {
        if self.configured {
            return;
        }
        let (Some(surface), Some(shm)) = (self.surface.as_ref(), self.shm.as_ref()) else {
            return;
        };
        let Some((file, pool, buffer)) = create_shm_buffer(shm, APP_WIDTH, APP_HEIGHT, qh) else {
            self.error = Some("failed to create source buffer".to_string());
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

    fn start_drag(&mut self, qh: &QueueHandleSource, serial: u32) {
        if self.drag_started {
            return;
        }
        let Some(manager) = self.data_device_manager.as_ref() else {
            return;
        };
        let source = manager.create_data_source(qh, ());
        source.offer(MIME.to_string());
        source.set_actions(wl_data_device_manager::DndAction::Copy);
        let (Some(data_device), Some(surface)) = (self.data_device.as_ref(), self.surface.as_ref())
        else {
            return;
        };
        data_device.start_drag(Some(&source), surface, None, serial);
        self.data_source = Some(source);
        self.drag_started = true;
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for SourceState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleSource,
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
                "wl_data_device_manager" => {
                    state.data_device_manager = Some(
                        registry.bind::<wl_data_device_manager::WlDataDeviceManager, _, _>(
                            name,
                            version.min(3),
                            qh,
                            (),
                        ),
                    );
                }
                _ => return,
            }
            state.try_create(qh);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for SourceState {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleSource,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Pointer) {
                state.try_create(qh);
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for SourceState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleSource,
    ) {
        if let wl_pointer::Event::Button {
            button,
            state: WEnum::Value(button_state),
            serial,
            ..
        } = event
        {
            if button == 272 && button_state == wl_pointer::ButtonState::Pressed {
                state.button_press_count = state.button_press_count.saturating_add(1);
                state.last_button_serial = Some(serial);
                state.start_drag(qh, serial);
            }
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for SourceState {
    fn event(
        state: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleSource,
    ) {
        match event {
            wl_data_source::Event::Cancelled => {
                state.cancelled_count = state.cancelled_count.saturating_add(1);
            }
            wl_data_source::Event::DndDropPerformed => {
                state.drop_performed_count = state.drop_performed_count.saturating_add(1);
            }
            wl_data_source::Event::DndFinished => {
                state.finished_count = state.finished_count.saturating_add(1);
            }
            wl_data_source::Event::Action { dnd_action } => {
                state.last_action = Some(debug_action(dnd_action));
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for SourceState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleSource,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for SourceState {
    fn event(
        _: &mut Self,
        _: &wl_data_device::WlDataDevice,
        _: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleSource,
    ) {
    }

    wayland_client::event_created_child!(SourceState, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<xdg_surface::XdgSurface, ()> for SourceState {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleSource,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.commit_window(qh);
        }
    }
}

struct TargetState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    data_device_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    data_device: Option<wl_data_device::WlDataDevice>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    _toplevel: Option<xdg_toplevel::XdgToplevel>,
    offer: Option<wl_data_offer::WlDataOffer>,
    keepalive: Option<KeepAlive>,
    configured: bool,
    enter_count: u32,
    motion_count: u32,
    drop_count: u32,
    leave_count: u32,
    accepted_mime: Option<String>,
    last_action: Option<String>,
    finish_requested: bool,
    finished: bool,
    error: Option<String>,
}

impl TargetState {
    fn new() -> Self {
        Self {
            compositor: None,
            shm: None,
            seat: None,
            wm_base: None,
            data_device_manager: None,
            data_device: None,
            surface: None,
            xdg_surface: None,
            _toplevel: None,
            offer: None,
            keepalive: None,
            configured: false,
            enter_count: 0,
            motion_count: 0,
            drop_count: 0,
            leave_count: 0,
            accepted_mime: None,
            last_action: None,
            finish_requested: false,
            finished: false,
            error: None,
        }
    }

    fn try_create(&mut self, qh: &QueueHandleTarget) {
        if self.surface.is_none() {
            if let (Some(compositor), Some(wm_base)) =
                (self.compositor.as_ref(), self.wm_base.as_ref())
            {
                let surface = compositor.create_surface(qh, ());
                let xdg_surface = wm_base.get_xdg_surface(&surface, qh, ());
                let toplevel = xdg_surface.get_toplevel(qh, ());
                toplevel.set_title("fake-dnd-target".to_string());
                toplevel.set_app_id("misty.fake.dnd.target".to_string());
                surface.commit();
                self.surface = Some(surface);
                self.xdg_surface = Some(xdg_surface);
                self._toplevel = Some(toplevel);
            }
        }
        if self.data_device.is_none() {
            if let (Some(manager), Some(seat)) =
                (self.data_device_manager.as_ref(), self.seat.as_ref())
            {
                self.data_device = Some(manager.get_data_device(seat, qh, ()));
            }
        }
    }

    fn commit_window(&mut self, qh: &QueueHandleTarget) {
        if self.configured {
            return;
        }
        let (Some(surface), Some(shm)) = (self.surface.as_ref(), self.shm.as_ref()) else {
            return;
        };
        let Some((file, pool, buffer)) = create_shm_buffer(shm, APP_WIDTH, APP_HEIGHT, qh) else {
            self.error = Some("failed to create target buffer".to_string());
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
}

impl Dispatch<wl_registry::WlRegistry, ()> for TargetState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleTarget,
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
                "wl_data_device_manager" => {
                    state.data_device_manager = Some(
                        registry.bind::<wl_data_device_manager::WlDataDeviceManager, _, _>(
                            name,
                            version.min(3),
                            qh,
                            (),
                        ),
                    );
                }
                _ => return,
            }
            state.try_create(qh);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for TargetState {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleTarget,
    ) {
        state.try_create(qh);
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for TargetState {
    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleTarget,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                state.offer = Some(id);
            }
            wl_data_device::Event::Enter {
                serial,
                surface: _,
                x: _,
                y: _,
                id,
            } => {
                state.enter_count = state.enter_count.saturating_add(1);
                if let Some(offer) = id.as_ref().or(state.offer.as_ref()) {
                    offer.accept(serial, Some(MIME.to_string()));
                    offer.set_actions(
                        wl_data_device_manager::DndAction::Copy,
                        wl_data_device_manager::DndAction::Copy,
                    );
                    state.accepted_mime = Some(MIME.to_string());
                }
            }
            wl_data_device::Event::Motion { .. } => {
                state.motion_count = state.motion_count.saturating_add(1);
            }
            wl_data_device::Event::Leave => {
                state.leave_count = state.leave_count.saturating_add(1);
            }
            wl_data_device::Event::Drop => {
                state.drop_count = state.drop_count.saturating_add(1);
                let action_ready = state
                    .last_action
                    .as_deref()
                    .is_some_and(|action| action != "none" && !action.is_empty());
                if state.accepted_mime.is_some() && action_ready && !state.finish_requested {
                    if let Some(offer) = state.offer.as_ref() {
                        offer.finish();
                        state.finish_requested = true;
                        state.finished = true;
                    }
                }
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(TargetState, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for TargetState {
    fn event(
        state: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleTarget,
    ) {
        match event {
            wl_data_offer::Event::Action { dnd_action } => {
                state.last_action = Some(debug_action(dnd_action));
                if state.drop_count > 0 && !state.finish_requested {
                    offer.finish();
                    state.finish_requested = true;
                    state.finished = true;
                }
            }
            wl_data_offer::Event::SourceActions { .. } | wl_data_offer::Event::Offer { .. } => {}
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for TargetState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandleTarget,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for TargetState {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandleTarget,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.commit_window(qh);
        }
    }
}

fn debug_action(action: WEnum<wl_data_device_manager::DndAction>) -> String {
    match action {
        WEnum::Value(value) => format!("{value:?}").to_ascii_lowercase(),
        WEnum::Unknown(value) => format!("unknown:{value}"),
    }
}

delegate_noop!(SourceState: ignore wl_compositor::WlCompositor);
delegate_noop!(SourceState: ignore wl_shm::WlShm);
delegate_noop!(SourceState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(SourceState: ignore wl_buffer::WlBuffer);
delegate_noop!(SourceState: ignore wl_surface::WlSurface);
delegate_noop!(SourceState: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(SourceState: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(SourceState: ignore wl_data_offer::WlDataOffer);

delegate_noop!(TargetState: ignore wl_compositor::WlCompositor);
delegate_noop!(TargetState: ignore wl_shm::WlShm);
delegate_noop!(TargetState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(TargetState: ignore wl_buffer::WlBuffer);
delegate_noop!(TargetState: ignore wl_surface::WlSurface);
delegate_noop!(TargetState: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(TargetState: ignore wl_data_device_manager::WlDataDeviceManager);

fn write_state(source: &SourceState, target: &TargetState) {
    let path = std::env::var("FAKE_DND_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp/fake-dnd.state"));
    let value = serde_json::json!({
        "sourceConfigured": source.configured,
        "targetConfigured": target.configured,
        "buttonPressCount": source.button_press_count,
        "dragStarted": source.drag_started,
        "sourceCancelledCount": source.cancelled_count,
        "sourceDropPerformedCount": source.drop_performed_count,
        "sourceFinishedCount": source.finished_count,
        "sourceAction": source.last_action,
        "targetEnterCount": target.enter_count,
        "targetMotionCount": target.motion_count,
        "targetDropCount": target.drop_count,
        "targetLeaveCount": target.leave_count,
        "targetAcceptedMime": target.accepted_mime,
        "targetAction": target.last_action,
        "targetFinished": target.finished,
        "sourceError": source.error,
        "targetError": target.error,
    });
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

fn main() {
    let source_conn = Connection::connect_to_env().expect("connect source to compositor");
    let target_conn = Connection::connect_to_env().expect("connect target to compositor");
    let mut source_queue = source_conn.new_event_queue::<SourceState>();
    let source_qh = source_queue.handle();
    let mut target_queue = target_conn.new_event_queue::<TargetState>();
    let target_qh = target_queue.handle();
    source_conn.display().get_registry(&source_qh, ());
    target_conn.display().get_registry(&target_qh, ());
    let mut source = SourceState::new();
    let mut target = TargetState::new();
    if let Err(error) = source_queue.roundtrip(&mut source) {
        source.error = Some(format!("source registry roundtrip failed: {error}"));
    }
    if let Err(error) = target_queue.roundtrip(&mut target) {
        target.error = Some(format!("target registry roundtrip failed: {error}"));
    }
    source.try_create(&source_qh);
    target.try_create(&target_qh);
    write_state(&source, &target);

    let timeout = std::env::var("FAKE_DND_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(30);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let source_fd = source_queue.as_fd().as_raw_fd();
    let target_fd = target_queue.as_fd().as_raw_fd();
    while Instant::now() < deadline {
        let mut fds = [
            libc::pollfd {
                fd: source_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: target_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: fds points to two valid pollfd entries for the call duration.
        unsafe { libc::poll(fds.as_mut_ptr(), 2, 20) };
        if fds[0].revents & libc::POLLIN != 0 {
            if let Err(error) = source_queue.blocking_dispatch(&mut source) {
                source.error = Some(format!("source dispatch failed: {error}"));
                break;
            }
        } else {
            let _ = source_queue.dispatch_pending(&mut source);
        }
        if fds[1].revents & libc::POLLIN != 0 {
            if let Err(error) = target_queue.blocking_dispatch(&mut target) {
                target.error = Some(format!("target dispatch failed: {error}"));
                break;
            }
        } else {
            let _ = target_queue.dispatch_pending(&mut target);
        }
        let _ = source_conn.flush();
        let _ = target_conn.flush();
        write_state(&source, &target);
    }
    write_state(&source, &target);
}
