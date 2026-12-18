//! ext-session-lock-v1 (ロック画面)。
//!
//! ロック要求中は通常フレームを隠すだけで、`locked` eventは全出力の
//! lock-only frameがpresentされた後にだけ送信する。入力はlock surface
//! (未作成の出力はblack fallback)へだけ隔離する。

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use smithay::{
    backend::renderer::{
        buffer_dimensions, element::surface::WaylandSurfaceRenderElement, gles::GlesRenderer,
        utils::RendererSurfaceStateUserData,
    },
    input::pointer::CursorImageStatus,
    output::Output,
    reexports::{
        wayland_protocols::ext::session_lock::v1::server::{
            ext_session_lock_manager_v1::ExtSessionLockManagerV1,
            ext_session_lock_surface_v1::{self as lock_surface_v1, ExtSessionLockSurfaceV1},
            ext_session_lock_v1::{self as lock_v1, ExtSessionLockV1},
        },
        wayland_server::{
            backend::ClientId,
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
            Client, DataInit, Dispatch, DisplayHandle, Resource,
        },
    },
    utils::{IsAlive, Logical, Physical, Scale, Size, Transform, SERIAL_COUNTER},
    wayland::{
        compositor::{self, BufferAssignment, SurfaceAttributes},
        session_lock::{
            LockSurface, SessionLockHandler, SessionLockManagerGlobalData, SessionLockManagerState,
            SessionLockState, SessionLocker,
        },
        viewporter::ViewportCachedState,
    },
};

use crate::MistyState;

// Smithay 0.7のmanager/global処理だけ委譲する。lock objectとlock surfaceの
// request dispatchはMisty側で実装し、resource destroy通知とpending abortを
// compositor stateへ直接接続する。
smithay::reexports::wayland_server::delegate_global_dispatch!(MistyState: [
    ExtSessionLockManagerV1: SessionLockManagerGlobalData
] => SessionLockManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(MistyState: [
    ExtSessionLockManagerV1: ()
] => SessionLockManagerState);

/// session-lockの優先状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockPhase {
    /// 通常状態。
    Idle,
    /// lock要求は受けたが、全出力のlock frameが未present。
    Pending,
    /// 死亡したownerをrecovery clientが引き継いだ。全出力のlock frameが
    /// 未present (引き継ぎ中も通常contentは黒で隠す)。
    RecoveryPending,
    /// 全出力のlock frameをpresent済みで、clientへ`locked` eventを送った。
    Locked,
}

/// 現在のlock ownerの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockOwner {
    /// 最初のlock要求.client。
    Primary,
    /// 死亡したownerを引き継いだrecovery client。
    Recovery,
}

impl LockOwner {
    /// 統計用の名前。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            LockOwner::Primary => "primary",
            LockOwner::Recovery => "recovery",
        }
    }
}

/// lock client切断時の状態遷移。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientDisconnectAction {
    /// pending要求は破棄して通常状態へ戻す。
    AbortPending,
    /// recovery引き継ぎ要求は破棄するが、sessionはlockedのまま維持する。
    AbortRecovery,
    /// locked sessionはprotocol上unlockしてはいけない。black fallbackを維持する。
    KeepLocked,
}

fn client_disconnect_action(phase: LockPhase) -> ClientDisconnectAction {
    match phase {
        LockPhase::Pending => ClientDisconnectAction::AbortPending,
        LockPhase::RecoveryPending => ClientDisconnectAction::AbortRecovery,
        LockPhase::Locked => ClientDisconnectAction::KeepLocked,
        LockPhase::Idle => ClientDisconnectAction::AbortPending,
    }
}

/// 要求されたlock objectが現在のactive objectか。
///
/// `ext_session_lock_manager_v1.lock`はactive object以外へ`finished`を返す。
/// そのdenied objectのdestroy/disconnect/get_lock_surfaceがactive sessionへ
/// 影響してはならないため、requestごとにresource identityを照合する。
fn is_active_lock(state: &MistyState, lock: &ExtSessionLockV1) -> bool {
    state
        .session_lock
        .lock_resource
        .as_ref()
        .is_some_and(|active| active == lock)
}

/// バックエンドがpresent完了を通知するためのタグ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentTag {
    /// 現在のlock要求世代。古いtagは新しいlock要求へ引き継げない。
    pub lock_epoch: u64,
    /// 出力設定の世代。
    ///
    /// mode/scale/transform変更前にqueueされたblack frameは、新設定の
    /// locked frameとして完了扱いしない。
    pub presentation_epoch: u64,
    /// locked後のlock surface content世代。
    ///
    /// `None` はopaque black frame、`Some(epoch)` はそのcontentを写した
    /// frameを表す。commit後に古いframeがpresentされても、内容世代が
    /// 一致しない限りframe callback完了として扱わない。
    pub content_epoch: Option<u64>,
}

/// pending lock requestの判定結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingLockDecision {
    /// 全出力のopaque black frameがpresent済み。
    Confirm,
    /// 期限内で、まだpresent待ち。
    Wait,
    /// 期限までにrequired frameをpresentできない。
    Deny,
}

/// pending requestを確定・待機・拒否へ振り分ける。
fn pending_lock_decision(all_presented: bool, deadline_elapsed: bool) -> PendingLockDecision {
    if all_presented {
        PendingLockDecision::Confirm
    } else if deadline_elapsed {
        PendingLockDecision::Deny
    } else {
        PendingLockDecision::Wait
    }
}

/// present済みframeの出力設定世代が現在世代と一致するか。
fn presentation_epoch_matches(presented: u64, current: u64) -> bool {
    presented == current
}

/// get_lock_surfaceに渡すsurfaceが既にconstructedか。
fn lock_surface_is_constructed(was_committed: bool, has_buffer: bool) -> bool {
    was_committed || has_buffer
}

/// present済みlock contentの世代が現在世代と一致するか。
fn content_epoch_matches(presented: Option<u64>, current: Option<u64>) -> bool {
    matches!((presented, current), (Some(presented), Some(current)) if presented == current)
}

/// lock surfaceへ送るconfigureと、その寸法。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LockSurfaceConfigure {
    serial: u32,
    size: Size<u32, Logical>,
}

/// `ext_session_lock_surface_v1` resource単位のconfigure/ack履歴。
///
/// parent lockがpendingからfinishedへ移行しても、clientが送信した
/// configure serial自体は既に消費済みではない。そのためactive output registry
///ではなく、surface resourceの寿命と結び付いた状態を保持する。
#[derive(Debug, Default)]
struct LockSurfaceConfigureState {
    /// 未ackのconfigure。古いものから順に保持する。
    outstanding: Vec<LockSurfaceConfigure>,
    /// 最後に有効ackしたconfigure。
    last_acked: Option<LockSurfaceConfigure>,
}

impl LockSurfaceConfigureState {
    /// configureを通知し、ack可能として記録する。
    fn send(&mut self, configure: LockSurfaceConfigure) {
        self.outstanding.push(configure);
    }

    /// serialをackし、参照configureとそれより古いconfigureを消費する。
    fn acknowledge(&mut self, serial: u32) -> bool {
        let Some(index) = self
            .outstanding
            .iter()
            .position(|configure| configure.serial == serial)
        else {
            return false;
        };
        let configure = self.outstanding[index];
        self.outstanding.drain(..=index);
        self.last_acked = Some(configure);
        true
    }
}

/// surface treeのroot/output所属と親子関係。
///
/// lock surfaceはroot自身だけでなくsubsurface tree全体をレンダリングする。
/// 破棄callback時点ではSmithayが既にparent linkを解除するため、commitと
/// destroyを同じgenerationで扱うには所属関係をcompositor側で保持する。
#[derive(Debug)]
struct SurfaceTreeOwnership<K, O> {
    owners: HashMap<K, SurfaceTreeOwner<K, O>>,
    parents: HashMap<K, K>,
    children: HashMap<K, HashSet<K>>,
}

#[derive(Clone, Debug)]
struct SurfaceTreeOwner<K, O> {
    root: K,
    output: O,
}

impl<K, O> Default for SurfaceTreeOwnership<K, O> {
    fn default() -> Self {
        Self {
            owners: HashMap::new(),
            parents: HashMap::new(),
            children: HashMap::new(),
        }
    }
}

impl<K, O> SurfaceTreeOwnership<K, O>
where
    K: Clone + Eq + Hash,
    O: Clone,
{
    /// tree rootを登録する。
    fn insert_root(&mut self, root: K, output: O) {
        self.owners.insert(
            root.clone(),
            SurfaceTreeOwner {
                root: root.clone(),
                output,
            },
        );
        self.parents.remove(&root);
        self.children.remove(&root);
    }

    /// 既存treeの親子関係を登録する。
    fn attach_child(&mut self, parent: K, child: K) {
        let Some(owner) = self.owners.get(&parent).cloned() else {
            return;
        };
        self.owners.insert(
            child.clone(),
            SurfaceTreeOwner {
                root: owner.root,
                output: owner.output,
            },
        );
        self.parents.insert(child.clone(), parent.clone());
        self.children.entry(parent).or_default().insert(child);
    }

    fn owner(&self, surface: &K) -> Option<&SurfaceTreeOwner<K, O>> {
        self.owners.get(surface)
    }

    /// surfaceとそのdescendantをtreeから取り除く。
    ///
    /// 戻り値は所属したroot/outputと、 제거対象がroot自身だったか。
    fn remove_subtree(&mut self, surface: &K) -> Option<(SurfaceTreeOwner<K, O>, bool)> {
        let owner = self.owners.get(surface)?.clone();
        let is_root = owner.root == *surface;

        let mut members = vec![surface.clone()];
        let mut index = 0;
        while index < members.len() {
            let member = members[index].clone();
            if let Some(children) = self.children.get(&member) {
                members.extend(children.iter().cloned());
            }
            index += 1;
        }

        for member in members {
            if let Some(parent) = self.parents.remove(&member) {
                if let Some(siblings) = self.children.get_mut(&parent) {
                    siblings.remove(&member);
                }
            }
            self.children.remove(&member);
            self.owners.remove(&member);
        }
        Some((owner, is_root))
    }
}

