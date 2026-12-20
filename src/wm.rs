//! ネイティブのウィンドウ管理状態 (フロート/最小化/常に前面/ワークスペース)。
//!
//! JSは `Misty.setWindowFlags()` / `Misty.setWorkspace()` で宣言でき、
//! 未指定の窓は従来どおり (タイル配置・全ワークスペース表示) のまま動く。
//! フロートの位置はグローバル論理座標。ドラッグ終了時にネイティブ側が更新する。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::schema::json_schema;

/// フロート窓の矩形 (グローバル論理px)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FloatRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl FloatRect {
    /// `floating` が受け付けるキー名 (単一正本)。
    pub(crate) const KEYS: &'static [&'static str] = &["x", "y", "w", "h"];
}

json_schema! {
    /// `Misty.setWindowFlags({...})` / `/api/window/flags` の入力形。
    ///
    /// `floating` / `workspace` の `null` は「解除」を意味する (値としては
    /// `Option` の外側だけを見るため、適用側では生のJSONも参照する)。
    #[derive(Debug, Default, serde::Deserialize)]
    pub(crate) struct WindowFlagsPatchJson {
        id: Option<u32> => "id",
        floating: Option<FloatRect> => "floating",
        minimized: Option<bool> => "minimized",
        always_on_top: Option<bool> => "alwaysOnTop",
        /// `always_on_top` は `alwaysOnTop` の別名 (旧API互換)。
        always_on_top_alias: Option<bool> => "always_on_top",
        workspace: Option<u32> => "workspace",
    }
}

/// 窓ごとの管理フラグ。`workspace: None` は全ワークスペースで表示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct WindowFlags {
    pub floating: Option<FloatRect>,
    pub minimized: bool,
    #[serde(rename = "alwaysOnTop")]
    pub always_on_top: bool,
    pub workspace: Option<u32>,
}

impl WindowFlags {
    /// 現在のワークスペースで表示してよいか。
    pub(crate) fn visible_in(&self, workspace: u32) -> bool {
        !self.minimized && self.workspace.map(|w| w == workspace).unwrap_or(true)
    }
}

/// 全窓のフラグとアクティブワークスペース。
#[derive(Debug, Default)]
pub(crate) struct WmState {
    flags: HashMap<u32, WindowFlags>,
    pub active_workspace: u32,
    /// ユーザー (JS/HTTP/ドラッグ) が明示変更した窓。ルールの再適用を止める。
    touched: std::collections::HashSet<u32>,
}

/// `/api/config` 用のフラグ1件 (idを含む)。
#[derive(Serialize)]
struct FlagEntry {
    id: u32,
    #[serde(flatten)]
    flags: WindowFlags,
}

impl WmState {
    /// 設定リロード時にJS由来のWM状態を破棄する。
    pub(crate) fn reset(&mut self) {
        self.flags.clear();
        self.touched.clear();
        self.active_workspace = 0;
    }

    /// 明示変更済みか (ウィンドウルールの再適用可否)。
    pub(crate) fn is_user_touched(&self, id: u32) -> bool {
        self.touched.contains(&id)
    }

    /// ルール適用結果を保存する (touchedは立てない)。
    pub(crate) fn set_rule_flags(&mut self, id: u32, flags: WindowFlags) {
        self.flags.insert(id, flags);
    }

    /// 現在のWM状態をJSONで返す (デバッグ/設定スナップショット用)。
    pub(crate) fn snapshot_json(&self) -> Value {
        let flags: Vec<FlagEntry> = self
            .flags
            .iter()
            .map(|(id, f)| FlagEntry { id: *id, flags: *f })
            .collect();
        json!({
            "activeWorkspace": self.active_workspace,
            "flags": flags,
        })
    }
}

impl WmState {
    pub(crate) fn get(&self, id: u32) -> WindowFlags {
        self.flags.get(&id).copied().unwrap_or_default()
    }

