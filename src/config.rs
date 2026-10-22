//! JS設定 (`configure` / `inputPolicy` / `inputCapture`) の適用。
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;

/// JSの `Nexus.configure({...})` を描画フラグに反映する。省略時は現状維持。
pub(crate) fn apply_render_config(state: &mut NexusState, json: &str) {
    state.redraw_dirty = true;
    // 全体設定が変わると per-window スタイルの既定も変わるため再解決する
    state.style_dirty = true;
    match serde_json::from_str::<RenderConfigJson>(json) {
        Ok(cfg) => {
            if let Some(draw_cursor) = cfg.cursor {
                state.render_flags.draw_cursor = draw_cursor;
            }
            if let Some(draw_overlay) = cfg.overlay {
                state.render_flags.draw_overlay = draw_overlay;
                state.overlay.dirty = true;
            }
            if let Some(anim) = cfg.animations {
                state.anim_config.apply_json(&anim);
            }
            if let Some(fx) = cfg.effects {
                state.effects_config.apply_json(&fx);
            }
            if let Some(layout) = cfg.layout {
                if let Some(gap) = layout.gap {
                    state.layout_policy.gap = gap.clamp(0, 128);
                }
                if let Some(margin) = layout.margin {
                    state.layout_policy.margin = margin.clamp(0, 512);
                }
                if let Some(preset) = layout.preset.as_deref() {
                    match LayoutPreset::parse(preset) {
                        Some(p) => state.layout_policy.preset = p,
                        None => tracing::warn!("layout: unknown preset '{preset}'"),
                    }
                }
                state.layout_dirty = true;
            }
            if let Some(win) = cfg.window {
                if let Some(m) = win.margin {
                    state.window_config.margin = m.clamp(0, 128);
                    state.layout_dirty = true;
                }
                if let Some(t) = win.titlebar {
                    state.window_config.titlebar = t;
                }
            }
            if let Some(grid) = cfg.grid {
                if let Some(v) = grid.show {
                    state.grid_config.show = v;
                }
                // 旧stepは両軸に適用 (互換用)。上限は8K想定の8192
                // (単一セル表示では出力寸法そのままが刻みになるため)。
                if let Some(v) = grid.step {
                    let v = v.clamp(0, 8192);
                    state.grid_config.step_x = v;
                    state.grid_config.step_y = v;
                }
                if let Some(v) = grid.step_x {
                    state.grid_config.step_x = v.clamp(0, 8192);
                }
                if let Some(v) = grid.step_y {
                    state.grid_config.step_y = v.clamp(0, 8192);
                }
                if let Some(s) = grid.color {
                    if let Some(c) = effects::parse_hex_color(&s) {
                        state.grid_config.color = c;
                    } else {
                        tracing::warn!("grid: invalid color '{s}', ignored");
                    }
                }
                if let Some(s) = grid.fill {
                    match effects::parse_hex_color(&s) {
                        Some(c) => {
                            let a = grid.fill_alpha.unwrap_or(0.12).clamp(0.0, 0.5);
                            state.grid_config.fill = Some((c, a));
                        }
                        None => tracing::warn!("grid: invalid fill '{s}', ignored"),
                    }
                } else if grid.fill_alpha.is_some() && state.grid_config.fill.is_some() {
                    let a = grid.fill_alpha.unwrap_or(0.12).clamp(0.0, 0.5);
                    state.grid_config.fill = state.grid_config.fill.map(|(c, _)| (c, a));
                }
                if let Some(v) = grid.alpha {
                    state.grid_config.alpha = v.clamp(0.0, 0.5);
                }
            }
            tracing::info!(
                "render config applied: draw_cursor={} draw_overlay={} anim(enabled={} {}ms) fx(enabled={} shadows={} dim={}) layout(gap={} margin={}) window(margin={} titlebar={})",
                state.render_flags.draw_cursor,
                state.render_flags.draw_overlay,
                state.anim_config.enabled,
                state.anim_config.duration_ms,
                state.effects_config.enabled,
                state.effects_config.shadows,
                state.effects_config.dim,
                state.layout_policy.gap,
                state.layout_policy.margin,
                state.window_config.margin,
                state.window_config.titlebar,
            );
        }
        Err(e) => tracing::warn!("render config: invalid JSON, ignored: {e}"),
    }
}

