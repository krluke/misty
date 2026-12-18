//! 親子 XDG popup (menu + submenu) の protocol 回帰 client。
//!
//! root toplevel の上に parent popup、その上に child popup を作成し、各 popup の
//! configure 位置・サイズと pointer 入力の到達先 (root / parent / child) を
//! JSON state へ記録する。`xdg_toplevel.close` を受けると child → parent →
//! toplevel の順に破棄して終了する (IV-5 の遷移検証用)。
//!
//! popup は重ねて配置する。parent popup は 120x80、child popup は 60x40 で、
//! child は parent の内側に重なる。つまり child 領域のクリックは child に、
//! parent 領域のみのクリックは parent に届く (child が parent より前面である
//! ことの入力側の検証)。実際の configure 位置は server が決めるため、
//! state の `parent_configure` / `child_configure` を参照する。
//!
//! 状態は `FAKE_XDG_POPUP_STATE` (既定 `/tmp/fake-xdg-popup.state`) へ書く。

use std::{
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    os::unix::io::{AsFd, AsRawFd, FromRawFd},
    time::{Duration, Instant},
};

use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_positioner::XdgPositioner, xdg_surface, xdg_toplevel,
    xdg_wm_base,
};

const DEFAULT_STATE_PATH: &str = "/tmp/fake-xdg-popup.state";
const DEFAULT_ROOT_WIDTH: u32 = 800;
const DEFAULT_ROOT_HEIGHT: u32 = 600;
const PARENT_WIDTH: u32 = 120;
const PARENT_HEIGHT: u32 = 80;
const CHILD_WIDTH: u32 = 60;
const CHILD_HEIGHT: u32 = 40;
const ROOT_COLOR: [u8; 4] = [0x20, 0x20, 0x20, 0xff];
const PARENT_COLOR: [u8; 4] = [0x00, 0x60, 0xf0, 0xff];
const CHILD_COLOR: [u8; 4] = [0xf0, 0x10, 0x10, 0xff];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Root,
    Parent,
    Child,
}

impl Role {
    fn index(self) -> usize {
        match self {
            Role::Root => 0,
            Role::Parent => 1,
            Role::Child => 2,
        }
    }
}

/// shm buffer を生かしておくための所有権保持。
#[allow(dead_code)]
struct KeepAlive {
    file: File,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
}

struct PopupClient {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    popup: xdg_popup::XdgPopup,
    _positioner: XdgPositioner,
    surface_id: u32,
    configure_received: bool,
    configured_x: i32,
    configured_y: i32,
    configured_w: i32,
    configured_h: i32,
    buffer_committed: bool,
    popup_done: bool,
    destroyed: bool,
}

struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,

    root_surface: Option<wl_surface::WlSurface>,
    root_xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    root_surface_id: Option<u32>,
    root_configured: bool,
    root_buffer_committed: bool,
    root_width: u32,
    root_height: u32,
    /// 直近の xdg_toplevel.configure が提案したサイズ (0x0 は無視)。
    pending_root_size: Option<(u32, u32)>,

    parent: Option<PopupClient>,
    child: Option<PopupClient>,

    enters: [u32; 3],
    motions: [u32; 3],
    presses: [u32; 3],
    releases: [u32; 3],
    last_local: [Option<(f64, f64)>; 3],
    last_button: Option<u32>,
    focus: Option<Role>,

    close_received: bool,
    closed: bool,
    close_synced: bool,
    error: Option<String>,
    keepalive: Vec<KeepAlive>,
}

fn env_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

