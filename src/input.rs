//! winit入力イベントの処理 (main.rs から分離)。
//!
//! `process_winit_event` は winit のイベントをフォーカス面へ転送し、
//! ホットキー・ドラッグ/リサイズ・touch・セッションロック入力などを処理する。

use super::*;

use smithay::input::keyboard::{keysyms, KeysymHandle, ModifiersState};
use smithay::wayland::input_method::InputMethodSeat;

use crate::ui::{UiEngine as _, UiKey, UiMods, UiNamedKey};

#[cfg(feature = "drm")]
use smithay::backend::session::Session;

/// XKBコード (evdev+8) の F1..F12 をVT番号 (1..12) へ写す。DRMバックエンドの
/// Ctrl+Alt+F<n> によるVT切替に使う。
#[cfg(feature = "drm")]
fn vt_for_key(code: u32) -> Option<i32> {
    (67..=78).contains(&code).then(|| (code - 67 + 1) as i32)
}

/// winitの物理座標を論理座標へ変換する係数 (フォーカス出力のscale)。
fn winit_logical_scale(state: &NexusState) -> f64 {
    active_output(state)
        .map(|o| crate::outputs::scale(&o))
        .unwrap_or(1.0)
}

/// 絶対座標イベントを論理座標へ変換する。
///
/// winit の絶対座標はウィンドウ内の物理ピクセルなので `absolute_size` は
/// `None`。libinput の絶対座標はデバイス固有の座標空間なので、出力サイズを
/// 渡して `x_transformed`/`y_transformed` で変換する。
fn absolute_location<B, E>(
    event: &E,
    logical_scale: f64,
    absolute_size: Option<Size<i32, Physical>>,
) -> Point<f64, Logical>
where
    B: smithay::backend::input::InputBackend,
    E: smithay::backend::input::AbsolutePositionEvent<B>,
{
    let (x, y) = match absolute_size {
        Some(size) => (event.x_transformed(size.w), event.y_transformed(size.h)),
        None => (event.x(), event.y()),
    };
    Point::from((x / logical_scale, y / logical_scale))
}

