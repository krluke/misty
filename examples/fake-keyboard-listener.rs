//! virtual-keyboard application fallback regression client.
//!
//! Creates one XDG toplevel, binds `wl_keyboard`, and records enter/leave,
//! modifier and key events in a JSON state file. It is used to verify that a
//! virtual key consumed by a focused Nexus UI scene is not also delivered to
//! the regular application keyboard focus, while an unfocused scene falls
//! back to that focus.

use std::{
    fs::{self, File},
    io::{Seek, SeekFrom, Write},
    os::fd::{AsFd, AsRawFd, FromRawFd},
    path::PathBuf,
};

use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool,
        wl_surface,
    },
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

const WINDOW_WIDTH: i32 = 64;
const WINDOW_HEIGHT: i32 = 64;

struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    seat: Option<wl_seat::WlSeat>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    shm: Option<wl_shm::WlShm>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    buffer_file: Option<File>,
    buffer_pool: Option<wl_shm_pool::WlShmPool>,
    buffer: Option<wl_buffer::WlBuffer>,
    configured: bool,
    entered: bool,
    key_presses: u32,
    key_releases: u32,
    keys: Vec<serde_json::Value>,
    events: Vec<String>,
    state_path: PathBuf,
}

impl State {
    fn new() -> Self {
        let state_path = std::env::var_os("FAKE_KEYBOARD_LISTENER_STATE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp/fake-keyboard-listener.state"));
        Self {
            compositor: None,
            seat: None,
            wm_base: None,
            shm: None,
            keyboard: None,
            surface: None,
            xdg_surface: None,
            toplevel: None,
            buffer_file: None,
            buffer_pool: None,
            buffer: None,
            configured: false,
            entered: false,
            key_presses: 0,
            key_releases: 0,
            keys: Vec::new(),
            events: Vec::new(),
            state_path,
        }
    }

    fn try_create_window(&mut self, qh: &QueueHandle<Self>) {
        if self.surface.is_some() {
            return;
        }
        let (Some(compositor), Some(wm_base)) = (&self.compositor, &self.wm_base) else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, qh, ());
        let toplevel = xdg.get_toplevel(qh, ());
        toplevel.set_title("fake keyboard listener".to_string());
        toplevel.set_app_id("nexus.fake.keyboard-listener".to_string());
        surface.commit();
        self.surface = Some(surface);
        self.xdg_surface = Some(xdg);
        self.toplevel = Some(toplevel);
        self.write_state();
    }

    fn commit_buffer(&mut self, qh: &QueueHandle<Self>) {
        if self.buffer.is_some() {
            return;
        }
        let Some(shm) = self.shm.as_ref() else {
            return;
        };
        let Some(surface) = self.surface.as_ref() else {
            return;
        };
        let stride = WINDOW_WIDTH as usize * 4;
        let size = stride * WINDOW_HEIGHT as usize;
        let fd = unsafe {
            libc::memfd_create(c"nexus-fake-keyboard-listener".as_ptr(), libc::MFD_CLOEXEC)
        };
        if fd < 0 {
            return;
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        if file.set_len(size as u64).is_err() {
            return;
        }
        if file.seek(SeekFrom::Start(0)).is_err() {
            return;
        }
        if file.write_all(&vec![0; size]).is_err() {
            return;
        }
        if file.seek(SeekFrom::Start(0)).is_err() {
            return;
        }
        let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            WINDOW_WIDTH,
            WINDOW_HEIGHT,
            stride as i32,
            wl_shm::Format::Xrgb8888,
            qh,
            (),
        );
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, WINDOW_WIDTH, WINDOW_HEIGHT);
        surface.commit();
        self.buffer_file = Some(file);
        self.buffer_pool = Some(pool);
        self.buffer = Some(buffer);
    }

    fn write_state(&self) {
        let value = serde_json::json!({
            "ready": self.configured && self.keyboard.is_some(),
            "configured": self.configured,
            "entered": self.entered,
            "keyPresses": self.key_presses,
            "keyReleases": self.key_releases,
            "keys": self.keys,
            "events": self.events,
        });
        let temporary = self
            .state_path
            .with_extension(format!("{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&value).unwrap_or_else(|_| b"{}".to_vec());
        if fs::write(&temporary, bytes).is_err()
            || fs::rename(&temporary, &self.state_path).is_err()
        {
            let _ = fs::remove_file(&temporary);
        }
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
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "wl_seat" => {
                    let seat = registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ());
                    if state.keyboard.is_none() {
                        state.keyboard = Some(seat.get_keyboard(qh, ()));
                    }
                    state.seat = Some(seat);
                }
                "wl_shm" => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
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
            state.try_create_window(qh);
            state.commit_buffer(qh);
            state.write_state();
        }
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
            state.configured = true;
            state.commit_buffer(qh);
            state.events.push("configured".to_string());
            state.write_state();
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { .. } => {
                state.events.push("keymap".to_string());
            }
            wl_keyboard::Event::Enter { .. } => {
                state.entered = true;
                state.events.push("enter".to_string());
            }
            wl_keyboard::Event::Leave { .. } => {
                state.entered = false;
                state.events.push("leave".to_string());
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                match key_state {
                    wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed) => {
                        state.key_presses = state.key_presses.wrapping_add(1);
                    }
                    wayland_client::WEnum::Value(wl_keyboard::KeyState::Released) => {
                        state.key_releases = state.key_releases.wrapping_add(1);
                    }
                    _ => {}
                }
                state.keys.push(serde_json::json!({
                    "key": key,
                    "pressed": key_state == wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed),
                }));
                state.events.push(format!("key:{key}"));
            }
            wl_keyboard::Event::Modifiers { .. } => {
                state.events.push("modifiers".to_string());
            }
            _ => {}
        }
        state.write_state();
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _state: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore xdg_toplevel::XdgToplevel);

fn main() {
    let connection = Connection::connect_to_env().expect("connect to compositor");
    let mut queue = connection.new_event_queue::<State>();
    let qh = queue.handle();
    let mut state = State::new();
    connection.display().get_registry(&qh, ());
    queue.roundtrip(&mut state).expect("registry roundtrip");
    state.try_create_window(&qh);
    state.write_state();

    let queue_fd = queue.as_fd().as_raw_fd();
    loop {
        let mut pollfd = libc::pollfd {
            fd: queue_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pollfd, 1, 100) } > 0;
        if ready {
            if let Err(error) = queue.blocking_dispatch(&mut state) {
                eprintln!("fake-keyboard-listener: dispatch failed: {error}");
                break;
            }
        } else {
            let _ = queue.dispatch_pending(&mut state);
        }
        if let Err(error) = connection.flush() {
            eprintln!("fake-keyboard-listener: flush failed: {error}");
            break;
        }
    }
}