impl State {
    fn new() -> Self {
        Self {
            compositor: None,
            shm: None,
            seat: None,
            pointer: None,
            wm_base: None,
            root_surface: None,
            root_xdg_surface: None,
            toplevel: None,
            root_surface_id: None,
            root_configured: false,
            root_buffer_committed: false,
            root_width: env_u32("FAKE_XDG_POPUP_ROOT_WIDTH", DEFAULT_ROOT_WIDTH),
            root_height: env_u32("FAKE_XDG_POPUP_ROOT_HEIGHT", DEFAULT_ROOT_HEIGHT),
            pending_root_size: None,
            parent: None,
            child: None,
            enters: [0; 3],
            motions: [0; 3],
            presses: [0; 3],
            releases: [0; 3],
            last_local: [None; 3],
            last_button: None,
            focus: None,
            close_received: false,
            closed: false,
            close_synced: false,
            error: None,
            keepalive: Vec::new(),
        }
    }

    fn role_of_surface(&self, surface: &wl_surface::WlSurface) -> Option<Role> {
        let id = surface.id().protocol_id();
        if self.root_surface_id == Some(id) {
            return Some(Role::Root);
        }
        if self.parent.as_ref().map(|p| p.surface_id) == Some(id) {
            return Some(Role::Parent);
        }
        if self.child.as_ref().map(|p| p.surface_id) == Some(id) {
            return Some(Role::Child);
        }
        None
    }

    fn create_buffer(
        &mut self,
        width: u32,
        height: u32,
        color: [u8; 4],
        qh: &QueueHandle<Self>,
    ) -> Option<wl_buffer::WlBuffer> {
        let shm = self.shm.as_ref()?;
        let width = width.clamp(1, i32::MAX as u32) as usize;
        let height = height.clamp(1, i32::MAX as u32) as usize;
        let stride = width * 4;
        let size = stride * height;
        let fd = unsafe { libc::memfd_create(c"misty-fake-xdg-popup".as_ptr(), libc::MFD_CLOEXEC) };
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
        self.keepalive.push(KeepAlive {
            file,
            pool,
            buffer: buffer.clone(),
        });
        Some(buffer)
    }

