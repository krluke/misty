//! 実機DRM/GBM/libinput/sessionバックエンド。
//!
//! `--features drm` でのみコンパイルされる。既定 (winit) ビルドには含まれない。
//! libseat + udev + GBM/GLES + libinput で接続済みコネクタを駆動する。
//! シーンをオフスクリーンテクスチャに焼き、`DrmCompositor` で主面と
//! HWカーソル面へ合成する。ホットプラグ・複数出力に対応。
//! direct scanout (クライアントdmabufの直接scanout) は未対応。
//!
//! 有効化: `NEXUS_BACKEND=drm cargo run --features drm`

use super::*;

use anyhow::Result;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    rc::Rc,
    time::Instant,
};

use smithay::{
    backend::{
        allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        drm::{
            compositor::{DrmCompositor, FrameFlags},
            exporter::gbm::GbmFramebufferExporter,
            DrmDevice, DrmDeviceFd, DrmEvent,
        },
        egl::{EGLContext, EGLDisplay},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        session::{libseat::LibSeatSession, AsErrno, Event as SessionEvent, Session},
        udev,
    },
    output::OutputModeSource,
    reexports::{
        calloop::channel::channel,
        drm::control::{connector, crtc, Device as ControlDevice},
        input::Libinput,
        rustix::{self, fs::OFlags},
    },
    utils::DeviceFd,
};

type PendingInput = VecDeque<smithay::backend::input::InputEvent<LibinputInputBackend>>;

/// セッション操作のエラー。libseat 由来と直接 open 由来をまとめる。
#[derive(Debug)]
pub(crate) enum SessionError {
    /// libseat 由来 (logind の `TakeDevice` 拒否など)
    Seat(smithay::backend::session::libseat::Error),
    /// デバイスファイルの直接 open
    Io(rustix::io::Errno),
    /// seat なしセッションでは実行できない操作 (VT切替など)
    Unsupported(&'static str),
}

impl AsErrno for SessionError {
    fn as_errno(&self) -> Option<i32> {
        match self {
            SessionError::Seat(e) => e.as_errno(),
            SessionError::Io(e) => Some(e.raw_os_error()),
            SessionError::Unsupported(_) => None,
        }
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Seat(e) => write!(f, "{e}"),
            SessionError::Io(e) => write!(f, "{e}"),
            SessionError::Unsupported(msg) => write!(f, "{msg}"),
        }
    }
}

/// DRM バックエンドのセッション。
///
/// 通常の login セッション (tty) では logind/libseat 経由で `/dev/dri/*` を開く。
/// seat を持たないセッション (SSH/tmux 等) では logind が `TakeDevice` を EPERM で
/// 拒否するため、デバイスファイルを直接 open する方式へフォールバックする
/// (`NEXUS_DRM_NO_SEAT=1` で明示的に強制もできる)。
///
/// 直接 open でも DRM master の取得と KMS モード設定は可能だが、
/// VT切替 (Ctrl+Alt+F1..F12) とセッションの pause/resume 通知は使えない。
#[derive(Debug, Clone)]
pub(crate) struct DrmSession {
    /// seat 名。udev の seat 割り当て (libinput) に使う。
    name: String,
    /// libseat セッション。seat を持つセッションで起動できた場合のみ `Some`。
    seat: Option<LibSeatSession>,
    /// true なら logind を経由せずデバイスを直接 open する。
    direct: bool,
}

impl DrmSession {
    /// seat なし (直接 open) セッションを作る。seat 名は `NEXUS_SEAT` か `seat0`。
    fn direct(seat: Option<&str>) -> Self {
        Self {
            name: seat.unwrap_or("seat0").to_string(),
            seat: None,
            direct: true,
        }
    }

    /// デバイスの直接 open に切り替える。libseat の seat は保持する (VT切替用)。
    fn switch_to_direct(&mut self) {
        self.direct = true;
    }
}

impl Session for DrmSession {
    type Error = SessionError;

    fn open(&mut self, path: &Path, flags: OFlags) -> Result<OwnedFd, SessionError> {
        if !self.direct {
            if let Some(seat) = self.seat.as_mut() {
                return seat.open(path, flags).map_err(SessionError::Seat);
            }
        }
        // 直接 open。ACL / グループ権限 (video, input) が要る。
        rustix::fs::open(path, flags, rustix::fs::Mode::empty()).map_err(SessionError::Io)
    }

    fn close(&mut self, fd: OwnedFd) -> Result<(), SessionError> {
        if !self.direct {
            if let Some(seat) = self.seat.as_mut() {
                return seat.close(fd).map_err(SessionError::Seat);
            }
        }
        // 直接 open した fd は drop で閉じる。
        drop(fd);
        Ok(())
    }

    fn change_vt(&mut self, vt: i32) -> Result<(), SessionError> {
        match self.seat.as_mut() {
            Some(seat) => seat.change_vt(vt).map_err(SessionError::Seat),
            None => Err(SessionError::Unsupported(
                "VT switch requires a seat session (libseat)",
            )),
        }
    }

    fn is_active(&self) -> bool {
        // seat なしセッションは常に active 扱い (VT切替通知が来ないため)。
        self.seat.as_ref().map(|s| s.is_active()).unwrap_or(true)
    }

    fn seat(&self) -> String {
        self.name.clone()
    }
}

/// page flip完了時にDrmCompositorから返すtag。
#[derive(Debug)]
struct DrmFrameTag {
    /// lock中のframeなら、lock要求世代とlock surface content世代。
    /// normal frameはNone。
    present_tag: Option<session_lock::PresentTag>,
    /// queue_frame受理時刻。vblank ackまでの待ち時間を実測するため使う。
    queued_at: Instant,
    /// vblank acknowledgementまで保留するclient callback。
    callbacks: render::PendingFrameCallbacks,
}

