//! 外部 managed client (browser 等) の起動・監視・出力固定 (E-9)。
//!
//! `NEXUS_EXTERNAL_CLIENT_CMD` にコマンドラインを設定すると、compositor
//! 起動後にそのコマンドを Wayland クライアントとして起動し、
//!
//! - 出力固定 (`NEXUS_EXTERNAL_CLIENT_OUTPUT`): 窓を指定出力へ置く
//! - fullscreen (`NEXUS_EXTERNAL_CLIENT_FULLSCREEN=1`): 窓を全画面化
//! - 自動再起動 (`NEXUS_EXTERNAL_CLIENT_RESPAWN=1`、既定1): プロセス終了や
//!   窓クローズ (Ctrl+W 等) で窓が消えたら自動で再起動する
//!
//! これにより「kiosk モードの browser を dashboard として常駐させる」
//! 構成が設定だけで成立する (p5.js / Three.js は browser 側の責務のまま)。
//!
//! 障害隔離: browser は独立プロセスであり、クラッシュしても compositor は
//! 無傷。respawn ポリシーに従い自動で立ち上げ直す。

use std::time::{Duration, Instant};

use super::NexusState;
use crate::windows::{window_title_appid, window_wl_surface};

/// 再起動のクールダウン (クラッシュループでもスパムしない)。
const RESPAWN_COOLDOWN: Duration = Duration::from_secs(3);

/// 設定 (`NEXUS_EXTERNAL_CLIENT_*` 環境変数から解決)。
#[derive(Debug, Clone)]
pub(crate) struct ExternalClientSpec {
    /// 起動コマンドライン (shell 経由せず split_argv で分割)。
    pub argv: Vec<String>,
    /// 窓を固定する出力名 (未指定は通常のレイアウト割当に従う)。
    pub output: Option<String>,
    /// プロセス終了・窓クローズ時に自動再起動するか (既定 true)。
    pub respawn: bool,
    /// 窓を fullscreen 化するか (既定 false)。
    pub fullscreen: bool,
    /// 窓同定のための appId/title 部分一致 (既定 = prog 名)。
    pub match_hint: String,
}

/// 実行状態。
#[derive(Debug, Default)]
pub(crate) struct ExternalClientState {
    /// 設定。`NEXUS_EXTERNAL_CLIENT_CMD` 未設定なら None (機能無効)。
    pub spec: Option<ExternalClientSpec>,
    /// 設定を環境変数から解決済みか (遅延解決の1回ガード)。
    pub resolved: bool,
    /// 起動した子プロセス。
    pub child: Option<std::process::Child>,
    /// 直前の再起動時刻 (クールダウン用)。
    pub last_respawn: Option<Instant>,
    /// 同定した窓のID (未検出は None)。
    pub window_id: Option<u32>,
}

/// 環境変数から設定を解決する。`NEXUS_EXTERNAL_CLIENT_CMD` 未設定・空文字は
/// None (機能無効)。
pub(crate) fn resolve_spec() -> Option<ExternalClientSpec> {
    let cmd = std::env::var("NEXUS_EXTERNAL_CLIENT_CMD")
        .unwrap_or_default()
        .trim()
        .to_string();
    if cmd.is_empty() {
        return None;
    }
    let argv = crate::js::split_argv(&cmd);
    if argv.is_empty() {
        tracing::warn!("NEXUS_EXTERNAL_CLIENT_CMD: empty command, disabled");
        return None;
    }
    let output = std::env::var("NEXUS_EXTERNAL_CLIENT_OUTPUT")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let respawn = std::env::var("NEXUS_EXTERNAL_CLIENT_RESPAWN")
        .ok()
        .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(true);
    let fullscreen = std::env::var("NEXUS_EXTERNAL_CLIENT_FULLSCREEN")
        .ok()
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let match_hint = std::env::var("NEXUS_EXTERNAL_CLIENT_MATCH")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| argv[0].rsplit('/').next().unwrap_or(&argv[0]).to_string());
    let spec = ExternalClientSpec {
        argv,
        output,
        respawn,
        fullscreen,
        match_hint,
    };
    tracing::info!(
        "external client: enabled (cmd={} output={:?} respawn={} fullscreen={} match={:?})",
        cmd,
        spec.output,
        spec.respawn,
        spec.fullscreen,
        spec.match_hint
    );
    Some(spec)
}

/// 設定を遅延解決して state へ格納する (初回 tick 時)。
fn ensure_spec(state: &mut NexusState) {
    if state.external.spec.is_none() && !state.external.resolved {
        state.external.resolved = true;
        state.external.spec = resolve_spec();
    }
}

/// 窓が spec の match_hint に一致するか。
fn matches_hint(_state: &NexusState, window: &smithay::desktop::Window, hint: &str) -> bool {
    let (title, app_id) = window_title_appid(window);
    app_id.to_lowercase().contains(&hint.to_lowercase())
        || title.to_lowercase().contains(&hint.to_lowercase())
}

/// 外部 client の窓を探す (space 上の live 窓のみ)。
fn find_window(state: &NexusState, hint: &str) -> Option<(u32, smithay::desktop::Window)> {
    for window in state.space.elements().cloned().collect::<Vec<_>>() {
        let Some(surface) = window_wl_surface(&window) else {
            continue;
        };
        let Some(id) = state.windows.window_ids.get(&surface).copied() else {
            continue;
        };
        if matches_hint(state, &window, hint) {
            return Some((id, window));
        }
    }
    None
}