/// locked frameの前提となる出力設定。
///
/// 論理寸法が同じでもtransformやscaleが変われば別のlocked frameが必要なため、
/// desired sizeだけで比較せず物理mode・transform・scaleを保持する。
#[derive(Clone, Copy, Debug, PartialEq)]
struct LockOutputConfig {
    mode_size: Size<i32, Physical>,
    transform: Transform,
    scale: f64,
}

/// Mistyが保持するlock surface resource。
///
/// `alive()`はunderlying `wl_surface`だけでなく、protocol resource自身
/// も生存することを要求する。`ext_session_lock_surface_v1.destroy`単独でも
/// resourceがdeadになるため、protocol规定的solid-color fallbackへ移せる。
#[derive(Clone, Debug)]
pub(crate) struct MistyLockSurface {
    resource: ExtSessionLockSurfaceV1,
    surface: WlSurface,
    /// resource単位のconfigure/ack履歴。
    configures: Arc<Mutex<LockSurfaceConfigureState>>,
}

impl MistyLockSurface {
    fn alive(&self) -> bool {
        self.resource.is_alive() && self.surface.alive()
    }

    pub(crate) fn wl_surface(&self) -> &WlSurface {
        &self.surface
    }
}

/// `ext_session_lock_surface_v1` のserver-side user data。
#[derive(Clone, Debug)]
struct LockSurfaceUserData {
    surface: WlSurface,
    /// このsurfaceを生成した親lock object。
    ///
    /// denied済みの別lock objectや別clientのsurface操作がactive lockの
    /// 状態を変更できないよう、request/destroy callbackで照合する。
    lock: ExtSessionLockV1,
    /// このresourceだけに通知されたconfigure serialを保持する。
    configures: Arc<Mutex<LockSurfaceConfigureState>>,
}

/// 出力ごとのlock surface状態。
#[derive(Debug, Default)]
struct OutputLockState {
    /// この出力へlock surfaceを一度でも割り当て済みか。
    ///
    /// resource破棄後もassignedは残す。protocol上、同じ出力へ2個目の
    /// lock surfaceを作るのはduplicate_output protocol errorである。
    assigned: bool,
    surface: Option<MistyLockSurface>,
    /// compositorが次にconfigureへ送る寸法。
    desired_size: Option<Size<u32, Logical>>,
    /// 現在の出力設定。変更時はlocked frameのpresent世代をadvanceする。
    output_config: Option<LockOutputConfig>,
    /// この出力設定に対するlocked frameのpresent世代。
    presentation_epoch: u64,
    /// lock surfaceのcommit回数。内容世代として扱う。
    content_epoch: u64,
}

/// lock前の入力・表示状態を保存し、unlock時に戻す。
#[derive(Debug)]
struct SavedInputState {
    keyboard_focus: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    selection_client: Option<smithay::reexports::wayland_server::Client>,
    cursor_status: CursorImageStatus,
}

/// ロック画面の状態。
#[derive(Debug)]
pub struct LockState {
    /// protocolの`locked` eventを送った後か。
    pub locked: bool,
    phase: LockPhase,
    locker: Option<SessionLocker>,
    /// lock objectのserver resource。client切断の検出に使う。
    lock_resource: Option<ExtSessionLockV1>,
    epoch: u64,
    surface_deadline: Option<Instant>,
    outputs: HashMap<Output, OutputLockState>,
    /// pending中のopaque lock frameをpresent済みにした出力。
    presented: HashSet<Output>,
    /// locked event後にlock surface contentをpresent済みとした出力とcontent世代。
    content_presented: HashMap<Output, u64>,
    /// 一度でもcommitされたsurface。lock surface用作surfaceの判定に使う。
    committed_surfaces: HashSet<WlSurface>,
    /// lock surface treeのsurfaceからroot/output所属を引く。
    surface_ownership: SurfaceTreeOwnership<WlSurface, Output>,
    saved_input: Option<SavedInputState>,
    /// 現在のlock owner (D-4)。
    owner: LockOwner,
    /// ownerの世代。recovery引き継ぎごとに加算する (unlock後もmonotonic)。
    owner_generation: u64,
    /// 現在のownerのclientが死亡したか (locked中の切断)。
    owner_dead: bool,
}

impl Default for LockState {
    fn default() -> Self {
        Self {
            locked: false,
            phase: LockPhase::Idle,
            locker: None,
            lock_resource: None,
            epoch: 0,
            surface_deadline: None,
            outputs: HashMap::new(),
            presented: HashSet::new(),
            content_presented: HashMap::new(),
            committed_surfaces: HashSet::new(),
            surface_ownership: SurfaceTreeOwnership::default(),
            saved_input: None,
            owner: LockOwner::Primary,
            owner_generation: 0,
            owner_dead: false,
        }
    }
}

impl LockState {
    /// pending/lockedの間は通常contentを隠す。
    pub(crate) fn active(&self) -> bool {
        self.phase != LockPhase::Idle
    }

    /// 現在のowner。IdleならNone。
    pub(crate) fn owner(&self) -> Option<LockOwner> {
        match self.phase {
            LockPhase::Idle => None,
            _ => Some(self.owner),
        }
    }

    /// ownerの世代 (recovery引き継ぎ回数)。
    pub(crate) fn owner_generation(&self) -> u64 {
        self.owner_generation
    }

    /// recovery clientがownerを引き継げる状態か (D-4)。
    ///
    /// 现任のownerが死亡し、sessionがlockedのまま残使用时だけ true。
    /// ownerが生きている間は二重lockを許さない (DoS・画面takeover防止)。
    pub(crate) fn recovery_available(&self) -> bool {
        self.phase == LockPhase::Locked && self.owner_dead
    }

    /// 現在のlock要求世代。lock frameのpresent tagへ持たせる。
    pub(crate) fn lock_epoch(&self) -> Option<u64> {
        self.active().then_some(self.epoch)
    }

    /// 出力の現在framePRESENT tagを作る。
    ///
    /// pending中はopaque black frame、locked後は対象outputのlock surface
    /// content世代を一緒に記録する。surfaceがないlocked frameはblack
    /// fallbackとして扱い、surface frame callbackの完了には数えない。
    pub(crate) fn present_tag(&self, output: &Output) -> Option<PresentTag> {
        let lock_epoch = self.lock_epoch()?;
        let entry = self.outputs.get(output)?;
        let content_epoch = if self.phase == LockPhase::Locked {
            entry
                .surface
                .as_ref()
                .filter(|surface| surface.alive())
                .filter(|surface| lock_surface_has_buffer(surface.wl_surface()))
                .map(|_| entry.content_epoch)
        } else {
            None
        };
        Some(PresentTag {
            lock_epoch,
            presentation_epoch: entry.presentation_epoch,
            content_epoch,
        })
    }

    fn begin(&mut self, locker: SessionLocker) {
        self.phase = LockPhase::Pending;
        self.locked = false;
        self.lock_resource = Some(locker.ext_session_lock().clone());
        self.locker = Some(locker);
        self.epoch = self.epoch.wrapping_add(1);
        self.owner = LockOwner::Primary;
        self.owner_dead = false;
        // clientがlock surfaceを即時作成する猶予。ただしblack fallbackでも
        // protocol上はlock frameをpresentできるため、期限後はfallbackを許可する。
        self.surface_deadline = Some(Instant::now() + Duration::from_secs(2));
        self.outputs.clear();
        self.presented.clear();
        self.content_presented.clear();
        self.surface_ownership = SurfaceTreeOwnership::default();
        self.committed_surfaces.clear();
    }

    /// 死亡したownerをrecovery clientへ引き継ぐ (D-4)。
    ///
    /// sessionは既にlockedなので `locked` はtrueのまま維持する。通常contentは
    /// 引き続き黒で隠し、入力隔離も維持する (saved_inputは元のlock時の値を
    /// 保持し、最終unlockで元のfocusへ戻す)。引き継ぎ世代は単調に増える。
    fn begin_recovery(&mut self, locker: SessionLocker) {
        self.reset_for_recovery();
        self.lock_resource = Some(locker.ext_session_lock().clone());
        self.locker = Some(locker);
    }

