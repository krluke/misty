//! 宣言的ウィンドウルール (`Misty.setWindowRules` / `configure.windowRules`)。
//!
//! 条件 (`appId`/`title`/`cmd`) は大文字小文字を無視した部分一致。
//! 複数指定はOR。複数ルールが一致した場合は記述順に適用し、後勝ち。
//! ユーザーが明示的にフラグを変更した窓には再適用しない (main側で管理)。

use serde_json::Value;

use crate::wm::{FloatRect, WindowFlags};

/// 1件のウィンドウルール。
#[derive(Debug, Clone, Default)]
pub(crate) struct WindowRule {
    app_id: Condition,
    title: Condition,
    cmd: Condition,
    actions: Actions,
}

#[derive(Debug, Clone, Default)]
struct Condition {
    /// 空なら条件なし (常に一致)。
    patterns: Vec<String>,
    /// trueなら完全一致 (セッション復元用)。通常ルールは部分一致。
    exact: bool,
}

impl Condition {
    fn matches(&self, value: &str) -> bool {
        if self.patterns.is_empty() {
            return true;
        }
        self.patterns.iter().any(|p| {
            if self.exact {
                value.eq_ignore_ascii_case(p)
            } else {
                value.to_lowercase().contains(&p.to_lowercase())
            }
        })
    }
}

#[derive(Debug, Clone, Default)]
struct Actions {
    floating: Option<RuleFloat>,
    /// `Some(None)` は全ワークスペースへ戻す (null指定)。
    workspace: Option<Option<u32>>,
    always_on_top: Option<bool>,
    minimized: Option<bool>,
    /// 出力固定 (`Some(Some(name))` で固定、`Some(None)` で解除)。
    output: Option<Option<String>>,
    fullscreen: Option<bool>,
    /// close ショートカット (Ctrl+W等) をこの窓では消費する。
    consume_close_keys: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
enum RuleFloat {
    Set(bool),
    Rect(FloatRect),
}

impl WindowRule {
    /// セッション復元用: appId完全一致で保存済みフラグを再適用するルール。
    pub(crate) fn session_rule(app_id: &str, flags: &WindowFlags) -> WindowRule {
        WindowRule {
            app_id: Condition {
                patterns: vec![app_id.to_string()],
                exact: true,
            },
            title: Condition::default(),
            cmd: Condition::default(),
            actions: Actions {
                floating: flags.floating.map(RuleFloat::Rect),
                workspace: Some(flags.workspace),
                always_on_top: Some(flags.always_on_top),
                minimized: Some(flags.minimized),
                ..Actions::default()
            },
        }
    }

    /// 窓のメタデータが条件に一致するか。
    pub(crate) fn matches(&self, app_id: &str, title: &str, cmd: &str) -> bool {
        self.app_id.matches(app_id) && self.title.matches(title) && self.cmd.matches(cmd)
    }

    /// 一致したルールのアクションをフラグへ合成する。
    pub(crate) fn apply(&self, flags: &mut WindowFlags, default_rect: FloatRect) {
        if let Some(f) = self.actions.floating {
            flags.floating = match f {
                RuleFloat::Set(true) => Some(default_rect),
                RuleFloat::Set(false) => None,
                RuleFloat::Rect(r) => Some(r),
            };
        }
        if let Some(ws) = self.actions.workspace {
            flags.workspace = ws;
        }
        if let Some(v) = self.actions.always_on_top {
            flags.always_on_top = v;
        }
        if let Some(v) = self.actions.minimized {
            flags.minimized = v;
        }
    }

    /// 出力固定の指定。`Some(Some(name))` で固定、`Some(None)` で解除。
    pub(crate) fn output(&self) -> Option<Option<&str>> {
        self.actions.output.as_ref().map(|o| o.as_deref())
    }

    /// fullscreen 化の指定。
    pub(crate) fn fullscreen(&self) -> Option<bool> {
        self.actions.fullscreen
    }

    /// close ショートカット消費の指定。
    pub(crate) fn consume_close_keys(&self) -> Option<bool> {
        self.actions.consume_close_keys
    }
}

/// 厳格にパースする。不正はエラー文字列 (設定検証/HTTP 400用)。
pub(crate) fn parse_rules(json: &str) -> Result<Vec<WindowRule>, String> {
    let value: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let Value::Array(items) = value else {
        return Err("windowRules must be an array".into());
    };
    let mut rules = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        rules.push(parse_rule(item, i)?);
    }
    Ok(rules)
}

