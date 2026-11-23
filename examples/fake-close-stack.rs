//! Closing windowのstack slotを実ピクセルで検証する回帰client。
//!
//! A (背面) → B (中央) → C (前面) の3窓を同じ領域へ重ねる。Bの
//! `xdg_toplevel`/`xdg_surface`だけを破棄し、`wl_surface`とbufferは生存させる。
//! compositorがBをfade closure中も、Aより前、Cより後にあることをE2Eで
//! 検証できる。

use std::{
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    os::unix::io::{AsFd, AsRawFd, FromRawFd},
    time::{Duration, Instant},
};

use wayland_client::{
    delegate_noop,
    protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface},
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::xdg::{
    activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1},
    shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};

const STATE_PATH: &str = "/tmp/fake-close-stack.state";
const OUTPUT_WIDTH: i32 = 800;
const OUTPUT_HEIGHT: i32 = 600;

#[derive(Clone, Copy)]
struct WindowSpec {
    key: char,
    title: &'static str,
    app_id: &'static str,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    color: [u8; 4],
}

const WINDOWS: [WindowSpec; 3] = [
    WindowSpec {
        key: 'A',
        title: "fake close stack A",
        app_id: "nexus.fake.close.a",
        x: 0,
        y: 0,
        width: 800,
        height: 600,
        color: [0x00, 0x00, 0xff, 0xff],
    },
    WindowSpec {
        key: 'B',
        title: "fake close stack B",
        app_id: "nexus.fake.close.b",
        x: 100,
        y: 100,
        width: 600,
        height: 400,
        color: [0x00, 0xff, 0x00, 0xff],
    },
    WindowSpec {
        key: 'C',
        title: "fake close stack C",
        app_id: "nexus.fake.close.c",
        x: 300,
        y: 200,
        width: 200,
        height: 200,
        color: [0xff, 0x00, 0x00, 0xff],
    },
];

struct ClientWindow {
    spec: WindowSpec,
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    file: Option<File>,
    pool: Option<wl_shm_pool::WlShmPool>,
    buffer: Option<wl_buffer::WlBuffer>,
    committed: bool,
    configure_count: u32,
    last_activated: Option<bool>,
}

struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    activation: Option<xdg_activation_v1::XdgActivationV1>,
    activation_token_object: Option<xdg_activation_token_v1::XdgActivationTokenV1>,
    activation_token: Option<String>,
    live_activation_sent: bool,
    live_activation_at: Option<Instant>,
    activation_sent: bool,
    windows: Vec<ClientWindow>,
    target_key: char,
    activate_key: Option<char>,
    destroy_at: Option<Instant>,
    destroyed: bool,
    error: Option<String>,
}

impl State {
    fn new() -> Self {
        let target_key = std::env::var("FAKE_CLOSE_STACK_TARGET")
            .ok()
            .and_then(|value| value.chars().next())
            .filter(|key| WINDOWS.iter().any(|window| window.key == *key))
            .unwrap_or('B');
        let activate_key = std::env::var("FAKE_CLOSE_STACK_ACTIVATE_TARGET")
            .ok()
            .and_then(|value| value.chars().next())
            .filter(|key| WINDOWS.iter().any(|window| window.key == *key));
        Self {
            compositor: None,
            shm: None,
            wm_base: None,
            activation: None,
            activation_token_object: None,
            activation_token: None,
            live_activation_sent: false,
            live_activation_at: None,
            activation_sent: false,
            windows: Vec::new(),
            target_key,
            activate_key,
            destroy_at: None,
            destroyed: false,
            error: None,
        }
    }

    fn try_create_windows(&mut self, qh: &QueueHandle<Self>) {
        if !self.windows.is_empty() {
            return;
        }
        let (Some(compositor), Some(wm_base)) = (self.compositor.as_ref(), self.wm_base.as_ref())
        else {
            return;
        };
        for spec in WINDOWS {
            let surface = compositor.create_surface(qh, ());
            let xdg = wm_base.get_xdg_surface(&surface, qh, ());
            let toplevel = xdg.get_toplevel(qh, ());
            toplevel.set_title(spec.title.to_string());
            toplevel.set_app_id(spec.app_id.to_string());
            // configure前の空commitでxdg_surfaceをmapする。
            surface.commit();
            self.windows.push(ClientWindow {
                spec,
                surface,
                xdg_surface: xdg,
                toplevel,
                file: None,
                pool: None,
                buffer: None,
                committed: false,
                configure_count: 0,
                last_activated: None,
            });
        }
        self.write_state();
    }