    /// recovery引き継ぎ用の状態リセット (owner/registry/epoch)。
    fn reset_for_recovery(&mut self) {
        self.phase = LockPhase::RecoveryPending;
        self.locked = true;
        self.epoch = self.epoch.wrapping_add(1);
        self.owner = LockOwner::Recovery;
        self.owner_generation = self.owner_generation.wrapping_add(1);
        self.owner_dead = false;
        self.surface_deadline = Some(Instant::now() + Duration::from_secs(2));
        // 死亡したownerのlock surface registryは破棄する。recovery clientは
        // 同じoutputへ自分のlock surfaceを作り直す (duplicate_output回避)。
        self.outputs.clear();
        self.presented.clear();
        self.content_presented.clear();
        self.surface_ownership = SurfaceTreeOwnership::default();
        self.committed_surfaces.clear();
    }

    fn reset_idle(&mut self) {
        self.phase = LockPhase::Idle;
        self.locked = false;
        self.locker = None;
        self.lock_resource = None;
        self.epoch = self.epoch.wrapping_add(1);
        self.owner = LockOwner::Primary;
        self.owner_dead = false;
        self.surface_deadline = None;
        self.outputs.clear();
        self.presented.clear();
        self.content_presented.clear();
        self.surface_ownership = SurfaceTreeOwnership::default();
    }
}

/// lock surfaceへconfigureを送る。
fn send_lock_surface_configure(
    resource: &ExtSessionLockSurfaceV1,
    configures: &Arc<Mutex<LockSurfaceConfigureState>>,
    size: Size<u32, Logical>,
) -> u32 {
    let serial: u32 = SERIAL_COUNTER.next_serial().into();
    resource.configure(serial, size.w, size.h);
    configures
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .send(LockSurfaceConfigure { serial, size });
    serial
}

/// lock surfaceのbuffer assignment状態。
#[derive(Debug, Clone, PartialEq, Eq)]
enum LockBuffer<T> {
    /// clientがnull bufferをattachした。
    Removed,
    /// 新しいbufferをattachした。
    Present(T),
}

/// effective bufferの判定で返すprotocol error。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockBufferError {
    NullBuffer,
}

/// lock surfaceに描画可能なcommitted bufferがあるか。
///
/// SurfaceAttributesのcurrent assignmentはrenderer import時にconsumeされる
/// ため、import済みのRendererSurfaceStateも確認する。生存surfaceでもbufferを
/// 持たないものはopaque black fallbackであり、content frameではない。
fn lock_surface_has_buffer(surface: &WlSurface) -> bool {
    compositor::with_states(surface, |states| {
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let current_buffer = matches!(
            attributes.current().buffer,
            Some(BufferAssignment::NewBuffer(_))
        );
        let renderer_buffer = states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .and_then(|data| data.lock().ok())
            .and_then(|data| data.buffer().map(|buffer| (**buffer).clone()))
            .is_some();
        current_buffer || renderer_buffer
    })
}

/// lock surface候補へ渡されたsurfaceがbufferをattach済みか。
///
/// `get_lock_surface`は、commit済みだけでなくbufferをattach済みのsurfaceも
///拒否する。pending/current assignmentと、renderer import後のbufferをすべて
///確認する。
fn lock_surface_has_attached_buffer(surface: &WlSurface) -> bool {
    compositor::with_states(surface, |states| {
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let pending_buffer = matches!(
            attributes.pending().buffer,
            Some(BufferAssignment::NewBuffer(_))
        );
        let current_buffer = matches!(
            attributes.current().buffer,
            Some(BufferAssignment::NewBuffer(_))
        );
        let renderer_buffer = states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .and_then(|data| data.lock().ok())
            .and_then(|data| data.buffer().map(|buffer| (**buffer).clone()))
            .is_some();
        pending_buffer || current_buffer || renderer_buffer
    })
}

/// pendingに新しいbufferがないcommitでもcurrent bufferを使う。
///
/// currentも存在しない場合はnull buffer commitとして扱う。戻り値は
/// commit寸法の検証とunit testから共通利用する。
fn effective_lock_buffer<T>(
    pending: Option<LockBuffer<T>>,
    current: Option<LockBuffer<T>>,
) -> Result<T, LockBufferError> {
    match pending {
        Some(LockBuffer::Removed) => Err(LockBufferError::NullBuffer),
        Some(LockBuffer::Present(buffer)) => Ok(buffer),
        None => match current {
            Some(LockBuffer::Removed) | None => Err(LockBufferError::NullBuffer),
            Some(LockBuffer::Present(buffer)) => Ok(buffer),
        },
    }
}

/// viewportの有効寸法とbuffer fallbackから、lock surfaceの寸法を求める。
///
/// `wp_viewport`でsourceだけを設定した場合、surfaceの有効寸法はdestination
/// ではなくsource rectangleのサイズになる。寸法 informationが全くない場合
/// だけbufferのlogical sizeへfallbackする。
fn effective_lock_surface_size(
    viewport_size: Option<Size<i32, Logical>>,
    buffer_size: Option<Size<i32, Logical>>,
) -> Option<Size<u32, Logical>> {
    let size = viewport_size.or(buffer_size)?;
    if size.w < 0 || size.h < 0 {
        return None;
    }
    Some(Size::from((size.w as u32, size.h as u32)))
}

/// lock surfaceのcommit寸法を検証する。
///
/// ext-session-lockは最初のack前にcommit forbidden、ackしたconfigureと
/// 異なる寸法/null bufferをprotocol errorにする。
fn validate_lock_surface_commit(state: &mut MistyState, surface: &WlSurface) {
    let Some((resource, expected)) = state.session_lock.outputs.values().find_map(|entry| {
        let lock_surface = entry.surface.as_ref()?;
        (lock_surface.wl_surface() == surface).then(|| {
            let expected = lock_surface
                .configures
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .last_acked
                .map(|configure| configure.size);
            (lock_surface.resource.clone(), expected)
        })
    }) else {
        return;
    };

    let Some(expected) = expected else {
        resource.post_error(
            lock_surface_v1::Error::CommitBeforeFirstAck,
            "lock surface committed before the first configure was acknowledged",
        );
        return;
    };

    let mut error = None;
    compositor::with_states(surface, |states| {
        let mut guard = states.cached_state.get::<SurfaceAttributes>();
        let pending_scale = guard.pending().buffer_scale;
        let pending_transform = guard.pending().buffer_transform;
        let pending_buffer = match guard.pending().buffer.as_ref() {
            Some(BufferAssignment::Removed) => Some(LockBuffer::Removed),
            Some(BufferAssignment::NewBuffer(buffer)) => Some(LockBuffer::Present(buffer.clone())),
            None => None,
        };
        // pendingに新しいbufferがないcommitでも、rendererが保持するcurrent
        // bufferは有効なeffective contentとして残る。SurfaceAttributesの
        // current assignmentはrenderer import時にconsumeされるため、ここでは
        // RendererSurfaceStateから実bufferを取得する。
        let current_buffer = states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .and_then(|data| data.lock().ok())
            .and_then(|data| data.buffer().map(|buffer| (**buffer).clone()))
            .map(LockBuffer::Present);
        let buffer = match effective_lock_buffer(pending_buffer, current_buffer) {
            Ok(buffer) => buffer,
            Err(LockBufferError::NullBuffer) => {
                error = Some(lock_surface_v1::Error::NullBuffer);
                return;
            }
        };

        // wp_viewportのsource-only cropも有効寸法を持つ。destinationだけを
        // 見てbuffer sizeへfallbackすると、source-onlyのlock surfaceを誤って
        // dimensions_mismatchに，或者は不一致を漏らしてしまう。
        let viewport_size = {
            let mut guard = states.cached_state.get::<ViewportCachedState>();
            guard.pending().size()
        };
        let buffer_size = buffer_dimensions(&buffer).map(|buffer_size| {
            let scale = pending_scale;
            let transform = pending_transform.into();
            buffer_size.to_logical(scale, transform)
        });
        let Some(surface_size) = effective_lock_surface_size(viewport_size, buffer_size) else {
            error = Some(lock_surface_v1::Error::DimensionsMismatch);
            return;
        };
        if surface_size != expected {
            error = Some(lock_surface_v1::Error::DimensionsMismatch);
        }
    });

    if let Some(error) = error {
        let message = match error {
            lock_surface_v1::Error::NullBuffer => "lock surface committed a null buffer",
            lock_surface_v1::Error::DimensionsMismatch => {
                "lock surface dimensions do not match the acknowledged configure"
            }
            _ => "invalid lock surface commit",
        };
        resource.post_error(error, message);
    }
}

/// `ext_session_lock_surface_v1.ack_configure` を処理する。
///
/// configure/ack履歴はsurface resource単位に保持する。parent lockが
/// finished/unlock。就算active registryから消えても、clientが実際に受信した
/// configure serialは有効にackできる。
fn acknowledge_lock_surface(
    resource: &ExtSessionLockSurfaceV1,
    configures: &Arc<Mutex<LockSurfaceConfigureState>>,
    serial: u32,
) {
    let acknowledged = configures
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .acknowledge(serial);
    if !acknowledged {
        resource.post_error(
            lock_surface_v1::Error::InvalidSerial,
            format!("unknown or already consumed configure serial: {serial}"),
        );
    }
}

/// 既存subsurface treeをlock root/outputへ登録する。
fn register_existing_lock_descendants(state: &mut MistyState, parent: &WlSurface) {
    for child in compositor::get_children(parent) {
        state
            .session_lock
            .surface_ownership
            .attach_child(parent.clone(), child.clone());
        register_existing_lock_descendants(state, &child);
    }
}

