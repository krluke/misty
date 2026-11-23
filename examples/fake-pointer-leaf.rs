//! XDG subsurfaceを実際のpointer focus対象として検証する回帰client。
//!
//! root XDG surfaceの上に100,100へ200x200のsubsurfaceを置き、そのsubsurface
//! 自身へpersistent pointer lockをrequestする。subsurface上へポインタを移動
//! した場合だけ`locked` eventが届くこと、motion座標がsubsurface-localである
//! ことを検証する。constraint requestはleaf-local motionを1回受信した後へ
//! 遅らせることで、lock発動でabsolute motionを抑止する前の座標も検証する。
//!
//! 状態markerは `FAKE_POINTER_LEAF_STATE` へ書く。

use std::{
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    os::unix::io::{AsFd, AsRawFd, FromRawFd},
    time::{Duration, Instant},
};

use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
        wl_subcompositor, wl_subsurface, wl_surface,
    },
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::{
    wp::pointer_constraints::zv1::client::{
        zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
        zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    },
    xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};

const STATE_PATH: &str = "/tmp/fake-pointer-leaf.state";
const ROOT_WIDTH: u32 = 800;
const ROOT_HEIGHT: u32 = 600;
const CHILD_X: i32 = 100;
const CHILD_Y: i32 = 100;
const CHILD_SIZE: u32 = 200;
// pointer-constraint E2Eがchild中心 (200,200) をleaf focusへ使うため、
// overlayはそこから外しつつchildとは重なる位置へ置く。
const OVERLAY_X: i32 = 250;
const OVERLAY_Y: i32 = 250;
const OVERLAY_SIZE: u32 = 50;
// 色はlogical RGB。XRGB8888のlittle-endian memoryはB,G,R,Xの順で保存する。
const ROOT_COLOR: [u8; 4] = [0x80, 0x40, 0x20, 0xff];
const CHILD_COLOR: [u8; 4] = [0xf0, 0x00, 0x00, 0xff];
const OVERLAY_COLOR: [u8; 4] = [0x00, 0xf0, 0x00, 0xff];

#[derive(Debug)]
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    constraints: Option<ZwpPointerConstraintsV1>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,

    root_surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    child_surface: Option<wl_surface::WlSurface>,
    child_subsurface: Option<wl_subsurface::WlSubsurface>,
    overlay_surface: Option<wl_surface::WlSurface>,
    overlay_subsurface: Option<wl_subsurface::WlSubsurface>,
    locked_pointer: Option<zwp_locked_pointer_v1::ZwpLockedPointerV1>,

    root_file: Option<File>,
    child_file: Option<File>,
    overlay_file: Option<File>,
    root_pool: Option<wl_shm_pool::WlShmPool>,
    child_pool: Option<wl_shm_pool::WlShmPool>,
    overlay_pool: Option<wl_shm_pool::WlShmPool>,
    root_buffer: Option<wl_buffer::WlBuffer>,
    child_buffer: Option<wl_buffer::WlBuffer>,
    overlay_buffer: Option<wl_buffer::WlBuffer>,

    configured: bool,
    constraint_requested: bool,
    locked: bool,
    unlocked_count: u32,
    enter_count: u32,
    leaf_enter_count: u32,
    root_enter_count: u32,
    motion_count: u32,
    last_motion: Option<(f64, f64)>,
    error: Option<String>,
}

impl State {
    fn new() -> Self {
        Self {
            compositor: None,
            subcompositor: None,
            shm: None,
            seat: None,
            pointer: None,
            constraints: None,
            wm_base: None,
            root_surface: None,
            xdg_surface: None,
            toplevel: None,
            child_surface: None,
            child_subsurface: None,
            overlay_surface: None,
            overlay_subsurface: None,
            locked_pointer: None,
            root_file: None,
            child_file: None,
            overlay_file: None,
            root_pool: None,
            child_pool: None,
            overlay_pool: None,
            root_buffer: None,
            child_buffer: None,
            overlay_buffer: None,
            configured: false,
            constraint_requested: false,
            locked: false,
            unlocked_count: 0,
            enter_count: 0,
            leaf_enter_count: 0,
            root_enter_count: 0,
            motion_count: 0,
            last_motion: None,
            error: None,
        }
    }

