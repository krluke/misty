//! セッション復元 (オプトイン)。
//!
//! `MISTY_SESSION_RESTORE=1` のとき、窓の appId/フラグ/起動argvを保存し、
//! 次回起動時にアプリを再起動してルールとしてフラグを再適用する。
//! 保存先は `MISTY_SESSION_FILE`、無ければ
//! `$XDG_STATE_HOME/misty/session.json` (既定 `~/.local/state/misty/session.json`)。
//!
//! 窓の増減・メタデータ変化時はデバウンスして自動保存する (`save` 呼び出し)。
//! 起動順は保存順で、アプリ側の自己保存機構と併用する想定。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::rules::WindowRule;
use crate::wm::WindowFlags;
use crate::MistyState;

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
    /// 起動argv (`/proc/pid/cmdline`)。空なら `cmd` を分割して使う。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    argv: Vec<String>,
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

    /// 再起動するargv列 (重複も保存順のまま維持)。
    /// 旧形式 (`argv` 無し) は `cmd` をシェル風に分割して後方互換する。
    pub(crate) fn launches(&self) -> Vec<Vec<String>> {
        self.windows
            .iter()
            .filter_map(|w| {
                if !w.argv.is_empty() {
                    return Some(w.argv.clone());
                }
                let cmd = w.cmd.trim();
                if cmd.is_empty() {
                    None
                } else {
                    Some(crate::js::split_argv(cmd))
                }
            })
            .filter(|argv| !argv.is_empty())
            .collect()
    }
}

/// 機能が有効か (`MISTY_SESSION_RESTORE=1` のみ)。
pub(crate) fn enabled() -> bool {
    std::env::var("MISTY_SESSION_RESTORE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn session_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("MISTY_SESSION_FILE") {
        if !p.trim().is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("misty/session.json"))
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
pub(crate) fn save(state: &MistyState) {
    if !enabled() {
        return;
    }
    let Some(path) = session_path() else {
        return;
    };
    let mut windows = Vec::new();
    for (surface, id) in &state.windows.window_ids {
        let (title, app_id) = crate::layout::window_by_id(state, *id)
            .map(|(w, _)| crate::windows::window_title_appid(&w))
            .unwrap_or_else(|| MistyState::surface_title_appid(surface));
        let cmd = state
            .windows
            .window_procs
            .get(surface)
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        if app_id.trim().is_empty() && cmd.trim().is_empty() {
            continue;
        }
        let argv = state
            .windows
            .window_argv
            .get(surface)
            .cloned()
            .unwrap_or_default();
        windows.push(SavedWindow {
            app_id,
            title,
            cmd,
            argv,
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
        // 新規作成時は0700で作る (タイトル/cmdlineを含むため他ユーザに読ませない)。
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        if let Err(e) = builder.recursive(true).mode(0o700).create(parent) {
            tracing::warn!("session: mkdir {} failed: {e}", parent.display());
            return;
        }
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    // 0600で書き、既存ファイルのパーミッションも揃える。
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let write_result = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| {
            use std::io::Write;
            f.write_all(data.as_bytes())?;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))
        });
    if let Err(e) = write_result {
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
        // 旧形式 (argv無し) は cmd をシェル風に分割して後方互換する。
        assert_eq!(s.launches(), vec![vec!["foot".to_string()]]);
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

    #[test]
    fn argv_roundtrip_and_fallback() {
        let json = r#"{
            "windows": [
                {"appId":"a","cmd":"wezterm","argv":["wezterm","start","--cwd","/tmp"],
                 "minimized":false,"alwaysOnTop":false,"workspace":null},
                {"appId":"b","cmd":"foot -e sh",
                 "minimized":false,"alwaysOnTop":false,"workspace":null}
            ]
        }"#;
        let s: Session = serde_json::from_str(json).unwrap();
        let launches = s.launches();
        assert_eq!(
            launches[0],
            vec!["wezterm", "start", "--cwd", "/tmp"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            launches[1],
            vec!["foot", "-e", "sh"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
    }
}
