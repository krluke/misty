//! IME (インプットメソッド) サポート: `wp_text_input_v3` + `zwp_input_method_v2`。
//!
//! 特定言語に依存しない。`wp_text_input_v3` を喋るクライアント (アプリ) と
//! `zwp_input_method_v2` を喋るIME (fcitx5 / ibus 等) の両方にグローバルを広告
//! するため、日本語・中国語・韓国語・ベトナム語など任意の言語のIMEが接続できる。
//!
//! smithay 側が次を自動で行う:
//! - text-input の enable/impreedit/cursor-rectangle を input-method へ転送
//! - input-method の commit_string/preedit_string/delete_surrounding_text を
//!   フォーカス中の text-input へ転送
//! - キーボードグラブの確立とキー配送、カーソル矩形に応じた候補ウィンドウ再配置
//!
//! 本モジュールは「候補ウィンドウ (popup surface) の追跡・描画」と
//! 「状態の公開」を担う。

use std::collections::HashMap;

use smithay::{
    backend::renderer::{element::AsRenderElements, gles::GlesRenderer},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, Scale},
    wayland::input_method::{
        InputMethodHandler, InputMethodSeat, PopupSurface, INPUT_POPUP_SURFACE_ROLE,
    },
};

use crate::NexusState;

/// 追跡中のIME候補ウィンドウ (surface → handle)。
pub type InputPopups = HashMap<WlSurface, PopupSurface>;

/// 候補ウィンドウのグローバル座標。親ウィンドウの現在位置に追従する。
///
/// `PopupSurface::location()` は親 surface 原点からの相対位置なので、
/// 親ウィンドウの `space` 上の位置を足して画面座標にする。
fn popup_global_location(state: &NexusState, popup: &PopupSurface) -> Point<i32, Logical> {
    let base = popup
        .get_parent()
        .map(|p| {
            state
                .space
                .elements()
                .find(|w| w.toplevel().map(|t| t.wl_surface()) == Some(&p.surface))
                .and_then(|w| state.space.element_location(w))
                .unwrap_or(p.location.loc)
        })
        .unwrap_or_default();
    offset_popup_location(base, popup.location())
}

/// 親窓の origin と popup の相対 origin を加算する。
fn offset_popup_location(
    base: Point<i32, Logical>,
    offset: Point<i32, Logical>,
) -> Point<i32, Logical> {
    base + offset
}

impl InputMethodHandler for NexusState {
    fn new_popup(&mut self, surface: PopupSurface) {
        tracing::debug!(
            "ime: popup added ({} active)",
            self.protocols.input_popups.len() + 1
        );
        self.protocols
            .input_popups
            .insert(surface.wl_surface().clone(), surface);
        self.redraw_dirty = true;
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        self.protocols.input_popups.remove(surface.wl_surface());
        self.redraw_dirty = true;
    }

    fn popup_repositioned(&mut self, surface: PopupSurface) {
        // カーソル矩形が動いた。位置は描画時に再計算するため handle を更新。
        self.protocols
            .input_popups
            .insert(surface.wl_surface().clone(), surface);
        self.redraw_dirty = true;
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        // 親 surface のグローバル左上を返す (サイズは配置に使われない)。
        let loc = self
            .space
            .elements()
            .find(|w| w.toplevel().map(|t| t.wl_surface()) == Some(parent))
            .and_then(|w| self.space.element_location(w))
            .unwrap_or_default();
        Rectangle::new(loc, (0, 0).into())
    }
}

/// IME候補ウィンドウを描画要素へ変換する。
///
/// ウィンドウの上・内蔵オーバーレイの上・カーソルの下に描く想定で、
/// 呼び出し側が `cursor_elements` の先頭へ積む。
pub fn render_popups(
    state: &NexusState,
    renderer: &mut GlesRenderer,
    scale: Scale<f64>,
) -> Vec<crate::NexusRenderElement> {
    let mut out = Vec::new();
    for popup in state.protocols.input_popups.values() {
        if !popup.alive() {
            continue;
        }
        let loc = popup_global_location(state, popup);
        let phys = loc.to_physical_precise_round(scale);
        out.extend(
            smithay::desktop::space::SurfaceTree::from_surface(popup.wl_surface())
                .render_elements(renderer, phys, scale, 1.0)
                .into_iter()
                .map(crate::NexusRenderElement::Surface),
        );
    }
    out
}

/// `/api/ime` 用の状態。IMEの有無・グラブ・候補ウィンドウ数・フォーカス窓。
pub fn status_json(state: &NexusState) -> serde_json::Value {
    let keyboard_grabbed = state.seat.input_method().keyboard_grabbed();
    let popups = state
        .protocols
        .input_popups
        .values()
        .filter(|p| p.alive())
        .count();
    let focused = state
        .seat
        .get_keyboard()
        .and_then(|kb| kb.current_focus())
        .and_then(|s| state.windows.window_ids.get(&s).copied());
    serde_json::json!({
        "available": true,
        "protocols": [
            "zwp_text_input_manager_v3",
            "zwp_input_method_manager_v2",
            "zwp_virtual_keyboard_manager_v1"
        ],
        "popup_role": INPUT_POPUP_SURFACE_ROLE,
        "keyboard_grabbed": keyboard_grabbed,
        "popups": popups,
        "focused_window": focused,
    })
}

#[cfg(test)]
mod tests {
    use super::offset_popup_location;
    use smithay::utils::{Logical, Point};

    #[test]
    fn popup_location_is_added_to_parent_origin() {
        let base = Point::<i32, Logical>::from((100, 200));
        let offset = Point::<i32, Logical>::from((-10, 5));
        let result = offset_popup_location(base, offset);
        assert_eq!(result.x, 90);
        assert_eq!(result.y, 205);
    }
}
