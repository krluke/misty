//! ポインタのヒットテスト/フォーカス/ズーム座標変換。
//!
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;

pub(crate) enum PointerFocus {
    Window(Window),
    Layer(smithay::desktop::LayerSurface),
}

/// カーソル下のsurfaceと、Smithayの `pointer.motion` に渡す座標情報。
pub(crate) struct PointerTarget {
    pub(crate) focus: PointerFocus,
    pub(crate) surface: WlSurface,
    /// focus原点 (surface座標系の原点。グローバル座標)
    pub(crate) origin: Point<f64, Logical>,
    /// Smithayへ渡す`MotionEvent.location`。
    /// 光学ズーム中は原点基準でバッファ座標系へ逆スケールした点。
    pub(crate) location: Point<f64, Logical>,
}

impl PointerTarget {
    pub(crate) fn window(&self) -> Option<&Window> {
        match &self.focus {
            PointerFocus::Window(window) => Some(window),
            PointerFocus::Layer(_) => None,
        }
    }
}

/// カーソル位置の入力対象を返す。
/// レイヤー面は Overlay → Top → 通常窓 → Bottom → Background の順に優先する。
pub(crate) fn pointer_target(
    state: &NexusState,
    pos: Point<f64, Logical>,
) -> Option<PointerTarget> {
    // ポインタ直下の出力を優先することで、マルチモニタでも正しいバー/背景を拾う。
    let output = crate::outputs::at(state, pos).or_else(|| active_output(state));
    if let Some(output) = output.as_ref() {
        if let Some((surface, origin, layer)) =
            layer_shell::target_under(output, pos, &[WlrLayer::Overlay, WlrLayer::Top])
        {
            return Some(PointerTarget {
                focus: PointerFocus::Layer(layer),
                surface,
                origin,
                location: pos,
            });
        }
    }
    if let Some(target) = window_target(state, pos) {
        return Some(target);
    }
    let output = output?;
    layer_shell::target_under(&output, pos, &[WlrLayer::Bottom, WlrLayer::Background]).map(
        |(surface, origin, layer)| PointerTarget {
            focus: PointerFocus::Layer(layer),
            surface,
            origin,
            location: pos,
        },
    )
}

/// カーソル位置にある通常窓を返す。光学ズーム中は「表示矩形」で判定し、
/// input region判定と座標はバッファ座標系へ逆スケールする。
/// (Smithayは `event.location - origin` をsurfaceローカル座標にするため、
///  originにはグローバル原点、locationには逆スケール済みの点を渡す)
fn window_target(state: &NexusState, pos: Point<f64, Logical>) -> Option<PointerTarget> {
    for win in state.space.elements().rev() {
        let Some(surface) = window_wl_surface(win) else {
            continue;
        };
        if state.is_closing(&surface) {
            continue;
        }
        let Some(loc) = state.space.element_location(win) else {
            continue;
        };
        let origin = loc.to_f64();
        // canvas (configure済みバッファ) と表示サイズ。光学ズーム時は前者が大きい。
        let buf_size = win.geometry().size;
        let buf = (buf_size.w, buf_size.h);
        let disp = state
            .windows
            .window_display
            .get(&surface)
            .copied()
            .or_else(|| state.windows.window_sizes.get(&surface).copied())
            .unwrap_or(buf);
        if disp.0 <= 0 || disp.1 <= 0 {
            continue;
        }
        // 表示矩形でヒットテスト (光学ズームではバッファbboxより小さい)
        if !Rectangle::new(loc, Size::from(disp)).to_f64().contains(pos) {
            continue;
        }
        let scaled = inverse_scaled(pos - origin, buf, disp);
        if !SpaceElement::is_in_input_region(win, &scaled) {
            continue;
        }
        return Some(PointerTarget {
            focus: PointerFocus::Window(win.clone()),
            surface,
            origin,
            location: origin + scaled,
        });
    }
    None
}

/// ポインタ下の面にwp-pointer-constraintsが課されていれば、`pos`への移動を
/// 許可するか返す。Lockedは領域内のみ (領域未指定なら不動)、Confinedは領域外を弾く。
pub(crate) fn pointer_constraint_allows(
    state: &NexusState,
    target: &PointerTarget,
    pos: Point<f64, Logical>,
) -> bool {
    let local = (pos - target.origin).to_i32_round();
    let pointer = state.pointer.clone();
    with_pointer_constraint(&target.surface, &pointer, |constraint| {
        let Some(constraint) = constraint else {
            return true;
        };
        if !constraint.is_active() {
            return true;
        }
        match &*constraint {
            PointerConstraint::Locked(locked) => {
                locked.region().map(|r| r.contains(local)).unwrap_or(false)
            }
            PointerConstraint::Confined(confined) => {
                confined.region().map(|r| r.contains(local)).unwrap_or(true)
            }
        }
    })
}