/// バックエンド非依存の入力処理。ウィンドウへ転送し、ホットキー・ドラッグ/
/// リサイズ・touch・セッションロック入力を処理する。
/// `logical_scale` は物理座標→論理座標の係数 (出力scale)。
/// `absolute_size` は絶対座標の変換先サイズ (winitは `None`、libinputは出力の物理サイズ)。
pub(crate) fn process_input_event<B: smithay::backend::input::InputBackend>(
    state: &mut NexusState,
    js: &mut js::NexusJs,
    event: smithay::backend::input::InputEvent<B>,
    logical_scale: f64,
    absolute_size: Option<Size<i32, Physical>>,
) {
    state.redraw_dirty = true;
    use smithay::backend::input::{
        Axis, ButtonState, Event, InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent,
        PointerButtonEvent, PointerMotionEvent, TouchEvent,
    };

    // セッションロック中はロック面のみへ入力する (ホットキー抑止)。
    if state.session_lock.locked {
        use smithay::backend::input::{
            Event as _, KeyboardKeyEvent, PointerButtonEvent, TouchEvent,
        };
        let lock_focus = session_lock::target_surface(state)
            .map(|s| (s.wl_surface().clone(), (0.0f64, 0.0f64).into()));
        match event {
            InputEvent::Keyboard { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = event.time() as u32;
                if let Some(keyboard) = state.seat.get_keyboard() {
                    let _ = keyboard.input::<(), _>(
                        state,
                        event.key_code(),
                        event.state(),
                        serial,
                        time,
                        |_, _, _| FilterResult::Forward,
                    );
                }
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = event.time() as u32;
                let s = logical_scale;
                let location = absolute_location(&event, s, absolute_size);
                state.pointer_pos = location;
                let pointer = state.pointer.clone();
                pointer.motion(
                    state,
                    lock_focus,
                    &smithay::input::pointer::MotionEvent {
                        location,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
            }
            InputEvent::PointerButton { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = event.time() as u32;
                let pointer = state.pointer.clone();
                pointer.button(
                    state,
                    &smithay::input::pointer::ButtonEvent {
                        serial,
                        time,
                        button: event.button_code(),
                        state: event.state(),
                    },
                );
                pointer.frame(state);
            }
            InputEvent::TouchDown { event, .. } => {
                let time = event.time() as u32;
                let s = logical_scale;
                let pos = absolute_location(&event, s, absolute_size);
                if let Some(touch) = state.seat.get_touch() {
                    touch.down(
                        state,
                        lock_focus.clone(),
                        &smithay::input::touch::DownEvent {
                            slot: event.slot(),
                            location: pos,
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                        },
                    );
                    touch.frame(state);
                }
            }
            InputEvent::TouchMotion { event, .. } => {
                let time = event.time() as u32;
                let s = logical_scale;
                let pos = absolute_location(&event, s, absolute_size);
                if let Some(touch) = state.seat.get_touch() {
                    touch.motion(
                        state,
                        lock_focus.clone(),
                        &smithay::input::touch::MotionEvent {
                            slot: event.slot(),
                            location: pos,
                            time,
                        },
                    );
                    touch.frame(state);
                }
            }
            InputEvent::TouchUp { event, .. } => {
                let time = event.time() as u32;
                if let Some(touch) = state.seat.get_touch() {
                    touch.up(
                        state,
                        &smithay::input::touch::UpEvent {
                            slot: event.slot(),
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                        },
                    );
                    touch.frame(state);
                }
            }
            InputEvent::TouchCancel { .. } => {
                if let Some(touch) = state.seat.get_touch() {
                    touch.cancel(state);
                }
            }
            _ => {}
        }
        return;
    }
    // あらゆる入力で idle タイマーをリセット (ext-idle-notify)
    let seat = state.seat.clone();
    state.protocols.idle_notifier_state.notify_activity(&seat);
    // 修飾キー/ロック状態の変化をJSへ公開
    publish_keyboard_state(state);
    match event {
        InputEvent::Keyboard { event, .. } => {
            // winitのscancodeはevdev値、smithayが+8してXKBコードになる。
            // よってここではXKBコード (= evdev + 8) で比較する。
            // 実測: T=28, J=44, K=45, Q=24, Enter=36, R=27, Esc=9
            const KEY_ESC: u32 = 9;
            let code = event.key_code().raw();
            let is_press = event.state() == KeyState::Pressed;
            // ネスト時は親コンポジタがSuper系を横取りするため、
            // Super または Ctrl+Alt のどちらでも発火する。
            // (niriデフォルトはCtrl+Alt+T/Q/J/K/Enterを使っていない)
            let mods = state
                .seat
                .get_keyboard()
                .map(|kb| kb.modifier_state())
                .unwrap_or_default();
            let hotkey_mod = mods.logo || (mods.ctrl && mods.alt);
            let held = KeyMods {
                logo: mods.logo,
                ctrl: mods.ctrl,
                alt: mods.alt,
                shift: mods.shift,
                caps: mods.caps_lock,
                num: mods.num_lock,
                altgr: mods.iso_level3_shift,
            };
            // DRM: Ctrl+Alt+F1..F12 でVT切替。libseatセッションに委譲する。
            // クライアントのキーボードグラブ中でも効くよう capture/grab より先に処理する。
            #[cfg(feature = "drm")]
            if is_press && mods.ctrl && mods.alt {
                if let Some(vt) = vt_for_key(code) {
                    if let Some(session) = state.drm_session.as_mut() {
                        match session.change_vt(vt) {
                            Ok(()) => tracing::info!("VT switch to {vt}"),
                            Err(e) => tracing::warn!("VT switch to {vt} failed: {e:?}"),
                        }
                    }
                    return;
                }
            }
            // ホットキーの解放: 長押し状態を解除しクライアントへは流さない
            if !is_press && state.held_hotkey.as_ref().map(|h| h.code) == Some(code) {
                state.held_hotkey = None;
                return;
            }
            let (capture, grab) = (
                state.input_capture.keyboard,
                state.input_capture.grab_keyboard,
            );
            if capture || grab {
                let ev = serde_json::json!({
                    "type": "key",
                    "code": code,
                    "pressed": is_press,
                    "mods": {
                        "ctrl": mods.ctrl,
                        "alt": mods.alt,
                        "shift": mods.shift,
                        "logo": mods.logo,
                        "caps": mods.caps_lock,
                        "num": mods.num_lock,
                        "altgr": mods.iso_level3_shift,
                    },
                });
                if js_input_handled(js, ev, capture, grab) {
                    return;
                }
            }
            // Super+? / Ctrl+Alt+? はクライアントに転送せずコンポジタが横取りする
            // (クライアントがショートカットを阻害中はクライアントへ流す)
            if hotkey_mod && is_press && !shortcuts_inhibited(state) {
                // 長押し中の再イベント (winit repeat等) はタイマー側で処理済み
                if state.held_hotkey.as_ref().map(|h| h.code) == Some(code) {
                    return;
                }
                // 解決できたアクションのみ実行 (未割当はクライアントへ転送)
                if let Some((action, repeat)) = resolve_hotkey(state, code, &held) {
                    tracing::debug!("hotkey: code={code}");
                    run_key_action(state, &action);
                    let repeat = repeat && action.is_repeatable();
                    // 長押しrepeatのため保持 (repeat指定かつrepeatableのみ再実行)
                    state.held_hotkey = Some(HeldHotkey {
                        code,
                        action,
                        repeat,
                        next: std::time::Instant::now() + HOTKEY_REPEAT_DELAY,
                    });
                    return;
                }
            }
            let serial = SERIAL_COUNTER.next_serial();
            let time = event.time() as u32;
            if let Some(keyboard) = state.seat.get_keyboard() {
                let _ = keyboard.input::<(), _>(
                    state,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |state, mods, keysym| {
                        // オーバーレイのテキスト入力がフォーカス中なら、
                        // キーをクライアントへ流さず文書へ渡す。
                        if !overlay_active(state) || !state.ui_engine.wants_keyboard() {
                            return FilterResult::Forward;
                        }
                        // IME がキーボードを握っている間は IME に配送する
                        // (変換結果は overlay IME クライアント経由で戻る)。
                        if state.seat.input_method().keyboard_grabbed() {
                            return FilterResult::Forward;
                        }
                        if is_press {
                            let key = ui_key_from_keysym(&keysym, mods);
                            state.ui_engine.handle_key(&key);
                            // カーソルが動いたのでIME候補位置を追従させる。
                            state.refresh_overlay_ime_cursor();
                        }
                        state.redraw_dirty = true;
                        FilterResult::Intercept(())
                    },
                );
            }
            // 終了は Super+Esc / Ctrl+Alt+Esc のみ (単押しEscはクライアントに転送)。
            // 単押しで落とすと編集中のvim等が巻き添えになるため。
            if event.state() == KeyState::Pressed
                && event.key_code().raw() == KEY_ESC
                && hotkey_mod
                && !shortcuts_inhibited(state)
            {
                tracing::info!("quit hotkey (Esc + modifier), shutting down");
                state.running.store(false, Ordering::SeqCst);
            }
        }
        // 相対ポインタ移動 (libinputのマウス/タッチパッド)。デルタを足して
        // 絶対移動と同じ処理へ流す。
        InputEvent::PointerMotion { event, .. } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = event.time() as u32;
            let delta = event.delta();
            let location = state.pointer_pos + delta;
            pointer_motion_at(state, js, location, delta, serial, time, logical_scale);
        }

        InputEvent::PointerMotionAbsolute { event, .. } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = event.time() as u32;
            // winitの物理座標を出力scaleで論理座標へ変換する。
            let s = logical_scale;
            let location = absolute_location(&event, s, absolute_size);
            let delta = location - state.pointer_pos;
            pointer_motion_at(state, js, location, delta, serial, time, logical_scale);
        }
        InputEvent::PointerButton { event, .. } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = event.time() as u32;
            let pressed = event.state() == ButtonState::Pressed;
            let mods = state
                .seat
                .get_keyboard()
                .map(|kb| kb.modifier_state())
                .unwrap_or_default();
            // ドラッグ終了: 落とした位置をJSへ通知しスナップさせる
            if !pressed {
                if state.resize.take().is_some() {
                    state.redraw_dirty = true;
                    let pointer = state.pointer.clone();
                    pointer.frame(state);
                    return;
                }
                if let Some(d) = state.drag.take() {
                    if d.moved {
                        // フロート窓は位置をネイティブに保持する
                        // (タイル窓は従来どおりJSへドロップ位置を通知)
                        let rect = state.space.element_location(&d.window).map(|loc| {
                            let (w, h) = state
                                .windows
                                .window_display
                                .get(&d.surface)
                                .copied()
                                .unwrap_or((100, 100));
                            wm::FloatRect {
                                x: loc.x,
                                y: loc.y,
                                w,
                                h,
                            }
                        });
                        let kept = rect
                            .map(|r| state.wm.set_floating_rect(d.wid, r))
                            .unwrap_or(false);
                        if kept {
                            tracing::info!("wm: floating id={} moved", d.wid);
                        } else {
                            let pos = state.pointer_pos;
                            js::emit_window_drag_drop(d.wid, pos.x, pos.y);
                        }
                    }
                    state.redraw_dirty = true;
                    let pointer = state.pointer.clone();
                    pointer.frame(state);
                    return;
                }
            }
            // オーバーレイ要素イベント: `data-nexus` を持つ要素のクリックをJSへ渡し、
            // `{handled:true}` なら入力を消費する (テンプレートが明示した要素のみ)。
            if pressed {
                let pos = state.pointer_pos;
                overlay_focus(state, js, pos, logical_scale);
                if overlay_click(state, js, pos, logical_scale) {
                    return;
                }
            }
            let pos = state.pointer_pos;
            let (capture, grab) = (
                state.input_capture.pointer,
                state.input_capture.grab_pointer,
            );
            if capture || grab {
                let ev = serde_json::json!({
                    "type": "pointer-button",
                    "button": event.button_code(),
                    "pressed": pressed,
                    "x": pos.x,
                    "y": pos.y,
                    "mods": {
                        "ctrl": mods.ctrl,
                        "alt": mods.alt,
                        "shift": mods.shift,
                        "logo": mods.logo,
                        "caps": mods.caps_lock,
                        "num": mods.num_lock,
                        "altgr": mods.iso_level3_shift,
                    },
                    "hit": hit_json(state, pos.x, pos.y),
                });
                if js_input_handled(js, ev, capture, grab) {
                    return;
                }
            }
            // ドラッグ開始: ポリシー指定のボタン+修飾キーが窓の上。
            // クライアントには流さない。
            let drag_mods = KeyMods {
                logo: mods.logo,
                ctrl: mods.ctrl,
                alt: mods.alt,
                shift: mods.shift,
                ..Default::default()
            };
            // リサイズ開始: フロート窓のみ (タイル窓はレイアウトがサイズを決める)
            if pressed
                && state
                    .input_policy
                    .is_resize_start(&drag_mods, event.button_code())
            {
                let pos = state.pointer_pos;
                if let Some(t) = pointer_target(state, pos) {
                    if let (Some(wid), Some(window)) = (
                        state.windows.window_ids.get(&t.surface).copied(),
                        t.window().cloned(),
                    ) {
                        if let Some(f) = state.wm.get(wid).floating {
                            let surface = t.surface.clone();
                            state.resize = Some(ResizeMove {
                                wid,
                                window,
                                surface,
                                origin: (f.x, f.y),
                                start: (pos.x, pos.y),
                                start_size: (f.w, f.h),
                            });
                            state.redraw_dirty = true;
                            let pointer = state.pointer.clone();
                            pointer.frame(state);
                            return;
                        }
                    }
                }
            }
            if pressed
                && state
                    .input_policy
                    .is_drag_start(&drag_mods, event.button_code())
            {
                let pos = state.pointer_pos;
                if let Some(t) = pointer_target(state, pos) {
                    if let (Some(wid), Some(window)) = (
                        state.windows.window_ids.get(&t.surface).copied(),
                        t.window().cloned(),
                    ) {
                        let origin = state
                            .space
                            .element_location(&window)
                            .map(|l| (l.x, l.y))
                            .unwrap_or((0, 0));
                        let surface = t.surface;
                        state.drag = Some(DragMove {
                            wid,
                            window,
                            surface,
                            grab: (pos.x - origin.0 as f64, pos.y - origin.1 as f64),
                            moved: false,
                        });
                        state.redraw_dirty = true;
                        let pointer = state.pointer.clone();
                        pointer.frame(state);
                        return;
                    }
                }
            }
            // press時に click-to-focus: activate + 最前面化 + キーボードフォーカス。
            // ただし名前付きMarks上はそちらを優先し、窓操作もポインタ転送もしない。
            if pressed {
                let pos = state.pointer_pos;
                let mark_hit = state
                    .marks
                    .iter()
                    .rev()
                    .filter(|m| {
                        !m.passthrough
                            && pos.x >= m.x as f64
                            && pos.x < (m.x + m.w) as f64
                            && pos.y >= m.y as f64
                            && pos.y < (m.y + m.h) as f64
                    })
                    .find_map(|m| m.name.clone());
                if let Some(name) = mark_hit {
                    js::emit_mark(&name);
                    let pointer = state.pointer.clone();
                    pointer.frame(state);
                    return;
                }
                pointer_click_focus(state, pos);
            }
            let pointer = state.pointer.clone();
            pointer.button(
                state,
                &smithay::input::pointer::ButtonEvent {
                    button: event.button_code(),
                    state: event.state(),
                    serial,
                    time,
                },
            );
            pointer.frame(state);
        }
        InputEvent::PointerAxis { event, .. } => {
            let time = event.time() as u32;
            let source = event.source();
            // マウスホイールはLineDelta (v120)、タッチパッドはPixelDelta (amount)。
            // v120しか無い場合は1ノッチ=15px相当として値を補完する。
            let h = event
                .amount(Axis::Horizontal)
                .or_else(|| {
                    event
                        .amount_v120(Axis::Horizontal)
                        .map(|v| v * 15.0 / 120.0)
                })
                .unwrap_or(0.0);
            let v = event
                .amount(Axis::Vertical)
                .or_else(|| event.amount_v120(Axis::Vertical).map(|v| v * 15.0 / 120.0))
                .unwrap_or(0.0);
            let (capture, grab) = (state.input_capture.axis, state.input_capture.grab_pointer);
            if capture || grab {
                let pos = state.pointer_pos;
                let ev = serde_json::json!({
                    "type": "pointer-axis",
                    "dx": h,
                    "dy": v,
                    "source": format!("{source:?}"),
                    "x": pos.x,
                    "y": pos.y,
                    "hit": hit_json(state, pos.x, pos.y),
                });
                if js_input_handled(js, ev, capture, grab) {
                    return;
                }
            }
            // Ctrl+Alt+スクロール = ズーム (Ctrl+Alt+-/+ と同等)。
            // クライアントへは流さない。ホイールはv120(1ノッチ=120)、
            // タッチパッドは連続量なので閾値で1段ずつに丸める。
            let mods = state
                .seat
                .get_keyboard()
                .map(|kb| kb.modifier_state())
                .unwrap_or_default();
            if mods.ctrl && mods.alt {
                let steps = zoom_scroll_steps(
                    event.amount_v120(Axis::Vertical),
                    v,
                    &mut state.zoom_scroll_accum,
                );
                if steps != 0 {
                    let name = if steps > 0 { "zoom-out" } else { "zoom-in" };
                    for _ in 0..steps.unsigned_abs() {
                        js::emit_key(name);
                    }
                    let pointer = state.pointer.clone();
                    pointer.frame(state);
                    return;
                }
            }
            // オーバーレイ上の操作要素をスクロール (変化時のみ消費)。
            // Wayland の axis は下方向が正、Blitz は逆符号なので反転して渡す。
            if overlay_scroll(state, state.pointer_pos, logical_scale, -h, -v) {
                return;
            }
            let mut frame = AxisFrame::new(time)
                .source(source)
                .relative_direction(Axis::Horizontal, event.relative_direction(Axis::Horizontal))
                .relative_direction(Axis::Vertical, event.relative_direction(Axis::Vertical));
            if h != 0.0 {
                frame = frame.value(Axis::Horizontal, h);
                if let Some(s) = event.amount_v120(Axis::Horizontal) {
                    frame = frame.v120(Axis::Horizontal, s.round() as i32);
                }
            }
            if v != 0.0 {
                frame = frame.value(Axis::Vertical, v);
                if let Some(s) = event.amount_v120(Axis::Vertical) {
                    frame = frame.v120(Axis::Vertical, s.round() as i32);
                }
            }
            let pointer = state.pointer.clone();
            pointer.axis(state, frame);
            pointer.frame(state);
        }
        InputEvent::TouchDown { event, .. } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = event.time() as u32;
            let s = logical_scale;
            let pos = absolute_location(&event, s, absolute_size);
            let focus = pointer_target(state, pos).map(|t| (t.surface, t.origin));
            if let Some(touch) = state.seat.get_touch() {
                touch.down(
                    state,
                    focus,
                    &smithay::input::touch::DownEvent {
                        slot: event.slot(),
                        location: pos,
                        serial,
                        time,
                    },
                );
                touch.frame(state);
            }
        }
        InputEvent::TouchMotion { event, .. } => {
            let time = event.time() as u32;
            let s = logical_scale;
            let pos = absolute_location(&event, s, absolute_size);
            let focus = pointer_target(state, pos).map(|t| (t.surface, t.origin));
            if let Some(touch) = state.seat.get_touch() {
                touch.motion(
                    state,
                    focus,
                    &smithay::input::touch::MotionEvent {
                        slot: event.slot(),
                        location: pos,
                        time,
                    },
                );
                touch.frame(state);
            }
        }
        InputEvent::TouchUp { event, .. } => {
            let time = event.time() as u32;
            if let Some(touch) = state.seat.get_touch() {
                touch.up(
                    state,
                    &smithay::input::touch::UpEvent {
                        slot: event.slot(),
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
                touch.frame(state);
            }
        }
        InputEvent::TouchCancel { .. } => {
            if let Some(touch) = state.seat.get_touch() {
                touch.cancel(state);
            }
        }
        _ => {}
    }
}