/// `Nexus.setInputPolicy({...})` を適用する。省略キーは現状維持。
pub(crate) fn apply_input_policy(state: &mut NexusState, json: &str) {
    let j = match serde_json::from_str::<InputPolicyJson>(json) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!("input policy: invalid JSON, ignored: {e}");
            return;
        }
    };
    let p = &mut state.input_policy;
    if let Some(v) = j.click_to_focus {
        p.click_to_focus = v;
    }
    if let Some(v) = j.raise_on_click {
        p.raise_on_click = v;
    }
    if let Some(v) = j.blur_on_background_click {
        p.blur_on_background_click = v;
    }
    if let Some(v) = j.focus_new_windows {
        p.focus_new_windows = v;
    }
    if let Some(b) = &j.drag_button {
        match b {
            serde_json::Value::String(s) => match s.as_str() {
                "left" => p.drag_button = 0x110,
                "middle" => p.drag_button = 0x112,
                "right" => p.drag_button = 0x111,
                other => tracing::warn!("input policy: unknown dragButton '{other}'"),
            },
            serde_json::Value::Number(n) => {
                if let Some(v) = n.as_u64() {
                    p.drag_button = v as u32;
                }
            }
            _ => tracing::warn!("input policy: dragButton must be string or number"),
        }
    }
    if let Some(mods) = &j.drag_mods {
        let has = |m: &str| mods.iter().any(|x| x.eq_ignore_ascii_case(m));
        p.drag_ctrl = has("ctrl") || has("control");
        p.drag_alt = has("alt");
        p.drag_shift = has("shift");
        p.drag_logo = has("logo") || has("super") || has("mod");
    }
    if let Some(b) = &j.resize_button {
        match b {
            serde_json::Value::String(s) => match s.as_str() {
                "left" => p.resize_button = 0x110,
                "middle" => p.resize_button = 0x112,
                "right" => p.resize_button = 0x111,
                other => tracing::warn!("input policy: unknown resizeButton '{other}'"),
            },
            serde_json::Value::Number(n) => {
                if let Some(v) = n.as_u64() {
                    p.resize_button = v as u32;
                }
            }
            _ => tracing::warn!("input policy: resizeButton must be string or number"),
        }
    }
    if let Some(mods) = &j.resize_mods {
        let has = |m: &str| mods.iter().any(|x| x.eq_ignore_ascii_case(m));
        p.resize_ctrl = has("ctrl") || has("control");
        p.resize_alt = has("alt");
        p.resize_shift = has("shift");
        p.resize_logo = has("logo") || has("super") || has("mod");
    }
    tracing::info!(
        "input policy applied: clickToFocus={} raiseOnClick={} blurOnBgClick={} focusNew={} dragButton=0x{:x} dragMods(ctrl={} alt={} shift={} logo={}) resizeButton=0x{:x} resizeMods(ctrl={} alt={} shift={} logo={})",
        p.click_to_focus, p.raise_on_click, p.blur_on_background_click, p.focus_new_windows,
        p.drag_button, p.drag_ctrl, p.drag_alt, p.drag_shift, p.drag_logo,
        p.resize_button, p.resize_ctrl, p.resize_alt, p.resize_shift, p.resize_logo
    );
}

/// `Nexus.setInputCapture({...})` を適用する。省略キーは現状維持。
pub(crate) fn apply_input_capture(state: &mut NexusState, json: &str) {
    let j = match serde_json::from_str::<InputCaptureJson>(json) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!("input capture: invalid JSON, ignored: {e}");
            return;
        }
    };
    let c = &mut state.input_capture;
    if let Some(v) = j.pointer {
        c.pointer = v;
    }
    if let Some(v) = j.keyboard {
        c.keyboard = v;
    }
    if let Some(v) = j.axis {
        c.axis = v;
    }
    if let Some(v) = j.grab_pointer {
        c.grab_pointer = v;
    }
    if let Some(v) = j.grab_keyboard {
        c.grab_keyboard = v;
    }
    tracing::info!(
        "input capture applied: pointer={} keyboard={} axis={} grabPointer={} grabKeyboard={}",
        c.pointer,
        c.keyboard,
        c.axis,
        c.grab_pointer,
        c.grab_keyboard
    );
}

