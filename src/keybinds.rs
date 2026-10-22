//! JS宣言キーバインドの解決とキーボード状態の公開。
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;

/// 設定リロード時に、旧設定が適用したRust側状態を初期化する (P0-6)。
/// 新設定の要求は次回pumpで再適用される。
pub(crate) fn reset_applied_state(state: &mut NexusState) {
    state.marks.clear();
    state.keybinds.clear();
    state.overlay.custom = None;
    state.overlay.dirty = true;
    state.overlay.tex = None;
    state.grid_config = GridConfig::default();
    state.tex.grid_tex = None;
    state.tex.mark_tex.clear();
    state.tex.title_tex.clear();
    state.render_flags = RenderFlags::enabled();
    state.layout_policy = LayoutPolicy::default();
    state.effects_config = effects::EffectsConfig::default();
    state.window_config = WindowConfig::default();
    state.input_policy = InputPolicy::default();
    state.input_capture = InputCapture::default();
    state.window_rules.clear();
    // 旧設定がJSから設定したフロート/最小化/常前面/WSも破棄する
    state.wm.reset();
    restore_wm_visible(state);
    state.pending_inputs.clear();
    js::set_hit_scene(String::new());
    state.windows.window_styles.clear();
    state.style_dirty = true;
    state.anim_config = anim::AnimConfig::default();
    state.layout_dirty = true;
    js::set_marks_snapshot("[]".into());
    tracing::info!("config reload: applied state reset");
}

/// ホットキー押下をアクションと repeat可否へ解決する。
/// JS宣言表を優先し、無ければRust内蔵。
/// クライアントがキーボードショートカットを阻害しているか
/// (wp-keyboard-shortcuts-inhibit-v1)。阻害中はコンポジタのホットキーを抑止する。
pub(crate) fn shortcuts_inhibited(state: &NexusState) -> bool {
    state.seat.keyboard_shortcuts_inhibited()
}