/// winitのイベントを処理する (resize / クローズ要求 / 入力を汎用経路へ委譲)。
pub(crate) fn process_winit_event(state: &mut NexusState, js: &mut js::NexusJs, event: WinitEvent) {
    state.redraw_dirty = true;
    match event {
        WinitEvent::Resized { size, .. } => {
            if let Some(output) = active_output(state) {
                let mode = Mode {
                    size,
                    refresh: state.refresh_hz.max(1) * 1000,
                };
                output.change_current_state(Some(mode), None, None, None);
                output.set_preferred(mode);
                // LayerMapは出力サイズを生成時にキャッシュするため、リサイズ後に
                // 再配置して排他ゾーン (usable area) を更新する。
                crate::layer_shell::arrange_output(&output);
            }
            // 出力サイズが変わったので次回レイアウトし直す
            state.layout_dirty = true;
            state.overlay.dirty = true;
        }
        WinitEvent::Input(event) => {
            let logical_scale = winit_logical_scale(state);
            process_input_event(state, js, event, logical_scale, None);
        }
        _ => {}
    }
}

/// 生 keysym (xkb `Keysym::raw`) を意味を持つキー [`UiNamedKey`] へ翻訳する。
fn named_key_from_raw(raw: u32) -> Option<UiNamedKey> {
    match raw {
        keysyms::KEY_BackSpace => Some(UiNamedKey::Backspace),
        keysyms::KEY_Return | keysyms::KEY_KP_Enter => Some(UiNamedKey::Enter),
        keysyms::KEY_Delete | keysyms::KEY_KP_Delete => Some(UiNamedKey::Delete),
        keysyms::KEY_Left => Some(UiNamedKey::ArrowLeft),
        keysyms::KEY_Right => Some(UiNamedKey::ArrowRight),
        keysyms::KEY_Up => Some(UiNamedKey::ArrowUp),
        keysyms::KEY_Down => Some(UiNamedKey::ArrowDown),
        keysyms::KEY_Home => Some(UiNamedKey::Home),
        keysyms::KEY_End => Some(UiNamedKey::End),
        keysyms::KEY_Page_Up => Some(UiNamedKey::PageUp),
        keysyms::KEY_Page_Down => Some(UiNamedKey::PageDown),
        keysyms::KEY_Tab | keysyms::KEY_ISO_Left_Tab => Some(UiNamedKey::Tab),
        keysyms::KEY_Escape => Some(UiNamedKey::Escape),
        _ => None,
    }
}