/// DrmCompositorの具体型。カーソル面用にGBMデバイスを渡す。
type DrmCompositorOutput = DrmCompositor<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    DrmFrameTag,
    DrmDeviceFd,
>;

/// 1つの出力 (connector + CRTC + DrmCompositor + wl_output)。
struct DrmOutput {
    connector: connector::Handle,
    /// kernel/libinput connector名 (例: `eDP-1`, `HDMI-A-1`)。
    /// publicな`wl_output`名とは別に保持し、input deviceの関連付けに使う。
    connector_name: String,
    crtc: crtc::Handle,
    compositor: DrmCompositorOutput,
    scene: render::DrmScene,
    output: Output,
    size: Size<i32, Physical>,
    refresh_hz: i32,
    surface_commits: render::SurfaceCommitMap,
    global: smithay::reexports::wayland_server::backend::GlobalId,
}

/// libinput deviceからDRM connectorへの安定関連付け。
///
/// `Device::output_name()`がkernel connector名と一致する出力preferする。
/// 一致なし/未指定時は最初のmapped outputへfallbackし、DeviceRemovedまで
/// 同じ関連付けを維持する。sampleごとに再選択しないため、hotplug後の出力
/// 並び替えで座標境界が飞跃しない。
#[derive(Default)]
struct InputOutputAssociations {
    by_device: HashMap<String, String>,
}

impl InputOutputAssociations {
    fn associate(&mut self, sysname: &str, output_name: Option<&str>, connector_names: &[String]) {
        if self.by_device.contains_key(sysname) {
            return;
        }
        let selected = output_name
            .and_then(|wanted| {
                connector_names
                    .iter()
                    .find(|candidate| candidate.as_str() == wanted)
            })
            .or_else(|| connector_names.first())
            .cloned();
        if let Some(connector) = selected {
            self.by_device.insert(sysname.to_string(), connector);
        }
    }

    fn connector_for(&self, sysname: &str) -> Option<&str> {
        self.by_device.get(sysname).map(String::as_str)
    }

    fn remove(&mut self, sysname: &str) {
        self.by_device.remove(sysname);
    }
}

/// DRMバックエンドの状態。毎周処理は `crate::backend::run_loop` が担い、
/// ここでは入力の取り込み (libinput/session)・出力の増減・1フレーム描画を提供する。
struct DrmBackend {
    drm_device: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    renderer: GlesRenderer,
    display_handle: DisplayHandle,
    outputs: Vec<DrmOutput>,
    /// absolute input deviceのsysname → kernel connector関連付け。
    input_output_associations: InputOutputAssociations,
    output_scale: f64,
    refresh_hz: i32,
    color_formats: [Fourcc; 2],
    renderer_formats: Vec<smithay::backend::allocator::Format>,
    selected: Option<Vec<String>>,
    desired_refresh: Option<i32>,
    libinput: Libinput,
    vblank: Rc<RefCell<Vec<crtc::Handle>>>,
    session_rx: smithay::reexports::calloop::channel::Channel<SessionEvent>,
    /// udevのDRMイベント (挿抜)。即時スキャンのトリガ。
    hotplug_rx: smithay::reexports::calloop::channel::Channel<()>,
    pending_input: Rc<RefCell<PendingInput>>,
    dpms_timeout: Duration,
    dpms_off: bool,
    last_input: Instant,
    next_scan: Instant,
}

/// Nexusのbottom-to-top要素列をDRM compositorのfront-to-back境界へ変換する。
///
/// `DrmCompositor::render_frame`は先頭側を前面として扱う。scene textureは
/// 背面なので、cursor groupを反転してからtextureを末尾へ追加する。
fn drm_frame_elements<T>(mut cursor_bottom_to_top: Vec<T>, scene: T) -> Vec<T> {
    cursor_bottom_to_top.reverse();
    cursor_bottom_to_top.push(scene);
    cursor_bottom_to_top
}

/// libinput deviceの削除時にconnector関連付けとabsolute履歴を 함께捨てる。
///
/// 再接続後のdeviceは最初のsampleからdelta 0として扱い、削除前sampleを
/// 持ち越さない。複数deviceの履歴は他deviceへ影響させない。
fn remove_input_device_state(
    associations: &mut InputOutputAssociations,
    history: &mut HashMap<AbsoluteDeviceKey, Point<f64, Logical>>,
    sysname: &str,
) {
    associations.remove(sysname);
    history.remove(&AbsoluteDeviceKey::Physical(sysname.to_string()));
}

impl DrmBackend {
    /// libinput deviceをkernel connector出力へ関連付ける。
    ///
    /// 一度関連付けたdeviceはDeviceRemovedまで関連付けを変更しない。
    /// 解決したconnectorは観測用 (`/api/state` の `inputDevices`) にも記録する。
    fn ensure_input_device_association(
        &mut self,
        state: &mut NexusState,
        device: &smithay::reexports::input::Device,
    ) {
        let connector_names: Vec<String> = self
            .outputs
            .iter()
            .map(|output| output.connector_name.clone())
            .collect();
        self.input_output_associations.associate(
            device.sysname(),
            device.output_name(),
            &connector_names,
        );
        if let Some(connector) = self
            .input_output_associations
            .connector_for(device.sysname())
        {
            state
                .input_device_connectors
                .insert(device.sysname().to_string(), connector.to_string());
        }
    }

