//! `wp_pointer_constraints_v1` の最小protocol回帰client。
//!
//! full-outputのlayer surfaceをpointer focusに入れない状態でpersistent lockを
//! requestし、`locked` event後にabsolute motionが whilst relative motionだけ
//! 届くことを確認する。状態markerは `FAKE_POINTER_CONSTRAINTS_STATE` へ書く。
//!
//! 使い方:
//!   WAYLAND_DISPLAY=wayland-misty-0 cargo run --example fake-pointer-constraints

use std::{
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    os::unix::io::{AsFd, AsRawFd, FromRawFd},
    time::{Duration, Instant},
};

use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols::wp::{
    pointer_constraints::zv1::client::{
        zwp_confined_pointer_v1::{self, ZwpConfinedPointerV1},
        zwp_locked_pointer_v1::{self, ZwpLockedPointerV1},
        zwp_pointer_constraints_v1,
        zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    },
    relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, zwp_relative_pointer_v1,
        zwp_relative_pointer_v1::ZwpRelativePointerV1,
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

const STATE_PATH: &str = "/tmp/fake-pointer-constraints.state";

#[derive(Debug)]
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    output: Option<wl_output::WlOutput>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    relative_pointer: Option<ZwpRelativePointerV1>,
    relative_manager: Option<ZwpRelativePointerManagerV1>,
    constraints: Option<ZwpPointerConstraintsV1>,
    layer_shell: Option<ZwlrLayerShellV1>,

    surface: Option<wl_surface::WlSurface>,
    layer_surface: Option<ZwlrLayerSurfaceV1>,
    locked_pointer: Option<ZwpLockedPointerV1>,
    confined_pointer: Option<ZwpConfinedPointerV1>,
    /// `confined` modeではconfine_pointerを、defaultではlock_pointerを要求する。
    confined_mode: bool,
    /// 任意: constraint に渡す領域 (x,y,w,h)。省略時は surface 全体。
    region_rect: Option<(i32, i32, i32, i32)>,
    /// confined modeで完了判定まで待つrelative delta。
    expected_relative: Option<(f64, f64)>,
    /// locked後にsurfaceをunmapし、motionが送られないことを検証する。
    unmap_mode: bool,

    shm_file: Option<File>,
    shm_pool: Option<wl_shm_pool::WlShmPool>,
    buffer: Option<wl_buffer::WlBuffer>,

    layer_configured: bool,
    constraint_requested: bool,
    /// constraint requestとsurface commitをserverが処理済みか。
    constraint_synced: bool,
    locked: bool,
    unlocked_count: u32,
    confined: bool,
    unconfined_count: u32,
    enter_count: u32,
    motion_count: u32,
    motion_after_lock: u32,
    motion_after_confined: u32,
    /// unmap後に受信した`wl_pointer.motion`。
    motion_after_unmap: u32,
    relative_count: u32,
    relative_after_lock: u32,
    relative_after_confined: u32,
    relative_after_unmap: u32,
    locked_relative_deltas: Vec<(f64, f64)>,
    locked_relative_unaccel_deltas: Vec<(f64, f64)>,
    confined_relative_deltas: Vec<(f64, f64)>,
    confined_relative_unaccel_deltas: Vec<(f64, f64)>,
    last_delta: Option<(f64, f64)>,
    last_delta_unaccel: Option<(f64, f64)>,
    /// null-buffer commitを送信済みか。
    unmap_requested: bool,
    /// locked constraintがunmapで解除されたことを受信したか。
    unmapped: bool,
    error: Option<String>,
}

