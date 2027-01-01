//! 実機DRM/GBM/libinput/sessionバックエンド。
//!
//! `--features drm` でのみコンパイルされる。既定 (winit) ビルドには含まれない。
//! libseat + udev + GBM/GLES + libinput で接続済みコネクタを駆動する。
//! シーンをオフスクリーンテクスチャに焼き、`DrmCompositor` で主面と
//! HWカーソル面へ合成する。ホットプラグ・複数出力に対応。
//! direct scanout (クライアントdmabufの直接scanout) は未対応。
//!
//! 有効化: `MISTY_BACKEND=drm cargo run --features drm`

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
        drm::control::{
            atomic::AtomicModeReq, connector, crtc, plane, property, AtomicCommitFlags,
            Device as ControlDevice, Mode as DrmMode, ResourceHandle,
        },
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
/// (`MISTY_DRM_NO_SEAT=1` で明示的に強制もできる)。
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
    /// seat なし (直接 open) セッションを作る。seat 名は `MISTY_SEAT` か `seat0`。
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
    /// connectorが持つmode一覧 (hardware mode setの要求をDRM modeへ戻すため)。
    modes: Vec<DrmMode>,
    surface_commits: render::SurfaceCommitMap,
    global: smithay::reexports::wayland_server::backend::GlobalId,
    /// vblank acknowledgement待ちのframeがあるかどうか (D-2)。
    ///
    /// connectorを停止するとvblank eventが可靠に届かないため、停止処理は
    /// pending frameが解決するまで待つ。
    frame_pending: bool,
    /// disable処理中 (pending frameの完了待ち) の出力 (D-2)。
    ///
    /// trueのあいだは描画を止めて、pending frameが早く解決するようにする。
    disabling: bool,
    /// primary planeが `rotation` property を持つか (D-3)。
    ///
    /// falseのときはhardware plane rotationを使えないため、180度回転も
    /// renderer (software) 側で行う。
    plane_rotation: bool,
}

impl DrmOutput {
    /// 広告済みmodeに対応するDRM modeを返す。
    ///
    /// `wlr-output-management-v1` のmode requestはWayland側の `Mode` として
    /// 届くため、connectorが持つDRM modeへ戻す必要がある。
    fn drm_mode_for(&self, mode: Mode) -> Option<DrmMode> {
        self.modes
            .iter()
            .copied()
            .find(|candidate| drm_mode_to_wl_mode(*candidate) == mode)
    }
}

/// DRMのmodeをWaylandのmode表現へ変換する。
///
/// `wlr-output-management-v1` のmode refleshはmHzで通知するため、Wayland側の
/// `Mode.refresh` も同じ単位 (mHz) にする。広告するmodeと実際のDRM modeが
/// 一致するよう、変換は1箇所にまとめる。
fn drm_mode_to_wl_mode(mode: DrmMode) -> Mode {
    let (w, h) = mode.size();
    let refresh_hz = (mode.vrefresh() as i32).clamp(24, 360);
    Mode {
        size: Size::<i32, Physical>::from((w as i32, h as i32)),
        refresh: refresh_hz * 1000,
    }
}

/// DRM objectのproperty handleを名前で探す (D-2)。
fn property_handle<T: ResourceHandle>(
    drm: &DrmDevice,
    object: T,
    name: &str,
) -> Result<property::Handle, String> {
    let props = drm
        .get_properties(object)
        .map_err(|error| format!("failed to read the properties of {name}: {error}"))?;
    for (handle, _) in props.iter() {
        let info = drm
            .get_property(*handle)
            .map_err(|error| format!("failed to read a property of {name}: {error}"))?;
        if info.name().to_string_lossy() == name {
            return Ok(*handle);
        }
    }
    Err(format!("property {name} is not available"))
}

/// connectorの `panel orientation` property を読み、monitor transformへ変換する (D-3)。
///
/// kernelのfb-helperと同じ扱いである。`panel orientation` はimmutableな
/// 「panelの物理的な向き」を示すだけで、userspace是其補正 (画像の回転) を
/// 行う必要がある。connectorにpropertyが無い (外部monitor等) 場合は `None`
/// (向きは不明 → Normal)。
///
/// enumの値ではなく **名前** で対応付ける。kernelのenum値順はバージョンで
/// 変わることがあり、名前なら安定だから。
fn panel_orientation_transform(drm: &DrmDevice, conn: connector::Handle) -> Option<Transform> {
    let props = drm.get_properties(conn).ok()?;
    for (handle, raw) in props.iter() {
        let Ok(info) = drm.get_property(*handle) else {
            continue;
        };
        if info.name().to_string_lossy() != "panel orientation" {
            continue;
        }
        let property::ValueType::Enum(values) = info.value_type() else {
            return None;
        };
        let value = values.get_value_from_raw_value(*raw)?;
        return match value.name().to_string_lossy().as_ref() {
            "Normal" => Some(Transform::Normal),
            "Upside Down" => Some(Transform::_180),
            "Left Side Up" => Some(Transform::_90),
            "Right Side Up" => Some(Transform::_270),
            other => {
                tracing::warn!("DRM: unknown panel orientation {other:?}");
                None
            }
        };
    }
    None
}

/// primary planeが `rotation` property を持つか調べる (D-3)。
///
/// `rotation` property が無いplaneにrotationを要求しても、kernelは
/// エラーを出してcommitだけ通す (画面は回転しない)。誤ったsuccessを
/// 避けるため、hardware rotationを使う前に必ずcapabilityを確認する。
///
/// 無い場合は renderer (software) 側の回転へ落とす。
fn plane_supports_rotation(drm: &DrmDevice, plane: plane::Handle) -> bool {
    let supported = property_handle(drm, plane, "rotation").is_ok();
    if !supported {
        tracing::warn!(
            "DRM: the primary plane has no rotation property (hardware rotation is unavailable)"
        );
    }
    supported
}

/// transformとplaneのcapabilityからhardware plane rotationを使うか決める (D-3)。
///
/// hardware rotation (primary planeの `rotation` property) は
/// framebufferの寸法が変わらない180度だけで使える。90/270度は
/// framebufferの寸法がmodeと合わなくなるため renderer側で回転させる。
///
/// planeが `rotation` property を持たない場合も renderer側へ落とす
/// (kernelはrotationを無視してcommitするため、誤ったsuccessになる)。
fn hardware_rotation_for(transform: Transform, plane_rotation: bool) -> bool {
    transform == Transform::_180 && plane_rotation
}

