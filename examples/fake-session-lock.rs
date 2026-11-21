//! Minimal ext-session-lock-v1 regression client.
//!
//! The client binds every advertised output, requests the session lock, creates
//! one lock surface per output, and commits a scale-1 SHM buffer for every
//! initial configure.  A small state file records the result.

use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::io::{AsFd, AsRawFd},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use wayland_client::{
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool,
        wl_surface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::{
    ext::session_lock::v1::client::{
        ext_session_lock_manager_v1::{self, ExtSessionLockManagerV1},
        ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
        ext_session_lock_v1::{self, ExtSessionLockV1},
    },
    wp::viewporter::client::{wp_viewport, wp_viewporter},
};

const DEFAULT_STATE_PATH: &str = "/tmp/fake-session-lock.state";
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const SHM_CHUNK_SIZE: usize = 64 * 1024;
/// denied lock objectのlock surfaceを通常surface配列と区別するindex。
const DENIED_SURFACE_INDEX: usize = usize::MAX;

static NEXT_SHM_FILE: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct State {
    manager: Option<ExtSessionLockManagerV1>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    shm_formats: Vec<wl_shm::Format>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    outputs: Vec<wl_output::WlOutput>,

    // Keep the request-created lock alive until the connection is closed.
    _lock: Option<ExtSessionLockV1>,
    /// 2個目のlock object。active lockへ影響しないことを確認する。
    denied_lock: Option<ExtSessionLockV1>,
    denied_finished: bool,
    denied_destroyed: bool,
    denied_surface_destroyed: bool,
    /// denied objectを破棄した後もactive lockがlockedのままであること。
    active_locked_after_denied_destroy: bool,
    surfaces: Vec<LockSurface>,
    surface_count: usize,
    configure_count: usize,

    locked: bool,
    finished: bool,
    retried_pending: bool,
    destroyed_resource: bool,
    /// lock-surface resourceだけをdestroyしたunderlying wl_surfaceを、
    /// 別lock surfaceとして再利用مودrole protocol errorになること。
    retained_surface_rejected: bool,
    /// 新規bufferをattachしないcommitを送り、protocol errorにならないこと。
    commit_without_new_buffer: bool,
    /// 空commit済みsurfaceをlock surfaceへ渡すとalready_constructedになること。
    already_constructed: bool,
    /// lock surfaceのframe callback完了数。
    frame_callbacks_done: usize,
    failure: Option<String>,
}

struct LockSurface {
    wl_surface: wl_surface::WlSurface,
    // Keep the request-created lock surface alive as well. A regression can
    // destroy only this protocol resource while retaining wl_surface.
    lock_surface: Option<ExtSessionLockSurfaceV1>,
    configures: u32,
    _frame_callback: Option<wl_callback::WlCallback>,
    /// source-only viewport regression用のviewport。
    viewport: Option<wp_viewport::WpViewport>,
    _buffer: Option<wl_buffer::WlBuffer>,
    _file: Option<fs::File>,
}

impl State {
    fn fail(&mut self, message: impl Into<String>) {
        if self.failure.is_none() {
            self.failure = Some(message.into());
        }
    }

    fn preferred_shm_format(&self) -> Option<wl_shm::Format> {
        if self.shm_formats.contains(&wl_shm::Format::Xrgb8888) {
            Some(wl_shm::Format::Xrgb8888)
        } else if self.shm_formats.contains(&wl_shm::Format::Argb8888) {
            Some(wl_shm::Format::Argb8888)
        } else {
            None
        }
    }

    fn ready(&self) -> bool {
        self.locked
            && !self.finished
            && self.surface_count == self.outputs.len()
            && self.surfaces.len() == self.outputs.len()
            && self.configure_count >= self.outputs.len()
            && self.surfaces.iter().all(|surface| surface.configures >= 1)
    }

    fn handle_configure(&mut self, index: usize, width: u32, height: u32, qh: &QueueHandle<Self>) {
        if index >= self.surfaces.len() {
            self.fail(format!("configure for unknown lock surface {index}"));
            return;
        }
        let surface = &mut self.surfaces[index];
        surface.configures = surface.configures.saturating_add(1);
        self.configure_count = self.configure_count.saturating_add(1);

        let Some(shm) = self.shm.clone() else {
            self.fail("wl_shm disappeared before configure");
            return;
        };
        let Some(format) = self.preferred_shm_format() else {
            self.fail("compositor advertised no supported wl_shm format");
            return;
        };

        // source-only viewport regressionでは、configure寸法と同じsource rectangle
        // を2倍bufferからcropする。旧実装はbuffer logical sizeへfallbackして
        // dimensions_mismatchにした。
        let source_only_viewport = env_flag("FAKE_SESSION_LOCK_SOURCE_VIEWPORT");
        let (buffer_width, buffer_height) = if source_only_viewport {
            let Some(buffer_width) = width.checked_mul(2) else {
                self.fail("source viewport width overflow");
                return;
            };
            let Some(buffer_height) = height.checked_mul(2) else {
                self.fail("source viewport height overflow");
                return;
            };
            (buffer_width, buffer_height)
        } else {
            (width, height)
        };
        let (file, buffer) = match create_shm_buffer(&shm, format, buffer_width, buffer_height, qh)
        {
            Ok(buffer) => buffer,
            Err(error) => {
                self.fail(error);
                return;
            }
        };

        if index >= self.surfaces.len() {
            self.fail(format!("lock surface {index} disappeared during configure"));
            return;
        }
        let surface = &mut self.surfaces[index];
        if let Some(viewport) = surface.viewport.as_ref() {
            viewport.set_source(0.0, 0.0, width as f64, height as f64);
        }
        // The configured dimensions are logical dimensions.  An explicit scale of
        // one therefore requires a buffer of exactly width x height pixels unless
        // a viewport crops/scales it.
        let frame_callback = if env_flag("FAKE_SESSION_LOCK_EXPECT_FRAME_CALLBACK") {
            Some(surface.wl_surface.frame(qh, index))
        } else {
            None
        };
        surface.wl_surface.set_buffer_scale(1);
        surface.wl_surface.attach(Some(&buffer), 0, 0);
        surface.wl_surface.commit();
        surface._frame_callback = frame_callback;
        surface._buffer = Some(buffer);
        surface._file = Some(file);
    }

    /// 現在のbufferを再attachせずcommitする。
    ///
    /// ext-session-lockの寸法検証は、pendingに新しいbufferがないcommitでも
    /// current bufferをeffective contentとして扱う必要がある。
    fn commit_without_new_buffer(&mut self) {
        if self.commit_without_new_buffer || self.surfaces.is_empty() {
            return;
        }
        for surface in &self.surfaces {
            surface.wl_surface.commit();
        }
        self.commit_without_new_buffer = true;
    }
}

fn env_flag(name: &str) -> bool {
    let Some(value) = env::var(name).ok() else {
        return false;
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" | "" => false,
        _ => false,
    }
}

fn create_lock_surfaces(
    state: &mut State,
    lock: &ExtSessionLockV1,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let compositor = state
        .compositor
        .clone()
        .ok_or("wl_compositor disappeared before lock surface creation")?;
    let viewporter = state.viewporter.clone();
    if env_flag("FAKE_SESSION_LOCK_SOURCE_VIEWPORT") && viewporter.is_none() {
        return Err("wp_viewporter is not advertised".to_string());
    }
    let outputs = state.outputs.clone();
    for (index, output) in outputs.iter().enumerate() {
        let wl_surface = compositor.create_surface(qh, ());
        if !wl_surface.is_alive() {
            return Err(format!("failed to create wl_surface for output {index}"));
        }
        let viewport = if env_flag("FAKE_SESSION_LOCK_SOURCE_VIEWPORT") {
            Some(
                viewporter
                    .as_ref()
                    .expect("viewporter checked above")
                    .get_viewport(&wl_surface, qh, ()),
            )
        } else {
            None
        };
        let lock_surface = lock.get_lock_surface(&wl_surface, output, qh, index);
        if !lock_surface.is_alive() {
            return Err(format!("failed to create lock surface for output {index}"));
        }

        state.surfaces.push(LockSurface {
            wl_surface,
            lock_surface: Some(lock_surface),
            configures: 0,
            _frame_callback: None,
            viewport,
            _buffer: None,
            _file: None,
        });
        state.surface_count += 1;
    }
    Ok(())
}

/// 先にcommitされたsurfaceをlock surfaceへ渡し、already_constructed
/// protocol errorになることを確認する。
fn exercise_already_constructed(
    state: &mut State,
    queue: &mut EventQueue<State>,
    conn: &Connection,
    manager: &ExtSessionLockManagerV1,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let lock = manager.lock(qh, ());
    if !lock.is_alive() {
        return Err("already-constructed lock request failed".to_string());
    }
    let compositor = state
        .compositor
        .clone()
        .ok_or("wl_compositor disappeared before already-constructed test")?;
    let output = state
        .outputs
        .first()
        .cloned()
        .ok_or("no output available for already-constructed test")?;
    let wl_surface = compositor.create_surface(qh, ());
    // bufferをattachしないcommit。surfaceがcommit済みという事実だけで
    // already_constructed protocol errorになる。
    wl_surface.commit();
    let lock_surface = lock.get_lock_surface(&wl_surface, &output, qh, 0);
    if !lock_surface.is_alive() {
        return Err("failed to create already-constructed lock surface".to_string());
    }

    let _ = queue.roundtrip(state);
    let error = conn
        .protocol_error()
        .ok_or("committed lock surface did not raise a protocol error")?;
    if error.code != 4 || error.object_interface != "ext_session_lock_v1" {
        return Err(format!(
            "expected ext_session_lock_v1 already_constructed (code 4), got {error:?}"
        ));
    }
    state.already_constructed = true;
    Ok(())
}

/// lock-surface protocol resourceだけをdestroyしたunderlying wl_surfaceを、
/// 同じactive lockへ再度渡してもrole protocol errorになることを確認する。
fn exercise_retained_surface_reuse(
    state: &mut State,
    queue: &mut EventQueue<State>,
    conn: &Connection,
    lock: &ExtSessionLockV1,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let wl_surface = state
        .surfaces
        .first()
        .map(|surface| surface.wl_surface.clone())
        .ok_or("no retained lock surface available for reuse test")?;
    let output = state
        .outputs
        .first()
        .cloned()
        .ok_or("no output available for retained-surface reuse test")?;
    let reused = lock.get_lock_surface(&wl_surface, &output, qh, 0);
    if !reused.is_alive() {
        return Err("failed to issue retained lock-surface reuse request".to_string());
    }

    let _ = queue.roundtrip(state);
    let error = conn
        .protocol_error()
        .ok_or("retained lock surface reuse did not raise a protocol error")?;
    if error.code != 2 || error.object_interface != "ext_session_lock_v1" {
        return Err(format!(
            "expected ext_session_lock_v1 role (code 2), got {error:?}"
        ));
    }
    state.retained_surface_rejected = true;
    Ok(())
}

/// active lockがある状態で2個目のlock objectをdeniedさせ、その破棄が
/// active sessionへ影響しないことを確認する。
fn exercise_denied_lock_object(
    state: &mut State,
    queue: &mut EventQueue<State>,
    conn: &Connection,
    manager: &ExtSessionLockManagerV1,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let denied = manager.lock(qh, ());
    if !denied.is_alive() {
        return Err("second ext_session_lock_v1.lock request failed".to_string());
    }
    state.denied_lock = Some(denied.clone());
    queue
        .roundtrip(state)
        .map_err(|error| format!("denied lock roundtrip failed: {error}"))?;
    if !state.denied_finished {
        return Err("denied lock object did not receive finished".to_string());
    }

    // denied objectにlock surfaceを作っても、active lockのsurface registryや
    // fallback outputには影響しない。configureをack/attachせずdestroyする。
    let compositor = state
        .compositor
        .clone()
        .ok_or("wl_compositor disappeared before denied surface creation")?;
    let output = state
        .outputs
        .first()
        .cloned()
        .ok_or("no output available for denied surface")?;
    let denied_wl_surface = compositor.create_surface(qh, ());
    let denied_surface =
        denied.get_lock_surface(&denied_wl_surface, &output, qh, DENIED_SURFACE_INDEX);
    if !denied_surface.is_alive() {
        return Err("failed to create denied lock surface".to_string());
    }
    queue
        .roundtrip(state)
        .map_err(|error| format!("denied surface roundtrip failed: {error}"))?;
    if let Some(error) = conn.protocol_error() {
        return Err(format!(
            "denied lock surface configure acknowledgement raised a protocol error: {error:?}"
        ));
    }

    denied_surface.destroy();
    state.denied_surface_destroyed = true;
    denied_wl_surface.destroy();
    denied.destroy();
    state.denied_destroyed = true;
    queue
        .roundtrip(state)
        .map_err(|error| format!("denied destroy roundtrip failed: {error}"))?;

    if state.finished {
        return Err("denied object affected the active lock lifecycle".to_string());
    }
    if !state.locked {
        return Err("active lock was lost after denied object destroy".to_string());
    }
    state.active_locked_after_denied_destroy = true;
    let report = Report::from_state(state, true, "locked-denied", None);
    let _ = write_state_marker(&state_path(), &report);
    Ok(())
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
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };

        match interface.as_str() {
            "ext_session_lock_manager_v1" => {
                if state.manager.is_none() {
                    state.manager = Some(registry.bind::<ExtSessionLockManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
            }
            "wl_compositor" => {
                if state.compositor.is_none() {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                }
            }
            "wl_shm" => {
                if state.shm.is_none() {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
                }
            }
            "wp_viewporter" => {
                if state.viewporter.is_none() {
                    state.viewporter = Some(registry.bind::<wp_viewporter::WpViewporter, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
            }
            "wl_output" => {
                let output =
                    registry.bind::<wl_output::WlOutput, _, _>(name, version.min(1), qh, ());
                state.outputs.push(output);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_shm::WlShm,
        event: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_shm::Event::Format {
            format: wayland_client::WEnum::Value(format),
        } = event
        {
            state.shm_formats.push(format);
        }
    }
}

impl Dispatch<ExtSessionLockManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtSessionLockManagerV1,
        _: ext_session_lock_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    // This interface has no object-creating events in version 1.
    wayland_client::event_created_child!(State, ExtSessionLockManagerV1, []);
}

impl Dispatch<ExtSessionLockV1, ()> for State {
    fn event(
        state: &mut Self,
        lock: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let is_denied = state
            .denied_lock
            .as_ref()
            .is_some_and(|denied| denied == lock);
        match event {
            ext_session_lock_v1::Event::Locked => {
                if is_denied {
                    state.fail("denied lock object unexpectedly received locked");
                    return;
                }
                state.locked = true;
                if env_flag("FAKE_SESSION_LOCK_COMMIT_WITHOUT_BUFFER") {
                    state.commit_without_new_buffer();
                }
                // hold中もE2Eからlocked状態を観測できるようinterim markerを書く。
                let report = Report::from_state(state, true, "locked", None);
                let _ = write_state_marker(&state_path(), &report);
            }
            ext_session_lock_v1::Event::Finished => {
                if is_denied {
                    state.denied_finished = true;
                } else {
                    state.finished = true;
                }
            }
            _ => {}
        }
    }

    // Request-created children are initialized by wayland-scanner's generated
    // request methods; this interface has no event-created children.
    wayland_client::event_created_child!(State, ExtSessionLockV1, []);
}

impl Dispatch<ExtSessionLockSurfaceV1, usize> for State {
    fn event(
        state: &mut Self,
        proxy: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        index: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            if *index == DENIED_SURFACE_INDEX {
                // denied objectのconfigureもserialを記録しており、clientは
                // 規則どおりackできる。bufferはcommitしない。
                proxy.ack_configure(serial);
                return;
            }
            proxy.ack_configure(serial);
            state.handle_configure(*index, width, height, qh);
        }
    }

    // There are no event-created children in ext-session-lock-surface-v1.
    wayland_client::event_created_child!(State, ExtSessionLockSurfaceV1, []);
}

impl Dispatch<wl_callback::WlCallback, usize> for State {
    fn event(
        state: &mut Self,
        _callback: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_callbacks_done = state.frame_callbacks_done.saturating_add(1);
        }
    }
}

wayland_client::delegate_noop!(State: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(State: ignore wl_output::WlOutput);
wayland_client::delegate_noop!(State: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(State: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(State: ignore wp_viewporter::WpViewporter);
wayland_client::delegate_noop!(State: ignore wp_viewport::WpViewport);

fn create_shm_buffer(
    shm: &wl_shm::WlShm,
    format: wl_shm::Format,
    width: u32,
    height: u32,
    qh: &QueueHandle<State>,
) -> Result<(fs::File, wl_buffer::WlBuffer), String> {
    let width = usize::try_from(width).map_err(|_| "configure width does not fit usize")?;
    let height = usize::try_from(height).map_err(|_| "configure height does not fit usize")?;
    if width == 0 || height == 0 {
        return Err(format!("invalid configure size {width}x{height}"));
    }

    let stride = width
        .checked_mul(4)
        .ok_or_else(|| "SHM stride overflow".to_string())?;
    let size = stride
        .checked_mul(height)
        .ok_or_else(|| "SHM buffer size overflow".to_string())?;
    let width = i32::try_from(width).map_err(|_| "configure width exceeds i32")?;
    let height = i32::try_from(height).map_err(|_| "configure height exceeds i32")?;
    let stride = i32::try_from(stride).map_err(|_| "SHM stride exceeds i32")?;
    let size = i32::try_from(size).map_err(|_| "SHM buffer size exceeds i32")?;

    let file = create_shm_file(size as usize, format)
        .map_err(|error| format!("create SHM file: {error}"))?;
    let pool = shm.create_pool(file.as_fd(), size, qh, ());
    if !pool.is_alive() {
        return Err("failed to create wl_shm_pool".to_string());
    }
    let buffer = pool.create_buffer(0, width, height, stride, format, qh, ());
    if !buffer.is_alive() {
        return Err("failed to create wl_buffer".to_string());
    }

    Ok((file, buffer))
}

fn create_shm_file(size: usize, format: wl_shm::Format) -> io::Result<fs::File> {
    let (path, mut file) = loop {
        let sequence = NEXT_SHM_FILE.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "fake-session-lock-{}-{sequence}.shm",
            std::process::id()
        ));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };

    let result = match format {
        wl_shm::Format::Argb8888 => write_opaque_argb(&mut file, size),
        _ => file.set_len(size as u64),
    };
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(error);
    }

    // The open descriptor remains valid after unlinking the directory entry.
    let _ = fs::remove_file(&path);
    Ok(file)
}

fn write_opaque_argb(file: &mut fs::File, size: usize) -> io::Result<()> {
    let mut chunk = vec![0_u8; SHM_CHUNK_SIZE];
    for byte in chunk.iter_mut().skip(3).step_by(4) {
        *byte = 0xff;
    }

    let mut remaining = size;
    while remaining != 0 {
        let count = remaining.min(chunk.len());
        file.write_all(&chunk[..count])?;
        remaining -= count;
    }
    Ok(())
}

#[derive(Debug)]
enum WaitError {
    Finished,
    Timeout,
    Failed(String),
}

fn wait_for_denied_finished(
    queue: &mut EventQueue<State>,
    state: &mut State,
) -> Result<(), WaitError> {
    queue
        .roundtrip(state)
        .map_err(|error| WaitError::Failed(format!("denied lock roundtrip failed: {error}")))?;
    queue
        .dispatch_pending(state)
        .map_err(|error| WaitError::Failed(format!("denied dispatch failed: {error}")))?;
    if state.denied_finished {
        Ok(())
    } else {
        Err(WaitError::Failed(
            "denied lock object did not receive finished".to_string(),
        ))
    }
}

fn wait_for_lock(queue: &mut EventQueue<State>, state: &mut State) -> Result<(), WaitError> {
    let deadline = Instant::now() + LOCK_TIMEOUT;

    loop {
        queue
            .dispatch_pending(state)
            .map_err(|error| WaitError::Failed(format!("dispatch failed: {error}")))?;

        if state.finished {
            return Err(WaitError::Finished);
        }
        if let Some(error) = state.failure.as_ref() {
            return Err(WaitError::Failed(error.clone()));
        }
        if state.ready() {
            return Ok(());
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(WaitError::Timeout);
        }

        queue
            .flush()
            .map_err(|error| WaitError::Failed(format!("flush failed: {error}")))?;

        let Some(guard) = queue.prepare_read() else {
            // The backend's inner queue needs dispatching before another read can
            // be prepared.  dispatch_pending() above normally handles this.
            std::thread::yield_now();
            continue;
        };

        let fd = guard.connection_fd().as_raw_fd();
        let mut poll_fd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout_ms = poll_timeout_ms(remaining);
        // SAFETY: poll_fd points to one valid pollfd for the duration of the call.
        let poll_result = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if poll_result == 0 {
            return Err(WaitError::Timeout);
        }
        if poll_result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(WaitError::Failed(format!("poll failed: {error}")));
        }
        if poll_fd.revents & libc::POLLIN == 0 {
            return Err(WaitError::Failed("Wayland socket closed".to_string()));
        }

        guard
            .read()
            .map_err(|error| WaitError::Failed(format!("Wayland read failed: {error}")))?;
    }
}

fn wait_for_frame_callbacks(
    queue: &mut EventQueue<State>,
    state: &mut State,
    expected: usize,
) -> Result<(), WaitError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        queue.dispatch_pending(state).map_err(|error| {
            WaitError::Failed(format!("frame callback dispatch failed: {error}"))
        })?;
        if state.frame_callbacks_done >= expected {
            return Ok(());
        }
        if let Some(error) = state.failure.as_ref() {
            return Err(WaitError::Failed(error.clone()));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(WaitError::Timeout);
        }
        queue
            .flush()
            .map_err(|error| WaitError::Failed(format!("frame callback flush failed: {error}")))?;
        let Some(guard) = queue.prepare_read() else {
            std::thread::yield_now();
            continue;
        };
        let fd = guard.connection_fd().as_raw_fd();
        let mut poll_fd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let poll_result = unsafe { libc::poll(&mut poll_fd, 1, poll_timeout_ms(remaining)) };
        if poll_result == 0 {
            return Err(WaitError::Timeout);
        }
        if poll_result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(WaitError::Failed(format!(
                "frame callback poll failed: {error}"
            )));
        }
        if poll_fd.revents & libc::POLLIN == 0 {
            return Err(WaitError::Failed("Wayland socket closed".to_string()));
        }
        guard.read().map_err(|error| {
            WaitError::Failed(format!("Wayland frame callback read failed: {error}"))
        })?;
    }
}