/// lock surface rootと、作成済みsubsurface treeの所属を登録する。
fn register_lock_surface_tree(state: &mut MistyState, root: &WlSurface, output: &Output) {
    state
        .session_lock
        .surface_ownership
        .insert_root(root.clone(), output.clone());
    register_existing_lock_descendants(state, root);
}

/// 新規subsurfaceがlock treeへ追加された時の所属登録。
///
/// Smithayの`new_subsurface` callbackはparent link設定後に呼ばれるため、
/// 親surfaceの所属からroot/outputを引き継げる。
pub(crate) fn on_subsurface_created(
    state: &mut MistyState,
    surface: &WlSurface,
    parent: &WlSurface,
) {
    if state.session_lock.surface_ownership.owner(parent).is_some() {
        state
            .session_lock
            .surface_ownership
            .attach_child(parent.clone(), surface.clone());
    }
}

/// `ext_session_lock_v1.get_lock_surface` を処理する。
fn create_lock_surface(
    state: &mut MistyState,
    lock: &ExtSessionLockV1,
    id: smithay::reexports::wayland_server::New<ExtSessionLockSurfaceV1>,
    surface: WlSurface,
    output: WlOutput,
    data_init: &mut DataInit<'_, MistyState>,
) {
    const LOCK_SURFACE_ROLE: &str = "ext_session_lock_surface_v1";

    if !is_active_lock(state, lock)
        || !matches!(
            state.session_lock.phase,
            LockPhase::Pending | LockPhase::RecoveryPending | LockPhase::Locked
        )
    {
        // `finished`を受け取ivistのdenied objectは、active sessionへ
        // surfaceを追加してはならない。new_idだけ初期化してrequestを無視する。
        let configures = Arc::new(Mutex::new(LockSurfaceConfigureState::default()));
        let resource = data_init.init(
            id,
            LockSurfaceUserData {
                surface: surface.clone(),
                lock: lock.clone(),
                configures: configures.clone(),
            },
        );
        // ext_session_lock_surface_v1のbind時には最初のconfigureが必須。
        // denied objectはactive sessionへ追加しないが、interface生成自体は
        // 完了させ、clientが destructorで片付けるまで生存させる。denied path
        // でも通知したserialはack可能として記録する。
        send_lock_surface_configure(&resource, &configures, Size::from((0, 0)));
        tracing::warn!("session lock surface requested for an inactive session lock");
        return;
    }

    let Some(output) = Output::from_resource(&output) else {
        // unknown outputでも、生成されたinterfaceには最初のconfigureを
        // 送る。output的客户が使うsurfaceはactive sessionへ追加しない。
        let configures = Arc::new(Mutex::new(LockSurfaceConfigureState::default()));
        let resource = data_init.init(
            id,
            LockSurfaceUserData {
                surface: surface.clone(),
                lock: lock.clone(),
                configures: configures.clone(),
            },
        );
        send_lock_surface_configure(&resource, &configures, Size::from((0, 0)));
        tracing::warn!("session lock surface has unknown output");
        return;
    };
    // 同じroleをもう一度give_roleしてもSmithayは成功するため、既存roleを
    // 明示的に拒否する。lock-surface resourceだけをdestroyしてunderlying
    // wl_surfaceを残すclientが、別outputへ同じsurfaceを再利用することを防ぐ。
    if compositor::get_role(&surface).is_some()
        || compositor::give_role(&surface, LOCK_SURFACE_ROLE).is_err()
    {
        data_init.init(
            id,
            LockSurfaceUserData {
                surface: surface.clone(),
                lock: lock.clone(),
                configures: Arc::new(Mutex::new(LockSurfaceConfigureState::default())),
            },
        );
        lock.post_error(lock_v1::Error::Role, "lock surface already has a role");
        return;
    }
    if state
        .session_lock
        .outputs
        .get(&output)
        .is_some_and(|entry| entry.assigned)
    {
        data_init.init(
            id,
            LockSurfaceUserData {
                surface: surface.clone(),
                lock: lock.clone(),
                configures: Arc::new(Mutex::new(LockSurfaceConfigureState::default())),
            },
        );
        lock.post_error(
            lock_v1::Error::DuplicateOutput,
            "output already has a session lock surface",
        );
        return;
    }

    let has_buffer = lock_surface_has_attached_buffer(&surface);
    let was_committed = state.session_lock.committed_surfaces.contains(&surface);
    if lock_surface_is_constructed(was_committed, has_buffer) {
        data_init.init(
            id,
            LockSurfaceUserData {
                surface: surface.clone(),
                lock: lock.clone(),
                configures: Arc::new(Mutex::new(LockSurfaceConfigureState::default())),
            },
        );
        lock.post_error(
            lock_v1::Error::AlreadyConstructed,
            "lock surface already has a buffer attached or was committed",
        );
        return;
    }

    // modeが未有でもinterface生成時にconfigureは送る。modeが出現した
    // 後に`refresh_outputs`が実寸のconfigureへ更新する。
    let size = lock_surface_size(&output).unwrap_or(Size::from((0, 0)));
    let configures = Arc::new(Mutex::new(LockSurfaceConfigureState::default()));
    let resource = data_init.init(
        id,
        LockSurfaceUserData {
            surface: surface.clone(),
            lock: lock.clone(),
            configures: configures.clone(),
        },
    );
    let lock_surface = MistyLockSurface {
        resource: resource.clone(),
        surface: surface.clone(),
        configures: configures.clone(),
    };
    send_lock_surface_configure(&resource, &configures, size);
    let entry = OutputLockState {
        assigned: true,
        surface: Some(lock_surface),
        desired_size: Some(size),
        ..OutputLockState::default()
    };
    state.session_lock.outputs.insert(output.clone(), entry);
    register_lock_surface_tree(state, &surface, &output);

    compositor::add_pre_commit_hook::<MistyState, _>(&surface, |state, _, surface| {
        validate_lock_surface_commit(state, surface);
    });

    let keyboard_focus = state
        .seat
        .get_keyboard()
        .and_then(|keyboard| keyboard.current_focus());
    if keyboard_focus
        .as_ref()
        .is_none_or(|focus| !is_lock_surface(state, Some(focus)))
    {
        crate::set_keyboard_focus_only(state, Some(surface.clone()));
    }
    state.redraw_dirty = true;
}