pub(crate) fn resolve_hotkey(
    state: &NexusState,
    code: u32,
    held: &KeyMods,
) -> Option<(KeyAction, bool)> {
    if !state.keybinds.is_empty() {
        return state
            .keybinds
            .iter()
            .find(|kb| kb.code == code && mods_match(&kb.mods, held))
            .map(|kb| (kb.action.clone(), kb.repeat));
    }
    // 内蔵既定 (XKBコード = evdev + 8)
    const KEY_ENTER: u32 = 36;
    const KEY_Q: u32 = 24;
    const KEY_T: u32 = 28;
    const KEY_J: u32 = 44;
    const KEY_K: u32 = 45;
    const KEY_R: u32 = 27;
    let action = match code {
        KEY_T => KeyAction::Spawn("foot".into()),
        KEY_ENTER => KeyAction::Spawn("alacritty".into()),
        KEY_Q => KeyAction::Close,
        KEY_J => KeyAction::FocusNext,
        KEY_K => KeyAction::FocusPrev,
        KEY_R => KeyAction::Reload,
        _ => return None,
    };
    let repeat = action.is_repeatable();
    Some((action, repeat))
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct KeybindJson {
    #[serde(default)]
    mods: Vec<String>,
    code: u32,
    action: String,
    /// 長押しrepeat可否 (省略時true)
    #[serde(default = "default_true")]
    repeat: bool,
}

fn default_true() -> bool {
    true
}

/// JSのキーバインド表をパースする。不正エントリは警告して捨てる。
pub(crate) fn parse_keybinds(json: &str) -> Vec<Keybind> {
    let arr: Vec<KeybindJson> = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("keybinds: invalid JSON, ignored: {e}");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for entry in arr {
        let mut mods = KeyMods::default();
        let mut bad_mod = None;
        for m in &entry.mods {
            match m.to_ascii_lowercase().as_str() {
                "logo" | "super" | "mod" => mods.logo = true,
                "ctrl" | "control" => mods.ctrl = true,
                "alt" => mods.alt = true,
                "shift" => mods.shift = true,
                "caps" | "capslock" => mods.caps = true,
                "num" | "numlock" => mods.num = true,
                "altgr" | "iso_level3" => mods.altgr = true,
                other => {
                    bad_mod = Some(other.to_string());
                    break;
                }
            }
        }
        if let Some(other) = bad_mod {
            tracing::warn!("keybinds: unknown mod '{other}', entry skipped");
            continue;
        }
        let action = if let Some(cmd) = entry.action.strip_prefix("spawn:") {
            if cmd.is_empty() {
                tracing::warn!("keybinds: empty spawn command, entry skipped");
                continue;
            }
            KeyAction::Spawn(cmd.to_string())
        } else if let Some(name) = entry.action.strip_prefix("emit:") {
            if name.is_empty() {
                tracing::warn!("keybinds: empty emit name, entry skipped");
                continue;
            }
            KeyAction::Emit(name.to_string())
        } else {
            match entry.action.as_str() {
                "close" => KeyAction::Close,
                "focus-next" => KeyAction::FocusNext,
                "focus-prev" => KeyAction::FocusPrev,
                "reload" => KeyAction::Reload,
                "quit" => KeyAction::Quit,
                other => {
                    tracing::warn!("keybinds: unknown action '{other}', entry skipped");
                    continue;
                }
            }
        };
        out.push(Keybind {
            mods,
            code: entry.code,
            action,
            repeat: entry.repeat,
        });
    }
    out
}

/// 要求モディファイアが全て押下されていれば発火 (余分は許容)。
pub(crate) fn mods_match(req: &KeyMods, held: &KeyMods) -> bool {
    (!req.logo || held.logo)
        && (!req.ctrl || held.ctrl)
        && (!req.alt || held.alt)
        && (!req.shift || held.shift)
        && (!req.caps || held.caps)
        && (!req.num || held.num)
        && (!req.altgr || held.altgr)
}

pub(crate) fn run_key_action(state: &mut NexusState, action: &KeyAction) {
    match action {
        KeyAction::Spawn(cmd) => spawn_client(state, cmd),
        KeyAction::Close => close_active(state),
        KeyAction::FocusNext => cycle_focus(state, 1),
        KeyAction::FocusPrev => cycle_focus(state, -1),
        KeyAction::Reload => js::request_reload(),
        KeyAction::Emit(name) => js::emit_key(name),
        KeyAction::Quit => {
            tracing::info!("quit requested via keybind");
            state.running.store(false, Ordering::SeqCst);
        }
    }
}

/// フォーカスを前後に巡回する (Super+J/K用)。closing中は除外する。
pub(crate) fn cycle_focus(state: &mut NexusState, dir: i32) {
    let wins: Vec<Window> = state
        .space
        .elements()
        .filter(|&w| {
            w.toplevel()
                .map(|t| !state.is_closing(t.wl_surface()))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    if wins.is_empty() {
        return;
    }
    let cur = state
        .active_window
        .as_ref()
        .and_then(|a| wins.iter().position(|w| w == a))
        .unwrap_or(0);
    let next = ((cur as i32 + dir).rem_euclid(wins.len() as i32)) as usize;
    let win = wins[next].clone();
    activate_window(state, &win);
    let surf = win.toplevel().map(|t| t.wl_surface().clone());
    set_keyboard_focus(state, surf);
}

/// 現在の修飾キー/ロック状態をJSスナップショットへ公開する (P1-6)。
pub(crate) fn publish_keyboard_state(state: &NexusState) {
    let m = state
        .seat
        .get_keyboard()
        .map(|kb| kb.modifier_state())
        .unwrap_or_default();
    let json = serde_json::json!({
        "ctrl": m.ctrl,
        "alt": m.alt,
        "shift": m.shift,
        "logo": m.logo,
        "caps": m.caps_lock,
        "num": m.num_lock,
        "altgr": m.iso_level3_shift,
    })
    .to_string();
    js::set_keyboard_snapshot(json);
}
