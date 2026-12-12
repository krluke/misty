//! zwlr-output-management-v1 (wlr-protocols)。
//!
//! マルチモニタの実行時設定。head/mode の広告 (読み出し) と、
//! configuration の apply/test (位置/スケール/回転/有効・無効/モード) に対応する。
//!
//! 制限:
//! - global は version 1 を広告する (make/model/serial/adaptive-sync は未提供)。
//! - DRM のハードウェアモード切替は **opt-in** (`NEXUS_DRM_HARDWARE_MODESET=1`)。
//!   opt-inしない場合はsoftware fallback (mode変更は `failed`) になる。
//! - 出力のdisable/enable (D-2) は backend が実行する。headless/winit は
//!   software相当 (Spaceからのunmap/map + `wl_output` globalの破棄/再生成)、
//!   DRM はconnectorの物理停止 (atomic commit) を行う。DRMの物理停止は
//!   **opt-in** (`NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE=1`)。opt-inしない場合と
//!   kernel commitが失敗した場合は `failed` (誤ったsuccessは返さない)。
//! - DRM hotplugではremoved headへ `finished` を送り、added headを再広告して
//!   新しい `manager.done` 通知する。

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use smithay::{
    output::{Mode, Output, Scale, WeakOutput},
    reexports::{
        wayland_protocols_wlr::output_management::v1::server::{
            zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
            zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
            zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
            zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
            zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
        },
        wayland_server::{
            backend::{ClientId, GlobalId, ObjectId},
            protocol::wl_output::Transform as WlTransform,
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
        },
    },
    utils::{Logical, Physical, Point, Size, Transform, SERIAL_COUNTER},
};

use crate::NexusState;

const VERSION: u32 = 1;

/// 同時に保持するbound manager record数の上限。
///
/// client切断時のdestroy callbackでrecordは回収するが、callback arrives前に
/// 大量bind话来も compositor memoryが無制限に増えないよう上限を設ける。
const MAX_MANAGER_RECORDS: usize = 64;

/// 同一clientが保持できるmanager record数の上限。
///
/// globalな上限だけだと1clientが全slotを独占し、他のclientがheadを
/// 広告されないmanagerをbindできる状態になる。
const MAX_MANAGER_RECORDS_PER_CLIENT: usize = 8;

/// 指定record数で新しいmanagerを保持できるか。
fn manager_capacity_available(manager_count: usize) -> bool {
    manager_count < MAX_MANAGER_RECORDS
}

/// 同一clientのmanager record数が上限未満か。
fn manager_client_capacity_available(manager_count: usize, client_count: usize) -> bool {
    client_count < MAX_MANAGER_RECORDS_PER_CLIENT && manager_count < MAX_MANAGER_RECORDS
}

/// グローバル保持用 (Dropで global が消えるため Protocols が保持する)。
pub struct OutputManagementState {
    #[allow(dead_code)]
    global: GlobalId,
    runtime: Arc<Mutex<OutputManagementRuntime>>,
}

impl OutputManagementState {
    pub fn new(display: &DisplayHandle) -> Self {
        let global = display.create_global::<NexusState, ZwlrOutputManagerV1, _>(VERSION, ());
        Self {
            global,
            runtime: Arc::new(Mutex::new(OutputManagementRuntime::default())),
        }
    }
}

/// bound済みmanagerと、そのclientへ広告したhead/mode resource。
struct ManagerRecord {
    manager: ZwlrOutputManagerV1,
    client_id: ClientId,
    heads: Vec<ManagerHead>,
}

struct ManagerHead {
    head: ZwlrOutputHeadV1,
    output: WeakOutput,
    modes: Vec<(Mode, ZwlrOutputModeV1)>,
    enabled: bool,
    current_mode: Option<Mode>,
    position: Point<i32, Logical>,
    transform: Transform,
    scale: f64,
}

/// output configuration全体のserialとbound managerを保持する。
#[derive(Default)]
struct OutputManagementRuntime {
    serial: u32,
    managers: Vec<ManagerRecord>,
    /// manager.stop後に残すhead/mode resources。
    ///
    /// managerのstopはmonitorの unplugを意味しない。head/modeの `finished`
    /// は物理的なhotplug retraction時だけ送るため、stop済みmanagerの
    /// resourcesは別のoutput retractionまで保持する。
    stopped_heads: Vec<ManagerHead>,
    /// compositorに現在存在する出力の集合。
    ///
    /// live setが変わったserialをincrementし、bound managerへheadの
    /// add/removeを通知する。WeakOutputを使うため、切断済みoutputを
    /// 強参照で保持し続けることはない。
    live_outputs: HashSet<WeakOutput>,
}

impl OutputManagementRuntime {
    /// 切断済みresourceのrecordを回収する。
    fn prune_dead_managers(&mut self) {
        self.managers.retain(|record| record.manager.is_alive());
        self.stopped_heads.retain(|head| head.head.is_alive());
    }

    /// 新しいmanager recordを保持できるかを返す。
    fn has_manager_capacity(&self) -> bool {
        manager_capacity_available(self.managers.len())
    }

    /// 指定clientが新しいmanager recordを保持できるか。
    fn has_client_capacity(&self, client_id: &ClientId) -> bool {
        let client_count = self
            .managers
            .iter()
            .filter(|record| &record.client_id == client_id)
            .count();
        manager_client_capacity_available(self.managers.len(), client_count)
    }
}

/// `zwlr_output_head_v1` のオブジェクトデータ (どの出力・managerか)。
struct HeadData {
    output: WeakOutput,
    /// このheadを広告したmanager。別managerのheadをconfigurationへ
    /// 渡せないようにする。
    manager_id: ObjectId,
}

/// `zwlr_output_mode_v1` のオブジェクトデータ。
struct ModeData {
    mode: Mode,
    /// modeを広告したhead resourceのobject id。
    ///
    /// 同じoutputを複数managerへ広告した場合、output単位だけだと別managerの
    /// modeを現在のconfiguration headへ渡せてしまう。head object単位で
    /// 所有者を照合する。
    head_id: ObjectId,
}

/// 1つの head に対する構成設定 (未設定は現状維持)。
#[derive(Default, Clone)]
struct HeadSettings {
    mode: Option<Mode>,
    position: Option<(i32, i32)>,
    transform: Option<Transform>,
    scale: Option<f64>,
    mode_set: bool,
    custom_mode_set: bool,
    position_set: bool,
    transform_set: bool,
    scale_set: bool,
}

impl HeadSettings {
    fn set_mode(&mut self, mode: Mode) -> bool {
        if self.mode_set {
            return false;
        }
        self.mode = Some(mode);
        self.mode_set = true;
        true
    }

    fn set_position(&mut self, position: (i32, i32)) -> bool {
        if self.position_set {
            return false;
        }
        self.position = Some(position);
        self.position_set = true;
        true
    }

    fn set_transform(&mut self, transform: Transform) -> bool {
        if self.transform_set {
            return false;
        }
        self.transform = Some(transform);
        self.transform_set = true;
        true
    }

    fn set_scale(&mut self, scale: f64) -> bool {
        if self.scale_set {
            return false;
        }
        self.scale = Some(scale);
        self.scale_set = true;
        true
    }
}

/// custom modeを検証する。
///
/// `refresh == 0` は protocol 上の「refresh rate unspecified」として正当。
/// 寸法と負のrefreshは不正modeとして拒否する。
fn custom_mode(width: i32, height: i32, refresh: i32) -> Option<Mode> {
    if width <= 0 || height <= 0 || refresh < 0 {
        return None;
    }
    Some(Mode {
        size: Size::<i32, Physical>::from((width, height)),
        refresh,
    })
}

/// protocolのenum値 → smithay Transform。
///
/// generated clientは未知のenum値を生成できないが、raw wire clientは送れる。
/// server側ではunknownを明示的に拒否する。
fn wl_enum_to_transform(t: WEnum<WlTransform>) -> Result<Transform, ()> {
    t.into_result().map(wl_to_transform).map_err(|_| ())
}

/// wl_output.transform → smithay Transform。
fn wl_to_transform(t: WlTransform) -> Transform {
    match t {
        WlTransform::Normal => Transform::Normal,
        WlTransform::_90 => Transform::_90,
        WlTransform::_180 => Transform::_180,
        WlTransform::_270 => Transform::_270,
        WlTransform::Flipped => Transform::Flipped,
        WlTransform::Flipped90 => Transform::Flipped90,
        WlTransform::Flipped180 => Transform::Flipped180,
        WlTransform::Flipped270 => Transform::Flipped270,
        _ => Transform::Normal,
    }
}

/// 1つの configuration オブジェクトが保持する設定。
#[derive(Default)]
pub(crate) struct ConfigState {
    /// create_configurationへ渡されたserial。staleならcancelledにする。
    base_serial: u32,
    /// create_configurationしたmanagerのobject id。
    manager_id: Option<ObjectId>,
    /// configuration作成時に、そのmanagerへ広告されたheadのスナップショット。
    heads: Vec<WeakOutput>,
    /// 有効化したheadと、その構成設定。
    enabled: Vec<(WeakOutput, HeadSettings)>,
    disabled: Vec<WeakOutput>,
    /// test/apply後は他のrequestを受け付けない。
    used: bool,
    /// configurationのdestroy requestでserver-side destroyするchild head。
    child_heads: Vec<ObjectId>,
    /// configuration自体は既にdestroyされたか。
    destroyed: bool,
}

impl ConfigState {
    fn new(base_serial: u32, manager_id: Option<ObjectId>, outputs: &[Output]) -> Self {
        Self {
            base_serial,
            manager_id,
            heads: outputs.iter().map(Output::downgrade).collect(),
            enabled: Vec::new(),
            disabled: Vec::new(),
            used: false,
            child_heads: Vec::new(),
            destroyed: false,
        }
    }

    fn is_configured(&self, output: &WeakOutput) -> bool {
        self.enabled
            .iter()
            .any(|(candidate, _)| candidate == output)
            || self.disabled.iter().any(|candidate| candidate == output)
    }
}