/// smithay のキー (keysym) をプラットフォーム非依存の [`UiKey`] へ翻訳する。
///
/// 修飾付きショートカット (Ctrl+C 等) では修飾前のラテン文字を優先する。
fn ui_key_from_keysym(keysym: &KeysymHandle<'_>, mods: &ModifiersState) -> UiKey {
    let sym = keysym.modified_sym();
    let named = named_key_from_raw(sym.raw());
    let text = if named.is_some() {
        None
    } else {
        let action_mod = mods.ctrl || mods.logo;
        let ch = if action_mod {
            keysym
                .raw_latin_sym_or_raw_current_sym()
                .and_then(|s| s.key_char())
        } else {
            sym.key_char()
        };
        ch.map(|c| c.to_string())
    };
    UiKey {
        text,
        named,
        mods: UiMods {
            ctrl: mods.ctrl,
            alt: mods.alt,
            shift: mods.shift,
            meta: mods.logo,
        },
    }
}

/// オーバーレイ操作が有効か (描画されていてオーバーレイが有効)。
fn overlay_active(state: &NexusState) -> bool {
    state.render_flags.draw_overlay && state.overlay.tex.is_some()
}

/// 論理座標をオーバーレイ用の物理pxへ変換する。
fn overlay_physical(logical: Point<f64, Logical>, scale: f64) -> (f32, f32) {
    let p: Point<i32, Physical> = logical.to_physical_precise_round(Scale::from(scale));
    (p.x as f32, p.y as f32)
}

