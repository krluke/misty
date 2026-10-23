//! winit入力イベントの処理 (main.rs から分離)。
//!
//! `process_winit_event` は winit のイベントをフォーカス面へ転送し、
//! ホットキー・ドラッグ/リサイズ・touch・セッションロック入力などを処理する。

use super::*;

/// winitの物理座標を論理座標へ変換する係数 (フォーカス出力のscale)。
fn winit_logical_scale(state: &NexusState) -> f64 {
    active_output(state)
        .map(|o| crate::outputs::scale(&o))
        .unwrap_or(1.0)
}

pub(crate) fn process_winit_event(state: &mut NexusState, js: &mut js::NexusJs, event: WinitEvent) {
    state.redraw_dirty = true;
    use smithay::backend::input::{
        AbsolutePositionEvent, Axis, ButtonState, Event, InputEvent, KeyState, KeyboardKeyEvent,
        PointerAxisEvent, PointerButtonEvent, TouchEvent,
    };

    match event {
        WinitEvent::Resized { size, .. } => {
            if let Some(output) = active_output(state) {
                let mode = Mode {
                    size,
                    refresh: 60_000,
                };
                output.change_current_state(Some(mode), None, None, None);
                output.set_preferred(mode);
            }
            // 出力サイズが変わったので次回レイアウトし直す
            state.layout_dirty = true;
            state.overlay.dirty = true;
        }
        WinitEvent::Input(event) => {
            // セッションロック中はロック面のみへ入力する (ホットキー抑止)。
            if state.session_lock.locked {
                use smithay::backend::input::{
                    AbsolutePositionEvent, Event as _, KeyboardKeyEvent, PointerButtonEvent,
                    TouchEvent,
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
                        let s = winit_logical_scale(state);
                        let location = Point::<f64, Logical>::from((event.x() / s, event.y() / s));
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
                        let s = winit_logical_scale(state);
                        let pos = Point::<f64, Logical>::from((event.x() / s, event.y() / s));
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
                        let s = winit_logical_scale(state);
                        let pos = Point::<f64, Logical>::from((event.x() / s, event.y() / s));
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
                            |_, _, _| FilterResult::Forward,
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
                InputEvent::PointerMotionAbsolute { event, .. } => {
                    let serial = SERIAL_COUNTER.next_serial();
                    let time = event.time() as u32;
                    // winitの物理座標を出力scaleで論理座標へ変換する。
                    let s = winit_logical_scale(state);
                    let location = Point::<f64, Logical>::from((event.x() / s, event.y() / s));
                    // relative-pointer用に移動量を算出 (更新前の位置との差)
                    let delta = location - state.pointer_pos;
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
                        let nw =
                            (r.start_size.0 + (location.x - r.start.0).round() as i32).max(100);
                        let nh =
                            (r.start_size.1 + (location.y - r.start.1).round() as i32).max(100);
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
                                pos.x >= m.x as f64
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
                    let (capture, grab) =
                        (state.input_capture.axis, state.input_capture.grab_pointer);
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
                    let mut frame = AxisFrame::new(time)
                        .source(source)
                        .relative_direction(
                            Axis::Horizontal,
                            event.relative_direction(Axis::Horizontal),
                        )
                        .relative_direction(
                            Axis::Vertical,
                            event.relative_direction(Axis::Vertical),
                        );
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
                    let s = winit_logical_scale(state);
                    let pos = Point::<f64, Logical>::from((event.x() / s, event.y() / s));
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
                    let s = winit_logical_scale(state);
                    let pos = Point::<f64, Logical>::from((event.x() / s, event.y() / s));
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
        _ => {}
    }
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
    // 最小限のWM挙動 (フォーカス/最前面/背景blur)
    if ty == "pointer-button" && ev["pressed"].as_bool().unwrap_or(false) {
        pointer_click_focus(state, state.pointer_pos);
        update_hit_scene(state);
    }
}
