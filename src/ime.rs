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

use smithay::{
    backend::renderer::{
        element::{surface::WaylandSurfaceRenderElement, Element},
        gles::GlesRenderer,
    },
    desktop::PopupManager,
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

/// keyの挿入順を保持する小さなmap。
struct OrderedEntries<K, V> {
    entries: Vec<(K, V)>,
}

impl<K, V> Default for OrderedEntries<K, V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<K: PartialEq, V> OrderedEntries<K, V> {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn contains_key(&self, key: &K) -> bool {
        self.entries.iter().any(|(candidate, _)| candidate == key)
    }

    fn insert(&mut self, key: K, value: V) {
        if let Some((_, current)) = self
            .entries
            .iter_mut()
            .find(|(candidate, _)| candidate == &key)
        {
            *current = value;
        } else {
            self.entries.push((key, value));
        }
    }

    fn remove(&mut self, key: &K) -> Option<V> {
        let index = self
            .entries
            .iter()
            .position(|(candidate, _)| candidate == key)?;
        Some(self.entries.remove(index).1)
    }

    fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    fn retain<F>(&mut self, mut keep: F) -> bool
    where
        F: FnMut(&K, &V) -> bool,
    {
        let before = self.entries.len();
        self.entries.retain(|(key, value)| keep(key, value));
        before != self.entries.len()
    }
}

/// 追跡中のIME候補ウィンドウ。
///
/// 複数popupの描画順を挿入順で安定させるため、`HashMap`の任意順序ではなく
/// 挿入順を保持する。既存popupのrepositionでは位置を維持し、dead popupだけを
/// 削除する。
#[derive(Default)]
pub struct InputPopups {
    entries: OrderedEntries<WlSurface, PopupSurface>,
}

impl InputPopups {
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.len() == 0
    }

    pub(crate) fn contains_key(&self, surface: &WlSurface) -> bool {
        self.entries.contains_key(surface)
    }

    pub(crate) fn insert(&mut self, surface: WlSurface, popup: PopupSurface) {
        self.entries.insert(surface, popup);
    }

    pub(crate) fn remove(&mut self, surface: &WlSurface) -> Option<PopupSurface> {
        self.entries.remove(surface)
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &PopupSurface> {
        self.entries.values()
    }

    pub(crate) fn retain<F>(&mut self, keep: F) -> bool
    where
        F: FnMut(&WlSurface, &PopupSurface) -> bool,
    {
        self.entries.retain(keep)
    }
}

/// xdg toplevel rootのunderlying surface originを返す。
fn xdg_root_origin(
    space_location: Point<i32, Logical>,
    geometry_location: Point<i32, Logical>,
) -> Point<i32, Logical> {
    space_location - geometry_location
}

/// xdg popupのunderlying surface originを返す。
fn xdg_popup_origin(
    space_location: Point<i32, Logical>,
    popup_offset: Point<i32, Logical>,
    popup_geometry_location: Point<i32, Logical>,
) -> Point<i32, Logical> {
    space_location + popup_offset - popup_geometry_location
}

/// xdg toplevel root、そのpopup、subsurfaceのグローバルoriginを返す。
fn xdg_surface_origin(state: &NexusState, surface: &WlSurface) -> Option<Point<i32, Logical>> {
    for window in state.space.elements() {
        let Some(root) = window.toplevel().map(|toplevel| toplevel.wl_surface()) else {
            continue;
        };
        let Some(space_location) = state.space.element_location(window) else {
            continue;
        };
        let root_origin = xdg_root_origin(space_location, window.geometry().loc);
        if root == surface {
            return Some(root_origin);
        }
        if let Some(relative) = crate::pointer::surface_tree_location(
            root,
            surface,
            Point::<i32, Logical>::from((0, 0)),
        ) {
            return Some(root_origin + relative);
        }

        for (popup, popup_offset) in PopupManager::popups_for_surface(root) {
            let popup_origin = xdg_popup_origin(space_location, popup_offset, popup.geometry().loc);
            if popup.wl_surface() == surface {
                return Some(popup_origin);
            }
            if let Some(relative) = crate::pointer::surface_tree_location(
                popup.wl_surface(),
                surface,
                Point::<i32, Logical>::from((0, 0)),
            ) {
                return Some(popup_origin + relative);
            }
        }
    }
    None
}

/// layer-shell root、そのpopup、subsurfaceのグローバルoriginを返す。
fn layer_surface_origin(state: &NexusState, surface: &WlSurface) -> Option<Point<i32, Logical>> {
    crate::layer_shell::surface_geometry(state, surface).map(|(origin, _)| origin.to_i32_round())
}

/// X11 windowのSpace位置と関連surface treeの相対位置からglobal originを求める。
fn x11_associated_origin(
    space_location: Point<i32, Logical>,
    relative: Point<i32, Logical>,
) -> Point<i32, Logical> {
    space_location + relative
}

/// X11 windowへ関連付いたwl_surfaceのグローバルoriginを返す。
fn x11_surface_origin(state: &NexusState, surface: &WlSurface) -> Option<Point<i32, Logical>> {
    for window in state.space.elements() {
        let Some(x11) = window.x11_surface() else {
            continue;
        };
        let Some(associated) = x11.wl_surface() else {
            continue;
        };
        let Some(space_location) = state.space.element_location(window) else {
            continue;
        };
        if associated == *surface {
            return Some(x11_associated_origin(
                space_location,
                Point::<i32, Logical>::from((0, 0)),
            ));
        }
        if let Some(relative) = crate::pointer::surface_tree_location(
            &associated,
            surface,
            Point::<i32, Logical>::from((0, 0)),
        ) {
            return Some(x11_associated_origin(space_location, relative));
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
    if let Some(origin) = x11_surface_origin(state, surface) {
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
            crate::surface_tree::render_elements_bottom_to_top::<
                _,
                WaylandSurfaceRenderElement<GlesRenderer>,
            >(renderer, popup.wl_surface(), phys, scale, 1.0);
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
    let popup_list: Vec<serde_json::Value> = state
        .protocols
        .input_popups
        .values()
        .filter(|popup| popup.alive())
        .map(|popup| {
            let global = popup_global_location(state, popup);
            let rect = popup.text_input_rectangle();
            serde_json::json!({
                "x": global.x,
                "y": global.y,
                "has_parent": popup.get_parent().is_some(),
                "text_input_rectangle": {
                    "x": rect.loc.x,
                    "y": rect.loc.y,
                    "width": rect.size.w,
                    "height": rect.size.h,
                },
            })
        })
        .collect();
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
        "popup_list": popup_list,
        "focused_window": focused,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        offset_popup_location, physical_rectangles_intersect, x11_associated_origin,
        xdg_popup_origin, xdg_root_origin, OrderedEntries,
    };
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
    fn popup_collection_keeps_insertion_order_across_reposition() {
        let mut entries = OrderedEntries::default();
        entries.insert("first", 1);
        entries.insert("second", 2);
        entries.insert("third", 3);
        entries.insert("second", 20);

        assert_eq!(entries.values().copied().collect::<Vec<_>>(), [1, 20, 3]);
        assert_eq!(entries.remove(&"first"), Some(1));
        assert_eq!(entries.values().copied().collect::<Vec<_>>(), [20, 3]);
    }

    #[test]
    fn recreated_popup_moves_to_front_without_reordering_other_popups() {
        let mut entries = OrderedEntries::default();
        entries.insert("first", 1);
        entries.insert("second", 2);
        entries.insert("third", 3);
        assert_eq!(entries.remove(&"first"), Some(1));

        entries.insert("first", 10);
        assert_eq!(entries.values().copied().collect::<Vec<_>>(), [2, 3, 10]);

        entries.retain(|key, _| *key != "second");
        assert_eq!(entries.values().copied().collect::<Vec<_>>(), [3, 10]);
    }

    #[test]
    fn popup_location_is_added_to_parent_origin() {
        let base = Point::<i32, Logical>::from((100, 200));
        let offset = Point::<i32, Logical>::from((-10, 5));
        let result = offset_popup_location(base, offset);
        assert_eq!(result.x, 90);
        assert_eq!(result.y, 205);
    }

    #[test]
    fn xdg_root_origin_uses_underlying_surface_geometry() {
        let space_location = Point::<i32, Logical>::from((100, 200));
        let geometry_location = Point::<i32, Logical>::from((10, 20));
        assert_eq!(
            xdg_root_origin(space_location, geometry_location),
            Point::from((90, 180))
        );
    }

    #[test]
    fn xdg_popup_origin_uses_cumulative_offset_and_popup_geometry() {
        let space_location = Point::<i32, Logical>::from((100, 200));
        let popup_offset = Point::<i32, Logical>::from((30, 40));
        let popup_geometry_location = Point::<i32, Logical>::from((5, 7));
        assert_eq!(
            xdg_popup_origin(space_location, popup_offset, popup_geometry_location),
            Point::from((125, 233))
        );
    }

    #[test]
    fn x11_associated_surface_origin_uses_space_location_and_tree_offset() {
        assert_eq!(
            x11_associated_origin(
                Point::<i32, Logical>::from((1920, 100)),
                Point::<i32, Logical>::from((-15, 25)),
            ),
            Point::from((1905, 125))
        );
    }

    #[test]
    fn retaining_dead_entries_reports_that_cleanup_happened() {
        let mut entries = OrderedEntries::default();
        entries.insert("alive", 1);
        entries.insert("dead", 2);
        assert!(entries.retain(|key, _| *key == "alive"));
        assert_eq!(entries.values().copied().collect::<Vec<_>>(), [1]);
        assert!(!entries.retain(|_, _| true));
    }
}
