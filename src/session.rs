//! セッション復元 (オプトイン)。
//!
//! `NEXUS_SESSION_RESTORE=1` のとき、終了時に窓の appId/フラグを保存し、
//! 次回起動時にアプリを再起動してルールとしてフラグを再適用する。
//! 保存先は `NEXUS_SESSION_FILE`、無ければ
//! `$XDG_STATE_HOME/nexus/session.json` (既定 `~/.local/state/nexus/session.json`)。
//!
//! 注意: 再起動は実行ファイル名 (cmd) のみで引数は保存しない。
//! 起動順は保存順で、アプリ側の自己保存機構と併用する想定。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::rules::WindowRule;
use crate::wm::WindowFlags;
use crate::NexusState;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Session {
    #[serde(default, rename = "activeWorkspace")]
    pub(crate) active_workspace: u32,
    #[serde(default)]
    windows: Vec<SavedWindow>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedWindow {
    #[serde(default, rename = "appId")]
    app_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    cmd: String,
    #[serde(flatten)]
    flags: WindowFlags,
}

impl Session {
    /// 保存済みフラグを再適用するためのルール (appId完全一致)。
    pub(crate) fn rules(&self) -> Vec<WindowRule> {
        let mut out = Vec::new();
        for w in &self.windows {
            if w.app_id.trim().is_empty() {
                continue;
            }
            out.push(WindowRule::session_rule(&w.app_id, &w.flags));
        }
        out
    }

    /// 再起動するコマンド列 (重複も保存順のまま維持)。
    pub(crate) fn commands(&self) -> Vec<String> {
        self.windows
            .iter()
            .map(|w| w.cmd.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect()
    }
}

/// 機能が有効か (`NEXUS_SESSION_RESTORE=1` のみ)。
pub(crate) fn enabled() -> bool {
    std::env::var("NEXUS_SESSION_RESTORE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn session_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("NEXUS_SESSION_FILE") {
        if !p.trim().is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("nexus/session.json"))
}

/// 保存済みセッションを読む。無効・不在・破損時は None。
pub(crate) fn load() -> Option<Session> {
    if !enabled() {
        return None;
    }
    let path = session_path()?;
    let data = match std::fs::read_to_string(&path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!("session: read {} failed: {e}", path.display());
            return None;
        }
    };
    match serde_json::from_str::<Session>(&data) {
        Ok(s) => {
            tracing::info!("session: loaded {} window(s)", s.windows.len());
            Some(s)
        }
        Err(e) => {
            tracing::warn!("session: invalid {}: {e}", path.display());
            None
        }
    }
}

/// 現在の窓状態を保存する (無効時は何もしない)。
pub(crate) fn save(state: &NexusState) {
    if !enabled() {
        return;
    }
    let Some(path) = session_path() else {
        return;
    };
    let mut windows = Vec::new();
    for (surface, id) in &state.windows.window_ids {
        let (title, app_id) = NexusState::surface_title_appid(surface);
        let cmd = state
            .windows
            .window_procs
            .get(surface)
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        if app_id.trim().is_empty() && cmd.trim().is_empty() {
            continue;
        }
        windows.push(SavedWindow {
            app_id,
            title,
            cmd,
            flags: state.wm.get(*id),
        });
    }
    let session = Session {
        active_workspace: state.wm.active_workspace,
        windows,
    };
    let data = match serde_json::to_string_pretty(&session) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("session: serialize failed: {e}");
            return;
        }
    };
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            tracing::warn!("session: mkdir {} failed: {e}", parent.display());
            return;
        }
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, data) {
        tracing::warn!("session: write {} failed: {e}", tmp.display());
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        tracing::warn!("session: rename {} failed: {e}", path.display());
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wm::FloatRect;

    #[test]
    fn rules_and_commands_from_session() {
        let json = r#"{
            "activeWorkspace": 3,
            "windows": [
                {"appId":"foot","title":"shell","cmd":"foot",
                 "floating":{"x":10,"y":20,"w":300,"h":200},
                 "minimized":false,"alwaysOnTop":true,"workspace":2},
                {"appId":"","title":"","cmd":"","minimized":false,
                 "alwaysOnTop":false,"workspace":null}
            ]
        }"#;
        let s: Session = serde_json::from_str(json).unwrap();
        assert_eq!(s.active_workspace, 3);
        assert_eq!(s.commands(), vec!["foot"]);
        let rules = s.rules();
        assert_eq!(rules.len(), 1);

        let mut flags = WindowFlags::default();
        let default = FloatRect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        };
        rules[0].apply(&mut flags, default);
        assert_eq!(
            flags.floating,
            Some(FloatRect {
                x: 10,
                y: 20,
                w: 300,
                h: 200
            })
        );
        assert!(flags.always_on_top);
        assert_eq!(flags.workspace, Some(2));

        // appId完全一致 (部分一致では当たらない)
        assert!(rules[0].matches("foot", "", ""));
        assert!(!rules[0].matches("footclient", "", ""));
    }
}