fn parse_rule(value: &Value, index: usize) -> Result<WindowRule, String> {
    let ctx = format!("windowRules[{index}]");
    let Some(obj) = value.as_object() else {
        return Err(format!("{ctx}: must be an object"));
    };
    let allowed = [
        "appId",
        "title",
        "cmd",
        "floating",
        "workspace",
        "alwaysOnTop",
        "always_on_top",
        "minimized",
        "output",
        "fullscreen",
        "consumeCloseKeys",
    ];
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{ctx}.{key}: unknown key"));
        }
    }
    let mut rule = WindowRule::default();
    if let Some(v) = obj.get("appId") {
        rule.app_id = parse_condition(v, &format!("{ctx}.appId"))?;
    }
    if let Some(v) = obj.get("title") {
        rule.title = parse_condition(v, &format!("{ctx}.title"))?;
    }
    if let Some(v) = obj.get("cmd") {
        rule.cmd = parse_condition(v, &format!("{ctx}.cmd"))?;
    }
    if let Some(v) = obj.get("floating") {
        rule.actions.floating = Some(parse_floating(v, &format!("{ctx}.floating"))?);
    }
    if let Some(v) = obj.get("workspace") {
        rule.actions.workspace = Some(if v.is_null() {
            None
        } else {
            let n = v.as_u64().ok_or_else(|| {
                format!("{ctx}.workspace: must be a non-negative integer or null")
            })?;
            Some(u32::try_from(n).map_err(|_| format!("{ctx}.workspace: out of range"))?)
        });
    }
    if let Some(v) = obj.get("alwaysOnTop").or_else(|| obj.get("always_on_top")) {
        rule.actions.always_on_top = Some(
            v.as_bool()
                .ok_or_else(|| format!("{ctx}.alwaysOnTop: must be bool"))?,
        );
    }
    if let Some(v) = obj.get("minimized") {
        rule.actions.minimized = Some(
            v.as_bool()
                .ok_or_else(|| format!("{ctx}.minimized: must be bool"))?,
        );
    }
    if let Some(v) = obj.get("output") {
        rule.actions.output = Some(if v.is_null() {
            None
        } else {
            let s = v
                .as_str()
                .ok_or_else(|| format!("{ctx}.output: must be a non-empty string or null"))?;
            if s.trim().is_empty() {
                return Err(format!("{ctx}.output: must not be empty"));
            }
            Some(s.to_string())
        });
    }
    if let Some(v) = obj.get("fullscreen") {
        rule.actions.fullscreen = Some(
            v.as_bool()
                .ok_or_else(|| format!("{ctx}.fullscreen: must be bool"))?,
        );
    }
    if let Some(v) = obj.get("consumeCloseKeys") {
        rule.actions.consume_close_keys = Some(
            v.as_bool()
                .ok_or_else(|| format!("{ctx}.consumeCloseKeys: must be bool"))?,
        );
    }
    Ok(rule)
}

fn parse_condition(value: &Value, ctx: &str) -> Result<Condition, String> {
    let patterns = match value {
        Value::String(s) => vec![s.clone()],
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let s = item
                    .as_str()
                    .ok_or_else(|| format!("{ctx}[{i}]: must be a string"))?;
                out.push(s.to_string());
            }
            out
        }
        _ => return Err(format!("{ctx}: must be a string or array of strings")),
    };
    if patterns.iter().any(|p| p.is_empty()) {
        return Err(format!("{ctx}: patterns must not be empty"));
    }
    Ok(Condition {
        patterns,
        exact: false,
    })
}