impl Dispatch<ExtSessionLockV1, SessionLockState> for MistyState {
    fn request(
        state: &mut Self,
        _client: &Client,
        lock: &ExtSessionLockV1,
        request: lock_v1::Request,
        _data: &SessionLockState,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            lock_v1::Request::GetLockSurface {
                id,
                surface,
                output,
            } => {
                create_lock_surface(state, lock, id, surface, output, data_init);
            }
            lock_v1::Request::UnlockAndDestroy => {
                // denied済みの別objectは`locked` eventを受け取っていないため
                // invalid_unlock。active objectのunlockも一切許可しない。
                if !is_active_lock(state, lock) || state.session_lock.phase != LockPhase::Locked {
                    lock.post_error(
                        lock_v1::Error::InvalidUnlock,
                        "unlock requested before the locked event was sent",
                    );
                    return;
                }
                // lock surface objectsはclientが所有し、request後もvalid。
                // compositorは利用を止め、clientが後でdestroyする。
                SessionLockHandler::unlock(state);
            }
            lock_v1::Request::Destroy => {
                if !is_active_lock(state, lock) {
                    // 別active lockに対して`finished`を受けたdenied objectの
                    // destructorは、そのactive lockをabortしてはならない。
                    return;
                }
                if state.session_lock.phase == LockPhase::Locked {
                    lock.post_error(
                        lock_v1::Error::InvalidDestroy,
                        "cannot destroy a session lock after the locked event",
                    );
                    return;
                }
                match state.session_lock.phase {
                    LockPhase::Pending => abort_pending(state),
                    LockPhase::RecoveryPending => abort_recovery(state),
                    LockPhase::Locked | LockPhase::Idle => {}
                }
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        resource: &ExtSessionLockV1,
        _data: &SessionLockState,
    ) {
        // denied objectのdisconnectはactive sessionをabort/finishさせない。
        if !is_active_lock(state, resource) {
            return;
        }
        match state.session_lock.phase {
            LockPhase::Pending => {
                abort_pending(state);
                tracing::warn!("session lock client disconnected while pending; request aborted");
            }
            LockPhase::RecoveryPending => {
                abort_recovery(state);
                tracing::warn!(
                    "session lock recovery client disconnected; session remains locked with black fallback"
                );
            }
            LockPhase::Locked => {
                state.session_lock.lock_resource = None;
                state.session_lock.locker = None;
                // 现任ownerの死亡を記録する。次のrecovery clientが
                // unlock責任を引き継げる状態になる (D-4)。
                state.session_lock.owner_dead = true;
                state.redraw_dirty = true;
                tracing::warn!(
                    "session lock client disconnected while locked; session remains locked with black fallback"
                );
            }
            LockPhase::Idle => {}
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, LockSurfaceUserData> for MistyState {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ExtSessionLockSurfaceV1,
        request: lock_surface_v1::Request,
        data: &LockSurfaceUserData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            lock_surface_v1::Request::AckConfigure { serial } => {
                acknowledge_lock_surface(resource, &data.configures, serial);
            }
            lock_surface_v1::Request::Destroy if is_active_lock(state, &data.lock) => {
                // request処理中にfallbackへ移し、destroyed callbackでも冪等に処理する。
                on_lock_surface_resource_destroyed(state, &data.surface);
                tracing::warn!("session lock surface resource destroyed; using opaque fallback");
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        _resource: &ExtSessionLockSurfaceV1,
        data: &LockSurfaceUserData,
    ) {
        if is_active_lock(state, &data.lock) {
            on_lock_surface_resource_destroyed(state, &data.surface);
        }
    }
}

/// 現在のlock surface某一出力のsurfaceを返す。
pub(crate) fn surface_for_output<'a>(
    state: &'a MistyState,
    output: &Output,
) -> Option<&'a MistyLockSurface> {
    state
        .session_lock
        .outputs
        .get(output)
        .and_then(|entry| entry.surface.as_ref())
        .filter(|surface| surface.alive())
}

/// solid-color fallbackを使う出力数。
pub(crate) fn fallback_output_count(state: &MistyState) -> usize {
    if !state.session_lock.locked {
        return 0;
    }
    state
        .space
        .outputs()
        .filter(|output| surface_for_output(state, output).is_none())
        .count()
}

/// 指定surfaceが現在のlock surfaceか。
pub(crate) fn is_lock_surface(
    state: &MistyState,
    surface: Option<&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
) -> bool {
    let Some(surface) = surface else {
        return false;
    };
    state.session_lock.outputs.values().any(|entry| {
        entry
            .surface
            .as_ref()
            .is_some_and(|lock_surface| lock_surface.wl_surface() == surface)
    })
}

/// 出力のlock surfaceへ渡す論理サイズを計算する。
///
/// modeの物理pxをscaleでlogical化し、90度系のtransformならw/hを交換する。
fn lock_surface_size(output: &Output) -> Option<Size<u32, Logical>> {
    let mode = output.current_mode()?;
    let scale = Scale::from(crate::outputs::scale(output));
    // Space::output_geometry()と同じくtransform後の物理modeをlogicalizeし、
    // 端数を切り上げする。floorだとfractional scaleで1pxの未描画帯が残る。
    let logical = output
        .current_transform()
        .transform_size(mode.size)
        .to_f64()
        .to_logical(scale);
    Some(Size::from((
        u32::try_from(logical.w.ceil().max(1.0) as u64).unwrap_or(u32::MAX),
        u32::try_from(logical.h.ceil().max(1.0) as u64).unwrap_or(u32::MAX),
    )))
}

/// locked frameの前提となる出力設定を取得する。
fn lock_output_config(output: &Output) -> Option<LockOutputConfig> {
    Some(LockOutputConfig {
        mode_size: output.current_mode()?.size,
        transform: output.current_transform(),
        scale: crate::outputs::scale(output),
    })
}

/// lock前のkeyboard/pointer/selection/cursor状態を保存する。
fn save_input_state(state: &MistyState) -> SavedInputState {
    let keyboard_focus = state
        .seat
        .get_keyboard()
        .and_then(|keyboard| keyboard.current_focus());
    let selection_client = keyboard_focus
        .as_ref()
        .and_then(|surface| state.display_handle.get_client(surface.id()).ok());
    SavedInputState {
        keyboard_focus,
        selection_client,
        cursor_status: state.cursor_status.clone(),
    }
}

/// pending/locked中のkeyboard focusをlock surfaceへ閉じ込める。
fn isolate_input(state: &mut MistyState) {
    let now = state.clock.now().as_millis();
    if let Some(keyboard) = state.seat.get_keyboard() {
        keyboard.unset_grab(state);
    }
    let pointer = state.pointer.clone();
    pointer.unset_grab(state, smithay::utils::SERIAL_COUNTER.next_serial(), now);
    if let Some(touch) = state.seat.get_touch() {
        touch.cancel(state);
        touch.unset_grab(state);
    }

    crate::set_keyboard_focus_only(state, None);
    // pointer focusはnormal clientのままにしない。lock surfaceが存在する出力
    // なら次のmotionでそこへ移るが、buttonが先に来た場合に漏れないよう今解除する。
    let pointer = state.pointer.clone();
    pointer.motion(
        state,
        None,
        &smithay::input::pointer::MotionEvent {
            location: state.pointer_pos,
            serial: smithay::utils::SERIAL_COUNTER.next_serial(),
            time: now,
        },
    );
    pointer.frame(state);
    // pointer focusを结束时、Smithayのleave処理で旧constraintを解除する。
    crate::pointer::reconcile_constraints(state);

    crate::set_data_device_focus(&state.display_handle, &state.seat, None);
    smithay::wayland::selection::primary_selection::set_primary_focus(
        &state.display_handle,
        &state.seat,
        None,
    );

    state.drag = None;
    state.resize = None;
    state.held_hotkey = None;
    state.absolute_history.clear();
    state.cursor_status = CursorImageStatus::Hidden;
    state.redraw_dirty = true;
}

/// lockを解除して通常の入力・表示状態へ戻す。
fn restore_input(state: &mut MistyState, saved: SavedInputState) {
    // phaseをIdleへ戻してから通常のfocus helperを使う。
    state.session_lock.phase = LockPhase::Idle;
    state.session_lock.locked = false;

    if let Some(surface) = saved
        .keyboard_focus
        .as_ref()
        .filter(|surface| surface.alive())
    {
        crate::set_keyboard_focus(state, Some(surface.clone()));
    } else {
        crate::set_keyboard_focus(state, None);
    }

    crate::set_data_device_focus(
        &state.display_handle,
        &state.seat,
        saved.selection_client.clone(),
    );
    smithay::wayland::selection::primary_selection::set_primary_focus(
        &state.display_handle,
        &state.seat,
        saved.selection_client,
    );

    let pointer = state.pointer.clone();
    let now = state.clock.now().as_millis();
    // lock中にpointerが動いているため、旧focus surfaceを 그대로戻すと
    // 現在の位置と無関係な面へfocusする。unlock後は現在位置で再hit-testする。
    let target = crate::pointer::pointer_target(state, state.pointer_pos);
    let focus = target
        .as_ref()
        .map(|target| (target.surface.clone(), target.origin));
    let motion_location = target
        .as_ref()
        .map(|target| target.location)
        .unwrap_or(state.pointer_pos);
    pointer.motion(
        state,
        focus,
        &smithay::input::pointer::MotionEvent {
            location: motion_location,
            serial: smithay::utils::SERIAL_COUNTER.next_serial(),
            time: now,
        },
    );
    pointer.frame(state);
    crate::pointer::reconcile_constraints(state);
    if let Some(focused) = state.pointer.current_focus() {
        let pos = state.pointer_pos;
        crate::pointer::activate_constraint_if_ready(state, &focused, pos);
    }

    state.cursor_status = saved.cursor_status;
    state.absolute_history.clear();
    state.redraw_dirty = true;
}

/// pending lockを破棄して通常状態へ戻す。
fn abort_pending(state: &mut MistyState) {
    if state.session_lock.phase != LockPhase::Pending {
        return;
    }
    let saved = state.session_lock.saved_input.take();
    state.session_lock.reset_idle();
    if let Some(saved) = saved {
        restore_input(state, saved);
    }
    tracing::info!("session lock request aborted");
}

/// recovery引き継ぎ要求を破棄する (D-4)。
///
/// 引き継ぎに失敗しても **sessionはlockedのまま** 維持する。protocol上、
/// clientが死亡したsessionをcompositorが勝手にunlockしてはならないため、
/// 通常contentの復帰・入力focusの復元は行わない。black fallbackのまま
/// 次のrecovery clientが引き継げる状態へ戻す。
fn abort_recovery(state: &mut MistyState) {
    if state.session_lock.phase != LockPhase::RecoveryPending {
        return;
    }
    // SessionLockerをdropするとrecovery clientへ`finished` eventが送られる。
    state.session_lock.locker = None;
    state.session_lock.lock_resource = None;
    state.session_lock.phase = LockPhase::Locked;
    state.session_lock.locked = true;
    state.session_lock.owner = LockOwner::Primary;
    state.session_lock.owner_dead = true;
    state.session_lock.surface_deadline = None;
    state.session_lock.outputs.clear();
    state.session_lock.presented.clear();
    state.session_lock.content_presented.clear();
    state.session_lock.surface_ownership = SurfaceTreeOwnership::default();
    state.session_lock.committed_surfaces.clear();
    state.redraw_dirty = true;
    tracing::warn!("session lock recovery request aborted; session remains locked");
}

/// lock clientの切断を検出する。
///
/// `ext_session_lock_v1` はclientが切断するとserver resourceも死滅する。
/// pendingならrequestを破棄する。lockedならprotocol仕様によりunlockしてはならず、
/// 死んだlock surfaceを落としたopaque black fallbackでsessionをlockedのまま
/// 維持する。
pub(crate) fn check_client_alive(state: &mut MistyState) {
    if !state.session_lock.active() {
        return;
    }
    let Some(resource) = state.session_lock.lock_resource.as_ref() else {
        return;
    };
    if resource.is_alive() {
        return;
    }

    let action = client_disconnect_action(state.session_lock.phase);
    state.session_lock.lock_resource = None;
    state.session_lock.locker = None;
    match action {
        ClientDisconnectAction::AbortPending => {
            abort_pending(state);
            tracing::warn!("session lock client disconnected while pending; request aborted");
        }
        ClientDisconnectAction::AbortRecovery => {
            abort_recovery(state);
            tracing::warn!(
                "session lock recovery client disconnected; session remains locked with black fallback"
            );
        }
        ClientDisconnectAction::KeepLocked => {
            // 切断済みlock surfaceは描画できず、render_surfacesは空を返すため
            // opaque black fallbackになる。通常入力focusもrestoreしない。
            // 现任ownerの死亡を記録し、recovery clientの引き継ぎを許可する (D-4)。
            state.session_lock.owner_dead = true;
            state.redraw_dirty = true;
            tracing::warn!(
                "session lock client disconnected while locked; session remains locked with black fallback"
            );
        }
    }
}

/// lock要求の判定結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockAdmission {
    /// 新しいlock要求 (通常lock)。
    Primary,
    /// 死亡したownerの引き継ぎ (recovery)。
    Recovery,
    /// 拒否 (`finished` を返す)。
    Denied,
}

/// `ext_session_lock_manager_v1.lock` をどう扱うか判定する (D-4)。
///
/// - activeでない場合は通常のlock。
/// - 现任ownerが死亡し、かつrecovery clientとして認可済みなら引き継ぎ。
/// - それ以外 (owner生存中の二重lock、認可されないclient) は拒否。
fn lock_admission(
    active: bool,
    recovery_available: bool,
    recovery_authorized: bool,
) -> LockAdmission {
    if !active {
        return LockAdmission::Primary;
    }
    if recovery_available && recovery_authorized {
        return LockAdmission::Recovery;
    }
    LockAdmission::Denied
}

/// recovery clientとして認可されているか (D-4)。
///
/// 引き継ぎは「画面を奪う」操作なので、lock global itself.allowlistとは別の
/// allowlist (`MISTY_SESSION_LOCK_RECOVERY_CLIENTS`) で認可する。
/// 未設定 (空リスト) なら誰も引き継げない (fail-closed)。
fn recovery_client_allowed(state: &MistyState, locker: &SessionLocker) -> bool {
    let allowed = &state.session_lock_recovery_clients;
    if allowed.is_empty() {
        tracing::warn!("session lock recovery denied: no recovery client is allowlisted");
        return false;
    }
    let Some(client) = locker.client() else {
        tracing::warn!("session lock recovery denied: requesting client is unknown");
        return false;
    };
    let Ok(creds) = client.get_credentials(&state.display_handle) else {
        tracing::warn!("session lock recovery denied: client credentials are unavailable");
        return false;
    };
    if !crate::privileged::client_exe_allowed(creds.pid, allowed) {
        tracing::warn!(
            "session lock recovery denied: pid={} is not an allowlisted recovery client",
            creds.pid
        );
        return false;
    }
    true
}

impl SessionLockHandler for MistyState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.protocols.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // 2個目の要求はdropすると`finished`が返る。ただし现任ownerが死亡し
        // ている場合だけ、認可済みのrecovery clientがunlock責任を引き継げる
        // (D-4)。sessionはlockedのまま維持し、通常の二重lockは拒否する。
        let recovery_available = self.session_lock.recovery_available();
        let recovery_authorized =
            recovery_available && recovery_client_allowed(self, &confirmation);
        match lock_admission(
            self.session_lock.active(),
            recovery_available,
            recovery_authorized,
        ) {
            LockAdmission::Primary => {
                let saved = save_input_state(self);
                self.session_lock.begin(confirmation);
                self.session_lock.saved_input = Some(saved);
                isolate_input(self);
                tracing::info!("session lock pending");
            }
            LockAdmission::Recovery => {
                self.session_lock.begin_recovery(confirmation);
                // 死亡したownerのfocusが残っていれば外す。saved_inputは保持し、
                // 最終unlockで元のfocusへ戻す。
                isolate_input(self);
                tracing::info!("session lock recovery takeover accepted");
            }
            LockAdmission::Denied => {
                tracing::warn!("session lock request denied: already pending or locked");
                drop(confirmation);
            }
        }
    }

    fn unlock(&mut self) {
        tracing::info!("session unlocked");
        let saved = self.session_lock.saved_input.take();
        self.session_lock.reset_idle();
        if let Some(saved) = saved {
            restore_input(self, saved);
        } else {
            self.cursor_status = CursorImageStatus::default_named();
            self.redraw_dirty = true;
        }
    }

    fn new_surface(&mut self, _surface: LockSurface, _output: WlOutput) {
        // lock surface requestはMisty側のDispatchで処理する。このcallbackは
        // Smithayのlock request.dispatchを直接使う場合のみ呼ばれる。
        tracing::warn!("unexpected Smithay session lock surface callback");
    }
}