/// オブジェクトの未知キーを `ctx.key` 形式で報告する。
/// 実行時パースは将来互換のため未知キーを無視するが、validateではタイポ検出を優先する。
fn check_unknown_keys(
    value: &serde_json::Value,
    allowed: &[&str],
    ctx: &str,
    errors: &mut Vec<String>,
) {
    if let Some(obj) = value.as_object() {
        for key in obj.keys() {
            if !allowed.contains(&key.as_str()) {
                errors.push(format!("{ctx}.{key}: unknown key"));
            }
        }
    }
}

/// `/api/config/validate` の実装。状態は変更せず、入力の形だけを検査する。
/// 受け付けるキー: `configure`, `inputPolicy`, `inputCapture`, `keybinds`,
/// `windowFlags`, `workspace`。未知キーはタイポ検出のためエラーにする。
pub(crate) fn validate_config_json(raw: &str) -> serde_json::Value {
    use serde_json::Value;
    let mut errors: Vec<String> = Vec::new();
    let value: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            return serde_json::json!({"ok": false, "errors": [format!("invalid JSON: {e}")]});
        }
    };
    let Some(obj) = value.as_object() else {
        return serde_json::json!({"ok": false, "errors": ["body must be a JSON object"]});
    };
    if obj.is_empty() {
        errors.push("body is empty".into());
    }
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "configure"
                | "inputPolicy"
                | "inputCapture"
                | "keybinds"
                | "windowRules"
                | "windowFlags"
                | "workspace"
        ) {
            errors.push(format!("unknown key '{key}'"));
        }
    }
    if let Some(v) = obj.get("configure") {
        if let Err(e) = serde_json::from_value::<RenderConfigJson>(v.clone()) {
            errors.push(format!("configure: {e}"));
        }
    }
    if let Some(v) = obj.get("inputPolicy") {
        if let Err(e) = serde_json::from_value::<InputPolicyJson>(v.clone()) {
            errors.push(format!("inputPolicy: {e}"));
        }
    }
    if let Some(v) = obj.get("inputCapture") {
        if let Err(e) = serde_json::from_value::<InputCaptureJson>(v.clone()) {
            errors.push(format!("inputCapture: {e}"));
        }
    }
    if let Some(v) = obj.get("keybinds") {
        match v.as_array() {
            Some(arr) => {
                for (i, entry) in arr.iter().enumerate() {
                    if let Err(e) =
                        serde_json::from_value::<crate::keybinds::KeybindJson>(entry.clone())
                    {
                        errors.push(format!("keybinds[{i}]: {e}"));
                    }
                }
                let parsed = crate::keybinds::parse_keybinds(&v.to_string());
                if parsed.len() != arr.len() {
                    errors.push(format!(
                        "keybinds: {}/{} entries are valid (unknown mod/action or empty spawn/emit)",
                        parsed.len(),
                        arr.len()
                    ));
                }
            }
            None => errors.push("keybinds: must be an array".into()),
        }
    }
    if let Some(v) = obj.get("windowRules") {
        if let Err(e) = crate::rules::parse_rules(&v.to_string()) {
            errors.push(format!("windowRules: {e}"));
        }
    }
    if let Some(v) = obj.get("windowFlags") {
        let mut wm = crate::wm::WmState::default();
        if let Err(e) = wm.patch(&v.to_string()) {
            errors.push(format!("windowFlags: {e}"));
        }
    }
    if let Some(v) = obj.get("workspace") {
        if v.as_u64().is_none() {
            errors.push("workspace: must be a non-negative integer".into());
        }
    }
    // ネストした未知キーも検出する (実行時は無視されるがvalidateでは弾く)
    if let Some(cfg) = obj.get("configure").and_then(Value::as_object) {
        for key in cfg.keys() {
            if !matches!(
                key.as_str(),
                "cursor" | "overlay" | "animations" | "effects" | "layout" | "grid" | "window"
            ) {
                errors.push(format!("configure.{key}: unknown key"));
            }
        }
        if let Some(v) = cfg.get("layout") {
            check_unknown_keys(v, &["gap", "margin"], "configure.layout", &mut errors);
        }
        if let Some(v) = cfg.get("window") {
            check_unknown_keys(v, &["margin", "titlebar"], "configure.window", &mut errors);
        }
        if let Some(v) = cfg.get("grid") {
            check_unknown_keys(
                v,
                &[
                    "show",
                    "step",
                    "stepX",
                    "stepY",
                    "color",
                    "alpha",
                    "fill",
                    "fillAlpha",
                ],
                "configure.grid",
                &mut errors,
            );
        }
        if let Some(v) = cfg.get("effects") {
            check_unknown_keys(
                v,
                &[
                    "enabled",
                    "shadows",
                    "dim",
                    "dimStrength",
                    "radius",
                    "shadowColor",
                    "shadowOpacity",
                    "shadowBlur",
                    "shadowOffsetX",
                    "shadowOffsetY",
                    "borderWidth",
                    "borderColor",
                ],
                "configure.effects",
                &mut errors,
            );
        }
        if let Some(v) = cfg.get("animations") {
            check_unknown_keys(
                v,
                &[
                    "enabled",
                    "duration",
                    "easing",
                    "fade",
                    "slide",
                    "reduceMotion",
                    "zoom",
                    "marks",
                ],
                "configure.animations",
                &mut errors,
            );
            if let Some(z) = v.get("zoom") {
                check_unknown_keys(
                    z,
                    &["enabled", "duration", "easing"],
                    "configure.animations.zoom",
                    &mut errors,
                );
            }
        }
    }
    if let Some(v) = obj.get("inputPolicy") {
        check_unknown_keys(
            v,
            &[
                "clickToFocus",
                "raiseOnClick",
                "blurOnBackgroundClick",
                "focusNewWindows",
                "dragButton",
                "dragMods",
                "resizeButton",
                "resizeMods",
            ],
            "inputPolicy",
            &mut errors,
        );
    }
    if let Some(v) = obj.get("inputCapture") {
        check_unknown_keys(
            v,
            &["pointer", "keyboard", "axis", "grabPointer", "grabKeyboard"],
            "inputCapture",
            &mut errors,
        );
    }
    if let Some(v) = obj.get("windowFlags") {
        check_unknown_keys(
            v,
            &[
                "id",
                "floating",
                "minimized",
                "alwaysOnTop",
                "always_on_top",
                "workspace",
            ],
            "windowFlags",
            &mut errors,
        );
        if let Some(f) = v.get("floating") {
            check_unknown_keys(
                f,
                &["x", "y", "w", "h"],
                "windowFlags.floating",
                &mut errors,
            );
        }
    }
    if let Some(arr) = obj.get("keybinds").and_then(Value::as_array) {
        for (i, entry) in arr.iter().enumerate() {
            check_unknown_keys(
                entry,
                &["mods", "code", "action", "repeat"],
                &format!("keybinds[{i}]"),
                &mut errors,
            );
        }
    }
    serde_json::json!({ "ok": errors.is_empty(), "errors": errors })
}