/// `__nexus_on_element` へ要素イベントを配送する。
fn dispatch_element_events(js: &mut js::NexusJs, events: Vec<crate::ui::UiElementEvent>) {
    for ev in events {
        let json = serde_json::json!({
            "type": "element",
            "kind": ev.kind,
            "tag": ev.tag,
            "id": ev.id,
            "x": ev.x,
            "y": ev.y,
        })
        .to_string();
        let _ = js.request_element(&json);
    }
}

/// オーバーレイのホバーを更新する (`:hover` 反映 + enter/leave 配送)。
fn overlay_hover(
    state: &mut NexusState,
    js: &mut js::NexusJs,
    logical: Point<f64, Logical>,
    scale: f64,
) {
    if !overlay_active(state) {
        return;
    }
    let (px, py) = overlay_physical(logical, scale);
    let hovered = state.ui_engine.hover_to(px, py);
    if hovered.changed {
        state.redraw_dirty = true;
    }
    if !hovered.events.is_empty() {
        dispatch_element_events(js, hovered.events);
    }
}

/// オーバーレイの `data-nexus` 要素へフォーカスを移す。
fn overlay_focus(
    state: &mut NexusState,
    js: &mut js::NexusJs,
    logical: Point<f64, Logical>,
    scale: f64,
) {
    if !overlay_active(state) {
        return;
    }
    let (px, py) = overlay_physical(logical, scale);
    let interactive = state
        .ui_engine
        .hit(px, py)
        .map(|h| h.interactive)
        .unwrap_or(false);
    if !interactive {
        if let Some(ev) = state.ui_engine.clear_focus_ui() {
            state.redraw_dirty = true;
            dispatch_element_events(js, vec![ev]);
            state.set_overlay_ime_active(false);
        }
        return;
    }
    let events = state.ui_engine.focus_at(px, py);
    if events.is_empty() {
        return;
    }
    state.redraw_dirty = true;
    dispatch_element_events(js, events);
    // 入力欄へフォーカスしたなら外部IMEを有効化する。
    let want = state.ui_engine.wants_keyboard();
    state.set_overlay_ime_active(want);
}

