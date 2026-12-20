//! ext-workspace-v1 (staging)。
//!
//! Waybar の `ext/workspaces` モジュール等へワークスペース一覧と状態を公開し、
//! クライアントからの `activate` 要求で `Misty.setWorkspace()` 相当の切り替えを行う。
//! Misty は既定でワークスペース 0..9 を固定公開し、WM で実際に使われている
//! インデックスや現在の active workspace が範囲外なら動的に追加する。
//! 座標は 1 次元 (workspace index) として通知する。

use std::collections::{BTreeSet, HashMap};

use smithay::reexports::{
    wayland_protocols::ext::workspace::v1::server::{
        ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
        ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
        ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
    },
    wayland_server::{
        backend::ClientId, protocol::wl_output::WlOutput, Client, DataInit, Dispatch,
        DisplayHandle, GlobalDispatch, New, Resource,
    },
};

use crate::MistyState;

/// プロトコルバージョン。現行 ext-workspace-v1 は version 1 のみ。
const VERSION: u32 = 1;

/// 常に広告するワークスペース数 (index 0..9)。
const DEFAULT_WORKSPACE_COUNT: u32 = 10;

/// manager 1 接続あたりのサーバー側状態。
struct ManagerRecord {
    client_id: ClientId,
    manager: ExtWorkspaceManagerV1,
    group: ExtWorkspaceGroupHandleV1,
    /// この group に `output_enter` 済みのクライアント側 wl_output。
    outputs: Vec<WlOutput>,
    /// workspace index → クライアント側 handle resource。
    workspaces: HashMap<u32, ExtWorkspaceHandleV1>,
}

/// workspace handle のユーザーデータ (`activate` 要求の対象 index)。
#[derive(Debug, Clone, Copy)]
pub(crate) struct WorkspaceHandleData {
    pub(crate) index: u32,
}

/// ext-workspace-v1 グローバルと bound manager の状態。
pub(crate) struct WorkspaceState {
    #[allow(dead_code)]
    global: smithay::reexports::wayland_server::backend::GlobalId,
    managers: Vec<ManagerRecord>,
    /// 直近で通知した active workspace index。
    last_active: Option<u32>,
}

impl WorkspaceState {
    /// グローバルを登録する。
    pub(crate) fn new(display: &DisplayHandle) -> Self {
        let global = display.create_global::<MistyState, ExtWorkspaceManagerV1, _>(VERSION, ());
        Self {
            global,
            managers: Vec::new(),
            last_active: None,
        }
    }

    /// グローバル ID (テスト・診断用)。
    #[allow(dead_code)]
    pub(crate) fn global(&self) -> smithay::reexports::wayland_server::backend::GlobalId {
        self.global.clone()
    }
}

/// 公開する workspace index の集合 (固定 0..9 + used + active)。
fn desired_workspaces(active: u32, used: &[u32]) -> Vec<u32> {
    let mut set: BTreeSet<u32> = (0..DEFAULT_WORKSPACE_COUNT).collect();
    set.insert(active);
    set.extend(used.iter().copied());
    set.into_iter().collect()
}

fn workspace_state(active: u32, index: u32) -> ext_workspace_handle_v1::State {
    if index == active {
        ext_workspace_handle_v1::State::Active
    } else {
        ext_workspace_handle_v1::State::empty()
    }
}

/// 1 つの workspace handle を作り、初期イベント群を送る。
fn create_workspace_resource(
    client: &Client,
    dh: &DisplayHandle,
    manager: &ExtWorkspaceManagerV1,
    group: &ExtWorkspaceGroupHandleV1,
    index: u32,
    active: u32,
) -> Option<ExtWorkspaceHandleV1> {
    let workspace = client
        .create_resource::<ExtWorkspaceHandleV1, WorkspaceHandleData, MistyState>(
            dh,
            VERSION,
            WorkspaceHandleData { index },
        )
        .ok()?;
    manager.workspace(&workspace);
    workspace.id(format!("workspace-{index}"));
    workspace.name(index.to_string());
    workspace.coordinates(index.to_ne_bytes().to_vec());
    workspace.state(workspace_state(active, index));
    workspace.capabilities(ext_workspace_handle_v1::WorkspaceCapabilities::Activate);
    group.workspace_enter(&workspace);
    Some(workspace)
}

/// manager bind 直後に group と全 workspace をそのクライアントへ広告する。
pub(crate) fn bind_manager(
    state: &mut MistyState,
    dh: &DisplayHandle,
    client: &Client,
    manager: ExtWorkspaceManagerV1,
) {
    let active = state.wm.active_workspace;
    let desired = desired_workspaces(active, &state.wm.used_workspaces());
    let mut outputs = Vec::new();
    for output in state.space.outputs() {
        for wl_output in output.client_outputs(client) {
            outputs.push(wl_output);
        }
    }
    let Ok(group) =
        client.create_resource::<ExtWorkspaceGroupHandleV1, (), MistyState>(dh, VERSION, ())
    else {
        manager.finished();
        return;
    };
    manager.workspace_group(&group);
    group.capabilities(ext_workspace_group_handle_v1::GroupCapabilities::empty());
    for wl_output in &outputs {
        group.output_enter(wl_output);
    }
    let mut workspaces = HashMap::new();
    for index in desired {
        if let Some(ws) = create_workspace_resource(client, dh, &manager, &group, index, active) {
            workspaces.insert(index, ws);
        }
    }
    manager.done();
    state
        .protocols
        .workspace_state
        .managers
        .push(ManagerRecord {
            client_id: client.id(),
            manager,
            group,
            outputs,
            workspaces,
        });
    state.protocols.workspace_state.last_active = Some(active);
}