    fn request_activation_token(&mut self, qh: &QueueHandle<Self>) {
        if self.activation_token_object.is_some() || self.activation.is_none() {
            return;
        }
        let activation = self.activation.as_ref().expect("activation global exists");
        let token = activation.get_activation_token(qh, ());
        token.commit();
        self.activation_token_object = Some(token);
    }

    fn create_buffer(
        &mut self,
        index: usize,
        qh: &QueueHandle<Self>,
    ) -> Option<(File, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer)> {
        let spec = WINDOWS[index];
        let shm = self.shm.as_ref()?;
        let width = spec.width as usize;
        let height = spec.height as usize;
        let stride = width * 4;
        let size = stride * height;
        let fd =
            unsafe { libc::memfd_create(c"nexus-fake-close-stack".as_ptr(), libc::MFD_CLOEXEC) };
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
        let bgrx = [spec.color[2], spec.color[1], spec.color[0], spec.color[3]];
        let pixels = bgrx.iter().copied().cycle().take(size).collect::<Vec<u8>>();
        file.write_all(&pixels).ok()?;
        file.seek(SeekFrom::Start(0)).ok()?;
        let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            spec.width as i32,
            spec.height as i32,
            stride as i32,
            wl_shm::Format::Xrgb8888,
            qh,
            (),
        );
        Some((file, pool, buffer))
    }

    fn commit_configured(&mut self, index: usize, qh: &QueueHandle<Self>) {
        let Some(spec) = self.windows.get(index).map(|window| window.spec) else {
            return;
        };
        if self.windows[index].committed {
            return;
        }
        let Some((file, pool, buffer)) = self.create_buffer(index, qh) else {
            return;
        };
        let window = &mut self.windows[index];
        window
            .xdg_surface
            .set_window_geometry(0, 0, spec.width as i32, spec.height as i32);
        window.surface.attach(Some(&buffer), 0, 0);
        window
            .surface
            .damage_buffer(0, 0, spec.width as i32, spec.height as i32);
        window.surface.commit();
        window.file = Some(file);
        window.pool = Some(pool);
        window.buffer = Some(buffer);
        window.committed = true;
        self.write_state();
    }

    fn all_committed(&self) -> bool {
        !self.windows.is_empty() && self.windows.iter().all(|window| window.committed)
    }

    fn maybe_destroy_target(&mut self, now: Instant) {
        if !self.all_committed() || self.destroyed || self.activation_token.is_none() {
            return;
        }
        if !self.live_activation_sent {
            if let Some(key) = self.activate_key {
                let Some(index) = self
                    .windows
                    .iter()
                    .position(|window| window.spec.key == key)
                else {
                    self.error = Some(format!("activation window {key} is missing"));
                    return;
                };
                let Some(activation) = self.activation.clone() else {
                    return;
                };
                let Some(token) = self.activation_token.clone() else {
                    return;
                };
                activation.activate(token, &self.windows[index].surface);
            }
            self.live_activation_sent = true;
            self.live_activation_at = Some(now);
            self.write_state();
            return;
        }
        // activation configureがclientへ届くのを待ってからcloseする。
        if self.live_activation_at.is_some_and(|sent_at| {
            now.saturating_duration_since(sent_at) < Duration::from_millis(300)
        }) {
            return;
        }
        if self.destroy_at.is_none() {
            let delay = std::env::var("FAKE_CLOSE_STACK_DESTROY_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(700);
            self.destroy_at = Some(now + Duration::from_millis(delay));
            return;
        }
        if now < self.destroy_at.expect("destroy deadline exists") {
            return;
        }
        let Some(index) = self
            .windows
            .iter()
            .position(|window| window.spec.key == self.target_key)
        else {
            self.error = Some(format!("target window {} is missing", self.target_key));
            return;
        };
        // roleだけを破棄する。wl_surfaceとbufferは残し、compositorがclosing
        // fade中もrendererからcontentを取得できるようにする。
        let surface = self.windows[index].surface.clone();
        self.windows[index].toplevel.destroy();
        self.windows[index].xdg_surface.destroy();
        // 同じWayland flushでdead roleのactivationも要求する。compositorは
        // dead windowを再focusしてはいけない。
        if let (Some(activation), Some(token)) =
            (self.activation.clone(), self.activation_token.clone())
        {
            activation.activate(token, &surface);
            self.activation_sent = true;
        }
        self.destroyed = true;
        self.write_state();
    }

    fn write_state(&self) {
        let path =
            std::env::var("FAKE_CLOSE_STACK_STATE").unwrap_or_else(|_| STATE_PATH.to_string());
        let value = serde_json::json!({
            "ready": self.all_committed(),
            "destroyed": self.destroyed,
            "live_activation_sent": self.live_activation_sent,
            "activation_sent": self.activation_sent,
            "destroyed_window": self.target_key.to_string(),
            "output_width": OUTPUT_WIDTH,
            "output_height": OUTPUT_HEIGHT,
            "windows": self.windows.iter().map(|window| serde_json::json!({
                "key": window.spec.key.to_string(),
                "title": window.spec.title,
                "x": window.spec.x,
                "y": window.spec.y,
                "w": window.spec.width,
                "h": window.spec.height,
                "color": window.spec.color,
                "configure_count": window.configure_count,
                "last_activated": window.last_activated,
            })).collect::<Vec<_>>(),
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
        self.all_committed()
            && self.live_activation_sent
            && self.destroyed
            && self.activation_sent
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
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "xdg_activation_v1" => {
                    state.activation =
                        Some(registry.bind::<xdg_activation_v1::XdgActivationV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ));
                }
                _ => {}
            }
        }
        state.try_create_windows(qh);
        state.request_activation_token(qh);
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
            if let Some(index) = state
                .windows
                .iter()
                .position(|window| window.xdg_surface.id() == xdg.id())
            {
                state.commit_configured(index, qh);
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        toplevel: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { states, .. } = event {
            let activated = states
                .as_chunks::<4>()
                .0
                .iter()
                .any(|values| values[0] == xdg_toplevel::State::Activated as u8);
            if let Some(index) = state
                .windows
                .iter()
                .position(|window| window.toplevel.id() == toplevel.id())
            {
                let window = &mut state.windows[index];
                window.configure_count = window.configure_count.saturating_add(1);
                window.last_activated = Some(activated);
                state.write_state();
            }
        }
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for State {
    fn event(
        state: &mut Self,
        _token: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.activation_token = Some(token);
            state.write_state();
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore xdg_activation_v1::XdgActivationV1);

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
        eprintln!("fake-close-stack: failed: {error}");
        std::process::exit(1);
    }

    let timeout = std::env::var("FAKE_CLOSE_STACK_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(15);
    let hold = std::env::var("FAKE_CLOSE_STACK_HOLD_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(5);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut failed = None;
    while Instant::now() < deadline {
        state.maybe_destroy_target(Instant::now());
        if state.succeeded() {
            break;
        }
        let wait_deadline = (Instant::now() + Duration::from_millis(100)).min(deadline);
        match wait_for_event(&mut queue, &mut state, wait_deadline) {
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
            let wait_deadline = (Instant::now() + Duration::from_millis(100)).min(hold_deadline);
            if wait_for_event(&mut queue, &mut state, wait_deadline).is_err() {
                break;
            }
        }
        state.write_state();
        std::process::exit(0);
    }

    state
        .error
        .get_or_insert_with(|| "timeout waiting for close-stack state".to_string());
    state.write_state();
    eprintln!(
        "fake-close-stack: failed: committed={} destroyed={} error={:?}",
        state.all_committed(),
        state.destroyed,
        state.error
    );
    std::process::exit(1);
}