    fn try_create_root(&mut self, qh: &QueueHandle<Self>) {
        if self.root_surface.is_some() {
            return;
        }
        let (Some(compositor), Some(wm_base)) = (self.compositor.as_ref(), self.wm_base.as_ref())
        else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, qh, Role::Root);
        let toplevel = xdg_surface.get_toplevel(qh, ());
        toplevel.set_title("fake-xdg-popup".to_string());
        toplevel.set_app_id("misty.fake.xdg.popup".to_string());
        surface.commit();
        self.root_surface_id = Some(surface.id().protocol_id());
        self.root_surface = Some(surface);
        self.root_xdg_surface = Some(xdg_surface);
        self.toplevel = Some(toplevel);
        self.write_state();
    }

    fn try_create_pointer(&mut self, qh: &QueueHandle<Self>) {
        if self.pointer.is_some() {
            return;
        }
        let Some(seat) = self.seat.as_ref() else {
            return;
        };
        self.pointer = Some(seat.get_pointer(qh, ()));
    }

    fn create_positioner(
        &self,
        wm_base: &xdg_wm_base::XdgWmBase,
        width: u32,
        height: u32,
        anchor_x: i32,
        anchor_y: i32,
        qh: &QueueHandle<Self>,
    ) -> XdgPositioner {
        let positioner = wm_base.create_positioner(qh, ());
        positioner.set_size(width as i32, height as i32);
        positioner.set_anchor_rect(anchor_x, anchor_y, 1, 1);
        // anchor は矩形の右下、gravity は popup の左上なので、popup の左上は
        // (anchor_x + 1, anchor_y + 1) に置かれる。
        positioner.set_anchor(xdg_positioner::Anchor::BottomRight);
        positioner.set_gravity(xdg_positioner::Gravity::TopLeft);
        positioner.set_constraint_adjustment(
            xdg_positioner::ConstraintAdjustment::SlideX
                | xdg_positioner::ConstraintAdjustment::SlideY
                | xdg_positioner::ConstraintAdjustment::FlipX
                | xdg_positioner::ConstraintAdjustment::FlipY,
        );
        positioner
    }

    fn try_create_parent_popup(&mut self, qh: &QueueHandle<Self>) {
        if self.parent.is_some() || !self.root_buffer_committed {
            return;
        }
        let (Some(compositor), Some(wm_base), Some(root_xdg), Some(root_surface)) = (
            self.compositor.as_ref(),
            self.wm_base.as_ref(),
            self.root_xdg_surface.as_ref(),
            self.root_surface.as_ref(),
        ) else {
            return;
        };
        // parent popup は root-local の (20,20) 付近に置く。
        let surface = compositor.create_surface(qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, qh, Role::Parent);
        let positioner = self.create_positioner(wm_base, PARENT_WIDTH, PARENT_HEIGHT, 20, 20, qh);
        let popup = xdg_surface.get_popup(Some(root_xdg), &positioner, qh, Role::Parent);
        surface.commit();
        let _ = root_surface;
        self.parent = Some(PopupClient {
            surface_id: surface.id().protocol_id(),
            surface,
            xdg_surface,
            popup,
            _positioner: positioner,
            configure_received: false,
            configured_x: 0,
            configured_y: 0,
            configured_w: 0,
            configured_h: 0,
            buffer_committed: false,
            popup_done: false,
            destroyed: false,
        });
        self.write_state();
    }

    fn try_create_child_popup(&mut self, qh: &QueueHandle<Self>) {
        if self.child.is_some() {
            return;
        }
        let Some(parent_ready) = self.parent.as_ref().filter(|p| p.buffer_committed) else {
            return;
        };
        let (Some(compositor), Some(wm_base)) = (self.compositor.as_ref(), self.wm_base.as_ref())
        else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, qh, Role::Child);
        // child popup は parent-local の (10,10) 付近に置き、parent と重ねる。
        let positioner = self.create_positioner(wm_base, CHILD_WIDTH, CHILD_HEIGHT, 10, 10, qh);
        let popup = xdg_surface.get_popup(
            Some(&parent_ready.xdg_surface),
            &positioner,
            qh,
            Role::Child,
        );
        surface.commit();
        self.child = Some(PopupClient {
            surface_id: surface.id().protocol_id(),
            surface,
            xdg_surface,
            popup,
            _positioner: positioner,
            configure_received: false,
            configured_x: 0,
            configured_y: 0,
            configured_w: 0,
            configured_h: 0,
            buffer_committed: false,
            popup_done: false,
            destroyed: false,
        });
        self.write_state();
    }

    fn commit_root_buffer(&mut self, qh: &QueueHandle<Self>) {
        if self.root_configured {
            // 既に初回 commit 済みなら、サイズが変わったときだけ再 commit する。
            let target = self
                .pending_root_size
                .take()
                .unwrap_or((self.root_width, self.root_height));
            let (width, height) = (target.0.max(1), target.1.max(1));
            if width == self.root_width && height == self.root_height {
                return;
            }
            self.root_width = width;
            self.root_height = height;
        } else {
            if let Some((width, height)) = self.pending_root_size.take() {
                self.root_width = width.max(1);
                self.root_height = height.max(1);
            }
        }
        let Some(surface) = self.root_surface.clone() else {
            return;
        };
        if let Some(xdg) = self.root_xdg_surface.as_ref() {
            xdg.set_window_geometry(0, 0, self.root_width as i32, self.root_height as i32);
        }
        let Some(buffer) = self.create_buffer(self.root_width, self.root_height, ROOT_COLOR, qh)
        else {
            return;
        };
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, self.root_width as i32, self.root_height as i32);
        surface.commit();
        self.root_configured = true;
        self.root_buffer_committed = true;
        self.try_create_parent_popup(qh);
        self.write_state();
    }

    fn commit_popup_buffer(&mut self, role: Role, qh: &QueueHandle<Self>) {
        let (surface, width, height, color) = match role {
            Role::Parent => {
                let Some(parent) = self.parent.as_mut() else {
                    return;
                };
                if parent.buffer_committed || !parent.configure_received {
                    return;
                }
                parent.buffer_committed = true;
                (
                    parent.surface.clone(),
                    parent.configured_w.max(1) as u32,
                    parent.configured_h.max(1) as u32,
                    PARENT_COLOR,
                )
            }
            Role::Child => {
                let Some(child) = self.child.as_mut() else {
                    return;
                };
                if child.buffer_committed || !child.configure_received {
                    return;
                }
                child.buffer_committed = true;
                (
                    child.surface.clone(),
                    child.configured_w.max(1) as u32,
                    child.configured_h.max(1) as u32,
                    CHILD_COLOR,
                )
            }
            Role::Root => return,
        };
        let Some(buffer) = self.create_buffer(width, height, color, qh) else {
            return;
        };
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width as i32, height as i32);
        surface.commit();
        if role == Role::Parent {
            self.try_create_child_popup(qh);
        }
        self.write_state();
    }

    fn ready(&self) -> bool {
        self.root_configured
            && self
                .parent
                .as_ref()
                .is_some_and(|p| p.buffer_committed && p.configure_received)
            && self
                .child
                .as_ref()
                .is_some_and(|p| p.buffer_committed && p.configure_received)
    }

    fn share_surface_ids(&self) -> serde_json::Value {
        serde_json::json!({
            "root_surface_id": self.root_surface_id,
            "parent_surface_id": self.parent.as_ref().map(|p| p.surface_id),
            "child_surface_id": self.child.as_ref().map(|p| p.surface_id),
        })
    }

    fn write_state(&self) {
        let path = std::env::var("FAKE_XDG_POPUP_STATE")
            .unwrap_or_else(|_| DEFAULT_STATE_PATH.to_string());
        let parent = self.parent.as_ref();
        let child = self.child.as_ref();
        let mut value = serde_json::json!({
            "ready": self.ready(),
            "root_configured": self.root_configured,
            "root_buffer_committed": self.root_buffer_committed,
            "root_width": self.root_width,
            "root_height": self.root_height,
            "root_color": ROOT_COLOR,
            "parent_color": PARENT_COLOR,
            "child_color": CHILD_COLOR,
            "parent_configured": parent.is_some_and(|p| p.configure_received),
            "parent_buffer_committed": parent.is_some_and(|p| p.buffer_committed),
            "parent_configure": parent.map(|p| [p.configured_x, p.configured_y, p.configured_w, p.configured_h]),
            "parent_popup_done": parent.is_some_and(|p| p.popup_done),
            "parent_destroyed": parent.is_some_and(|p| p.destroyed),
            "child_configured": child.is_some_and(|p| p.configure_received),
            "child_buffer_committed": child.is_some_and(|p| p.buffer_committed),
            "child_configure": child.map(|p| [p.configured_x, p.configured_y, p.configured_w, p.configured_h]),
            "child_popup_done": child.is_some_and(|p| p.popup_done),
            "child_destroyed": child.is_some_and(|p| p.destroyed),
            "enters": self.enters,
            "motions": self.motions,
            "presses": self.presses,
            "releases": self.releases,
            "last_local": self.last_local,
            "last_button": self.last_button,
            "close_received": self.close_received,
            "closed": self.closed,
            "close_synced": self.close_synced,
            "error": self.error,
        });
        let ids = self.share_surface_ids();
        if let (Some(obj), Some(extra)) = (value.as_object_mut(), ids.as_object()) {
            for (key, val) in extra {
                obj.insert(key.clone(), val.clone());
            }
        }
        let tmp = format!("{path}.{}.tmp", std::process::id());
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    fn destroy_popup_role(popup: Option<&mut PopupClient>) {
        if let Some(popup) = popup {
            if !popup.destroyed {
                popup.popup.destroy();
                popup.xdg_surface.destroy();
                popup.surface.destroy();
                popup.destroyed = true;
            }
        }
    }

    /// close を受けたら child → parent → toplevel の順に破棄する。
    fn destroy_all(&mut self) {
        if self.closed {
            return;
        }
        Self::destroy_popup_role(self.child.as_mut());
        Self::destroy_popup_role(self.parent.as_mut());
        if let Some(toplevel) = self.toplevel.take() {
            toplevel.destroy();
        }
        if let Some(xdg) = self.root_xdg_surface.take() {
            xdg.destroy();
        }
        if let Some(surface) = self.root_surface.take() {
            surface.destroy();
        }
        self.closed = true;
        self.write_state();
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
                _ => return,
            }
            state.try_create_root(qh);
            state.try_create_pointer(qh);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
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
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(role) = state.role_of_surface(&surface) {
                    state.enters[role.index()] = state.enters[role.index()].saturating_add(1);
                    state.focus = Some(role);
                    state.last_local[role.index()] = Some((surface_x, surface_y));
                }
            }
            wl_pointer::Event::Leave { .. } => {
                state.focus = None;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(role) = state.focus {
                    state.motions[role.index()] = state.motions[role.index()].saturating_add(1);
                    state.last_local[role.index()] = Some((surface_x, surface_y));
                }
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(button_state),
                ..
            } => {
                state.last_button = Some(button);
                if let Some(role) = state.focus {
                    match button_state {
                        wl_pointer::ButtonState::Pressed => {
                            state.presses[role.index()] =
                                state.presses[role.index()].saturating_add(1);
                        }
                        wl_pointer::ButtonState::Released => {
                            state.releases[role.index()] =
                                state.releases[role.index()].saturating_add(1);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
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

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    state.pending_root_size = Some((width as u32, height as u32));
                }
            }
            xdg_toplevel::Event::Close => {
                state.close_received = true;
                state.destroy_all();
            }
            _ => {}
        }
        state.write_state();
    }
}