/// 光学ズーム時の座標変換。表示上の原点相対座標 `rel` をバッファ座標系へ
/// 逆スケールする (canvas==display のときは恒等)。Smithayへ渡す
/// `MotionEvent.location` は「原点 + この戻り値」で作る。
pub(crate) fn inverse_scaled(
    rel: Point<f64, Logical>,
    buf: (i32, i32),
    disp: (i32, i32),
) -> Point<f64, Logical> {
    let sx = if disp.0 > 0 {
        buf.0 as f64 / disp.0 as f64
    } else {
        1.0
    };
    let sy = if disp.1 > 0 {
        buf.1 as f64 / disp.1 as f64
    } else {
        1.0
    };
    Point::from((rel.x * sx, rel.y * sy))
}

/// Ctrl+Alt+スクロールの1イベントをズーム段数へ変換する。
/// ホイール (`v120`, 1ノッチ=±120) はそのまま段数、タッチパッド (連続量 `amount`) は
/// 15px で1段に丸める (`accum` に端数を繰り越す)。
/// 戻り値: 正=縮小 (zoom-out)、負=拡大 (zoom-in)。
pub(crate) fn zoom_scroll_steps(v120: Option<f64>, amount: f64, accum: &mut f64) -> i32 {
    if let Some(s) = v120 {
        if s != 0.0 {
            return (s / 120.0).round() as i32;
        }
    }
    if amount == 0.0 {
        return 0;
    }
    *accum += amount;
    let mut steps = 0;
    while *accum >= 15.0 {
        *accum -= 15.0;
        steps += 1;
    }
    while *accum <= -15.0 {
        *accum += 15.0;
        steps -= 1;
    }
    steps
}

/// Ctrl+Alt+左ドラッグによる窓のタイルスナップ移動の状態。
/// release時に `window-drag-drop` を発行し、JSが最寄りセルへ割り当てる。
pub(crate) struct DragMove {
    pub(crate) wid: u32,
    pub(crate) window: Window,
    pub(crate) surface: WlSurface,
    /// 掴んだ点の窓原点からの相対 (グローバル)
    pub(crate) grab: (f64, f64),
    /// 実際に移動したか (単なるクリックとの区別)
    pub(crate) moved: bool,
}

/// フロート窓の右下角リサイズ状態。開始時のポインタ位置とサイズからの差分で決める。
pub(crate) struct ResizeMove {
    pub(crate) wid: u32,
    pub(crate) window: Window,
    pub(crate) surface: WlSurface,
    /// 開始時の窓原点 (リサイズ中も固定)
    pub(crate) origin: (i32, i32),
    /// 開始時のポインタ位置
    pub(crate) start: (f64, f64),
    /// 開始時のサイズ
    pub(crate) start_size: (i32, i32),
}

pub(crate) fn pointer_click_focus(state: &mut NexusState, pos: Point<f64, Logical>) {
    let target = pointer_target(state, pos);
    let policy = state.input_policy;
    if let Some(window) = target.as_ref().and_then(|t| t.window().cloned()) {
        if policy.click_to_focus {
            activate_window(state, &window);
            let surface = window_wl_surface(&window);
            set_keyboard_focus(state, surface);
        } else if policy.raise_on_click {
            // フォーカスは移さず最前面化だけ行う
            state.space.raise_element(&window, true);
            raise_always_on_top(state);
            state.redraw_dirty = true;
        }
        return;
    }
    if let Some(PointerFocus::Layer(layer)) = target.as_ref().map(|t| &t.focus) {
        if layer.can_receive_keyboard_focus() {
            set_keyboard_focus(state, Some(layer.wl_surface().clone()));
        }
        return;
    }
    if policy.blur_on_background_click {
        // 背景クリック: 全窓を非アクティブ化しフォーカスを外す
        deactivate_all(state);
    }
}

/// JSブリッジ用: ID指定でフォーカスする。除去中は復帰させてから当てる。
pub(crate) fn focus_window_by_id(state: &mut NexusState, id: u32) {
    // 最小化中なら復帰させる。別WSの窓ならそのWSへ切り替える。
    let ws_before = state.wm.active_workspace;
    state.wm.focus_workspace(id);
    state.wm.clear_minimized(id);
    if state.wm.active_workspace != ws_before {
        state.layout_dirty = true;
    }
    state.windows.hidden_by_wm.remove(&id);
    if let Some((win, hx, hy)) = state.windows.hidden_windows.remove(&id) {
        let surface = window_wl_surface(&win);
        match surface {
            Some(surface) => {
                state
                    .space
                    .map_element(win.clone(), Point::<i32, Logical>::from((hx, hy)), false);
                state.layout_dirty = true;
                tracing::info!("focus: window id={id} unhidden");
                activate_window(state, &win);
                set_keyboard_focus(state, Some(surface));
            }
            None => tracing::warn!("focus: hidden window id={id} lost toplevel"),
        }
        return;
    }
    let Some((win, surface)) = window_by_id(state, id) else {
        tracing::warn!("focus: unknown window id={id}");
        return;
    };
    activate_window(state, &win);
    set_keyboard_focus(state, Some(surface));
}