/// 出力の追加/削除とsize/transform変更をlock surfaceへ反映する。
pub(crate) fn refresh_outputs(state: &mut MistyState) {
    if !state.session_lock.active() {
        return;
    }
    let dead_surfaces: Vec<WlSurface> = state
        .session_lock
        .outputs
        .values()
        .filter_map(|entry| entry.surface.as_ref())
        .filter(|surface| !surface.wl_surface().alive())
        .map(|surface| surface.wl_surface().clone())
        .collect();
    for surface in dead_surfaces {
        on_surface_destroyed(state, &surface);
    }

    let current: Vec<Output> = state.space.outputs().cloned().collect();
    let removed_roots: Vec<WlSurface> = state
        .session_lock
        .outputs
        .iter()
        .filter(|(output, _)| !current.iter().any(|candidate| candidate == &**output))
        .filter_map(|(_, entry)| {
            entry
                .surface
                .as_ref()
                .map(|surface| surface.wl_surface().clone())
        })
        .collect();
    for root in removed_roots {
        state.session_lock.surface_ownership.remove_subtree(&root);
    }
    state
        .session_lock
        .outputs
        .retain(|output, _| current.iter().any(|candidate| candidate == output));
    state
        .session_lock
        .presented
        .retain(|output| current.iter().any(|candidate| candidate == output));
    state
        .session_lock
        .content_presented
        .retain(|output, _| current.iter().any(|candidate| candidate == output));

    let mut reconfigured = Vec::new();
    for output in current {
        let desired = lock_surface_size(&output);
        let config = lock_output_config(&output);
        let entry = state
            .session_lock
            .outputs
            .entry(output.clone())
            .or_default();
        let size_changed = entry.desired_size != desired;
        let config_changed = entry.output_config != config;
        if !size_changed && !config_changed {
            continue;
        }

        entry.desired_size = desired;
        entry.output_config = config;
        // 古い設定でqueueされたframeが新設定のlocked frameとして
        // 完了扱いされないよう、present世代をadvanceする。
        entry.presentation_epoch = entry.presentation_epoch.wrapping_add(1);
        entry.content_epoch = entry.content_epoch.wrapping_add(1);
        if size_changed {
            if let (Some(size), Some(lock_surface)) = (desired, entry.surface.as_ref()) {
                send_lock_surface_configure(&lock_surface.resource, &lock_surface.configures, size);
            }
        }
        reconfigured.push(output);
        state.redraw_dirty = true;
    }

    for output in reconfigured {
        state.session_lock.presented.remove(&output);
        state.session_lock.content_presented.remove(&output);
    }
}

/// underlying wl_surfaceが破棄された時のcleanupとfallback処理。
///
/// commit/attach履歴はsurfaceがdestroyされるまで保持する。lock-surface
/// protocol resourceだけのdestroyでは履歴を消さない。
pub(crate) fn on_surface_destroyed(state: &mut MistyState, surface: &WlSurface) {
    state.session_lock.committed_surfaces.remove(surface);
    if !state.session_lock.active() {
        return;
    }

    let owner = state.session_lock.surface_ownership.owner(surface).cloned();
    if let Some(owner) = owner {
        if owner.root == *surface {
            // root破棄はsurfaceごと無効なのでopaque black fallbackへ移す。
            on_lock_surface_resource_destroyed(state, surface);
            return;
        }

        // descendant破棄時はroot surfaceは残る。Smithayはcallback前にparent
        // linkを解除するため、保持した所属情報からdescendant treeを削除する。
        let Some((owner, _)) = state.session_lock.surface_ownership.remove_subtree(surface) else {
            return;
        };
        if let Some(entry) = state.session_lock.outputs.get_mut(&owner.output) {
            entry.content_epoch = entry.content_epoch.wrapping_add(1);
        }
        state.session_lock.content_presented.remove(&owner.output);
        state.redraw_dirty = true;
        tracing::warn!("session lock surface descendant destroyed; refreshing lock content");
        return;
    }

    // ownership記録が失われた場合でもroot outputはfallbackさせる。
    on_lock_surface_resource_destroyed(state, surface);
}