impl Dispatch<xdg_surface::XdgSurface, Role> for State {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        role: &Role,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            match role {
                Role::Root => state.commit_root_buffer(qh),
                Role::Parent | Role::Child => state.commit_popup_buffer(*role, qh),
            }
        }
        state.write_state();
    }
}

impl Dispatch<xdg_popup::XdgPopup, Role> for State {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        role: &Role,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Configure {
                x,
                y,
                width,
                height,
            } => {
                let target = match role {
                    Role::Parent => state.parent.as_mut(),
                    Role::Child => state.child.as_mut(),
                    Role::Root => None,
                };
                if let Some(popup) = target {
                    popup.configure_received = true;
                    popup.configured_x = x;
                    popup.configured_y = y;
                    popup.configured_w = width.max(0);
                    popup.configured_h = height.max(0);
                }
            }
            xdg_popup::Event::PopupDone => {
                let target = match role {
                    Role::Parent => state.parent.as_mut(),
                    Role::Child => state.child.as_mut(),
                    Role::Root => None,
                };
                if let Some(popup) = target {
                    popup.popup_done = true;
                }
            }
            _ => {}
        }
        state.write_state();
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore xdg_positioner::XdgPositioner);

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
    // SAFETY: poll_fd points to one valid pollfd for the duration of the call.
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
        eprintln!("fake-xdg-popup: failed: {error}");
        std::process::exit(1);
    }
    state.write_state();

    let timeout = std::env::var("FAKE_XDG_POPUP_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(30);
    let deadline = Instant::now() + Duration::from_secs(timeout);

    while Instant::now() < deadline {
        match wait_for_event(&mut queue, &mut state, deadline) {
            Ok(_) => {
                if state.closed && !state.close_synced {
                    if let Err(error) = queue.roundtrip(&mut state) {
                        state.error = Some(format!("close sync roundtrip failed: {error}"));
                        state.write_state();
                        break;
                    }
                    state.close_synced = true;
                    state.write_state();
                    break;
                }
            }
            Err(error) => {
                state.error = Some(error);
                state.write_state();
                break;
            }
        }
    }
}