    fn try_create_surface(&mut self, qh: &QueueHandle<Self>) {
        if self.root_surface.is_some() {
            return;
        }
        let (Some(compositor), Some(wm_base)) = (self.compositor.as_ref(), self.wm_base.as_ref())
        else {
            return;
        };
        let root = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&root, qh, ());
        let toplevel = xdg.get_toplevel(qh, ());
        toplevel.set_title("fake pointer leaf".to_string());
        toplevel.set_app_id("nexus.fake.pointer.leaf".to_string());
        root.commit();
        self.root_surface = Some(root);
        self.xdg_surface = Some(xdg);
        self.toplevel = Some(toplevel);
        self.write_state();
    }

    fn try_create_pointer(&mut self, qh: &QueueHandle<Self>) {
        if self.pointer.is_none() {
            let Some(seat) = self.seat.as_ref() else {
                return;
            };
            self.pointer = Some(seat.get_pointer(qh, ()));
        }
        self.try_request_constraint(qh);
    }

    fn try_request_constraint(&mut self, qh: &QueueHandle<Self>) {
        if self.constraint_requested || !self.configured {
            return;
        }
        // Initial focus produces only wl_pointer.enter. Wait for a subsequent
        // wl_pointer.motion so the regression can verify leaf-local coordinates
        // before requesting the constraint. Once requested, the compositor may
        // activate it immediately because the leaf already has pointer focus.
        if self.motion_count == 0 {
            return;
        }
        let (Some(constraints), Some(child), Some(pointer)) = (
            self.constraints.as_ref(),
            self.child_surface.as_ref(),
            self.pointer.as_ref(),
        ) else {
            return;
        };
        let locked = constraints.lock_pointer(
            child,
            pointer,
            None,
            zwp_pointer_constraints_v1::Lifetime::Persistent,
            qh,
            (),
        );
        self.locked_pointer = Some(locked);
        self.constraint_requested = true;
        self.write_state();
    }

    fn create_buffer(
        &mut self,
        width: u32,
        height: u32,
        color: [u8; 4],
        qh: &QueueHandle<Self>,
    ) -> Option<(File, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer)> {
        let shm = self.shm.as_ref()?;
        let width = width.clamp(1, i32::MAX as u32) as usize;
        let height = height.clamp(1, i32::MAX as u32) as usize;
        let stride = width * 4;
        let size = stride * height;
        let fd =
            unsafe { libc::memfd_create(c"nexus-fake-pointer-leaf".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            self.error = Some(io::Error::last_os_error().to_string());
            return None;
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        if file.set_len(size as u64).is_err() {
            self.error = Some("shm ftruncate failed".to_string());
            return None;
        }
        file.seek(SeekFrom::Start(0)).ok()?;
        let bgrx = [color[2], color[1], color[0], color[3]];
        let pixels = bgrx.iter().copied().cycle().take(size).collect::<Vec<u8>>();
        file.write_all(&pixels).ok()?;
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

    fn commit_configured_surfaces(&mut self, qh: &QueueHandle<Self>) {
        if self.configured {
            return;
        }
        let Some(root) = self.root_surface.clone() else {
            return;
        };
        let Some(compositor) = self.compositor.clone() else {
            return;
        };
        let Some(xdg) = self.xdg_surface.clone() else {
            return;
        };
        let Some(subcompositor) = self.subcompositor.clone() else {
            return;
        };
        xdg.set_window_geometry(0, 0, ROOT_WIDTH as i32, ROOT_HEIGHT as i32);

        let Some((root_file, root_pool, root_buffer)) =
            self.create_buffer(ROOT_WIDTH, ROOT_HEIGHT, ROOT_COLOR, qh)
        else {
            return;
        };
        root.attach(Some(&root_buffer), 0, 0);
        root.damage_buffer(0, 0, ROOT_WIDTH as i32, ROOT_HEIGHT as i32);

        let child = compositor.create_surface(qh, ());
        let subsurface = subcompositor.get_subsurface(&child, &root, qh, ());
        subsurface.set_position(CHILD_X, CHILD_Y);
        let Some((child_file, child_pool, child_buffer)) =
            self.create_buffer(CHILD_SIZE, CHILD_SIZE, CHILD_COLOR, qh)
        else {
            return;
        };
        child.attach(Some(&child_buffer), 0, 0);
        child.damage_buffer(0, 0, CHILD_SIZE as i32, CHILD_SIZE as i32);

        // childの上に重なるsubsurface。実際の描画順 (root < child < overlay)
        // をピクセルで検証する。
        let overlay = compositor.create_surface(qh, ());
        let overlay_subsurface = subcompositor.get_subsurface(&overlay, &root, qh, ());
        overlay_subsurface.set_position(OVERLAY_X, OVERLAY_Y);
        // 順序は初期配置へ委ねず、明示的にchildの上へ固定する。
        overlay_subsurface.place_above(&child);
        let Some((overlay_file, overlay_pool, overlay_buffer)) =
            self.create_buffer(OVERLAY_SIZE, OVERLAY_SIZE, OVERLAY_COLOR, qh)
        else {
            return;
        };
        overlay.attach(Some(&overlay_buffer), 0, 0);
        overlay.damage_buffer(0, 0, OVERLAY_SIZE as i32, OVERLAY_SIZE as i32);

        child.commit();
        overlay.commit();
        root.commit();

        self.root_file = Some(root_file);
        self.root_pool = Some(root_pool);
        self.root_buffer = Some(root_buffer);
        self.child_file = Some(child_file);
        self.child_pool = Some(child_pool);
        self.child_buffer = Some(child_buffer);
        self.child_surface = Some(child);
        self.child_subsurface = Some(subsurface);
        self.overlay_file = Some(overlay_file);
        self.overlay_pool = Some(overlay_pool);
        self.overlay_buffer = Some(overlay_buffer);
        self.overlay_surface = Some(overlay);
        self.overlay_subsurface = Some(overlay_subsurface);
        self.configured = true;
        self.try_request_constraint(qh);
        self.write_state();
    }

    fn write_state(&self) {
        let path =
            std::env::var("FAKE_POINTER_LEAF_STATE").unwrap_or_else(|_| STATE_PATH.to_string());
        let value = serde_json::json!({
            "ready": self.configured && self.constraint_requested,
            "configured": self.configured,
            "constraint_requested": self.constraint_requested,
            "locked": self.locked,
            "unlocked_count": self.unlocked_count,
            "enter_count": self.enter_count,
            "leaf_enter_count": self.leaf_enter_count,
            "root_enter_count": self.root_enter_count,
            "motion_count": self.motion_count,
            "last_motion": self.last_motion,
            "child_x": CHILD_X,
            "child_y": CHILD_Y,
            "child_size": CHILD_SIZE,
            "overlay_x": OVERLAY_X,
            "overlay_y": OVERLAY_Y,
            "overlay_size": OVERLAY_SIZE,
            "root_color": ROOT_COLOR,
            "child_color": CHILD_COLOR,
            "overlay_color": OVERLAY_COLOR,
            "root_width": ROOT_WIDTH,
            "root_height": ROOT_HEIGHT,
            "error": self.error,
        });
        let tmp = format!("{path}.{}.tmp", std::process::id());
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    fn succeeded(&self) -> bool {
        self.locked
            && self.enter_count > 0
            && self.leaf_enter_count > 0
            && self.motion_count > 0
            && self.error.is_none()
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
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
                "wl_subcompositor" => {
                    state.subcompositor =
                        Some(registry.bind::<wl_subcompositor::WlSubcompositor, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ()));
                }
                "zwp_pointer_constraints_v1" => {
                    state.constraints = Some(registry.bind::<ZwpPointerConstraintsV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                _ => return,
            }
            state.try_create_surface(qh);
            state.try_create_pointer(qh);
            state.try_request_constraint(qh);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Pointer) {
                state.try_create_pointer(qh);
            }
        }
        let _ = seat;
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                state.enter_count = state.enter_count.saturating_add(1);
                let is_leaf = state
                    .child_surface
                    .as_ref()
                    .is_some_and(|child| surface.id() == child.id());
                let is_root = state
                    .root_surface
                    .as_ref()
                    .is_some_and(|root| surface.id() == root.id());
                if is_leaf {
                    state.leaf_enter_count = state.leaf_enter_count.saturating_add(1);
                } else if is_root {
                    state.root_enter_count = state.root_enter_count.saturating_add(1);
                }
                state.last_motion = Some((surface_x, surface_y));
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.motion_count = state.motion_count.saturating_add(1);
                state.last_motion = Some((surface_x, surface_y));
            }
            _ => {}
        }
        state.try_request_constraint(qh);
        state.write_state();
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        state: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
        state.write_state();
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.commit_configured_surfaces(qh);
        }
    }
}

impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_locked_pointer_v1::Event::Locked => state.locked = true,
            zwp_locked_pointer_v1::Event::Unlocked => {
                state.unlocked_count = state.unlocked_count.saturating_add(1);
                state.locked = false;
            }
            _ => {}
        }
        state.write_state();
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_subsurface::WlSubsurface);
delegate_noop!(State: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(State: ignore ZwpPointerConstraintsV1);

fn poll_timeout_ms(duration: Duration) -> i32 {
    let milliseconds = duration.as_millis();
    if milliseconds == 0 {
        return 0;
    }
    milliseconds
        .saturating_add(99)
        .saturating_div(100)
        .min(i32::MAX as u128) as i32
}

fn wait_for_event(
    queue: &mut wayland_client::EventQueue<State>,
    state: &mut State,
    deadline: Instant,
) -> Result<bool, String> {
    queue
        .dispatch_pending(state)
        .map_err(|error| format!("dispatch failed: {error}"))?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(false);
    }
    queue
        .flush()
        .map_err(|error| format!("flush failed: {error}"))?;
    let Some(guard) = queue.prepare_read() else {
        queue
            .dispatch_pending(state)
            .map_err(|error| format!("dispatch failed: {error}"))?;
        return Ok(false);
    };
    let mut poll_fd = libc::pollfd {
        fd: guard.connection_fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll_fd points at one valid pollfd for the duration of the call.
    let result = unsafe { libc::poll(&mut poll_fd, 1, poll_timeout_ms(remaining)) };
    if result == 0 {
        return Ok(false);
    }
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(format!("poll failed: {error}"));
    }
    if poll_fd.revents & libc::POLLIN == 0 {
        return Err("Wayland socket closed".to_string());
    }
    guard
        .read()
        .map_err(|error| format!("Wayland read failed: {error}"))?;
    Ok(false)
}