/// 外部 client を起動する (spawn_argv と同じ契約: WAYLAND_DISPLAY 等を設定)。
fn spawn_child(state: &mut NexusState, spec: &ExternalClientSpec) {
    let Some((prog, args)) = spec.argv.split_first() else {
        return;
    };
    let mut command = std::process::Command::new(prog);
    command
        .args(args)
        .env("WAYLAND_DISPLAY", &state.socket_name)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(home) = std::env::var_os("HOME") {
        command.current_dir(home);
    }
    // XWayland 稼働中は X11 クライアントも繋げられるように渡す。
    if let Some(x11) = state.xwayland.as_ref() {
        command.env("DISPLAY", x11.display_string());
        if let Some(auth) = x11.xauthority.as_ref() {
            command.env("XAUTHORITY", auth);
        }
    }
    match command.spawn() {
        Ok(child) => {
            tracing::info!("external client: spawned {} (pid={})", prog, child.id());
            state.external.child = Some(child);
            state.external.last_respawn = Some(Instant::now());
            state.external.window_id = None;
        }
        Err(e) => {
            tracing::warn!("external client: spawn {prog} failed: {e}");
            state.external.last_respawn = Some(Instant::now());
        }
    }
}

/// 窓を fullscreen 化する (Wayland toplevel は state 設定、X11 は API)。
fn set_fullscreen(state: &mut NexusState, window: &smithay::desktop::Window) {
    if let Some(tl) = window.toplevel() {
        let (w, h) = state
            .external
            .spec
            .as_ref()
            .and_then(|spec| spec.output.as_deref())
            .and_then(|name| {
                state
                    .space
                    .outputs()
                    .find(|o| o.name() == name)
                    .map(crate::outputs::logical_size)
            })
            .or_else(|| {
                crate::layout::active_output(state).map(|o| crate::outputs::logical_size(&o))
            })
            .unwrap_or((1920, 1080));
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
        tl.with_pending_state(|s| {
            s.states.set(xdg_toplevel::State::Fullscreen);
            s.size = Some((w.max(1), h.max(1)).into());
        });
        tl.send_configure();
        state.layout_dirty = true;
        tracing::info!("external client: window を fullscreen 化しました ({w}x{h})");
    } else if let Some(x11) = window.x11_surface() {
        let _ = x11.set_fullscreen(true);
    }
}

/// 毎周処理: プロセス監視・再起動・窓同定・出力固定・fullscreen。
pub(crate) fn tick(state: &mut NexusState) {
    ensure_spec(state);
    let Some(spec) = state.external.spec.clone() else {
        return;
    };

    // 1) 子プロセスの状態確認。
    let mut child_exited = false;
    if let Some(mut child) = state.external.child.take() {
        match child.try_wait() {
            Ok(Some(status)) => {
                tracing::info!("external client: プロセスが終了しました: {status}");
                child_exited = true;
                // 回収済み (child は take で消えたまま)。
            }
            Ok(None) => {
                state.external.child = Some(child);
            }
            Err(e) => {
                tracing::warn!("external client: try_wait 失敗: {e}");
                state.external.child = Some(child);
            }
        }
    }

    // 2) 窓の同定。見つかれば pin + fullscreen を1回だけ適用する。
    if let Some((id, window)) = find_window(state, &spec.match_hint) {
        if state.external.window_id != Some(id) {
            state.external.window_id = Some(id);
            if let Some(output) = &spec.output {
                state.windows.pinned_outputs.insert(id, output.clone());
                state.layout_dirty = true;
                tracing::info!("external client: window id={id} を出力 {output} へ固定しました");
            }
            if spec.fullscreen {
                set_fullscreen(state, &window);
            }
        }
    } else if let Some(seen) = state.external.window_id {
        // かつて同定した窓が消えた (Ctrl+W 等)。
        state.external.window_id = None;
        state.windows.pinned_outputs.remove(&seen);
        if spec.respawn {
            child_exited = true; // 下の再起動フローへ流す
        }
    }

    // 3) 再起動判定。
    let needs_respawn = child_exited || (state.external.child.is_none() && spec.respawn);
    if needs_respawn && spec.respawn {
        let cooldown_ok = state
            .external
            .last_respawn
            .map(|t| t.elapsed() >= RESPAWN_COOLDOWN)
            .unwrap_or(true);
        if cooldown_ok {
            tracing::info!("external client: 再起動します");
            spawn_child(state, &spec);
        }
    }

    // 4) 孤児 pin の掃除 (窓が無くなった pin を除去)。
    state
        .windows
        .pinned_outputs
        .retain(|id, _| state.windows.window_ids.values().any(|vid| vid == id));
}

/// `/api/state` 用の観測 JSON。
pub(crate) fn status_json(state: &NexusState) -> serde_json::Value {
    let Some(spec) = &state.external.spec else {
        return serde_json::json!({"enabled": false});
    };
    let child_alive = state
        .external
        .child
        .as_ref()
        .map(|c| c.id())
        .map(|pid| serde_json::json!({"pid": pid}));
    serde_json::json!({
        "enabled": true,
        "cmd": spec.argv.join(" "),
        "output": spec.output,
        "respawn": spec.respawn,
        "fullscreen": spec.fullscreen,
        "match": spec.match_hint,
        "windowId": state.external.window_id,
        "process": child_alive,
    })
}
