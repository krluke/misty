//! 実機DRM/GBM/libinput/sessionバックエンド (単一出力の最小構成)。
//!
//! `--features drm` でのみコンパイルされる。既定 (winit) ビルドには含まれない。
//! libseat + udev + GBM/GLES + libinput で最初の接続済みコネクタ1つを駆動する。
//! ホットプラグ・複数出力・HWカーソル・direct scanoutは未対応。
//!
//! 有効化: `NEXUS_BACKEND=drm cargo run --features drm`

use super::*;

use anyhow::Result;

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    path::PathBuf,
    rc::Rc,
    time::Instant,
};

use smithay::{
    backend::{
        allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        drm::{DrmDevice, DrmDeviceFd, DrmEvent, GbmBufferedSurface},
        egl::{EGLContext, EGLDisplay},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
        udev,
    },
    reexports::{
        calloop::channel::channel,
        drm::control::{connector, crtc, Device as ControlDevice},
        input::Libinput,
        rustix::fs::OFlags,
    },
    utils::DeviceFd,
};

type PendingInput = VecDeque<smithay::backend::input::InputEvent<LibinputInputBackend>>;

/// libinputデバイスへ設定を適用する。未対応項目は無視して残りを続ける。
pub(crate) fn apply_device_config(
    device: &mut smithay::reexports::input::Device,
    cfg: &InputDeviceConfig,
) {
    use smithay::reexports::input::{AccelProfile, DeviceConfigError, DeviceConfigResult};

    fn report(name: &str, sysname: &str, result: DeviceConfigResult) {
        match result {
            Ok(()) => tracing::debug!("libinput: {name} applied on {sysname}"),
            Err(DeviceConfigError::Unsupported) => {
                tracing::debug!("libinput: {name} unsupported on {sysname}")
            }
            Err(e) => tracing::warn!("libinput: {name} failed on {sysname}: {e:?}"),
        }
    }

    let sysname = device.sysname().to_string();
    if let Some(v) = cfg.tap_to_click {
        report("tapToClick", &sysname, device.config_tap_set_enabled(v));
    }
    if let Some(v) = cfg.tap_drag {
        report("tapDrag", &sysname, device.config_tap_set_drag_enabled(v));
    }
    if let Some(v) = cfg.tap_drag_lock {
        report(
            "tapDragLock",
            &sysname,
            device.config_tap_set_drag_lock_enabled(v),
        );
    }
    if let Some(v) = cfg.natural_scroll {
        report(
            "naturalScroll",
            &sysname,
            device.config_scroll_set_natural_scroll_enabled(v),
        );
    }
    if let Some(v) = cfg.accel_speed {
        report("accelSpeed", &sysname, device.config_accel_set_speed(v));
    }
    if let Some(p) = cfg.accel_profile {
        let profile = match p {
            AccelProfileKind::Adaptive => AccelProfile::Adaptive,
            AccelProfileKind::Flat => AccelProfile::Flat,
        };
        report(
            "accelProfile",
            &sysname,
            device.config_accel_set_profile(profile),
        );
    }
    if let Some(v) = cfg.left_handed {
        report("leftHanded", &sysname, device.config_left_handed_set(v));
    }
    if let Some(v) = cfg.middle_emulation {
        report(
            "middleEmulation",
            &sysname,
            device.config_middle_emulation_set_enabled(v),
        );
    }
}

fn pick_output(
    drm: &DrmDevice,
    desired_refresh: Option<i32>,
) -> Result<(
    connector::Handle,
    crtc::Handle,
    smithay::reexports::drm::control::Mode,
    (u32, u32),
)> {
    let resources = drm
        .resource_handles()
        .map_err(|e| anyhow::anyhow!("drm resource_handles: {e}"))?;
    for &conn in resources.connectors() {
        let info = match drm.get_connector(conn, false) {
            Ok(info) => info,
            Err(e) => {
                tracing::debug!("DRM: get_connector {conn:?} failed: {e}");
                continue;
            }
        };
        if info.state() != connector::State::Connected {
            continue;
        }
        let mode = desired_refresh
            .and_then(|hz| {
                info.modes()
                    .iter()
                    .find(|m| m.vrefresh() as i32 == hz)
                    .copied()
            })
            .or_else(|| info.modes().first().copied());
        let Some(mode) = mode else {
            continue;
        };
        let crtc = info
            .current_encoder()
            .and_then(|enc| drm.get_encoder(enc).ok())
            .and_then(|enc| enc.crtc())
            .or_else(|| resources.crtcs().first().copied());
        if let Some(crtc) = crtc {
            return Ok((conn, crtc, mode, info.size().unwrap_or((0, 0))));
        }
    }
    Err(anyhow::anyhow!(
        "no connected DRM connector with an available CRTC"
    ))
}