/// lock surface protocol resource、またはunderlying wl_surfaceが破棄された時の
/// fallback処理。
///
/// affected出力のpresent記録を無効化し、opaque black fallbackをもう一度
/// presentさせる。protocol resource単独のdestroyもserver callbackから通知される。
pub(crate) fn on_lock_surface_resource_destroyed(state: &mut MistyState, surface: &WlSurface) {
    if !state.session_lock.active() {
        return;
    }
    let affected: Vec<Output> = state
        .session_lock
        .outputs
        .iter_mut()
        .filter_map(|(output, entry)| {
            let matches = entry
                .surface
                .as_ref()
                .is_some_and(|lock_surface| lock_surface.wl_surface() == surface);
            if matches {
                entry.surface = None;
                entry.content_epoch = entry.content_epoch.wrapping_add(1);
            }
            matches.then_some(output.clone())
        })
        .collect();
    state.session_lock.surface_ownership.remove_subtree(surface);
    if affected.is_empty() {
        return;
    }
    for output in affected {
        state.session_lock.presented.remove(&output);
        state.session_lock.content_presented.remove(&output);
    }
    if state
        .seat
        .get_keyboard()
        .and_then(|keyboard| keyboard.current_focus())
        .as_ref()
        == Some(surface)
    {
        crate::set_keyboard_focus_only(state, None);
    }
    state.redraw_dirty = true;
    tracing::warn!("session lock surface destroyed; using opaque fallback");
}

/// lock surface treeのcommitを反映する。
pub(crate) fn on_commit(state: &mut MistyState, surface: &WlSurface) {
    // ext-session-lockは「bufferをattach済み、またはcommit済み」のsurfaceを
    // get_lock_surfaceへ渡してはならない。commit履歴はlock開始前から追う。
    state
        .session_lock
        .committed_surfaces
        .insert(surface.clone());
    if !state.session_lock.active() {
        return;
    }
    let Some(owner) = state.session_lock.surface_ownership.owner(surface).cloned() else {
        return;
    };
    if let Some(entry) = state.session_lock.outputs.get_mut(&owner.output) {
        entry.content_epoch = entry.content_epoch.wrapping_add(1);
    }
    // 新しいcontent世代がpresentされるまで、古い世代のframe callbackを
    // 完了扱いにしない。rootだけでなくsubsurface commitも対象になる。
    state.session_lock.content_presented.remove(&owner.output);
    state.redraw_dirty = true;
}

/// 某出力のlock frameがpresentされたことを記録する。
pub(crate) fn record_presented(state: &mut MistyState, output: &Output, tag: PresentTag) {
    if state.session_lock.epoch != tag.lock_epoch {
        return;
    }
    let Some(entry) = state.session_lock.outputs.get(output) else {
        return;
    };
    if !presentation_epoch_matches(tag.presentation_epoch, entry.presentation_epoch) {
        // mode/scale/transform変更前にqueueされた古いframeは、新設定の
        // locked frameとして完了扱いしない。
        return;
    }
    match state.session_lock.phase {
        LockPhase::Pending | LockPhase::RecoveryPending => {
            // pending frameはopaque black content。lock surface frameを
            // black frameとして誤認しない。recovery引き継ぎ中も、引き継ぎ
            // clientへ`locked` eventを送るまではblack frameだけを数える。
            if tag.content_epoch.is_none() {
                state.session_lock.presented.insert(output.clone());
            }
        }
        LockPhase::Locked => {
            // queued後に新しいcommit/configureが進んだ場合、古い
            // content frameは最新contentのpresentとして扱わない。
            let current_epoch = entry
                .surface
                .as_ref()
                .filter(|surface| surface.alive())
                .filter(|surface| lock_surface_has_buffer(surface.wl_surface()))
                .map(|_| entry.content_epoch);
            if content_epoch_matches(tag.content_epoch, current_epoch) {
                if let Some(epoch) = tag.content_epoch {
                    state
                        .session_lock
                        .content_presented
                        .insert(output.clone(), epoch);
                }
            }
        }
        LockPhase::Idle => {}
    }
}

/// 全出力のopaque black frameがpresent済みなら`locked` eventを送信する。
///
/// lock surfaceはclient駆動だが、compositorのblack fallback自体も
/// protocol上安全なlocked frameである。surfaceがない/準備が遅いoutputは
/// そのままblack fallbackとして扱い、全出力がblack frameをpresentした時点で
/// 確定する。期限までに1出力でもpresentできなければ、安全性を保証できない
/// ためrequestを`finished`で終端する。
pub(crate) fn maybe_confirm_lock(state: &mut MistyState) {
    if !matches!(
        state.session_lock.phase,
        LockPhase::Pending | LockPhase::RecoveryPending
    ) {
        return;
    }
    let recovery = state.session_lock.phase == LockPhase::RecoveryPending;
    let locker_alive = state
        .session_lock
        .locker
        .as_ref()
        .is_some_and(|locker| locker.ext_session_lock().is_alive());
    if !locker_alive {
        if recovery {
            abort_recovery(state);
        } else {
            abort_pending(state);
        }
        return;
    }

    let outputs: Vec<Output> = state.space.outputs().cloned().collect();
    if outputs.is_empty() {
        if recovery {
            abort_recovery(state);
        } else {
            abort_pending(state);
        }
        tracing::warn!("session lock request denied: no outputs are present");
        return;
    }
    let all_presented = outputs
        .iter()
        .all(|output| state.session_lock.presented.contains(output));
    let deadline_elapsed = state
        .session_lock
        .surface_deadline
        .is_none_or(|deadline| Instant::now() >= deadline);
    match pending_lock_decision(all_presented, deadline_elapsed) {
        PendingLockDecision::Confirm => {
            if let Some(locker) = state.session_lock.locker.take() {
                state.session_lock.phase = LockPhase::Locked;
                state.session_lock.locked = true;
                state.session_lock.surface_deadline = None;
                state.session_lock.content_presented.clear();
                locker.lock();
                // locked event後の次frameからlock surfaceを表示する。
                state.redraw_dirty = true;
                if recovery {
                    tracing::info!(
                        "session lock recovery owner locked (generation {})",
                        state.session_lock.owner_generation
                    );
                } else {
                    tracing::info!("session locked");
                }
            }
        }
        PendingLockDecision::Wait => {}
        PendingLockDecision::Deny => {
            // SessionLockerをdropすると`finished` eventが送られ、pending requestは
            // 必ずlocked/finishedのどちらかへ終端する。recovery引き継ぎが
            // 失敗してもsessionはlockedのまま維持する (unlockしない)。
            if recovery {
                abort_recovery(state);
                tracing::warn!(
                    "session lock recovery request denied: locked frame deadline expired"
                );
            } else {
                abort_pending(state);
                tracing::warn!("session lock request denied: locked frame deadline expired");
            }
        }
    }
}

/// ロック面の描画要素 (出力全体)。その出力のsurfaceだけを (0,0) に描く。
pub fn render_surfaces(
    state: &MistyState,
    renderer: &mut GlesRenderer,
    scale: Scale<f64>,
    output: &Output,
) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
    // protocol上、lock surfaceは`locked` eventを送った後にだけ表示できる。
    // pending中はsecurity-sensitiveな通常contentを消したopaque black frameだけを
    // presentする。recovery引き継ぎ中 (RecoveryPending) も、引き継ぎclientへ
    // `locked` eventを送るまではblack fallbackのままとする。
    if state.session_lock.phase != LockPhase::Locked {
        return Vec::new();
    }
    let Some(surface) = surface_for_output(state, output) else {
        return Vec::new();
    };
    crate::surface_tree::render_elements_bottom_to_top::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
        renderer,
        surface.wl_surface(),
        (0, 0),
        scale,
        1.0,
    )
}

/// その出力のlock面へframeコールバックを送る。
pub fn send_frames<T: Into<Duration>>(state: &MistyState, output: &Output, time: T) {
    // pending中のblack frameはlock surfaceのcontentをpresentしていない。
    // frame callbackも現在のcontent世代が実際にpresentされるまで送らない。
    if state.session_lock.phase != LockPhase::Locked {
        return;
    }
    let Some(entry) = state.session_lock.outputs.get(output) else {
        return;
    };
    if state.session_lock.content_presented.get(output) != Some(&entry.content_epoch) {
        return;
    }
    let Some(surface) = surface_for_output(state, output) else {
        return;
    };
    if !lock_surface_has_buffer(surface.wl_surface()) {
        return;
    }
    let time = time.into();
    smithay::desktop::utils::send_frames_surface_tree(
        surface.wl_surface(),
        output,
        time,
        None,
        |_, _| Some(output.clone()),
    );
}

#[cfg(test)]
mod tests {
    use super::{
        client_disconnect_action, content_epoch_matches, effective_lock_buffer,
        effective_lock_surface_size, lock_admission, lock_output_config,
        lock_surface_is_constructed, lock_surface_size, pending_lock_decision,
        presentation_epoch_matches, ClientDisconnectAction, LockAdmission, LockBuffer,
        LockBufferError, LockOwner, LockPhase, LockState, LockSurfaceConfigure,
        LockSurfaceConfigureState, PendingLockDecision, SurfaceTreeOwnership,
    };
    use smithay::{
        output::{Mode, Output, PhysicalProperties, Scale as OutputScale, Subpixel},
        utils::{Logical, Size, Transform},
    };

