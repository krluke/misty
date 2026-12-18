//! JS設定 (`configure` / `inputPolicy` / `inputCapture`) の適用。
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;
use crate::schema::check_unknown_keys;

/// JSの `Nexus.configure({...})` を描画フラグに反映する。省略時は現状維持。
pub(crate) fn apply_render_config(state: &mut NexusState, json: &str) {
    state.redraw_dirty = true;
    // 全体設定が変わると per-window スタイルの既定も変わるため再解決する
    state.style_dirty = true;
    state.decoration_dirty = true;
    let mut errors: Vec<String> = Vec::new();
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
                // 未知キー検証: "per_output" は D-7 で追加された出力別ポリシーなので、
                // LayoutPolicyJson::KEYS に含まれない。ここでは一旦許可し、
                // 後段で手動パースする。
                let layout_value = serde_json::to_value(&layout).unwrap_or_default();
                let mut layout_for_check = layout_value.clone();
                if let Some(obj) = layout_for_check.as_object_mut() {
                    obj.remove("per_output");
                }
                check_unknown_keys(
                    &layout_for_check,
                    LayoutPolicyJson::KEYS,
                    "configure.layout",
                    &mut errors,
                );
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
                // D-7: 出力別レイアウトポリシー上書きを手動パースして適用する。
                if let Some(per_output_val) = layout_value.get("per_output") {
                    if let Some(per_output_map) = per_output_val.as_object() {
                        for (name, override_val) in per_output_map {
                            let mut override_policy = LayoutPolicyOverride::default();
                            if let Some(gap) = override_val.get("gap").and_then(|v| v.as_i64()) {
                                override_policy.gap = Some(gap.clamp(0, 128) as i32);
                            }
                            if let Some(margin) =
                                override_val.get("margin").and_then(|v| v.as_i64())
                            {
                                override_policy.margin = Some(margin.clamp(0, 512) as i32);
                            }
                            if let Some(preset) =
                                override_val.get("preset").and_then(|v| v.as_str())
                            {
                                override_policy.preset = Some(preset.to_string());
                            }
                            state
                                .layout_policy
                                .per_output
                                .insert(name.clone(), override_policy);
                        }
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
                // D-7: 出力別窓装飾ポリシー上書きを raw JSON から手動パースして適用。
                // `Nexus.configure({window:{per_output:...}})` のペイロードは
                // `{"window":{...}}` (configure 包みではない) のため直接 window を見る。
                // `per_output:null` は出力別上書きを全てクリアする。
                if let Ok(raw) = serde_json::from_str::<serde_json::Value>(json) {
                    if let Some(per_output_val) =
                        raw.get("window").and_then(|w| w.get("per_output"))
                    {
                        if per_output_val.is_null() {
                            state.window_config.per_output.clear();
                        } else if let Some(per_output_map) = per_output_val.as_object() {
                            for (name, override_val) in per_output_map {
                                let mut override_cfg = WindowConfigOverride::default();
                                if let Some(m) = override_val.get("margin").and_then(|v| v.as_i64())
                                {
                                    override_cfg.margin = Some(m.clamp(0, 128) as i32);
                                }
                                if let Some(t) =
                                    override_val.get("titlebar").and_then(|v| v.as_bool())
                                {
                                    override_cfg.titlebar = Some(t);
                                }
                                state
                                    .window_config
                                    .per_output
                                    .insert(name.clone(), override_cfg);
                            }
                        }
                    }
                    state.layout_dirty = true;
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
            if let Some(accessibility) = cfg.accessibility {
                if let Some(high_contrast) = accessibility.high_contrast {
                    if state.high_contrast != high_contrast {
                        state.high_contrast = high_contrast;
                        state.apply_theme(None);
                        tracing::info!("accessibility: highContrast={high_contrast}");
                    }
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

/// 1セクションだけを `/api/config/validate` と同じ規則で検証する。
///
/// HTTP (`POST /api/configure` 等) と JS (`Nexus.configure` 等) が **同じ
/// 検証関数** を通るようにする (受理キーの parity を担保)。
pub(crate) fn validate_section(section: &str, value: &serde_json::Value) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert(section.to_string(), value.clone());
    validate_config_json(&serde_json::Value::Object(obj).to_string())
}

/// 1セクション分のJSON文字列を検証し、エラー一覧を返す。
///
/// JS 側 (`Nexus.configure` 等) から使う。未知キーは JS 経路では前方互換のため
/// 無視されるが、**警告としてログに出す** (タイポ検出)。
pub(crate) fn validate_section_errors(section: &str, raw: &str) -> Vec<String> {
    use serde_json::Value;
    let value: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => return vec![format!("invalid JSON: {e}")],
    };
    let res = validate_section(section, &value);
    res.get("errors")
        .and_then(|e| e.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// `/api/config/validate` の実装。状態は変更せず、入力の形だけを検査する。
///
/// 受け付けるキー: `configure`, `inputPolicy`, `inputCapture`, `keybinds`,
/// `windowFlags`, `workspace`。未知キーはタイポ検出のためエラーにする。
///
/// **各セクションの許可キーは型定義 (`src/schema.rs` の `json_schema!`) から
/// 生成した `KEYS` を参照する**。実装が受理するキーと検証が許可するキーが
/// ずれる (JS/HTTP の parity 割れ) ことを構造的に防ぐため。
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
        check_unknown_keys(
            &Value::Object(cfg.clone()),
            RenderConfigJson::KEYS,
            "configure",
            &mut errors,
        );
        if let Some(v) = cfg.get("theme") {
            // テーマ patch はオブジェクトのみ (中身はテーマ側の検証に任せる)。
            if !v.is_object() {
                errors.push("configure.theme: expected an object".into());
            }
        }
        if let Some(v) = cfg.get("keyboard") {
            check_unknown_keys(v, KeyboardJson::KEYS, "configure.keyboard", &mut errors);
        }
        if let Some(v) = cfg.get("accessibility") {
            check_unknown_keys(
                v,
                AccessibilityJson::KEYS,
                "configure.accessibility",
                &mut errors,
            );
        }
        if let Some(v) = cfg.get("input") {
            check_unknown_keys(v, InputDeviceJson::KEYS, "configure.input", &mut errors);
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
            check_unknown_keys(v, LayoutPolicyJson::KEYS, "configure.layout", &mut errors);
        }
        if let Some(v) = cfg.get("window") {
            check_unknown_keys(v, WindowConfigJson::KEYS, "configure.window", &mut errors);
        }
        if let Some(v) = cfg.get("grid") {
            check_unknown_keys(v, GridConfigJson::KEYS, "configure.grid", &mut errors);
        }
        if let Some(v) = cfg.get("effects") {
            check_unknown_keys(
                v,
                effects::EffectsConfigJson::KEYS,
                "configure.effects",
                &mut errors,
            );
        }
        if let Some(v) = cfg.get("animations") {
            check_unknown_keys(
                v,
                anim::AnimConfigJson::KEYS,
                "configure.animations",
                &mut errors,
            );
            if let Some(z) = v.get("zoom") {
                check_unknown_keys(
                    z,
                    anim::ZoomAnimJson::KEYS,
                    "configure.animations.zoom",
                    &mut errors,
                );
            }
        }
    }
    if let Some(v) = obj.get("inputPolicy") {
        check_unknown_keys(v, InputPolicyJson::KEYS, "inputPolicy", &mut errors);
    }
    if let Some(v) = obj.get("inputCapture") {
        check_unknown_keys(v, InputCaptureJson::KEYS, "inputCapture", &mut errors);
    }
    if let Some(v) = obj.get("windowFlags") {
        check_unknown_keys(
            v,
            crate::wm::WindowFlagsPatchJson::KEYS,
            "windowFlags",
            &mut errors,
        );
        if let Some(f) = v.get("floating") {
            check_unknown_keys(
                f,
                crate::wm::FloatRect::KEYS,
                "windowFlags.floating",
                &mut errors,
            );
        }
    }
    if let Some(arr) = obj.get("keybinds").and_then(Value::as_array) {
        for (i, entry) in arr.iter().enumerate() {
            check_unknown_keys(
                entry,
                crate::keybinds::KeybindJson::KEYS,
                &format!("keybinds[{i}]"),
                &mut errors,
            );
            if let Some(w) = entry.get("when") {
                check_unknown_keys(
                    w,
                    crate::keybinds::KeybindWhen::KEYS,
                    &format!("keybinds[{i}].when"),
                    &mut errors,
                );
            }
        }
    }
    serde_json::json!({ "ok": errors.is_empty(), "errors": errors })
}

#[cfg(test)]
mod tests {
    use super::validate_config_json;
    use super::*;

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

    /// `POST /api/configure` は検証を通過してテーマ (`theme`) を適用できる。
    #[test]
    fn validate_accepts_theme_and_rejects_removed_notification_config() {
        let v = validate_config_json(r##"{"configure":{"theme":{"accent":"#ff8a3d"}}}"##);
        assert_eq!(v["ok"], true, "{v}");

        // 通知設定はコアから削除済み: 未知のキーとして弾く。
        let v = validate_config_json(r#"{"configure":{"notifications":{"zoneHint":false}}}"#);
        assert_eq!(v["ok"], false, "{v}");
        let errs = v["errors"].as_array().unwrap();
        assert!(
            errs.iter()
                .any(|e| e.as_str().unwrap().contains("configure.notifications")),
            "{v}"
        );
    }

    #[test]
    fn validate_rejects_a_non_object_theme() {
        let v = validate_config_json(r##"{"configure":{"theme":"#ff8a3d"}}"##);
        assert_eq!(v["ok"], false, "{v}");
    }

    // -----------------------------------------------------------------
    // Q-6: JS/HTTP API の parity (入力契約の単一正本)
    // -----------------------------------------------------------------

    /// スキーマ表 (`KEYS`) のサンプル。
    ///
    /// 各要素は (envelopeテンプレート, セクションのJSON, 期待するキー集合,
    /// 単一キーを试验するときに常に添える必須キー)。
    /// テンプレート中の `%s` にセクションJSONを差し込む。
    /// サンプルは **全キー入り** にしてあり、キー集合が `KEYS` と一致することを
    /// テストで固定する (実装側と検証側がずれたら落ちる)。
    fn schema_cases() -> Vec<(
        &'static str,
        serde_json::Value,
        Vec<&'static str>,
        Vec<&'static str>,
    )> {
        use serde_json::json;
        vec![
            (
                r#"{"configure":%s}"#,
                json!({
                    "cursor": true,
                    "overlay": true,
                    "animations": {
                        "enabled": true,
                        "duration": 100,
                        "easing": "cubic-out",
                        "fade": true,
                        "slide": true,
                        "reduceMotion": false,
                        "zoom": {"enabled": true, "duration": 200, "easing": "linear"},
                        "marks": "high",
                        "frameBudget": 8
                    },
                    "effects": {
                        "enabled": true,
                        "shadows": true,
                        "dim": true,
                        "dimStrength": 0.2,
                        "radius": 4,
                        "shadowColor": "#000000",
                        "shadowOpacity": 0.5,
                        "shadowBlur": 8,
                        "shadowOffsetX": 0,
                        "shadowOffsetY": 2,
                        "borderWidth": 1,
                        "borderColor": "#ffffff"
                    },
                    "layout": {"gap": 8, "margin": 4, "preset": "columns"},
                    "grid": {
                        "show": true,
                        "step": 64,
                        "stepX": 64,
                        "stepY": 64,
                        "color": "#ffffff",
                        "alpha": 0.1,
                        "fill": "#000000",
                        "fillAlpha": 0.2
                    },
                    "window": {"margin": 8, "titlebar": true},
                    "keyboard": {
                        "rules": "evdev",
                        "model": "pc105",
                        "layout": "us",
                        "variant": "dvorak",
                        "options": "grp:alt_shift_toggle",
                        "repeatDelay": 250,
                        "repeatRate": 30
                    },
                    "input": {
                        "tapToClick": true,
                        "tapDrag": true,
                        "tapDragLock": true,
                        "naturalScroll": true,
                        "accelSpeed": 0.2,
                        "accelProfile": "flat",
                        "leftHanded": true,
                        "middleEmulation": true
                    },
                    "theme": {"accent": "#ff8a3d"},
                    "accessibility": {"highContrast": true}
                }),
                RenderConfigJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"configure":{"animations":%s}}"#,
                json!({
                    "enabled": true,
                    "duration": 100,
                    "easing": "cubic-out",
                    "fade": true,
                    "slide": true,
                    "reduceMotion": false,
                    "zoom": {"enabled": true, "duration": 200, "easing": "linear"},
                    "marks": "high",
                    "frameBudget": 8
                }),
                anim::AnimConfigJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"configure":{"animations":{"zoom":%s}}}"#,
                json!({"enabled": true, "duration": 200, "easing": "linear"}),
                anim::ZoomAnimJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"configure":{"effects":%s}}"#,
                json!({
                    "enabled": true,
                    "shadows": true,
                    "dim": true,
                    "dimStrength": 0.2,
                    "radius": 4,
                    "shadowColor": "#000000",
                    "shadowOpacity": 0.5,
                    "shadowBlur": 8,
                    "shadowOffsetX": 0,
                    "shadowOffsetY": 2,
                    "borderWidth": 1,
                    "borderColor": "#ffffff"
                }),
                effects::EffectsConfigJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"configure":{"layout":%s}}"#,
                json!({"gap": 8, "margin": 4, "preset": "columns"}),
                LayoutPolicyJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"configure":{"grid":%s}}"#,
                json!({
                    "show": true,
                    "step": 64,
                    "stepX": 64,
                    "stepY": 64,
                    "color": "#ffffff",
                    "alpha": 0.1,
                    "fill": "#000000",
                    "fillAlpha": 0.2
                }),
                GridConfigJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"configure":{"window":%s}}"#,
                json!({"margin": 8, "titlebar": true}),
                WindowConfigJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"configure":{"keyboard":%s}}"#,
                json!({
                    "rules": "evdev",
                    "model": "pc105",
                    "layout": "us",
                    "variant": "dvorak",
                    "options": "grp:alt_shift_toggle",
                    "repeatDelay": 250,
                    "repeatRate": 30
                }),
                KeyboardJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"configure":{"input":%s}}"#,
                json!({
                    "tapToClick": true,
                    "tapDrag": true,
                    "tapDragLock": true,
                    "naturalScroll": true,
                    "accelSpeed": 0.2,
                    "accelProfile": "flat",
                    "leftHanded": true,
                    "middleEmulation": true
                }),
                InputDeviceJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"inputPolicy":%s}"#,
                json!({
                    "clickToFocus": true,
                    "raiseOnClick": true,
                    "blurOnBackgroundClick": true,
                    "focusNewWindows": true,
                    "dragButton": 272,
                    "dragMods": ["ctrl"],
                    "resizeButton": 273,
                    "resizeMods": ["ctrl"]
                }),
                InputPolicyJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"inputCapture":%s}"#,
                json!({
                    "pointer": true,
                    "keyboard": true,
                    "axis": true,
                    "grabPointer": true,
                    "grabKeyboard": true
                }),
                InputCaptureJson::KEYS.to_vec(),
                vec![],
            ),
            (
                r#"{"windowFlags":%s}"#,
                json!({
                    "id": 1,
                    "floating": {"x": 0, "y": 0, "w": 320, "h": 240},
                    "minimized": false,
                    "alwaysOnTop": true,
                    "always_on_top": false,
                    "workspace": 1
                }),
                crate::wm::WindowFlagsPatchJson::KEYS.to_vec(),
                vec!["id"],
            ),
            (
                r#"{"keybinds":[%s]}"#,
                json!({
                    "mods": ["ctrl"],
                    "code": 24,
                    "action": "close",
                    "repeat": false,
                    "when": {"appId": "foot"}
                }),
                crate::keybinds::KeybindJson::KEYS.to_vec(),
                vec!["code", "action"],
            ),
            (
                r#"{"keybinds":[{"code":24,"action":"close","when":%s}]}"#,
                json!({
                    "appId": "foot",
                    "title": "term",
                    "cmd": "foot",
                    "workspace": 1,
                    "floating": false,
                    "minimized": false,
                    "fullscreen": false,
                    "maximized": false
                }),
                crate::keybinds::KeybindWhen::KEYS.to_vec(),
                vec![],
            ),
        ]
    }

    /// スキーマ表と実装 (型定義) がずれず、検証が全キーを受け付けること。
    ///
    /// これが「JS/HTTP の parity」の cores: **実装が持つキーはすべて HTTP の
    /// 検証でも通る** (逆に、未知キーは弾かれる)。
    #[test]
    fn every_declared_key_is_accepted_and_unknown_keys_are_rejected() {
        for (template, sample, keys, required) in schema_cases() {
            let body = template.replace("%s", &sample.to_string());
            let v = validate_config_json(&body);
            assert_eq!(v["ok"], true, "full sample rejected: {body} -> {v}");

            // サンプルのキー集合 == KEYS ( drift の検出 )
            let mut got: Vec<String> = sample
                .as_object()
                .expect("sample must be an object")
                .keys()
                .cloned()
                .collect();
            got.sort();
            let mut want: Vec<String> = keys.iter().map(|s| s.to_string()).collect();
            want.sort();
            assert_eq!(got, want, "sample and KEYS drifted apart: {body}");

            // キーを1つだけ送っても通る (各キーが検証で許可されていること)
            let obj = sample.as_object().unwrap();
            for (key, value) in obj {
                let mut one = serde_json::Map::new();
                for req in &required {
                    one.insert((*req).to_string(), obj[*req].clone());
                }
                one.insert(key.clone(), value.clone());
                let body = template.replace("%s", &serde_json::Value::Object(one).to_string());
                let v = validate_config_json(&body);
                assert_eq!(v["ok"], true, "key '{key}' rejected: {body} -> {v}");
            }

            // 未知キーは弾かれる (タイポ検出)
            let mut broken = sample.clone();
            broken
                .as_object_mut()
                .unwrap()
                .insert("__typo__".into(), serde_json::json!(true));
            let body = template.replace("%s", &broken.to_string());
            let v = validate_config_json(&body);
            assert_eq!(v["ok"], false, "unknown key accepted: {body} -> {v}");
        }
    }

    /// 実装済みだが HTTP の検証が弾いていたキー (parity 割れ) の回帰。
    ///
    /// - `layout.preset` … 内蔵レイアウトのプリセット (JS では動いていた)
    /// - `keybinds[].when` … 発火条件 (JS では動いていた)
    #[test]
    fn validate_accepts_keys_the_implementation_already_supported() {
        let v = validate_config_json(r#"{"configure":{"layout":{"preset":"columns"}}}"#);
        assert_eq!(v["ok"], true, "{v}");

        let v = validate_config_json(
            r#"{"keybinds":[{"code":24,"action":"close","when":{"appId":"foot"}}]}"#,
        );
        assert_eq!(v["ok"], true, "{v}");

        let v = validate_config_json(
            r#"{"keybinds":[{"code":24,"action":"close","when":{"appidd":"foot"}}]}"#,
        );
        assert_eq!(v["ok"], false, "{v}");
    }

    /// JS 経路 (`Nexus.configure`) も HTTP と同じ検証結果を使う。
    ///
    /// JS は前方互換のため未知キーは無視するが、**警告に出す** ため、
    /// 検証結果は HTTP 側と一致する (同じキーが「認識される」)。
    #[test]
    fn js_section_validation_matches_the_http_section() {
        let errors = super::validate_section_errors("configure", r#"{"notificatoins":{}}"#);
        assert!(
            errors.iter().any(|e| e.contains("configure.notificatoins")),
            "{errors:?}"
        );

        // 正しいキーは警告なし
        let errors =
            super::validate_section_errors("configure", r##"{"theme":{"accent":"#ff8a3d"}}"##);
        assert!(errors.is_empty(), "{errors:?}");

        // 1セクションだけを検証できる (HTTP と同じ関数を使う)
        let v = super::validate_section(
            "configure",
            &serde_json::json!({"theme": {"accent": "#ff8a3d"}}),
        );
        assert_eq!(v["ok"], true, "{v}");
    }

    /// Q-3: 回帰 fuzz corpus (config 入力) が panic せず、常に
    /// `{ok, errors[]}` の形を返すことを確認する。
    #[test]
    fn fuzz_corpus_config_inputs_never_panic() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fuzz-corpus");
        let mut count = 0usize;
        for entry in std::fs::read_dir(&dir).expect("fuzz corpus directory") {
            let path = entry.expect("dir entry").path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if !name.starts_with("config_") || !name.ends_with(".json") {
                continue;
            }
            let raw = std::fs::read_to_string(&path).expect("corpus file");
            let out = validate_config_json(&raw);
            assert!(out.get("ok").is_some(), "{name}: {out}");
            assert!(
                out.get("errors").and_then(|v| v.as_array()).is_some(),
                "{name}: errors must be an array: {out}"
            );
            // section 単位の検証も同じ入力を安全に扱う。
            let errors = super::validate_section_errors("configure", &raw);
            if !raw.trim().starts_with("{\"configure\"") {
                // 不正 JSON やトップレベル形が違う場合はエラー配列で返る。
                let _ = errors.len();
            }
            // Deterministic mutation fuzzing: flip/truncate/insert bytes with a
            // small fixed-seed PRNG and verify the parser never panics.
            let bytes = raw.as_bytes();
            let mut seed = 0x9e3779b97f4a7c15_u64 ^ (count as u64 + 1);
            for iteration in 0..16_u64 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let mut mutated = bytes.to_vec();
                match (seed + iteration) % 4 {
                    0 if !mutated.is_empty() => {
                        let len = (seed as usize) % mutated.len();
                        mutated.truncate(len);
                    }
                    1 if !mutated.is_empty() => {
                        let index = (seed as usize) % mutated.len();
                        let alphabet = b"{}\"[],:\\u0";
                        mutated[index] = alphabet[((seed >> 8) as usize) % alphabet.len()];
                    }
                    2 => {
                        let index = (seed as usize) % (mutated.len() + 1);
                        mutated.insert(index, b'{');
                    }
                    _ if !mutated.is_empty() => {
                        let index = (seed as usize) % mutated.len();
                        mutated[index] ^= 0x5a;
                    }
                    _ => {}
                }
                let text = String::from_utf8_lossy(&mutated);
                let res = validate_config_json(&text);
                assert!(res.get("ok").is_some(), "{name}: {res}");
                assert!(
                    res.get("errors").and_then(|v| v.as_array()).is_some(),
                    "{name}: errors must be an array: {res}"
                );
                let _ = super::validate_section_errors("configure", &text);
            }
            count += 1;
        }
        assert!(count >= 5, "expected config corpus files, got {count}");
    }
}
