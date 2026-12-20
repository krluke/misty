//! テスト用の ext-workspace-v1 クライアント。
//!
//! Misty の `ext_workspace_manager_v1` を bind し、workspace group / workspace
//! handle のイベントを JSON 状態ファイルへ書き出す。control file に ws 名を
//! 書くと対応する workspace へ `activate` を送る (E2E 用)。
//!
//! 使い方:
//!   WAYLAND_DISPLAY=wayland-misty-0 \
//!   FAKE_EXT_WORKSPACE_STATE=/tmp/fake-ext-workspace.state \
//!   cargo run --example fake-ext-workspace
//!
//! 環境変数:
//! - `FAKE_EXT_WORKSPACE_STATE`: 状態 JSON の出力先
//!   (既定 `/tmp/fake-ext-workspace.state`)
//! - `FAKE_EXT_WORKSPACE_CONTROL`: control file path。内容が
//!   `activate:<name>` / `stop` のときに一度だけ実行する (任意)。
//! - `FAKE_EXT_WORKSPACE_TIMEOUT_SECONDS`: 自動終了までの秒数 (既定 30)

use std::{
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use serde_json::json;
use wayland_client::{
    backend::ObjectId,
    delegate_noop,
    protocol::{wl_output, wl_registry},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};

#[derive(Default)]
struct WorkspaceEntry {
    proxy: Option<ExtWorkspaceHandleV1>,
    id: String,
    name: String,
    coordinates: Vec<u32>,
    state_bits: u32,
    capabilities: u32,
    removed: bool,
}

#[derive(Default)]
struct State {
    manager: Option<ExtWorkspaceManagerV1>,
    group: Option<ExtWorkspaceGroupHandleV1>,
    bound_outputs: Vec<wl_output::WlOutput>,
    outputs: Vec<wl_output::WlOutput>,
    workspaces: Vec<WorkspaceEntry>,
    group_capabilities: u32,
    assigned_workspaces: Vec<ObjectId>,
    done_count: u32,
    manager_finished: bool,
    activated: Option<String>,
    last_control: Option<String>,
    error: Option<String>,
}

fn w_enum_bits<T: Copy + Into<u32>>(value: WEnum<T>) -> u32 {
    match value {
        WEnum::Value(v) => v.into(),
        WEnum::Unknown(raw) => raw,
    }
}

fn entry_by_proxy(state: &mut State, object_id: ObjectId) -> Option<&mut WorkspaceEntry> {
    state.workspaces.iter_mut().find(|entry| {
        entry
            .proxy
            .as_ref()
            .is_some_and(|proxy| proxy.id() == object_id)
    })
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
            ..
        } = event
        {
            match interface.as_str() {
                "ext_workspace_manager_v1" if state.manager.is_none() => {
                    let manager =
                        registry.bind::<ExtWorkspaceManagerV1, _, _>(name, version.min(1), qh, ());
                    state.manager = Some(manager);
                }
                "wl_output" => {
                    let output =
                        registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
                    state.bound_outputs.push(output);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _manager: &ExtWorkspaceManagerV1,
        event: ext_workspace_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_manager_v1::Event::WorkspaceGroup { workspace_group } => {
                state.group = Some(workspace_group);
            }
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                state.workspaces.push(WorkspaceEntry {
                    proxy: Some(workspace),
                    ..Default::default()
                });
            }
            ext_workspace_manager_v1::Event::Done => {
                state.done_count = state.done_count.saturating_add(1);
            }
            ext_workspace_manager_v1::Event::Finished => {
                state.manager_finished = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        _group: &ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_group_handle_v1::Event::Capabilities { capabilities } => {
                state.group_capabilities = w_enum_bits(capabilities);
            }
            ext_workspace_group_handle_v1::Event::OutputEnter { output } => {
                if !state.outputs.iter().any(|known| known.id() == output.id()) {
                    state.outputs.push(output);
                }
            }
            ext_workspace_group_handle_v1::Event::OutputLeave { output } => {
                state.outputs.retain(|known| known.id() != output.id());
            }
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { workspace } => {
                if !state.assigned_workspaces.contains(&workspace.id()) {
                    state.assigned_workspaces.push(workspace.id());
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => {
                state.assigned_workspaces.retain(|id| id != &workspace.id());
            }
            ext_workspace_group_handle_v1::Event::Removed => {
                state.group = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        workspace: &ExtWorkspaceHandleV1,
        event: ext_workspace_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_handle_v1::Event::Id { id } => {
                if let Some(entry) = entry_by_proxy(state, workspace.id()) {
                    entry.id = id;
                }
            }
            ext_workspace_handle_v1::Event::Name { name } => {
                if let Some(entry) = entry_by_proxy(state, workspace.id()) {
                    entry.name = name;
                }
            }
            ext_workspace_handle_v1::Event::Coordinates { coordinates } => {
                let values = coordinates
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|bytes| u32::from_ne_bytes(*bytes))
                    .collect::<Vec<_>>();
                if let Some(entry) = entry_by_proxy(state, workspace.id()) {
                    entry.coordinates = values;
                }
            }
            ext_workspace_handle_v1::Event::State { state: value } => {
                if let Some(entry) = entry_by_proxy(state, workspace.id()) {
                    entry.state_bits = w_enum_bits(value);
                }
            }
            ext_workspace_handle_v1::Event::Capabilities { capabilities } => {
                if let Some(entry) = entry_by_proxy(state, workspace.id()) {
                    entry.capabilities = w_enum_bits(capabilities);
                }
            }
            ext_workspace_handle_v1::Event::Removed => {
                if let Some(entry) = entry_by_proxy(state, workspace.id()) {
                    entry.removed = true;
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_output::WlOutput);

fn write_state(path: &PathBuf, state: &State) {
    let workspaces: Vec<serde_json::Value> = state
        .workspaces
        .iter()
        .map(|entry| {
            json!({
                "id": entry.id,
                "name": entry.name,
                "coordinates": entry.coordinates,
                "state": entry.state_bits,
                "active": entry.state_bits & 1 != 0,
                "capabilities": entry.capabilities,
                "removed": entry.removed,
            })
        })
        .collect();
    let value = json!({
        "manager_bound": state.manager.is_some(),
        "manager_finished": state.manager_finished,
        "group_created": state.group.is_some(),
        "group_capabilities": state.group_capabilities,
        "outputs": state.outputs.iter().map(|o| o.id().protocol_id()).collect::<Vec<_>>(),
        "assigned_workspaces": state.assigned_workspaces.iter().map(|id| id.protocol_id()).collect::<Vec<_>>(),
        "workspaces": workspaces,
        "done_count": state.done_count,
        "activated": state.activated,
        "error": state.error,
    });
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into());
    let temporary = path.with_extension(format!("tmp.{}", std::process::id()));
    if fs::write(&temporary, text).is_ok() {
        let _ = fs::rename(&temporary, path);
    }
}

fn main() {
    let state_path = PathBuf::from(
        env::var("FAKE_EXT_WORKSPACE_STATE")
            .unwrap_or_else(|_| "/tmp/fake-ext-workspace.state".to_string()),
    );
    let control_path = env::var("FAKE_EXT_WORKSPACE_CONTROL")
        .ok()
        .map(PathBuf::from);
    let timeout = env::var("FAKE_EXT_WORKSPACE_TIMEOUT_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30);

    let connection = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(error) => {
            eprintln!("fake-ext-workspace: connect failed: {error}");
            std::process::exit(1);
        }
    };
    let display = connection.display();
    let mut queue: EventQueue<State> = connection.new_event_queue();
    let qh = queue.handle();
    let mut state = State::default();
    let _registry = display.get_registry(&qh, ());

    // bind 直後の初期イベント群と、後から届く wl_output bind イベントを処理する。
    let _ = queue.roundtrip(&mut state);
    let _ = queue.roundtrip(&mut state);
    if state.manager.is_none() {
        state.error = Some("ext_workspace_manager_v1 global not found".into());
    }
    write_state(&state_path, &state);

    let deadline = Instant::now() + Duration::from_secs(timeout);
    while Instant::now() < deadline {
        if let Some(control) = control_path.as_ref() {
            if let Ok(raw) = fs::read_to_string(control) {
                let command = raw.trim().to_string();
                if !command.is_empty() && state.last_control.as_deref() != Some(command.as_str()) {
                    state.last_control = Some(command.clone());
                    if command == "stop" {
                        if let Some(manager) = state.manager.as_ref() {
                            manager.stop();
                        }
                    } else {
                        let target = command
                            .strip_prefix("activate:")
                            .unwrap_or(command.as_str())
                            .to_string();
                        let proxy = state
                            .workspaces
                            .iter()
                            .find(|entry| entry.name == target || entry.id == target)
                            .and_then(|entry| entry.proxy.clone());
                        match proxy {
                            Some(workspace) => {
                                workspace.activate();
                                state.activated = Some(target);
                            }
                            None => {
                                state.error = Some(format!("workspace '{target}' not advertised"));
                            }
                        }
                    }
                    let _ = queue.roundtrip(&mut state);
                    write_state(&state_path, &state);
                    continue;
                }
            }
        }
        let _ = queue.roundtrip(&mut state);
        write_state(&state_path, &state);
        std::thread::sleep(Duration::from_millis(50));
    }
    if state.error.is_some() {
        std::process::exit(1);
    }
}