fn main() {
    let conn = Connection::connect_to_env().expect("connect to compositor");
    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());

    let mut state = State::new();
    state.write_state();
    if let Err(error) = queue.roundtrip(&mut state) {
        state.error = Some(format!("registry roundtrip failed: {error}"));
        state.write_state();
        eprintln!("fake-pointer-leaf: failed: {error}");
        std::process::exit(1);
    }

    let timeout = std::env::var("FAKE_POINTER_LEAF_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(15);
    let hold = std::env::var("FAKE_POINTER_LEAF_HOLD_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut failed = None;
    while Instant::now() < deadline {
        match wait_for_event(&mut queue, &mut state, deadline) {
            Ok(_) if state.succeeded() => break,
            Ok(_) => {}
            Err(error) => {
                failed = Some(error);
                break;
            }
        }
    }

    if let Some(error) = failed {
        state.error = Some(error);
    }
    if state.succeeded() {
        let hold_deadline = Instant::now() + Duration::from_secs(hold);
        while Instant::now() < hold_deadline {
            if wait_for_event(&mut queue, &mut state, hold_deadline).is_err() {
                break;
            }
        }
        state.write_state();
        std::process::exit(0);
    }

    state
        .error
        .get_or_insert_with(|| "timeout waiting for subsurface pointer lock".to_string());
    state.write_state();
    eprintln!(
        "fake-pointer-leaf: failed: locked={} enter={} motion={} error={:?}",
        state.locked, state.enter_count, state.motion_count, state.error
    );
    std::process::exit(1);
}
