//! winit入力イベントの処理 (main.rs から分離)。
//!
//! `process_winit_event` は winit のイベントをフォーカス面へ転送し、
//! ホットキー・ドラッグ/リサイズ・touch・セッションロック入力などを処理する。

use super::*;

use smithay::input::keyboard::{keysyms, KeysymHandle, ModifiersState, VirtualKeyboardKeyEvent};
use smithay::wayland::input_method::InputMethodSeat;

use crate::ui::{UiKey, UiMods, UiNamedKey};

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

/// 1つのDRM出力へraw absolute sampleを写像する座標変換。
///
/// libinput sampleはdevice固有の座標空間なので、まず`x_transformed(1)`で
/// 0..1へ正規化する。次にoutput transformを適用し、transform後のlogical
/// 寸法とSpace上のglobal originからglobal logical座標を作る。
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OutputAbsoluteMapping {
    logical_size: (i32, i32),
    origin: Point<f64, Logical>,
    transform: Transform,
}

#[cfg_attr(not(feature = "drm"), allow(dead_code))]
impl OutputAbsoluteMapping {
    pub(crate) fn new(
        logical_size: (i32, i32),
        origin: Point<f64, Logical>,
        transform: Transform,
    ) -> Self {
        Self {
            logical_size,
            origin,
            transform,
        }
    }

    fn map_normalized(&self, x: f64, y: f64) -> Point<f64, Logical> {
        let unit = Size::<f64, Logical>::from((1.0, 1.0));
        let point = self
            .transform
            .transform_point_in(Point::from((x, y)), &unit);
        self.origin
            + Point::from((
                point.x * self.logical_size.0 as f64,
                point.y * self.logical_size.1 as f64,
            ))
    }
}

/// 絶対座標イベントの座標空間。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AbsoluteCoordinateSpace {
    /// winitのウィンドウ内物理座標。出力scaleでlogical化する。
    Direct,
    /// DRM/libinputのdevice固有sampleを、指定出力のglobal logical座標へ写像する。
    #[cfg(feature = "drm")]
    Output(OutputAbsoluteMapping),
    /// 関連output vanishedなど、利用可能な座標空間がない状態。
    #[cfg(feature = "drm")]
    Unavailable,
}

/// backendが1個の入力イベントへ渡す座標・履歴context。
#[derive(Clone, Debug)]
pub(crate) struct InputEventContext {
    logical_scale: f64,
    absolute_space: AbsoluteCoordinateSpace,
    absolute_history_key: Option<AbsoluteDeviceKey>,
}

impl InputEventContext {
    pub(crate) fn direct(logical_scale: f64) -> Self {
        Self {
            logical_scale,
            absolute_space: AbsoluteCoordinateSpace::Direct,
            absolute_history_key: None,
        }
    }

    #[cfg(feature = "drm")]
    pub(crate) fn output(
        logical_scale: f64,
        mapping: OutputAbsoluteMapping,
        history_key: AbsoluteDeviceKey,
    ) -> Self {
        Self {
            logical_scale,
            absolute_space: AbsoluteCoordinateSpace::Output(mapping),
            absolute_history_key: Some(history_key),
        }
    }

    #[cfg(feature = "drm")]
    pub(crate) fn unavailable(logical_scale: f64, history_key: AbsoluteDeviceKey) -> Self {
        Self {
            logical_scale,
            absolute_space: AbsoluteCoordinateSpace::Unavailable,
            absolute_history_key: Some(history_key),
        }
    }
}

/// 絶対座標イベントをglobal logical座標へ変換する。
fn absolute_location<B, E>(event: &E, context: &InputEventContext) -> Option<Point<f64, Logical>>
where
    B: smithay::backend::input::InputBackend,
    E: smithay::backend::input::AbsolutePositionEvent<B>,
{
    match context.absolute_space {
        AbsoluteCoordinateSpace::Direct => Some(Point::from((
            event.x() / context.logical_scale,
            event.y() / context.logical_scale,
        ))),
        #[cfg(feature = "drm")]
        AbsoluteCoordinateSpace::Output(mapping) => {
            Some(mapping.map_normalized(event.x_transformed(1), event.y_transformed(1)))
        }
        #[cfg(feature = "drm")]
        AbsoluteCoordinateSpace::Unavailable => None,
    }
}

/// 連続するraw absolute sampleのdeltaを返す。
///
/// compositorの`pointer_pos`はlocked constraint中は固定されるため、deltaの
/// 基準にそのまま使うと同一sampleでdeltaが累積する。履歴はdevice別に分け、
/// 各deviceの最初のsampleは他deviceやheld positionを基準にせずdelta 0とする。
fn next_absolute_delta(
    history: &mut HashMap<AbsoluteDeviceKey, Point<f64, Logical>>,
    key: &AbsoluteDeviceKey,
    location: Point<f64, Logical>,
) -> Point<f64, Logical> {
    match history.insert(key.clone(), location) {
        Some(previous) => location - previous,
        None => Point::from((0.0, 0.0)),
    }
}

/// global logical deltaをfocused surfaceのlocal logical deltaへ変換する。
///
/// relative-pointer eventは`wl_pointer.motion`と同じ座標次元を持つため、
/// 光学ズーム中もfocus surfaceのunderlying座標へ変換する必要がある。
fn local_pointer_delta(delta: Point<f64, Logical>, scale: (f64, f64)) -> Point<f64, Logical> {
    Point::from((delta.x * scale.0, delta.y * scale.1))
}