    /// device固有のabsolute sampleを対応出力のglobal logical座標へ写像するcontext。
    fn input_context_for_device(
        &mut self,
        state: &mut NexusState,
        device: &smithay::reexports::input::Device,
    ) -> input::InputEventContext {
        self.ensure_input_device_association(state, device);
        let history_key = AbsoluteDeviceKey::Physical(device.sysname().to_string());
        let connector = self
            .input_output_associations
            .connector_for(device.sysname())
            .map(str::to_string);
        let Some(output) = connector.and_then(|connector| {
            self.outputs
                .iter()
                .find(|output| output.connector_name == connector)
        }) else {
            return input::InputEventContext::unavailable(self.output_scale, history_key);
        };
        let mapping = input::OutputAbsoluteMapping::new(
            crate::outputs::logical_size(&output.output),
            crate::outputs::origin(state, &output.output),
            output.output.current_transform(),
        );
        input::InputEventContext::output(
            crate::outputs::scale(&output.output),
            mapping,
            history_key,
        )
    }

    /// 接続済みコネクタを走査し、切断された出力を外し、新規接続を追加する。
    /// udevを待たず2秒間隔で呼ぶことで、挿抜に追従する。
    fn scan_outputs(&mut self, state: &mut NexusState) -> bool {
        let connected = match connected_connectors(&self.drm_device) {
            Ok(c) => c,
            Err(e) => {
                tracing::debug!("DRM: connector scan failed: {e}");
                return false;
            }
        };
        let connected_set: std::collections::HashSet<_> =
            connected.iter().map(|(c, _)| *c).collect();

        // 切断された出力を外す。
        let mut output_set_changed = false;
        let mut removed = Vec::new();
        for (i, o) in self.outputs.iter().enumerate() {
            if !connected_set.contains(&o.connector) {
                removed.push(i);
            }
        }
        for i in removed.into_iter().rev() {
            let o = self.outputs.remove(i);
            state.space.unmap_output(&o.output);
            self.display_handle.remove_global::<NexusState>(o.global);
            tracing::info!("DRM: output {} disconnected", o.output.name());
            output_set_changed = true;
            state.layout_dirty = true;
            state.redraw_dirty = true;
            // 消えた出力のscene/DOM/textureは `prepare_ui_scenes` の
            // registry同期で破棄する。per-output source policyは保持し、
            // replugで同じ出力名へ戻ったときに再適用する。
        }

        let resources = match self.drm_device.resource_handles() {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("DRM: resource_handles: {e}");
                // 出力追加は本次見送るが、既に外したoutputのheadを
                // `finished` にしないまま残すとserial staleが恒久化する。
                if output_set_changed {
                    crate::output_management::notify_output_hotplug(state);
                }
                return output_set_changed;
            }
        };
        let mut used: std::collections::HashSet<_> = self.outputs.iter().map(|o| o.crtc).collect();
        let mut next_x: i32 = self
            .outputs
            .iter()
            .map(|o| {
                let (w, _) = crate::outputs::logical_size(&o.output);
                state
                    .space
                    .output_geometry(&o.output)
                    .map(|g| g.loc.x + w)
                    .unwrap_or(0)
            })
            .max()
            .unwrap_or(0);

        for (idx, (conn, info)) in connected.iter().enumerate() {
            if self.outputs.iter().any(|o| o.connector == *conn) {
                continue;
            }
            let name = connector_name(*conn, info);
            let kernel_name = kernel_connector_name(info);
            if !output_selected(&self.selected, &name, *conn, idx) {
                continue;
            }
            let mode = self
                .desired_refresh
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
            let Some(crtc) = pick_crtc(&self.drm_device, &resources, info, &used) else {
                tracing::warn!("DRM: no free CRTC for {name}");
                continue;
            };
            used.insert(crtc);
            let mm = info.size().unwrap_or((0, 0));
            match create_output(
                &mut self.drm_device,
                &self.gbm,
                &self.display_handle,
                &mut self.renderer,
                &self.color_formats,
                &self.renderer_formats,
                *conn,
                crtc,
                mode,
                mm,
                name,
                kernel_name,
                self.output_scale,
                next_x,
            ) {
                Ok(out) => {
                    let (lw, _) = crate::outputs::logical_size(&out.output);
                    state.space.map_output(&out.output, (next_x, 0));
                    next_x += lw;
                    self.outputs.push(out);
                    output_set_changed = true;
                    state.layout_dirty = true;
                    state.redraw_dirty = true;
                }
                Err(e) => tracing::warn!("DRM: failed to create output: {e:?}"),
            }
        }

        if output_set_changed {
            crate::output_management::notify_output_hotplug(state);
        }

        if !self.outputs.is_empty() {
            self.refresh_hz = self.outputs[0].refresh_hz;
            state.refresh_hz = self.refresh_hz;
        }
        output_set_changed
    }
}

impl crate::backend::Backend for DrmBackend {
    fn refresh_hz(&self) -> i32 {
        self.refresh_hz
    }

    fn reconcile_outputs(&mut self, state: &mut NexusState) -> bool {
        // udev通知または定期scanを出力入力より先に反映する。scan_outputs()は
        // Spaceから消えたoutputをunmapするため、この後のregistry syncとinput
        // routingはlive outputだけを参照できる。
        let mut hotplug = false;
        while self.hotplug_rx.try_recv().is_ok() {
            hotplug = true;
        }
        let mut changed = false;
        if self.drm_device.is_active() && (hotplug || self.next_scan <= Instant::now()) {
            self.next_scan = Instant::now() + Duration::from_secs(2);
            changed = self.scan_outputs(state);
            if hotplug {
                state.layout_dirty = true;
                state.redraw_dirty = true;
            }
        }
        changed
    }