#[cfg(test)]
mod tests {
    use super::validate_config_json;

    #[test]
    fn validate_accepts_known_keys() {
        let v = validate_config_json(
            r#"{"configure":{"layout":{"gap":12}},"inputPolicy":{"clickToFocus":false},"keybinds":[{"code":1,"action":"close"}],"workspace":2}"#,
        );
        assert_eq!(v["ok"], true, "{v}");
    }

    #[test]
    fn validate_reports_typos_and_bad_values() {
        let v = validate_config_json(
            r#"{"configure":{"grid":{"show":"yes"}},"keybind":[],"workspace":-1}"#,
        );
        assert_eq!(v["ok"], false);
        let errs = v["errors"].as_array().unwrap();
        assert!(errs
            .iter()
            .any(|e| e.as_str().unwrap().contains("unknown key")));
        assert!(errs
            .iter()
            .any(|e| e.as_str().unwrap().contains("configure")));
        assert!(errs
            .iter()
            .any(|e| e.as_str().unwrap().contains("workspace")));
    }

    #[test]
    fn validate_rejects_unknown_keybind_action() {
        let v = validate_config_json(r#"{"keybinds":[{"code":1,"action":"nope"}]}"#);
        assert_eq!(v["ok"], false);
    }

    #[test]
    fn validate_reports_nested_typos() {
        let v = validate_config_json(r#"{"configure":{"grid":{"show":true,"shw":1}}}"#);
        assert_eq!(v["ok"], false, "{v}");
        let errs = v["errors"].as_array().unwrap();
        assert!(
            errs.iter()
                .any(|e| e.as_str().unwrap().contains("configure.grid.shw")),
            "{v}"
        );
    }
}
