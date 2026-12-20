//! 外部 layer-shell クライアント (通知デーモン等) の回帰検証用 fake client。
//!
//! 設定した anchor/size で wlr-layer-shell surface を作成し、configure 後に
//! shm buffer を commit して frame callback を要求する。pointer 入力
//! (`enter` / `motion` / `button`) を記録し、`FAKE_LAYER_DISMISS_ON_CLICK=1`
//! のとき左ボタン押下で layer surface を破棄する。状態は JSON ファイルへ
//! 書き出すため、compositor の `/api/layers` と突き合わせて検証できる。
//!
//! 使い方:
//!   WAYLAND_DISPLAY=wayland-misty-0 \
//!   FAKE_LAYER_STATE=/tmp/fake-layer.state \
//!   cargo run --example fake-layer-shell
//!
//! 環境変数:
//! - `FAKE_LAYER_STATE`: 状態 JSON の出力先 (既定 `/tmp/fake-layer-shell.state`)
//! - `FAKE_LAYER_ANCHOR`: `top-right` 等のカンマ区切り anchor (既定 `top-right`)
//! - `FAKE_LAYER_OUTPUT_INDEX`: bind する `wl_output` global の添字 (既定 0)。
//!   マルチ出力で2番目以降の出力へ layer surface を置く検証に使う。
//! - `FAKE_LAYER_LAYER`: `overlay` / `top` / `bottom` / `background` (既定 `overlay`)
//! - `FAKE_LAYER_NAMESPACE`: namespace (既定 `fake-layer-shell`)
//! - `FAKE_LAYER_WIDTH` / `FAKE_LAYER_HEIGHT`: 要求サイズ (既定 400x100)
//! - `FAKE_LAYER_EXCLUSIVE_ZONE`: 排他ゾーン px (既定 0。負値は layer-shell の
//!   `-1` 等をそのまま渡す)
//! - `FAKE_LAYER_KEYBOARD_EXCLUSIVE`: `1` で keyboard interactivity を exclusive にする
//! - `FAKE_LAYER_DISMISS_ON_CLICK`: `1` で左ボタン押下時に surface を破棄
//! - `FAKE_LAYER_TIMEOUT_SECONDS`: 自動終了までの秒数 (既定 30)

use std::{
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    os::unix::io::{AsFd, AsRawFd, FromRawFd},
    time::{Duration, Instant},
};

use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry,
        wl_seat, wl_shm, wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

const DEFAULT_STATE_PATH: &str = "/tmp/fake-layer-shell.state";
const BTN_LEFT: u32 = 272;

#[derive(Debug)]
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    output: Option<wl_output::WlOutput>,
    /// bind 対象の `wl_output` global 添字。
    output_index: usize,
    /// これまでに広告された `wl_output` global の数。
    output_seen: usize,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    layer_shell: Option<ZwlrLayerShellV1>,

    surface: Option<wl_surface::WlSurface>,
    layer_surface: Option<ZwlrLayerSurfaceV1>,
    shm_file: Option<File>,
    shm_pool: Option<wl_shm_pool::WlShmPool>,
    buffer: Option<wl_buffer::WlBuffer>,
    frame_callback: Option<wl_callback::WlCallback>,

    /// 要求する anchor (設定から生成)。
    anchor: Anchor,
    /// 要求する layer。
    layer: Layer,
    namespace: String,
    width: u32,
    height: u32,
    exclusive_zone: i32,
    keyboard_exclusive: bool,
    dismiss_on_click: bool,

    configured: bool,
    /// 初期 configure で確定したサイズ。
    configured_width: u32,
    configured_height: u32,
    frame_callbacks_done: u32,
    enter_count: u32,
    motion_count: u32,
    button_press_count: u32,
    button_release_count: u32,
    key_press_count: u32,
    key_release_count: u32,
    last_key: Option<u32>,
    last_button: Option<u32>,
    last_pointer: Option<(f64, f64)>,
    /// 左ボタン押下で layer surface を破棄したか。
    unmapped: bool,
    /// 破棄を roundtrip で server に反映済みか。
    unmap_synced: bool,
    error: Option<String>,
}

fn env_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

fn parse_anchor(value: &str) -> Option<Anchor> {
    let mut anchor = Anchor::empty();
    for token in value.split([',', '|', ' ']) {
        match token.trim().to_ascii_lowercase().as_str() {
            "" => continue,
            "top" => anchor |= Anchor::Top,
            "bottom" => anchor |= Anchor::Bottom,
            "left" => anchor |= Anchor::Left,
            "right" => anchor |= Anchor::Right,
            _ => return None,
        }
    }
    Some(anchor)
}