fn parse_floating(value: &Value, ctx: &str) -> Result<RuleFloat, String> {
    if let Some(v) = value.as_bool() {
        return Ok(RuleFloat::Set(v));
    }
    if value.is_null() {
        return Ok(RuleFloat::Set(false));
    }
    let Some(obj) = value.as_object() else {
        return Err(format!("{ctx}: must be bool, null, or {{x,y,w,h}}"));
    };
    for key in obj.keys() {
        if !["x", "y", "w", "h"].contains(&key.as_str()) {
            return Err(format!("{ctx}.{key}: unknown key"));
        }
    }
    let get = |key: &str| -> Result<i32, String> {
        obj.get(key)
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| format!("{ctx}.{key}: required integer"))
    };
    let (x, y, w, h) = (get("x")?, get("y")?, get("w")?, get("h")?);
    if w < 1 || h < 1 {
        return Err(format!("{ctx}: w/h must be >= 1"));
    }
    Ok(RuleFloat::Rect(FloatRect { x, y, w, h }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> FloatRect {
        FloatRect {
            x: 10,
            y: 20,
            w: 300,
            h: 200,
        }
    }

    #[test]
    fn parse_and_match() {
        let rules = parse_rules(
            r#"[
                {"appId":"foot","title":["vim","nvim"],"floating":true,"workspace":2},
                {"cmd":"pavucontrol","floating":{"x":1,"y":2,"w":300,"h":200}}
            ]"#,
        )
        .expect("parse");
        assert_eq!(rules.len(), 2);
        assert!(rules[0].matches("org.wezfurlong.foot", "NVIM - file", ""));
        assert!(!rules[0].matches("alacritty", "vim", ""));
        assert!(rules[1].matches("", "", "pavucontrol"));
        assert!(!rules[1].matches("", "", "foot"));
    }

    #[test]
    fn apply_overrides_in_order() {
        let rules = parse_rules(
            r#"[
                {"appId":"x","floating":true,"workspace":1,"alwaysOnTop":true},
                {"appId":"x","workspace":2,"minimized":true}
            ]"#,
        )
        .expect("parse");
        let mut flags = WindowFlags::default();
        for r in &rules {
            if r.matches("x", "", "") {
                r.apply(&mut flags, rect());
            }
        }
        assert_eq!(flags.floating, Some(rect()));
        assert_eq!(flags.workspace, Some(2));
        assert!(flags.always_on_top);
        assert!(flags.minimized);
    }

    #[test]
    fn rejects_invalid_rules() {
        assert!(parse_rules("{}").is_err());
        assert!(parse_rules(r#"[{"appId":1}]"#).is_err());
        assert!(parse_rules(r#"[{"appId":""}]"#).is_err());
        assert!(parse_rules(r#"[{"typo":1}]"#).is_err());
        assert!(parse_rules(r#"[{"floating":{"x":0,"y":0,"w":0,"h":1}}]"#).is_err());
        assert!(parse_rules(r#"[{"workspace":4294967296}]"#).is_err());
        assert!(parse_rules(r#"[{"output":""}]"#).is_err());
        assert!(parse_rules(r#"[{"output":1}]"#).is_err());
        assert!(parse_rules(r#"[{"fullscreen":"yes"}]"#).is_err());
        assert!(parse_rules(r#"[{"consumeCloseKeys":1}]"#).is_err());
    }

    #[test]
    fn parse_generic_window_placement_actions() {
        let rules = parse_rules(
            r#"[
                {"appId":"firefox","output":"eDP-1","fullscreen":true,"consumeCloseKeys":true},
                {"appId":"foot","output":null,"fullscreen":false,"consumeCloseKeys":false}
            ]"#,
        )
        .expect("parse");
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].output(), Some(Some("eDP-1")));
        assert_eq!(rules[0].fullscreen(), Some(true));
        assert_eq!(rules[0].consume_close_keys(), Some(true));
        assert_eq!(rules[1].output(), Some(None));
        assert_eq!(rules[1].fullscreen(), Some(false));
        assert_eq!(rules[1].consume_close_keys(), Some(false));
        let defaults = parse_rules(r#"[{"appId":"foot"}]"#).expect("parse");
        assert_eq!(defaults[0].output(), None);
        assert_eq!(defaults[0].fullscreen(), None);
        assert_eq!(defaults[0].consume_close_keys(), None);

        // 後勝ち: 後続ルールの output/fullscreen/consumeCloseKeys が上書きする。
        let mut resolved_output = None;
        let mut resolved_fullscreen = None;
        let mut resolved_consume = None;
        let chain = parse_rules(
            r#"[{"appId":"firefox","output":"HDMI-A-1","fullscreen":true,"consumeCloseKeys":true},
                {"appId":"firefox","output":"eDP-1","fullscreen":false}]"#,
        )
        .expect("parse");
        for rule in &chain {
            if rule.matches("firefox", "", "") {
                if let Some(o) = rule.output() {
                    resolved_output = Some(o.map(str::to_string));
                }
                if let Some(f) = rule.fullscreen() {
                    resolved_fullscreen = Some(f);
                }
                if let Some(c) = rule.consume_close_keys() {
                    resolved_consume = Some(c);
                }
            }
        }
        assert_eq!(resolved_output, Some(Some("eDP-1".to_string())));
        assert_eq!(resolved_fullscreen, Some(false));
        // 後続ルールが consumeCloseKeys を指定しなければ先行値を維持する。
        assert_eq!(resolved_consume, Some(true));
    }
}