/// バックエンド非依存の入力処理。ウィンドウへ転送し、ホットキー・ドラッグ/
/// リサイズ・touch・セッションロック入力を処理する。
/// `context` はこのevent固有の座標空間とdevice別のabsolute履歴キーを保持する。
pub(crate) fn process_input_event<B: smithay::backend::input::InputBackend>(
    state: &mut NexusState,
    js: &mut js::NexusJs,
    event: smithay::backend::input::InputEvent<B>,
    context: InputEventContext,
) {
    state.redraw_dirty = true;
    use smithay::backend::input::{
        Axis, ButtonState, Event, InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent,
        PointerButtonEvent, PointerMotionEvent, TouchEvent,
    };

    // セッションロックのpending/locked中はlock surfaceのみへ入力する。
    // ホットキー、drag/resize、overlay、IMEへは一切流さない。
    if state.session_lock.active() {
        use smithay::backend::input::{
            Axis, Event as _, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
            PointerMotionEvent, TouchEvent,
        };
        match event {
            InputEvent::Keyboard { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = event.time() as u32;
                if let Some(keyboard) = state.seat.get_keyboard() {
                    // IME等のkeyboard grabがlock surfaceより先にキーを受け取るのを防ぐ。
                    keyboard.unset_grab(state);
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
            InputEvent::PointerMotion { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = event.time() as u32;
                let delta = event.delta();
                let delta_unaccel = event.delta_unaccel();
                // lock中もカーソルは画面内 (出力layoutのunion) に収める。
                let location = crate::outputs::confine_pointer(state, state.pointer_pos + delta);
                state.pointer_pos = location;
                let target = pointer_target(state, location);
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
                pointer.relative_motion(
                    state,
                    focus,
                    &RelativeMotionEvent {
                        delta,
                        delta_unaccel,
                        utime: state.clock.now().as_micros(),
                    },
                );
                pointer.frame(state);
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = event.time() as u32;
                let Some(location) = absolute_location(&event, &context) else {
                    return;
                };
                // lock中もカーソルは画面内 (出力layoutのunion) に収める。
                let location = crate::outputs::confine_pointer(state, location);
                state.pointer_pos = location;
                let target = pointer_target(state, location);
                let focus = target.as_ref().map(|t| (t.surface.clone(), t.origin));
                let motion_location = target.as_ref().map(|t| t.location).unwrap_or(location);
                let pointer = state.pointer.clone();
                pointer.motion(
                    state,
                    focus,
                    &smithay::input::pointer::MotionEvent {
                        location: motion_location,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
            }
            InputEvent::PointerButton { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = event.time() as u32;
                // buttonだけ先に来た場合にも現在のlock surfaceへfocusを確定する。
                let target = pointer_target(state, state.pointer_pos);
                let focus = target.as_ref().map(|t| (t.surface.clone(), t.origin));
                let pointer = state.pointer.clone();
                pointer.motion(
                    state,
                    focus,
                    &smithay::input::pointer::MotionEvent {
                        location: state.pointer_pos,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
                pointer.frame(state);
                if event.state() == ButtonState::Pressed {
                    if let Some(PointerFocus::Lock(lock_surface)) =
                        target.as_ref().map(|target| &target.focus)
                    {
                        crate::set_keyboard_focus_only(
                            state,
                            Some(lock_surface.wl_surface().clone()),
                        );
                    }
                }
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
            InputEvent::PointerAxis { event, .. } => {
                let time = event.time() as u32;
                let source = event.source();
                // axisはfocus引数を持たないため、現在のlock surfaceを先に確定する。
                let target = pointer_target(state, state.pointer_pos);
                let focus = target.as_ref().map(|t| (t.surface.clone(), t.origin));
                let pointer = state.pointer.clone();
                pointer.motion(
                    state,
                    focus,
                    &smithay::input::pointer::MotionEvent {
                        location: state.pointer_pos,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
                pointer.frame(state);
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
                let mut frame = AxisFrame::new(time)
                    .source(source)
                    .relative_direction(
                        Axis::Horizontal,
                        event.relative_direction(Axis::Horizontal),
                    )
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
                pointer.axis(state, frame);
                pointer.frame(state);
            }
            InputEvent::TouchDown { event, .. } => {
                let time = event.time() as u32;
                let Some(pos) = absolute_location(&event, &context) else {
                    return;
                };
                let focus = pointer_target(state, pos).map(|t| (t.surface, t.origin));
                if let Some(touch) = state.seat.get_touch() {
                    touch.down(
                        state,
                        focus,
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
                let Some(pos) = absolute_location(&event, &context) else {
                    return;
                };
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
            // consumeCloseKeys rule の窓では close ショートカット (Ctrl+W 等) を
            // hotkey_mod ゲートより先に消費する。単独 Ctrl は hotkey_mod を満たさず、
            // ここで止めないとキーが client へ素通りし窓が閉じてしまう。
            if is_press && keybinds::consumes_close_shortcut(state, code, &held) {
                tracing::debug!("close shortcut consumed for external client: code={code}");
                return;
            }
            // DRM: Ctrl+Alt+F1..F12 でVT切替。libseatセッションに委譲する。
            // クライアントのキーボードグラブ中でも効くよう capture/grab より先に処理する。
            #[cfg(feature = "drm")]
            if is_press && mods.ctrl && mods.alt {
                if let Some(vt) = vt_for_key(code) {
                    if let Some(session) = state.drm_session.as_mut() {
                        match session.change_vt(vt) {
                            Ok(()) => tracing::info!("VT switch to {vt}"),
                            Err(e) => tracing::warn!("VT switch to {vt} failed: {e}"),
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
                        let key = ui_key_from_keysym(&keysym, mods);
                        let is_tab = key.named == Some(UiNamedKey::Tab);
                        let is_activation = is_ui_activation_key(&key);
                        // テキスト入力がfocus中ならキーを文書へ渡す。text input以外の
                        // controlへfocusが移った後も、Tab navigationとEnter/Spaceによる
                        // 活性化だけは文書へ渡す。
                        if !state.render_flags.draw_overlay
                            || !(state.ui_scenes.focused_wants_keyboard()
                                || (is_tab && state.ui_scenes.focused_wants_tab())
                                || (is_activation && state.ui_scenes.focused_wants_activation()))
                        {
                            return FilterResult::Forward;
                        }
                        // IME がキーボードを握っている間は IME に配送する
                        // (変換結果は overlay IME クライアント経由で戻る)。
                        if state.seat.input_method().keyboard_grabbed() {
                            return FilterResult::Forward;
                        }
                        if is_press {
                            let before = state.ui_scenes.focused_ime_target();
                            let result = state.ui_scenes.handle_focused_key(&key);
                            dispatch_scene_events(js, result.events);
                            if before != state.ui_scenes.focused_ime_target() {
                                state.sync_overlay_ime();
                            }
                            // カーソルが動したのでIME候補位置を追従させる。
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
            let delta_unaccel = event.delta_unaccel();
            let location = state.pointer_pos + delta;
            pointer_motion_at(
                state,
                js,
                location,
                delta,
                delta_unaccel,
                serial,
                time,
                false,
            );
        }

        InputEvent::PointerMotionAbsolute { event, .. } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = event.time() as u32;
            let Some(location) = absolute_location(&event, &context) else {
                return;
            };
            let delta = match context.absolute_history_key.as_ref() {
                Some(key) => next_absolute_delta(&mut state.absolute_history, key, location),
                None => Point::from((0.0, 0.0)),
            };
            pointer_motion_at(state, js, location, delta, delta, serial, time, true);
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
            let mut scene_ui_interactive = false;
            if pressed {
                let pos = state.pointer_pos;
                // interactive要素へのクリックはdesktop背景クリックではないため、
                // 背景blurの抑制に使う。
                scene_ui_interactive = overlay_interactive_hit(state, pos);
                overlay_focus(state, js, pos);
                if overlay_click(state, js, pos) {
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
                pointer_click_focus(state, pos, scene_ui_interactive);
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
            if overlay_scroll(state, state.pointer_pos, -h, -v) {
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
            let Some(pos) = absolute_location(&event, &context) else {
                return;
            };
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
            let Some(pos) = absolute_location(&event, &context) else {
                return;
            };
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
                if output.current_mode() != Some(mode) {
                    output.change_current_state(Some(mode), None, None, None);
                    output.set_preferred(mode);
                    // LayerMapは出力サイズを生成時にキャッシュするため、リサイズ後に
                    // 再配置して排他ゾーン (usable area) を更新する。
                    crate::layer_shell::arrange_output(&output);
                    // winit resizeはoutput-management外のstate変更。追加mode、
                    // current_mode、serial、manager.doneをbound managerへ反映する。
                    crate::output_management::notify_output_state_changed(state);
                }
            }
            // 出力サイズが変わったので次回レイアウトし直す
            state.layout_dirty = true;
            state.ui_scenes.mark_dirty();
            // 同じWinit event batchの後続pointer/keyへ古いviewportやdocumentを
            // 使わないよう、size変更をscene registryへ即時反映する。
            state.prepare_ui_scenes();
        }
        WinitEvent::Input(event) => {
            let logical_scale = winit_logical_scale(state);
            process_input_event(state, js, event, InputEventContext::direct(logical_scale));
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

/// focus中の非テキスト操作要素を活性化するキー (Enter/Space) か。
fn is_ui_activation_key(key: &UiKey) -> bool {
    !key.mods.ctrl
        && !key.mods.alt
        && !key.mods.meta
        && (key.named == Some(UiNamedKey::Enter) || key.text.as_deref() == Some(" "))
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

/// virtual-keyboard eventをオーバーレイのキー表現へ翻訳する。
///
/// Ctrl/Super shortcutは修飾前のLatin文字を優先する。通常の文字はvirtual
/// keyboard-side keymapで解決済みのkeysymを使うため、Shiftやlayout変更も
/// physical keyと同じ結果になる。
fn ui_key_from_virtual_event(event: &VirtualKeyboardKeyEvent) -> UiKey {
    let mods = &event.modifiers;
    let named = named_key_from_raw(event.keysym.raw());
    let text = if named.is_some() {
        None
    } else {
        let action_mod = mods.ctrl || mods.logo;
        let ch = if action_mod {
            event.raw_keysym.and_then(|sym| sym.key_char())
        } else {
            event.keysym.key_char()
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

/// virtual-keyboard eventの配送先。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VirtualKeyboardRouteTarget {
    /// focused sceneがkeypressを受け取る。
    Scene,
    /// 通常のapplication keyboard focusへfallbackする。
    Application,
}

/// virtual-keyboard releaseの処理結果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VirtualKeyboardReleaseAction {
    /// scene消費burstのreleaseまたは余分なreleaseなので抑制する。
    Suppress,
    /// application fallbackのlogical inputを閉じるreleaseを配送する。
    DeliverToApplication,
}

/// raw keycodeごとのvirtual-keyboard logical input state。
#[derive(Clone, Copy, Debug, Default)]
struct VirtualKeyboardKeyRoute {
    /// 進行中のlogical input (press済み・release未) の配送先。
    /// `None`ならlogical inputはclosed。
    open: Option<VirtualKeyboardRouteTarget>,
    /// 進行中のlogical inputのprotocol timestamp。
    timestamp: u32,
}

/// virtual-keyboardのlogical inputをroute stateとして保持する。
///
/// `zwp_virtual_keyboard_v1`にはauto-repeat状態がない。Fcitx 5.1.23の実装は
/// 次の通り:
///
/// - 1入力 (通常tap): `press(t)` → `release(t')`。
/// - auto-repeat: 最初の `press(t)` の後、repeat tick毎に
///   `release(t)` → `press(t)` を送る。repeat tickは同じphysical pressの
///   timestamp `t` を使い回す。
/// - IMEがkeyを消費した経路 (日本語preedit中): virtual keyboardへは
///   `release(t)` だけを送り、pressは送らない。
///
/// そのためprotocol timestampだけでは「1入力」と「auto-repeat」を区別できず、
/// timestampが同じpressを1 logical inputへまとめるとauto-repeatが失われる。
/// logical inputの境界はpress/releaseの対で判定する:
///
/// - 進行中のlogical inputと同じtimestampのpressは重複として抑制する。
/// - releaseでlogical inputを閉じる。次のpressは新しいlogical input
///   (auto-repeat) として扱い、scene/applicationへ配送する。
/// - 対応するpressが無いrelease (IME消費経路のrepeat release等) は
///   applicationへ漏らさない。
#[derive(Default)]
pub(crate) struct VirtualKeyboardRouteState {
    keys: HashMap<u32, VirtualKeyboardKeyRoute>,
}

impl VirtualKeyboardRouteState {
    /// 同一logical input内の重複pressか。
    fn is_duplicate_press(&self, raw_keycode: u32, timestamp: u32) -> bool {
        self.keys
            .get(&raw_keycode)
            .is_some_and(|route| route.open.is_some() && route.timestamp == timestamp)
    }

    /// 新しいlogical pressのrouteを記録する。
    fn begin_press(
        &mut self,
        raw_keycode: u32,
        timestamp: u32,
        target: VirtualKeyboardRouteTarget,
    ) {
        self.keys.insert(
            raw_keycode,
            VirtualKeyboardKeyRoute {
                open: Some(target),
                timestamp,
            },
        );
    }

    /// releaseをscene消費として抑制するか、applicationへ配送するか。
    fn release_action(&mut self, raw_keycode: u32) -> VirtualKeyboardReleaseAction {
        let Some(route) = self.keys.get_mut(&raw_keycode) else {
            // 対応するpressが無いreleaseはapplicationへ漏らさない。
            return VirtualKeyboardReleaseAction::Suppress;
        };
        match route.open.take() {
            Some(VirtualKeyboardRouteTarget::Scene) => VirtualKeyboardReleaseAction::Suppress,
            Some(VirtualKeyboardRouteTarget::Application) => {
                VirtualKeyboardReleaseAction::DeliverToApplication
            }
            // 既にclosed (余分なrelease) もapplicationへ漏らさない。
            None => VirtualKeyboardReleaseAction::Suppress,
        }
    }
}

/// virtual-keyboard keyをfocused sceneへ排他的にrouteする。
///
/// focused text inputがkeyを受け付ける場合だけpressをsceneへ渡し、対応する
/// releaseもconsumeする。sceneで処理できないkeyはfalseを返し、Smithayの
/// default pathで通常のapplication keyboard focusへfallbackさせる。
///
/// logical inputの境界はpress/releaseの対で判定する。進行中のlogical inputと
/// 同じtimestampのpressは重複として抑制し、releaseでlogical inputを閉じる。
/// 閉じた後のpressは新しいlogical input (auto-repeat) としてscene/application
/// へ配送する。対応するpressが無いreleaseはapplicationへ漏らさない。
pub(crate) fn route_virtual_keyboard_key(
    state: &mut NexusState,
    event: &VirtualKeyboardKeyEvent,
    timestamp: u32,
) -> bool {
    // virtual protocol eventも通常入力と同じscene/output lifecycleを前提にする。
    state.prepare_ui_scenes();

    match event.state {
        smithay::backend::input::KeyState::Pressed => {
            if state
                .virtual_keyboard_routes
                .is_duplicate_press(event.raw_keycode, timestamp)
            {
                tracing::debug!(
                    raw_keycode = event.raw_keycode,
                    timestamp,
                    "coalescing duplicate virtual keyboard press"
                );
                return true;
            }
            let key = ui_key_from_virtual_event(event);
            let is_activation = is_ui_activation_key(&key);
            if !state.render_flags.draw_overlay
                || !(state.ui_scenes.focused_wants_keyboard()
                    || (is_activation && state.ui_scenes.focused_wants_activation()))
            {
                tracing::debug!(
                    draw_overlay = state.render_flags.draw_overlay,
                    wants_keyboard = state.ui_scenes.focused_wants_keyboard(),
                    wants_activation = state.ui_scenes.focused_wants_activation(),
                    timestamp,
                    "virtual keyboard key fell back to application focus"
                );
                state.virtual_keyboard_routes.begin_press(
                    event.raw_keycode,
                    timestamp,
                    VirtualKeyboardRouteTarget::Application,
                );
                return false;
            }
            tracing::debug!(
                ?key,
                timestamp,
                "routing virtual keyboard key to focused scene"
            );
            let before = state.ui_scenes.focused_ime_target();
            let result = state.ui_scenes.handle_focused_key(&key);
            if !result.events.is_empty() {
                state.pending_scene_events.extend(result.events);
            }
            if !result.handled {
                state.virtual_keyboard_routes.begin_press(
                    event.raw_keycode,
                    timestamp,
                    VirtualKeyboardRouteTarget::Application,
                );
                return false;
            }
            state.virtual_keyboard_routes.begin_press(
                event.raw_keycode,
                timestamp,
                VirtualKeyboardRouteTarget::Scene,
            );
            if before != state.ui_scenes.focused_ime_target() {
                state.sync_overlay_ime();
            }
            state.refresh_overlay_ime_cursor();
            state.redraw_dirty = true;
            true
        }
        smithay::backend::input::KeyState::Released => {
            let action = state
                .virtual_keyboard_routes
                .release_action(event.raw_keycode);
            match action {
                VirtualKeyboardReleaseAction::Suppress => {
                    tracing::debug!(
                        raw_keycode = event.raw_keycode,
                        timestamp,
                        "suppressing virtual keyboard release"
                    );
                    true
                }
                VirtualKeyboardReleaseAction::DeliverToApplication => false,
            }
        }
    }
}

/// 出力sceneへ渡すphysical-local座標とscaleを返す。
fn overlay_target(
    state: &NexusState,
    global: Point<f64, Logical>,
) -> Option<(Output, Point<f64, Logical>, f64)> {
    let output = crate::outputs::at(state, global)?;
    let origin = crate::outputs::origin(state, &output);
    let display_local = crate::outputs::local_point(global, origin);
    // pointerはtransform適用後のlogical座標で届く。overlay documentは
    // transform前のsource座標で描くため、inverse transformしてからhit testする。
    let local = crate::outputs::inverse_transform_local_point(&output, display_local);
    let scale = crate::outputs::scale(&output);
    Some((output, local, scale))
}

/// 指定出力のsceneでoverlay操作が有効か。
fn overlay_active(state: &NexusState, output: &Output) -> bool {
    state.render_flags.draw_overlay
        && (state
            .ui_scenes
            .scene(output)
            .map(|scene| scene.render.tex.is_some())
            .unwrap_or(false)
            || state.ui_scenes.has_document(output)
            || state.ui_scenes.has_layer_document(output)
            || state.ui_scenes.has_decoration_document(output))
}

/// 論理座標をオーバーレイ用の物理pxへ変換する。
fn overlay_physical(logical: Point<f64, Logical>, scale: f64) -> (f32, f32) {
    let p: Point<i32, Physical> = logical.to_physical_precise_round(Scale::from(scale));
    (p.x as f32, p.y as f32)
}

/// `__nexus_on_element` へscene context付き要素イベントを配送する。
pub(crate) fn dispatch_scene_events(
    js: &mut js::NexusJs,
    events: Vec<crate::ui::scene::UiSceneEvent>,
) {
    for event in events {
        let ev = event.event;
        let json = serde_json::json!({
            "type": "element",
            "kind": ev.kind,
            "tag": ev.tag,
            "id": ev.id,
            "x": ev.x,
            "y": ev.y,
            "output": event.output,
            "sceneId": event.scene_id.value(),
        })
        .to_string();
        let _ = js.request_element(&json);
    }
}

/// sceneのホバーを更新する (`:hover` 反映 + enter/leave 配送)。
fn overlay_hover(state: &mut NexusState, js: &mut js::NexusJs, global: Point<f64, Logical>) {
    let target = overlay_target(state, global);
    let hovered = match target {
        Some((output, local, scale)) if overlay_active(state, &output) => {
            let (px, py) = overlay_physical(local, scale);
            state.ui_scenes.hover_to(Some(&output), px, py)
        }
        _ => state.ui_scenes.hover_to(None, 0.0, 0.0),
    };
    if hovered.changed {
        state.redraw_dirty = true;
    }
    dispatch_scene_events(js, hovered.events);
}

/// ポインタ位置がsceneのinteractive要素上にあるか。
///
/// interactive要素へのクリックはdesktopの背景クリックではないため、
/// application windowをblurしない判定に使う。
fn overlay_interactive_hit(state: &NexusState, global: Point<f64, Logical>) -> bool {
    let Some((output, local, scale)) = overlay_target(state, global) else {
        return false;
    };
    if !overlay_active(state, &output) {
        return false;
    }
    let (px, py) = overlay_physical(local, scale);
    state
        .ui_scenes
        .hit_context(&output, px, py)
        .map(|hit| hit.hit.interactive)
        .unwrap_or(false)
}

/// sceneの `data-nexus` 要素へフォーカスを移す。
fn overlay_focus(state: &mut NexusState, js: &mut js::NexusJs, global: Point<f64, Logical>) {
    let target = overlay_target(state, global);
    let result = match target {
        Some((output, local, scale)) if overlay_active(state, &output) => {
            let (px, py) = overlay_physical(local, scale);
            state.ui_scenes.focus_at(&output, px, py)
        }
        _ => {
            let events = state.ui_scenes.clear_focus();
            crate::ui::scene::UiSceneFocus {
                events,
                ..Default::default()
            }
        }
    };
    if !result.events.is_empty() {
        state.redraw_dirty = true;
        dispatch_scene_events(js, result.events);
    }
    state.sync_overlay_ime();
}

/// scene要素のクリックを JS へ渡す。`{handled:true}` なら true。
fn overlay_click(
    state: &mut NexusState,
    js: &mut js::NexusJs,
    global: Point<f64, Logical>,
) -> bool {
    let Some((output, local, scale)) = overlay_target(state, global) else {
        return false;
    };
    if !overlay_active(state, &output) {
        return false;
    }
    let (px, py) = overlay_physical(local, scale);
    let Some(hit) = state.ui_scenes.hit_context(&output, px, py) else {
        return false;
    };
    if !hit.hit.interactive {
        return false;
    }
    let ev = serde_json::json!({
        "type": "element",
        "kind": "click",
        "tag": hit.hit.tag,
        "id": hit.hit.id,
        "x": hit.hit.x,
        "y": hit.hit.y,
        "output": hit.output,
        "sceneId": hit.scene_id.value(),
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

/// scene上の要素をスクロールする。変化があれば true (消費する)。
fn overlay_scroll(state: &mut NexusState, global: Point<f64, Logical>, dx: f64, dy: f64) -> bool {
    let Some((output, local, scale)) = overlay_target(state, global) else {
        return false;
    };
    if !overlay_active(state, &output) {
        return false;
    }
    let (px, py) = overlay_physical(local, scale);
    let interactive = state
        .ui_scenes
        .hit_context(&output, px, py)
        .map(|hit| hit.hit.interactive)
        .unwrap_or(false);
    if !interactive {
        return false;
    }
    let changed = state.ui_scenes.scroll_at(&output, px, py, dx, dy);
    if changed {
        state.redraw_dirty = true;
    }
    changed
}

/// カーソル下の窓 (hovered) を追跡する。
///
/// 装飾 scene の hover 連動 (`__nexus_on_decoration` の `hovered`) と
/// `Nexus.windows()` の `hovered` はこの値を参照する。
///
/// 実入力 (`pointer_motion_at`) だけでなく **合成入力** (`/api/input`) からも
/// 更新する。合成入力が実入力と hover 挙動を异的と、装飾の hover 連動を
/// 自動検証できない (実測で ring が inactive-blue のままだった)。
pub(crate) fn update_hovered_window(state: &mut NexusState, location: Point<f64, Logical>) {
    let hovered_window = pointer_target(state, location).and_then(|target| {
        let window = target.window()?;
        let surface = crate::windows::window_wl_surface(window)?;
        state.windows.window_ids.get(&surface).copied()
    });
    if hovered_window != state.hovered_window {
        state.hovered_window = hovered_window;
        state.decoration_dirty = true;
        // `hovered` はスナップショット (Nexus.windows() / /api/windows) の
        // 一項目なので、スナップショットも作り直す。hover 変化は窓の境界を
        // 跨いだ時だけ起きるので、頻度とコストは許容範囲。
        crate::layout::refresh_snapshot(state);
    }
}

/// ポインタを `location` へ移動する共通処理 (絶対/相対入力で共用)。
/// リサイズ中・タイルドラッグ中はクライアントへ流さずネイティブに処理する。
#[allow(clippy::too_many_arguments)]
fn pointer_motion_at(
    state: &mut NexusState,
    js: &mut js::NexusJs,
    location: Point<f64, Logical>,
    delta: Point<f64, Logical>,
    delta_unaccel: Point<f64, Logical>,
    serial: Serial,
    time: u32,
    absolute: bool,
) {
    let prev_pos = state.pointer_pos;
    let mut constrained_focus = None;

    // active constraintは候補hit targetではなく現在のpointer focusで決める。
    // locked/confinedのclippingはabsolute motionだけを抑止し、unclipped
    // relative motionは維持する。
    if let Some((surface, kind, geometry)) = active_constraint(state) {
        let inside_region = match kind {
            ConstraintKind::Locked => true,
            ConstraintKind::Confined => {
                constraint_position_allowed(state, &surface, geometry, location)
            }
        };
        match constraint_motion_decision(kind, absolute, inside_region) {
            ConstraintMotionDecision::RelativeOnly => {
                state.pointer_pos = prev_pos;
                let pointer = state.pointer.clone();
                pointer.relative_motion(
                    state,
                    Some((surface, geometry.origin())),
                    &RelativeMotionEvent {
                        delta: local_pointer_delta(delta, geometry.scale()),
                        delta_unaccel: local_pointer_delta(delta_unaccel, geometry.scale()),
                        utime: state.clock.now().as_micros(),
                    },
                );
                pointer.frame(state);
                return;
            }
            ConstraintMotionDecision::Forward => {
                constrained_focus = Some((surface, geometry));
            }
        }
    }
    // 画面外へ出たカーソルは出力layoutのunionへ丸める (上下・外周はブロック、
    // 隣接出力の境界は横断可)。protocol拘束 (locked/confined) が有効なときは
    // protocol側の拘束を優先して丸めない。
    let location = if constrained_focus.is_some() {
        location
    } else {
        crate::outputs::confine_pointer(state, location)
    };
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
        if !state.map_window(win, Point::from((nx, ny)), false) {
            tracing::warn!("drag: stack update refused");
            return;
        }
        state.redraw_dirty = true;
        let pointer = state.pointer.clone();
        pointer.frame(state);
        return;
    }
    // オーバーレイの :hover / data-nexus の enter/leave を更新する。
    overlay_hover(state, js, location);
    // カーソル下のsurfaceにpointer enter/leaveを流す
    // (closing中・光学ズーム時の逆スケールはpointer_targetが処理)
    let target = pointer_target(state, location);
    // カーソル下の窓 (hovered) を追跡する。装飾 scene の hover 連動に使う。
    update_hovered_window(state, location);
    let relative_scale = constrained_focus
        .as_ref()
        .map(|(_, geometry)| geometry.scale())
        .or_else(|| target.as_ref().map(|target| target.scale))
        .unwrap_or((1.0, 1.0));
    let focus = constrained_focus
        .as_ref()
        .map(|(surface, geometry)| (surface.clone(), geometry.origin()))
        .or_else(|| target.as_ref().map(|t| (t.surface.clone(), t.origin)));
    let motion_location = constrained_focus
        .as_ref()
        .map(|(_, geometry)| geometry.smithay_location(location))
        .or_else(|| target.as_ref().map(|t| t.location))
        .unwrap_or(location);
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
            delta: local_pointer_delta(delta, relative_scale),
            delta_unaccel: local_pointer_delta(delta_unaccel, relative_scale),
            utime: state.clock.now().as_micros(),
        },
    );
    pointer.frame(state);

    // focus変更でSmithayが旧constraintをdeactivateした可能性と、新規pending
    // constraintのactivation条件成立を反映する。
    reconcile_constraints(state);
    if let Some(focused) = state.pointer.current_focus() {
        let pos = state.pointer_pos;
        activate_constraint_if_ready(state, &focused, pos);
    }
}

/// `/api/input` の疑似入力を処理する (テスト・自動化用)。
/// 通常はJSフックへの配送と最小限のWM挙動だけを行う。`forward:true` の
/// pointer motion/buttonは、検証用にclientへの実入力相当イベントを配送する。
pub(crate) fn handle_synthetic_input(state: &mut NexusState, js: &mut js::NexusJs, raw: &str) {
    // lock中のsynthetic inputも通常client/bridgeを迂回できないようにする。
    if state.session_lock.active() {
        tracing::warn!("synthetic input ignored while session lock is active");
        return;
    }
    let Ok(mut ev) = serde_json::from_str::<serde_json::Value>(raw) else {
        tracing::warn!("synthetic input: invalid JSON, ignored");
        return;
    };
    let ty = ev
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // `forward: true` の合成pointer motionは実入力と同じ経路へ流す。
    // protocol clientのpointer focus/constraint eventをe2eで検証するために使う。
    if ty == "pointer-motion" && ev["forward"].as_bool().unwrap_or(false) {
        let (location, delta, delta_unaccel, absolute) =
            if ev["relative"].as_bool().unwrap_or(false) {
                let dx = ev["dx"].as_f64().unwrap_or(0.0);
                let dy = ev["dy"].as_f64().unwrap_or(0.0);
                // 実deviceのunaccelerated deltaはそのままhardware eventから供給する。
                // synthetic APIでは省略時をaccelerated deltaへfallbackし、明示指定時
                // だけ別値をrelative-pointer eventへ渡す。
                let dx_unaccel = ev["dxUnaccel"]
                    .as_f64()
                    .or_else(|| ev["dx_unaccel"].as_f64())
                    .unwrap_or(dx);
                let dy_unaccel = ev["dyUnaccel"]
                    .as_f64()
                    .or_else(|| ev["dy_unaccel"].as_f64())
                    .unwrap_or(dy);
                let delta = Point::<f64, Logical>::from((dx, dy));
                let delta_unaccel = Point::<f64, Logical>::from((dx_unaccel, dy_unaccel));
                (state.pointer_pos + delta, delta, delta_unaccel, false)
            } else {
                let (Some(x), Some(y)) = (ev["x"].as_f64(), ev["y"].as_f64()) else {
                    tracing::warn!("synthetic pointer-motion: x/y required");
                    return;
                };
                let location = Point::<f64, Logical>::from((x, y));
                let delta = next_absolute_delta(
                    &mut state.absolute_history,
                    &AbsoluteDeviceKey::Synthetic,
                    location,
                );
                (location, delta, delta, true)
            };
        let serial = SERIAL_COUNTER.next_serial();
        let time = state.clock.now().as_millis();
        pointer_motion_at(
            state,
            js,
            location,
            delta,
            delta_unaccel,
            serial,
            time,
            absolute,
        );
        return;
    }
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
            // 実入力と同じく画面外へ出ないよう丸める。
            let requested = Point::from((x, y));
            state.pointer_pos = crate::outputs::confine_pointer(state, requested);
            // hover 追従 (装飾色) も実入力と同じ条件で更新する。
            // `forward` は「protocol client へも流すか」だけを制御し、
            // compositor 内部の hover 状態とは無関係。
            update_hovered_window(state, state.pointer_pos);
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
    let pos = state.pointer_pos;
    match ty.as_str() {
        "pointer-motion" => overlay_hover(state, js, pos),
        "pointer-button" => {
            if ev["pressed"].as_bool().unwrap_or(false) {
                // interactive要素へのクリックはdesktop背景クリックではないため、
                // 背景blurの抑制に使う。
                let scene_ui_interactive = overlay_interactive_hit(state, pos);
                overlay_focus(state, js, pos);
                if overlay_click(state, js, pos) {
                    return;
                }
                // 最小限のWM挙動 (フォーカス/最前面/背景blur)
                pointer_click_focus(state, state.pointer_pos, scene_ui_interactive);
                update_hit_scene(state);
            }
        }
        "pointer-axis" => {
            let dx = ev["dx"].as_f64().unwrap_or(0.0);
            let dy = ev["dy"].as_f64().unwrap_or(0.0);
            overlay_scroll(state, pos, -dx, -dy);
        }
        // `forward: true` の合成キーは実キーボードと同じ経路へ流す。
        // 外部IME (fcitx5) やオーバーレイ入力の自動検証用。
        "key" if ev["forward"].as_bool().unwrap_or(false) => synthetic_key(state, js, &ev),
        _ => {}
    }
    if ty == "pointer-button" && ev["forward"].as_bool().unwrap_or(false) {
        synthetic_forward_pointer_button(state, &ev);
    }
}

/// `forward: true` の合成 pointer-button を通常クライアントへ配送する。
///
/// 外部の layer-shell クライアント (通知デーモン等) を合成入力で操作・検証する
/// ために、focus を現在位置へ確定してから button を送出する。
fn synthetic_forward_pointer_button(state: &mut NexusState, ev: &serde_json::Value) {
    use smithay::backend::input::ButtonState;
    let Some(button) = ev["button"].as_u64() else {
        tracing::warn!("synthetic pointer-button: button required");
        return;
    };
    let pressed = ev["pressed"].as_bool().unwrap_or(true);
    if let (Some(x), Some(y)) = (ev["x"].as_f64(), ev["y"].as_f64()) {
        let requested = Point::<f64, Logical>::from((x, y));
        state.pointer_pos = crate::outputs::confine_pointer(state, requested);
    }
    let time = state.clock.now().as_millis();
    let pointer = state.pointer.clone();
    // buttonだけが先に来ても現在位置のsurfaceへ配送できるよう、motionでfocusを確定する。
    let target = pointer_target(state, state.pointer_pos);
    let focus = target.as_ref().map(|t| (t.surface.clone(), t.origin));
    let motion_location = target
        .as_ref()
        .map(|t| t.location)
        .unwrap_or(state.pointer_pos);
    pointer.motion(
        state,
        focus,
        &smithay::input::pointer::MotionEvent {
            location: motion_location,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        },
    );
    pointer.frame(state);
    let button_state = if pressed {
        ButtonState::Pressed
    } else {
        ButtonState::Released
    };
    pointer.button(
        state,
        &smithay::input::pointer::ButtonEvent {
            button: button as u32,
            state: button_state,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        },
    );
    pointer.frame(state);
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

fn synthetic_key(state: &mut NexusState, js: &mut js::NexusJs, ev: &serde_json::Value) {
    use smithay::backend::input::{KeyState, Keycode};
    let code = ev["code"].as_u64().unwrap_or(0) as u32;
    let pressed = ev["pressed"].as_bool().unwrap_or(true);
    // まず compositor のキーバインドを試す (実入力と同じ経路)。
    if synthetic_hotkey(state, code, pressed) {
        return;
    }
    // consumeCloseKeys rule の窓では close ショートカットを転送せず消費する。
    // 実入力と同じ挙動にする (テスト・自動化でも実挙動を反映する)。
    if pressed {
        let mods = state
            .seat
            .get_keyboard()
            .map(|kb| kb.modifier_state())
            .unwrap_or_default();
        let held = KeyMods {
            logo: mods.logo,
            ctrl: mods.ctrl,
            alt: mods.alt,
            shift: mods.shift,
            caps: mods.caps_lock,
            num: mods.num_lock,
            altgr: mods.iso_level3_shift,
        };
        if keybinds::consumes_close_shortcut(state, code, &held) {
            tracing::debug!("close shortcut consumed (synthetic): code={code}");
            return;
        }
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
                let key = ui_key_from_keysym(&keysym, mods);
                let is_tab = key.named == Some(UiNamedKey::Tab);
                let is_activation = is_ui_activation_key(&key);
                if !state.render_flags.draw_overlay
                    || !(state.ui_scenes.focused_wants_keyboard()
                        || (is_tab && state.ui_scenes.focused_wants_tab())
                        || (is_activation && state.ui_scenes.focused_wants_activation()))
                {
                    return FilterResult::Forward;
                }
                if state.seat.input_method().keyboard_grabbed() {
                    return FilterResult::Forward;
                }
                if pressed {
                    let before = state.ui_scenes.focused_ime_target();
                    let result = state.ui_scenes.handle_focused_key(&key);
                    dispatch_scene_events(js, result.events);
                    if before != state.ui_scenes.focused_ime_target() {
                        state.sync_overlay_ime();
                    }
                    state.refresh_overlay_ime_cursor();
                }
                state.redraw_dirty = true;
                FilterResult::Intercept(())
            },
        );
    }
}

#[cfg(test)]
mod absolute_motion_tests {
    use std::collections::HashMap;

    use super::{local_pointer_delta, next_absolute_delta, OutputAbsoluteMapping};
    use crate::AbsoluteDeviceKey;
    use smithay::utils::{Logical, Point, Transform};

    #[test]
    fn absolute_delta_is_isolated_per_device_and_first_sample_is_zero() {
        let mut history = HashMap::new();
        let device_a = AbsoluteDeviceKey::Physical("event-a".into());
        let device_b = AbsoluteDeviceKey::Physical("event-b".into());
        let a1 = Point::<f64, Logical>::from((120.0, 140.0));
        let a2 = Point::<f64, Logical>::from((140.0, 180.0));
        let b1 = Point::<f64, Logical>::from((20.0, 30.0));
        let b2 = Point::<f64, Logical>::from((25.0, 35.0));

        // 最初のsampleは他deviceやheld pointer位置を基準にせずdelta 0。
        assert_eq!(
            next_absolute_delta(&mut history, &device_a, a1),
            Point::from((0.0, 0.0))
        );
        assert_eq!(
            next_absolute_delta(&mut history, &device_a, a2),
            Point::from((20.0, 40.0))
        );
        assert_eq!(
            next_absolute_delta(&mut history, &device_b, b1),
            Point::from((0.0, 0.0))
        );
        assert_eq!(
            next_absolute_delta(&mut history, &device_b, b2),
            Point::from((5.0, 5.0))
        );
        assert_eq!(
            next_absolute_delta(&mut history, &device_b, b2),
            Point::from((0.0, 0.0))
        );
    }

    #[test]
    fn synthetic_absolute_history_is_separate_from_physical_devices() {
        let mut history = HashMap::new();
        let physical = AbsoluteDeviceKey::Physical("event-a".into());
        let synthetic = AbsoluteDeviceKey::Synthetic;
        let physical_1 = Point::<f64, Logical>::from((100.0, 100.0));
        let physical_2 = Point::<f64, Logical>::from((140.0, 180.0));
        let synthetic_1 = Point::<f64, Logical>::from((500.0, 500.0));
        let synthetic_2 = Point::<f64, Logical>::from((520.0, 540.0));

        assert_eq!(
            next_absolute_delta(&mut history, &physical, physical_1),
            Point::from((0.0, 0.0))
        );
        assert_eq!(
            next_absolute_delta(&mut history, &synthetic, synthetic_1),
            Point::from((0.0, 0.0))
        );
        // Synthetic movement is non-zero, but it must not replace the physical
        // device's previous sample.
        assert_eq!(
            next_absolute_delta(&mut history, &synthetic, synthetic_2),
            Point::from((20.0, 40.0))
        );
        assert_eq!(
            next_absolute_delta(&mut history, &physical, physical_2),
            Point::from((40.0, 80.0))
        );

        // DeviceRemoved drops the physical history. A re-added device starts
        // from zero instead of reusing the removed sample.
        history.remove(&physical);
        assert_eq!(
            next_absolute_delta(&mut history, &physical, physical_2),
            Point::from((0.0, 0.0))
        );
    }

    #[test]
    fn output_mapping_applies_transform_before_logical_size_and_origin() {
        let normal =
            OutputAbsoluteMapping::new((1920, 1080), Point::from((1920.0, 0.0)), Transform::Normal);
        assert_eq!(
            normal.map_normalized(0.5, 0.25),
            Point::from((2880.0, 270.0))
        );

        let rotated =
            OutputAbsoluteMapping::new((1080, 1920), Point::from((0.0, 0.0)), Transform::_90);
        assert_eq!(
            rotated.map_normalized(0.25, 0.5),
            Point::from((540.0, 480.0))
        );

        // Fractional scale uses the already-ceiled logical dimensions from the
        // output transform, while preserving a non-zero global origin.
        let fractional =
            OutputAbsoluteMapping::new((1281, 721), Point::from((1281.0, 0.0)), Transform::Normal);
        assert_eq!(
            fractional.map_normalized(0.5, 0.25),
            Point::from((1921.5, 180.25))
        );
    }

    #[test]
    fn relative_delta_uses_the_same_scale_as_surface_motion() {
        let delta = Point::<f64, Logical>::from((10.0, -4.0));
        assert_eq!(
            local_pointer_delta(delta, (2.0, 2.0)),
            Point::from((20.0, -8.0))
        );
        assert_eq!(
            local_pointer_delta(delta, (1.0, 1.0)),
            Point::from((10.0, -4.0))
        );
    }
}

#[cfg(test)]
mod key_tests {
    use super::{named_key_from_raw, ui_key_from_virtual_event};
    use crate::ui::UiNamedKey;
    use smithay::{
        backend::input::KeyState,
        input::keyboard::{keysyms, Keycode, Keysym, ModifiersState, VirtualKeyboardKeyEvent},
    };

    fn virtual_event(
        keysym: u32,
        raw_keysym: Option<u32>,
        modifiers: ModifiersState,
    ) -> VirtualKeyboardKeyEvent {
        VirtualKeyboardKeyEvent {
            raw_keycode: 30,
            keycode: Keycode::new(38),
            keysym: Keysym::new(keysym),
            raw_keysym: raw_keysym.map(Keysym::new),
            state: KeyState::Pressed,
            modifiers,
        }
    }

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

    #[test]
    fn virtual_key_uses_resolved_modifier_keysym() {
        let event = virtual_event(
            keysyms::KEY_A,
            Some(keysyms::KEY_a),
            ModifiersState {
                shift: true,
                ..ModifiersState::default()
            },
        );
        let key = ui_key_from_virtual_event(&event);
        assert_eq!(key.text.as_deref(), Some("A"));
        assert!(key.mods.shift);
        assert!(!key.mods.ctrl);
        assert!(!key.mods.meta);
    }

    #[test]
    fn virtual_shortcut_keeps_unmodified_latin_character() {
        let event = virtual_event(
            keysyms::KEY_a,
            Some(keysyms::KEY_a),
            ModifiersState {
                ctrl: true,
                ..ModifiersState::default()
            },
        );
        let key = ui_key_from_virtual_event(&event);
        assert_eq!(key.text.as_deref(), Some("a"));
        assert!(key.mods.ctrl);
    }

    #[test]
    fn virtual_named_key_has_no_character_text() {
        let event = virtual_event(keysyms::KEY_Return, None, ModifiersState::default());
        let key = ui_key_from_virtual_event(&event);
        assert_eq!(key.text, None);
        assert_eq!(key.named, Some(UiNamedKey::Enter));
    }
}

#[cfg(test)]
mod virtual_keyboard_route_tests {
    use super::{
        VirtualKeyboardReleaseAction, VirtualKeyboardRouteState, VirtualKeyboardRouteTarget,
    };

    #[test]
    fn same_timestamp_press_while_open_is_one_logical_input() {
        let mut routes = VirtualKeyboardRouteState::default();
        assert!(!routes.is_duplicate_press(30, 100));
        routes.begin_press(30, 100, VirtualKeyboardRouteTarget::Scene);
        assert!(routes.is_duplicate_press(30, 100));
        assert!(!routes.is_duplicate_press(30, 101));
        assert!(!routes.is_duplicate_press(31, 100));
    }

    #[test]
    fn scene_release_closes_logical_input_and_extra_releases_are_suppressed() {
        let mut routes = VirtualKeyboardRouteState::default();
        routes.begin_press(30, 100, VirtualKeyboardRouteTarget::Scene);
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::Suppress
        );
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::Suppress
        );
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::Suppress
        );
    }

    #[test]
    fn application_release_is_delivered_once() {
        let mut routes = VirtualKeyboardRouteState::default();
        routes.begin_press(30, 100, VirtualKeyboardRouteTarget::Application);
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::DeliverToApplication
        );
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::Suppress
        );
    }

    #[test]
    fn release_without_press_never_leaks_to_application() {
        // IMEがkeyを消費した経路 (日本語preedit中のrepeat) はpress無く
        // releaseだけを送る。そのreleaseをapplicationへ漏らさない。
        let mut routes = VirtualKeyboardRouteState::default();
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::Suppress
        );
    }

    #[test]
    fn press_after_release_starts_a_new_logical_input() {
        // Fcitx 5.1.23のauto-repeatは release(t) -> press(t) の対で送られる。
        // releaseでlogical inputを閉じた後のpressは新しいlogical input。
        let mut routes = VirtualKeyboardRouteState::default();
        routes.begin_press(30, 100, VirtualKeyboardRouteTarget::Scene);
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::Suppress
        );
        assert!(!routes.is_duplicate_press(30, 100));
        routes.begin_press(30, 100, VirtualKeyboardRouteTarget::Scene);
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::Suppress
        );
    }

    #[test]
    fn distinct_timestamp_press_remains_a_separate_repeat() {
        let mut routes = VirtualKeyboardRouteState::default();
        routes.begin_press(30, 100, VirtualKeyboardRouteTarget::Scene);
        assert!(!routes.is_duplicate_press(30, 101));
        routes.begin_press(30, 101, VirtualKeyboardRouteTarget::Scene);
        assert_eq!(
            routes.release_action(30),
            VirtualKeyboardReleaseAction::Suppress
        );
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