/// オーバーレイ要素のクリックを JS へ渡す。`{handled:true}` なら true。
fn overlay_click(
    state: &mut NexusState,
    js: &mut js::NexusJs,
    logical: Point<f64, Logical>,
    scale: f64,
) -> bool {
    if !overlay_active(state) {
        return false;
    }
    let (px, py) = overlay_physical(logical, scale);
    let Some(hit) = state.ui_engine.hit(px, py) else {
        return false;
    };
    if !hit.interactive {
        return false;
    }
    let ev = serde_json::json!({
        "type": "element",
        "kind": "click",
        "tag": hit.tag,
        "id": hit.id,
        "x": hit.x,
        "y": hit.y,
    })
    .to_string();
    let handled = js
        .request_element(&ev)
        .and_then(|resp| serde_json::from_str::<serde_json::Value>(&resp).ok())
        .and_then(|v| v.get("handled").and_then(|b| b.as_bool()))
        .unwrap_or(false);
    if handled {
        state.redraw_dirty = true;
    }
    handled
}

/// オーバーレイ上の要素をスクロールする。変化があれば true (消費する)。
fn overlay_scroll(
    state: &mut NexusState,
    logical: Point<f64, Logical>,
    scale: f64,
    dx: f64,
    dy: f64,
) -> bool {
    if !overlay_active(state) {
        return false;
    }
    let (px, py) = overlay_physical(logical, scale);
    let interactive = state
        .ui_engine
        .hit(px, py)
        .map(|h| h.interactive)
        .unwrap_or(false);
    if !interactive {
        return false;
    }
    let changed = state.ui_engine.scroll_at(px, py, dx, dy);
    if changed {
        state.redraw_dirty = true;
    }
    changed
}

/// ポインタを `location` へ移動する共通処理 (絶対/相対入力で共用)。
/// リサイズ中・タイルドラッグ中はクライアントへ流さずネイティブに処理する。
#[allow(clippy::too_many_arguments)]
fn pointer_motion_at(
    state: &mut NexusState,
    js: &mut js::NexusJs,
    location: Point<f64, Logical>,
    delta: Point<f64, Logical>,
    serial: Serial,
    time: u32,
    scale: f64,
) {
    let prev_pos = state.pointer_pos;
    state.pointer_pos = location;
    let (capture, grab) = (
        state.input_capture.pointer,
        state.input_capture.grab_pointer,
    );
    if capture || grab {
        let ev = serde_json::json!({
            "type": "pointer-motion",
            "x": location.x,
            "y": location.y,
            "dx": delta.x,
            "dy": delta.y,
            "hit": hit_json(state, location.x, location.y),
        });
        if js_input_handled(js, ev, capture, grab) {
            return;
        }
    }
    // フロート窓リサイズ中: 右下角をポインタに追従させる
    if let Some(r) = state.resize.as_ref() {
        let nw = (r.start_size.0 + (location.x - r.start.0).round() as i32).max(100);
        let nh = (r.start_size.1 + (location.y - r.start.1).round() as i32).max(100);
        let wid = r.wid;
        let surface = r.surface.clone();
        let win = r.window.clone();
        let origin = r.origin;
        state.anim.remove(wid);
        if let Some(tl) = win.toplevel() {
            tl.with_pending_state(|s| {
                s.size = Some((nw, nh).into());
            });
            tl.send_configure();
        } else if let Some(x11) = win.x11_surface() {
            if let Err(e) = x11.configure(Rectangle::new(
                Point::from((origin.0, origin.1)),
                Size::from((nw, nh)),
            )) {
                tracing::warn!("resize: x11 configure failed: {e:?}");
            }
        }
        state.windows.window_sizes.insert(surface.clone(), (nw, nh));
        state.windows.window_display.insert(surface, (nw, nh));
        state.wm.set_floating_rect(
            wid,
            wm::FloatRect {
                x: origin.0,
                y: origin.1,
                w: nw,
                h: nh,
            },
        );
        state.redraw_dirty = true;
        let pointer = state.pointer.clone();
        pointer.frame(state);
        return;
    }
    // タイルスナップ移動中: 窓をポインタに追従させ、クライアントには流さない
    if let Some(d) = state.drag.as_mut() {
        let nx = (location.x - d.grab.0).round() as i32;
        let ny = (location.y - d.grab.1).round() as i32;
        d.moved = true;
        let wid = d.wid;
        let win = d.window.clone();
        state.anim.remove(wid);
        state.space.map_element(win, Point::from((nx, ny)), false);
        state.redraw_dirty = true;
        let pointer = state.pointer.clone();
        pointer.frame(state);
        return;
    }
    // オーバーレイの :hover / data-nexus の enter/leave を更新する。
    overlay_hover(state, js, location, scale);
    // カーソル下のsurfaceにpointer enter/leaveを流す
    // (closing中・光学ズーム時の逆スケールはpointer_targetが処理)
    let target = pointer_target(state, location);
    // pointer-constraints: locked/confined面では移動を制限する。
    if let Some(t) = target.as_ref() {
        if !pointer_constraint_allows(state, t, location) {
            state.pointer_pos = prev_pos;
            return;
        }
    }
    let focus = target.as_ref().map(|t| (t.surface.clone(), t.origin));
    let motion_location = target.as_ref().map(|t| t.location).unwrap_or(location);
    let pointer = state.pointer.clone();
    pointer.motion(
        state,
        focus.clone(),
        &smithay::input::pointer::MotionEvent {
            location: motion_location,
            serial,
            time,
        },
    );
    // relative-pointer利用クライアント (ゲーム等) に移動量を流す
    pointer.relative_motion(
        state,
        focus,
        &RelativeMotionEvent {
            delta,
            delta_unaccel: delta,
            utime: state.clock.now().as_micros(),
        },
    );
    pointer.frame(state);
}