/// hardware mode set の応答期限 (D-1)。
///
/// kernelのmodeset commitが完了しないまま応答しない状態を避けるための上限。
/// 超過時は `failed` を返し、状態は変更しない (画面を壊さない)。
pub(crate) const MODE_SET_TIMEOUT: Duration = Duration::from_secs(5);

/// 1つの出力に対するmode変更要求 (D-1)。
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) struct ModeChange {
    /// 出力名 (`wl_output` の名前)。
    pub(crate) output: String,
    /// 目標のmode。
    pub(crate) mode: Mode,
}

/// 出力の有効/無効切り替え要求 (D-2)。
///
/// `disable_head` は出力の物理停止 (DRMのconnector停止) を意味し、
/// `enable_head` は停止した出力の再接続を意味する。Wayland側の
/// `wl_output` globalの破棄/再生成とkernelのatomic commitはbackend固有の
/// 処理になるため、要求をbackendへ委譲する。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutputToggle {
    /// 出力名 (`wl_output` の名前)。
    pub(crate) output: String,
    /// trueで有効化、falseで無効化。
    pub(crate) enable: bool,
}

/// 出力のtransform変更要求 (D-3)。
///
/// `wl_output.transform` は出力のmonitor transformを保持するため、transformの
/// 変更は「出力の描画内容を回転させる」ことを意味する。DRM backendでは
/// kernelのatomic commit (plane rotation) が必要なため、要求をbackendへ委譲する。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransformChange {
    /// 出力名 (`wl_output` の名前)。
    pub(crate) output: String,
    /// 目標のtransform。
    pub(crate) transform: Transform,
}

/// configurationの適用計画 (D-1のmode変更 + D-2のenable/disable + D-3のtransform)。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfigurationPlan {
    /// hardware modesetへ委譲するmode変更要求。
    pub(crate) mode_changes: Vec<ModeChange>,
    /// backendへ委譲するenable/disable要求。
    pub(crate) toggles: Vec<OutputToggle>,
    /// backendへ委譲するtransform変更要求。
    pub(crate) transform_changes: Vec<TransformChange>,
}

/// DRM hardware mode set の保留要求 (D-1)。
///
/// `wlr-output-management-v1` の apply は、mode変更を伴う場合、kernelへの
/// modeset (atomic commit) が完了してから `succeeded` を返す必要がある。commitは
/// DRM backendでしか実行できないため、要求をキューへ積み、backendが処理して
/// 応答する (timeoutは `failed`)。
#[derive(Clone)]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) struct PendingModeSet {
    /// 目標mode (出力ごとの変更要求)。
    pub(crate) targets: Vec<ModeChange>,
    /// 応答するconfiguration resource。
    pub(crate) config: ZwlrOutputConfigurationV1,
    /// 適用する設定 (position/scale等)。commit成功後に反映する。
    pub(crate) shared: Arc<Mutex<ConfigState>>,
    /// 応答期限。超過時は `failed` を返す。
    pub(crate) deadline: Instant,
}

/// 出力のenable/disableの応答期限 (D-2)。
///
/// kernelのatomic commit (connector停止/再接続) が完了しないまま応答しない
/// 状態を避けるための上限。超過時は `failed` を返し、状態は変更しない。
pub(crate) const OUTPUT_TOGGLE_TIMEOUT: Duration = Duration::from_secs(5);

/// 出力のenable/disable の保留要求 (D-2)。
///
/// `wl_output` globalの破棄/再生成とDRMのconnector停止はbackend固有の処理
/// が必要なため、要求をキューへ積み、backendが処理して応答する
/// (timeoutは `failed`)。
#[derive(Clone)]
pub(crate) struct PendingOutputToggles {
    /// 切り替える出力 (出力ごとの有効/無効要求)。
    pub(crate) toggles: Vec<OutputToggle>,
    /// すでに適用済みのtoggle (timeout時の状態復元用)。
    ///
    /// 1つのconfigurationで複数の出力を切り替えるため、途中まで適用されて
    /// timeoutすると、適用済みの分だけ元へ戻す必要がある。
    pub(crate) applied: Vec<OutputToggle>,
    /// 応答するconfiguration resource。
    pub(crate) config: ZwlrOutputConfigurationV1,
    /// 適用する設定 (position/scale等)。成功後に反映する。
    pub(crate) shared: Arc<Mutex<ConfigState>>,
    /// 応答期限。超過時は `failed` を返す。
    pub(crate) deadline: Instant,
}

/// 出力のtransform変更の応答期限 (D-3)。
///
/// kernelのatomic commit (plane rotation) が完了しないまま応答しない状態を
/// 避けるための上限。超過時は `failed` を返し、状態は変更しない。
pub(crate) const OUTPUT_TRANSFORM_TIMEOUT: Duration = Duration::from_secs(5);

/// 適用済みtransform変更の記録 (timeout・失敗時の状態復元用)。
#[derive(Debug, Clone)]
pub(crate) struct AppliedTransform {
    /// 出力名 (`wl_output` の名前)。
    pub(crate) output: String,
    /// 変更前のtransform (復元先)。
    pub(crate) previous: Transform,
}

/// 出力のtransform変更の保留要求 (D-3)。
///
/// transformの変更はbackend固有の処理 (DRMのatomic commit、headlessの
/// software相当) が必要なため、要求をキューへ積み、backendが処理して応答する
/// (timeoutは `failed`)。
#[derive(Clone)]
pub(crate) struct PendingTransformChanges {
    /// 変更する出力 (出力ごとのtransform要求)。
    pub(crate) changes: Vec<TransformChange>,
    /// すでに適用済みの変更 (timeout時の状態復元用)。
    pub(crate) applied: Vec<AppliedTransform>,
    /// 応答するconfiguration resource。
    pub(crate) config: ZwlrOutputConfigurationV1,
    /// 適用する設定 (position/scale等)。成功後に反映する。
    pub(crate) shared: Arc<Mutex<ConfigState>>,
    /// 応答期限。超過時は `failed` を返す。
    pub(crate) deadline: Instant,
}

/// `zwlr_output_configuration_v1` のオブジェクトデータ。
struct ConfigData {
    shared: Arc<Mutex<ConfigState>>,
}

/// `zwlr_output_configuration_head_v1` のオブジェクトデータ。
struct ConfigHeadData {
    shared: Arc<Mutex<ConfigState>>,
    /// `ConfigState::enabled` のどの要素を更新するか。
    index: usize,
    /// 対応するmanager head resourceのobject id。
    ///
    /// `set_mode` は、このhead自身が広告したmodeだけを受け付ける。
    head_id: Option<ObjectId>,
    /// protocol errorをconfiguration objectへ通知するため保持する。
    config: ZwlrOutputConfigurationV1,
}

/// 出力のglobal logical位置をSpaceのlayoutから取得する。
///
/// `Space::map_output` は `Output::current_location` を更新しないため、
/// protocolのhead位置は常にSpaceのgeometryを第一の基準にする。
fn output_position(state: &NexusState, output: &Output) -> Point<i32, Logical> {
    state
        .space
        .output_geometry(output)
        .map(|geometry| geometry.loc)
        .unwrap_or_else(|| output.current_location())
}

/// compositorが把握している出力一覧 (D-2)。
///
/// Space上の出力に加えて、output-managementでdisableした出力も含む。
/// disable済み出力はSpaceからunmap済みだが、headは広告したまま
/// (enabled=0) にして、再enableできるようにする。
pub(crate) fn known_outputs(state: &NexusState) -> Vec<Output> {
    let mut outputs: Vec<Output> = state.space.outputs().cloned().collect();
    for weak in &state.disabled_outputs {
        let Some(output) = weak.upgrade() else {
            continue;
        };
        if !outputs.iter().any(|existing| existing == &output) {
            outputs.push(output);
        }
    }
    outputs
}

/// 名前で出力を探す (D-2のtoggle処理用)。
pub(crate) fn output_by_name(state: &NexusState, name: &str) -> Option<Output> {
    known_outputs(state)
        .into_iter()
        .find(|output| output.name() == name)
}

/// Space上の出力並びを、指定した順序へ戻す (D-2)。
///
/// smithayの `Space::map_output` は末尾へ積むため、disable→enable の往復では
/// 並びが変わる。並びは `outputs::focused()` のフォールバックや
/// `/api/outputs` の並びに出るため、元の並びへ戻す。
///
/// 実装: 現在の並びと目的の並びの共通接頭辞を保ったまま、残りを外して
/// 目的の順にmapし直す (`map_output` は末尾へ積むため)。
pub(crate) fn set_space_output_order(state: &mut NexusState, order: &[Output]) {
    let current: Vec<Output> = state.space.outputs().cloned().collect();
    // 目的の並びのうち、今Spaceにある出力だけを扱う (disable中の出力は
    // Spaceに無いため、並びの対象外)。
    let mut desired: Vec<Output> = order
        .iter()
        .filter(|output| current.contains(output))
        .cloned()
        .collect();
    // 順序に含まれない出力は現状のまま残す (並びを壊さないため)。
    for output in &current {
        if !desired.contains(output) {
            desired.push(output.clone());
        }
    }
    if current == desired {
        return;
    }
    let prefix = current
        .iter()
        .zip(desired.iter())
        .take_while(|(current, desired)| current == desired)
        .count();
    let tail: Vec<Output> = current[prefix..].to_vec();
    for output in &tail {
        state.space.unmap_output(output);
    }
    for output in &desired[prefix..] {
        state.space.map_output(output, output.current_location());
    }
}

/// headへmode resourceを広告する。
fn advertise_mode(
    client: &Client,
    dh: &DisplayHandle,
    head: &ZwlrOutputHeadV1,
    output: &Output,
    mode: Mode,
) -> Option<ZwlrOutputModeV1> {
    let resource = client
        .create_resource::<ZwlrOutputModeV1, ModeData, NexusState>(
            dh,
            VERSION,
            ModeData {
                mode,
                head_id: head.id(),
            },
        )
        .ok()?;
    head.mode(&resource);
    resource.size(mode.size.w, mode.size.h);
    // refresh == 0は固定refresh rateが不明というprotocol上の値。
    // この場合はmode.refresh event itselfを送らない。
    if mode.refresh > 0 {
        resource.refresh(mode.refresh);
    }
    if Some(mode) == output.preferred_mode() {
        resource.preferred();
    }
    Some(resource)
}

