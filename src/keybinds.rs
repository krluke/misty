//! JS宣言キーバインドの解決とキーボード状態の公開。
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;
use crate::schema::json_schema;

/// 設定リロード時に、旧設定が適用したRust側状態を初期化する (P0-6)。
/// 新設定の要求は次回pumpで再適用される。
pub(crate) fn reset_applied_state(state: &mut MistyState) {
    state.ui_scenes.arm_focus_restore_grace();
    state.marks.clear();
    state.keybinds.clear();
    state.overlay.reset();
    state.layers.reset();
    state.tiles.reset();
    // Keep focus/bookkeeping until the new config requests are applied in the
    // same pump. If the new document keeps the focused element identity,
    // BlitzEngine restores focus/text/selection/IME; otherwise document
    // reconciliation clears focus naturally (including a failed reload).
    state.ui_scenes.mark_dirty();
    state.grid_config = GridConfig::default();
    state.tex.grid_tex.clear();
    state.tex.mark_tex.clear();
    state.tex.title_tex.clear();
    state.render_flags = RenderFlags::enabled();
    state.layout_policy = LayoutPolicy::default();
    state.effects_config = effects::EffectsConfig::default();
    state.window_config = WindowConfig::default();
    state.input_policy = InputPolicy::default();
    state.input_capture = InputCapture::default();
    state.window_rules.clear();
    // 旧設定の rule が付けた出力固定・close キー消費も破棄する。
    state.windows.pinned_outputs.clear();
    state.windows.consume_close_keys.clear();
    // 旧設定がJSから設定したフロート/最小化/常前面/WSも破棄する
    state.wm.reset();
    restore_wm_visible(state);
    state.pending_inputs.clear();
    js::set_hit_scene(String::new());
    state.windows.window_styles.clear();
    state.windows.window_decorations.clear();
    state.windows.window_clips.clear();
    state.windows.noninteractive_windows.clear();
    state.windows.close_transitions.clear();
    state.windows.pending_configures.clear();
    state.style_dirty = true;
    state.decoration_dirty = true;
    state.anim_config = anim::AnimConfig::default();
    state.layout_dirty = true;
    js::set_marks_snapshot("[]".into());
    tracing::info!("config reload: applied state reset");
}

/// ホットキー押下をアクションと repeat可否へ解決する。
/// JS宣言表を優先し、無ければRust内蔵。
/// クライアントがキーボードショートカットを阻害しているか
/// (wp-keyboard-shortcuts-inhibit-v1)。阻害中はコンポジタのホットキーを抑止する。
pub(crate) fn shortcuts_inhibited(state: &MistyState) -> bool {
    state.seat.keyboard_shortcuts_inhibited()
}

/// close ショートカットか (Ctrl+W / Ctrl+Q / Alt+F4 / Ctrl+Shift+W)。
/// `consumeCloseKeys` ルールの窓では compositor がこれを消費して無効化する。
fn is_close_shortcut(code: u32, held: &KeyMods) -> bool {
    const KEY_W: u32 = 25;
    const KEY_Q: u32 = 24;
    const KEY_F4: u32 = 70;
    matches!(
        (held.ctrl, held.alt, held.shift, code),
        (true, false, false, KEY_W)
            | (true, false, false, KEY_Q)
            | (false, true, false, KEY_F4)
            | (true, false, true, KEY_W)
    )
}

/// window rule の `consumeCloseKeys` が付いた focused 窓で、押されたキーが
/// close ショートカット (Ctrl+W 等) なら true。compositor がこれを消費し、
/// クライアントへ転送しない。
///
/// 呼び出し側は hotkey_mod ゲート (`logo || (ctrl&&alt)`) より**前に**
/// 判定すること。Ctrl+W は単独では hotkey_mod を満たさず、ゲートより
/// 後だと `resolve_hotkey` に到達せず client へ素通りしてしまう。
pub(crate) fn consumes_close_shortcut(state: &MistyState, code: u32, held: &KeyMods) -> bool {
    let Some(active) = state.active_window.as_ref() else {
        return false;
    };
    let active_id = crate::windows::window_wl_surface(active)
        .and_then(|surface| state.windows.window_ids.get(&surface).copied());
    consumes_close_shortcut_for(active_id, &state.windows.consume_close_keys, code, held)
}