/// `/api/input` の疑似入力を処理する (テスト・自動化用)。
/// JSフックへの配送と最小限のWM挙動のみ行い、クライアントへは転送しない。
pub(crate) fn handle_synthetic_input(state: &mut NexusState, js: &mut js::NexusJs, raw: &str) {
    let Ok(mut ev) = serde_json::from_str::<serde_json::Value>(raw) else {
        tracing::warn!("synthetic input: invalid JSON, ignored");
        return;
    };
    let ty = ev
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (capture, grab) = match ty.as_str() {
        "key" => (
            state.input_capture.keyboard,
            state.input_capture.grab_keyboard,
        ),
        "pointer-axis" => (state.input_capture.axis, state.input_capture.grab_pointer),
        "pointer-motion" | "pointer-button" => (
            state.input_capture.pointer,
            state.input_capture.grab_pointer,
        ),
        // 疑似ジェスチャ (PointerGesturesStateの動作確認・自動化用)
        t if t.starts_with("gesture-") => (
            state.input_capture.pointer,
            state.input_capture.grab_pointer,
        ),
        _ => {
            tracing::warn!("synthetic input: unknown type '{ty}'");
            return;
        }
    };
    // ジェスチャはlibinput入力が無い環境でも検証できるよう、PointerHandleへ流す。
    if ty.starts_with("gesture-") {
        let time = state.clock.now().as_millis();
        let serial = SERIAL_COUNTER.next_serial();
        let f = |ev: &serde_json::Value, key: &str, def: f64| ev[key].as_f64().unwrap_or(def);
        let fingers = ev["fingers"].as_u64().unwrap_or(3) as u32;
        let cancelled = ev["cancelled"].as_bool().unwrap_or(false);
        let pointer = state.pointer.clone();
        match ty.as_str() {
            "gesture-swipe-begin" => {
                pointer.gesture_swipe_begin(
                    state,
                    &smithay::input::pointer::GestureSwipeBeginEvent {
                        serial,
                        time,
                        fingers,
                    },
                );
            }
            "gesture-swipe-update" => {
                pointer.gesture_swipe_update(
                    state,
                    &smithay::input::pointer::GestureSwipeUpdateEvent {
                        time,
                        delta: Point::from((f(&ev, "dx", 0.0), f(&ev, "dy", 0.0))),
                    },
                );
            }
            "gesture-swipe-end" => {
                pointer.gesture_swipe_end(
                    state,
                    &smithay::input::pointer::GestureSwipeEndEvent {
                        serial,
                        time,
                        cancelled,
                    },
                );
            }
            "gesture-pinch-begin" => {
                pointer.gesture_pinch_begin(
                    state,
                    &smithay::input::pointer::GesturePinchBeginEvent {
                        serial,
                        time,
                        fingers,
                    },
                );
            }
            "gesture-pinch-update" => {
                pointer.gesture_pinch_update(
                    state,
                    &smithay::input::pointer::GesturePinchUpdateEvent {
                        time,
                        delta: Point::from((f(&ev, "dx", 0.0), f(&ev, "dy", 0.0))),
                        scale: f(&ev, "scale", 1.0),
                        rotation: f(&ev, "rotation", 0.0),
                    },
                );
            }
            "gesture-pinch-end" => {
                pointer.gesture_pinch_end(
                    state,
                    &smithay::input::pointer::GesturePinchEndEvent {
                        serial,
                        time,
                        cancelled,
                    },
                );
            }
            "gesture-hold-begin" => {
                pointer.gesture_hold_begin(
                    state,
                    &smithay::input::pointer::GestureHoldBeginEvent {
                        serial,
                        time,
                        fingers,
                    },
                );
            }
            "gesture-hold-end" => {
                pointer.gesture_hold_end(
                    state,
                    &smithay::input::pointer::GestureHoldEndEvent {
                        serial,
                        time,
                        cancelled,
                    },
                );
            }
            _ => {}
        }
        state.redraw_dirty = true;
        // JSフックにも同じイベントを渡す (下の共通経路へフォールスルー)。
    }
    // pointer-motion は実入力と同じく座標変化で再描画される (dirty不要)。
    if ty != "pointer-motion" {
        state.redraw_dirty = true;
    }
    if ty == "pointer-motion" {
        if let (Some(x), Some(y)) = (ev["x"].as_f64(), ev["y"].as_f64()) {
            state.pointer_pos = Point::from((x, y));
        }
    }
    if ty.starts_with("pointer") {
        let pos = state.pointer_pos;
        ev["hit"] = hit_json(state, pos.x, pos.y);
    }
    if js_input_handled(js, ev.clone(), capture, grab) {
        return;
    }
    // 実入力と同じオーバーレイ操作を合成入力でも行う (e2e/自動化用)。
    let scale = winit_logical_scale(state);
    let pos = state.pointer_pos;
    match ty.as_str() {
        "pointer-motion" => overlay_hover(state, js, pos, scale),
        "pointer-button" => {
            if ev["pressed"].as_bool().unwrap_or(false) {
                overlay_focus(state, js, pos, scale);
                if overlay_click(state, js, pos, scale) {
                    return;
                }
                // 最小限のWM挙動 (フォーカス/最前面/背景blur)
                pointer_click_focus(state, state.pointer_pos);
                update_hit_scene(state);
            }
        }
        "pointer-axis" => {
            let dx = ev["dx"].as_f64().unwrap_or(0.0);
            let dy = ev["dy"].as_f64().unwrap_or(0.0);
            overlay_scroll(state, pos, scale, -dx, -dy);
        }
        // `forward: true` の合成キーは実キーボードと同じ経路へ流す。
        // 外部IME (fcitx5) やオーバーレイ入力の自動検証用。
        "key" if ev["forward"].as_bool().unwrap_or(false) => synthetic_key(state, &ev),
        _ => {}
    }
}