    fn post_dispatch(&mut self, state: &mut NexusState, js: &mut js::NexusJs) -> bool {
        // この周回で入力 (実/疑似) があったか。DPMSの復帰判定に使う。
        let mut had_input = false;

        while let Ok(event) = self.session_rx.try_recv() {
            match event {
                SessionEvent::PauseSession => {
                    tracing::info!("DRM: session paused (VT switch)");
                    // VT切替中はキー/ボタンの解放が届かない。保持状態を捨てる。
                    self.libinput.suspend();
                    state.held_hotkey = None;
                    state.drag = None;
                    state.resize = None;
                    self.drm_device.pause();
                }
                SessionEvent::ActivateSession => {
                    tracing::info!("DRM: session activated");
                    if self.libinput.resume().is_err() {
                        tracing::warn!("DRM: libinput resume failed");
                    }
                    // anvil/niriと同様、楽観的に再開する (mode再設定は次のフレーム)。
                    if let Err(e) = self.drm_device.activate(false) {
                        tracing::warn!("DRM: activate failed: {e:?}");
                    }
                    for o in &mut self.outputs {
                        o.compositor.reset_buffers();
                    }
                    state.redraw_dirty = true;
                    had_input = true;
                }
            }
        }

        // startupで先に列挙したdeviceにも、output scanner後の関連付けを与える。
        let tracked_devices = state.input_devices.clone();
        for device in tracked_devices {
            self.ensure_input_device_association(state, &device);
        }

        let pending = std::mem::take(&mut *self.pending_input.borrow_mut());
        for event in pending {
            had_input = true;
            match event {
                smithay::backend::input::InputEvent::DeviceAdded { mut device } => {
                    let cfg = state.input_device_config.clone();
                    apply_device_config(&mut device, &cfg);
                    self.ensure_input_device_association(state, &device);
                    if !state.input_devices.contains(&device) {
                        state.input_devices.push(device);
                    }
                }
                smithay::backend::input::InputEvent::DeviceRemoved { device } => {
                    let sysname = device.sysname().to_string();
                    remove_input_device_state(
                        &mut self.input_output_associations,
                        &mut state.absolute_history,
                        &sysname,
                    );
                    state.input_device_connectors.remove(&sysname);
                    state.absolute_input_devices.remove(&sysname);
                    state.input_devices.retain(|d| d != &device);
                }
                event => {
                    use smithay::backend::input::Event as _;
                    let context = match &event {
                        smithay::backend::input::InputEvent::PointerMotionAbsolute {
                            event,
                            ..
                        } => {
                            // absolute motionを実際に送ったdeviceを記録する (実機検証用)。
                            state
                                .absolute_input_devices
                                .insert(event.device().sysname().to_string());
                            self.input_context_for_device(state, &event.device())
                        }
                        smithay::backend::input::InputEvent::TouchDown { event, .. } => {
                            state
                                .absolute_input_devices
                                .insert(event.device().sysname().to_string());
                            self.input_context_for_device(state, &event.device())
                        }
                        smithay::backend::input::InputEvent::TouchMotion { event, .. } => {
                            state
                                .absolute_input_devices
                                .insert(event.device().sysname().to_string());
                            self.input_context_for_device(state, &event.device())
                        }
                        _ => input::InputEventContext::direct(self.output_scale),
                    };
                    input::process_input_event(state, js, event, context);
                }
            }
        }

        // vblankはCRTC単位で届く。該当出力のフレーム送信を確定する。
        let crtcs = std::mem::take(&mut *self.vblank.borrow_mut());
        for crtc in crtcs {
            if let Some(o) = self.outputs.iter_mut().find(|o| o.crtc == crtc) {
                match o.compositor.frame_submitted() {
                    Ok(Some(tag)) => {
                        let DrmFrameTag {
                            present_tag,
                            queued_at,
                            callbacks,
                        } = tag;
                        let latency_ms = queued_at.elapsed().as_secs_f64() * 1000.0;
                        tracing::debug!(
                            "DRM: present output={} latency={latency_ms:.2}ms lock={:?}",
                            o.output.name(),
                            present_tag,
                        );
                        if let Some(tag) = present_tag {
                            session_lock::record_presented(state, &o.output, tag);
                        }
                        // lock surfaceのframe callbackも実present後へ送る。
                        session_lock::send_frames(state, &o.output, state.clock.now());
                        // 通常window/layerのframe callbackとpresentation feedbackも、
                        // このvblank acknowledgementがpresent完了の境界になる。
                        callbacks.complete(&o.output, state.clock.now());
                    }
                    Ok(None) => {}
                    Err(e) => tracing::warn!("DRM: frame_submitted: {e:?}"),
                }
            }
        }

        had_input
    }

    fn update(&mut self, state: &mut NexusState, had_input: bool, _needs_redraw: bool) -> bool {
        // lock要求中は通常入力 尽管dpms timeoutが到来しても画面をoffにしない。
        if state.session_lock.active() && self.dpms_off {
            match self.drm_device.activate(false) {
                Ok(()) => {
                    self.dpms_off = false;
                    for output in &mut self.outputs {
                        output.compositor.reset_buffers();
                        let _ = output.compositor.reset_state();
                    }
                    tracing::info!("DRM: display on (session lock)");
                }
                Err(error) => {
                    // 表示を戻せない間はlock frameをpresentできないため、
                    // idle DPMSを再開して直ちに画面をoffへ戻さない。
                    tracing::warn!("DRM: failed to enable display for session lock: {error:?}");
                }
            }
        }
        // 入力があればDPMSから復帰する (次のpage flipでsurfaceが再有効化される)。
        // 内部再描画 (設定時計の更新等) だけでは復帰しない。
        if had_input {
            self.last_input = Instant::now();
            if self.dpms_off {
                self.dpms_off = false;
                tracing::info!("DRM: display on (input)");
            }
        }
        // 無入力が一定時間続けばDPMSで画面を消す。
        if !self.dpms_off
            && !state.session_lock.active()
            && self.dpms_timeout > Duration::ZERO
            && self.last_input.elapsed() >= self.dpms_timeout
            && self.drm_device.is_active()
        {
            let mut cleared = false;
            for o in &mut self.outputs {
                match o.compositor.clear() {
                    Ok(()) => cleared = true,
                    Err(e) => tracing::warn!("DRM: dpms off failed ({}): {e:?}", o.output.name()),
                }
            }
            if cleared {
                self.dpms_off = true;
                tracing::info!("DRM: display off (idle {:?})", self.last_input.elapsed());
            }
        }

        self.drm_device.is_active() && !self.dpms_off
    }