impl State {
    fn new() -> Self {
        let confined_mode = std::env::var("FAKE_POINTER_CONSTRAINTS_MODE")
            .map(|value| value.trim().eq_ignore_ascii_case("confined"))
            .unwrap_or(false);
        let region_rect = std::env::var("FAKE_POINTER_CONSTRAINTS_REGION")
            .ok()
            .and_then(|value| {
                let values: Vec<i32> = value
                    .split(',')
                    .map(|part| part.trim().parse().ok())
                    .collect::<Option<Vec<_>>>()?;
                (values.len() == 4).then(|| (values[0], values[1], values[2], values[3]))
            });
        let expected_relative = std::env::var("FAKE_POINTER_CONSTRAINTS_EXPECTED_RELATIVE")
            .ok()
            .and_then(|value| {
                let (dx, dy) = value.split_once(',')?;
                Some((dx.trim().parse().ok()?, dy.trim().parse().ok()?))
            });
        let unmap_mode = std::env::var("FAKE_POINTER_CONSTRAINTS_UNMAP")
            .map(|value| value.trim() == "1" || value.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        Self {
            compositor: None,
            shm: None,
            output: None,
            seat: None,
            pointer: None,
            relative_pointer: None,
            relative_manager: None,
            constraints: None,
            layer_shell: None,
            surface: None,
            layer_surface: None,
            locked_pointer: None,
            confined_pointer: None,
            confined_mode,
            region_rect,
            expected_relative,
            unmap_mode,
            shm_file: None,
            shm_pool: None,
            buffer: None,
            layer_configured: false,
            constraint_requested: false,
            constraint_synced: false,
            locked: false,
            unlocked_count: 0,
            confined: false,
            unconfined_count: 0,
            enter_count: 0,
            motion_count: 0,
            motion_after_lock: 0,
            motion_after_confined: 0,
            motion_after_unmap: 0,
            relative_count: 0,
            relative_after_lock: 0,
            relative_after_confined: 0,
            relative_after_unmap: 0,
            locked_relative_deltas: Vec::new(),
            locked_relative_unaccel_deltas: Vec::new(),
            confined_relative_deltas: Vec::new(),
            confined_relative_unaccel_deltas: Vec::new(),
            last_delta: None,
            last_delta_unaccel: None,
            unmap_requested: false,
            unmapped: false,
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
            Layer::Overlay,
            "fake-pointer-constraints".to_string(),
            qh,
            (),
        );
        layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer_surface.set_size(0, 0);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);

        // Configureなしでcommitして、 compositorへrole/commitを通知する。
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
        if let (Some(pointer), Some(manager)) =
            (self.pointer.as_ref(), self.relative_manager.as_ref())
        {
            if self.relative_pointer.is_none() {
                self.relative_pointer = Some(manager.get_relative_pointer(pointer, qh, ()));
            }
        }
        self.try_request_constraint(qh);
    }

    fn try_request_constraint(&mut self, qh: &QueueHandle<Self>) {
        if self.constraint_requested {
            return;
        }
        // focus取得前のpendingを確実に作るため、configure済みsurfaceだけを
        // request対象にする。pointerはこの時点ではまだfocusされていない。
        if !self.layer_configured {
            return;
        }
        let (Some(constraints), Some(surface), Some(pointer)) = (
            self.constraints.as_ref(),
            self.surface.as_ref(),
            self.pointer.as_ref(),
        ) else {
            return;
        };
        let region = self.region_rect.map(|(x, y, width, height)| {
            let region = self
                .compositor
                .as_ref()
                .expect("compositor bound when layer exists")
                .create_region(qh, ());
            region.add(x, y, width.max(1), height.max(1));
            region
        });
        if self.confined_mode {
            let confined = constraints.confine_pointer(
                surface,
                pointer,
                region.as_ref(),
                zwp_pointer_constraints_v1::Lifetime::Persistent,
                qh,
                (),
            );
            self.confined_pointer = Some(confined);
        } else {
            let locked = constraints.lock_pointer(
                surface,
                pointer,
                region.as_ref(),
                zwp_pointer_constraints_v1::Lifetime::Persistent,
                qh,
                (),
            );
            self.locked_pointer = Some(locked);
        }
        if let Some(region) = region {
            region.destroy();
        }
        self.constraint_requested = true;
        self.write_state();
    }