/// 合成キーを実キーボードと同じ [`smithay::input::keyboard::KeyboardHandle::input`]
/// 経路へ流す。IMEがキーボードをgrab中ならIMEへ、そうでなければ
/// オーバーレイのテキスト入力へ配送する。
/// 合成キーでも compositor のキーバインドを発火させる (テスト・自動化用)。
/// 実入力と同じ `resolve_hotkey`/`run_key_action` を通す。消費したら true。
fn synthetic_hotkey(state: &mut NexusState, code: u32, pressed: bool) -> bool {
    let mods = state
        .seat
        .get_keyboard()
        .map(|kb| kb.modifier_state())
        .unwrap_or_default();
    if !pressed {
        if state.held_hotkey.as_ref().map(|h| h.code) == Some(code) {
            state.held_hotkey = None;
            return true;
        }
        return false;
    }
    if state.held_hotkey.as_ref().map(|h| h.code) == Some(code) {
        return true;
    }
    let hotkey_mod = mods.logo || (mods.ctrl && mods.alt);
    if !hotkey_mod || shortcuts_inhibited(state) {
        return false;
    }
    let held = KeyMods {
        logo: mods.logo,
        ctrl: mods.ctrl,
        alt: mods.alt,
        shift: mods.shift,
        caps: mods.caps_lock,
        num: mods.num_lock,
        altgr: mods.iso_level3_shift,
    };
    if let Some((action, repeat)) = resolve_hotkey(state, code, &held) {
        tracing::debug!("hotkey (synthetic): code={code}");
        run_key_action(state, &action);
        let repeat = repeat && action.is_repeatable();
        state.held_hotkey = Some(HeldHotkey {
            code,
            action,
            repeat,
            next: std::time::Instant::now() + HOTKEY_REPEAT_DELAY,
        });
        return true;
    }
    false
}

fn synthetic_key(state: &mut NexusState, ev: &serde_json::Value) {
    use smithay::backend::input::{KeyState, Keycode};
    let code = ev["code"].as_u64().unwrap_or(0) as u32;
    let pressed = ev["pressed"].as_bool().unwrap_or(true);
    // まず compositor のキーバインドを試す (実入力と同じ経路)。
    if synthetic_hotkey(state, code, pressed) {
        return;
    }
    let key_state = if pressed {
        KeyState::Pressed
    } else {
        KeyState::Released
    };
    let serial = SERIAL_COUNTER.next_serial();
    let time = state.clock.now().as_millis();
    if let Some(keyboard) = state.seat.get_keyboard() {
        let _ = keyboard.input::<(), _>(
            state,
            Keycode::new(code),
            key_state,
            serial,
            time,
            |state, mods, keysym| {
                if !overlay_active(state) || !state.ui_engine.wants_keyboard() {
                    return FilterResult::Forward;
                }
                if state.seat.input_method().keyboard_grabbed() {
                    return FilterResult::Forward;
                }
                if pressed {
                    let key = ui_key_from_keysym(&keysym, mods);
                    state.ui_engine.handle_key(&key);
                    state.refresh_overlay_ime_cursor();
                }
                state.redraw_dirty = true;
                FilterResult::Intercept(())
            },
        );
    }
}

#[cfg(test)]
mod key_tests {
    use super::named_key_from_raw;
    use crate::ui::UiNamedKey;
    use smithay::input::keyboard::keysyms;

    #[test]
    fn named_edit_keys_map() {
        assert_eq!(
            named_key_from_raw(keysyms::KEY_Return),
            Some(UiNamedKey::Enter)
        );
        assert_eq!(
            named_key_from_raw(keysyms::KEY_KP_Enter),
            Some(UiNamedKey::Enter)
        );
        assert_eq!(
            named_key_from_raw(keysyms::KEY_BackSpace),
            Some(UiNamedKey::Backspace)
        );
        assert_eq!(
            named_key_from_raw(keysyms::KEY_Delete),
            Some(UiNamedKey::Delete)
        );
        assert_eq!(named_key_from_raw(keysyms::KEY_Tab), Some(UiNamedKey::Tab));
        assert_eq!(
            named_key_from_raw(keysyms::KEY_ISO_Left_Tab),
            Some(UiNamedKey::Tab)
        );
        assert_eq!(
            named_key_from_raw(keysyms::KEY_Escape),
            Some(UiNamedKey::Escape)
        );
    }

    #[test]
    fn arrows_and_navigation_map() {
        assert_eq!(
            named_key_from_raw(keysyms::KEY_Left),
            Some(UiNamedKey::ArrowLeft)
        );
        assert_eq!(
            named_key_from_raw(keysyms::KEY_Page_Down),
            Some(UiNamedKey::PageDown)
        );
        assert_eq!(
            named_key_from_raw(keysyms::KEY_Home),
            Some(UiNamedKey::Home)
        );
    }

    #[test]
    fn printable_keys_are_not_named() {
        // 'a' (0x61) は名前付きではなく文字入力として扱う。
        assert_eq!(named_key_from_raw(0x61), None);
        // Latin-1 の keysym も名前付きではない。
        assert_eq!(named_key_from_raw(keysyms::KEY_space), None);
    }
}

#[cfg(all(test, feature = "drm"))]
mod vt_tests {
    use super::vt_for_key;

    #[test]
    fn f_keys_map_to_vts() {
        assert_eq!(vt_for_key(67), Some(1), "F1");
        assert_eq!(vt_for_key(70), Some(4), "F4");
        assert_eq!(vt_for_key(78), Some(12), "F12");
    }

    #[test]
    fn non_function_keys_ignored() {
        assert_eq!(vt_for_key(66), None, "before F1");
        assert_eq!(vt_for_key(79), None, "after F12");
        assert_eq!(vt_for_key(28), None, "T");
    }
}