/// connectorを停止するatomic requestを作る (D-2)。
/// connectorのCRTC_IDを外し、CRTCをinactiveにして、対象CRTCに紐づくplaneの
/// framebufferを解除する。kernelはCRTCを無効化する時にplaneも同時に
/// 無効化することを要求するため、planeの解除も同じrequestへ含める。
fn build_connector_stop_request(
    drm: &DrmDevice,
    conn: connector::Handle,
    crtc: crtc::Handle,
) -> Result<AtomicModeReq, String> {
    let mut req = AtomicModeReq::new();
    let connector_crtc = property_handle(drm, conn, "CRTC_ID")?;
    req.add_property(conn, connector_crtc, property::Value::CRTC(None));
    let active = property_handle(drm, crtc, "ACTIVE")?;
    req.add_property(crtc, active, property::Value::Boolean(false));
    let mode = property_handle(drm, crtc, "MODE_ID")?;
    req.add_property(crtc, mode, property::Value::Blob(0));

    let crtc_id = u64::from(u32::from(crtc));
    let planes = drm
        .plane_handles()
        .map_err(|error| format!("failed to list the planes: {error}"))?;
    for plane in planes {
        let props = drm
            .get_properties(plane)
            .map_err(|error| format!("failed to read the properties of a plane: {error}"))?;
        let mut plane_crtc = None;
        let mut plane_fb = None;
        let mut plane_crtc_value = None;
        for (handle, value) in props.iter() {
            let info = drm
                .get_property(*handle)
                .map_err(|error| format!("failed to read a property of a plane: {error}"))?;
            match info.name().to_string_lossy().as_ref() {
                "CRTC_ID" => {
                    plane_crtc = Some(*handle);
                    plane_crtc_value = Some(*value);
                }
                "FB_ID" => plane_fb = Some(*handle),
                _ => {}
            }
        }
        // 対象CRTCに紐づくplaneだけを解除する。
        if plane_crtc_value != Some(crtc_id) {
            continue;
        }
        if let Some(handle) = plane_crtc {
            req.add_property(plane, handle, property::Value::CRTC(None));
        }
        if let Some(handle) = plane_fb {
            req.add_property(plane, handle, property::Value::Framebuffer(None));
        }
    }
    Ok(req)
}

/// connectorを物理的に停止する (D-2)。
///
/// atomic commitでconnectorをCRTCから外し、CRTCをinactiveにする。先に
/// test commitで要求が通るか確認し、commitできない場合は `Err` を返す
/// (誤ったsuccessを返さない)。
fn stop_connector(
    drm: &DrmDevice,
    conn: connector::Handle,
    crtc: crtc::Handle,
) -> Result<(), String> {
    if !drm.is_atomic() {
        return Err("atomic modesetting is not available on this device".to_string());
    }
    let req = build_connector_stop_request(drm, conn, crtc)?;
    drm.atomic_commit(
        AtomicCommitFlags::ALLOW_MODESET | AtomicCommitFlags::TEST_ONLY,
        req.clone(),
    )
    .map_err(|error| format!("connector stop test commit failed: {error}"))?;
    drm.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, req)
        .map_err(|error| format!("connector stop commit failed: {error}"))
}

/// hardware mode set の1出力分の変更内容 (D-1)。
struct ModeSetTarget {
    /// 出力名。
    output: String,
    /// 変更前のmode (revert用)。
    old_wl_mode: Mode,
    /// 変更後のmode。
    new_wl_mode: Mode,
    /// 変更前のDRM mode (revert用)。
    old_drm_mode: DrmMode,
}

/// hardware mode set のcommit待ち (D-1)。
///
/// kernelのmodesetはatomic commitで行うため、`use_mode` (test commit) の
/// 成功だけでは実際の画面切替は完了していない。応答 (`succeeded`) は実commitの
/// 成功まで保留し、commitに失敗した場合は `failed` + revertする。
struct AwaitingModeSet {
    /// 保留要求 (応答するconfigurationと適用する設定、期限を含む)。
    request: crate::output_management::PendingModeSet,
    /// 変更対象。
    targets: Vec<ModeSetTarget>,
    /// commitに成功した出力名。
    committed: Vec<String>,
}

/// 1出力分のtransform変更内容 (D-3)。
#[derive(Debug, Clone)]
struct TransformTarget {
    /// 出力名。
    output: String,
    /// 変更前のtransform (revert用)。
    old_transform: Transform,
    /// 変更後のtransform。
    new_transform: Transform,
}

/// 出力transform変更のcommit待ち (D-3)。
///
/// transform変更は次のatomic commitで実画面へ反映される。応答 (`succeeded`)
/// はcommit成功まで保留し、commitに失敗した場合は `failed` + revertする
/// (誤ったsuccessを返さない)。
struct AwaitingTransform {
    /// 保留要求 (応答するconfigurationと適用する設定、期限を含む)。
    request: crate::output_management::PendingTransformChanges,
    /// 変更対象。
    targets: Vec<TransformTarget>,
    /// commitに成功した出力名。
    committed: Vec<String>,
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
    /// hardware mode set のcommit待ち (D-1)。
    awaiting_mode_set: Option<AwaitingModeSet>,
    /// connectorの物理停止 (D-2) を許可するか。
    ///
    /// opt-in (`MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1`) が無い場合は
    /// disable要求を `failed` にする (誤ったsuccessを返さない)。
    physical_output_disable: bool,
    /// 出力transformの変更を実出力へ適用するか (D-3)。
    ///
    /// opt-in (`MISTY_DRM_HARDWARE_TRANSFORM=1`) が無い場合はtransform変更を
    /// `failed` にする (誤ったsuccessを返さない)。
    physical_output_transform: bool,
    /// 出力transform変更のcommit待ち (D-3)。
    awaiting_transform: Option<AwaitingTransform>,
}