    fn idle_timeout(&self) -> Duration {
        if self.dpms_off {
            // 画面オフ中は入力待ち中心。イベントfdで起床するので長めでよい。
            Duration::from_millis(250)
        } else {
            Duration::from_millis(50)
        }
    }

    fn render(
        &mut self,
        state: &mut NexusState,
        structural: bool,
        pointer_moved: bool,
        last_pointer: Point<f64, Logical>,
    ) -> Result<crate::backend::RenderOutcome, RenderError> {
        let mut outcome = crate::backend::RenderOutcome::skipped();
        let mut first_err: Option<RenderError> = None;
        let _ = (pointer_moved, last_pointer); // カーソルはHWカーソル面が扱う

        for o in &mut self.outputs {
            let (damage, cursor, mut callbacks) = match render::render_drm_frame(
                state,
                &mut self.renderer,
                &o.output,
                &mut o.scene,
                structural,
                &mut o.surface_commits,
            ) {
                Ok(v) => v,
                Err(e) => {
                    first_err.get_or_insert(e);
                    continue;
                }
            };
            let rects = damage.len() as u32;
            let area: u64 = damage
                .iter()
                .map(|r| r.size.w.max(0) as u64 * r.size.h.max(0) as u64)
                .sum();
            let full = damage.len() == 1 && damage[0] == Rectangle::from_size(o.size);

            // DrmCompositorはfront-to-backexpects。Nexusのbottom-to-top
            // cursor groupだけを境界で反転し、scene textureは背面へ置く。
            let elems = drm_frame_elements(
                cursor,
                NexusRenderElement::Texture(o.scene.element(outputs::scale(&o.output))),
            );

            let clear = [0.05, 0.06, 0.12, 1.0];
            let result =
                o.compositor
                    .render_frame(&mut self.renderer, &elems, clear, FrameFlags::DEFAULT);
            match result {
                Ok(result) => {
                    let queued = !result.is_empty;
                    drop(result);
                    if queued {
                        let queued_at = Instant::now();
                        let presentation_seq = state.stats.presentation_seq;
                        callbacks.set_presentation_seq(presentation_seq);
                        match o.compositor.queue_frame(DrmFrameTag {
                            present_tag: state.session_lock.present_tag(&o.output),
                            queued_at,
                            callbacks,
                        }) {
                            Ok(()) => {
                                state.stats.presentation_seq =
                                    state.stats.presentation_seq.saturating_add(1);
                                outcome.queued = true;
                                outcome.full |= full;
                                outcome.rects = outcome.rects.saturating_add(rects);
                                outcome.area = outcome.area.saturating_add(area);
                            }
                            Err(e) => {
                                first_err.get_or_insert_with(|| {
                                    RenderError::Other(anyhow::anyhow!(
                                        "DRM queue_frame ({}): {e:?}",
                                        o.output.name()
                                    ))
                                });
                            }
                        }
                    }
                }
                Err(e) => {
                    first_err.get_or_insert_with(|| {
                        RenderError::Other(anyhow::anyhow!(
                            "DRM render_frame ({}): {e:?}",
                            o.output.name()
                        ))
                    });
                }
            }
        }

        match first_err {
            Some(e) => Err(e),
            None => Ok(outcome),
        }
    }
}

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

/// 接続済みコネクタを列挙する。
fn connected_connectors(drm: &DrmDevice) -> Result<Vec<(connector::Handle, connector::Info)>> {
    let resources = drm
        .resource_handles()
        .map_err(|e| anyhow::anyhow!("drm resource_handles: {e}"))?;
    let mut out = Vec::new();
    for &conn in resources.connectors() {
        match drm.get_connector(conn, false) {
            Ok(info) if info.state() == connector::State::Connected => out.push((conn, info)),
            Ok(_) => {}
            Err(e) => tracing::debug!("DRM: get_connector {conn:?} failed: {e}"),
        }
    }
    Ok(out)
}

/// wl_output名。interface+idで機種内で安定させる (例: nexus-drm-HDMIA-0)。
fn connector_name(_conn: connector::Handle, info: &connector::Info) -> String {
    format!("nexus-drm-{:?}-{}", info.interface(), info.interface_id())
}

/// kernel/libinputが使うconnector名 (例: `eDP-1`, `HDMI-A-1`)。
fn kernel_connector_name(info: &connector::Info) -> String {
    format!("{}-{}", info.interface().as_str(), info.interface_id())
}

/// `NEXUS_OUTPUT` (カンマ区切り: 出力名 / コネクタid / 接続順index) を解析する。
/// 未設定・空・`all` は全出力。
fn parse_output_filter() -> Option<Vec<String>> {
    parse_output_filter_value(std::env::var("NEXUS_OUTPUT").ok().as_deref())
}