    fn create_buffer(
        &mut self,
        width: u32,
        height: u32,
        qh: &QueueHandle<Self>,
    ) -> Option<wl_buffer::WlBuffer> {
        let shm = self.shm.as_ref()?;
        let width = width.clamp(1, i32::MAX as u32) as usize;
        let height = height.clamp(1, i32::MAX as u32) as usize;
        let stride = width * 4;
        let size = stride * height;

        let fd = unsafe {
            libc::memfd_create(
                c"misty-fake-pointer-constraints".as_ptr(),
                libc::MFD_CLOEXEC,
            )
        };
        if fd < 0 {
            self.error = Some(std::io::Error::last_os_error().to_string());
            return None;
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        if file.set_len(size as u64).is_err() {
            self.error = Some("shm ftruncate failed".to_string());
            return None;
        }
        file.seek(SeekFrom::Start(0)).ok()?;
        let mut pixels = vec![0_u8; size];
        for index in 0..width * height {
            let x = index % width;
            let y = index / width;
            let offset = index * 4;
            // 斜めの縞。buffer内容を随手生成せず、motion方向を目視できるようにする。
            pixels[offset] = ((x * 255 / width.max(1)) & 0xff) as u8;
            pixels[offset + 1] = ((y * 255 / height.max(1)) & 0xff) as u8;
            pixels[offset + 2] = 0x40;
            pixels[offset + 3] = 0xff;
        }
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
        let path = std::env::var("FAKE_POINTER_CONSTRAINTS_STATE")
            .unwrap_or_else(|_| STATE_PATH.to_string());
        let value = serde_json::json!({
            "ready": self.layer_configured && self.constraint_requested && self.constraint_synced,
            "has_compositor": self.compositor.is_some(),
            "has_shm": self.shm.is_some(),
            "has_output": self.output.is_some(),
            "has_seat": self.seat.is_some(),
            "has_pointer": self.pointer.is_some(),
            "has_relative_pointer": self.relative_pointer.is_some(),
            "has_constraints": self.constraints.is_some(),
            "has_layer_shell": self.layer_shell.is_some(),
            "layer_configured": self.layer_configured,
            "constraint_requested": self.constraint_requested,
            "mode": if self.confined_mode { "confined" } else { "locked" },
            "expected_relative": self.expected_relative,
            "locked": self.locked,
            "unlocked_count": self.unlocked_count,
            "confined": self.confined,
            "unconfined_count": self.unconfined_count,
            "enter_count": self.enter_count,
            "motion_count": self.motion_count,
            "motion_after_lock": self.motion_after_lock,
            "motion_after_confined": self.motion_after_confined,
            "motion_after_unmap": self.motion_after_unmap,
            "relative_count": self.relative_count,
            "relative_after_lock": self.relative_after_lock,
            "relative_after_confined": self.relative_after_confined,
            "relative_after_unmap": self.relative_after_unmap,
            "locked_relative_deltas": self.locked_relative_deltas,
            "locked_relative_unaccel_deltas": self.locked_relative_unaccel_deltas,
            "confined_relative_deltas": self.confined_relative_deltas,
            "confined_relative_unaccel_deltas": self.confined_relative_unaccel_deltas,
            "last_delta": self.last_delta,
            "last_delta_unaccel": self.last_delta_unaccel,
            "unmap_requested": self.unmap_requested,
            "unmapped": self.unmapped,
            "error": self.error,
        });
        let tmp = format!("{path}.{}.tmp", std::process::id());
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    /// locked eventとrelative motionを確認したら、surfaceをunmapする。
    ///
    /// null-buffer commitはconstraintを解除する。解除処理の途中で
    /// `wl_pointer.motion`が送 shouldn’t be sent while the lock is active.
    fn try_unmap(&mut self) {
        if !self.unmap_mode || self.unmap_requested || !self.locked {
            return;
        }
        // Wait for the explicit relative motion sent by the test after lock
        // activation. Absolute motion probes that arrive after the lock also
        // produce zero relative events, so triggering unmap on any relative
        // event races with the explicit one under slow scheduler timing.
        if self.relative_after_lock == 0
            || self
                .expected_relative
                .is_some_and(|expected| !self.locked_relative_deltas.contains(&expected))
        {
            return;
        }
        let Some(surface) = self.surface.as_ref() else {
            return;
        };
        surface.attach(None, 0, 0);
        surface.commit();
        self.unmap_requested = true;
        self.write_state();
    }

    fn succeeded(&self) -> bool {
        let constraint_ok = if self.confined_mode {
            let expected_relative_seen = self
                .expected_relative
                .is_none_or(|expected| self.confined_relative_deltas.contains(&expected));
            self.confined
                && self.relative_after_confined > 0
                && expected_relative_seen
                && self.unconfined_count == 0
        } else if self.unmap_mode {
            self.unmapped
                && !self.locked
                && self.unlocked_count == 1
                && self.relative_after_lock > 0
                && self.motion_after_lock == 0
                && self.motion_after_unmap == 0
        } else {
            self.locked
                && self.relative_after_lock > 0
                && self.motion_after_lock == 0
                && self.unlocked_count == 0
        };
        constraint_ok && self.error.is_none()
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
                "wl_output" if state.output.is_none() => {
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
                "zwp_pointer_constraints_v1" => {
                    state.constraints = Some(registry.bind::<ZwpPointerConstraintsV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "zwp_relative_pointer_manager_v1" => {
                    state.relative_manager =
                        Some(registry.bind::<ZwpRelativePointerManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell =
                        Some(registry.bind::<ZwlrLayerShellV1, _, _>(name, version.min(5), qh, ()));
                }
                _ => return,
            }
            state.try_create_layer(qh);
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
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { .. } => {
                state.enter_count = state.enter_count.saturating_add(1);
            }
            wl_pointer::Event::Motion { .. } => {
                if state.unmapped {
                    state.motion_after_unmap = state.motion_after_unmap.saturating_add(1);
                    state.error = Some("motion received after lock surface unmap".to_string());
                } else if state.locked {
                    state.motion_after_lock = state.motion_after_lock.saturating_add(1);
                    if state.unmap_mode {
                        state.error =
                            Some("motion received while pointer lock was still active".to_string());
                    }
                } else if state.confined {
                    state.motion_after_confined = state.motion_after_confined.saturating_add(1);
                } else {
                    state.motion_count = state.motion_count.saturating_add(1);
                }
            }
            _ => {}
        }
        state.write_state();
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
                let Some(buffer) = state.create_buffer(width, height, qh) else {
                    return;
                };
                if let Some(surface) = state.surface.as_ref() {
                    surface.attach(Some(&buffer), 0, 0);
                    surface.damage_buffer(
                        0,
                        0,
                        width.clamp(1, i32::MAX as u32) as i32,
                        height.clamp(1, i32::MAX as u32) as i32,
                    );
                    surface.commit();
                }
                state.buffer = Some(buffer);
                state.layer_configured = true;
                state.try_request_constraint(qh);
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

impl Dispatch<ZwpLockedPointerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_locked_pointer_v1::Event::Locked => {
                state.locked = true;
            }
            zwp_locked_pointer_v1::Event::Unlocked => {
                state.unlocked_count = state.unlocked_count.saturating_add(1);
                state.locked = false;
                if state.unmap_mode {
                    state.unmapped = true;
                }
            }
            _ => {}
        }
        state.write_state();
    }
}

impl Dispatch<ZwpConfinedPointerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpConfinedPointerV1,
        event: zwp_confined_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_confined_pointer_v1::Event::Confined => {
                state.confined = true;
            }
            zwp_confined_pointer_v1::Event::Unconfined => {
                state.unconfined_count = state.unconfined_count.saturating_add(1);
            }
            _ => {}
        }
        state.write_state();
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion {
            dx,
            dy,
            dx_unaccel,
            dy_unaccel,
            ..
        } = event
        {
            state.relative_count = state.relative_count.saturating_add(1);
            if state.unmapped {
                state.relative_after_unmap = state.relative_after_unmap.saturating_add(1);
            } else if state.locked {
                state.relative_after_lock = state.relative_after_lock.saturating_add(1);
                state.locked_relative_deltas.push((dx, dy));
                state
                    .locked_relative_unaccel_deltas
                    .push((dx_unaccel, dy_unaccel));
                state.last_delta = Some((dx, dy));
                state.last_delta_unaccel = Some((dx_unaccel, dy_unaccel));
            } else if state.confined {
                state.relative_after_confined = state.relative_after_confined.saturating_add(1);
                state.confined_relative_deltas.push((dx, dy));
                state
                    .confined_relative_unaccel_deltas
                    .push((dx_unaccel, dy_unaccel));
                state.last_delta = Some((dx, dy));
                state.last_delta_unaccel = Some((dx_unaccel, dy_unaccel));
            }
        }
        state.write_state();
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_region::WlRegion);
delegate_noop!(State: ignore ZwlrLayerShellV1);
delegate_noop!(State: ignore ZwpPointerConstraintsV1);
delegate_noop!(State: ignore ZwpRelativePointerManagerV1);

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

/// Wayland socketをtimeout付きで待ってeventを読み込む。
///
/// `dispatch_pending()` はsocketをreadしないため、これだけではregistryや
/// configure eventが永久に届かない。read guardを先に作ってからsocketをpollし、
/// readinessがあればguard自身にreadさせる。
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
        // 前回のread backlogを先にdispatchする必要がある。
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