/// クライアントが wl_output を bind した直後、その client の group へ
/// `output_enter` を通知する。manager が wl_output より先に bind された
/// レジストリ順序でも group が出力に紐付くようにする。
pub(crate) fn on_output_bound(state: &mut MistyState, wl_output: &WlOutput) {
    let Some(client) = wl_output.client() else {
        return;
    };
    let client_id = client.id();
    for record in state.protocols.workspace_state.managers.iter_mut() {
        if record.client_id != client_id || !record.manager.is_alive() || !record.group.is_alive() {
            continue;
        }
        if record.outputs.iter().any(|o| o.id() == wl_output.id()) {
            continue;
        }
        record.outputs.push(wl_output.clone());
        record.group.output_enter(wl_output);
        record.manager.done();
    }
}

/// active workspace や used workspace の変化を bound client へ反映する。
pub(crate) fn sync(state: &mut MistyState) {
    // 通常のセッション (ワークスペースクライアント未接続) では毎周の
    // アロケーションを避ける。
    if state.protocols.workspace_state.managers.is_empty() {
        return;
    }
    let active = state.wm.active_workspace;
    let active_changed = state.protocols.workspace_state.last_active != Some(active);
    let desired = desired_workspaces(active, &state.wm.used_workspaces());
    let dh = state.display_handle.clone();
    {
        let managers = &mut state.protocols.workspace_state.managers;
        managers.retain(|record| record.manager.is_alive());
        for record in managers.iter_mut() {
            if !record.group.is_alive() {
                continue;
            }
            let Some(client) = record.manager.client() else {
                continue;
            };
            let mut done = false;
            for &index in &desired {
                if record
                    .workspaces
                    .get(&index)
                    .is_some_and(|workspace| workspace.is_alive())
                {
                    continue;
                }
                if let Some(workspace) = create_workspace_resource(
                    &client,
                    &dh,
                    &record.manager,
                    &record.group,
                    index,
                    active,
                ) {
                    record.workspaces.insert(index, workspace);
                    done = true;
                }
            }
            if active_changed {
                for (&index, workspace) in &record.workspaces {
                    if !workspace.is_alive() {
                        continue;
                    }
                    workspace.state(workspace_state(active, index));
                }
                done = true;
            }
            if done {
                record.manager.done();
            }
        }
    }
    state.protocols.workspace_state.last_active = Some(active);
}

/// `ext_workspace_handle_v1.activate` を通常の workspace 切り替えへ適用する。
fn activate_workspace(state: &mut MistyState, index: u32) {
    if state.wm.active_workspace == index {
        return;
    }
    state.wm.set_workspace(index);
    crate::layout::restore_wm_visible(state);
    state.layout_dirty = true;
    state.redraw_dirty = true;
    state.session_dirty = true;
    tracing::info!("ext-workspace: activated workspace {index}");
    sync(state);
}

/// manager へ destructor event を送り、server-side resource を破棄する。
fn finish_manager(dh: &DisplayHandle, manager: &ExtWorkspaceManagerV1) {
    manager.finished();
    if manager.is_alive() {
        if let Err(error) = dh
            .backend_handle()
            .destroy_object::<MistyState>(&manager.id())
        {
            tracing::debug!("ext-workspace resource destroy failed: {error:?}");
        }
    }
}

impl GlobalDispatch<ExtWorkspaceManagerV1, ()> for MistyState {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        bind_manager(state, dh, client, manager);
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for MistyState {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &ExtWorkspaceManagerV1,
        request: ext_workspace_manager_v1::Request,
        _data: &(),
        dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_workspace_manager_v1::Request::Commit => {}
            ext_workspace_manager_v1::Request::Stop => {
                let manager_id = manager.id();
                finish_manager(dh, manager);
                state
                    .protocols
                    .workspace_state
                    .managers
                    .retain(|record| record.manager.id() != manager_id);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for MistyState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _group: &ExtWorkspaceGroupHandleV1,
        _request: ext_workspace_group_handle_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        // create_workspace は capability を広告しないため無視する。
    }
}

impl Dispatch<ExtWorkspaceHandleV1, WorkspaceHandleData> for MistyState {
    fn request(
        state: &mut Self,
        _client: &Client,
        workspace: &ExtWorkspaceHandleV1,
        request: ext_workspace_handle_v1::Request,
        data: &WorkspaceHandleData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_workspace_handle_v1::Request::Activate => {
                activate_workspace(state, data.index);
            }
            ext_workspace_handle_v1::Request::Destroy => {
                for record in state.protocols.workspace_state.managers.iter_mut() {
                    if record
                        .workspaces
                        .get(&data.index)
                        .is_some_and(|ws| Resource::id(ws) == Resource::id(workspace))
                    {
                        record.workspaces.remove(&data.index);
                    }
                }
            }
            // deactivate / assign / remove は capability 未広告のため無視する。
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desired_workspaces_always_include_defaults_and_dynamic_indices() {
        let list = desired_workspaces(12, &[3, 12, 20]);
        assert_eq!(list, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 20]);
    }

    #[test]
    fn workspace_state_marks_only_active() {
        assert_eq!(
            workspace_state(2, 2),
            ext_workspace_handle_v1::State::Active
        );
        assert_eq!(
            workspace_state(2, 1),
            ext_workspace_handle_v1::State::empty()
        );
    }
}