    fn output_with(size: (i32, i32), scale: f64, transform: Transform) -> Output {
        let output = Output::new(
            "test-output".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        output.change_current_state(
            Some(Mode {
                size: size.into(),
                refresh: 60_000,
            }),
            Some(transform),
            Some(OutputScale::Fractional(scale)),
            Some((0, 0).into()),
        );
        output
    }

    #[test]
    fn lock_state_starts_idle_without_surfaces() {
        let state = LockState::default();
        assert!(!state.locked);
        assert_eq!(state.phase, LockPhase::Idle);
        assert!(!state.active());
    }

    #[test]
    fn locked_client_disconnect_keeps_session_locked() {
        assert_eq!(
            client_disconnect_action(LockPhase::Pending),
            ClientDisconnectAction::AbortPending
        );
        assert_eq!(
            client_disconnect_action(LockPhase::Locked),
            ClientDisconnectAction::KeepLocked
        );
    }

    #[test]
    fn recovery_client_disconnect_aborts_recovery_but_keeps_locked() {
        // recovery引き継ぎ中のclient切断でsessionがunlockしてはいけない。
        assert_eq!(
            client_disconnect_action(LockPhase::RecoveryPending),
            ClientDisconnectAction::AbortRecovery
        );
    }

    #[test]
    fn recovery_takeover_requires_dead_owner() {
        let mut state = LockState {
            phase: LockPhase::Locked,
            locked: true,
            ..Default::default()
        };
        assert!(!state.recovery_available());

        // lockedだがownerが生きている間は引き継げない (二重lockの防止)。
        assert!(!state.recovery_available());

        // ownerが死亡したら引き継ぎ可能になる。
        state.owner_dead = true;
        assert!(state.recovery_available());
    }

    #[test]
    fn lock_admission_allows_recovery_only_for_authorized_dead_owner() {
        // 通常lock (activeでない)。
        assert_eq!(lock_admission(false, false, false), LockAdmission::Primary);
        // owner生存中の二重lockは拒否。
        assert_eq!(lock_admission(true, false, true), LockAdmission::Denied);
        // ownerが死亡していても認可されないclientは拒否。
        assert_eq!(lock_admission(true, true, false), LockAdmission::Denied);
        // owner死亡 + 認可済みclientのみ引き継ぎできる。
        assert_eq!(lock_admission(true, true, true), LockAdmission::Recovery);
    }

    #[test]
    fn begin_recovery_keeps_session_locked_and_bumps_generation() {
        let mut state = LockState {
            phase: LockPhase::Locked,
            locked: true,
            owner_dead: true,
            ..Default::default()
        };
        let epoch = state.epoch;

        state.reset_for_recovery();

        // sessionはlockedのまま (通常contentは黒で隠す)。
        assert_eq!(state.phase, LockPhase::RecoveryPending);
        assert!(state.locked);
        assert!(state.active());
        assert_eq!(state.owner(), Some(LockOwner::Recovery));
        assert_eq!(state.owner_generation(), 1);
        assert!(!state.owner_dead);
        assert_ne!(state.epoch, epoch);
        // 引き継ぎ中のblack frame待ち (present済み出力は空から)。
        assert!(state.presented.is_empty());
        assert!(state.outputs.is_empty());
        // 失敗しても次のrecoveryを試せる (ownerは死亡したまま)。
        assert!(!state.recovery_available());
    }

    #[test]
    fn recovery_owner_is_reported_in_stats() {
        let state = LockState::default();
        assert_eq!(state.owner(), None);
        let state = LockState {
            phase: LockPhase::Locked,
            locked: true,
            ..Default::default()
        };
        assert_eq!(state.owner(), Some(LockOwner::Primary));
        assert_eq!(LockOwner::Primary.as_str(), "primary");
        assert_eq!(LockOwner::Recovery.as_str(), "recovery");
    }

    #[test]
    fn lock_surface_size_uses_logical_scale() {
        let output = output_with((1920, 1080), 1.5, Transform::Normal);
        let size = lock_surface_size(&output).expect("lock size");
        assert_eq!((size.w, size.h), (1280, 720));
    }

    #[test]
    fn rotated_lock_surface_size_swaps_axes() {
        let output = output_with((1920, 1080), 1.0, Transform::_90);
        let size = lock_surface_size(&output).expect("lock size");
        assert_eq!((size.w, size.h), (1080, 1920));
    }

    #[test]
    fn output_configuration_change_advances_locked_frame_evidence() {
        let output = output_with((1920, 1080), 1.0, Transform::Normal);
        let initial = lock_output_config(&output).expect("initial output config");
        output.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60_000,
            }),
            Some(Transform::_90),
            Some(OutputScale::Fractional(1.5)),
            Some((0, 0).into()),
        );
        let changed = lock_output_config(&output).expect("changed output config");
        assert_ne!(initial, changed);
        assert!(!presentation_epoch_matches(3, 4));
        assert!(presentation_epoch_matches(4, 4));
    }

    #[test]
    fn committed_or_buffered_surface_is_already_constructed() {
        assert!(!lock_surface_is_constructed(false, false));
        assert!(lock_surface_is_constructed(true, false));
        assert!(lock_surface_is_constructed(false, true));
    }

    #[test]
    fn commit_without_new_buffer_uses_current_buffer() {
        assert_eq!(
            effective_lock_buffer(None, Some(LockBuffer::Present(7_u32))),
            Ok(7)
        );
        assert_eq!(
            effective_lock_buffer(
                Some(LockBuffer::Present(9_u32)),
                Some(LockBuffer::Present(7_u32))
            ),
            Ok(9)
        );
    }

    #[test]
    fn commit_without_any_effective_buffer_is_null_buffer_error() {
        assert_eq!(
            effective_lock_buffer::<u32>(None, None),
            Err(LockBufferError::NullBuffer)
        );
        assert_eq!(
            effective_lock_buffer::<u32>(Some(LockBuffer::Removed), None),
            Err(LockBufferError::NullBuffer)
        );
        assert_eq!(
            effective_lock_buffer::<u32>(None, Some(LockBuffer::Removed)),
            Err(LockBufferError::NullBuffer)
        );
    }

    #[test]
    fn pending_lock_deadline_denies_when_required_frame_is_missing() {
        assert_eq!(
            pending_lock_decision(false, false),
            PendingLockDecision::Wait
        );
        assert_eq!(
            pending_lock_decision(false, true),
            PendingLockDecision::Deny
        );
        assert_eq!(
            pending_lock_decision(true, false),
            PendingLockDecision::Confirm
        );
        assert_eq!(
            pending_lock_decision(true, true),
            PendingLockDecision::Confirm
        );
    }

    #[test]
    fn stale_lock_content_epoch_does_not_complete_present() {
        assert!(content_epoch_matches(Some(4), Some(4)));
        assert!(!content_epoch_matches(Some(3), Some(4)));
        assert!(!content_epoch_matches(None, Some(4)));
        assert!(!content_epoch_matches(Some(4), None));
    }

    #[test]
    fn configure_ack_is_tracked_per_surface_resource() {
        let mut configures = LockSurfaceConfigureState::default();
        configures.send(LockSurfaceConfigure {
            serial: 10,
            size: Size::from((640, 480)),
        });
        configures.send(LockSurfaceConfigure {
            serial: 20,
            size: Size::from((800, 600)),
        });

        assert!(configures.acknowledge(10));
        assert_eq!(configures.outstanding.len(), 1);
        assert_eq!(configures.outstanding[0].serial, 20);
        assert_eq!(
            configures.last_acked.map(|configure| configure.serial),
            Some(10)
        );

        // 同じserialを2回ackすることはprotocol error。
        assert!(!configures.acknowledge(10));
        assert!(configures.acknowledge(20));
        assert!(configures.outstanding.is_empty());
        assert_eq!(
            configures.last_acked.map(|configure| configure.serial),
            Some(20)
        );
    }

    #[test]
    fn source_only_viewport_size_overrides_buffer_size() {
        let viewport = Size::<i32, Logical>::from((640, 480));
        let buffer = Size::<i32, Logical>::from((800, 600));
        assert_eq!(
            effective_lock_surface_size(Some(viewport), Some(buffer)),
            Some(Size::<u32, Logical>::from((640, 480)))
        );
    }

    #[test]
    fn lock_surface_dimension_fallback_requires_no_viewport_size() {
        let buffer = Size::<i32, Logical>::from((800, 600));
        assert_eq!(
            effective_lock_surface_size(None, Some(buffer)),
            Some(Size::<u32, Logical>::from((800, 600)))
        );
        assert_eq!(effective_lock_surface_size(None, None), None);
    }

    #[test]
    fn descendant_ownership_survives_parent_unlink_and_can_be_removed() {
        let mut ownership = SurfaceTreeOwnership::<u32, &str>::default();
        ownership.insert_root(1, "output");
        ownership.attach_child(1, 2);
        ownership.attach_child(2, 3);

        assert_eq!(ownership.owner(&3).map(|owner| owner.root), Some(1));
        let (owner, is_root) = ownership.remove_subtree(&2).expect("descendant owner");
        assert_eq!(owner.output, "output");
        assert!(!is_root);
        assert!(ownership.owner(&1).is_some());
        assert!(ownership.owner(&2).is_none());
        assert!(ownership.owner(&3).is_none());
    }

    #[test]
    fn final_present_evidence_wins_at_lock_deadline() {
        // DRMは期限判定前に全vblank evidenceをdrainする。最終outputの
        // evidenceがdrain済みなら、同一時刻に期限を越えていてもlockedへ進める。
        assert_eq!(
            pending_lock_decision(true, true),
            PendingLockDecision::Confirm
        );
    }
}
