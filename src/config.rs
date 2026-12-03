//! JS設定 (`configure` / `inputPolicy` / `inputCapture`) の適用。
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;

/// JSの `Nexus.configure({...})` を描画フラグに反映する。省略時は現状維持。
pub(crate) fn apply_render_config(state: &mut NexusState, json: &str) {
    state.redraw_dirty = true;
    // 全体設定が変わると per-window スタイルの既定も変わるため再解決する
    state.style_dirty = true;
    state.decoration_dirty = true;
    match serde_json::from_str::<RenderConfigJson>(json) {
        Ok(cfg) => {
            if let Some(draw_cursor) = cfg.cursor {
                state.render_flags.draw_cursor = draw_cursor;
            }
            if let Some(draw_overlay) = cfg.overlay {
                state.render_flags.draw_overlay = draw_overlay;
                if draw_overlay {
                    state.ui_scenes.mark_dirty();
                } else {
                    // overlayは非表示でもDOM focusとIME transactionは残るため、
                    // 無効化境界で明示的に解除する。animation判定も停止して
                    // 描画されないsceneでcompositorがbusyにならないようにする。
                    state.ui_scenes.clear_all_focus();
                    state.ui_scenes.stop_animations();
                    state.sync_overlay_ime();
                }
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
            if let Some(kb) = cfg.keyboard {
                apply_keyboard_config(state, kb);
            }
            if let Some(theme) = cfg.theme {
                match state.theme.set_global(&theme) {
                    Ok(()) => {
                        state.apply_theme(None);
                        js::set_theme_snapshot(state.theme.to_json().to_string());
                        js::emit_theme_changed("global", &state.theme.to_json());
                        tracing::info!("theme: global theme updated via configure");
                    }
                    Err(e) => tracing::warn!("theme rejected: {e}"),
                }
            }
            if let Some(input) = cfg.input {
                apply_input_device_config(state, input);
            }
            if let Some(notifications) = cfg.notifications {
                if let Some(v) = notifications.zone_hint {
                    state.render_flags.notification_zone_hint = v;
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
                "render config applied: draw_cursor={} draw_overlay={} anim(enabled={} reduce_motion={} {}ms easing={} budget={}ms) fx(enabled={} shadows={} dim={}) layout(gap={} margin={}) window(margin={} titlebar={})",
                state.render_flags.draw_cursor,
                state.render_flags.draw_overlay,
                state.anim_config.enabled,
                state.anim_config.reduced_motion,
                state.anim_config.duration_ms,
                state.anim_config.easing.as_str(),
                state.anim_config.frame_budget_ms,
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

/// `Nexus.configure({keyboard})` をXKB/リピート設定へ反映する。省略キーは現状維持。
/// 失敗時は現在の設定を維持する (壊れたキーマップへ切り替えない)。
fn apply_keyboard_config(state: &mut NexusState, j: KeyboardJson) {
    let mut next = state.keyboard_config.clone();
    let mut xkb_changed = false;
    if let Some(v) = j.rules {
        xkb_changed |= next.rules != v;
        next.rules = v;
    }
    if let Some(v) = j.model {
        xkb_changed |= next.model != v;
        next.model = v;
    }
    if let Some(v) = j.layout {
        xkb_changed |= next.layout != v;
        next.layout = v;
    }
    if let Some(v) = j.variant {
        xkb_changed |= next.variant != v;
        next.variant = v;
    }
    if let Some(v) = j.options {
        xkb_changed |= next.options != v;
        next.options = v;
    }
    if let Some(v) = j.repeat_delay {
        next.repeat_delay = v.clamp(1, 2000);
    }
    if let Some(v) = j.repeat_rate {
        next.repeat_rate = v.clamp(1, 200);
    }
    let repeat_changed = next.repeat_delay != state.keyboard_config.repeat_delay
        || next.repeat_rate != state.keyboard_config.repeat_rate;
    if !xkb_changed && !repeat_changed {
        return;
    }
    let Some(kb) = state.seat.get_keyboard() else {
        tracing::warn!("keyboard: no keyboard handle; config stored for next start");
        state.keyboard_config = next;
        return;
    };
    if xkb_changed {
        if let Err(e) = kb.set_xkb_config(state, next.to_xkb()) {
            tracing::warn!("keyboard: invalid XKB config, keeping previous: {e:?}");
            return;
        }
    }
    if repeat_changed {
        kb.change_repeat_info(next.repeat_rate, next.repeat_delay);
    }
    tracing::info!(
        "keyboard config applied: layout='{}' variant='{}' options='{}' repeat={}ms/{}Hz",
        next.layout,
        next.variant,
        next.options,
        next.repeat_delay,
        next.repeat_rate
    );
    state.keyboard_config = next;
}

/// `Nexus.configure({input})` をlibinputデバイス設定へ反映する。
/// winit (ネスト) では保持のみで、DRMで次回のデバイス追加/設定変更時に適用する。
fn apply_input_device_config(state: &mut NexusState, j: InputDeviceJson) {
    let c = &mut state.input_device_config;
    if let Some(v) = j.tap_to_click {
        c.tap_to_click = Some(v);
    }
    if let Some(v) = j.tap_drag {
        c.tap_drag = Some(v);
    }
    if let Some(v) = j.tap_drag_lock {
        c.tap_drag_lock = Some(v);
    }
    if let Some(v) = j.natural_scroll {
        c.natural_scroll = Some(v);
    }
    if let Some(v) = j.accel_speed {
        c.accel_speed = Some(v.clamp(-1.0, 1.0));
    }
    if let Some(s) = j.accel_profile {
        match AccelProfileKind::parse(&s) {
            Some(p) => c.accel_profile = Some(p),
            None => tracing::warn!("input: unknown accelProfile '{s}' (adaptive|flat)"),
        }
    }
    if let Some(v) = j.left_handed {
        c.left_handed = Some(v);
    }
    if let Some(v) = j.middle_emulation {
        c.middle_emulation = Some(v);
    }
    tracing::info!(
        "input device config applied: tapToClick={:?} tapDrag={:?} naturalScroll={:?} accelSpeed={:?} accelProfile={:?} leftHanded={:?} middleEmulation={:?}",
        state.input_device_config.tap_to_click,
        state.input_device_config.tap_drag,
        state.input_device_config.natural_scroll,
        state.input_device_config.accel_speed,
        state.input_device_config.accel_profile.map(AccelProfileKind::as_str),
        state.input_device_config.left_handed,
        state.input_device_config.middle_emulation,
    );
    #[cfg(feature = "drm")]
    {
        let cfg = state.input_device_config.clone();
        for device in &mut state.input_devices {
            backend_drm::apply_device_config(device, &cfg);
        }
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
                "cursor"
                    | "overlay"
                    | "animations"
                    | "effects"
                    | "layout"
                    | "grid"
                    | "window"
                    | "keyboard"
                    | "input"
                    | "notifications"
                    | "theme"
            ) {
                errors.push(format!("configure.{key}: unknown key"));
            }
        }
        if let Some(v) = cfg.get("notifications") {
            check_unknown_keys(v, &["zoneHint"], "configure.notifications", &mut errors);
        }
        if let Some(v) = cfg.get("theme") {
            // テーマ patch はオブジェクトのみ (中身はテーマ側の検証に任せる)。
            if !v.is_object() {
                errors.push("configure.theme: expected an object".into());
            }
        }
        if let Some(v) = cfg.get("keyboard") {
            check_unknown_keys(
                v,
                &[
                    "rules",
                    "model",
                    "layout",
                    "variant",
                    "options",
                    "repeatDelay",
                    "repeatRate",
                ],
                "configure.keyboard",
                &mut errors,
            );
        }
        if let Some(v) = cfg.get("input") {
            check_unknown_keys(
                v,
                &[
                    "tapToClick",
                    "tapDrag",
                    "tapDragLock",
                    "naturalScroll",
                    "accelSpeed",
                    "accelProfile",
                    "leftHanded",
                    "middleEmulation",
                ],
                "configure.input",
                &mut errors,
            );
            if let Some(p) = v.get("accelProfile") {
                match p.as_str() {
                    Some(s) if AccelProfileKind::parse(s).is_some() => {}
                    _ => errors.push(
                        "configure.input.accelProfile: must be \"adaptive\" or \"flat\"".into(),
                    ),
                }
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
                    "frameBudget",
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

    #[test]
    fn validate_accepts_keyboard_and_input() {
        let v = validate_config_json(
            r#"{"configure":{"keyboard":{"layout":"jp","variant":"kana","repeatDelay":250,"repeatRate":30},"input":{"tapToClick":true,"naturalScroll":true,"accelProfile":"flat","accelSpeed":0.2}}}"#,
        );
        assert_eq!(v["ok"], true, "{v}");
    }

    #[test]
    fn validate_rejects_keyboard_and_input_typos() {
        let v = validate_config_json(
            r#"{"configure":{"keyboard":{"layot":"jp"},"input":{"accelProfile":"turbo"}}}"#,
        );
        assert_eq!(v["ok"], false, "{v}");
        let errs = v["errors"].as_array().unwrap();
        assert!(
            errs.iter()
                .any(|e| e.as_str().unwrap().contains("configure.keyboard.layot")),
            "{v}"
        );
        assert!(
            errs.iter()
                .any(|e| e.as_str().unwrap().contains("accelProfile")),
            "{v}"
        );
    }

    /// `POST /api/configure` は検証を通過해야実際に適用される。
    ///
    /// 通知ゾーン表示 (`notifications.zoneHint`) とテーマ (`theme`) は
    /// JS API (`Nexus.configure`) では動くが、HTTP の検証で弾かれると
    /// 「API ごとに挙動が違う」状態になる。
    #[test]
    fn validate_accepts_notification_zone_and_theme() {
        let v = validate_config_json(
            r##"{"configure":{"notifications":{"zoneHint":false},"theme":{"accent":"#ff8a3d"}}}"##,
        );
        assert_eq!(v["ok"], true, "{v}");
    }

    #[test]
    fn validate_rejects_notification_zone_typos() {
        let v = validate_config_json(r#"{"configure":{"notifications":{"zoneHintt":false}}}"#);
        assert_eq!(v["ok"], false, "{v}");
        let errs = v["errors"].as_array().unwrap();
        assert!(
            errs.iter().any(|e| e
                .as_str()
                .unwrap()
                .contains("configure.notifications.zoneHintt")),
            "{v}"
        );
    }

    #[test]
    fn validate_rejects_a_non_object_theme() {
        let v = validate_config_json(r##"{"configure":{"theme":"#ff8a3d"}}"##);
        assert_eq!(v["ok"], false, "{v}");
    }
}