    // registry globalを確実に取得し、surface/constraint生成準備を始める。
    if let Err(error) = queue.roundtrip(&mut state) {
        state.error = Some(format!("registry roundtrip failed: {error}"));
        state.write_state();
        eprintln!("fake-pointer-constraints: failed: {error}");
        std::process::exit(1);
    }
    state.write_state();

    let timeout = std::env::var("FAKE_POINTER_CONSTRAINTS_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(15);
    let hold = std::env::var("FAKE_POINTER_CONSTRAINTS_HOLD_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let deadline = Instant::now() + Duration::from_secs(timeout);

    let mut failed = None;
    while Instant::now() < deadline {
        // readyを通知する前に、surface commitとconstraint requestがserver側で
        // 処理済みであることをroundtripで確認する。これを省略すると、clientが
        // 作成直後のlayer geometryをまだ持たない状態でfocus/activationを試し、
        // locked eventとrelative eventの順序がraceになる。
        if state.constraint_requested && !state.constraint_synced {
            if let Err(error) = queue.roundtrip(&mut state) {
                failed = Some(format!("constraint sync roundtrip failed: {error}"));
                break;
            }
            state.constraint_synced = true;
            state.write_state();
        }
        match wait_for_event(&mut queue, &mut state, deadline) {
            Ok(_) => {
                state.try_unmap();
                if state.succeeded() || state.error.is_some() {
                    break;
                }
            }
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
        .get_or_insert_with(|| "timeout waiting for locked + relative motion".to_string());
    state.write_state();
    eprintln!(
        "fake-pointer-constraints: failed: locked={} relative={} motion_after_lock={} unlocked={} error={:?}",
        state.locked,
        state.relative_count,
        state.motion_after_lock,
        state.unlocked_count,
        state.error
    );
    std::process::exit(1);
}
