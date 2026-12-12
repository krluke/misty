//! テスト用の wlr-output-management クライアント。
//!
//! 既定は head 広告の読み出しだけを行う。`FAKE_OUTPUT_MGMT_SCENARIO` で
//! configuration の状態機械を実際の Wayland protocol 経由でも検証できる。
//!
//! 使い方:
//!   WAYLAND_DISPLAY=wayland-nexus-0 cargo run --example fake-output-mgmt
//!   FAKE_OUTPUT_MGMT_SCENARIO=lifecycle \
//!     WAYLAND_DISPLAY=wayland-nexus-0 cargo run --example fake-output-mgmt
//!
//! scenario:
//! - `readback` (既定): head 名と広告済みmode (サイズ / current) を表示する。
//! - `lifecycle`: valid test/apply、disable要求のtest受理、stale serialのcancelled、
//!   `refresh=0` custom mode受理を確認する。
//! - `disable`: headをdisableしてapplyし、headのenabled stateが0へ、
//!   `wl_output` globalがWaylandから消えることを確認する。その後再enableして
//!   復帰を確認する (D-2)。`FAKE_OUTPUT_MGMT_DISABLE_PHASE` で
//!   `disable`/`enable` だけの実行にもできる (E2Eが途中状態を観測する用)。
//!   `FAKE_OUTPUT_MGMT_DISABLE_HEAD_INDEX` で対象headを選べる。
//! - `duplicate-head`, `omitted-head`, `already-set`, `already-used`, `foreign-mode`,
//!   `foreign-manager-mode`: 対応するprotocol errorで接続が切断されることを確認する。
//! - `invalid-scale`, `negative-scale`: 0/負のscaleをprotocol errorにする。
//! - `invalid-custom-size`, `negative-refresh`: 不正custom modeをprotocol errorにする。
//! - `second-apply`: test/apply後の再requestをprotocol errorにする。
//! - `config-destroy`: configuration destroyでchild headも消されることを確認する。
//! - `unsupported-scale`: compositor未対応の正のscaleをconfiguration failedにする。
//! - `hotplug`: headless test controlで出力を追加・削除し、head add/remove、
//!   serial advance、stale configuration cancellationを確認する。
//! - `resize`: headless test controlでmode/current_mode/positionを変更し、
//!   serial advanceとmanager.doneを確認する。
//! - `mode-change`: 広告済みmodeへの変更を要求し、hardware mode setが無効なら
//!   `failed` になりcurrent mode/サイズが変わらないことを確認する。
//!   `FAKE_OUTPUT_MGMT_MODE_EXPECT=succeeded` で成功時の反映も検証できる。
//!   `FAKE_OUTPUT_MGMT_MODE_TARGET=WxH` で目標modeのサイズを指定し、
//!   `FAKE_OUTPUT_MGMT_MODE_RESTORE=1` で元のmodeへ戻す。
//! - `transform`: monitor transformの変更を要求し、backendがtransformを適用
//!   できないなら `failed` になりheadのtransformが変わらないことを確認する。
//!   `FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded` で成功時の反映も検証できる。
//!   `FAKE_OUTPUT_MGMT_TRANSFORM_TARGET=normal|90|180|270` で目標transformを
//!   指定し、`FAKE_OUTPUT_MGMT_TRANSFORM_RESTORE=1` で元へ戻す。
//! - `scale-change`: 出力scaleの変更を要求し、headのscale反映と
//!   manager.doneを確認する (D-5: X11 clientのHiDPI scaling追随)。
//!   `FAKE_OUTPUT_MGMT_SCALE_TARGET` で目標scale (例: 2) を指定し、
//!   `FAKE_OUTPUT_MGMT_SCALE_EXPECT=succeeded|failed` で期待結果を、
//!   `FAKE_OUTPUT_MGMT_SCALE_RESTORE=1` で元へ戻す。
//! - `disconnect-rebind`: manager clientを多数切断してもserver recordが回収され、
//!   新しいclientが引き続き`done`を受信できることを確認する。
//! - `manager-stop`: manager.stop後のdestructor eventとserver-side invalidationを
//!   確認し、head/modeは `finished` されないことを確認する。
//! - `manager-capacity`: manager上限超過時の `finished` とserver-side invalidation
//!   を確認する。

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    process::Command,
};