fn parse_layer(value: &str) -> Option<Layer> {
    match value.trim().to_ascii_lowercase().as_str() {
        "background" => Some(Layer::Background),
        "bottom" => Some(Layer::Bottom),
        "top" => Some(Layer::Top),
        "overlay" => Some(Layer::Overlay),
        _ => None,
    }
}

impl State {
    fn new() -> Self {
        let anchor = std::env::var("FAKE_LAYER_ANCHOR")
            .ok()
            .and_then(|value| parse_anchor(&value))
            .unwrap_or(Anchor::Top | Anchor::Right);
        let layer = std::env::var("FAKE_LAYER_LAYER")
            .ok()
            .and_then(|value| parse_layer(&value))
            .unwrap_or(Layer::Overlay);
        let dismiss_on_click = std::env::var("FAKE_LAYER_DISMISS_ON_CLICK")
            .map(|value| value.trim() == "1" || value.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let keyboard_exclusive = std::env::var("FAKE_LAYER_KEYBOARD_EXCLUSIVE")
            .map(|value| value.trim() == "1" || value.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        Self {
            compositor: None,
            shm: None,
            output: None,
            output_index: std::env::var("FAKE_LAYER_OUTPUT_INDEX")
                .ok()
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0),
            output_seen: 0,
            seat: None,
            pointer: None,
            keyboard: None,
            layer_shell: None,
            surface: None,
            layer_surface: None,
            shm_file: None,
            shm_pool: None,
            buffer: None,
            frame_callback: None,
            anchor,
            layer,
            namespace: std::env::var("FAKE_LAYER_NAMESPACE")
                .unwrap_or_else(|_| "fake-layer-shell".to_string()),
            width: env_u32("FAKE_LAYER_WIDTH", 400),
            height: env_u32("FAKE_LAYER_HEIGHT", 100),
            exclusive_zone: std::env::var("FAKE_LAYER_EXCLUSIVE_ZONE")
                .ok()
                .and_then(|value| value.trim().parse::<i32>().ok())
                .unwrap_or(0),
            keyboard_exclusive,
            dismiss_on_click,
            configured: false,
            configured_width: 0,
            configured_height: 0,
            frame_callbacks_done: 0,
            enter_count: 0,
            motion_count: 0,
            button_press_count: 0,
            button_release_count: 0,
            key_press_count: 0,
            key_release_count: 0,
            last_key: None,
            last_button: None,
            last_pointer: None,
            unmapped: false,
            unmap_synced: false,
            error: None,
        }
    }

    fn try_create_layer(&mut self, qh: &QueueHandle<Self>) {
        if self.surface.is_some() {
            return;
        }
        let (Some(compositor), Some(layer_shell), Some(output)) = (
            self.compositor.as_ref(),
            self.layer_shell.as_ref(),
            self.output.as_ref(),
        ) else {
            return;
        };

        let surface = compositor.create_surface(qh, ());
        let layer_surface = layer_shell.get_layer_surface(
            &surface,
            Some(output),
            self.layer,
            self.namespace.clone(),
            qh,
            (),
        );
        layer_surface.set_anchor(self.anchor);
        layer_surface.set_size(self.width, self.height);
        layer_surface.set_keyboard_interactivity(if self.keyboard_exclusive {
            KeyboardInteractivity::Exclusive
        } else {
            KeyboardInteractivity::None
        });
        layer_surface.set_exclusive_zone(self.exclusive_zone);
        // Configure なしで commit して role を確定する。
        surface.commit();
        self.surface = Some(surface);
        self.layer_surface = Some(layer_surface);
        self.write_state();
    }

    fn try_create_pointer(&mut self, qh: &QueueHandle<Self>) {
        let Some(seat) = self.seat.as_ref() else {
            return;
        };
        if self.pointer.is_none() {
            self.pointer = Some(seat.get_pointer(qh, ()));
        }
        if self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }

    fn create_buffer(
        &mut self,
        width: u32,
        height: u32,
        qh: &QueueHandle<Self>,
    ) -> Option<wl_buffer::WlBuffer> {
        let shm = self.shm.as_ref()?;
        let width = width.max(1) as usize;
        let height = height.max(1) as usize;
        let stride = width * 4;
        let size = stride * height;

        let fd =
            unsafe { libc::memfd_create(c"misty-fake-layer-shell".as_ptr(), libc::MFD_CLOEXEC) };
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
        let pixels = vec![0x40_u8; size];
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
        self.shm_file = Some(file);
        self.shm_pool = Some(pool);
        Some(buffer)
    }

    fn write_state(&self) {
        let path =
            std::env::var("FAKE_LAYER_STATE").unwrap_or_else(|_| DEFAULT_STATE_PATH.to_string());
        let value = serde_json::json!({
            "ready": self.configured && self.frame_callbacks_done > 0,
            "configured": self.configured,
            "configured_width": self.configured_width,
            "configured_height": self.configured_height,
            "frame_callbacks_done": self.frame_callbacks_done,
            "enter_count": self.enter_count,
            "motion_count": self.motion_count,
            "button_press_count": self.button_press_count,
            "button_release_count": self.button_release_count,
            "key_press_count": self.key_press_count,
            "key_release_count": self.key_release_count,
            "last_key": self.last_key,
            "last_button": self.last_button,
            "last_pointer": self.last_pointer,
            "unmapped": self.unmapped,
            "unmap_synced": self.unmap_synced,
            "output_index": self.output_index,
            "error": self.error,
        });
        let tmp = format!("{path}.{}.tmp", std::process::id());
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    fn dismiss(&mut self) {
        if let Some(layer_surface) = self.layer_surface.take() {
            layer_surface.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.unmapped = true;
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
                "wl_output" => {
                    let index = state.output_seen;
                    state.output_seen = state.output_seen.saturating_add(1);
                    if index != state.output_index || state.output.is_some() {
                        return;
                    }
                    state.output = Some(registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell =
                        Some(registry.bind::<ZwlrLayerShellV1, _, _>(name, version.min(5), qh, ()));
                }
                _ => return,
            }
            state.try_create_layer(qh);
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
                surface_x,
                surface_y,
                ..
            } => {
                state.enter_count = state.enter_count.saturating_add(1);
                state.last_pointer = Some((surface_x, surface_y));
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.motion_count = state.motion_count.saturating_add(1);
                state.last_pointer = Some((surface_x, surface_y));
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(button_state),
                ..
            } => {
                state.last_button = Some(button);
                match button_state {
                    wl_pointer::ButtonState::Pressed => {
                        state.button_press_count = state.button_press_count.saturating_add(1);
                        if state.dismiss_on_click && button == BTN_LEFT && !state.unmapped {
                            state.dismiss();
                            return;
                        }
                    }
                    wl_pointer::ButtonState::Released => {
                        state.button_release_count = state.button_release_count.saturating_add(1);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        state.write_state();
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
        if let wl_keyboard::Event::Key {
            key,
            state: WEnum::Value(key_state),
            ..
        } = event
        {
            state.last_key = Some(key);
            match key_state {
                wl_keyboard::KeyState::Pressed => {
                    state.key_press_count = state.key_press_count.saturating_add(1);
                }
                wl_keyboard::KeyState::Released => {
                    state.key_release_count = state.key_release_count.saturating_add(1);
                }
                _ => {}
            }
            state.write_state();
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer_surface.ack_configure(serial);
                if state.configured {
                    state.write_state();
                    return;
                }
                let width = width.max(1);
                let height = height.max(1);
                let Some(buffer) = state.create_buffer(width, height, qh) else {
                    return;
                };
                if let Some(surface) = state.surface.as_ref() {
                    surface.attach(Some(&buffer), 0, 0);
                    surface.damage_buffer(0, 0, width as i32, height as i32);
                    let callback = surface.frame(qh, ());
                    surface.commit();
                    state.frame_callback = Some(callback);
                }
                state.buffer = Some(buffer);
                state.configured = true;
                state.configured_width = width;
                state.configured_height = height;
                state.write_state();
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.error = Some("layer surface closed".to_string());
                state.write_state();
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_callbacks_done = state.frame_callbacks_done.saturating_add(1);
            state.write_state();
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore ZwlrLayerShellV1);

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

/// Wayland socket を timeout 付きで待って event を読み込む。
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
        eprintln!("fake-layer-shell: failed: {error}");
        std::process::exit(1);
    }
    state.write_state();

    let timeout = std::env::var("FAKE_LAYER_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(30);
    let deadline = Instant::now() + Duration::from_secs(timeout);

    while Instant::now() < deadline {
        match wait_for_event(&mut queue, &mut state, deadline) {
            Ok(_) => {
                if state.unmapped && !state.unmap_synced {
                    if let Err(error) = queue.roundtrip(&mut state) {
                        state.error = Some(format!("unmap sync roundtrip failed: {error}"));
                        state.write_state();
                        break;
                    }
                    state.unmap_synced = true;
                    state.write_state();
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