/// カーソル下の窓IDと名前付きMarkをJSONで返す (入力イベントへ添付する)。
pub(crate) fn hit_json(state: &NexusState, x: f64, y: f64) -> serde_json::Value {
    let mark = state
        .marks
        .iter()
        .rev()
        .find(|m| {
            x >= m.x as f64 && x < (m.x + m.w) as f64 && y >= m.y as f64 && y < (m.y + m.h) as f64
        })
        .and_then(|m| m.name.clone());
    let window = pointer_target(state, Point::<f64, Logical>::from((x, y)))
        .and_then(|t| state.windows.window_ids.get(&t.surface).copied());
    serde_json::json!({ "mark": mark, "window": window })
}

/// `__nexus_on_input` にイベントを渡し、消費すべきか返す。
/// - `{pass:true}` / `{handled:false}` → 通常処理へ
/// - `{handled:true}` → 消費 (クライアント・WM・キーバインドへ流さない)
/// - 戻りなし/null → グラブ中なら消費、それ以外は通常処理
pub(crate) fn js_input_handled(
    js: &mut js::NexusJs,
    ev: serde_json::Value,
    enabled: bool,
    grab: bool,
) -> bool {
    if !enabled && !grab {
        return false;
    }
    let Some(resp) = js.request_input(&ev.to_string()) else {
        return grab;
    };
    let v: serde_json::Value = serde_json::from_str(&resp).unwrap_or(serde_json::Value::Null);
    if v.get("pass").and_then(|b| b.as_bool()).unwrap_or(false) {
        return false;
    }
    match v.get("handled").and_then(|b| b.as_bool()) {
        Some(handled) => handled,
        None => grab,
    }
}

/// 直近レイアウトの窓と名前付きMarksを `Nexus.hitTest` 用に保存する。
pub(crate) fn update_hit_scene(state: &NexusState) {
    let windows: Vec<serde_json::Value> = state
        .space
        .elements()
        .filter_map(|w| {
            let surface = window_wl_surface(w)?;
            let id = *state.windows.window_ids.get(&surface)?;
            let loc = state.space.element_location(w)?;
            let (gw, gh) = state
                .windows
                .window_display
                .get(&surface)
                .copied()
                .or_else(|| state.windows.window_sizes.get(&surface).copied())
                .unwrap_or((0, 0));
            Some(serde_json::json!({"id":id,"x":loc.x,"y":loc.y,"w":gw,"h":gh}))
        })
        .collect();
    let marks: Vec<serde_json::Value> = state
        .marks
        .iter()
        .filter_map(|m| {
            m.name
                .as_ref()
                .map(|n| serde_json::json!({"name":n,"x":m.x,"y":m.y,"w":m.w,"h":m.h}))
        })
        .collect();
    js::set_hit_scene(serde_json::json!({"windows":windows,"marks":marks}).to_string());
}

#[cfg(test)]
mod pointer_tests {
    use super::{inverse_scaled, zoom_scroll_steps};
    use smithay::utils::{Logical, Point};

    fn p(x: f64, y: f64) -> Point<f64, Logical> {
        Point::from((x, y))
    }

    #[test]
    fn zoom_scroll_wheel_is_one_step_per_notch() {
        let mut acc = 0.0;
        // 下スクロール (v120=+120) は縮小、上は拡大
        assert_eq!(zoom_scroll_steps(Some(120.0), 0.0, &mut acc), 1);
        assert_eq!(zoom_scroll_steps(Some(-120.0), 0.0, &mut acc), -1);
        // 端数は出ない (累積は変化しない)
        assert_eq!(acc, 0.0);
    }

    #[test]
    fn zoom_scroll_touchpad_accumulates() {
        let mut acc = 0.0;
        // 10pxずつ: 閾値15px未満では段数0
        assert_eq!(zoom_scroll_steps(None, 10.0, &mut acc), 0);
        // 合計20pxで1段 (端数5pxを繰り越す)
        assert_eq!(zoom_scroll_steps(None, 10.0, &mut acc), 1);
        assert!((acc - 5.0).abs() < 1e-6);
        // 逆向きは負 (拡大)
        let mut acc2 = 0.0;
        assert_eq!(zoom_scroll_steps(None, -30.0, &mut acc2), -2);
    }

    #[test]
    fn identity_when_not_zoomed() {
        // canvas==display: 表示座標がそのままバッファ座標
        assert_eq!(
            inverse_scaled(p(10.0, 20.0), (800, 600), (800, 600)),
            p(10.0, 20.0)
        );
    }

    #[test]
    fn doubles_when_display_is_half_canvas() {
        // 光学ズーム: 表示800x600はcanvas1600x1200の縮小。表示座標は2倍する
        assert_eq!(
            inverse_scaled(p(400.0, 300.0), (1600, 1200), (800, 600)),
            p(800.0, 600.0)
        );
    }

    #[test]
    fn degenerate_display_is_identity() {
        assert_eq!(inverse_scaled(p(5.0, 5.0), (0, 0), (0, 0)), p(5.0, 5.0));
    }
}