/// Mistyのbottom-to-top要素列をDRM compositorのfront-to-back境界へ変換する。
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
    /// 出力のmode変更をJS/HTTPの出力スナップショットへ反映する。
    ///
    /// `/api/outputs` は起動時のスナップショットを保持しているため、
    /// hardware mode set で出力サイズが変わったら更新する。
    fn refresh_output_snapshot(state: &mut MistyState) {
        crate::layout::refresh_snapshot(state);
    }

    /// 出力のenable/disableを物理的に適用する (D-2)。
    ///
    /// disable: connectorをCRTCから外すatomic commitを行う。kernelの
    /// commit要求が通らない場合は何も変更せず失敗を返す (誤ったsuccessを
    /// 返さない)。connector停止でvblank eventが可靠に届かないため、
    /// pending frameが解決するまで `Deferred` を返して待つ。
    ///
    /// enable: connectorの再接続をtest commitで検証してから、`wl_output`
    /// globalを作り直してSpaceへmapし直す。実際の再接続は次のframe commit
    /// で行われる。
    fn toggle_output(
        &mut self,
        state: &mut MistyState,
        output: &Output,
        enable: bool,
    ) -> crate::backend::OutputToggleResult {
        let Some(index) = self
            .outputs
            .iter()
            .position(|entry| entry.output == *output)
        else {
            return crate::backend::OutputToggleResult::Failed(format!(
                "output {} is not managed by the DRM backend",
                output.name()
            ));
        };
        if enable {
            let Some(current_mode) = self.outputs[index].output.current_mode() else {
                return crate::backend::OutputToggleResult::Failed(format!(
                    "output {} has no current mode to restore",
                    output.name()
                ));
            };
            let Some(drm_mode) = self.outputs[index].drm_mode_for(current_mode) else {
                return crate::backend::OutputToggleResult::Failed(format!(
                    "the current mode of {} is unknown to the connector",
                    output.name()
                ));
            };
            // connectorの再接続が通るかtest commitで確認する。通らない場合
            // は `failed` (出力はdisableのまま)。
            if let Err(error) = self.outputs[index].compositor.use_mode(drm_mode) {
                return crate::backend::OutputToggleResult::Failed(format!(
                    "failed to re-attach the connector of {}: {error:?}",
                    output.name()
                ));
            }
            self.outputs[index].disabling = false;
            // globalを作り直してSpaceへmapし直す。
            let display_handle = self.display_handle.clone();
            self.outputs[index].global = output.create_global::<MistyState>(&display_handle);
            let location = output.current_location();
            output.change_current_state(None, None, None, Some(location));
            state.space.map_output(output, location);
            // `map_output` は末尾へ積むので、disable前のconnector順へ戻す
            // (出力の並びは focused() のフォールバックや /api/outputs に出る)。
            let order: Vec<Output> = self
                .outputs
                .iter()
                .map(|entry| entry.output.clone())
                .collect();
            crate::output_management::set_space_output_order(state, &order);
            tracing::info!("DRM: output {} re-enabled", output.name());
            return crate::backend::OutputToggleResult::Applied;
        }

        // disable: pending frameが解決するまで待つ。描画を止めると次の
        // vblankでframeが確定し、connector停止が安全に行える。
        if self.outputs[index].frame_pending {
            self.outputs[index].disabling = true;
            return crate::backend::OutputToggleResult::Deferred;
        }
        if !self.physical_output_disable {
            return crate::backend::OutputToggleResult::Failed(
                "physical output disable is not enabled (MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1)"
                    .to_string(),
            );
        }
        let conn = self.outputs[index].connector;
        let crtc = self.outputs[index].crtc;
        if let Err(reason) = stop_connector(&self.drm_device, conn, crtc) {
            self.outputs[index].disabling = false;
            return crate::backend::OutputToggleResult::Failed(reason);
        }
        // smithayの内部stateをkernelへ同期する (次のcommitでconnectorが
        // 再接続されるようにするため、currentとpendingの差分を残す)。
        if let Err(error) = self.outputs[index].compositor.reset_state() {
            tracing::warn!("DRM: failed to reset the compositor state: {error:?}");
        }
        self.outputs[index].disabling = false;
        let display_handle = self.display_handle.clone();
        state.space.unmap_output(output);
        display_handle.remove_global::<MistyState>(self.outputs[index].global.clone());
        tracing::info!("DRM: output {} disabled (connector stopped)", output.name());
        crate::backend::OutputToggleResult::Applied
    }

    /// 出力のtransformを実出力へ適用する (D-3)。
    ///
    /// transformの変更は次のatomic commitで実画面へ反映されるため、応答は
    /// commit成功まで保留する (D-1のmode setと同じ考え方)。
    ///
    /// 手順:
    /// 1. opt-inが無ければ `Failed` (誤ったsuccessを返さない)。
    /// 2. 出力のtransform stateとscene texture (display spaceサイズ) を更新する。
    /// 3. 180度だけ hardware plane rotation (`rotation` property) を使い、
    ///    90/270度は renderer (software) で回転させる。
    fn prepare_output_transform(
        &mut self,
        state: &mut MistyState,
        output: &Output,
        transform: Transform,
    ) -> crate::backend::OutputTransformResult {
        if !self.physical_output_transform {
            return crate::backend::OutputTransformResult::Failed(
                "physical output transform is not enabled (MISTY_DRM_HARDWARE_TRANSFORM=1)"
                    .to_string(),
            );
        }
        let Some(index) = self
            .outputs
            .iter()
            .position(|entry| entry.output == *output)
        else {
            return crate::backend::OutputTransformResult::Failed(format!(
                "output {} is not managed by the DRM backend",
                output.name()
            ));
        };
        let old_transform = self.outputs[index].output.current_transform();
        if old_transform == transform {
            // 変更なし。既に適用済みなので成功扱いでよい。
            return crate::backend::OutputTransformResult::Applied;
        }
        if !self.apply_transform_state(index, transform) {
            // scene textureの作り直しに失敗した。状態を元へ戻す。
            self.apply_transform_state(index, old_transform);
            return crate::backend::OutputTransformResult::Failed(
                "failed to prepare the transformed scene".to_string(),
            );
        }
        // transformで論理サイズが変わるため、layer-shellとlayoutを更新する。
        crate::layer_shell::arrange_output(&self.outputs[index].output);
        state.layout_dirty = true;
        state.redraw_dirty = true;
        tracing::info!(
            "DRM: output {} transform {:?} -> {:?}",
            output.name(),
            old_transform,
            transform
        );
        crate::backend::OutputTransformResult::Applied
    }

    /// 出力のtransform stateとscene textureを新しいtransformへ更新する (D-3)。
    ///
    /// scene textureはdisplay space (transform後のmodeサイズ) で焼く。 Wayland
    /// 可視のlogical spaceもpost-transformなので、window・layer・cursorと
    /// 同じ座標系になる。
    ///
    /// 180度はprimary planeの `rotation` property (hardware rotation) を使う。
    /// 90/270度はplaneの回転ではframebuffer寸法が合わないため、renderer
    /// (software) 側の回転に任せる。
    ///
    /// planeが `rotation` property を持たない場合もhardware rotationは
    /// 使わない (kernelがrotationを無視してcommitするため、誤ったsuccessに
    /// なる)。その場合はrenderer側の回転へ落とす。
    fn apply_transform_state(&mut self, index: usize, transform: Transform) -> bool {
        // 1. transformを状態へ反映する (display spaceのサイズを導出するため)。
        self.outputs[index]
            .output
            .change_current_state(None, Some(transform), None, None);
        let display_size = crate::outputs::display_physical_size(&self.outputs[index].output);
        // 2. scene textureをdisplay spaceサイズで作り直す。
        let scene = match render::DrmScene::new(&mut self.renderer, display_size) {
            Ok(scene) => scene,
            Err(error) => {
                tracing::warn!("DRM: failed to recreate the scene for the transform: {error:?}");
                return false;
            }
        };
        self.outputs[index].scene = scene;
        // 3. hardware plane rotationは180度だけ使う (fb寸法がmodeと一致する
        //    必要があるため)。planeが `rotation` property を持たない場合も
        //    renderer側の回転へ落とす。
        let hardware_rotation =
            hardware_rotation_for(transform, self.outputs[index].plane_rotation);
        self.outputs[index]
            .compositor
            .set_primary_plane_rotation(hardware_rotation);
        // 4. 出力全体が再描画されるよう、damage trackingを破棄する。
        //    (transformが変わると旧内容のまま混ざる)
        self.outputs[index].compositor.invalidate_damage();
        true
    }

    /// transform変更を元に戻す (commit失敗・timeout時の復旧)。
    fn revert_transform(&mut self, targets: &[TransformTarget]) {
        for target in targets {
            let Some(index) = self
                .outputs
                .iter()
                .position(|output| output.output.name() == target.output)
            else {
                continue;
            };
            if !self.apply_transform_state(index, target.old_transform) {
                tracing::warn!(
                    "DRM: failed to restore the previous transform of {}",
                    target.output
                );
            }
        }
    }

    /// 保留中の出力transform変更要求を処理する (D-3)。
    ///
    /// 1. 期限切れの要求を `failed` で片付ける (状態も元へ戻す)。
    /// 2. 対象出力と目標transformを解決する (無ければ `failed`)。
    /// 3. transform stateとsceneを新しいtransformへ更新し、commit待ちにする。
    ///
    /// 実際の画面切替は次の `render` 内のatomic commitで行われるため、
    /// `succeeded` の応答は commit成功まで保留する。
    fn process_transform_requests(&mut self, state: &mut MistyState) {
        let now = Instant::now();
        // 期限切れの要求を先に片付ける (queueに残り続けない)。
        let mut expired = Vec::new();
        state.pending_output_transforms.retain(|request| {
            if now > request.deadline {
                expired.push(request.clone());
                false
            } else {
                true
            }
        });
        for request in expired {
            tracing::warn!("output-management: output transform change timed out");
            // 期限切れの要求はまだ適用前 (queueにあるものは適用前のまま)。
            // 適用済みの分は `awaiting_transform` 側で復元する。
            request.config.failed();
            state.layout_dirty = true;
            state.redraw_dirty = true;
        }
        // commit待ちの要求が期限切れなら旧transformへ戻して `failed`。
        if let Some(awaiting) = self.awaiting_transform.take() {
            if now > awaiting.request.deadline {
                tracing::warn!("output-management: output transform commit timed out");
                self.revert_transform(&awaiting.targets);
                Self::refresh_output_snapshot(state);
                awaiting.request.config.failed();
                state.layout_dirty = true;
                state.redraw_dirty = true;
            } else {
                self.awaiting_transform = Some(awaiting);
            }
        }
        // commit待ちの要求がある間は新しい要求を開始しない (完了を待つ)。
        if self.awaiting_transform.is_some() {
            return;
        }
        let Some(request) = state.pending_output_transforms.first().cloned() else {
            return;
        };
        let mut targets: Vec<TransformTarget> = Vec::new();
        for change in &request.changes {
            let Some(index) = self
                .outputs
                .iter()
                .position(|output| output.output.name() == change.output)
            else {
                tracing::warn!(
                    "output-management: output {} disappeared before the transform change",
                    change.output
                );
                request.config.failed();
                return;
            };
            let old_transform = self.outputs[index].output.current_transform();
            if old_transform == change.transform {
                continue;
            }
            match self.prepare_output_transform(
                state,
                &self.outputs[index].output.clone(),
                change.transform,
            ) {
                crate::backend::OutputTransformResult::Applied => {
                    targets.push(TransformTarget {
                        output: change.output.clone(),
                        old_transform,
                        new_transform: change.transform,
                    });
                }
                crate::backend::OutputTransformResult::Failed(reason) => {
                    tracing::warn!("output-management: output transform change failed: {reason}");
                    self.revert_transform(&targets);
                    Self::refresh_output_snapshot(state);
                    state.pending_output_transforms.remove(0);
                    request.config.failed();
                    state.layout_dirty = true;
                    state.redraw_dirty = true;
                    return;
                }
            }
        }
        if targets.is_empty() {
            // 実際に変更什么都没ない (既に同じtransformだった)。
            state.pending_output_transforms.remove(0);
            crate::output_management::complete_output_transforms(state, &request, true);
            return;
        }
        state.pending_output_transforms.remove(0);
        self.awaiting_transform = Some(AwaitingTransform {
            request,
            targets,
            committed: Vec::new(),
        });
        tracing::info!(
            "output-management: output transform prepared ({} output(s))",
            self.awaiting_transform
                .as_ref()
                .map(|awaiting| awaiting.targets.len())
                .unwrap_or(0)
        );
    }

    /// 実commitの結果を変換要求の応答へ反映する (D-3)。
    ///
    /// 対象の出力だけ処理し、全ての対象出力がcommitできた時点で `succeeded` を
    /// 返してposition/scaleの論理状態を反映する。対象出力のcommit失敗は
    /// `failed` にして旧transformへ戻す。
    fn resolve_transform_commit(
        &mut self,
        state: &mut MistyState,
        output_name: &str,
        committed: bool,
    ) {
        let Some(mut awaiting) = self.awaiting_transform.take() else {
            return;
        };
        if !awaiting
            .targets
            .iter()
            .any(|target| target.output == output_name)
        {
            // 対象外の出力のcommit。transform変更とは無関係なので保留する。
            self.awaiting_transform = Some(awaiting);
            return;
        }
        if !committed {
            // commit失敗。旧transformへ戻して `failed` を返す。
            self.revert_transform(&awaiting.targets);
            Self::refresh_output_snapshot(state);
            awaiting.request.config.failed();
            state.layout_dirty = true;
            state.redraw_dirty = true;
            tracing::warn!("output-management: output transform commit failed on {output_name}");
            return;
        }
        if !awaiting.committed.iter().any(|name| name == output_name) {
            awaiting.committed.push(output_name.to_string());
        }
        let all_committed = awaiting
            .targets
            .iter()
            .all(|target| awaiting.committed.iter().any(|name| name == &target.output));
        if !all_committed {
            // 残りの出力がまだcommitされていない。pending transformは維持する。
            self.awaiting_transform = Some(awaiting);
            return;
        }
        // 全部commitできた: 論理状態 (position/scale) を反映して `succeeded`。
        crate::output_management::apply_logical_configuration(state, &awaiting.request.shared);
        crate::output_management::notify_output_state_changed(state);
        awaiting.request.config.succeeded();
        let details = awaiting
            .targets
            .iter()
            .map(|target| {
                format!(
                    "{}: {:?} -> {:?}",
                    target.output, target.old_transform, target.new_transform
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        tracing::info!("output-management: output transform succeeded ({details})");
    }

    /// 保留中のhardware mode set要求を処理する (D-1)。
    ///
    /// 1. 期限切れの要求を `failed` で片付ける。
    /// 2. 対象出力と目標DRM modeを解決する (無ければ `failed`)。
    /// 3. kernelのtest commit (`DrmCompositor::use_mode`) でmodesetが通るか
    ///    確認する。失敗時は何も変更せず `failed`。
    /// 4. 論理状態とsceneを新しいmodeへ更新し、commit待ちにする。
    ///
    /// 実際の画面切替は次の `render` 内のatomic commitで行われるため、
    /// `succeeded` の応答は commit成功まで保留する。
    fn process_mode_sets(&mut self, state: &mut MistyState) {
        let now = Instant::now();
        // 期限切れの要求を先に片付ける (queueに残り続けない)。
        let mut expired = Vec::new();
        state.pending_mode_sets.retain(|request| {
            if now > request.deadline {
                expired.push(request.clone());
                false
            } else {
                true
            }
        });
        for request in expired {
            tracing::warn!("output-management: hardware mode set timed out");
            request.config.failed();
        }
        // commit待ちの要求が期限切れなら旧modeへ戻して `failed`。
        if let Some(awaiting) = self.awaiting_mode_set.take() {
            if now > awaiting.request.deadline {
                tracing::warn!("output-management: hardware mode set commit timed out");
                self.revert_mode_set(&awaiting.targets);
                Self::refresh_output_snapshot(state);
                awaiting.request.config.failed();
                state.layout_dirty = true;
                state.redraw_dirty = true;
            } else {
                self.awaiting_mode_set = Some(awaiting);
            }
        }
        // commit待ちの要求がある間は新しい要求を開始しない (完了を待つ)。
        if self.awaiting_mode_set.is_some() {
            return;
        }
        let Some(request) = state.pending_mode_sets.first().cloned() else {
            return;
        };
        // 出力とmodeの解決。connectorのmode一覧に無いmodeは hardwareでは
        // 設定できないため `failed`。
        let mut plan: Vec<(usize, Mode, Mode, DrmMode, DrmMode)> = Vec::new();
        for target in &request.targets {
            let Some(index) = self
                .outputs
                .iter()
                .position(|output| output.output.name() == target.output)
            else {
                tracing::warn!(
                    "output-management: output {} disappeared before the mode set",
                    target.output
                );
                request.config.failed();
                return;
            };
            let Some(new_drm_mode) = self.outputs[index].drm_mode_for(target.mode) else {
                tracing::warn!(
                    "output-management: mode {:?} is not available on {}",
                    target.mode,
                    target.output
                );
                request.config.failed();
                return;
            };
            let old_wl_mode = self.outputs[index]
                .output
                .current_mode()
                .unwrap_or(target.mode);
            let Some(old_drm_mode) = self.outputs[index].drm_mode_for(old_wl_mode) else {
                tracing::warn!(
                    "output-management: current mode of {} is unknown to the connector",
                    target.output
                );
                request.config.failed();
                return;
            };
            plan.push((index, old_wl_mode, target.mode, old_drm_mode, new_drm_mode));
        }

        // kernelのtest commitでmodesetが通るか確認する。
        let mut prepared: Vec<ModeSetTarget> = Vec::new();
        for (index, old_wl_mode, new_wl_mode, old_drm_mode, new_drm_mode) in &plan {
            let output_name = self.outputs[*index].output.name();
            let result = self.outputs[*index].compositor.use_mode(*new_drm_mode);
            match result {
                Ok(()) => prepared.push(ModeSetTarget {
                    output: output_name,
                    old_wl_mode: *old_wl_mode,
                    new_wl_mode: *new_wl_mode,
                    old_drm_mode: *old_drm_mode,
                }),
                Err(error) => {
                    tracing::warn!("output-management: hardware mode set rejected: {error:?}");
                    // 途中まで変更した分だけ戻す。
                    self.revert_mode_set(&prepared);
                    Self::refresh_output_snapshot(state);
                    request.config.failed();
                    return;
                }
            }
        }
        // 論理状態とsceneを新しいmodeへ更新する。
        for target in &prepared {
            if !self.apply_mode_state(target) {
                self.revert_mode_set(&prepared);
                Self::refresh_output_snapshot(state);
                request.config.failed();
                return;
            }
        }
        if let Some(first) = self.outputs.first() {
            self.refresh_hz = first.refresh_hz;
            state.refresh_hz = self.refresh_hz;
        }
        state.pending_mode_sets.remove(0);
        self.awaiting_mode_set = Some(AwaitingModeSet {
            request,
            targets: prepared,
            committed: Vec::new(),
        });
        state.layout_dirty = true;
        state.redraw_dirty = true;
        tracing::info!(
            "output-management: hardware mode set prepared ({} output(s))",
            self.awaiting_mode_set
                .as_ref()
                .map(|awaiting| awaiting.targets.len())
                .unwrap_or(0)
        );
    }

    /// 出力のmode変更を論理状態 (output state / scene texture) へ反映する。
    ///
    /// sceneテクスチャはsize固定なので、新しいmodeのsizeで作り直す。
    fn apply_mode_state(&mut self, target: &ModeSetTarget) -> bool {
        let Some(index) = self
            .outputs
            .iter()
            .position(|output| output.output.name() == target.output)
        else {
            return false;
        };
        let size = target.new_wl_mode.size;
        let refresh_hz = (target.new_wl_mode.refresh / 1000).clamp(24, 360);
        let scene = match render::DrmScene::new(&mut self.renderer, size) {
            Ok(scene) => scene,
            Err(error) => {
                tracing::warn!("DRM: failed to recreate the scene at the new size: {error:?}");
                return false;
            }
        };
        let output = &mut self.outputs[index];
        output.scene = scene;
        output.size = size;
        output.refresh_hz = refresh_hz;
        output
            .output
            .change_current_state(Some(target.new_wl_mode), None, None, None);
        true
    }

    /// mode変更を元に戻す (commit失敗・timeout時の復旧)。
    ///
    /// kernelへのpending modeと論理状態 (output state / scene) を旧modeへ
    /// 戻す。戻したmodeは次のcommitで実画面へ反映される。
    fn revert_mode_set(&mut self, targets: &[ModeSetTarget]) {
        for target in targets {
            let Some(index) = self
                .outputs
                .iter()
                .position(|output| output.output.name() == target.output)
            else {
                continue;
            };
            if let Err(error) = self.outputs[index].compositor.use_mode(target.old_drm_mode) {
                tracing::warn!(
                    "DRM: failed to restore the previous mode of {}: {error:?}",
                    target.output
                );
                continue;
            }
            let size = target.old_wl_mode.size;
            let refresh_hz = (target.old_wl_mode.refresh / 1000).clamp(24, 360);
            let scene = match render::DrmScene::new(&mut self.renderer, size) {
                Ok(scene) => scene,
                Err(error) => {
                    tracing::warn!("DRM: failed to restore the scene size: {error:?}");
                    continue;
                }
            };
            let output = &mut self.outputs[index];
            output.scene = scene;
            output.size = size;
            output.refresh_hz = refresh_hz;
            output
                .output
                .change_current_state(Some(target.old_wl_mode), None, None, None);
        }
    }

    /// 実commitの結果を反映する (D-1)。
    ///
    /// `output_name` はcommitした出力名、`committed` はcommitに成功したか。
    /// 対象の出力だけ処理し、全ての対象出力がcommitできた時点で `succeeded` を
    /// 返してposition/scaleの論理状態を反映する。対象出力のcommit失敗は
    /// `failed` にして旧modeへ戻す。
    ///
    /// 対象外の出力のcommitは無関係なので保留する (複数出力で対象以外の
    /// 出力が最後にcommitされても、対象の結果を上書きしない)。
    fn resolve_mode_set_commit(
        &mut self,
        state: &mut MistyState,
        output_name: &str,
        committed: bool,
    ) {
        let Some(mut awaiting) = self.awaiting_mode_set.take() else {
            return;
        };
        if !awaiting
            .targets
            .iter()
            .any(|target| target.output == output_name)
        {
            // 対象外の出力のcommit。mode setとは無関係なので保留する。
            self.awaiting_mode_set = Some(awaiting);
            return;
        }
        if !committed {
            // commit失敗。旧modeへ戻して `failed` を返す。
            self.revert_mode_set(&awaiting.targets);
            Self::refresh_output_snapshot(state);
            awaiting.request.config.failed();
            state.layout_dirty = true;
            state.redraw_dirty = true;
            tracing::warn!("output-management: hardware mode set commit failed on {output_name}");
            return;
        }
        if !awaiting.committed.iter().any(|name| name == output_name) {
            awaiting.committed.push(output_name.to_string());
        }
        let all_committed = awaiting
            .targets
            .iter()
            .all(|target| awaiting.committed.iter().any(|name| name == &target.output));
        if !all_committed {
            // 残りの出力がまだcommitされていない。pending modeは維持する。
            self.awaiting_mode_set = Some(awaiting);
            return;
        }
        // 全部commitできた: 論理状態 (position/scale) を反映して `succeeded`。
        crate::output_management::apply_logical_configuration(state, &awaiting.request.shared);
        // `notify_output_state_changed` が `/api/outputs` のスナップショットも更新する。
        crate::output_management::notify_output_state_changed(state);
        awaiting.request.config.succeeded();
        // 実機計測用: どのmodeへ切り替えたかをログへ残す (refreshはmHz)。
        let details = awaiting
            .targets
            .iter()
            .map(|target| {
                format!(
                    "{}: {}x{}@{} -> {}x{}@{}",
                    target.output,
                    target.old_wl_mode.size.w,
                    target.old_wl_mode.size.h,
                    target.old_wl_mode.refresh,
                    target.new_wl_mode.size.w,
                    target.new_wl_mode.size.h,
                    target.new_wl_mode.refresh,
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        tracing::info!("output-management: hardware mode set succeeded ({details})");
    }

    /// libinput deviceをkernel connector出力へ関連付ける。
    ///
    /// 一度関連付けたdeviceはDeviceRemovedまで関連付けを変更しない。
    /// 解決したconnectorは観測用 (`/api/state` の `inputDevices`) にも記録する。
    fn ensure_input_device_association(
        &mut self,
        state: &mut MistyState,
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
        state: &mut MistyState,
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
    fn scan_outputs(&mut self, state: &mut MistyState) -> bool {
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
            self.display_handle.remove_global::<MistyState>(o.global);
            // 消えた出力のdisable状態も破棄する (物理的に存在しない出力は
            // 再enableの対象にならない)。
            state.disabled_outputs.remove(&o.output.downgrade());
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
                info.modes(),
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

    /// 全出力で直前のframeがvblank acknowledgement済みなら、client commitを
    /// 待たずに即描画する。pending中は次vblankでackされてから描画する。
    fn ready_for_immediate_client_commit(&self) -> bool {
        !self.outputs.iter().any(|o| o.frame_pending)
    }

    /// 出力のenable/disableを物理的に適用する (D-2)。
    fn apply_output_toggle(
        &mut self,
        state: &mut MistyState,
        output: &Output,
        enable: bool,
    ) -> crate::backend::OutputToggleResult {
        self.toggle_output(state, output, enable)
    }

    /// 出力のtransformを物理的に適用する (D-3)。
    ///
    /// opt-in (`MISTY_DRM_HARDWARE_TRANSFORM=1`) が無い場合は `Failed`
    /// (誤ったsuccessを返さない)。
    fn apply_output_transform(
        &mut self,
        state: &mut MistyState,
        output: &Output,
        transform: Transform,
    ) -> crate::backend::OutputTransformResult {
        self.prepare_output_transform(state, output, transform)
    }

    fn reconcile_outputs(&mut self, state: &mut MistyState) -> bool {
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
        // hardware mode setの保留要求を処理する (D-1)。
        self.process_mode_sets(state);
        // 出力のenable/disable要求を処理する (D-2)。
        crate::backend::process_output_toggles(self, state);
        // 出力のtransform変更要求を処理する (D-3)。
        self.process_transform_requests(state);
        changed
    }

    fn post_dispatch(&mut self, state: &mut MistyState, js: &mut js::MistyJs) -> bool {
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
                        // queued frame が内部で pending へ繰り上がる場合がある。
                        // 実際に未完了frameが残っているかで待機状態を更新する。
                        o.frame_pending = o.compositor.has_pending_frame();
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
                    Ok(None) => {
                        o.frame_pending = false;
                    }
                    Err(e) => {
                        o.frame_pending = false;
                        tracing::warn!("DRM: frame_submitted: {e:?}");
                    }
                }
            }
        }

        had_input
    }

    fn update(&mut self, state: &mut MistyState, had_input: bool, _needs_redraw: bool) -> bool {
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
                for output in &mut self.outputs {
                    output.compositor.reset_buffers();
                    let _ = output.compositor.reset_state();
                }
                // DPMS off中に届いたkey入力等でも、復帰直後の最初のframeを
                // 必ず全画面再描画して物理画面へ出す。
                state.redraw_dirty = true;
                tracing::info!("DRM: display on (input)");
            }
        }
        // 無入力が一定時間続けばDPMSで画面を消す。
        // idle inhibit (zwrp_idle_inhibit_v1) 要求中はDPMS offしない (D-8)。
        if !self.dpms_off
            && !state.session_lock.active()
            && state.inhibitors.is_empty()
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
        state: &mut MistyState,
        structural: bool,
        pointer_moved: bool,
        last_pointer: Point<f64, Logical>,
    ) -> Result<crate::backend::RenderOutcome, RenderError> {
        let mut outcome = crate::backend::RenderOutcome::skipped();
        let mut first_err: Option<RenderError> = None;
        let _ = (pointer_moved, last_pointer); // カーソルはHWカーソル面が扱う
                                               // hardware mode setのcommit結果 (D-1)。出力ごとの結果を保持する
                                               // (対象以外の出力が最後にcommitされますと、対象の結果を上書きして
                                               //  誤って失敗扱いにするため)。
        let mut mode_set_commits: Vec<(String, bool)> = Vec::new();
        // 出力transform変更のcommit結果 (D-3)。D-1と同じ扱い。
        let mut transform_commits: Vec<(String, bool)> = Vec::new();
        let mut skipped_for_queued = false;

        for o in &mut self.outputs {
            // disable済み出力 (D-2) は描画しない。connectorを停止した
            // 出力を描画するとatomic commitでconnectorが再接続され、
            // disableが解除されてしまうため。
            if o.disabling || state.disabled_outputs.contains(&o.output.downgrade()) {
                continue;
            }
            // DrmCompositor は pending frame 中に1つだけ queued frame を
            // 保持できる。既に queued frame があるときにさらに描画すると
            // 前のframeのdamageが上書きで失われるため、vblankで捌けるまで待つ。
            if o.compositor.has_queued_frame() {
                skipped_for_queued = true;
                continue;
            }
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
                    o.compositor.invalidate_damage();
                    state.redraw_dirty = true;
                    first_err.get_or_insert(e);
                    continue;
                }
            };
            let rects = damage.len() as u32;
            let area: u64 = damage
                .iter()
                .map(|r| r.size.w.max(0) as u64 * r.size.h.max(0) as u64)
                .sum();
            let full = damage.len() == 1 && damage[0] == Rectangle::from_size(o.scene.size());

            // DrmCompositorはfront-to-backexpects。Mistyのbottom-to-top
            // cursor groupだけを境界で反転し、scene textureは背面へ置く。
            let elems = drm_frame_elements(
                cursor,
                MistyRenderElement::Texture(o.scene.element(outputs::scale(&o.output))),
            );

            let clear = [0.05, 0.06, 0.12, 1.0];
            let result =
                o.compositor
                    .render_frame(&mut self.renderer, &elems, clear, FrameFlags::DEFAULT);
            match result {
                Ok(result) => {
                    let queued = !result.is_empty;
                    drop(result);
                    if !queued && !damage.is_empty() {
                        // シーンdamageがあるのに描画不要と判定された場合、
                        // trackerの状態を無効化して次frameで必ず全体を再描画する。
                        o.compositor.invalidate_damage();
                        state.redraw_dirty = true;
                    }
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
                                // vblank acknowledgement待ちのframeがある。
                                // connector停止 (D-2) はこのframeが解決する
                                // まで待つ。
                                o.frame_pending = true;
                                // atomic commitが成功したらmodesetは確定。
                                if self.awaiting_mode_set.is_some() {
                                    mode_set_commits.push((o.output.name(), true));
                                }
                                // atomic commitが成功したらtransformも確定。
                                if self.awaiting_transform.is_some() {
                                    transform_commits.push((o.output.name(), true));
                                }
                            }
                            Err(e) => {
                                o.compositor.invalidate_damage();
                                state.redraw_dirty = true;
                                first_err.get_or_insert_with(|| {
                                    RenderError::Other(anyhow::anyhow!(
                                        "DRM queue_frame ({}): {e:?}",
                                        o.output.name()
                                    ))
                                });
                                if self.awaiting_mode_set.is_some() {
                                    mode_set_commits.push((o.output.name(), false));
                                }
                                if self.awaiting_transform.is_some() {
                                    transform_commits.push((o.output.name(), false));
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    o.compositor.invalidate_damage();
                    state.redraw_dirty = true;
                    first_err.get_or_insert_with(|| {
                        RenderError::Other(anyhow::anyhow!(
                            "DRM render_frame ({}): {e:?}",
                            o.output.name()
                        ))
                    });
                }
            }
        }

        // commit結果をmode setの応答へ反映する (D-1)。
        for (output, committed) in mode_set_commits {
            self.resolve_mode_set_commit(state, &output, committed);
        }

        // commit結果を出力transformの応答へ反映する (D-3)。
        for (output, committed) in transform_commits {
            self.resolve_transform_commit(state, &output, committed);
        }

        match first_err {
            Some(e) => Err(e),
            None => {
                if skipped_for_queued {
                    // 一部出力を待機させたframeは未完了扱いにして、次周で
                    // redraw_dirty / commitsを落とさず再試行する。
                    outcome.queued = false;
                }
                Ok(outcome)
            }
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

/// wl_output名。interface+idで機種内で安定させる (例: misty-drm-HDMIA-0)。
fn connector_name(_conn: connector::Handle, info: &connector::Info) -> String {
    format!("misty-drm-{:?}-{}", info.interface(), info.interface_id())
}

/// kernel/libinputが使うconnector名 (例: `eDP-1`, `HDMI-A-1`)。
fn kernel_connector_name(info: &connector::Info) -> String {
    format!("{}-{}", info.interface().as_str(), info.interface_id())
}

/// `MISTY_OUTPUT` (カンマ区切り: 出力名 / コネクタid / 接続順index) を解析する。
/// 未設定・空・`all` は全出力。
fn parse_output_filter() -> Option<Vec<String>> {
    parse_output_filter_value(std::env::var("MISTY_OUTPUT").ok().as_deref())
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
    mode: DrmMode,
    modes: &[DrmMode],
    mm: (u32, u32),
    name: String,
    kernel_name: String,
    output_scale: f64,
    x: i32,
) -> Result<DrmOutput> {
    let (w, h) = mode.size();
    let size = Size::<i32, Physical>::from((w as i32, h as i32));
    let refresh_hz = (mode.vrefresh() as i32).clamp(24, 360);
    let wl_mode = drm_mode_to_wl_mode(mode);
    // connectorの `panel orientation` から実monitorのtransformを読む (D-3)。
    // immutableなpropertyでuserspaceが補正する向きを示しているため、
    // `wl_output.transform` にも同じ値を持たせる。
    let panel_transform = panel_orientation_transform(drm, conn);
    let initial_transform = panel_transform.unwrap_or(Transform::Normal);
    let output = Output::new(
        name.clone(),
        PhysicalProperties {
            size: (mm.0 as i32, mm.1 as i32).into(),
            subpixel: Subpixel::Unknown,
            make: "Misty".into(),
            model: "DRM".into(),
        },
    );
    output.change_current_state(
        Some(wl_mode),
        Some(initial_transform),
        Some(OutputScale::Fractional(output_scale)),
        Some((x, 0).into()),
    );
    if let Some(transform) = panel_transform {
        tracing::info!("DRM: output {name} panel orientation -> {transform:?}");
    }
    output.set_preferred(wl_mode);
    // connectorが持つmodeを全て広告する。`wlr-output-management-v1` の
    // set_modeは広告済みmodeしか選べないため、hardware mode setの要求に
    // 必要になる。
    for candidate in modes {
        output.add_mode(drm_mode_to_wl_mode(*candidate));
    }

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

    // 180度のpanel orientationはprimary planeの `rotation` property
    // (hardware rotation) で補正する。90/270度はrenderer側で回転させる。
    // planeが `rotation` property を持たない場合はkernelがrotationを
    // 無視してcommitするだけなので、誤ったsuccessを避けるために
    // renderer側へ落とす。
    let mut compositor = compositor;
    let plane_rotation = plane_supports_rotation(drm, compositor.plane());
    if initial_transform == Transform::_180
        && hardware_rotation_for(initial_transform, plane_rotation)
    {
        compositor.set_primary_plane_rotation(true);
    }

    // scene textureはdisplay space (transform後のmodeサイズ) で焼く。
    let display_size = crate::outputs::display_physical_size(&output);
    let scene = render::DrmScene::new(renderer, display_size)
        .map_err(|e| anyhow::anyhow!("scene target {name}: {e:?}"))?;

    let global = output.create_global::<MistyState>(display_handle);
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
        modes: modes.to_vec(),
        surface_commits: std::collections::HashMap::new(),
        global,
        frame_pending: false,
        disabling: false,
        plane_rotation,
    })
}

pub(crate) fn run() -> Result<()> {
    // セッション (seat) の準備。
    //
    // login セッション (tty) では logind/libseat 経由で /dev/dri/* を開ける。
    // seat を持たないセッション (SSH/tmux 等) では logind が TakeDevice を EPERM で
    // 拒否するため、デバイスファイルを直接 open する方式へフォールバックする。
    let force_direct = crate::env_flag("MISTY_DRM_NO_SEAT");
    let seat_override = std::env::var("MISTY_SEAT").ok();

    let (mut session, seat_notifier) = if force_direct {
        tracing::warn!(
            "DRM: MISTY_DRM_NO_SEAT=1 — seat-less direct device access (VT switching unavailable)"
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

    let path = match std::env::var_os("MISTY_DRM_DEVICE") {
        Some(p) => {
            let p = PathBuf::from(p);
            tracing::info!("DRM: using MISTY_DRM_DEVICE={}", p.display());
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

    let desired_refresh = std::env::var("MISTY_REFRESH")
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

    let mut event_loop: EventLoop<MistyState> =
        EventLoop::try_new().map_err(|e| anyhow::anyhow!("eventloop: {e:?}"))?;
    let mut display: Display<MistyState> =
        Display::new().map_err(|e| anyhow::anyhow!("display: {e:?}"))?;
    let display_handle = display.handle();

    let socket_name_env =
        std::env::var("MISTY_SOCKET").unwrap_or_else(|_| "wayland-misty-0".to_string());
    let socket = ListeningSocketSource::with_name(&socket_name_env)
        .map_err(|e| anyhow::anyhow!("socket: {e:?}"))?;
    let socket_name = socket.socket_name().to_os_string();

    let output_scale = std::env::var("MISTY_SCALE")
        .ok()
        .and_then(|value| outputs::parse_scale(&value))
        .unwrap_or(1.0);

    let mut state = MistyState::new(display_handle.clone(), event_loop.handle());
    state.drm_session = Some(session.clone());
    state.socket_name = socket_name.clone();
    // hardware mode setはopt-in (D-1)。既定のままなら mode変更は
    // `failed` (software fallback) になり、画面を壊さない。
    if crate::env_flag("MISTY_DRM_HARDWARE_MODESET") {
        state.drm_hardware_modeset = true;
        tracing::info!("DRM: hardware mode set enabled (MISTY_DRM_HARDWARE_MODESET=1)");
    }
    // 出力transformの変更もopt-in (D-3)。既定のままなら transform変更は
    // `failed` (誤ったsuccessを返さない)。
    let physical_output_transform = crate::env_flag("MISTY_DRM_HARDWARE_TRANSFORM");
    if physical_output_transform {
        state.output_transform_supported = true;
        tracing::info!("DRM: hardware output transform enabled (MISTY_DRM_HARDWARE_TRANSFORM=1)");
    } else {
        state.output_transform_supported = false;
        tracing::warn!(
            "DRM: output transform change is disabled (MISTY_DRM_HARDWARE_TRANSFORM=1 required)"
        );
    }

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
                        .create_global_with_default_feedback::<MistyState>(
                            &display_handle,
                            &feedback,
                        )
                }
                Err(e) => {
                    tracing::warn!("dmabuf feedback build failed, using v3: {e}");
                    state.protocols.dmabuf_state.create_global::<MistyState>(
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
                .create_global::<MistyState>(&display_handle, dmabuf_formats.iter().copied())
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
    // `Misty.configure({input})` が既存タッチパッド等へ適用されない。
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

    // アイドル時にDPMSで画面を消す。MISTY_DPMS_TIMEOUT秒 (0で無効)。既定5分。
    let dpms_timeout = std::env::var("MISTY_DPMS_TIMEOUT")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(300));
    let selected = parse_output_filter();
    // connectorの物理停止 (D-2) はopt-in。無効な場合はdisable要求が
    // `failed` になり、software fallback (状態変更なし) になる。
    let physical_output_disable = crate::env_flag("MISTY_DRM_PHYSICAL_OUTPUT_DISABLE");
    if physical_output_disable {
        tracing::info!(
            "DRM: physical output disable enabled (MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1)"
        );
    }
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
        awaiting_mode_set: None,
        physical_output_disable,
        physical_output_transform,
        awaiting_transform: None,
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
    tracing::info!(" Misty Compositor (DRM backend) 起動");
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

    // JSの `Misty.outputs()` が起動直後から出力一覧とscene IDを返すようにする。
    // registryを先に同期し、scene未生成の`sceneId: null`を起動時に公開しない。
    // (JS設定の読み込みは MistyJs::new() 内で行われるため、その前に
    //  出力スナップショットを投入する)
    state.prepare_ui_scenes();
    js::set_outputs(state.output_infos());

    let mut js = js::MistyJs::new();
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

    tracing::info!("Misty Compositor (DRM) 終了");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(id: u32) -> connector::Handle {
        connector::Handle::from(std::num::NonZeroU32::new(id).unwrap())
    }

    /// hardware plane rotationは180度だけで使う (D-3)。
    ///
    /// 90/270度はframebufferの寸法がmodeと合わなくなるため renderer側で
    /// 回転させる。planeが `rotation` property を持たない場合も kernelが
    /// rotationを無視してcommitするだけなので、誤ったsuccessを避けるために
    /// renderer側へ落とす。
    #[test]
    fn hardware_rotation_is_limited_to_180_degrees_with_plane_support() {
        // 180度 + planeが `rotation` property を持つ → hardware rotation。
        assert!(hardware_rotation_for(Transform::_180, true));
        // 180度 + planeが `rotation` property を持たない → software回転。
        assert!(!hardware_rotation_for(Transform::_180, false));
        // 90/270度は寸法が変わらないplane rotationが使えない。
        assert!(!hardware_rotation_for(Transform::_90, true));
        assert!(!hardware_rotation_for(Transform::_270, true));
        assert!(!hardware_rotation_for(Transform::_90, false));
        assert!(!hardware_rotation_for(Transform::_270, false));
        // 無回転はsoftware回転のまま。
        assert!(!hardware_rotation_for(Transform::Normal, true));
        assert!(!hardware_rotation_for(Transform::Normal, false));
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
            parse_output_filter_value(Some("HDMI-A-1, 2,,misty-drm-EmbeddedDisplayPort-1")),
            Some(vec![
                "HDMI-A-1".to_string(),
                "2".to_string(),
                "misty-drm-EmbeddedDisplayPort-1".to_string()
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