    /// `{"id":n, ...}` のパッチを適用する。省略キーは現状維持、
    /// `floating`/`workspace` の `null` は解除。
    ///
    /// 受理キーの正本は [`WindowFlagsPatchJson::KEYS`]。
    pub(crate) fn patch(&mut self, json: &str) -> Result<u32, String> {
        let raw: Value = serde_json::from_str(json).map_err(|e| format!("json: {e}"))?;
        let p: WindowFlagsPatchJson =
            serde_json::from_value(raw.clone()).map_err(|e| format!("patch: {e}"))?;
        let id = p.id.ok_or("id is required")?;
        let mut f = self.get(id);
        if let Some(val) = raw.get("floating") {
            if val.is_null() {
                f.floating = None;
            } else {
                let r = p.floating.ok_or("floating: expected an object")?;
                if r.w < 1 || r.h < 1 {
                    return Err("floating: w/h must be >= 1".into());
                }
                f.floating = Some(r);
            }
        }
        if let Some(v) = p.minimized {
            f.minimized = v;
        }
        if let Some(v) = p.always_on_top.or(p.always_on_top_alias) {
            f.always_on_top = v;
        }
        if let Some(val) = raw.get("workspace") {
            if val.is_null() {
                f.workspace = None;
            } else {
                f.workspace = Some(p.workspace.ok_or("workspace must be number|null")?);
            }
        }
        self.flags.insert(id, f);
        self.touched.insert(id);
        Ok(id)
    }

    pub(crate) fn set_workspace(&mut self, index: u32) {
        self.active_workspace = index;
    }

    /// 窓に割り当てられているワークスペース index (昇順・重複なし)。
    pub(crate) fn used_workspaces(&self) -> Vec<u32> {
        let mut out: Vec<u32> = self
            .flags
            .values()
            .filter_map(|flags| flags.workspace)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// フロート中の窓の位置を更新する (タイル窓は何もしない)。
    pub(crate) fn set_floating_rect(&mut self, id: u32, rect: FloatRect) -> bool {
        match self.flags.get_mut(&id) {
            Some(f) if f.floating.is_some() => {
                f.floating = Some(rect);
                self.touched.insert(id);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn clear_minimized(&mut self, id: u32) {
        if let Some(f) = self.flags.get_mut(&id) {
            f.minimized = false;
            self.touched.insert(id);
        }
    }

    /// フォーカス対象の窓が別ワークスペースなら切り替える。
    pub(crate) fn focus_workspace(&mut self, id: u32) {
        if let Some(ws) = self.get(id).workspace {
            self.active_workspace = ws;
        }
    }

    pub(crate) fn forget(&mut self, id: u32) {
        self.flags.remove(&id);
        self.touched.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_float_and_clear() {
        let mut wm = WmState::default();
        let id = wm
            .patch(r#"{"id":7,"floating":{"x":10,"y":20,"w":300,"h":200}}"#)
            .unwrap();
        assert_eq!(id, 7);
        assert_eq!(
            wm.get(7).floating,
            Some(FloatRect {
                x: 10,
                y: 20,
                w: 300,
                h: 200
            })
        );
        wm.patch(r#"{"id":7,"floating":null}"#).unwrap();
        assert_eq!(wm.get(7).floating, None);
    }

    #[test]
    fn patch_workspace_and_visibility() {
        let mut wm = WmState::default();
        wm.patch(r#"{"id":3,"workspace":2}"#).unwrap();
        assert!(!wm.get(3).visible_in(0));
        assert!(wm.get(3).visible_in(2));
        wm.patch(r#"{"id":3,"minimized":true}"#).unwrap();
        assert!(!wm.get(3).visible_in(2));
        wm.patch(r#"{"id":3,"minimized":false,"workspace":null}"#)
            .unwrap();
        assert!(wm.get(3).visible_in(9));
    }

    #[test]
    fn patch_rejects_bad_values() {
        let mut wm = WmState::default();
        assert!(wm.patch("{}").is_err());
        assert!(wm
            .patch(r#"{"id":1,"floating":{"x":0,"y":0,"w":0,"h":10}}"#)
            .is_err());
        assert!(wm.patch(r#"{"id":1,"minimized":1}"#).is_err());
        // u32範囲外は切り詰めず拒否する
        assert!(wm.patch(r#"{"id":4294967296,"minimized":true}"#).is_err());
        assert!(wm.patch(r#"{"id":1,"workspace":4294967296}"#).is_err());
    }

    #[test]
    fn floating_rect_only_updates_floaters() {
        let mut wm = WmState::default();
        assert!(!wm.set_floating_rect(
            1,
            FloatRect {
                x: 0,
                y: 0,
                w: 10,
                h: 10
            }
        ));
        wm.patch(r#"{"id":1,"floating":{"x":0,"y":0,"w":10,"h":10}}"#)
            .unwrap();
        assert!(wm.set_floating_rect(
            1,
            FloatRect {
                x: 5,
                y: 6,
                w: 70,
                h: 80
            }
        ));
        assert_eq!(wm.get(1).floating.unwrap().x, 5);
    }
}