fn parse_output_filter_value(value: Option<&str>) -> Option<Vec<String>> {
    let v = value?.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("all") {
        return None;
    }
    Some(
        v.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

fn output_selected(
    filter: &Option<Vec<String>>,
    name: &str,
    conn: connector::Handle,
    idx: usize,
) -> bool {
    match filter {
        None => true,
        Some(tokens) => {
            let id = u32::from(conn).to_string();
            tokens
                .iter()
                .any(|t| t == name || t == &id || t == &idx.to_string())
        }
    }
}

/// 使用可能なCRTCを1つ選ぶ。connectorの現在CRTCを優先し、次に未使用のCRTC。
fn pick_crtc(
    drm: &DrmDevice,
    resources: &smithay::reexports::drm::control::ResourceHandles,
    info: &connector::Info,
    used: &std::collections::HashSet<crtc::Handle>,
) -> Option<crtc::Handle> {
    let preferred = info
        .current_encoder()
        .and_then(|enc| drm.get_encoder(enc).ok())
        .and_then(|enc| enc.crtc())
        .filter(|c| !used.contains(c));
    preferred.or_else(|| {
        resources
            .crtcs()
            .iter()
            .copied()
            .find(|c| !used.contains(c))
    })
}

/// connector/CRTC/モードから出力を作り、wl_outputグローバルを広告する。
#[allow(clippy::too_many_arguments)]
fn create_output(
    drm: &mut DrmDevice,
    gbm: &GbmDevice<DrmDeviceFd>,
    display_handle: &DisplayHandle,
    renderer: &mut GlesRenderer,
    color_formats: &[Fourcc],
    renderer_formats: &[smithay::backend::allocator::Format],
    conn: connector::Handle,
    crtc: crtc::Handle,
    mode: smithay::reexports::drm::control::Mode,
    mm: (u32, u32),
    name: String,
    kernel_name: String,
    output_scale: f64,
    x: i32,
) -> Result<DrmOutput> {
    let (w, h) = mode.size();
    let size = Size::<i32, Physical>::from((w as i32, h as i32));
    let refresh_hz = (mode.vrefresh() as i32).clamp(24, 360);
    let wl_mode = Mode {
        size,
        refresh: refresh_hz * 1000,
    };
    let output = Output::new(
        name.clone(),
        PhysicalProperties {
            size: (mm.0 as i32, mm.1 as i32).into(),
            subpixel: Subpixel::Unknown,
            make: "Nexus".into(),
            model: "DRM".into(),
        },
    );
    output.change_current_state(
        Some(wl_mode),
        Some(Transform::Normal),
        Some(OutputScale::Fractional(output_scale)),
        Some((x, 0).into()),
    );
    output.set_preferred(wl_mode);

    let drm_surface = drm
        .create_surface(crtc, mode, &[conn])
        .map_err(|e| anyhow::anyhow!("drm surface {name}: {e:?}"))?;
    let allocator = GbmAllocator::new(
        gbm.clone(),
        GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    );
    // import_node に None を渡すと direct scanout は行われない (将来対応)。
    let exporter = GbmFramebufferExporter::new(gbm.clone(), None);
    let cursor_size = drm.cursor_size();
    let compositor = DrmCompositor::new(
        OutputModeSource::Auto(output.clone()),
        drm_surface,
        None,
        allocator,
        exporter,
        color_formats.iter().copied(),
        renderer_formats.iter().copied(),
        cursor_size,
        Some(gbm.clone()),
    )
    .map_err(|e| anyhow::anyhow!("drm compositor {name}: {e:?}"))?;

    let scene = render::DrmScene::new(renderer, size)
        .map_err(|e| anyhow::anyhow!("scene target {name}: {e:?}"))?;

    let global = output.create_global::<NexusState>(display_handle);
    tracing::info!(
        "DRM: output {name} conn {conn:?} crtc {crtc:?} {}x{}@{} at x={x}",
        w,
        h,
        refresh_hz
    );
    Ok(DrmOutput {
        connector: conn,
        connector_name: kernel_name,
        crtc,
        compositor,
        scene,
        output,
        size,
        refresh_hz,
        surface_commits: std::collections::HashMap::new(),
        global,
    })
}

pub(crate) fn run() -> Result<()> {
    // セッション (seat) の準備。
    //
    // login セッション (tty) では logind/libseat 経由で /dev/dri/* を開ける。
    // seat を持たないセッション (SSH/tmux 等) では logind が TakeDevice を EPERM で
    // 拒否するため、デバイスファイルを直接 open する方式へフォールバックする。
    let force_direct = crate::env_flag("NEXUS_DRM_NO_SEAT");
    let seat_override = std::env::var("NEXUS_SEAT").ok();

    let (mut session, seat_notifier) = if force_direct {
        tracing::warn!(
            "DRM: NEXUS_DRM_NO_SEAT=1 — seat-less direct device access (VT switching unavailable)"
        );
        (DrmSession::direct(seat_override.as_deref()), None)
    } else {
        match LibSeatSession::new() {
            Ok((seat, notifier)) => (
                DrmSession {
                    name: seat.seat(),
                    seat: Some(seat),
                    direct: false,
                },
                Some(notifier),
            ),
            Err(e) => {
                tracing::warn!(
                    "DRM: libseat session unavailable ({e:?}); using seat-less direct device access"
                );
                (DrmSession::direct(seat_override.as_deref()), None)
            }
        }
    };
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

    let fd = match session.open(&path, OFlags::RDWR | OFlags::CLOEXEC) {
        Ok(fd) => fd,
        Err(e) if e.as_errno() == Some(libc::EPERM) => {
            // seat なしセッションでは logind が TakeDevice を拒否する。
            // ACL / グループ権限 (video) があれば直接 open できる。
            tracing::warn!(
                "DRM: session open {:?} denied ({e:?}); retrying with direct device access",
                path
            );
            session.switch_to_direct();
            session
                .open(&path, OFlags::RDWR | OFlags::CLOEXEC)
                .map_err(|e| anyhow::anyhow!("open {:?}: {e:?}", path))?
        }
        Err(e) => return Err(anyhow::anyhow!("session open {:?}: {e:?}", path)),
    };
    let drm_fd = DrmDeviceFd::new(DeviceFd::from(fd));

    let (drm_device, drm_notifier) =
        DrmDevice::new(drm_fd.clone(), true).map_err(|e| anyhow::anyhow!("drm device: {e:?}"))?;
    let gbm = GbmDevice::new(drm_fd.clone()).map_err(|e| anyhow::anyhow!("gbm device: {e:?}"))?;

    let desired_refresh = std::env::var("NEXUS_REFRESH")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .map(|hz| hz.clamp(24, 360));

    let egl_display = unsafe { EGLDisplay::new(gbm.clone()) }
        .map_err(|e| anyhow::anyhow!("egl display: {e:?}"))?;
    let egl_context =
        EGLContext::new(&egl_display).map_err(|e| anyhow::anyhow!("egl context: {e:?}"))?;
    let mut renderer =
        unsafe { GlesRenderer::new(egl_context) }.map_err(|e| anyhow::anyhow!("gles: {e:?}"))?;

    let color_formats = [Fourcc::Xrgb8888, Fourcc::Argb8888];
    let renderer_formats: Vec<_> = renderer.dmabuf_formats().iter().copied().collect();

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

    let output_scale = std::env::var("NEXUS_SCALE")
        .ok()
        .and_then(|value| outputs::parse_scale(&value))
        .unwrap_or(1.0);

    let mut state = NexusState::new(display_handle.clone(), event_loop.handle());
    state.drm_session = Some(session.clone());
    state.socket_name = socket_name.clone();

    match renderer.bind_wl_display(&display_handle) {
        Ok(_) => tracing::info!("DRM: EGL bound to Wayland display (dmabuf enabled)"),
        Err(e) => tracing::warn!("DRM: bind_wl_display failed, GPU clients may not work: {e:?}"),
    }
    let dmabuf_formats = renderer.dmabuf_formats();
    // linux-dmabuf v4 feedback: レンダーノードと対応フォーマットをクライアントへ
    // 伝え、GPUクライアントが最適なバッファを確保できるようにする。
    // feedback構築に失敗した場合は従来のv3広告へフォールバックする。
    let dmabuf_global = match drm_fd.dev_id() {
        Ok(dev_id) => {
            match smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(
                dev_id,
                dmabuf_formats.iter().copied(),
            )
            .build()
            {
                Ok(feedback) => {
                    tracing::info!("zwp_linux_dmabuf_v1 advertised (v4 feedback, dev {dev_id})");
                    state
                        .protocols
                        .dmabuf_state
                        .create_global_with_default_feedback::<NexusState>(
                            &display_handle,
                            &feedback,
                        )
                }
                Err(e) => {
                    tracing::warn!("dmabuf feedback build failed, using v3: {e}");
                    state.protocols.dmabuf_state.create_global::<NexusState>(
                        &display_handle,
                        dmabuf_formats.iter().copied(),
                    )
                }
            }
        }
        Err(e) => {
            tracing::warn!("drm dev_id unavailable, using dmabuf v3: {e}");
            state
                .protocols
                .dmabuf_state
                .create_global::<NexusState>(&display_handle, dmabuf_formats.iter().copied())
        }
    };
    state.dmabuf_formats = dmabuf_formats;
    state.protocols.dmabuf_global = Some(dmabuf_global);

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

    // vblankはCRTC単位で届く。post_dispatchで該当出力のframe_submittedに使う。
    let vblank: Rc<RefCell<Vec<crtc::Handle>>> = Rc::new(RefCell::new(Vec::new()));
    let vblank_flag = vblank.clone();
    event_loop
        .handle()
        .insert_source(drm_notifier, move |event, _, _state| match event {
            DrmEvent::VBlank(crtc) => vblank_flag.borrow_mut().push(crtc),
            DrmEvent::Error(e) => tracing::warn!("DRM: event error: {e:?}"),
        })
        .map_err(|e| anyhow::anyhow!("insert_source: {e:?}"))?;

    // seat なしセッションには pause/activate 通知が無い (channel は閉じ)。
    let (session_tx, session_rx) = channel();
    if let Some(notifier) = seat_notifier {
        event_loop
            .handle()
            .insert_source(notifier, move |event, _, _state| {
                let _ = session_tx.send(event);
            })
            .map_err(|e| anyhow::anyhow!("insert_source: {e:?}"))?;
    }

    // 出力のホットプラグをudevイベントで検知する。2秒ポーリングの補助として、
    // イベントを受けたら即座にスキャンする。専用スレッドで監視しチャネルで通知する。
    let (hotplug_tx, hotplug_rx) = channel::<()>();
    std::thread::spawn(move || {
        let monitor = ::udev::MonitorBuilder::new()
            .and_then(|b| b.match_subsystem("drm"))
            .and_then(|b| b.listen());
        let monitor = match monitor {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!("DRM: udev monitor unavailable, using polling only: {e}");
                return;
            }
        };
        for _event in monitor.iter() {
            if hotplug_tx.send(()).is_err() {
                break;
            }
        }
    });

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

    // アイドル時にDPMSで画面を消す。NEXUS_DPMS_TIMEOUT秒 (0で無効)。既定5分。
    let dpms_timeout = std::env::var("NEXUS_DPMS_TIMEOUT")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(300));
    let selected = parse_output_filter();
    let mut backend = DrmBackend {
        drm_device,
        gbm,
        renderer,
        display_handle: display_handle.clone(),
        outputs: Vec::new(),
        input_output_associations: InputOutputAssociations::default(),
        output_scale,
        refresh_hz: desired_refresh.unwrap_or(60),
        color_formats,
        renderer_formats,
        selected,
        desired_refresh,
        libinput,
        vblank,
        session_rx,
        hotplug_rx,
        pending_input,
        dpms_timeout,
        dpms_off: false,
        last_input: Instant::now(),
        next_scan: Instant::now(),
    };
    backend.scan_outputs(&mut state);
    if backend.outputs.is_empty() {
        anyhow::bail!("no connected DRM connector with an available CRTC");
    }
    state.refresh_hz = backend.refresh_hz;
    let (w, h) = backend
        .outputs
        .first()
        .map(|o| (o.size.w, o.size.h))
        .unwrap_or((0, 0));

    tracing::info!("==============================================");
    tracing::info!(" Nexus Compositor (DRM backend) 起動");
    tracing::info!(" WAYLAND_DISPLAY={:?}", socket_name);
    tracing::info!(
        " 出力: {} 個 (先頭 {}x{} @ {}Hz scale {})",
        backend.outputs.len(),
        w,
        h,
        backend.refresh_hz,
        output_scale
    );
    tracing::info!("==============================================");

    // JSの `Nexus.outputs()` が起動直後から出力一覧とscene IDを返すようにする。
    // registryを先に同期し、scene未生成の`sceneId: null`を起動時に公開しない。
    // (JS設定の読み込みは NexusJs::new() 内で行われるため、その前に
    //  出力スナップショットを投入する)
    state.prepare_ui_scenes();
    js::set_outputs(state.output_infos());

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

    crate::backend::run_loop(
        &mut backend,
        &mut event_loop,
        &mut display,
        &mut state,
        &mut js,
    )?;

    tracing::info!("Nexus Compositor (DRM) 終了");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(id: u32) -> connector::Handle {
        connector::Handle::from(std::num::NonZeroU32::new(id).unwrap())
    }

    #[test]
    fn output_filter_absent_or_all_selects_everything() {
        assert_eq!(parse_output_filter_value(None), None);
        assert_eq!(parse_output_filter_value(Some("")), None);
        assert_eq!(parse_output_filter_value(Some("   ")), None);
        assert_eq!(parse_output_filter_value(Some("all")), None);
        assert_eq!(parse_output_filter_value(Some("ALL")), None);
    }

    #[test]
    fn output_filter_splits_and_trims_tokens() {
        assert_eq!(
            parse_output_filter_value(Some("HDMI-A-1, 2,,nexus-drm-EmbeddedDisplayPort-1")),
            Some(vec![
                "HDMI-A-1".to_string(),
                "2".to_string(),
                "nexus-drm-EmbeddedDisplayPort-1".to_string()
            ])
        );
    }

    #[test]
    fn output_selection_matches_name_id_or_index() {
        let filter = Some(vec!["HDMI-A-1".to_string(), "2".to_string()]);
        assert!(output_selected(&filter, "HDMI-A-1", conn(1), 0));
        assert!(output_selected(&filter, "DP-1", conn(2), 1));
        assert!(!output_selected(&filter, "DP-2", conn(3), 5));
        assert!(output_selected(&None, "anything", conn(9), 4));
    }

    #[test]
    fn input_device_uses_kernel_connector_name() {
        let mut associations = InputOutputAssociations::default();
        let connectors = vec!["eDP-1".to_string(), "HDMI-A-1".to_string()];
        associations.associate("event-touchscreen", Some("HDMI-A-1"), &connectors);
        assert_eq!(
            associations.connector_for("event-touchscreen"),
            Some("HDMI-A-1")
        );
    }

    #[test]
    fn input_device_fallback_is_stable_until_removal() {
        let mut associations = InputOutputAssociations::default();
        let connectors = vec!["eDP-1".to_string(), "HDMI-A-1".to_string()];
        associations.associate("event-touchpad", None, &connectors);
        assert_eq!(associations.connector_for("event-touchpad"), Some("eDP-1"));

        // outputの並び替え/追加では既存deviceの関連付けを動かさない。
        let reordered = vec!["HDMI-A-1".to_string(), "DP-1".to_string()];
        associations.associate("event-touchpad", Some("DP-1"), &reordered);
        assert_eq!(associations.connector_for("event-touchpad"), Some("eDP-1"));

        associations.remove("event-touchpad");
        assert_eq!(associations.connector_for("event-touchpad"), None);
    }

    #[test]
    fn removing_an_input_device_clears_only_its_association_and_history() {
        let mut associations = InputOutputAssociations::default();
        let connectors = vec![
            "eDP-1".to_string(),
            "HDMI-A-1".to_string(),
            "DP-1".to_string(),
        ];
        associations.associate("event-a", Some("eDP-1"), &connectors);
        associations.associate("event-b", Some("HDMI-A-1"), &connectors);

        let mut history = HashMap::new();
        history.insert(
            AbsoluteDeviceKey::Physical("event-a".into()),
            Point::<f64, Logical>::from((10.0, 20.0)),
        );
        history.insert(
            AbsoluteDeviceKey::Physical("event-b".into()),
            Point::<f64, Logical>::from((30.0, 40.0)),
        );

        remove_input_device_state(&mut associations, &mut history, "event-a");
        assert_eq!(associations.connector_for("event-a"), None);
        assert!(!history.contains_key(&AbsoluteDeviceKey::Physical("event-a".into())));
        assert_eq!(associations.connector_for("event-b"), Some("HDMI-A-1"));
        assert!(history.contains_key(&AbsoluteDeviceKey::Physical("event-b".into())));

        // A re-added device may select a new connector and starts with a
        // fresh absolute history.
        associations.associate("event-a", Some("DP-1"), &connectors);
        assert_eq!(associations.connector_for("event-a"), Some("DP-1"));
    }

    #[test]
    fn drm_frame_elements_are_front_to_back_with_scene_at_the_back() {
        assert_eq!(
            drm_frame_elements(vec!["cursor-bottom", "cursor-top"], "scene"),
            vec!["cursor-top", "cursor-bottom", "scene"]
        );
    }

    #[test]
    fn unknown_output_name_falls_back_to_first_mapped_output() {
        let mut associations = InputOutputAssociations::default();
        let connectors = vec!["eDP-1".to_string(), "HDMI-A-1".to_string()];
        associations.associate("event-unknown", Some("missing-1"), &connectors);
        assert_eq!(associations.connector_for("event-unknown"), Some("eDP-1"));
    }
}