fn hold_locked(queue: &mut EventQueue<State>, state: &mut State, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if let Err(error) = queue.dispatch_pending(state) {
            eprintln!("fake-session-lock: dispatch during hold failed: {error}");
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn poll_timeout_ms(duration: Duration) -> i32 {
    let mut milliseconds = duration.as_millis();
    if !duration.subsec_nanos().is_multiple_of(1_000_000) {
        milliseconds = milliseconds.saturating_add(1);
    }
    milliseconds.min(i32::MAX as u128) as i32
}

struct Report {
    success: bool,
    status: &'static str,
    locked: bool,
    finished: bool,
    retried_pending: bool,
    destroyed_resource: bool,
    retained_surface_rejected: bool,
    commit_without_new_buffer: bool,
    already_constructed: bool,
    frame_callbacks_done: usize,
    denied_finished: bool,
    denied_destroyed: bool,
    denied_surface_destroyed: bool,
    active_locked_after_denied_destroy: bool,
    outputs: usize,
    surfaces: usize,
    configures: usize,
    detail: Option<String>,
}

impl Report {
    fn from_state(
        state: &State,
        success: bool,
        status: &'static str,
        detail: Option<String>,
    ) -> Self {
        Self {
            success,
            status,
            locked: state.locked,
            finished: state.finished,
            retried_pending: state.retried_pending,
            destroyed_resource: state.destroyed_resource,
            retained_surface_rejected: state.retained_surface_rejected,
            commit_without_new_buffer: state.commit_without_new_buffer,
            already_constructed: state.already_constructed,
            frame_callbacks_done: state.frame_callbacks_done,
            denied_finished: state.denied_finished,
            denied_destroyed: state.denied_destroyed,
            denied_surface_destroyed: state.denied_surface_destroyed,
            active_locked_after_denied_destroy: state.active_locked_after_denied_destroy,
            outputs: state.outputs.len(),
            surfaces: state.surface_count,
            configures: state.configure_count,
            detail,
        }
    }

    fn error(detail: impl Into<String>) -> Self {
        Self {
            success: false,
            status: "error",
            locked: false,
            finished: false,
            retried_pending: false,
            destroyed_resource: false,
            retained_surface_rejected: false,
            commit_without_new_buffer: false,
            already_constructed: false,
            frame_callbacks_done: 0,
            denied_finished: false,
            denied_destroyed: false,
            denied_surface_destroyed: false,
            active_locked_after_denied_destroy: false,
            outputs: 0,
            surfaces: 0,
            configures: 0,
            detail: Some(detail.into()),
        }
    }
}

fn run() -> Report {
    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(error) => return Report::error(format!("connect to Wayland: {error}")),
    };

    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = State::default();

    if let Err(error) = queue.roundtrip(&mut state) {
        return Report::from_state(
            &state,
            false,
            "error",
            Some(format!("registry roundtrip failed: {error}")),
        );
    }

    let Some(manager) = state.manager.clone() else {
        return Report::from_state(
            &state,
            false,
            "error",
            Some("ext_session_lock_manager_v1 is not advertised".to_string()),
        );
    };
    if env_flag("FAKE_SESSION_LOCK_DENIED_ONLY") {
        // 別clientのactive lockに対するdenied object。finishedを受けた後、
        // このclientを切断してもactive lockは維持されることをE2E側で確認する。
        let denied = manager.lock(&qh, ());
        if !denied.is_alive() {
            return Report::from_state(
                &state,
                false,
                "error",
                Some("denied-only ext_session_lock_v1.lock request failed".to_string()),
            );
        }
        state.denied_lock = Some(denied);
        return match wait_for_denied_finished(&mut queue, &mut state) {
            Ok(()) => Report::from_state(&state, true, "denied", None),
            Err(WaitError::Finished) => Report::from_state(
                &state,
                false,
                "error",
                Some("denied object was reported as the active lock".to_string()),
            ),
            Err(WaitError::Timeout) => Report::from_state(
                &state,
                false,
                "timeout",
                Some("timed out waiting for denied lock".to_string()),
            ),
            Err(WaitError::Failed(error)) => {
                Report::from_state(&state, false, "error", Some(error))
            }
        };
    }
    let Some(compositor) = state.compositor.clone() else {
        return Report::from_state(
            &state,
            false,
            "error",
            Some("wl_compositor is not advertised".to_string()),
        );
    };
    let Some(shm) = state.shm.clone() else {
        return Report::from_state(
            &state,
            false,
            "error",
            Some("wl_shm is not advertised".to_string()),
        );
    };
    if !manager.is_alive() || !compositor.is_alive() || !shm.is_alive() {
        return Report::from_state(
            &state,
            false,
            "error",
            Some("a required Wayland global could not be bound".to_string()),
        );
    }

    if env_flag("FAKE_SESSION_LOCK_EXPECT_ALREADY_CONSTRUCTED") {
        if let Err(error) =
            exercise_already_constructed(&mut state, &mut queue, &conn, &manager, &qh)
        {
            return Report::from_state(&state, false, "error", Some(error));
        }
        return Report::from_state(&state, true, "already-constructed", None);
    }

    // Request the lock immediately after discovering the initial globals.  No
    // event is dispatched between this request and creating all lock surfaces.
    let lock = manager.lock(&qh, ());
    if !lock.is_alive() {
        return Report::from_state(
            &state,
            false,
            "error",
            Some("ext_session_lock_v1.lock request failed".to_string()),
        );
    }
    state._lock = Some(lock.clone());

    if let Err(error) = create_lock_surfaces(&mut state, &lock, &qh) {
        return Report::from_state(&state, false, "error", Some(error));
    }

    let retry_pending = env_flag("FAKE_SESSION_LOCK_RETRY_PENDING");
    if retry_pending {
        // pending lock objectを明示的にdestroyする。最初のget_lock_surfaceで
        // output registryへentryが残る実装でも、同一connection/outputで再試行
        // できることを確認する。
        lock.destroy();
        for surface in &mut state.surfaces {
            if let Some(lock_surface) = surface.lock_surface.as_ref() {
                lock_surface.destroy();
            }
        }
        state._lock = None;
        if let Err(error) = queue.roundtrip(&mut state) {
            return Report::from_state(
                &state,
                false,
                "error",
                Some(format!("pending lock destroy roundtrip failed: {error}")),
            );
        }

        state.surfaces.clear();
        state.surface_count = 0;
        state.configure_count = 0;
        state.locked = false;
        state.finished = false;
        state.failure = None;
        state.retried_pending = true;

        let lock = manager.lock(&qh, ());
        if !lock.is_alive() {
            return Report::from_state(
                &state,
                false,
                "error",
                Some("second ext_session_lock_v1.lock request failed".to_string()),
            );
        }
        state._lock = Some(lock.clone());
        if let Err(error) = create_lock_surfaces(&mut state, &lock, &qh) {
            return Report::from_state(&state, false, "error", Some(error));
        }
    }

    match wait_for_lock(&mut queue, &mut state) {
        Ok(()) => {
            if env_flag("FAKE_SESSION_LOCK_EXPECT_FRAME_CALLBACK") {
                let expected = state.surfaces.len();
                if let Err(error) = wait_for_frame_callbacks(&mut queue, &mut state, expected) {
                    return Report::from_state(
                        &state,
                        false,
                        "error",
                        Some(format!(
                            "lock surface frame callback was not delivered: {error:?}"
                        )),
                    );
                }
            }
            if env_flag("FAKE_SESSION_LOCK_COMMIT_WITHOUT_BUFFER") {
                if let Err(error) = queue.roundtrip(&mut state) {
                    return Report::from_state(
                        &state,
                        false,
                        "error",
                        Some(format!(
                            "commit without a new buffer caused a protocol error: {error}"
                        )),
                    );
                }
                if !state.commit_without_new_buffer {
                    return Report::from_state(
                        &state,
                        false,
                        "error",
                        Some("commit without a new buffer was not sent".to_string()),
                    );
                }
            }
            if env_flag("FAKE_SESSION_LOCK_DENIED_OBJECT") {
                if let Err(error) =
                    exercise_denied_lock_object(&mut state, &mut queue, &conn, &manager, &qh)
                {
                    return Report::from_state(&state, false, "error", Some(error));
                }
            }
            let destroy_resource = env_flag("FAKE_SESSION_LOCK_DESTROY_RESOURCE");
            if destroy_resource {
                let Some(surface) = state.surfaces.first_mut() else {
                    return Report::from_state(
                        &state,
                        false,
                        "error",
                        Some("no lock surface available for resource destroy".to_string()),
                    );
                };
                let Some(lock_surface) = surface.lock_surface.take() else {
                    return Report::from_state(
                        &state,
                        false,
                        "error",
                        Some("lock surface resource was already destroyed".to_string()),
                    );
                };
                // Destroy only ext_session_lock_surface_v1. The underlying
                // wl_surface remains alive in the client and keeps its buffer.
                lock_surface.destroy();
                if let Err(error) = queue.roundtrip(&mut state) {
                    return Report::from_state(
                        &state,
                        false,
                        "error",
                        Some(format!("lock surface destroy roundtrip failed: {error}")),
                    );
                }
                state.destroyed_resource = true;
                if env_flag("FAKE_SESSION_LOCK_REUSE_RETAINED_SURFACE") {
                    let Some(lock) = state._lock.clone() else {
                        return Report::from_state(
                            &state,
                            false,
                            "error",
                            Some("session lock object disappeared before reuse test".to_string()),
                        );
                    };
                    if let Err(error) =
                        exercise_retained_surface_reuse(&mut state, &mut queue, &conn, &lock, &qh)
                    {
                        return Report::from_state(&state, false, "error", Some(error));
                    }
                    return Report::from_state(&state, true, "role-rejected", None);
                }
                let report = Report::from_state(&state, true, "locked", None);
                let _ = write_state_marker(&state_path(), &report);
            }
            let hold_seconds = env::var("FAKE_SESSION_LOCK_HOLD_SECONDS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            if hold_seconds > 0 {
                hold_locked(&mut queue, &mut state, Duration::from_secs(hold_seconds));
            }
            let unlock = env_flag("FAKE_SESSION_LOCK_UNLOCK");
            if unlock {
                let Some(lock) = state._lock.as_ref() else {
                    return Report::from_state(
                        &state,
                        false,
                        "error",
                        Some("session lock object disappeared before unlock".to_string()),
                    );
                };
                lock.unlock_and_destroy();
                if let Err(error) = queue.roundtrip(&mut state) {
                    return Report::from_state(
                        &state,
                        false,
                        "error",
                        Some(format!("unlock roundtrip failed: {error}")),
                    );
                }
                state.locked = false;
            }
            Report::from_state(&state, true, "locked", None)
        }
        Err(WaitError::Finished) => {
            if env_flag("FAKE_SESSION_LOCK_EXPECT_FINISHED") {
                Report::from_state(&state, true, "finished", None)
            } else {
                Report::from_state(&state, false, "finished", None)
            }
        }
        Err(WaitError::Timeout) => Report::from_state(
            &state,
            false,
            "timeout",
            Some("timed out waiting for locked".to_string()),
        ),
        Err(WaitError::Failed(error)) => Report::from_state(&state, false, "error", Some(error)),
    }
}

fn state_path() -> PathBuf {
    env::var_os("FAKE_SESSION_LOCK_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_PATH))
}

fn write_state_marker(path: &Path, report: &Report) -> io::Result<()> {
    let mut marker = format!(
        "status={}\nlocked={}\nfinished={}\nretried_pending={}\ndestroyed_resource={}\nretained_surface_rejected={}\ncommit_without_new_buffer={}\nalready_constructed={}\nframe_callbacks_done={}\ndenied_finished={}\ndenied_destroyed={}\ndenied_surface_destroyed={}\nactive_locked_after_denied_destroy={}\noutputs={}\nsurfaces={}\nconfigures={}\n",
        report.status,
        report.locked,
        report.finished,
        report.retried_pending,
        report.destroyed_resource,
        report.retained_surface_rejected,
        report.commit_without_new_buffer,
        report.already_constructed,
        report.frame_callbacks_done,
        report.denied_finished,
        report.denied_destroyed,
        report.denied_surface_destroyed,
        report.active_locked_after_denied_destroy,
        report.outputs,
        report.surfaces,
        report.configures,
    );
    if let Some(detail) = report.detail.as_ref() {
        let detail = detail
            .chars()
            .map(|character| if character == '\n' { ' ' } else { character })
            .collect::<String>();
        marker.push_str("error=");
        marker.push_str(&detail);
        marker.push('\n');
    }
    fs::write(path, marker)
}

#[cfg(test)]
mod tests {
    use super::poll_timeout_ms;
    use std::time::Duration;

    #[test]
    fn poll_timeout_uses_milliseconds_not_centiseconds() {
        assert_eq!(poll_timeout_ms(Duration::from_secs(10)), 10_000);
        assert_eq!(poll_timeout_ms(Duration::from_millis(1)), 1);
        assert_eq!(poll_timeout_ms(Duration::from_micros(1_500)), 2);
    }
}

fn main() {
    let path = state_path();
    let report = run();

    if let Err(error) = write_state_marker(&path, &report) {
        eprintln!(
            "fake-session-lock: failed to write state marker {}: {error}",
            path.display()
        );
        std::process::exit(1);
    }

    if report.success {
        println!(
            "fake-session-lock: locked (outputs={}, surfaces={}, configures={}, marker={})",
            report.outputs,
            report.surfaces,
            report.configures,
            path.display()
        );
    } else {
        eprintln!(
            "fake-session-lock: {} (outputs={}, surfaces={}, configures={}, marker={})",
            report.status,
            report.outputs,
            report.surfaces,
            report.configures,
            path.display()
        );
        std::process::exit(1);
    }
}
