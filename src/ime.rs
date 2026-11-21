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
    backend::renderer::{
        element::{surface::WaylandSurfaceRenderElement, AsRenderElements, Element},
        gles::GlesRenderer,
    },
    desktop::{layer_map_for_output, PopupManager},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, Scale},
    wayland::{
        compositor::{self, SubsurfaceCachedState},
        input_method::{
            InputMethodHandler, InputMethodSeat, PopupSurface, INPUT_POPUP_SURFACE_ROLE,
        },
    },
};

use crate::NexusState;

/// 追跡中のIME候補ウィンドウ (surface → handle)。
pub type InputPopups = HashMap<WlSurface, PopupSurface>;

/// xdg toplevel rootまたはそのpopupのグローバルoriginを返す。
fn xdg_surface_origin(state: &NexusState, surface: &WlSurface) -> Option<Point<i32, Logical>> {
    for window in state.space.elements() {
        let Some(root) = window.toplevel().map(|toplevel| toplevel.wl_surface()) else {
            continue;
        };
        let Some(root_origin) = state.space.element_location(window) else {
            continue;
        };
        if root == surface {
            return Some(root_origin);
        }
        for (popup, location) in PopupManager::popups_for_surface(root) {
            if popup.wl_surface() == surface {
                return Some(root_origin + location);
            }
        }
    }
    None
}

/// layer-shell rootまたはそのpopupのグローバルoriginを返す。
fn layer_surface_origin(state: &NexusState, surface: &WlSurface) -> Option<Point<i32, Logical>> {
    for output in state.space.outputs() {
        let map = layer_map_for_output(output);
        let output_origin = crate::outputs::origin(state, output);
        for layer in map.layers() {
            let Some(geometry) = map.layer_geometry(layer) else {
                continue;
            };
            let root = layer.wl_surface();
            let root_origin = output_origin + geometry.loc.to_f64();
            if root == surface {
                return Some(root_origin.to_i32_round());
            }
            for (popup, location) in PopupManager::popups_for_surface(root) {
                if popup.wl_surface() == surface {
                    return Some((root_origin + location.to_f64()).to_i32_round());
                }
            }
        }
    }
    None
}

/// subsurface親鎖をroot surfaceまで遡り、rootからの相対offsetを返す。
fn subsurface_root_and_offset(surface: &WlSurface) -> Option<(WlSurface, Point<i32, Logical>)> {
    let mut current = surface.clone();
    let mut offset = Point::<i32, Logical>::from((0, 0));
    for _ in 0..64 {
        let parent = compositor::get_parent(&current)?;
        let location = compositor::with_states(&current, |states| {
            let mut subsurface = states.cached_state.get::<SubsurfaceCachedState>();
            subsurface.current().location
        });
        offset += location;
        current = parent;
        if compositor::get_parent(&current).is_none() {
            return Some((current, offset));
        }
    }
    None
}

/// IME parent surfaceのグローバルoriginを共通resolverで求める。
///
/// xdg toplevel root、xdg popup、layer-shell root/popup、subsurfaceの親鎖を
/// 対象にする。unknown parentではprotocol callbackが保持したlocationをfallbackへ使う。
fn parent_surface_origin(state: &NexusState, surface: &WlSurface) -> Option<Point<i32, Logical>> {
    if let Some(origin) = xdg_surface_origin(state, surface) {
        return Some(origin);
    }
    if let Some(origin) = layer_surface_origin(state, surface) {
        return Some(origin);
    }
    let (root, offset) = subsurface_root_and_offset(surface)?;
    parent_surface_origin(state, &root).map(|origin| origin + offset)
}

/// 候補ウィンドウのグローバル座標。親ウィンドウの現在位置に追従する。
///
/// `PopupSurface::location()` は親 surface 原点からの相対位置なので、
/// 親ウィンドウの `space` 上の位置を足して画面座標にする。
fn popup_global_location(state: &NexusState, popup: &PopupSurface) -> Point<i32, Logical> {
    let base = popup
        .get_parent()
        .map(|parent| parent_surface_origin(state, &parent.surface).unwrap_or(parent.location.loc))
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

/// 2つの物理矩形が交差するかを判定する。
fn physical_rectangles_intersect(
    first: Rectangle<i32, Physical>,
    second: Rectangle<i32, Physical>,
) -> bool {
    first.intersection(second).is_some()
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
        let loc = parent_surface_origin(self, parent).unwrap_or_default();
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
    output: &smithay::output::Output,
) -> Vec<crate::NexusRenderElement> {
    let mut out = Vec::new();
    let output_origin = crate::outputs::origin(state, output);
    for popup in state.protocols.input_popups.values() {
        if !popup.alive() {
            continue;
        }
        let global = popup_global_location(state, popup);
        // 矩形全体が別出力へまたぐ場合、originは負になり得る。popup全体を
        // 描画し、要素geometryと出力の交差で各出力へclipする。
        let local = crate::outputs::local_point(global.to_f64(), output_origin);
        let phys = local.to_physical_precise_round(scale);
        // Spaceのoutput geometryはglobal logical矩形。popup要素のgeometryは
        // output-local physical矩形なので、clip矩形もglobal originを除いて
        // 同じ座標系へ変換する。
        let output_rect = state.space.output_geometry(output).map(|geometry| {
            let local = crate::outputs::local_point(geometry.loc.to_f64(), output_origin);
            Rectangle::new(
                local.to_physical_precise_round(scale),
                geometry.size.to_physical_precise_round(scale),
            )
        });
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            smithay::desktop::space::SurfaceTree::from_surface(popup.wl_surface())
                .render_elements(renderer, phys, scale, 1.0);
        for element in elements {
            let intersects = output_rect.is_none_or(|output| {
                physical_rectangles_intersect(output, element.geometry(scale))
            });
            if intersects {
                out.push(crate::NexusRenderElement::Surface(element));
            }
        }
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
    use super::{offset_popup_location, physical_rectangles_intersect};
    use smithay::utils::{Logical, Physical, Point, Rectangle, Size};

    #[test]
    fn popup_crossing_output_boundary_intersects_both_outputs() {
        let popup = Rectangle::new(
            Point::<i32, Physical>::from((750, 100)),
            Size::from((200_i32, 100_i32)),
        );
        let first = Rectangle::new(
            Point::<i32, Physical>::from((0, 0)),
            Size::from((800_i32, 600_i32)),
        );
        let second = Rectangle::new(
            Point::<i32, Physical>::from((800, 0)),
            Size::from((800_i32, 600_i32)),
        );
        assert!(physical_rectangles_intersect(popup, first));
        assert!(physical_rectangles_intersect(popup, second));
    }

    #[test]
    fn popup_location_is_added_to_parent_origin() {
        let base = Point::<i32, Logical>::from((100, 200));
        let offset = Point::<i32, Logical>::from((-10, 5));
        let result = offset_popup_location(base, offset);
        assert_eq!(result.x, 90);
        assert_eq!(result.y, 205);
    }
}