/// 1つの出力の head/mode を広告する。
fn advertise_output(
    client: &Client,
    dh: &DisplayHandle,
    manager: &ZwlrOutputManagerV1,
    output: &Output,
    position: Point<i32, Logical>,
    enabled: bool,
) -> Option<ManagerHead> {
    let head = client
        .create_resource::<ZwlrOutputHeadV1, HeadData, NexusState>(
            dh,
            VERSION,
            HeadData {
                output: output.downgrade(),
                manager_id: manager.id(),
            },
        )
        .ok()?;
    manager.head(&head);

    head.name(output.name());
    head.description(output.description());
    let phys = output.physical_properties();
    if phys.size.w > 0 && phys.size.h > 0 {
        head.physical_size(phys.size.w, phys.size.h);
    }

    let current = output.current_mode();
    let mut current_res = None;
    let mut modes = Vec::new();
    for mode in output.modes() {
        let Some(mres) = advertise_mode(client, dh, &head, output, mode) else {
            continue;
        };
        if Some(mode) == current {
            current_res = Some(mres.clone());
        }
        modes.push((mode, mres));
    }
    head.enabled(if enabled { 1 } else { 0 });
    if let Some(m) = current_res {
        head.current_mode(&m);
    }
    head.position(position.x, position.y);
    head.transform(output.current_transform().into());
    head.scale(crate::outputs::scale(output));

    Some(ManagerHead {
        head,
        output: output.downgrade(),
        modes,
        enabled,
        current_mode: current,
        position,
        transform: output.current_transform(),
        scale: crate::outputs::scale(output),
    })
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for NexusState {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        let client_id = client.id();
        let (serial, accepted) = {
            let mut runtime = state
                .protocols
                .output_management_state
                .runtime
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            runtime.prune_dead_managers();
            if runtime.serial == 0 {
                runtime.serial = SERIAL_COUNTER.next_serial().into();
            }
            (
                runtime.serial,
                runtime.has_manager_capacity() && runtime.has_client_capacity(&client_id),
            )
        };
        if !accepted {
            tracing::warn!(
                "output-management manager bind refused: global/per-client record limit reached"
            );
            // A newly bound resource is not fully registered with the backend
            // until this bind callback returns.  A destructor event destroys
            // that resource, so sending it here can leave the bind path with a
            // dangling resource.  Defer it until the next event-loop idle turn.
            defer_finish_manager(state, dh, manager);
            return;
        }

        let outputs: Vec<Output> = known_outputs(state);
        let mut heads = Vec::with_capacity(outputs.len());
        for output in &outputs {
            let position = output_position(state, output);
            let enabled = !state.disabled_outputs.contains(&output.downgrade());
            if let Some(head) = advertise_output(client, dh, &manager, output, position, enabled) {
                heads.push(head);
            }
        }
        manager.done(serial);
        let mut runtime = state
            .protocols
            .output_management_state
            .runtime
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        runtime.live_outputs = outputs.iter().map(Output::downgrade).collect();
        runtime.managers.push(ManagerRecord {
            manager,
            client_id,
            heads,
        });
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for NexusState {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _data: &(),
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                // configurationの対象は、compositorの現在の全出力ではなく、
                // このmanagerへ実際に広告したhead集合で固定する。managerごとの
                // head snapshot precludes accidentally configuring a newly-added
                // output that this client has not seen yet.
                let (manager_id, outputs) = {
                    let runtime = state
                        .protocols
                        .output_management_state
                        .runtime
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    let record = runtime
                        .managers
                        .iter()
                        .find(|record| record.manager.id() == resource.id());
                    let outputs = record
                        .map(|record| {
                            record
                                .heads
                                .iter()
                                .filter_map(|head| head.output.upgrade())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    (record.map(|record| record.manager.id()), outputs)
                };
                let shared = Arc::new(Mutex::new(ConfigState::new(serial, manager_id, &outputs)));
                data_init.init(id, ConfigData { shared });
            }
            zwlr_output_manager_v1::Request::Stop => {
                // stopはmanagerのevent subscriptionだけを終了する。monitorが
                // 消えたわけではないため、head/modeの `finished` は送らない。
                // manager resourceのdestroy callbackはruntime mutexを取るので、
                // record removalとresource destructionは同じlock scopeにしない。
                {
                    let mut runtime = state
                        .protocols
                        .output_management_state
                        .runtime
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    if let Some(index) = runtime
                        .managers
                        .iter()
                        .position(|record| record.manager == *resource)
                    {
                        let mut record = runtime.managers.remove(index);
                        runtime.stopped_heads.append(&mut record.heads);
                    }
                }
                finish_manager(dh, resource);
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut NexusState,
        _client: ClientId,
        resource: &ZwlrOutputManagerV1,
        _data: &(),
    ) {
        // client切断時はmanager resourceも破棄される。active recordの
        // head/mode resourceを保持したまま残らないよう、切断通知で直ちに回収する。
        // stopでserver-side destroyした場合はrecordを先にstop済みheadsへ
        // 移すため、このcallbackではstop済みheadsをdropしない。
        let mut runtime = state
            .protocols
            .output_management_state
            .runtime
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        runtime
            .managers
            .retain(|record| record.manager != *resource);
    }
}

impl Dispatch<ZwlrOutputHeadV1, HeadData> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputHeadV1,
        request: zwlr_output_head_v1::Request,
        _data: &HeadData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        // release は version 3 以降。version 1 では届かない。
        if let zwlr_output_head_v1::Request::Release = request {}
    }
}

impl Dispatch<ZwlrOutputModeV1, ModeData> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputModeV1,
        request: zwlr_output_mode_v1::Request,
        _data: &ModeData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_output_mode_v1::Request::Release = request {}
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ConfigData> for NexusState {
    fn request(
        state: &mut Self,
        _client: &Client,
        config: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        data: &ConfigData,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_configuration_v1::Request::EnableHead { id, head } => {
                let Some(head_data) = head.data::<HeadData>() else {
                    data_init.init(
                        id,
                        ConfigHeadData {
                            shared: data.shared.clone(),
                            index: usize::MAX,
                            head_id: None,
                            config: config.clone(),
                        },
                    );
                    config.post_error(
                        zwlr_output_configuration_v1::Error::UnconfiguredHead,
                        "head does not belong to this compositor",
                    );
                    return;
                };
                let output = head_data.output.clone();
                let mut s = match data.shared.lock() {
                    Ok(s) => s,
                    Err(error) => error.into_inner(),
                };
                if s.manager_id.as_ref() != Some(&head_data.manager_id) {
                    data_init.init(
                        id,
                        ConfigHeadData {
                            shared: data.shared.clone(),
                            index: usize::MAX,
                            head_id: None,
                            config: config.clone(),
                        },
                    );
                    drop(s);
                    config.post_error(
                        zwlr_output_configuration_v1::Error::UnconfiguredHead,
                        "head does not belong to this output manager",
                    );
                    return;
                }
                if s.used || s.destroyed {
                    data_init.init(
                        id,
                        ConfigHeadData {
                            shared: data.shared.clone(),
                            index: usize::MAX,
                            head_id: None,
                            config: config.clone(),
                        },
                    );
                    drop(s);
                    config.post_error(
                        zwlr_output_configuration_v1::Error::AlreadyUsed,
                        "configuration was already tested or applied",
                    );
                    return;
                }
                if s.is_configured(&output) {
                    data_init.init(
                        id,
                        ConfigHeadData {
                            shared: data.shared.clone(),
                            index: usize::MAX,
                            head_id: None,
                            config: config.clone(),
                        },
                    );
                    drop(s);
                    config.post_error(
                        zwlr_output_configuration_v1::Error::AlreadyConfiguredHead,
                        "head was already configured",
                    );
                    return;
                }
                if !s.heads.iter().any(|head| head == &output) {
                    data_init.init(
                        id,
                        ConfigHeadData {
                            shared: data.shared.clone(),
                            index: usize::MAX,
                            head_id: None,
                            config: config.clone(),
                        },
                    );
                    drop(s);
                    config.post_error(
                        zwlr_output_configuration_v1::Error::UnconfiguredHead,
                        "head was not present when the configuration was created",
                    );
                    return;
                }
                s.enabled.push((output, HeadSettings::default()));
                let index = s.enabled.len() - 1;
                drop(s);
                let config_head = data_init.init(
                    id,
                    ConfigHeadData {
                        shared: data.shared.clone(),
                        index,
                        head_id: Some(head.id()),
                        config: config.clone(),
                    },
                );
                // configuration destroy時は、clientが作ったchild headも
                // server-sideでdestroyする。client側へdelete_idを送ることで
                // proxyもinertになる。
                let mut s = match data.shared.lock() {
                    Ok(s) => s,
                    Err(error) => error.into_inner(),
                };
                s.child_heads.push(config_head.id());
            }
            zwlr_output_configuration_v1::Request::DisableHead { head } => {
                let Some(head_data) = head.data::<HeadData>() else {
                    config.post_error(
                        zwlr_output_configuration_v1::Error::UnconfiguredHead,
                        "head does not belong to this compositor",
                    );
                    return;
                };
                let output = head_data.output.clone();
                let mut s = match data.shared.lock() {
                    Ok(s) => s,
                    Err(error) => error.into_inner(),
                };
                if s.manager_id.as_ref() != Some(&head_data.manager_id) {
                    drop(s);
                    config.post_error(
                        zwlr_output_configuration_v1::Error::UnconfiguredHead,
                        "head does not belong to this output manager",
                    );
                    return;
                }
                if s.used || s.destroyed {
                    drop(s);
                    config.post_error(
                        zwlr_output_configuration_v1::Error::AlreadyUsed,
                        "configuration was already tested or applied",
                    );
                    return;
                }
                if s.is_configured(&output) {
                    drop(s);
                    config.post_error(
                        zwlr_output_configuration_v1::Error::AlreadyConfiguredHead,
                        "head was already configured",
                    );
                    return;
                }
                if !s.heads.iter().any(|head| head == &output) {
                    drop(s);
                    config.post_error(
                        zwlr_output_configuration_v1::Error::UnconfiguredHead,
                        "head was not present when the configuration was created",
                    );
                    return;
                }
                s.disabled.push(output);
            }
            zwlr_output_configuration_v1::Request::Apply => {
                if mark_configuration_used(&data.shared) {
                    apply_configuration(state, &data.shared, false, config);
                } else {
                    config.post_error(
                        zwlr_output_configuration_v1::Error::AlreadyUsed,
                        "configuration was already tested or applied",
                    );
                }
            }
            zwlr_output_configuration_v1::Request::Test => {
                if mark_configuration_used(&data.shared) {
                    apply_configuration(state, &data.shared, true, config);
                } else {
                    config.post_error(
                        zwlr_output_configuration_v1::Error::AlreadyUsed,
                        "configuration was already tested or applied",
                    );
                }
            }
            zwlr_output_configuration_v1::Request::Destroy => {
                // Protocol仕様ではconfiguration destroyは、そのconfigurationから
                // 作ったconfiguration headもdestroyする。Waylandにはchildの
                // destructor requestがないため、server-sideで明示的にdestroyする。
                let child_heads = {
                    let mut s = match data.shared.lock() {
                        Ok(s) => s,
                        Err(error) => error.into_inner(),
                    };
                    s.used = true;
                    s.destroyed = true;
                    std::mem::take(&mut s.child_heads)
                };
                let backend = dh.backend_handle();
                for child in child_heads {
                    if let Err(error) = backend.destroy_object::<NexusState>(&child) {
                        tracing::debug!("output-management child destroy failed: {error:?}");
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ConfigHeadData> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        data: &ConfigHeadData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        let mut s = match data.shared.lock() {
            Ok(s) => s,
            Err(error) => error.into_inner(),
        };
        if s.used || s.destroyed {
            drop(s);
            data.config.post_error(
                zwlr_output_configuration_v1::Error::AlreadyUsed,
                "configuration was already tested or applied",
            );
            return;
        }
        let Some((output, _)) = s.enabled.get(data.index).cloned() else {
            drop(s);
            data.config.post_error(
                zwlr_output_configuration_v1::Error::UnconfiguredHead,
                "configuration head is not valid",
            );
            return;
        };

        match request {
            zwlr_output_configuration_head_v1::Request::SetMode { mode } => {
                let Some(md) = mode.data::<ModeData>() else {
                    resource.post_error(
                        zwlr_output_configuration_head_v1::Error::InvalidMode,
                        "mode does not belong to this compositor",
                    );
                    return;
                };
                // modeはoutput単位ではなく、set_mode対象と同一のhead objectが
                // 広告したものだけを受け付ける。
                let owner_matches = data.head_id.as_ref() == Some(&md.head_id);
                let mode_still_available = output
                    .upgrade()
                    .map(|owner| owner.modes().contains(&md.mode))
                    .unwrap_or(false);
                if !owner_matches || !mode_still_available {
                    resource.post_error(
                        zwlr_output_configuration_head_v1::Error::InvalidMode,
                        "mode does not belong to the configured head",
                    );
                    return;
                }
                let accepted = s.enabled[data.index].1.set_mode(md.mode);
                if !accepted {
                    resource.post_error(
                        zwlr_output_configuration_head_v1::Error::AlreadySet,
                        "mode was already set",
                    );
                }
            }
            zwlr_output_configuration_head_v1::Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                let Some(mode) = custom_mode(width, height, refresh) else {
                    resource.post_error(
                        zwlr_output_configuration_head_v1::Error::InvalidCustomMode,
                        "custom mode dimensions must be positive and refresh non-negative",
                    );
                    return;
                };
                if s.enabled[data.index].1.mode_set {
                    if s.enabled[data.index].1.custom_mode_set {
                        resource.post_error(
                            zwlr_output_configuration_head_v1::Error::AlreadySet,
                            "custom mode was already set",
                        );
                    } else {
                        resource.post_error(
                            zwlr_output_configuration_head_v1::Error::InvalidCustomMode,
                            "mode and custom mode are mutually exclusive",
                        );
                    }
                    return;
                }
                s.enabled[data.index].1.mode = Some(mode);
                s.enabled[data.index].1.mode_set = true;
                s.enabled[data.index].1.custom_mode_set = true;
            }
            zwlr_output_configuration_head_v1::Request::SetPosition { x, y } => {
                if !s.enabled[data.index].1.set_position((x, y)) {
                    resource.post_error(
                        zwlr_output_configuration_head_v1::Error::AlreadySet,
                        "position was already set",
                    );
                }
            }
            zwlr_output_configuration_head_v1::Request::SetTransform { transform } => {
                let t = match wl_enum_to_transform(transform) {
                    Ok(t) => t,
                    Err(()) => {
                        resource.post_error(
                            zwlr_output_configuration_head_v1::Error::InvalidTransform,
                            "invalid output transform",
                        );
                        return;
                    }
                };
                if !s.enabled[data.index].1.set_transform(t) {
                    resource.post_error(
                        zwlr_output_configuration_head_v1::Error::AlreadySet,
                        "transform was already set",
                    );
                }
            }
            zwlr_output_configuration_head_v1::Request::SetScale { scale } => {
                if !scale.is_finite() || scale <= 0.0 {
                    resource.post_error(
                        zwlr_output_configuration_head_v1::Error::InvalidScale,
                        "output scale must be finite and greater than zero",
                    );
                    return;
                }
                if !s.enabled[data.index].1.set_scale(scale) {
                    resource.post_error(
                        zwlr_output_configuration_head_v1::Error::AlreadySet,
                        "scale was already set",
                    );
                }
            }
            _ => {}
        }
    }
}

/// configurationをtest/apply済みとして印付けする。
/// 既に使用済みならfalseを返す。
fn mark_configuration_used(shared: &Arc<Mutex<ConfigState>>) -> bool {
    let mut s = match shared.lock() {
        Ok(s) => s,
        Err(error) => error.into_inner(),
    };
    if s.used || s.destroyed {
        false
    } else {
        s.used = true;
        true
    }
}

/// configuration の検証結果を返す。
///
/// mode変更はDRM backendのhardware modeset (kernel commit) が担当する。
/// hardware modesetが無効 (opt-in未設定) のままのmode変更は、誤ったsuccessを
/// 返さず `failed` にする (software fallback)。
///
/// 戻り値の `Vec<ModeChange>` は、hardware modesetへ委譲するmode変更要求。
/// 空ならmode変更なし (software pathでそのまま適用できる)。
///
/// 出力のdisable/enable (D-2) は backend へ委譲する.toggle要求を返す。
/// 既にdisable済みの出力のenableは物理的な再接続を伴うため、backendの
/// 処理結果で `succeeded` / `failed` を決める。
///
/// transform変更 (D-3) も backend へ委譲する。`transform_supported` が false
/// (DRMのopt-in無し等) のままのtransform変更は、誤ったsuccessを返さず
/// `failed` にする。
fn validate_configuration(
    s: &ConfigState,
    hardware_modeset: bool,
    transform_supported: bool,
    disabled_outputs: &HashSet<WeakOutput>,
) -> Result<ConfigurationPlan, &'static str> {
    let mut plan = ConfigurationPlan::default();
    for (weak, settings) in &s.enabled {
        let Some(output) = weak.upgrade() else {
            return Err("enabled output disappeared");
        };
        if settings
            .scale
            .is_some_and(|scale| !crate::outputs::scale_is_supported(scale))
        {
            return Err("output scale is outside the supported range");
        }
        if disabled_outputs.contains(weak) {
            // disable済み出力の再enable。mode/transformの変更は
            // hardware path (kernel commit) と同じ周では扱えないため、
            // 誤ったsuccessを返さず拒否する。
            if settings
                .mode
                .is_some_and(|mode| output.current_mode() != Some(mode))
            {
                return Err("mode change on a disabled output is not supported");
            }
            if settings
                .transform
                .is_some_and(|transform| output.current_transform() != transform)
            {
                return Err("transform change on a disabled output is not supported");
            }
            plan.toggles.push(OutputToggle {
                output: output.name(),
                enable: true,
            });
            continue;
        }
        if let Some(mode) = settings.mode {
            if output.current_mode() != Some(mode) {
                if !hardware_modeset {
                    return Err("hardware mode change is not supported");
                }
                // connectorが実際に持つmodeだけを受け付ける。custom modeや
                // 未知のsize/refreshはhardwareでは設定できない。
                if !output.modes().contains(&mode) {
                    return Err("requested mode is not available on this output");
                }
                plan.mode_changes.push(ModeChange {
                    output: output.name(),
                    mode,
                });
            }
        }
        if let Some(transform) = settings.transform {
            // `Output::current_transform` は出力のmonitor transformを保持する。
            // 現在の実transformと同じ指定は「変更なし」なので受理する。
            // 異なる指定はbackendへ委譲する (DRMはkernel commit、
            // headless/winitはsoftware相当)。
            if output.current_transform() != transform {
                if !transform_supported {
                    // backendが実出力へtransformを適用できない (DRMの
                    // opt-in無し等)。誤ったsuccessを返さず拒否する。
                    return Err("output transform change is not supported");
                }
                plan.transform_changes.push(TransformChange {
                    output: output.name(),
                    transform,
                });
            }
        }
    }
    for weak in &s.disabled {
        let Some(output) = weak.upgrade() else {
            return Err("disabled output disappeared");
        };
        if disabled_outputs.contains(weak) {
            // 既にdisable済み。状態変化はないので何もしない。
            continue;
        }
        plan.toggles.push(OutputToggle {
            output: output.name(),
            enable: false,
        });
    }
    if !plan.toggles.is_empty() && !plan.mode_changes.is_empty() {
        // enable/disableとmode変更は同じ周では適用できない (順序と
        // kernel commitの境界が衝突する)。誤ったsuccessを返さず拒否する。
        return Err("combining output enable/disable with a mode change is not supported");
    }
    if !plan.transform_changes.is_empty()
        && (!plan.toggles.is_empty() || !plan.mode_changes.is_empty())
    {
        // transform変更もkernel commitを伴い、mode/connector停止と同じ周では
        // 適用できない (commitの境界が衝突する)。誤ったsuccessを返さず拒否する。
        return Err(
            "combining output transform change with a mode or enable/disable change is not supported",
        );
    }
    Ok(plan)
}

/// configurationの論理状態 (position/scale) を出力へ反映する (D-1のdeferred path)。
///
/// mode変更はDRM backendのkernel commitが担当するため、position/scaleの反映は
/// commit成功後に行う。modeはbackendが既に反映済みなので触らない。
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn apply_logical_configuration(
    state: &mut NexusState,
    shared: &Arc<Mutex<ConfigState>>,
) {
    let enabled = {
        let s = match shared.lock() {
            Ok(s) => s,
            Err(error) => error.into_inner(),
        };
        s.enabled.clone()
    };
    for (weak, settings) in &enabled {
        let Some(output) = weak.upgrade() else {
            continue;
        };
        let scale = settings.scale.map(Scale::Fractional);
        // position未指定時はSpaceの現在layoutを維持する。
        let loc = settings
            .position
            .map(Point::from)
            .unwrap_or_else(|| output_position(state, &output));
        output.change_current_state(None, settings.transform, scale, Some(loc));
        state.space.map_output(&output, loc);
        // scale/position変更に合わせてlayer-shellを再配置し、排他ゾーンと
        // configureを新しい出力geometryへ反映する。
        crate::layer_shell::arrange_output(&output);
    }
    // 出力scale変更に追随してX11 clientの座標空間倍率 (HiDPI) を更新する。
    crate::xwayland::sync_client_scale(state);
    state.layout_dirty = true;
    state.redraw_dirty = true;
}

/// configuration を検証 (test) または適用 (apply) する。
fn apply_configuration(
    state: &mut NexusState,
    shared: &Arc<Mutex<ConfigState>>,
    test: bool,
    config: &ZwlrOutputConfigurationV1,
) {
    let s = match shared.lock() {
        Ok(s) => s,
        Err(error) => error.into_inner(),
    };
    let current_serial = state
        .protocols
        .output_management_state
        .runtime
        .lock()
        .map(|runtime| runtime.serial)
        .unwrap_or(0);
    if s.manager_id.is_none() || s.base_serial != current_serial {
        drop(s);
        config.cancelled();
        return;
    }

    let current_outputs: Vec<WeakOutput> =
        known_outputs(state).iter().map(Output::downgrade).collect();
    let current_set: HashSet<WeakOutput> = current_outputs.iter().cloned().collect();
    let snapshot_set: HashSet<WeakOutput> = s.heads.iter().cloned().collect();
    if current_set != snapshot_set {
        drop(s);
        config.cancelled();
        return;
    }
    if s.heads.iter().any(|head| !s.is_configured(head)) {
        drop(s);
        config.post_error(
            zwlr_output_configuration_v1::Error::UnconfiguredHead,
            "every current head must be enabled or disabled exactly once",
        );
        return;
    }
    let plan = match validate_configuration(
        &s,
        state.drm_hardware_modeset,
        state.output_transform_supported,
        &state.disabled_outputs,
    ) {
        Ok(plan) => plan,
        Err(reason) => {
            tracing::warn!("output-management configuration rejected: {reason}");
            drop(s);
            config.failed();
            return;
        }
    };
    if test {
        // testは「適用可能か」の検査だけ。mode変更の可否は
        // `validate_configuration` (connectorが持つmodeか) で判定済み。
        // enable/disableの可否はbackendの物理処理で決まるため、ここでは
        // 検査だけを済ませて `succeeded` を返す (applyで失敗する可能性がある)。
        drop(s);
        config.succeeded();
        return;
    }
    if !plan.toggles.is_empty() {
        // enable/disableはbackend固有の処理 (globalの破棄/再生成、DRMの
        // connector停止/再接続) が必要なため、応答は完了まで保留し、
        // backendがsucceeded/failedを返す (timeout時はfailed)。
        tracing::info!(
            "output-management: deferring output toggle ({} output(s))",
            plan.toggles.len()
        );
        drop(s);
        state.pending_output_toggles.push(PendingOutputToggles {
            toggles: plan.toggles,
            applied: Vec::new(),
            config: config.clone(),
            shared: shared.clone(),
            deadline: Instant::now() + OUTPUT_TOGGLE_TIMEOUT,
        });
        return;
    }
    if !plan.mode_changes.is_empty() {
        // hardware modesetはDRM backendのkernel commitが担当する。応答は
        // commit完了まで保留し、backendがsucceeded/failedを返す
        // (timeout時はfailed。画面を壊さない)。
        tracing::info!(
            "output-management: deferring hardware mode set ({} output(s))",
            plan.mode_changes.len()
        );
        drop(s);
        state.pending_mode_sets.push(PendingModeSet {
            targets: plan.mode_changes,
            config: config.clone(),
            shared: shared.clone(),
            deadline: Instant::now() + MODE_SET_TIMEOUT,
        });
        return;
    }
    if !plan.transform_changes.is_empty() {
        // transform変更はbackend固有の処理 (DRMのatomic commit、headlessの
        // software相当) が必要なため、応答は完了まで保留し、backendが
        // succeeded/failedを返す (timeout時はfailed)。
        tracing::info!(
            "output-management: deferring output transform change ({} output(s))",
            plan.transform_changes.len()
        );
        drop(s);
        state
            .pending_output_transforms
            .push(PendingTransformChanges {
                changes: plan.transform_changes,
                applied: Vec::new(),
                config: config.clone(),
                shared: shared.clone(),
                deadline: Instant::now() + OUTPUT_TRANSFORM_TIMEOUT,
            });
        return;
    }
    let enabled = s.enabled.clone();
    drop(s);

    for (weak, settings) in &enabled {
        let Some(output) = weak.upgrade() else {
            config.failed();
            return;
        };
        let scale = settings.scale.map(Scale::Fractional);
        // position未指定時はSpaceの現在layoutを維持する。headlessの
        // `Output::current_location` が旧値のままでも、次のoutputを(0,0)へ
        // collapseしない。
        let loc = settings
            .position
            .map(Point::from)
            .unwrap_or_else(|| output_position(state, &output));
        output.change_current_state(settings.mode, settings.transform, scale, Some(loc));
        state.space.map_output(&output, loc);
        // scale/transform/position変更に合わせてlayer-shellを再配置し、排他ゾーンと
        // configureを新しい出力geometryへ反映する。
        crate::layer_shell::arrange_output(&output);
    }
    // per-output source policyはdetachで消さない (出力集合変化の処理は
    // `prepare_ui_scenes` の共有chokepointに集約する)。
    // 出力scale変更に追随してX11 clientの座標空間倍率 (HiDPI) を更新する。
    crate::xwayland::sync_client_scale(state);
    state.layout_dirty = true;
    state.redraw_dirty = true;
    config.succeeded();
    publish_manager_updates(state);
}

/// 広告済みhead集合とlive output集合の差分を求める。
///
/// removedはmanagerへ `finished` を送るhead、addedは新たに広告するhead。
fn head_set_changes(
    live: &HashSet<WeakOutput>,
    advertised: &HashSet<WeakOutput>,
) -> (Vec<WeakOutput>, Vec<WeakOutput>) {
    let removed = advertised
        .iter()
        .filter(|output| !live.contains(*output))
        .cloned()
        .collect();
    let added = live
        .iter()
        .filter(|output| !advertised.contains(*output))
        .cloned()
        .collect();
    (removed, added)
}

/// server-sideのprotocol resourceを破棄する。
fn destroy_protocol_resource(dh: &DisplayHandle, id: &ObjectId) {
    let backend = dh.backend_handle();
    if let Err(error) = backend.destroy_object::<NexusState>(id) {
        tracing::debug!("output-management resource destroy failed: {error:?}");
    }
}

/// managerへdestructor eventを送り、server resourceをinvalidにする。
///
/// `zwlr_output_manager_v1.finished` はdestructor eventなので、wayland-server
/// はevent送信時にresourceを破棄する。backendがevent後もresourceを残した場合
/// だけ、明示的にdestroyする。callerはruntime mutexを保持しない状態で呼び出す
/// 必要がある。managerのdestroyed callbackが同じmutexを取得するため、lock内で
/// 呼ぶとdeadlockする。
fn finish_manager(dh: &DisplayHandle, manager: &ZwlrOutputManagerV1) {
    manager.finished();
    if manager.is_alive() {
        destroy_protocol_resource(dh, &manager.id());
    }
}

/// Bind callbackからmanagerを破棄できるよう、次のevent-loop idle turnまで
/// 処理を延期する。
///
/// `GlobalDispatch::bind` の時点では、新しくbindしたobject dataがbackendへ
/// 登録される前である。destructor eventの送信はbackendでresourceを破棄する
/// ため、capacity refusalをbind callback内で処理すると `InvalidId` になり、
/// compositor crashやuse-after-freeの原因になり得る。Idle callbackはbind
/// callbackのreturn後、resource registration済みの状態で `finished` を送る。
fn defer_finish_manager(state: &NexusState, dh: &DisplayHandle, manager: ZwlrOutputManagerV1) {
    let dh = dh.clone();
    // calloopのIdle handleをdropしてもcallback自体はcancelされない。
    let _idle = state.loop_handle.insert_idle(move |_state| {
        finish_manager(&dh, &manager);
    });
}

/// 消えたheadと、その配下modeをinertにする。
///
/// modeは先に `finished` を送ってからheadを `finished` にする。version 1には
/// release requestがないため、server-side resourceも明示的にdestroyする。
fn retire_manager_head(dh: &DisplayHandle, head: &mut ManagerHead) {
    for (_, mode) in head.modes.drain(..) {
        mode.finished();
        destroy_protocol_resource(dh, &mode.id());
    }
    head.head.finished();
    destroy_protocol_resource(dh, &head.head.id());
}

/// live output setの変更をbound managerへ反映する。
///
/// removed headにはmodeとheadの `finished` を送り、server-side resourceも
/// destroyする。added headは新たに広告する。Propertiesの更新はatomicなので、
/// head add/remove後に新しいserialを持つ `manager.done` を送る。変更があれば
/// serialもadvanceするため、変更前に作成されたconfigurationは `cancelled` になる。
pub(crate) fn notify_output_hotplug(state: &mut NexusState) {
    let live_outputs: Vec<Output> = known_outputs(state);
    let live_set: HashSet<WeakOutput> = live_outputs.iter().map(Output::downgrade).collect();
    let live_positions: HashMap<WeakOutput, Point<i32, Logical>> = live_outputs
        .iter()
        .map(|output| (output.downgrade(), output_position(state, output)))
        .collect();
    let dh = state.display_handle.clone();

    let mut runtime = match state.protocols.output_management_state.runtime.lock() {
        Ok(runtime) => runtime,
        Err(error) => error.into_inner(),
    };
    runtime.prune_dead_managers();
    let live_set_changed = runtime.live_outputs != live_set;
    let mut properties_changed = false;

    // stop済みmanagerのheadはmanager eventの受信を停止しただけで、物理的には
    // 残っている。実際のhotplug retraction時だけmode/headの `finished` を送る。
    let stopped_advertised: HashSet<WeakOutput> = runtime
        .stopped_heads
        .iter()
        .map(|head| head.output.clone())
        .collect();
    let (removed_stopped, _) = head_set_changes(&live_set, &stopped_advertised);
    let mut retained_stopped = Vec::with_capacity(runtime.stopped_heads.len());
    for mut head in runtime.stopped_heads.drain(..) {
        if removed_stopped.contains(&head.output) {
            retire_manager_head(&dh, &mut head);
        } else {
            retained_stopped.push(head);
        }
    }
    runtime.stopped_heads = retained_stopped;

    for record in &mut runtime.managers {
        if !record.manager.is_alive() {
            continue;
        }

        let mut retained = Vec::with_capacity(record.heads.len());
        let mut advertised = HashSet::with_capacity(record.heads.len());
        for head in &record.heads {
            advertised.insert(head.output.clone());
        }
        let (removed, added) = head_set_changes(&live_set, &advertised);
        for mut head in record.heads.drain(..) {
            if removed.contains(&head.output) {
                retire_manager_head(&dh, &mut head);
            } else {
                if let Some(position) = live_positions.get(&head.output) {
                    if head.position != *position {
                        head.position = *position;
                        head.head.position(position.x, position.y);
                        properties_changed = true;
                    }
                }
                retained.push(head);
            }
        }
        record.heads = retained;

        if let Some(client) = record.manager.client() {
            for output in &live_outputs {
                let weak = output.downgrade();
                if !added.contains(&weak) {
                    continue;
                }
                let position = live_positions.get(&weak).copied().unwrap_or_default();
                let enabled = !state.disabled_outputs.contains(&weak);
                if let Some(head) =
                    advertise_output(&client, &dh, &record.manager, output, position, enabled)
                {
                    record.heads.push(head);
                }
            }
        }
    }

    if !live_set_changed && !properties_changed {
        return;
    }
    runtime.live_outputs = live_set;
    let serial: u32 = SERIAL_COUNTER.next_serial().into();
    runtime.serial = serial;
    for record in &mut runtime.managers {
        if record.manager.is_alive() {
            record.manager.done(serial);
        }
    }
}

/// apply成功後、またはoutput-management外のstate変更後に、bound managerへ
/// 変更後のhead propertyとdoneを通知する。
pub(crate) fn notify_output_state_changed(state: &mut NexusState) {
    publish_manager_updates(state);
    // `/api/outputs` と `/api/output` は起動時のスナップショットを保持して
    // いるため、出力サイズ (mode) が変わったら作り直す。headless/DRM backendは
    // layout_step を通らないため、output-managementの通知で更新する。
    // 2つのスナップショットを同時に更新することで、公開値の一致を保つ。
    crate::layout::refresh_snapshot(state);
}

/// backendが出力切替 (enable/disable) を完了した後の応答処理 (D-2)。
///
/// 成功時は位置/スケールを反映し、manager headのenabled stateとserialを
/// 更新してから `succeeded` を返す。失敗時は `failed` を返す
/// (backend側で状態を元へ戻す responsibilities)。
pub(crate) fn complete_output_toggles(
    state: &mut NexusState,
    request: &PendingOutputToggles,
    success: bool,
) {
    if !success {
        request.config.failed();
        return;
    }
    // 位置/スケールを反映する (再enableした出力も含む)。
    apply_logical_configuration(state, &request.shared);
    // manager headのenabled stateとserialを反映する。
    notify_output_state_changed(state);
    request.config.succeeded();
    tracing::info!(
        "output-management: output toggle succeeded ({} output(s))",
        request.toggles.len()
    );
}

/// backendが出力transform変更を完了した後の応答処理 (D-3)。
///
/// 成功時は位置/スケール/transformを反映し、manager headのtransformとserialを
/// 更新してから `succeeded` を返す。失敗時は `failed` を返す
/// (backend側で状態を元へ戻す responsibilities)。
pub(crate) fn complete_output_transforms(
    state: &mut NexusState,
    request: &PendingTransformChanges,
    success: bool,
) {
    if !success {
        request.config.failed();
        return;
    }
    // 位置/スケール/transformを反映する。
    apply_logical_configuration(state, &request.shared);
    // manager headのtransform stateとserialを反映する。
    notify_output_state_changed(state);
    request.config.succeeded();
    tracing::info!(
        "output-management: output transform change succeeded ({} output(s))",
        request.changes.len()
    );
}

fn publish_manager_updates(state: &mut NexusState) {
    let mut runtime = match state.protocols.output_management_state.runtime.lock() {
        Ok(runtime) => runtime,
        Err(error) => error.into_inner(),
    };
    runtime.prune_dead_managers();
    let serial: u32 = SERIAL_COUNTER.next_serial().into();
    runtime.serial = serial;
    let dh = state.display_handle.clone();

    for record in &mut runtime.managers {
        let client = record.manager.client();
        for head in &mut record.heads {
            let Some(output) = head.output.upgrade() else {
                continue;
            };
            // disable済み出力はheadを広告したまま (enabled=0) にする。
            // 再enableできるようにするためheadは retireしない。
            let enabled = !state.disabled_outputs.contains(&head.output);
            if head.enabled != enabled {
                head.enabled = enabled;
                head.head.enabled(if enabled { 1 } else { 0 });
            }

            // winit resize等、output-management外で追加されたmodeを先に
            // 広告する。current_mode eventはmode resourceが存在してから送る。
            if let Some(client) = client.as_ref() {
                for mode in output.modes() {
                    if head.modes.iter().any(|(candidate, _)| *candidate == mode) {
                        continue;
                    }
                    if let Some(resource) = advertise_mode(client, &dh, &head.head, &output, mode) {
                        head.modes.push((mode, resource));
                    }
                }
            }

            let current_mode = output.current_mode();
            if head.current_mode != current_mode {
                head.current_mode = current_mode;
                if let Some(mode) = current_mode {
                    if let Some((_, resource)) =
                        head.modes.iter().find(|(candidate, _)| *candidate == mode)
                    {
                        head.head.current_mode(resource);
                    }
                }
            }

            let position = output_position(state, &output);
            if head.position != position {
                head.position = position;
                head.head.position(position.x, position.y);
            }

            let transform = output.current_transform();
            if head.transform != transform {
                head.transform = transform;
                head.head.transform(transform.into());
            }

            let scale = crate::outputs::scale(&output);
            if (head.scale - scale).abs() > f64::EPSILON {
                head.scale = scale;
                head.head.scale(scale);
            }
        }
        record.manager.done(serial);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        custom_mode, head_set_changes, known_outputs, manager_capacity_available,
        manager_client_capacity_available, set_space_output_order, validate_configuration,
        wl_enum_to_transform, wl_to_transform, ConfigState, ConfigurationPlan, HeadSettings,
        MAX_MANAGER_RECORDS, MAX_MANAGER_RECORDS_PER_CLIENT,
    };
    use crate::NexusState;
    use smithay::{
        output::{Output, PhysicalProperties, Subpixel},
        reexports::{
            calloop::EventLoop,
            wayland_server::{protocol::wl_output::Transform as WlTransform, Display, WEnum},
        },
        utils::Transform,
    };

    fn test_output() -> (Output, smithay::output::Mode) {
        let output = Output::new(
            "test-output".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Nexus".into(),
                model: "Test".into(),
            },
        );
        let mode = smithay::output::Mode {
            size: (1920, 1080).into(),
            refresh: 60_000,
        };
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(smithay::output::Scale::Fractional(1.0)),
            Some((0, 0).into()),
        );
        (output, mode)
    }

    /// mode変更を持つconfigurationを作る (D-1のテスト用)。
    fn mode_change_config(output: &Output, mode: Option<smithay::output::Mode>) -> ConfigState {
        ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    mode,
                    ..HeadSettings::default()
                },
            )],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        }
    }

    #[test]
    fn wayland_transforms_map_to_smithay() {
        assert_eq!(wl_to_transform(WlTransform::Normal), Transform::Normal);
        assert_eq!(wl_to_transform(WlTransform::_90), Transform::_90);
        assert_eq!(wl_to_transform(WlTransform::_180), Transform::_180);
        assert_eq!(wl_to_transform(WlTransform::_270), Transform::_270);
        assert_eq!(wl_to_transform(WlTransform::Flipped), Transform::Flipped);
        assert_eq!(
            wl_to_transform(WlTransform::Flipped90),
            Transform::Flipped90
        );
        assert_eq!(
            wl_to_transform(WlTransform::Flipped180),
            Transform::Flipped180
        );
        assert_eq!(
            wl_to_transform(WlTransform::Flipped270),
            Transform::Flipped270
        );
    }

    #[test]
    fn unknown_wayland_transform_is_rejected() {
        assert_eq!(
            wl_enum_to_transform(WEnum::Value(WlTransform::Normal)),
            Ok(Transform::Normal)
        );
        assert_eq!(wl_enum_to_transform(WEnum::Unknown(999)), Err(()));
    }

    #[test]
    fn custom_mode_rejects_invalid_dimensions_and_negative_refresh() {
        assert!(custom_mode(0, 1920, 60_000).is_none());
        assert!(custom_mode(1920, -1, 60_000).is_none());
        assert!(custom_mode(1920, 1080, -1).is_none());
    }

    #[test]
    fn custom_mode_accepts_zero_refresh_as_unspecified() {
        let mode = custom_mode(1920, 1080, 0).expect("valid custom mode");
        assert_eq!((mode.size.w, mode.size.h), (1920, 1080));
        assert_eq!(mode.refresh, 0);
    }

    #[test]
    fn output_scale_is_set_once_and_validated() {
        let (output, _) = test_output();
        let mut settings = HeadSettings::default();
        assert!(settings.set_scale(1.5));
        assert!(!settings.set_scale(2.0));
        assert_eq!(settings.scale, Some(1.5));

        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(output.downgrade(), settings)],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        };
        assert_eq!(
            validate_configuration(&config, false, true, &HashSet::new()),
            Ok(ConfigurationPlan::default())
        );
    }

    #[test]
    fn hotplug_head_set_reports_added_and_removed_outputs() {
        let (first, _) = test_output();
        let (second, _) = test_output();
        let first_weak = first.downgrade();
        let second_weak = second.downgrade();
        let advertised = [first_weak.clone(), second_weak.clone()]
            .into_iter()
            .collect();
        let live = [first_weak.clone()].into_iter().collect();
        let (removed, added) = head_set_changes(&live, &advertised);
        assert_eq!(removed, vec![second_weak.clone()]);
        assert!(added.is_empty());

        let live = [first_weak, second_weak.clone()].into_iter().collect();
        let (removed, added) = head_set_changes(&live, &advertised);
        assert!(removed.is_empty());
        assert!(added.is_empty());

        // 既存headを残す場合、live集合に新しいheadがなければaddedは増えない。
        let live = [second_weak.clone()].into_iter().collect();
        let (removed, added) = head_set_changes(&live, &advertised);
        assert_eq!(removed.len(), 1);
        assert!(added.is_empty());

        let (third, _) = test_output();
        let third_weak = third.downgrade();
        let live = [second_weak, third_weak].into_iter().collect();
        let (removed, added) = head_set_changes(&live, &advertised);
        assert_eq!(removed.len(), 1);
        assert_eq!(added.len(), 1);
    }

    #[test]
    fn stopped_manager_head_retires_only_after_real_hotplug() {
        let (still_present, _) = test_output();
        let (removed, _) = test_output();
        let live = HashSet::from([still_present.downgrade()]);
        let advertised = HashSet::from([still_present.downgrade(), removed.downgrade()]);

        let (retired, added) = head_set_changes(&live, &advertised);
        assert!(!retired.contains(&still_present.downgrade()));
        assert!(retired.contains(&removed.downgrade()));
        assert!(added.is_empty());
    }

    #[test]
    fn manager_record_count_is_bounded() {
        assert!(manager_capacity_available(0));
        assert!(manager_capacity_available(MAX_MANAGER_RECORDS - 1));
        assert!(!manager_capacity_available(MAX_MANAGER_RECORDS));
        assert!(!manager_capacity_available(MAX_MANAGER_RECORDS + 1));
    }

    #[test]
    fn one_client_cannot_exhaust_the_global_manager_capacity() {
        assert!(manager_client_capacity_available(
            0,
            MAX_MANAGER_RECORDS_PER_CLIENT - 1
        ));
        assert!(!manager_client_capacity_available(
            MAX_MANAGER_RECORDS_PER_CLIENT,
            MAX_MANAGER_RECORDS_PER_CLIENT
        ));
        assert!(!manager_client_capacity_available(MAX_MANAGER_RECORDS, 0));
    }

    #[test]
    fn output_scale_outside_supported_range_is_rejected() {
        let (output, _) = test_output();
        for invalid in [0.25, 4.5, 0.0, f64::NAN, f64::INFINITY] {
            let config = ConfigState {
                base_serial: 1,
                manager_id: None,
                heads: vec![output.downgrade()],
                enabled: vec![(
                    output.downgrade(),
                    HeadSettings {
                        scale: Some(invalid),
                        ..HeadSettings::default()
                    },
                )],
                disabled: Vec::new(),
                used: false,
                ..ConfigState::default()
            };
            assert_eq!(
                validate_configuration(&config, false, true, &HashSet::new()),
                Err("output scale is outside the supported range")
            );
        }
    }

    #[test]
    fn configuration_rejects_unapplied_hardware_transform_change() {
        let (output, _) = test_output();
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    transform: Some(Transform::_90),
                    ..HeadSettings::default()
                },
            )],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        };
        // backendがtransformを適用できない (DRMのopt-in無し) なら拒否する。
        assert_eq!(
            validate_configuration(&config, false, false, &HashSet::new()),
            Err("output transform change is not supported")
        );

        // 現在のtransformと同じ指定は「変更なし」なので受理する。
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    transform: Some(Transform::Normal),
                    ..HeadSettings::default()
                },
            )],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        };
        assert_eq!(
            validate_configuration(&config, false, true, &HashSet::new()),
            Ok(ConfigurationPlan::default())
        );
    }

    #[test]
    fn configuration_rejects_unapplied_hardware_mode_change() {
        let (output, current_mode) = test_output();
        let changed_mode = smithay::output::Mode {
            size: (1280, 720).into(),
            refresh: 60_000,
        };
        let config = mode_change_config(&output, Some(changed_mode));
        assert_eq!(
            validate_configuration(&config, false, true, &HashSet::new()),
            Err("hardware mode change is not supported")
        );

        let config = mode_change_config(&output, Some(current_mode));
        assert_eq!(
            validate_configuration(&config, false, true, &HashSet::new()),
            Ok(ConfigurationPlan::default())
        );
    }

    // -----------------------------------------------------------------
    // D-1: DRM hardware mode set の入力契約
    // -----------------------------------------------------------------

    /// hardware mode setが無効 (opt-in未設定) のままのmode変更は
    /// `failed` にする (software fallback。誤ったsuccessを返さない)。
    #[test]
    fn mode_change_is_rejected_without_the_hardware_modeset_opt_in() {
        let (output, _) = test_output();
        let changed_mode = smithay::output::Mode {
            size: (1280, 720).into(),
            refresh: 60_000,
        };
        let config = mode_change_config(&output, Some(changed_mode));
        assert_eq!(
            validate_configuration(&config, false, true, &HashSet::new()),
            Err("hardware mode change is not supported")
        );
    }

    /// opt-in済みでも、connectorが持たないmodeは `failed` (画面が壊れない)。
    #[test]
    fn mode_change_to_an_unavailable_mode_is_rejected() {
        let (output, _) = test_output();
        let changed_mode = smithay::output::Mode {
            size: (1280, 720).into(),
            refresh: 60_000,
        };
        let config = mode_change_config(&output, Some(changed_mode));
        assert_eq!(
            validate_configuration(&config, true, true, &HashSet::new()),
            Err("requested mode is not available on this output")
        );
    }

    /// opt-in済みで、connectorが持つmodeへの変更なら backendへ委譲する。
    #[test]
    fn available_mode_change_is_deferred_to_the_drm_backend() {
        let (output, _) = test_output();
        let changed_mode = smithay::output::Mode {
            size: (1280, 720).into(),
            refresh: 60_000,
        };
        // connectorが持つmodeとして広告する。
        output.add_mode(changed_mode);
        let config = mode_change_config(&output, Some(changed_mode));
        let plan = validate_configuration(&config, true, true, &HashSet::new())
            .expect("mode change must be accepted");
        assert_eq!(plan.mode_changes.len(), 1);
        assert_eq!(plan.mode_changes[0].output, output.name());
        assert_eq!(plan.mode_changes[0].mode, changed_mode);
        assert!(plan.toggles.is_empty());
    }

    /// custom mode (connectorに無いsize) は hardware では設定できないため、
    /// opt-in済みでも `failed` になる。
    #[test]
    fn custom_mode_is_rejected_even_with_the_hardware_modeset_opt_in() {
        let (output, _) = test_output();
        let custom = custom_mode(1234, 567, 60_000).expect("valid custom mode");
        let config = mode_change_config(&output, Some(custom));
        assert_eq!(
            validate_configuration(&config, true, true, &HashSet::new()),
            Err("requested mode is not available on this output")
        );
    }

    // -----------------------------------------------------------------
    // D-2: 出力の enable/disable の入力契約
    // -----------------------------------------------------------------

    /// disable要求は backend へ委譲するtoggle要求になる (D-2)。
    #[test]
    fn disable_head_produces_a_backend_toggle_request() {
        let (output, _) = test_output();
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: Vec::new(),
            disabled: vec![output.downgrade()],
            used: false,
            ..ConfigState::default()
        };
        let plan = validate_configuration(&config, false, true, &HashSet::new())
            .expect("disable must be accepted");
        assert_eq!(plan.toggles.len(), 1);
        assert_eq!(plan.toggles[0].output, output.name());
        assert!(!plan.toggles[0].enable);
        assert!(plan.mode_changes.is_empty());
    }

    /// 既にdisable済みの出力のenable要求も toggle要求になる (D-2)。
    #[test]
    fn enabling_a_disabled_output_produces_a_backend_toggle_request() {
        let (output, _) = test_output();
        let disabled = HashSet::from([output.downgrade()]);
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(output.downgrade(), HeadSettings::default())],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        };
        let plan = validate_configuration(&config, false, true, &disabled)
            .expect("enable of a disabled output must be accepted");
        assert_eq!(plan.toggles.len(), 1);
        assert_eq!(plan.toggles[0].output, output.name());
        assert!(plan.toggles[0].enable);
        assert!(plan.mode_changes.is_empty());
    }

    /// 既にdisable済みの出力は，再disableしても状態変化なし (toggle不要)。
    #[test]
    fn disabling_an_already_disabled_output_needs_no_toggle() {
        let (output, _) = test_output();
        let disabled = HashSet::from([output.downgrade()]);
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: Vec::new(),
            disabled: vec![output.downgrade()],
            used: false,
            ..ConfigState::default()
        };
        let plan = validate_configuration(&config, false, true, &disabled)
            .expect("re-disabling an already disabled output must be accepted");
        assert!(plan.toggles.is_empty());
    }

    /// disable済み出力のmode変更は hardware path と同一周で扱えないため、
    /// 誤ったsuccessを返さず拒否する。
    #[test]
    fn mode_change_on_a_disabled_output_is_rejected() {
        let (output, _) = test_output();
        let disabled = HashSet::from([output.downgrade()]);
        let changed_mode = smithay::output::Mode {
            size: (1280, 720).into(),
            refresh: 60_000,
        };
        output.add_mode(changed_mode);
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    mode: Some(changed_mode),
                    ..HeadSettings::default()
                },
            )],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        };
        assert_eq!(
            validate_configuration(&config, true, true, &disabled),
            Err("mode change on a disabled output is not supported")
        );
    }

    /// disable済み出力のtransform変更も拒否する (誤ったsuccess防止)。
    #[test]
    fn transform_change_on_a_disabled_output_is_rejected() {
        let (output, _) = test_output();
        let disabled = HashSet::from([output.downgrade()]);
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    transform: Some(Transform::_90),
                    ..HeadSettings::default()
                },
            )],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        };
        assert_eq!(
            validate_configuration(&config, true, true, &disabled),
            Err("transform change on a disabled output is not supported")
        );
    }

    /// enable/disable とmode変更の併用は順序・commit境界が衝突するため拒否する。
    #[test]
    fn combining_a_toggle_with_a_mode_change_is_rejected() {
        let (output, _) = test_output();
        let (other, _) = test_output();
        let changed_mode = smithay::output::Mode {
            size: (1280, 720).into(),
            refresh: 60_000,
        };
        output.add_mode(changed_mode);
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade(), other.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    mode: Some(changed_mode),
                    ..HeadSettings::default()
                },
            )],
            // 別の出力を同時にdisableする。
            disabled: vec![other.downgrade()],
            used: false,
            ..ConfigState::default()
        };
        assert_eq!(
            validate_configuration(&config, true, true, &HashSet::new()),
            Err("combining output enable/disable with a mode change is not supported")
        );
    }

    // -----------------------------------------------------------------
    // D-3: 出力transform変更の入力契約
    // -----------------------------------------------------------------

    /// transform変更を持つconfigurationを作る (D-3のテスト用)。
    fn transform_change_config(output: &Output, transform: Transform) -> ConfigState {
        ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    transform: Some(transform),
                    ..HeadSettings::default()
                },
            )],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        }
    }

    /// transform変更は backend へ委譲する要求になる (D-3)。
    ///
    /// opt-in済み (transform_supported=true) なら plan に入る。
    #[test]
    fn transform_change_produces_a_backend_transform_request() {
        let (output, _) = test_output();
        let config = transform_change_config(&output, Transform::_90);
        let plan = validate_configuration(&config, false, true, &HashSet::new())
            .expect("transform change must be accepted");
        assert_eq!(plan.transform_changes.len(), 1);
        assert_eq!(plan.transform_changes[0].output, output.name());
        assert_eq!(plan.transform_changes[0].transform, Transform::_90);
        assert!(plan.mode_changes.is_empty());
        assert!(plan.toggles.is_empty());
    }

    /// opt-inが無い (DRMの `NEXUS_DRM_HARDWARE_TRANSFORM` 未設定) 時は
    /// transform変更を拒否する (誤ったsuccessを返さない)。
    #[test]
    fn transform_change_is_rejected_without_the_backend_support() {
        let (output, _) = test_output();
        let config = transform_change_config(&output, Transform::_90);
        assert_eq!(
            validate_configuration(&config, false, false, &HashSet::new()),
            Err("output transform change is not supported")
        );
    }

    /// 現在のtransformと同じ指定は「変更なし」なので backend 要求を作らない。
    #[test]
    fn setting_the_current_transform_needs_no_backend_request() {
        let (output, _) = test_output();
        let config = transform_change_config(&output, Transform::Normal);
        let plan = validate_configuration(&config, false, false, &HashSet::new())
            .expect("unchanged transform must be accepted");
        assert!(plan.transform_changes.is_empty());
    }

    /// transform変更とmode変更の併用は kernel commit の境界が衝突するため
    /// 拒否する (誤ったsuccess防止)。
    #[test]
    fn combining_a_transform_change_with_a_mode_change_is_rejected() {
        let (output, _) = test_output();
        let changed_mode = smithay::output::Mode {
            size: (1280, 720).into(),
            refresh: 60_000,
        };
        output.add_mode(changed_mode);
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    mode: Some(changed_mode),
                    transform: Some(Transform::_90),
                    ..HeadSettings::default()
                },
            )],
            disabled: Vec::new(),
            used: false,
            ..ConfigState::default()
        };
        assert_eq!(
            validate_configuration(&config, true, true, &HashSet::new()),
            Err(
                "combining output transform change with a mode or enable/disable change is not supported"
            )
        );
    }

    /// transform変更とenable/disableの併用も kernel commit の境界が衝突する
    /// ため拒否する (誤ったsuccess防止)。
    #[test]
    fn combining_a_transform_change_with_a_toggle_is_rejected() {
        let (output, _) = test_output();
        let (other, _) = test_output();
        let config = ConfigState {
            base_serial: 1,
            manager_id: None,
            heads: vec![output.downgrade(), other.downgrade()],
            enabled: vec![(
                output.downgrade(),
                HeadSettings {
                    transform: Some(Transform::_90),
                    ..HeadSettings::default()
                },
            )],
            // 別の出力を同時にdisableする。
            disabled: vec![other.downgrade()],
            used: false,
            ..ConfigState::default()
        };
        assert_eq!(
            validate_configuration(&config, false, true, &HashSet::new()),
            Err(
                "combining output transform change with a mode or enable/disable change is not supported"
            )
        );
    }

    /// disable済み出力のtransform変更も拒否する (誤ったsuccess防止)。
    #[test]
    fn transform_change_on_a_disabled_output_is_rejected_for_the_new_path() {
        let (output, _) = test_output();
        let disabled = HashSet::from([output.downgrade()]);
        let config = transform_change_config(&output, Transform::_90);
        assert_eq!(
            validate_configuration(&config, true, true, &disabled),
            Err("transform change on a disabled output is not supported")
        );
    }

    /// disable済み出力も compositor のknown outputs に残る (再enable可能)。
    #[test]
    fn known_outputs_keeps_disabled_outputs() {
        let event_loop: EventLoop<NexusState> = EventLoop::try_new().expect("event loop");
        let display: Display<NexusState> = Display::new().expect("display");
        let mut state = NexusState::new(display.handle(), event_loop.handle());
        let (output, _) = test_output();
        state.space.map_output(&output, (0, 0));
        assert_eq!(known_outputs(&state).len(), 1);

        // disable相当の状態 (Spaceからunmap済みだがdisabled_outputsに残す)。
        state.space.unmap_output(&output);
        state.disabled_outputs.insert(output.downgrade());
        let known = known_outputs(&state);
        assert_eq!(known.len(), 1);
        assert_eq!(known[0].name(), output.name());
    }

    /// disable→enable の往復で出力の並びが元へ戻る (D-2)。
    ///
    /// `Space::map_output` は末尾へ積むため、再enable した出力は並びの
    /// 末尾になる。元の位置へ戻さないと focused() のフォールバックや
    /// `/api/outputs` の並びが変わる。
    #[test]
    fn set_space_output_order_restores_the_original_order() {
        let event_loop: EventLoop<NexusState> = EventLoop::try_new().expect("event loop");
        let display: Display<NexusState> = Display::new().expect("display");
        let mut state = NexusState::new(display.handle(), event_loop.handle());
        let (first, _) = test_output();
        let (second, _) = test_output();
        state.space.map_output(&first, (0, 0));
        state.space.map_output(&second, (800, 0));
        let original: Vec<Output> = state.space.outputs().cloned().collect();
        assert_eq!(original.len(), 2);

        // disable相当: 先頭の出力をSpaceから外す。
        state.space.unmap_output(&first);
        // 再enable相当: 末尾へmapし直す (map_output は末尾に積む)。
        state.space.map_output(&first, (0, 0));
        let after_remap: Vec<Output> = state.space.outputs().cloned().collect();
        assert_eq!(after_remap[0].name(), second.name());
        assert_eq!(after_remap[1].name(), first.name());

        // 並びを元へ戻す。
        set_space_output_order(&mut state, &original);
        let restored: Vec<Output> = state.space.outputs().cloned().collect();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0].name(), first.name());
        assert_eq!(restored[1].name(), second.name());
    }

    /// 並びの指定に含まれない出力は消えない (安全側のフォールバック)。
    #[test]
    fn set_space_output_order_keeps_outputs_missing_from_the_order() {
        let event_loop: EventLoop<NexusState> = EventLoop::try_new().expect("event loop");
        let display: Display<NexusState> = Display::new().expect("display");
        let mut state = NexusState::new(display.handle(), event_loop.handle());
        let (first, _) = test_output();
        let (second, _) = test_output();
        state.space.map_output(&first, (0, 0));
        state.space.map_output(&second, (800, 0));

        // 2番目の出力だけを並べ替える指定。
        set_space_output_order(&mut state, std::slice::from_ref(&second));
        let restored: Vec<Output> = state.space.outputs().cloned().collect();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0].name(), second.name());
        assert_eq!(restored[1].name(), first.name());
    }
}