/// `consumes_close_shortcut` の判定本体 (テスト可能な純粋関数)。
fn consumes_close_shortcut_for(
    active_id: Option<u32>,
    consume: &std::collections::HashSet<u32>,
    code: u32,
    held: &KeyMods,
) -> bool {
    active_id.is_some_and(|id| consume.contains(&id)) && is_close_shortcut(code, held)
}

pub(crate) fn resolve_hotkey(
    state: &MistyState,
    code: u32,
    held: &KeyMods,
) -> Option<(KeyAction, bool)> {
    if !state.keybinds.is_empty() {
        // 複数マッチ時は「要求修飾キーが多い (より限定的な)」ものを優先する。
        // 例: MOD1+Enter(tile-add) と MOD2+Enter(tile-add-empty) は
        // Shift 併用時に両方マッチするが、後者を選ぶ。
        let count = |m: &KeyMods| -> u32 {
            [m.logo, m.ctrl, m.alt, m.shift, m.caps, m.num, m.altgr]
                .iter()
                .filter(|b| **b)
                .count() as u32
        };
        let mut best: Option<(&Keybind, u32)> = None;
        for kb in &state.keybinds {
            if kb.code != code
                || !mods_match(&kb.mods, held)
                || !kb.when.as_ref().map(|w| w.matches(state)).unwrap_or(true)
            {
                continue;
            }
            let spec = count(&kb.mods);
            if best.map(|(_, s)| spec > s).unwrap_or(true) {
                best = Some((kb, spec));
            }
        }
        return best.map(|(kb, _)| (kb.action.clone(), kb.repeat));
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

json_schema! {
    /// JS宣言キーバインド1件のJSON (`Misty.setKeybinds` / `/api/keybinds`)。
    ///
    /// 受理キーの正本は [`KeybindJson::KEYS`]。
    #[derive(Debug, serde::Deserialize)]
    pub(crate) struct KeybindJson {
        #[serde(default)]
        mods: Vec<String> => "mods",
        code: u32 => "code",
        action: String => "action",
        /// 長押しrepeat可否 (省略時true)
        #[serde(default = "default_true")]
        repeat: bool => "repeat",
        /// 発火条件 (省略時は無条件)
        #[serde(default)]
        when: Option<KeybindWhen> => "when",
    }
}

fn default_true() -> bool {
    true
}

json_schema! {
    /// JSキーバンドの発火条件。指定した項目だけをアクティブ窓に対して評価する。
    #[derive(Debug, Clone, Default, serde::Deserialize)]
    pub(crate) struct KeybindWhen {
        /// appIdの完全一致
        app_id: Option<String> => "appId",
        /// titleの部分一致
        title: Option<String> => "title",
        /// cmd (実行ファイル名) の完全一致
        cmd: Option<String> => "cmd",
        /// 表示ワークスペース (窓にWS指定が無ければ現在WS)
        workspace: Option<u32> => "workspace",
        floating: Option<bool> => "floating",
        minimized: Option<bool> => "minimized",
        fullscreen: Option<bool> => "fullscreen",
        maximized: Option<bool> => "maximized",
    }
}

impl KeybindWhen {
    /// アクティブ窓が条件を満たすか。窓が無ければ false。
    pub(crate) fn matches(&self, state: &MistyState) -> bool {
        let Some(win) = state.active_window.as_ref() else {
            return false;
        };
        let Some(surface) = crate::windows::window_wl_surface(win) else {
            return false;
        };
        let (title, app_id) = crate::windows::window_title_appid(win);
        let cmd = state
            .windows
            .window_procs
            .get(&surface)
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        let id = state.windows.window_ids.get(&surface).copied().unwrap_or(0);
        let flags = state.wm.get(id);
        if let Some(app) = &self.app_id {
            if app != &app_id {
                return false;
            }
        }
        if let Some(needle) = &self.title {
            if !title.contains(needle.as_str()) {
                return false;
            }
        }
        if let Some(c) = &self.cmd {
            if c != &cmd {
                return false;
            }
        }
        if let Some(ws) = self.workspace {
            let actual = flags.workspace.unwrap_or(state.wm.active_workspace);
            if ws != actual {
                return false;
            }
        }
        if let Some(f) = self.floating {
            if f != flags.floating.is_some() {
                return false;
            }
        }
        if let Some(m) = self.minimized {
            if m != flags.minimized {
                return false;
            }
        }
        let (maximized, fullscreen) = crate::windows::window_toplevel_states(win);
        if let Some(m) = self.maximized {
            if m != maximized {
                return false;
            }
        }
        if let Some(f) = self.fullscreen {
            if f != fullscreen {
                return false;
            }
        }
        true
    }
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
                "inspect" => KeyAction::ToggleInspect,
                "quit" => KeyAction::Quit,
                "noop" => KeyAction::Noop,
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
            when: entry.when,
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

pub(crate) fn run_key_action(state: &mut MistyState, action: &KeyAction) {
    match action {
        KeyAction::Spawn(cmd) => spawn_client(state, cmd),
        KeyAction::Close => close_active(state),
        KeyAction::FocusNext => cycle_focus(state, 1),
        KeyAction::FocusPrev => cycle_focus(state, -1),
        KeyAction::Reload => js::request_reload(),
        KeyAction::ToggleInspect => {
            state.inspect = !state.inspect;
            state.ui_scenes.mark_dirty();
            state.redraw_dirty = true;
            tracing::info!(
                "inspector HUD: {}",
                if state.inspect { "on" } else { "off" }
            );
        }
        KeyAction::Emit(name) => js::emit_key(name),
        KeyAction::Quit => {
            tracing::info!("quit requested via keybind");
            state.running.store(false, Ordering::SeqCst);
        }
        KeyAction::Noop => {
            // 何もしない (キーは消費され client へ転送されない)。
        }
    }
}

/// フォーカスを前後に巡回する (Super+J/K用)。closing中は除外する。
pub(crate) fn cycle_focus(state: &mut MistyState, dir: i32) {
    let wins: Vec<Window> = state
        .space
        .elements()
        .filter(|&w| !state.is_closing(w))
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
    if !activate_window(state, &win) {
        tracing::warn!("focus cycle: stack update refused");
        return;
    }
    let surf = crate::windows::window_wl_surface(&win);
    set_keyboard_focus(state, surf);
}

/// 現在の修飾キー/ロック状態をJSスナップショットへ公開する (P1-6)。
pub(crate) fn publish_keyboard_state(state: &MistyState) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_action_is_parsed() {
        let v = parse_keybinds(r#"[{"mods":["ctrl"],"code":25,"action":"noop"}]"#);
        assert_eq!(v.len(), 1);
        assert!(matches!(v[0].action, KeyAction::Noop));
    }

    #[test]
    fn close_shortcut_detection_covers_all_close_keys() {
        let held = |ctrl, alt, shift| KeyMods {
            logo: false,
            ctrl,
            alt,
            shift,
            caps: false,
            num: false,
            altgr: false,
        };
        assert!(is_close_shortcut(25, &held(true, false, false)));
        assert!(is_close_shortcut(24, &held(true, false, false)));
        assert!(is_close_shortcut(70, &held(false, true, false)));
        assert!(is_close_shortcut(25, &held(true, false, true)));
        assert!(!is_close_shortcut(28, &held(true, false, false)));
        assert!(!is_close_shortcut(25, &held(false, false, false)));
    }

    #[test]
    fn close_shortcut_consumption_is_rule_gated_to_active_window() {
        let held_ctrl = KeyMods {
            ctrl: true,
            ..KeyMods::default()
        };
        let held_none = KeyMods::default();
        let mut consume = std::collections::HashSet::new();
        consume.insert(7u32);
        // rule 対象の active 窓では close ショートカットを消費する。
        assert!(consumes_close_shortcut_for(
            Some(7),
            &consume,
            25,
            &held_ctrl
        ));
        // rule 対象外の窓・active 無し・close 以外のキーは消費しない。
        assert!(!consumes_close_shortcut_for(
            Some(8),
            &consume,
            25,
            &held_ctrl
        ));
        assert!(!consumes_close_shortcut_for(None, &consume, 25, &held_ctrl));
        assert!(!consumes_close_shortcut_for(
            Some(7),
            &consume,
            28,
            &held_ctrl
        ));
        assert!(!consumes_close_shortcut_for(
            Some(7),
            &consume,
            25,
            &held_none
        ));
    }

    #[test]
    fn parse_when_conditions() {
        let v = parse_keybinds(
            r#"[{"mods":["logo"],"code":28,"action":"emit:t",
                "when":{"appId":"foot","title":"shell","floating":true,"workspace":2}}]"#,
        );
        assert_eq!(v.len(), 1);
        let w = v[0].when.as_ref().expect("when present");
        assert_eq!(w.app_id.as_deref(), Some("foot"));
        assert_eq!(w.title.as_deref(), Some("shell"));
        assert_eq!(w.floating, Some(true));
        assert_eq!(w.workspace, Some(2));
        assert_eq!(w.minimized, None);
    }

    #[test]
    fn keybind_without_when_is_absent() {
        let v = parse_keybinds(r#"[{"mods":["logo"],"code":28,"action":"focus-next"}]"#);
        assert_eq!(v.len(), 1);
        assert!(v[0].when.is_none());
    }
}

/// JS宣言的キーバインド (Misty.setKeybinds) の1件。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct KeyMods {
    pub(crate) logo: bool,
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
    /// CapsLock (トグル)
    pub(crate) caps: bool,
    /// NumLock (トグル)
    pub(crate) num: bool,
    /// ISO level3 shift (AltGr)
    pub(crate) altgr: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum KeyAction {
    Spawn(String),
    Close,
    FocusNext,
    FocusPrev,
    Reload,
    Quit,
    /// 開発用インスペクタ HUD の切替
    ToggleInspect,
    /// JSへ `key` イベント配送 (`Misty.on("key", ...)` で受けるAtlas用)
    Emit(String),
    /// 何もしない (キーは消費され client へ転送されない)。
    /// close ショートカット (Ctrl+W 等) を無効化するために使う。
    Noop,
}

#[derive(Debug, Clone)]
pub(crate) struct Keybind {
    pub(crate) mods: KeyMods,
    pub(crate) code: u32,
    pub(crate) action: KeyAction,
    /// 長押しで連続実行するか (既定true。Enter/分割等はfalse推奨)
    pub(crate) repeat: bool,
    /// 発火条件 (アクティブ窓の appId/title等)。None なら無条件。
    pub(crate) when: Option<KeybindWhen>,
}

impl KeyAction {
    /// 長押しで連続実行する動作のみ繰り返す (起動/終了/リロード等は1回だけ)。
    pub(crate) fn is_repeatable(&self) -> bool {
        matches!(
            self,
            KeyAction::FocusNext | KeyAction::FocusPrev | KeyAction::Emit(_)
        )
    }
}

/// 押しっぱなしのホットキー。repeatを自前合成する (P0-4)。
pub(crate) struct HeldHotkey {
    pub(crate) code: u32,
    pub(crate) action: KeyAction,
    /// このキーを長押しで連続実行するか (JSのkeybind `repeat` 指定)
    pub(crate) repeat: bool,
    pub(crate) next: std::time::Instant,
}

/// 長押し検出までの待ち時間と、以降の繰り返し間隔。
pub(crate) const HOTKEY_REPEAT_DELAY: std::time::Duration = std::time::Duration::from_millis(400);
pub(crate) const HOTKEY_REPEAT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(45);