use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{
    backend::ObjectId, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

/// server-sideのper-client manager上限を超えるScenarioでbindするmanager数。
const CAPACITY_SCENARIO_MANAGER_COUNT: usize = 9;

#[derive(Clone)]
struct HeadState {
    head: ZwlrOutputHeadV1,
    /// このheadを広告したmanager proxyのprotocol id。
    manager_id: u32,
    name: String,
    modes: Vec<ZwlrOutputModeV1>,
    current_mode: Option<ObjectId>,
    finished: bool,
    /// headのenabled state (D-2)。disable済み出力は0になる。
    enabled: Option<bool>,
    x: Option<i32>,
    y: Option<i32>,
    position_updates: usize,
    /// headの現在のtransform (D-3)。`wl_output.transform` のenum値。
    transform: Option<i32>,
    /// headの現在のscale (D-3)。
    scale: Option<f64>,
}

/// Wayland registry上の `wl_output` global (D-2)。
///
/// output-managementでdisableすると `wl_output` globalが破棄され、
/// 再enableすると新しいglobalとして広告される。
///
/// proxyは保持し続ける (dropするとclient-side objectが破棄され、
/// `wl_output.name` eventを受け取れなくなる)。
#[derive(Clone)]
struct WlOutputState {
    /// bindした `wl_output` proxy。
    ///
    /// proxyを保持し続けるためだけに持つ (dropするとclient-side objectが
    /// 破棄され、`wl_output.name` eventを受け取れなくなる)。
    _proxy: wl_output::WlOutput,
    /// registry上のglobal name (広告/破棄の識別子)。
    global_name: u32,
    /// bindした `wl_output` proxyのprotocol id。
    object_id: u32,
    /// `wl_output.name` eventで届いた出力名。
    name: Option<String>,
    /// registryから取り除かれたかどうか。
    removed: bool,
}

#[derive(Clone)]
struct ModeState {
    owner_head_id: u32,
    finished: bool,
    width: Option<i32>,
    height: Option<i32>,
}

#[derive(Default)]
struct State {
    manager: Option<ZwlrOutputManagerV1>,
    secondary_manager: Option<ZwlrOutputManagerV1>,
    /// manager-capacity scenarioでadditional managerを保持する。
    capacity_managers: Vec<ZwlrOutputManagerV1>,
    /// destructor eventを受け取ったmanagerのprotocol id。
    /// scenarioではevent dispatch後にproxyがinvalidになることも確認する。
    finished_manager_ids: HashSet<u32>,
    /// `finished` eventのdispatch後にproxyがinvalidになったmanagerのprotocol id。
    invalidated_manager_ids: HashSet<u32>,
    heads: Vec<HeadState>,
    modes: HashMap<u32, ModeState>,
    /// registry上の `wl_output` global (D-2のdisable/enableで増減する)。
    wl_outputs: Vec<WlOutputState>,
    serial: Option<u32>,
    done_count: usize,
    outcomes: Vec<String>,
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
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
                ..
            } => {
                if interface == "zwlr_output_manager_v1" && state.manager.is_none() {
                    let manager = registry.bind::<ZwlrOutputManagerV1, _, _>(name, 1, qh, ());
                    state.manager = Some(manager);
                    let scenario = env::var("FAKE_OUTPUT_MGMT_SCENARIO").unwrap_or_default();
                    if scenario == "foreign-manager-mode" {
                        let manager = registry.bind::<ZwlrOutputManagerV1, _, _>(name, 1, qh, ());
                        state.secondary_manager = Some(manager);
                    }
                    if scenario == "manager-capacity" {
                        for _ in 1..CAPACITY_SCENARIO_MANAGER_COUNT {
                            let manager =
                                registry.bind::<ZwlrOutputManagerV1, _, _>(name, 1, qh, ());
                            state.capacity_managers.push(manager);
                        }
                    }
                }
                // `wl_output` globalの生成/破棄を追跡する (D-2)。
                // `wl_output.name` eventはversion 4の追加なのでversion 4で
                // bindする (出力名とglobalの対応を判断するため)。
                if interface == "wl_output" {
                    let output =
                        registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
                    let object_id = output.id().protocol_id();
                    state.wl_outputs.push(WlOutputState {
                        _proxy: output,
                        global_name: name,
                        object_id,
                        name: None,
                        removed: false,
                    });
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(output) = state
                    .wl_outputs
                    .iter_mut()
                    .find(|output| output.global_name == name)
                {
                    output.removed = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => {
                state.heads.push(HeadState {
                    head,
                    manager_id: proxy.id().protocol_id(),
                    name: String::new(),
                    modes: Vec::new(),
                    current_mode: None,
                    finished: false,
                    enabled: None,
                    x: None,
                    y: None,
                    position_updates: 0,
                    transform: None,
                    scale: None,
                });
            }
            zwlr_output_manager_v1::Event::Done { serial } => {
                state.serial = Some(serial);
                state.done_count = state.done_count.saturating_add(1);
            }
            zwlr_output_manager_v1::Event::Finished => {
                state.finished_manager_ids.insert(proxy.id().protocol_id());
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(head) = state
            .heads
            .iter_mut()
            .find(|head| head.head.id() == proxy.id())
        else {
            return;
        };
        match event {
            zwlr_output_head_v1::Event::Name { name } => head.name = name,
            zwlr_output_head_v1::Event::Mode { mode } => {
                state.modes.insert(
                    mode.id().protocol_id(),
                    ModeState {
                        owner_head_id: proxy.id().protocol_id(),
                        finished: false,
                        width: None,
                        height: None,
                    },
                );
                head.modes.push(mode);
            }
            zwlr_output_head_v1::Event::CurrentMode { mode } => {
                head.current_mode = Some(mode.id());
            }
            zwlr_output_head_v1::Event::Position { x, y } => {
                head.x = Some(x);
                head.y = Some(y);
                head.position_updates = head.position_updates.saturating_add(1);
            }
            zwlr_output_head_v1::Event::Enabled { enabled } => {
                head.enabled = Some(enabled != 0);
            }
            zwlr_output_head_v1::Event::Transform { transform } => {
                head.transform = Some(transform_value(transform));
            }
            zwlr_output_head_v1::Event::Scale { scale } => {
                // `scale` は fixed (24.8) 型なので、wayland-scanner が
                // 変換済みの f64 で渡してくる (1/120単位ではない)。
                head.scale = Some(scale);
            }
            zwlr_output_head_v1::Event::Finished => head.finished = true,
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            if let Some(output) = state
                .wl_outputs
                .iter_mut()
                .find(|output| output.object_id == proxy.id().protocol_id())
            {
                output.name = Some(name.clone());
            }
        }
    }
}

impl Dispatch<ZwlrOutputModeV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_mode_v1::Event::Size { width, height } => {
                if let Some(mode) = state.modes.get_mut(&proxy.id().protocol_id()) {
                    mode.width = Some(width);
                    mode.height = Some(height);
                }
            }
            zwlr_output_mode_v1::Event::Finished => {
                if let Some(mode) = state.modes.get_mut(&proxy.id().protocol_id()) {
                    mode.finished = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for State {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let outcome = match event {
            zwlr_output_configuration_v1::Event::Succeeded => "succeeded",
            zwlr_output_configuration_v1::Event::Failed => "failed",
            zwlr_output_configuration_v1::Event::Cancelled => "cancelled",
            _ => return,
        };
        state.outcomes.push(outcome.to_string());
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrOutputConfigurationHeadV1,
        _event: zwlr_output_configuration_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// `wl_output.transform` のevent値を数値へ変換する (D-3)。
///
/// 既知のenumは `wl_output.transform` の値 (normal=0, 90=1, 180=2, 270=3)。
/// 未知の値はraw値をそのまま保持する (将来のenum追加に耐える)。
fn transform_value(value: WEnum<wl_output::Transform>) -> i32 {
    match value {
        WEnum::Value(transform) => transform as i32,
        WEnum::Unknown(raw) => raw as i32,
    }
}

fn state_marker(text: &str) {
    if let Ok(path) = env::var("FAKE_OUTPUT_MGMT_STATE") {
        if let Err(error) = fs::write(path, text) {
            eprintln!("fake-output-mgmt: failed to write state marker: {error}");
        }
    }
}

fn roundtrip(queue: &mut EventQueue<State>, state: &mut State) -> Result<(), String> {
    queue
        .roundtrip(state)
        .map(|_| ())
        .map_err(|error| format!("roundtrip failed: {error}"))
}

fn wait_initial(queue: &mut EventQueue<State>, state: &mut State) -> Result<(), String> {
    for _ in 0..8 {
        roundtrip(queue, state)?;
        if state.serial.is_some() && !state.heads.is_empty() {
            return Ok(());
        }
    }
    Err("manager did not advertise a head and serial".to_string())
}

fn wait_outcome(
    queue: &mut EventQueue<State>,
    state: &mut State,
    previous: usize,
) -> Result<String, String> {
    for _ in 0..8 {
        roundtrip(queue, state)?;
        if let Some(outcome) = state.outcomes.get(previous) {
            return Ok(outcome.clone());
        }
    }
    Err("configuration terminal event was not received".to_string())
}

/// configuration の終端 event を期限付きで待つ (D-1)。
///
/// hardware mode set の apply は kernelのmodeset commit完了まで応答しないため、
/// 応答が返らない可能性がある。timeout_pairsで無限待ちにならないようにする。
fn wait_outcome_until(
    queue: &mut EventQueue<State>,
    state: &mut State,
    previous: usize,
    timeout: std::time::Duration,
) -> Result<String, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        roundtrip(queue, state)?;
        if let Some(outcome) = state.outcomes.get(previous) {
            return Ok(outcome.clone());
        }
        if std::time::Instant::now() >= deadline {
            return Err("configuration terminal event was not received".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn enable_all(
    config: &ZwlrOutputConfigurationV1,
    state: &State,
    qh: &QueueHandle<State>,
) -> Vec<ZwlrOutputConfigurationHeadV1> {
    state
        .heads
        .iter()
        .map(|head| config.enable_head(&head.head, qh, ()))
        .collect()
}

fn enable_active_all(
    config: &ZwlrOutputConfigurationV1,
    state: &State,
    qh: &QueueHandle<State>,
) -> Vec<ZwlrOutputConfigurationHeadV1> {
    state
        .heads
        .iter()
        .filter(|head| !head.finished)
        .map(|head| config.enable_head(&head.head, qh, ()))
        .collect()
}

fn active_head_count(state: &State) -> usize {
    state.heads.iter().filter(|head| !head.finished).count()
}

fn finished_head_count(state: &State) -> usize {
    state.heads.iter().filter(|head| head.finished).count()
}

/// `wl_output` globalが現在registry上に存活しているか (D-2)。
///
/// 出力名で判定する。disable済み出力のglobalはregistryから取り除かれ、
/// 再enableすると同じ出力名のglobalが新しく広告される。
fn wl_output_is_live(state: &State, output_name: &str) -> bool {
    state
        .wl_outputs
        .iter()
        .any(|output| output.name.as_deref() == Some(output_name) && !output.removed)
}

/// 出力の `wl_output` globalがregistryから取り除かれたか (D-2)。
fn wl_output_was_removed(state: &State, output_name: &str) -> bool {
    state
        .wl_outputs
        .iter()
        .any(|output| output.name.as_deref() == Some(output_name) && output.removed)
}

fn expect_protocol_error(
    queue: &mut EventQueue<State>,
    state: &mut State,
    keyword: &str,
) -> Result<(), String> {
    for _ in 0..8 {
        match queue.roundtrip(state) {
            Ok(_) => continue,
            Err(error) => {
                let message = error.to_string();
                if message.contains(keyword) {
                    return Ok(());
                }
                return Err(format!(
                    "expected protocol error containing {keyword:?}, got {message}"
                ));
            }
        }
    }
    Err(format!("expected protocol error containing {keyword:?}"))
}

fn write_hotplug_count(count: usize) -> Result<(), String> {
    let path = env::var("FAKE_OUTPUT_MGMT_HOTPLUG_CONTROL")
        .map_err(|_| "FAKE_OUTPUT_MGMT_HOTPLUG_CONTROL is not set".to_string())?;
    let temporary = format!("{path}.tmp.{}", std::process::id());
    fs::write(&temporary, format!("{count}\n"))
        .map_err(|error| format!("failed to write hotplug control: {error}"))?;
    fs::rename(&temporary, &path)
        .map_err(|error| format!("failed to replace hotplug control: {error}"))?;
    Ok(())
}

fn write_resize_size(width: i32, height: i32) -> Result<(), String> {
    let path = env::var("FAKE_OUTPUT_MGMT_RESIZE_CONTROL")
        .map_err(|_| "FAKE_OUTPUT_MGMT_RESIZE_CONTROL is not set".to_string())?;
    let temporary = format!("{path}.tmp.{}", std::process::id());
    fs::write(&temporary, format!("{width}x{height}\n"))
        .map_err(|error| format!("failed to write resize control: {error}"))?;
    fs::rename(&temporary, &path)
        .map_err(|error| format!("failed to replace resize control: {error}"))?;
    Ok(())
}

fn wait_for_heads(
    queue: &mut EventQueue<State>,
    state: &mut State,
    expected_active: usize,
    previous_done: usize,
) -> Result<(), String> {
    for _ in 0..100 {
        roundtrip(queue, state)?;
        if active_head_count(state) == expected_active && state.done_count > previous_done {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!(
        "hotplug head state did not converge (active={}, finished={}, done={})",
        active_head_count(state),
        finished_head_count(state),
        state.done_count
    ))
}

fn hotplug_scenario(
    queue: &mut EventQueue<State>,
    state: &mut State,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let initial_heads = active_head_count(state);
    if initial_heads == 0 || initial_heads >= 8 {
        return Err(format!(
            "hotplug scenario requires 1..7 initial outputs, got {initial_heads}"
        ));
    }
    let initial_serial = state.serial.ok_or("manager serial is missing")?;
    let initial_done = state.done_count;
    let initial_head_ids: HashSet<u32> = state
        .heads
        .iter()
        .map(|head| head.head.id().protocol_id())
        .collect();
    if initial_heads > 1
        && state
            .heads
            .iter()
            .filter(|head| !head.finished)
            .all(|head| head.x.is_none_or(|x| x == 0))
    {
        return Err("headless head positions were not synchronized with Space layout".to_string());
    }

    // add前にconfigurationを作る。output追加でserialがadvanceすると、
    // このconfigurationはcancelledになる。
    let stale_config = manager.create_configuration(initial_serial, qh, ());
    enable_active_all(&stale_config, state, qh);

    write_hotplug_count(initial_heads + 1)?;
    wait_for_heads(queue, state, initial_heads + 1, initial_done)?;
    let added_head = state
        .heads
        .iter()
        .find(|head| !initial_head_ids.contains(&head.head.id().protocol_id()) && !head.finished)
        .ok_or("hotplug did not advertise the added head")?;
    let added_head_id = added_head.head.id().protocol_id();
    let added_mode_ids: Vec<u32> = added_head
        .modes
        .iter()
        .map(|mode| mode.id().protocol_id())
        .collect();

    let outcome_count = state.outcomes.len();
    stale_config.test();
    let stale_outcome = wait_outcome(queue, state, outcome_count)?;
    if stale_outcome != "cancelled" {
        return Err(format!(
            "stale hotplug configuration returned {stale_outcome}"
        ));
    }
    stale_config.destroy();

    // 直近に追加したoutputを取り外す。head.finishedと新しいmanager.doneを
    // 受け取り、終了後に作成するheadがcurrent head集合と一致することを確認。
    let done_before_remove = state.done_count;
    write_hotplug_count(initial_heads)?;
    wait_for_heads(queue, state, initial_heads, done_before_remove)?;
    if finished_head_count(state) == 0 {
        return Err("removed output head did not receive finished".to_string());
    }
    if !state
        .heads
        .iter()
        .any(|head| head.head.id().protocol_id() == added_head_id && head.finished)
    {
        return Err("removed output head did not receive finished".to_string());
    }
    for mode_id in added_mode_ids {
        let Some(mode) = state.modes.get(&mode_id) else {
            return Err("removed output mode state is missing".to_string());
        };
        if mode.owner_head_id != added_head_id || !mode.finished {
            return Err("removed output mode did not receive finished".to_string());
        }
    }
    let current_serial = state
        .serial
        .ok_or("manager serial disappeared after hotplug")?;
    if current_serial == initial_serial {
        return Err("manager serial did not advance after hotplug".to_string());
    }

    let config = manager.create_configuration(current_serial, qh, ());
    enable_active_all(&config, state, qh);
    let outcome_count = state.outcomes.len();
    config.test();
    let outcome = wait_outcome(queue, state, outcome_count)?;
    if outcome != "succeeded" {
        return Err(format!("configuration after hotplug returned {outcome}"));
    }
    config.destroy();

    println!(
        "fake-output-mgmt: status=ok scenario=hotplug outcomes={}",
        state.outcomes.join(",")
    );
    state_marker(&format!(
        "status=ok\nscenario=hotplug\ninitial_heads={initial_heads}\nactive_heads={}\nfinished_heads={}\ndone_count={}\noutcomes={}\n",
        active_head_count(state),
        finished_head_count(state),
        state.done_count,
        state.outcomes.join(",")
    ));
    Ok(())
}

fn resize_scenario(queue: &mut EventQueue<State>, state: &mut State) -> Result<(), String> {
    if state.heads.len() < 2 {
        return Err("resize scenario requires at least two outputs".to_string());
    }
    let initial_done = state.done_count;
    let initial_serial = state.serial.ok_or("manager serial is missing")?;
    let initial_mode_count = state.heads[0].modes.len();
    let initial_current_mode = state.heads[0]
        .current_mode
        .clone()
        .ok_or("head current mode is missing")?;
    let initial_second_x = state.heads[1].x.ok_or("second head position is missing")?;

    write_resize_size(640, 480)?;
    for _ in 0..100 {
        roundtrip(queue, state)?;
        let mode_added = state.heads[0].modes.len() > initial_mode_count;
        let current_mode_changed =
            state.heads[0].current_mode.as_ref() != Some(&initial_current_mode);
        let position_changed = state.heads[1].x != Some(initial_second_x);
        if mode_added && current_mode_changed && position_changed && state.done_count > initial_done
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    if state.heads[0].modes.len() <= initial_mode_count {
        return Err("resize did not advertise the new mode".to_string());
    }
    if state.heads[0].current_mode.as_ref() == Some(&initial_current_mode) {
        return Err("resize did not update current_mode".to_string());
    }
    if state.heads[1].x == Some(initial_second_x) {
        return Err("resize did not repack the remaining head position".to_string());
    }
    if state.done_count <= initial_done {
        return Err("resize did not publish a new manager.done".to_string());
    }
    if state.serial == Some(initial_serial) {
        return Err("resize did not advance the manager serial".to_string());
    }

    println!("fake-output-mgmt: status=ok scenario=resize");
    state_marker(&format!(
        "status=ok\nscenario=resize\ndone_count={}\n",
        state.done_count
    ));
    Ok(())
}

/// mode変更を要求し、software fallback (`failed`) とmode/サイズ不変を
/// 確認する (D-1)。
///
/// `FAKE_OUTPUT_MGMT_MODE_EXPECT` で期待する終端 event を指定する。
/// - `failed` (既定): hardware mode setが無効なので `failed` になり、
///   current modeとサイズは変わらない。
/// - `succeeded`: hardware mode setが成功し、current modeとサイズが
///   新しいmodeへ更新される。
///
/// `FAKE_OUTPUT_MGMT_MODE_TARGET=WxH` で目標modeのサイズを指定できる。
/// `FAKE_OUTPUT_MGMT_MODE_RESTORE=1` で成功後に元のmodeへ戻す
/// (実機計測用。画面を元の状態へ戻す)。
/// `FAKE_OUTPUT_MGMT_MODE_HEAD_INDEX=N` で対象のhead (active head の並び)
/// を選べる (既定は先頭)。実機の2画面を個別に検証する。
/// `FAKE_OUTPUT_MGMT_MODE_HOLD_SECS=N` で適用後・復元前の保持秒数を指定できる
/// (実機計測で新しいmodeの出力 外から観測する)。
fn mode_change_scenario(
    queue: &mut EventQueue<State>,
    state: &mut State,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let serial = state.serial.ok_or("manager serial is missing")?;
    let expected =
        env::var("FAKE_OUTPUT_MGMT_MODE_EXPECT").unwrap_or_else(|_| "failed".to_string());
    if expected != "failed" && expected != "succeeded" {
        return Err(format!("unknown mode expectation {expected:?}"));
    }
    let restore = env::var("FAKE_OUTPUT_MGMT_MODE_RESTORE")
        .map(|value| value == "1" || value == "true")
        .unwrap_or(false);
    let target_size = env::var("FAKE_OUTPUT_MGMT_MODE_TARGET")
        .ok()
        .and_then(|value| {
            let (w, h) = value.split_once(['x', 'X'])?;
            Some((w.trim().parse::<i32>().ok()?, h.trim().parse::<i32>().ok()?))
        });
    // 適用後・復元前の保持秒数。実機計測で外部から新しいmodeの
    // 出力を観測できるようにする (0 = 待たない)。
    let hold_secs = env::var("FAKE_OUTPUT_MGMT_MODE_HOLD_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    // 対象のhead (active head の並びでの添字)。既定は先頭。
    let target_head_index = env::var("FAKE_OUTPUT_MGMT_MODE_HEAD_INDEX")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let active_heads: Vec<usize> = state
        .heads
        .iter()
        .enumerate()
        .filter(|(_, head)| !head.finished)
        .map(|(index, _)| index)
        .collect();
    let head_index = *active_heads
        .get(target_head_index)
        .ok_or_else(|| format!("no active head (index={target_head_index})"))?;
    // `enable_active_all` は finished でないheadだけを有効化するため、
    // 対象headの位置も active head の並びで求める。
    let active_index = target_head_index;
    let head = state.heads[head_index].clone();
    let head_id = head.head.id();
    let current_mode = head
        .current_mode
        .clone()
        .ok_or("head current mode is missing")?;
    let current_mode_proxy = head
        .modes
        .iter()
        .find(|mode| mode.id() == current_mode)
        .cloned()
        .ok_or("head current mode proxy is missing")?;
    let current_size = state
        .modes
        .get(&current_mode.protocol_id())
        .map(|mode| (mode.width, mode.height))
        .ok_or("current mode size is missing")?;
    let alternate = head
        .modes
        .iter()
        .find(|mode| {
            if mode.id() == current_mode {
                return false;
            }
            match target_size {
                Some((w, h)) => {
                    let size = state.modes.get(&mode.id().protocol_id());
                    size.and_then(|mode| mode.width) == Some(w)
                        && size.and_then(|mode| mode.height) == Some(h)
                }
                None => true,
            }
        })
        .cloned()
        .ok_or_else(|| {
            format!("head does not advertise an alternate mode (target={target_size:?})")
        })?;
    let alternate_size = state
        .modes
        .get(&alternate.id().protocol_id())
        .map(|mode| (mode.width, mode.height))
        .ok_or("alternate mode size is missing")?;
    let done_before = state.done_count;

    // 1. test: 適用可否の検査だけ。hardware modesetが無効なら `failed`。
    // configurationは全headをちょうど一度ずつ有効化する必要がある。
    let config = manager.create_configuration(serial, qh, ());
    let config_heads = enable_active_all(&config, state, qh);
    config_heads[active_index].set_mode(&alternate);
    config.test();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome_until(
        queue,
        state,
        outcome_count,
        std::time::Duration::from_secs(10),
    )?;
    if outcome != expected {
        return Err(format!(
            "mode change test returned {outcome} (expected {expected})"
        ));
    }
    config.destroy();

    // 2. applyも同じ結果になる。誤ったsuccessは返さない。
    let config = manager.create_configuration(serial, qh, ());
    let config_heads = enable_active_all(&config, state, qh);
    config_heads[active_index].set_mode(&alternate);
    config.apply();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome_until(
        queue,
        state,
        outcome_count,
        std::time::Duration::from_secs(10),
    )?;
    if outcome != expected {
        return Err(format!(
            "mode change apply returned {outcome} (expected {expected})"
        ));
    }
    config.destroy();

    // 3. current modeとサイズの反映を確認する。
    let applied_mode;
    if expected == "succeeded" {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            roundtrip(queue, state)?;
            let updated = state
                .heads
                .iter()
                .find(|head| head.head.id() == head_id)
                .and_then(|head| head.current_mode.clone());
            if updated.as_ref() == Some(&alternate.id()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.current_mode.clone());
        if updated.as_ref() != Some(&alternate.id()) {
            return Err("mode change did not publish the new current mode".to_string());
        }
        applied_mode = updated;
        if state.done_count <= done_before {
            return Err("mode change did not publish a new manager.done".to_string());
        }
    } else {
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.current_mode.clone());
        if updated.as_ref() != Some(&current_mode) {
            return Err("failed mode change changed the current mode".to_string());
        }
        // failedなら現在のmodeはそのまま (変更なしとして記録する)。
        applied_mode = updated;
        let size_after = state
            .modes
            .get(&current_mode.protocol_id())
            .map(|mode| (mode.width, mode.height));
        if size_after != Some(current_size) {
            return Err("failed mode change changed the current mode size".to_string());
        }
        if state.done_count != done_before {
            return Err("failed mode change published a manager.done".to_string());
        }
    }

    // 4. 実機計測用: 元のmodeへ戻す (恒久的な状態変更を残さない)。
    let mut restored = false;
    if expected == "succeeded" && restore {
        // 実機計測で新しいmodeの出力を観測できるよう、要求された秒数だけ
        // 新しいmodeのまま保持する。
        if hold_secs > 0 {
            std::thread::sleep(std::time::Duration::from_secs(hold_secs));
        }
        let serial = state
            .serial
            .ok_or("manager serial disappeared after the mode set")?;
        let config = manager.create_configuration(serial, qh, ());
        let config_heads = enable_active_all(&config, state, qh);
        config_heads[active_index].set_mode(&current_mode_proxy);
        config.apply();
        let outcome_count = state.outcomes.len();
        let outcome = wait_outcome_until(
            queue,
            state,
            outcome_count,
            std::time::Duration::from_secs(10),
        )?;
        if outcome != "succeeded" {
            return Err(format!("mode restore returned {outcome}"));
        }
        config.destroy();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            roundtrip(queue, state)?;
            let updated = state
                .heads
                .iter()
                .find(|head| head.head.id() == head_id)
                .and_then(|head| head.current_mode.clone());
            if updated.as_ref() == Some(&current_mode) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.current_mode.clone());
        if updated.as_ref() != Some(&current_mode) {
            return Err("mode restore did not publish the previous current mode".to_string());
        }
        restored = true;
    }

    println!(
        "fake-output-mgmt: status=ok scenario=mode-change expected={expected} outcomes={}",
        state.outcomes.join(",")
    );
    // 適用後のcurrent mode (mode identityで判定する。解像度が同じでも
    // refreshが違うmodeは別のmodeなので「変更あり」とする)。
    let applied = applied_mode;
    let changed = applied.as_ref() != Some(&current_mode);
    let applied_size = applied
        .as_ref()
        .and_then(|mode| state.modes.get(&mode.protocol_id()))
        .map(|mode| (mode.width, mode.height));
    state_marker(&format!(
        "status=ok\nscenario=mode-change\nexpected={expected}\noutcomes={}\ncurrent_size={}x{}\nalternate_size={}x{}\ncurrent_mode_changed={changed}\napplied_size={}x{}\nrestored={restored}\n",
        state.outcomes.join(","),
        current_size.0.unwrap_or(0),
        current_size.1.unwrap_or(0),
        alternate_size.0.unwrap_or(0),
        alternate_size.1.unwrap_or(0),
        applied_size.map(|size| size.0.unwrap_or(0)).unwrap_or(0),
        applied_size.map(|size| size.1.unwrap_or(0)).unwrap_or(0),
    ));
    Ok(())
}

/// transform変更を要求し、software fallback (`failed`) とtransform不変を
/// 確認する (D-3)。
///
/// `FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT` で期待する終端 event を指定する。
/// - `failed` (既定): backendがtransformを適用できない (DRMの
///   `NEXUS_DRM_HARDWARE_TRANSFORM` 未設定) なので `failed` になり、
///   headのtransformは変わらない。
/// - `succeeded`: transform変更が成功し、headのtransformが新しい値へ更新され、
///   logical size (post-transform) も入れ替わる。
///
/// `FAKE_OUTPUT_MGMT_TRANSFORM_TARGET=normal|90|180|270` で目標transformを
/// 指定する (既定は `90`)。
/// `FAKE_OUTPUT_MGMT_TRANSFORM_HEAD_INDEX=N` で対象のhead (active head の並び)
/// を選べる (既定は先頭)。実機の2画面を個別に検証する。
/// `FAKE_OUTPUT_MGMT_TRANSFORM_RESTORE=1` で成功後に元のtransformへ戻す
/// (実機計測用。画面を元の状態へ戻す)。
/// `FAKE_OUTPUT_MGMT_TRANSFORM_HOLD_SECS=N` で適用後・復元前の保持秒数を指定できる
/// (実機計測で回転後の出力 外から観測する)。
fn transform_scenario(
    queue: &mut EventQueue<State>,
    state: &mut State,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let serial = state.serial.ok_or("manager serial is missing")?;
    let expected =
        env::var("FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT").unwrap_or_else(|_| "failed".to_string());
    if expected != "failed" && expected != "succeeded" {
        return Err(format!("unknown transform expectation {expected:?}"));
    }
    let restore = env::var("FAKE_OUTPUT_MGMT_TRANSFORM_RESTORE")
        .map(|value| value == "1" || value == "true")
        .unwrap_or(false);
    let target_name =
        env::var("FAKE_OUTPUT_MGMT_TRANSFORM_TARGET").unwrap_or_else(|_| "90".to_string());
    let target_transform = match target_name.trim().to_ascii_lowercase().as_str() {
        "normal" => wl_output::Transform::Normal,
        "90" | "_90" => wl_output::Transform::_90,
        "180" | "_180" => wl_output::Transform::_180,
        "270" | "_270" => wl_output::Transform::_270,
        other => return Err(format!("unknown transform target {other:?}")),
    };
    let target_value = target_transform as i32;
    // 適用後・復元前の保持秒数。実機計測で外部から回転後の出力を
    // 観測できるようにする (0 = 待たない)。
    let hold_secs = env::var("FAKE_OUTPUT_MGMT_TRANSFORM_HOLD_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    // 対象のhead (active head の並びでの添字)。既定は先頭。
    let target_head_index = env::var("FAKE_OUTPUT_MGMT_TRANSFORM_HEAD_INDEX")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let active_heads: Vec<usize> = state
        .heads
        .iter()
        .enumerate()
        .filter(|(_, head)| !head.finished)
        .map(|(index, _)| index)
        .collect();
    let head_index = *active_heads
        .get(target_head_index)
        .ok_or_else(|| format!("no active head (index={target_head_index})"))?;
    let active_index = target_head_index;
    let head = state.heads[head_index].clone();
    let head_id = head.head.id();
    let head_name = head.name.clone();
    let current_transform = head.transform.ok_or("head transform is missing")?;
    let current_mode = head
        .current_mode
        .clone()
        .ok_or("head current mode is missing")?;
    let current_size = state
        .modes
        .get(&current_mode.protocol_id())
        .map(|mode| (mode.width, mode.height))
        .ok_or("current mode size is missing")?;
    let done_before = state.done_count;

    // 1. test: 適用可否の検査だけ。transformを適用できないbackendなら
    // `failed` になる。
    let config = manager.create_configuration(serial, qh, ());
    let config_heads = enable_active_all(&config, state, qh);
    config_heads[active_index].set_transform(target_transform);
    config.test();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome_until(
        queue,
        state,
        outcome_count,
        std::time::Duration::from_secs(10),
    )?;
    if outcome != expected {
        return Err(format!(
            "transform change test returned {outcome} (expected {expected})"
        ));
    }
    config.destroy();

    // 2. applyも同じ結果になる。誤ったsuccessは返さない。
    let config = manager.create_configuration(serial, qh, ());
    let config_heads = enable_active_all(&config, state, qh);
    config_heads[active_index].set_transform(target_transform);
    config.apply();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome_until(
        queue,
        state,
        outcome_count,
        std::time::Duration::from_secs(10),
    )?;
    if outcome != expected {
        return Err(format!(
            "transform change apply returned {outcome} (expected {expected})"
        ));
    }
    config.destroy();

    // 3. headのtransform反映を確認する。
    let applied_transform;
    if expected == "succeeded" {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            roundtrip(queue, state)?;
            let updated = state
                .heads
                .iter()
                .find(|head| head.head.id() == head_id)
                .and_then(|head| head.transform);
            if updated == Some(target_value) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.transform);
        if updated != Some(target_value) {
            return Err("transform change did not publish the new transform".to_string());
        }
        applied_transform = updated;
        if state.done_count <= done_before {
            return Err("transform change did not publish a new manager.done".to_string());
        }
    } else {
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.transform);
        if updated != Some(current_transform) {
            return Err("failed transform change changed the head transform".to_string());
        }
        applied_transform = updated;
        if state.done_count != done_before {
            return Err("failed transform change published a manager.done".to_string());
        }
    }

    // 4. 実機計測用: 元のtransformへ戻す (恒久的な状態変更を残さない)。
    let mut restored = false;
    if expected == "succeeded" && restore {
        // 実機計測で回転後の出力を観測できるよう、要求された秒数だけ
        // 回転した状態のまま保持する。
        if hold_secs > 0 {
            std::thread::sleep(std::time::Duration::from_secs(hold_secs));
        }
        let serial = state
            .serial
            .ok_or("manager serial disappeared after the transform change")?;
        let restore_transform = match current_transform {
            0 => wl_output::Transform::Normal,
            1 => wl_output::Transform::_90,
            2 => wl_output::Transform::_180,
            3 => wl_output::Transform::_270,
            other => return Err(format!("unknown current transform {other}")),
        };
        let config = manager.create_configuration(serial, qh, ());
        let config_heads = enable_active_all(&config, state, qh);
        config_heads[active_index].set_transform(restore_transform);
        config.apply();
        let outcome_count = state.outcomes.len();
        let outcome = wait_outcome_until(
            queue,
            state,
            outcome_count,
            std::time::Duration::from_secs(10),
        )?;
        if outcome != "succeeded" {
            return Err(format!("transform restore returned {outcome}"));
        }
        config.destroy();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            roundtrip(queue, state)?;
            let updated = state
                .heads
                .iter()
                .find(|head| head.head.id() == head_id)
                .and_then(|head| head.transform);
            if updated == Some(current_transform) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.transform);
        if updated != Some(current_transform) {
            return Err("transform restore did not publish the previous transform".to_string());
        }
        restored = true;
    }

    println!(
        "fake-output-mgmt: status=ok scenario=transform expected={expected} outcomes={}",
        state.outcomes.join(",")
    );
    let applied = applied_transform.unwrap_or(current_transform);
    let changed = applied != current_transform;
    state_marker(&format!(
        "status=ok\nscenario=transform\nexpected={expected}\noutcomes={}\nhead={head_name}\ncurrent_transform={current_transform}\napplied_transform={applied}\ntransform_changed={changed}\ncurrent_size={}x{}\nrestored={restored}\n",
        state.outcomes.join(","),
        current_size.0.unwrap_or(0),
        current_size.1.unwrap_or(0),
    ));
    Ok(())
}

/// 出力scaleの変更 (D-5: X11 clientのHiDPI scaling追随)。
///
/// scale変更は hardware mode set を要しないため、通常は `succeeded` になる。
/// 変更後は head が新しいscaleを通知し、manager.doneが進むことを確認する。
fn scale_change_scenario(
    queue: &mut EventQueue<State>,
    state: &mut State,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let serial = state.serial.ok_or("manager serial is missing")?;
    let expected =
        env::var("FAKE_OUTPUT_MGMT_SCALE_EXPECT").unwrap_or_else(|_| "succeeded".to_string());
    if expected != "failed" && expected != "succeeded" {
        return Err(format!("unknown scale expectation {expected:?}"));
    }
    let restore = env::var("FAKE_OUTPUT_MGMT_SCALE_RESTORE")
        .map(|value| value == "1" || value == "true")
        .unwrap_or(false);
    let target_scale = env::var("FAKE_OUTPUT_MGMT_SCALE_TARGET")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .ok_or("FAKE_OUTPUT_MGMT_SCALE_TARGET is missing or invalid")?;
    if !target_scale.is_finite() || target_scale <= 0.0 {
        return Err(format!("invalid target scale {target_scale}"));
    }
    // 適用後・復元前の保持秒数 (実機計測用)。
    let hold_secs = env::var("FAKE_OUTPUT_MGMT_SCALE_HOLD_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let target_head_index = env::var("FAKE_OUTPUT_MGMT_SCALE_HEAD_INDEX")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let active_heads: Vec<usize> = state
        .heads
        .iter()
        .enumerate()
        .filter(|(_, head)| !head.finished)
        .map(|(index, _)| index)
        .collect();
    let head_index = *active_heads
        .get(target_head_index)
        .ok_or_else(|| format!("no active head (index={target_head_index})"))?;
    let active_index = target_head_index;
    let head = state.heads[head_index].clone();
    let head_id = head.head.id();
    let head_name = head.name.clone();
    let current_scale = head.scale.ok_or("head scale is missing")?;
    let done_before = state.done_count;

    // 1. test: 適用可否の検査だけ。
    let config = manager.create_configuration(serial, qh, ());
    let config_heads = enable_active_all(&config, state, qh);
    config_heads[active_index].set_scale(target_scale);
    config.test();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome_until(
        queue,
        state,
        outcome_count,
        std::time::Duration::from_secs(10),
    )?;
    if outcome != expected {
        return Err(format!(
            "scale change test returned {outcome} (expected {expected})"
        ));
    }
    config.destroy();

    // 2. apply。
    let config = manager.create_configuration(serial, qh, ());
    let config_heads = enable_active_all(&config, state, qh);
    config_heads[active_index].set_scale(target_scale);
    config.apply();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome_until(
        queue,
        state,
        outcome_count,
        std::time::Duration::from_secs(10),
    )?;
    if outcome != expected {
        return Err(format!(
            "scale change apply returned {outcome} (expected {expected})"
        ));
    }
    config.destroy();

    // 3. headのscale反映を確認する。
    let applied_scale;
    if expected == "succeeded" {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            roundtrip(queue, state)?;
            let updated = state
                .heads
                .iter()
                .find(|head| head.head.id() == head_id)
                .and_then(|head| head.scale);
            if updated.map(|value| (value - target_scale).abs() < 0.001) == Some(true) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.scale);
        if updated.map(|value| (value - target_scale).abs() < 0.001) != Some(true) {
            return Err(format!(
                "scale change did not publish the new scale (head={updated:?}, target={target_scale})"
            ));
        }
        applied_scale = updated;
        if state.done_count <= done_before {
            return Err("scale change did not publish a new manager.done".to_string());
        }
    } else {
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.scale);
        if updated.map(|value| (value - current_scale).abs() < 0.001) != Some(true) {
            return Err("failed scale change changed the head scale".to_string());
        }
        applied_scale = updated;
    }

    // 4. 実機計測用: 元のscaleへ戻す (恒久的な状態変更を残さない)。
    let mut restored = false;
    if expected == "succeeded" && restore {
        if hold_secs > 0 {
            std::thread::sleep(std::time::Duration::from_secs(hold_secs));
        }
        let serial = state
            .serial
            .ok_or("manager serial disappeared after the scale change")?;
        let config = manager.create_configuration(serial, qh, ());
        let config_heads = enable_active_all(&config, state, qh);
        config_heads[active_index].set_scale(current_scale);
        config.apply();
        let outcome_count = state.outcomes.len();
        let outcome = wait_outcome_until(
            queue,
            state,
            outcome_count,
            std::time::Duration::from_secs(10),
        )?;
        if outcome != "succeeded" {
            return Err(format!("scale restore returned {outcome}"));
        }
        config.destroy();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            roundtrip(queue, state)?;
            let updated = state
                .heads
                .iter()
                .find(|head| head.head.id() == head_id)
                .and_then(|head| head.scale);
            if updated.map(|value| (value - current_scale).abs() < 0.001) == Some(true) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let updated = state
            .heads
            .iter()
            .find(|head| head.head.id() == head_id)
            .and_then(|head| head.scale);
        if updated.map(|value| (value - current_scale).abs() < 0.001) != Some(true) {
            return Err("scale restore did not publish the previous scale".to_string());
        }
        restored = true;
    }

    println!(
        "fake-output-mgmt: status=ok scenario=scale expected={expected} outcomes={}",
        state.outcomes.join(",")
    );
    let applied = applied_scale.unwrap_or(current_scale);
    let changed = (applied - current_scale).abs() >= 0.001;
    state_marker(&format!(
        "status=ok\nscenario=scale\nexpected={expected}\noutcomes={}\nhead={head_name}\ncurrent_scale={current_scale}\napplied_scale={applied}\nscale_changed={changed}\nrestored={restored}\n",
        state.outcomes.join(","),
    ));
    Ok(())
}

fn wait_for_manager_invalidation(
    queue: &mut EventQueue<State>,
    state: &mut State,
    manager: &ZwlrOutputManagerV1,
) -> Result<(), String> {
    let manager_id = manager.id().protocol_id();
    for _ in 0..8 {
        roundtrip(queue, state)?;
        if state.finished_manager_ids.contains(&manager_id) {
            if manager.is_alive() {
                continue;
            }
            state.invalidated_manager_ids.insert(manager_id);
            return Ok(());
        }
    }
    if !state.finished_manager_ids.contains(&manager_id) {
        return Err("manager did not receive its finished destructor event".to_string());
    }
    Err("manager remained alive after its finished destructor event".to_string())
}

fn manager_stop_scenario(queue: &mut EventQueue<State>, state: &mut State) -> Result<(), String> {
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let manager_id = manager.id().protocol_id();
    let done_before = state.done_count;
    let head_ids: HashSet<u32> = state
        .heads
        .iter()
        .map(|head| head.head.id().protocol_id())
        .collect();
    let mode_ids: HashSet<u32> = state.modes.keys().copied().collect();

    manager.stop();
    wait_for_manager_invalidation(queue, state, &manager)?;
    if !state.invalidated_manager_ids.contains(&manager_id) {
        return Err("manager proxy remained valid after its finished event".to_string());
    }
    // destructor eventのdelete_idまで処理完后、manager eventが 추가로届かないこと。
    roundtrip(queue, state)?;

    if state.done_count != done_before {
        return Err("stopped manager received an additional done event".to_string());
    }
    if state
        .heads
        .iter()
        .any(|head| head_ids.contains(&head.head.id().protocol_id()) && head.finished)
    {
        return Err("manager.stop incorrectly retired a still-present head".to_string());
    }
    if state
        .modes
        .iter()
        .any(|(mode_id, mode)| mode_ids.contains(mode_id) && mode.finished)
    {
        return Err("manager.stop incorrectly retired a still-present mode".to_string());
    }
    if state
        .heads
        .iter()
        .filter(|head| head_ids.contains(&head.head.id().protocol_id()))
        .any(|head| !head.head.is_alive())
    {
        return Err("manager.stop invalidated a still-present head resource".to_string());
    }
    for head in state
        .heads
        .iter()
        .filter(|head| head_ids.contains(&head.head.id().protocol_id()))
    {
        for mode in &head.modes {
            if !mode.is_alive() {
                return Err("manager.stop invalidated a still-present mode resource".to_string());
            }
        }
    }

    println!("fake-output-mgmt: status=ok scenario=manager-stop");
    state_marker(
        "status=ok\nscenario=manager-stop\nmanager_finished=true\nmanager_invalidated=true\nmanager_alive=false\n",
    );
    Ok(())
}

fn manager_capacity_scenario(
    queue: &mut EventQueue<State>,
    state: &mut State,
) -> Result<(), String> {
    let primary = state.manager.clone().ok_or("manager is not bound")?;
    let mut managers = vec![primary];
    managers.extend(state.capacity_managers.iter().cloned());
    if managers.len() != CAPACITY_SCENARIO_MANAGER_COUNT {
        return Err(format!(
            "manager-capacity scenario requires {CAPACITY_SCENARIO_MANAGER_COUNT} managers, got {}",
            managers.len()
        ));
    }

    let refused = managers.last().expect("manager list is not empty");
    let refused_id = refused.id().protocol_id();
    wait_for_manager_invalidation(queue, state, refused)?;
    if !state.invalidated_manager_ids.contains(&refused_id) {
        return Err("capacity-refused manager proxy remained valid after finished".to_string());
    }

    for manager in &managers[..managers.len() - 1] {
        if !manager.is_alive() {
            return Err("accepted manager was unexpectedly invalidated".to_string());
        }
    }
    if state.finished_manager_ids.len() != 1 || !state.finished_manager_ids.contains(&refused_id) {
        return Err("capacity-refused manager did not uniquely receive finished".to_string());
    }
    if state.heads.iter().any(|head| head.finished) {
        return Err("capacity-refused manager incorrectly retired a head".to_string());
    }
    if state.modes.values().any(|mode| mode.finished) {
        return Err("capacity-refused manager incorrectly retired a mode".to_string());
    }

    println!("fake-output-mgmt: status=ok scenario=manager-capacity");
    state_marker(
        "status=ok\nscenario=manager-capacity\nmanager_finished=true\nmanager_invalidated=true\nmanager_alive=false\n",
    );
    Ok(())
}

fn lifecycle(
    queue: &mut EventQueue<State>,
    state: &mut State,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let serial = state.serial.ok_or("manager serial is missing")?;
    if state.heads.len() < 2 {
        return Err("lifecycle scenario requires at least two outputs".to_string());
    }

    // Space layoutとhead位置が一致し、2つ目以降のheadが(0,0)へ
    // collapseしていないことを確認する。
    if state
        .heads
        .iter()
        .filter(|head| !head.finished)
        .all(|head| head.x == Some(0))
    {
        return Err("output head positions do not match Space layout".to_string());
    }

    // 1. 全headを有効化するvalid configurationをtestする。
    let config = manager.create_configuration(serial, qh, ());
    enable_all(&config, state, qh);
    config.test();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome(queue, state, outcome_count)?;
    if outcome != "succeeded" {
        return Err(format!("valid test returned {outcome}"));
    }
    config.destroy();
    roundtrip(queue, state)?;
    // wayland-clientの `is_alive` はserver-side delete後もclient側mapを
    // 保持するため、child headへのrequest拒否を別scenarioで検証する。

    // 2. 実際のposition変更をapplyし、configuration success、head position
    // event、manager.doneを両方受け取る。
    let done_before = state.done_count;
    let position_updates_before = state.heads[0].position_updates;
    let current_x = state.heads[0].x.ok_or("head position is missing")?;
    let current_y = state.heads[0].y.ok_or("head position is missing")?;
    let next_y = current_y.saturating_add(1);
    let config = manager.create_configuration(serial, qh, ());
    let config_heads = enable_all(&config, state, qh);
    config_heads[0].set_position(current_x, next_y);
    config.apply();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome(queue, state, outcome_count)?;
    if outcome != "succeeded" {
        return Err(format!("valid apply returned {outcome}"));
    }
    if state.done_count <= done_before {
        return Err("apply did not publish a new manager.done".to_string());
    }
    if state.heads[0].position_updates <= position_updates_before
        || state.heads[0].x != Some(current_x)
        || state.heads[0].y != Some(next_y)
    {
        return Err("apply did not publish the changed head position".to_string());
    }
    config.destroy();
    let current_serial = state
        .serial
        .ok_or("manager serial disappeared after apply")?;
    if current_serial == serial {
        return Err("manager serial did not advance after apply".to_string());
    }

    // 3. disable要求は適用可否の検査 (`test`) では `succeeded` になる。
    // 実際の切替 (apply) は `disable` scenario で確認する。
    let config = manager.create_configuration(current_serial, qh, ());
    config.disable_head(&state.heads[0].head);
    for head in state.heads.iter().skip(1) {
        config.enable_head(&head.head, qh, ());
    }
    config.test();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome(queue, state, outcome_count)?;
    if outcome != "succeeded" {
        return Err(format!("disable test returned {outcome}"));
    }
    config.destroy();

    // 4. 古いserialのconfigurationはcancelledになる。
    let config = manager.create_configuration(serial, qh, ());
    enable_all(&config, state, qh);
    config.test();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome(queue, state, outcome_count)?;
    if outcome != "cancelled" {
        return Err(format!("stale configuration returned {outcome}"));
    }
    config.destroy();

    // 5. refresh=0はunspecified custom modeとしてprotocol errorにならない。
    // hardware mode変更未実装のため最終結果はfailedになる。
    let config = manager.create_configuration(current_serial, qh, ());
    let config_heads = enable_all(&config, state, qh);
    config_heads[0].set_custom_mode(640, 480, 0);
    config.test();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome(queue, state, outcome_count)?;
    if outcome != "failed" {
        return Err(format!("custom refresh=0 configuration returned {outcome}"));
    }
    config.destroy();

    println!(
        "fake-output-mgmt: status=ok outcomes={}",
        state.outcomes.join(",")
    );
    state_marker(&format!(
        "status=ok\noutcomes={}\n",
        state.outcomes.join(",")
    ));
    Ok(())
}

/// 出力のdisable/enable来回を確認する (D-2)。
///
/// `FAKE_OUTPUT_MGMT_DISABLE_PHASE` で実行範囲を切り替える。
///
/// - `full` (既定): disable → 確認 → 再enable → 確認。
/// - `disable`: disable して確認するだけで終了する (compositor側の状態は
///   disableのまま残る)。E2Eはこの间隙に `/api/outputs` を観測する。
/// - `enable`: 既にdisable済みのheadを再enableして確認する。
///
/// 確認項目:
/// 1. headを1つdisableしてapplyし、`succeeded` を受ける。
/// 2. headのenabled stateが0になり、`wl_output` globalがWaylandから消える。
/// 3. 同じheadを再enableしてapplyし、`succeeded` を受ける。
/// 4. headのenabled stateが1へ戻り、`wl_output` globalが復活する。
fn disable_scenario(
    queue: &mut EventQueue<State>,
    state: &mut State,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let phase = env::var("FAKE_OUTPUT_MGMT_DISABLE_PHASE").unwrap_or_else(|_| "full".to_string());
    // 対象のhead (active head の並びでの添字)。既定は先頭。
    let head_index: usize = env::var("FAKE_OUTPUT_MGMT_DISABLE_HEAD_INDEX")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let serial = state.serial.ok_or("manager serial is missing")?;
    let active: Vec<usize> = state
        .heads
        .iter()
        .enumerate()
        .filter(|(_, head)| !head.finished)
        .map(|(index, _)| index)
        .collect();
    if active.is_empty() {
        return Err("disable scenario requires at least one output".to_string());
    }
    // `enable` phaseでは既にdisable済みのheadを探す (新しいclientは
    // 広告直後のhead stateでenabled=0を受け取る)。
    let target = if phase == "enable" {
        active
            .iter()
            .copied()
            .find(|index| state.heads[*index].enabled == Some(false))
            .ok_or("no disabled head was advertised to the new client")?
    } else {
        *active
            .get(head_index)
            .ok_or("disable head index is out of range")?
    };
    let target_name = state.heads[target].name.clone();
    if target_name.is_empty() {
        return Err("target head has no name".to_string());
    }

    if phase == "enable" {
        // 既にdisable済みなので、`wl_output` globalは消えている前提。
        if wl_output_is_live(state, &target_name) {
            return Err(format!(
                "wl_output global for {target_name} is still live before enable"
            ));
        }
        let config = manager.create_configuration(serial, qh, ());
        enable_active_all(&config, state, qh);
        config.apply();
        let outcome_count = state.outcomes.len();
        let outcome = wait_outcome_until(
            queue,
            state,
            outcome_count,
            std::time::Duration::from_secs(10),
        )?;
        if outcome != "succeeded" {
            return Err(format!("enable apply returned {outcome}"));
        }
        config.destroy();
        // headのenabled stateが1へ戻り、`wl_output` globalが復活するまで待つ。
        for _ in 0..100 {
            roundtrip(queue, state)?;
            let enabled = state.heads[target].enabled;
            if enabled == Some(true) && wl_output_is_live(state, &target_name) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if state.heads[target].enabled != Some(true) {
            return Err(format!(
                "re-enabled head enabled state is {:?} (expected Some(true))",
                state.heads[target].enabled
            ));
        }
        if !wl_output_is_live(state, &target_name) {
            return Err(format!(
                "wl_output global for {target_name} did not come back after enable"
            ));
        }
        println!(
            "fake-output-mgmt: status=ok scenario=disable phase=enable outcomes={}",
            state.outcomes.join(",")
        );
        state_marker(&format!(
            "status=ok\nscenario=disable\nphase=enable\noutput={target_name}\noutcomes={}\nreenabled_enabled=true\nwl_output_restored=true\n",
            state.outcomes.join(",")
        ));
        return Ok(());
    }

    // `wl_output` globalが広告済みであること (disableで消える対象)。
    if !wl_output_is_live(state, &target_name) {
        return Err(format!(
            "wl_output global for {target_name} is not advertised before disable"
        ));
    }

    // 1. targetをdisableするconfigurationをapplyする。
    let config = manager.create_configuration(serial, qh, ());
    for (index, head) in state.heads.iter().enumerate() {
        if head.finished {
            continue;
        }
        if index == target {
            config.disable_head(&head.head);
        } else {
            config.enable_head(&head.head, qh, ());
        }
    }
    config.apply();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome_until(
        queue,
        state,
        outcome_count,
        std::time::Duration::from_secs(10),
    )?;
    if outcome != "succeeded" {
        return Err(format!("disable apply returned {outcome}"));
    }
    config.destroy();

    // 2. headのenabled stateが0になり、`wl_output` globalが消えるまで待つ。
    for _ in 0..100 {
        roundtrip(queue, state)?;
        let enabled = state.heads[target].enabled;
        if enabled == Some(false) && wl_output_was_removed(state, &target_name) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if state.heads[target].enabled != Some(false) {
        return Err(format!(
            "disabled head enabled state is {:?} (expected Some(false))",
            state.heads[target].enabled
        ));
    }
    if !wl_output_was_removed(state, &target_name) {
        return Err(format!(
            "wl_output global for {target_name} was not removed after disable"
        ));
    }
    if wl_output_is_live(state, &target_name) {
        return Err(format!(
            "wl_output global for {target_name} is still live after disable"
        ));
    }

    if phase == "disable" {
        // disable状態のまま終了する。compositor側の状態はdisableのまま残る。
        println!(
            "fake-output-mgmt: status=ok scenario=disable phase=disable outcomes={}",
            state.outcomes.join(",")
        );
        state_marker(&format!(
            "status=ok\nscenario=disable\nphase=disable\noutput={target_name}\noutcomes={}\ndisabled_enabled=false\nwl_output_removed=true\n",
            state.outcomes.join(",")
        ));
        return Ok(());
    }

    // 3. targetを再enableするconfigurationをapplyする。
    let serial = state
        .serial
        .ok_or("manager serial disappeared after disable")?;
    let config = manager.create_configuration(serial, qh, ());
    enable_active_all(&config, state, qh);
    config.apply();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome_until(
        queue,
        state,
        outcome_count,
        std::time::Duration::from_secs(10),
    )?;
    if outcome != "succeeded" {
        return Err(format!("enable apply returned {outcome}"));
    }
    config.destroy();

    // 4. headのenabled stateが1へ戻り、`wl_output` globalが復活するまで待つ。
    for _ in 0..100 {
        roundtrip(queue, state)?;
        let enabled = state.heads[target].enabled;
        if enabled == Some(true) && wl_output_is_live(state, &target_name) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if state.heads[target].enabled != Some(true) {
        return Err(format!(
            "re-enabled head enabled state is {:?} (expected Some(true))",
            state.heads[target].enabled
        ));
    }
    if !wl_output_is_live(state, &target_name) {
        return Err(format!(
            "wl_output global for {target_name} did not come back after enable"
        ));
    }

    println!(
        "fake-output-mgmt: status=ok scenario=disable outcomes={}",
        state.outcomes.join(",")
    );
    state_marker(&format!(
        "status=ok\nscenario=disable\nphase=full\noutput={target_name}\noutcomes={}\ndisabled_enabled=false\nreenabled_enabled=true\nwl_output_removed=true\nwl_output_restored=true\n",
        state.outcomes.join(",")
    ));
    Ok(())
}

fn unsupported_scale_scenario(
    queue: &mut EventQueue<State>,
    state: &mut State,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let serial = state.serial.ok_or("manager serial is missing")?;
    let config = manager.create_configuration(serial, qh, ());
    let config_heads = enable_all(&config, state, qh);
    config_heads[0].set_scale(4.5);
    config.test();
    let outcome_count = state.outcomes.len();
    let outcome = wait_outcome(queue, state, outcome_count)?;
    if outcome != "failed" {
        return Err(format!("unsupported scale returned {outcome}"));
    }
    config.destroy();
    println!("fake-output-mgmt: status=failed scenario=unsupported-scale");
    state_marker("status=failed\nscenario=unsupported-scale\n");
    Ok(())
}

fn protocol_error_scenario(
    queue: &mut EventQueue<State>,
    state: &mut State,
    qh: &QueueHandle<State>,
    scenario: &str,
) -> Result<(), String> {
    let manager = state.manager.clone().ok_or("manager is not bound")?;
    let serial = state.serial.ok_or("manager serial is missing")?;
    if state.heads.len() < 2 {
        return Err("protocol-error scenario requires at least two outputs".to_string());
    }

    match scenario {
        "duplicate-head" => {
            let config = manager.create_configuration(serial, qh, ());
            config.enable_head(&state.heads[0].head, qh, ());
            config.enable_head(&state.heads[0].head, qh, ());
            expect_protocol_error(
                queue,
                state,
                "Protocol error 1 on object zwlr_output_configuration_v1@",
            )?;
        }
        "omitted-head" => {
            let config = manager.create_configuration(serial, qh, ());
            config.test();
            expect_protocol_error(
                queue,
                state,
                "Protocol error 2 on object zwlr_output_configuration_v1@",
            )?;
        }
        "already-set" => {
            let config = manager.create_configuration(serial, qh, ());
            let config_head = config.enable_head(&state.heads[0].head, qh, ());
            config_head.set_position(10, 20);
            config_head.set_position(30, 40);
            expect_protocol_error(
                queue,
                state,
                "Protocol error 1 on object zwlr_output_configuration_head_v1@",
            )?;
        }
        "already-used" => {
            let config = manager.create_configuration(serial, qh, ());
            enable_all(&config, state, qh);
            config.test();
            let outcome_count = state.outcomes.len();
            let outcome = wait_outcome(queue, state, outcome_count)?;
            if outcome != "succeeded" {
                return Err(format!("initial test returned {outcome}"));
            }
            config.enable_head(&state.heads[0].head, qh, ());
            expect_protocol_error(
                queue,
                state,
                "Protocol error 3 on object zwlr_output_configuration_v1@",
            )?;
        }
        "invalid-scale" => {
            let config = manager.create_configuration(serial, qh, ());
            let config_head = config.enable_head(&state.heads[0].head, qh, ());
            config_head.set_scale(0.0);
            expect_protocol_error(
                queue,
                state,
                "Protocol error 5 on object zwlr_output_configuration_head_v1@",
            )?;
        }
        "negative-scale" => {
            let config = manager.create_configuration(serial, qh, ());
            let config_head = config.enable_head(&state.heads[0].head, qh, ());
            config_head.set_scale(-1.0);
            expect_protocol_error(
                queue,
                state,
                "Protocol error 5 on object zwlr_output_configuration_head_v1@",
            )?;
        }
        "invalid-custom-size" => {
            let config = manager.create_configuration(serial, qh, ());
            let config_head = config.enable_head(&state.heads[0].head, qh, ());
            config_head.set_custom_mode(0, 480, 60_000);
            expect_protocol_error(
                queue,
                state,
                "Protocol error 3 on object zwlr_output_configuration_head_v1@",
            )?;
        }
        "negative-refresh" => {
            let config = manager.create_configuration(serial, qh, ());
            let config_head = config.enable_head(&state.heads[0].head, qh, ());
            config_head.set_custom_mode(640, 480, -1);
            expect_protocol_error(
                queue,
                state,
                "Protocol error 3 on object zwlr_output_configuration_head_v1@",
            )?;
        }
        "second-apply" => {
            let config = manager.create_configuration(serial, qh, ());
            enable_all(&config, state, qh);
            config.apply();
            let outcome_count = state.outcomes.len();
            let outcome = wait_outcome(queue, state, outcome_count)?;
            if outcome != "succeeded" {
                return Err(format!("initial apply returned {outcome}"));
            }
            config.apply();
            expect_protocol_error(
                queue,
                state,
                "Protocol error 3 on object zwlr_output_configuration_v1@",
            )?;
        }
        "config-destroy" => {
            let config = manager.create_configuration(serial, qh, ());
            let config_head = config.enable_head(&state.heads[0].head, qh, ());
            config.destroy();
            roundtrip(queue, state)?;
            // server-side child destroy後は、旧config headへのrequestが
            // invalid objectになる。
            config_head.set_position(1, 2);
            expect_protocol_error(queue, state, "Invalid argument")?;
        }
        "foreign-mode" => {
            let foreign_mode = state.heads[1]
                .modes
                .first()
                .ok_or("second head has no advertised mode")?;
            let config = manager.create_configuration(serial, qh, ());
            let config_head = config.enable_head(&state.heads[0].head, qh, ());
            config_head.set_mode(foreign_mode);
            expect_protocol_error(
                queue,
                state,
                "Protocol error 2 on object zwlr_output_configuration_head_v1@",
            )?;
        }
        "foreign-manager-mode" => {
            let secondary = state
                .secondary_manager
                .clone()
                .ok_or("secondary output manager is not bound")?;
            let primary_id = manager.id().protocol_id();
            let secondary_id = secondary.id().protocol_id();
            let mut primary_head = None;
            let mut foreign_mode = None;
            for _ in 0..8 {
                roundtrip(queue, state)?;
                primary_head = state
                    .heads
                    .iter()
                    .find(|head| head.manager_id == primary_id && !head.finished)
                    .map(|head| head.head.clone());
                foreign_mode = state
                    .heads
                    .iter()
                    .find(|head| head.manager_id == secondary_id && !head.finished)
                    .and_then(|head| head.modes.first().cloned());
                if primary_head.is_some() && foreign_mode.is_some() {
                    break;
                }
            }
            let primary_head = primary_head.ok_or("primary manager head is missing")?;
            let foreign_mode =
                foreign_mode.ok_or("secondary manager head has no advertised mode")?;
            let config = manager.create_configuration(serial, qh, ());
            let config_head = config.enable_head(&primary_head, qh, ());
            // 同じoutputのmodeでも、別managerの別head objectが広告した
            // modeはcurrent configuration headのmodeではない。
            config_head.set_mode(&foreign_mode);
            expect_protocol_error(
                queue,
                state,
                "Protocol error 2 on object zwlr_output_configuration_head_v1@",
            )?;
        }
        _ => return Err(format!("unknown scenario {scenario:?}")),
    }

    println!("fake-output-mgmt: status=protocol-error scenario={scenario}");
    state_marker(&format!("status=protocol-error\nscenario={scenario}\n"));
    Ok(())
}

fn disconnect_rebind() -> Result<(), String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let cycles = env::var("FAKE_OUTPUT_MGMT_DISCONNECT_CYCLES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(70);
    for cycle in 0..cycles {
        let status = Command::new(&executable)
            .env("FAKE_OUTPUT_MGMT_SCENARIO", "bind-once")
            .env_remove("FAKE_OUTPUT_MGMT_STATE")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|error| format!("failed to start disconnect child {cycle}: {error}"))?;
        if !status.success() {
            return Err(format!(
                "disconnect child {cycle} failed before the server record limit"
            ));
        }
    }

    // 切断 childがserver recordとして残ると、record上限に達した後の
    // clientはdoneを受け取れない。別connectionでbindし直すことで検証する。
    let conn =
        Connection::connect_to_env().map_err(|error| format!("connect to Wayland: {error}"))?;
    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = State::default();
    wait_initial(&mut queue, &mut state)?;

    println!("fake-output-mgmt: status=ok disconnect_cycles={cycles}");
    state_marker(&format!("status=ok\ndisconnect_cycles={cycles}\n"));
    Ok(())
}

fn run() -> Result<(), String> {
    let scenario = env::var("FAKE_OUTPUT_MGMT_SCENARIO").unwrap_or_else(|_| "readback".to_string());
    let conn =
        Connection::connect_to_env().map_err(|error| format!("connect to Wayland: {error}"))?;
    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = State::default();

    wait_initial(&mut queue, &mut state)?;
    match scenario.as_str() {
        "readback" => {
            for head in &state.heads {
                // 切断済み (finished) head は区別できるようにする。
                // 実機計測スクリプトは active head だけを数える。
                println!(
                    "fake-output-mgmt: head={}{}",
                    if head.name.is_empty() {
                        "<unnamed>"
                    } else {
                        &head.name
                    },
                    if head.finished { " (finished)" } else { "" }
                );
                for mode in &head.modes {
                    let info = state.modes.get(&mode.id().protocol_id());
                    let size = match (
                        info.and_then(|mode| mode.width),
                        info.and_then(|mode| mode.height),
                    ) {
                        (Some(w), Some(h)) => format!("{w}x{h}"),
                        _ => "?".to_string(),
                    };
                    let current = if head.current_mode.as_ref() == Some(&mode.id()) {
                        " current"
                    } else {
                        ""
                    };
                    println!("fake-output-mgmt:   mode={size}{current}");
                }
            }
            state_marker(&format!("status=ok\nheads={}\n", state.heads.len()));
        }
        "lifecycle" => lifecycle(&mut queue, &mut state, &qh)?,
        "disable" => disable_scenario(&mut queue, &mut state, &qh)?,
        "hotplug" => hotplug_scenario(&mut queue, &mut state, &qh)?,
        "resize" => resize_scenario(&mut queue, &mut state)?,
        "mode-change" => mode_change_scenario(&mut queue, &mut state, &qh)?,
        "transform" => transform_scenario(&mut queue, &mut state, &qh)?,
        "scale-change" => scale_change_scenario(&mut queue, &mut state, &qh)?,
        "manager-stop" => manager_stop_scenario(&mut queue, &mut state)?,
        "manager-capacity" => manager_capacity_scenario(&mut queue, &mut state)?,
        "bind-once" => {
            state_marker(&format!("status=ok\nheads={}\n", state.heads.len()));
        }
        "disconnect-rebind" => disconnect_rebind()?,
        "unsupported-scale" => unsupported_scale_scenario(&mut queue, &mut state, &qh)?,
        "duplicate-head"
        | "omitted-head"
        | "already-set"
        | "already-used"
        | "invalid-scale"
        | "negative-scale"
        | "invalid-custom-size"
        | "negative-refresh"
        | "second-apply"
        | "config-destroy"
        | "foreign-mode"
        | "foreign-manager-mode" => {
            protocol_error_scenario(&mut queue, &mut state, &qh, &scenario)?
        }
        _ => return Err(format!("unknown scenario {scenario:?}")),
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("fake-output-mgmt: failed: {error}");
        std::process::exit(1);
    }
}