pub(crate) fn run() -> Result<()> {
    let (mut session, session_notifier) =
        LibSeatSession::new().map_err(|e| anyhow::anyhow!("libseat session: {e:?}"))?;
    let seat_name = session.seat();

    let path = match std::env::var_os("NEXUS_DRM_DEVICE") {
        Some(p) => {
            let p = PathBuf::from(p);
            tracing::info!("DRM: using NEXUS_DRM_DEVICE={}", p.display());
            p
        }
        None => udev::primary_gpu(&seat_name)
            .map_err(|e| anyhow::anyhow!("udev primary_gpu: {e}"))?
            .ok_or_else(|| anyhow::anyhow!("no DRM GPU for seat {seat_name}"))?,
    };
    tracing::info!("DRM: opening {:?} (seat {})", path, seat_name);

    let fd = session
        .open(&path, OFlags::RDWR | OFlags::CLOEXEC)
        .map_err(|e| anyhow::anyhow!("session open {:?}: {e:?}", path))?;
    let drm_fd = DrmDeviceFd::new(DeviceFd::from(fd));

    let (mut drm_device, drm_notifier) =
        DrmDevice::new(drm_fd.clone(), true).map_err(|e| anyhow::anyhow!("drm device: {e:?}"))?;
    let gbm = GbmDevice::new(drm_fd.clone()).map_err(|e| anyhow::anyhow!("gbm device: {e:?}"))?;

    let desired_refresh = std::env::var("NEXUS_REFRESH")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .map(|hz| hz.clamp(24, 360));
    let (connector, crtc, drm_mode, connector_mm) = pick_output(&drm_device, desired_refresh)?;
    if let Some(hz) = desired_refresh {
        if drm_mode.vrefresh() as i32 != hz {
            tracing::warn!(
                "DRM: {}Hz mode not available; using {}Hz",
                hz,
                drm_mode.vrefresh()
            );
        }
    }
    tracing::info!(
        "DRM: connector {:?} crtc {:?} mode {}x{}@{}",
        connector,
        crtc,
        drm_mode.size().0,
        drm_mode.size().1,
        drm_mode.vrefresh()
    );

    let egl_display = unsafe { EGLDisplay::new(gbm.clone()) }
        .map_err(|e| anyhow::anyhow!("egl display: {e:?}"))?;
    let egl_context =
        EGLContext::new(&egl_display).map_err(|e| anyhow::anyhow!("egl context: {e:?}"))?;
    let mut renderer =
        unsafe { GlesRenderer::new(egl_context) }.map_err(|e| anyhow::anyhow!("gles: {e:?}"))?;

    let drm_surface = drm_device
        .create_surface(crtc, drm_mode, &[connector])
        .map_err(|e| anyhow::anyhow!("drm surface: {e:?}"))?;
    let allocator = GbmAllocator::new(
        gbm.clone(),
        GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    );
    let color_formats = [Fourcc::Xrgb8888, Fourcc::Argb8888];
    let renderer_formats: Vec<_> = renderer.dmabuf_formats().iter().copied().collect();
    let mut surface: GbmBufferedSurface<_, ()> =
        GbmBufferedSurface::new(drm_surface, allocator, &color_formats, renderer_formats)
            .map_err(|e| anyhow::anyhow!("gbm surface: {e:?}"))?;

    let mut event_loop: EventLoop<NexusState> =
        EventLoop::try_new().map_err(|e| anyhow::anyhow!("eventloop: {e:?}"))?;
    let mut display: Display<NexusState> =
        Display::new().map_err(|e| anyhow::anyhow!("display: {e:?}"))?;
    let display_handle = display.handle();

    let socket_name_env =
        std::env::var("NEXUS_SOCKET").unwrap_or_else(|_| "wayland-nexus-0".to_string());
    let socket = ListeningSocketSource::with_name(&socket_name_env)
        .map_err(|e| anyhow::anyhow!("socket: {e:?}"))?;
    let socket_name = socket.socket_name().to_os_string();

    let (w, h) = drm_mode.size();
    let size = Size::<i32, Physical>::from((w as i32, h as i32));
    let output_scale = std::env::var("NEXUS_SCALE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .map(|s| s.clamp(0.5, 4.0))
        .unwrap_or(1.0);
    let refresh_hz = (drm_mode.vrefresh() as i32).clamp(24, 360);
    let mode = Mode {
        size,
        refresh: refresh_hz * 1000,
    };
    let output = Output::new(
        "nexus-drm-0".to_string(),
        PhysicalProperties {
            size: (connector_mm.0 as i32, connector_mm.1 as i32).into(),
            subpixel: Subpixel::Unknown,
            make: "Nexus".into(),
            model: "DRM".into(),
        },
    );
    let _global = output.create_global::<NexusState>(&display_handle);
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(OutputScale::Fractional(output_scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);

    let mut state = NexusState::new(display_handle.clone(), event_loop.handle());
    state.drm_session = Some(session.clone());
    state.socket_name = socket_name.clone();
    state.refresh_hz = refresh_hz;
    state.space.map_output(&output, (0, 0));

    match renderer.bind_wl_display(&display_handle) {
        Ok(_) => tracing::info!("DRM: EGL bound to Wayland display (dmabuf enabled)"),
        Err(e) => tracing::warn!("DRM: bind_wl_display failed, GPU clients may not work: {e:?}"),
    }
    let dmabuf_formats = renderer.dmabuf_formats();
    let dmabuf_global = state
        .protocols
        .dmabuf_state
        .create_global::<NexusState>(&display_handle, dmabuf_formats.iter().copied());
    state.dmabuf_formats = dmabuf_formats;
    state.protocols.dmabuf_global = Some(dmabuf_global);

    event_loop
        .handle()
        .insert_source(socket, |stream, _, s| {
            if let Err(e) = s.display_handle.insert_client(
                stream,
                Arc::new(ClientState {
                    compositor_state: CompositorClientState::default(),
                    security_context: None,
                }),
            ) {
                tracing::error!("insert_client failed: {e}");
            }
        })
        .map_err(|e| anyhow::anyhow!("insert_source: {e:?}"))?;

    tracing::info!("==============================================");
    tracing::info!(" Nexus Compositor (DRM backend) 起動");
    tracing::info!(" WAYLAND_DISPLAY={:?}", socket_name);
    tracing::info!(
        " 出力: {}x{} @ {}Hz scale {}",
        w,
        h,
        refresh_hz,
        output_scale
    );
    tracing::info!("==============================================");

    let mut js = js::NexusJs::new();
    if !js.is_enabled() {
        tracing::warn!("running without JS runtime");
    }
    bridge::start();
    xwayland::init(&mut state);
    js::set_xwayland_status(state.xwayland_status_json());

    if let Some(session) = session::load() {
        state.wm.set_workspace(session.active_workspace);
        state.session_rules = session.rules();
        let launches = session.launches();
        tracing::info!(
            "session: restoring workspace {} with {} launch(es)",
            session.active_workspace,
            launches.len()
        );
        for argv in launches {
            spawn_argv(&mut state, &argv);
        }
        state.layout_dirty = true;
    }

    let mut libinput = Libinput::new_with_udev(LibinputSessionInterface::from(session.clone()));
    libinput
        .udev_assign_seat(&seat_name)
        .map_err(|_| anyhow::anyhow!("libinput udev_assign_seat({seat_name}) failed"))?;
    // 既に非アクティブならpaused状態で開始する (後のActivateSessionでresumeされる)。
    if !session.is_active() {
        tracing::info!("DRM: session inactive at start, suspending libinput");
        libinput.suspend();
    }
    // suspend/resume用にハンドルを保持する (Cloneは同一コンテキストを共有)。
    let libinput_backend = LibinputInputBackend::new(libinput.clone());

    let pending_input: Rc<RefCell<PendingInput>> = Rc::new(RefCell::new(VecDeque::new()));
    let input_queue = pending_input.clone();
    event_loop
        .handle()
        .insert_source(libinput_backend, move |event, _, state| {
            state.redraw_dirty = true;
            input_queue.borrow_mut().push_back(event);
        })
        .map_err(|e| anyhow::anyhow!("insert_source: {e:?}"))?;

    // libinputはseat割当直後のDeviceAddedを明示的にdispatchしないと配送しない。
    // これが無いと最初の入力まで既存デバイスが把握できず、起動時の
    // `Nexus.configure({input})` が既存タッチパッド等へ適用されない。
    libinput
        .dispatch()
        .map_err(|e| anyhow::anyhow!("libinput dispatch: {e}"))?;
    {
        use smithay::reexports::input::{event::EventTrait, Event as LibinputEvent};
        let mut added = Vec::new();
        for event in libinput.by_ref() {
            if let LibinputEvent::Device(smithay::reexports::input::event::DeviceEvent::Added(e)) =
                event
            {
                added.push(e.device());
            }
        }
        for mut device in added {
            let cfg = state.input_device_config.clone();
            apply_device_config(&mut device, &cfg);
            if !state.input_devices.contains(&device) {
                state.input_devices.push(device);
            }
        }
        tracing::info!(
            "DRM: {} input device(s) tracked at startup",
            state.input_devices.len()
        );
    }

    let vblank = Rc::new(Cell::new(false));
    let vblank_flag = vblank.clone();
    event_loop
        .handle()
        .insert_source(drm_notifier, move |event, _, _state| match event {
            DrmEvent::VBlank(_) => vblank_flag.set(true),
            DrmEvent::Error(e) => tracing::warn!("DRM: event error: {e:?}"),
        })
        .map_err(|e| anyhow::anyhow!("insert_source: {e:?}"))?;

    let (session_tx, session_rx) = channel();
    event_loop
        .handle()
        .insert_source(session_notifier, move |event, _, _state| {
            let _ = session_tx.send(event);
        })
        .map_err(|e| anyhow::anyhow!("insert_source: {e:?}"))?;

    let mut last_commits_seen = 0u64;
    let mut last_pointer_seen = Point::<f64, Logical>::from((0.0, 0.0));
    let mut last_windows_seen = 0usize;
    // バッファageに応じた部分再描画のため、直近フレームの変化領域を保持する。
    let mut damage_history: VecDeque<Rectangle<i32, Physical>> = VecDeque::new();
    // サーフェス要素のId→直前描画commit (commit単位の部分再描画用)。
    #[allow(clippy::mutable_key_type)]
    let mut surface_commits: std::collections::HashMap<
        smithay::backend::renderer::element::Id,
        smithay::backend::renderer::utils::CommitCounter,
    > = std::collections::HashMap::new();
    let mut idle_frames: u32 = 0;
    let mut was_busy = true;
    let frame_interval = Duration::from_micros(1_000_000 / refresh_hz.max(1) as u64);
    let mut next_frame_deadline = Instant::now();
    let config_watch = std::env::var("NEXUS_CONFIG_WATCH")
        .map(|v| v != "0")
        .unwrap_or(true);
    let mut cfg_sig = js::config_signature();
    let mut cfg_pending = cfg_sig.clone();
    let mut last_cfg_check = Instant::now() - Duration::from_secs(1);
    let mut last_snapshot_at = Instant::now() - Duration::from_secs(1);
    let mut last_snapshot_seq = state.applied_seq;
    let mut last_session_save = Instant::now();
    let mut consecutive_render_errors: u32 = 0;
    let mut render_suspended_until = Instant::now();
    let mut last_render_error_log = Instant::now() - Duration::from_secs(2);
    // アイドル時にDPMSで画面を消す。NEXUS_DPMS_TIMEOUT秒 (0で無効)。既定5分。
    let dpms_timeout = std::env::var("NEXUS_DPMS_TIMEOUT")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(300));
    let mut dpms_off = false;
    // DPMSのアイドル判定は「実入力/疑似入力」を基準にする。
    // 内部の再描画 (設定時計の更新等) では復帰・リセットしない。
    let mut last_input = Instant::now();

    while state.running.load(Ordering::SeqCst) && !crate::signals::interrupted() {
        let timeout = if dpms_off {
            // 画面オフ中は入力待ち中心。イベントfdで起床するので長めでよい。
            Duration::from_millis(250)
        } else if idle_frames > 60 {
            Duration::from_millis(50)
        } else {
            frame_interval
        };
        event_loop.dispatch(Some(timeout), &mut state)?;
        display.dispatch_clients(&mut state)?;
        display.flush_clients()?;
        state.space.refresh();
        state.protocols.popups.cleanup();
        state.reap_children();

        // この周回で入力 (実/疑似) があったか。DPMSの復帰判定に使う。
        let mut had_input = false;

        while let Ok(event) = session_rx.try_recv() {
            match event {
                SessionEvent::PauseSession => {
                    tracing::info!("DRM: session paused (VT switch)");
                    // VT切替中はキー/ボタンの解放が届かない。保持状態を捨てる。
                    libinput.suspend();
                    state.held_hotkey = None;
                    state.drag = None;
                    state.resize = None;
                    drm_device.pause();
                }
                SessionEvent::ActivateSession => {
                    tracing::info!("DRM: session activated");
                    if libinput.resume().is_err() {
                        tracing::warn!("DRM: libinput resume failed");
                    }
                    // anvil/niriと同様、楽観的に再開する (mode再設定は次のqueue_buffer)。
                    if let Err(e) = drm_device.activate(false) {
                        tracing::warn!("DRM: activate failed: {e:?}");
                    }
                    state.redraw_dirty = true;
                    had_input = true;
                }
            }
        }

        while let Some(event) = pending_input.borrow_mut().pop_front() {
            had_input = true;
            match event {
                smithay::backend::input::InputEvent::DeviceAdded { mut device } => {
                    let cfg = state.input_device_config.clone();
                    apply_device_config(&mut device, &cfg);
                    if !state.input_devices.contains(&device) {
                        state.input_devices.push(device);
                    }
                }
                smithay::backend::input::InputEvent::DeviceRemoved { device } => {
                    state.input_devices.retain(|d| d != &device);
                }
                event => {
                    input::process_input_event(
                        &mut state,
                        &mut js,
                        event,
                        output_scale,
                        Some(size),
                    );
                }
            }
        }

        let repeat_due = state.held_hotkey.as_ref().and_then(|h| {
            if h.repeat && Instant::now() >= h.next {
                Some(h.action.clone())
            } else {
                None
            }
        });
        if let Some(action) = repeat_due {
            run_key_action(&mut state, &action);
            if let Some(h) = state.held_hotkey.as_mut() {
                h.next = Instant::now() + HOTKEY_REPEAT_INTERVAL;
            }
        }

        if config_watch && last_cfg_check.elapsed() >= Duration::from_millis(400) {
            last_cfg_check = Instant::now();
            if let Some(sig) = js::config_signature() {
                if cfg_sig.as_ref() == Some(&sig) {
                    cfg_pending = cfg_sig.clone();
                } else if cfg_pending.as_ref() == Some(&sig) {
                    tracing::info!("config changed on disk, reloading");
                    cfg_sig = Some(sig);
                    js::request_reload();
                } else {
                    cfg_pending = Some(sig);
                }
            }
        }

        let applied_this_iter = pump_js(&mut state, &mut js);

        while let Some(raw) = state.pending_inputs.pop_front() {
            had_input = true;
            input::handle_synthetic_input(&mut state, &mut js, &raw);
        }

        layout_step(&mut state, &mut js);
        style_step(&mut state, &mut js);

        if applied_this_iter {
            state.applied_seq = state.applied_seq.wrapping_add(1);
        }
        let snapshot_due = applied_this_iter
            || state.applied_seq != last_snapshot_seq
            || last_snapshot_at.elapsed() >= Duration::from_millis(250);
        if snapshot_due {
            last_snapshot_at = Instant::now();
            last_snapshot_seq = state.applied_seq;
            let cfg_path = cfg_sig.as_ref().map(|(p, _)| p.display().to_string());
            js::set_state_status(state_status_json(&state, config_watch, cfg_path.clone()));
            js::set_config_status(config_snapshot_json(&state, cfg_path));
            js::set_ime_status(ime::status_json(&state).to_string());
            js::set_layers_status(layer_shell::status_json(&state));
        }

        if drm_device.is_active() && vblank.replace(false) {
            if let Err(e) = surface.frame_submitted() {
                tracing::warn!("DRM: frame_submitted: {e:?}");
            }
        }

        let windows_now = state.space.elements().count();
        state.mark_anim.tick(Instant::now());
        let time_busy = state.anim.has_active()
            || state.mark_anim.has_active()
            || !state.windows.closing.is_empty()
            || state.held_hotkey.is_some();
        // commit (クライアント内容) はサーフェス単位の部分再描画で扱う。
        // 全画面damageが要るのは redraw_dirty/窓数/アニメ等の構造的変化のみ。
        let commits_changed = state.stats.commits != last_commits_seen;
        let pointer_moved = state.pointer_pos != last_pointer_seen;
        let structural =
            state.redraw_dirty || windows_now != last_windows_seen || time_busy || was_busy;
        let needs_redraw = structural || commits_changed || pointer_moved;

        // 入力があればDPMSから復帰する (次のpage flipでsurfaceが再有効化される)。
        // 内部再描画 (設定時計の更新等) だけでは復帰しない。
        if had_input {
            last_input = Instant::now();
            if dpms_off {
                dpms_off = false;
                tracing::info!("DRM: display on (input)");
            }
        }

        let now = Instant::now();
        // 無入力が一定時間続けばDPMSで画面を消す。
        if !dpms_off
            && dpms_timeout > Duration::ZERO
            && last_input.elapsed() >= dpms_timeout
            && drm_device.is_active()
        {
            match surface.surface().clear() {
                Ok(()) => {
                    dpms_off = true;
                    tracing::info!("DRM: display off (idle {:?})", last_input.elapsed());
                }
                Err(e) => tracing::warn!("DRM: dpms off failed: {e:?}"),
            }
        }

        let mut rendered = false;
        if needs_redraw
            && !dpms_off
            && now >= render_suspended_until
            && now >= next_frame_deadline
            && drm_device.is_active()
        {
            next_frame_deadline = advance_frame_deadline(next_frame_deadline, now, frame_interval);
            match surface.next_buffer() {
                Ok((mut dmabuf, age)) => {
                    match render::render_drm_frame(
                        &mut state,
                        &mut renderer,
                        &output,
                        &mut dmabuf,
                        size,
                        age,
                        structural,
                        pointer_moved,
                        last_pointer_seen,
                        &mut damage_history,
                        &mut surface_commits,
                    ) {
                        Ok((sync, damage)) => {
                            let dmg_rects = damage.len() as u32;
                            let dmg_area: u64 = damage
                                .iter()
                                .map(|r| r.size.w.max(0) as u64 * r.size.h.max(0) as u64)
                                .sum();
                            let dmg_full =
                                damage.len() == 1 && damage[0] == Rectangle::from_size(size);
                            match surface.queue_buffer(Some(sync), Some(damage), ()) {
                                Ok(()) => {
                                    rendered = true;
                                    state.note_damage(dmg_full, dmg_rects, dmg_area);
                                    state.redraw_dirty = false;
                                    state.record_frame(now.elapsed());
                                    if consecutive_render_errors > 0 {
                                        tracing::info!(
                                            "DRM: render recovered after {} failures",
                                            consecutive_render_errors
                                        );
                                        consecutive_render_errors = 0;
                                    }
                                }
                                Err(e) => {
                                    tracing::warn!("DRM: queue_buffer: {e:?}");
                                    consecutive_render_errors =
                                        consecutive_render_errors.saturating_add(1);
                                }
                            }
                        }
                        Err(e) => {
                            consecutive_render_errors = consecutive_render_errors.saturating_add(1);
                            if last_render_error_log.elapsed() >= Duration::from_secs(2) {
                                tracing::warn!(
                                    "DRM: render failing ({} consecutive): {e:?}",
                                    consecutive_render_errors
                                );
                                last_render_error_log = Instant::now();
                            }
                        }
                    }
                }
                Err(e) => tracing::debug!("DRM: next_buffer unavailable: {e:?}"),
            }
            if consecutive_render_errors > 0 {
                let backoff = (consecutive_render_errors.min(20) * 25) as u64;
                render_suspended_until = Instant::now() + Duration::from_millis(backoff);
            }
        }

        if needs_redraw {
            idle_frames = 0;
        } else {
            idle_frames = idle_frames.saturating_add(1);
            state.stats.frames_skipped = state.stats.frames_skipped.saturating_add(1);
            state.note_damage(false, 0, 0);
            js::set_frame_stats(state.frame_stats_json());
        }
        was_busy = time_busy;
        if rendered || !needs_redraw {
            last_commits_seen = state.stats.commits;
            last_pointer_seen = state.pointer_pos;
            last_windows_seen = windows_now;
        }
        if state.session_dirty && last_session_save.elapsed() >= Duration::from_secs(1) {
            session::save(&state);
            state.session_dirty = false;
            last_session_save = Instant::now();
        }
    }

    session::save(&state);
    tracing::info!("Nexus Compositor (DRM) 終了");
    Ok(())
}
