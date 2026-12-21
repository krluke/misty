//! wlr-layer-shell-unstable-v1 (パネル/バー/壁紙/ロック画面)。
//!
//! レイヤー面は通常の xdg 窓とは別の `LayerMap` で管理する。描画順は
//! Background → Bottom → (通常窓) → Top → Overlay。入力を優先する面も同じ順で、
//! 前面のレイヤーがヒットした場合は背後の窓へ流さない。
//! 排他ゾーン (`exclusive_zone`) は Smithay の `LayerMap::arrange` が扱う。

use std::time::Duration;

use smithay::{
    backend::renderer::{element::surface::WaylandSurfaceRenderElement, gles::GlesRenderer},
    desktop::{
        layer_map_for_output, LayerMap, LayerSurface, PopupKind, PopupManager, WindowSurfaceType,
    },
    output::Output,
    reexports::wayland_server::{
        protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        Resource,
    },
    utils::{IsAlive, Logical, Point, Rectangle, Scale},
    wayland::shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface,
            LayerSurfaceConfigure, WlrLayerShellHandler, WlrLayerShellState,
        },
        xdg::PopupSurface,
    },
};

use crate::MistyState;

impl WlrLayerShellHandler for MistyState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.protocols.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        wl_output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = wl_output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.space.outputs().next().cloned());
        let layer = LayerSurface::new(surface, namespace);
        if let Some(output) = output.as_ref() {
            if let Err(e) = layer_map_for_output(output).map_layer(&layer) {
                tracing::warn!("layer-shell: map failed: {e:?}");
            }
        }
        // 初期configureはクライアントのinitial commit後 (`on_commit`) に送る。
        // ここで即座に送ると、クライアントが設定するanchor/sizeがまだ反映されて
        // いない既定状態 (画面半分のサイズ等) が初期configureになってしまう。
        self.redraw_dirty = true;
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let surface_id = surface.wl_surface().id();
        let was_keyboard_focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
            .is_some_and(|focused| focused.id() == surface_id);
        crate::pointer::on_target_unavailable(self, surface.wl_surface());
        let targets = self
            .space
            .outputs()
            .filter(|output| {
                layer_map_for_output(output)
                    .layers()
                    .any(|l| l.wl_surface() == surface.wl_surface())
            })
            .cloned()
            .collect::<Vec<_>>();
        for output in targets {
            let before = usable_area(&output);
            {
                let mut map = layer_map_for_output(&output);
                let found = map
                    .layers()
                    .find(|l| l.wl_surface() == surface.wl_surface())
                    .cloned();
                if let Some(layer) = found {
                    map.unmap_layer(&layer);
                }
            }
            sync_usable_change(self, &output, before);
        }
        if was_keyboard_focus {
            // Launchers (wofi/fuzzel) own keyboard focus while their exclusive
            // layer is open; return focus to the active window (or the next
            // exclusive layer) when it disappears.
            let next_window = self
                .active_window
                .as_ref()
                .filter(|window| window.alive())
                .and_then(crate::windows::window_wl_surface);
            let next_layer = if next_window.is_some() {
                None
            } else {
                self.space.outputs().find_map(|output| {
                    let map = layer_map_for_output(output);
                    [Layer::Overlay, Layer::Top].into_iter().find_map(|layer| {
                        map.layers_on(layer)
                            .rev()
                            .find(|candidate| {
                                candidate.alive()
                                    && matches!(
                                        candidate.cached_state().keyboard_interactivity,
                                        KeyboardInteractivity::Exclusive
                                    )
                            })
                            .map(|candidate| candidate.wl_surface().clone())
                    })
                })
            };
            crate::set_keyboard_focus(self, next_window.or(next_layer));
        }
        self.redraw_dirty = true;
    }

    fn ack_configure(&mut self, surface: WlSurface, _configure: LayerSurfaceConfigure) {
        if !surface.alive() {
            return;
        }
        // 面が載っている出力だけをarrangeする (マルチ出力で先頭出力を誤操作しない)。
        if let Some(output) = output_for_surface(self, &surface) {
            let before = usable_area(&output);
            layer_map_for_output(&output).arrange();
            sync_usable_change(self, &output, before);
        }
        self.redraw_dirty = true;
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        // positioner由来のgeometryは xdg_surface.get_popup 時に設定済み。
        if let Err(e) = popup.send_configure() {
            tracing::warn!("layer-shell popup configure failed: {e:?}");
            return;
        }
        if let Err(e) = self.protocols.popups.track_popup(PopupKind::Xdg(popup)) {
            tracing::warn!("layer-shell popup track failed: {e:?}");
        }
        self.redraw_dirty = true;
    }
}

/// 出力から排他ゾーン (exclusive_zone) を除いた利用可能領域 (論理座標)。
/// パネル/バーが占有した領域を通常窓の配置から除外するために使う。
pub fn usable_area(output: &Output) -> Rectangle<i32, Logical> {
    layer_map_for_output(output).non_exclusive_zone()
}

/// 出力のモード/scale変更後にレイヤー面を再配置し、排他ゾーンを再計算する。
pub fn arrange_output(output: &Output) {
    layer_map_for_output(output).arrange();
}

/// 排他ゾーン由来の usable area が変化していたら、通常窓の再レイアウトと
/// JS/HTTP スナップショット更新を要求する。Waybar 等のバーは起動直後に
/// exclusive_zone 付き surface を commit するため、ここで即時反映しないと
/// `Misty.output().usable` / `/api/outputs` が古いまま残る。
fn sync_usable_change(state: &mut MistyState, output: &Output, before: Rectangle<i32, Logical>) {
    if usable_area(output) == before {
        return;
    }
    state.layout_dirty = true;
    state.redraw_dirty = true;
    crate::layout::refresh_snapshot(state);
}

/// レイヤー面を載せている出力を返す。
fn output_for_surface(state: &MistyState, surface: &WlSurface) -> Option<Output> {
    state
        .space
        .outputs()
        .find(|o| {
            layer_map_for_output(o)
                .layers()
                .any(|l| l.wl_surface() == surface)
        })
        .cloned()
}

/// merged tree bboxからroot layerのarranged locationを取り出す。
///
/// Smithayの`LayerMap::layer_geometry`はroot+subsurfaceのmerged bboxに
/// arranged locationを加えた値 merged = bbox + location を返す。したがって
/// `merged.loc - bbox.loc`で、childの負offsetに影響されないroot位置を復元できる。
fn arranged_root_location(
    merged: Rectangle<i32, Logical>,
    relative_bbox: Rectangle<i32, Logical>,
) -> Point<i32, Logical> {
    merged.loc - relative_bbox.loc
}

/// root layerのarranged location (output-local)を取得する。
fn layer_root_location(map: &LayerMap, layer: &LayerSurface) -> Option<Point<i32, Logical>> {
    let merged = map.layer_geometry(layer)?;
    let relative_bbox = layer.bbox();
    Some(arranged_root_location(merged, relative_bbox))
}

/// layer root/popup tree内のtarget surfaceをroot-relative位置で返す。
fn layer_surface_relative_location(
    layer: &LayerSurface,
    target: &WlSurface,
) -> Option<Point<i32, Logical>> {
    let root = layer.wl_surface();
    if let Some(location) = crate::pointer::surface_tree_location(root, target, Point::from((0, 0)))
    {
        return Some(location);
    }

    for (popup, popup_location) in PopupManager::popups_for_surface(root) {
        let base = popup_location - popup.geometry().loc;
        if let Some(location) =
            crate::pointer::surface_tree_location(popup.wl_surface(), target, base)
        {
            return Some(location);
        }
    }
    None
}

/// 出力origin・arranged root位置・tree内相対位置からglobal originを求める。
fn layer_surface_global_origin(
    output_origin: Point<f64, Logical>,
    root_location: Point<i32, Logical>,
    relative: Point<i32, Logical>,
) -> Point<f64, Logical> {
    output_origin + root_location.to_f64() + relative.to_f64()
}

/// レイヤー面surface treeのglobal originとlogical sizeを返す。
///
/// root layerだけでなくsubsurface/popupも、root-relative位置と各surfaceの
/// committed sizeから解決する。merged bboxをroot geometryとして誤用しない。
pub(crate) fn surface_geometry(
    state: &MistyState,
    surface: &WlSurface,
) -> Option<(Point<f64, Logical>, (i32, i32))> {
    for output in state.space.outputs() {
        let map = layer_map_for_output(output);
        let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::ALL) else {
            continue;
        };
        let Some(root_location) = layer_root_location(&map, layer) else {
            continue;
        };
        let Some(relative) = layer_surface_relative_location(layer, surface) else {
            continue;
        };
        let Some(size) = crate::pointer::committed_surface_size(surface) else {
            continue;
        };
        let origin = layer_surface_global_origin(
            crate::outputs::origin(state, output),
            root_location,
            relative,
        );
        return Some((origin, size));
    }
    None
}

/// レイヤー面のコミット後に配置を更新する。`arrange` はサイズ変化時に
/// configure を自動送信する (初期configure送信後)。
pub fn on_commit(state: &mut MistyState, surface: &WlSurface) {
    let Some(output) = output_for_surface(state, surface) else {
        return;
    };
    state.redraw_dirty = true;
    let before = usable_area(&output);
    let (exclusive_keyboard, can_receive_focus) = {
        let mut map = layer_map_for_output(&output);
        map.arrange();
        // 初期configureはspecに従いinitial commitへの応答として送る。
        // arrange後も未送信 (initial_configure_sent == false) ならここで送信され、
        // 2回目以降は保留変更がある場合だけ送信される。
        if let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL) {
            layer.layer_surface().send_pending_configure();
            (
                matches!(
                    layer.cached_state().keyboard_interactivity,
                    KeyboardInteractivity::Exclusive
                ),
                layer.can_receive_keyboard_focus(),
            )
        } else {
            (false, false)
        }
    };
    let focused = state
        .seat
        .get_keyboard()
        .and_then(|keyboard| keyboard.current_focus())
        .map(|focused| focused.id());
    if exclusive_keyboard
        && can_receive_focus
        && crate::pointer::committed_surface_size(surface).is_some()
    {
        // wlr-layer-shell keyboard_interactivity=exclusive (wofi/fuzzel 等) is
        // expected to receive keys as soon as the surface is mapped, without a
        // pointer click. Cached state can change after the initial commit, so
        // re-evaluate on each commit.
        if focused != Some(surface.id()) {
            crate::set_keyboard_focus(state, Some(surface.clone()));
        }
    } else if !can_receive_focus && focused == Some(surface.id()) {
        // A persistent panel/overlay can switch keyboard_interactivity to none
        // without being destroyed. Release focus so the active window (or the
        // next exclusive layer) regains the keyboard.
        crate::set_keyboard_focus(state, next_focus_after_layer_release(state, surface));
    }
    sync_usable_change(state, &output, before);
}

/// A layer surface stopped accepting keyboard focus or was destroyed.
/// Prefer the active window, otherwise the topmost remaining exclusive layer.
fn next_focus_after_layer_release(state: &MistyState, released: &WlSurface) -> Option<WlSurface> {
    let next_window = state
        .active_window
        .as_ref()
        .filter(|window| window.alive())
        .and_then(crate::windows::window_wl_surface);
    if next_window.is_some() {
        return next_window;
    }
    state.space.outputs().find_map(|output| {
        let map = layer_map_for_output(output);
        [Layer::Overlay, Layer::Top].into_iter().find_map(|layer| {
            map.layers_on(layer)
                .rev()
                .find(|candidate| {
                    candidate.alive()
                        && candidate.wl_surface().id() != released.id()
                        && matches!(
                            candidate.cached_state().keyboard_interactivity,
                            KeyboardInteractivity::Exclusive
                        )
                })
                .map(|candidate| candidate.wl_surface().clone())
        })
    })
}

/// 指定レイヤーの描画要素を出力座標で返す。
pub fn render_layers(
    output: &Output,
    renderer: &mut GlesRenderer,
    scale: Scale<f64>,
    layers: &[Layer],
) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
    let mut out = Vec::new();
    let map = layer_map_for_output(output);
    for layer in layers {
        for surface in map.layers_on(*layer) {
            if !surface.alive() {
                continue;
            }
            let Some(root_location) = layer_root_location(&map, surface) else {
                continue;
            };
            let location = root_location.to_physical_precise_round(scale);
            // root surface treeを先に描き、そのsurfaceに属するpopup treeを
            // 前面へ置く。各tree内部はbottom-to-topへ正規化する。
            out.extend(crate::surface_tree::render_elements_bottom_to_top::<
                _,
                WaylandSurfaceRenderElement<GlesRenderer>,
            >(
                renderer, surface.wl_surface(), location, scale, 1.0
            ));
            // ポップアップ (メニュー等) はレイヤー面より前面に描く
            // PopupManagerはtop-firstの順序で返す。popup間の既存z-orderを
            // 保ったままbottom-to-topへ並べる。
            let mut popups =
                PopupManager::popups_for_surface(surface.wl_surface()).collect::<Vec<_>>();
            popups.reverse();
            for (popup, popup_location) in popups {
                let offset =
                    (popup_location - popup.geometry().loc).to_physical_precise_round(scale);
                out.extend(crate::surface_tree::render_elements_bottom_to_top::<
                    _,
                    WaylandSurfaceRenderElement<GlesRenderer>,
                >(
                    renderer,
                    popup.wl_surface(),
                    location + offset,
                    scale,
                    1.0,
                ));
            }
        }
    }
    out
}

/// 出力ローカル座標とレイヤーローカル座標からヒットテスト座標を作る。
///
/// `layer_origin` は LayerMap 内の出力ローカル原点、`global` は画面全体の
/// 論理座標。返り値は出力ローカル座標。
fn hit_test_position(
    global: Point<f64, Logical>,
    output_origin: Point<f64, Logical>,
    layer_origin: Point<f64, Logical>,
) -> Point<f64, Logical> {
    crate::outputs::local_point(global, output_origin) - layer_origin
}

/// 指定レイヤー群のうちカーソル下にある面 (前面優先) を返す。
/// 戻り値は (実際の入力面, そのグローバル原点, レイヤー面ハンドル)。
pub fn target_under(
    state: &MistyState,
    output: &Output,
    pos: Point<f64, Logical>,
    layers: &[Layer],
) -> Option<(WlSurface, Point<f64, Logical>, LayerSurface)> {
    let output_origin = crate::outputs::origin(state, output);
    let map = layer_map_for_output(output);
    for layer in layers {
        for surface in map.layers_on(*layer).rev() {
            let Some(root_location) = layer_root_location(&map, surface) else {
                continue;
            };
            let local = hit_test_position(pos, output_origin, root_location.to_f64());
            if let Some((wl_surface, offset)) = surface.surface_under(local, WindowSurfaceType::ALL)
            {
                let global_origin = output_origin + (root_location + offset).to_f64();
                return Some((wl_surface, global_origin, surface.clone()));
            }
        }
    }
    None
}

/// frame callbackを予約するレイヤー面のroot surface一覧。
#[cfg(feature = "drm")]
pub fn frame_surfaces(output: &Output) -> Vec<WlSurface> {
    layer_map_for_output(output)
        .layers()
        .filter(|surface| surface.alive())
        .map(|surface| surface.wl_surface().clone())
        .collect()
}

/// レイヤー面へframeコールバックを送る。
pub fn send_frames<T: Into<Duration>>(output: &Output, time: T) {
    let time = time.into();
    let map = layer_map_for_output(output);
    for surface in map.layers() {
        if !surface.alive() {
            continue;
        }
        surface.send_frame(output, time, None, |_, _| Some(output.clone()));
    }
}

/// 現在の全出力に載っているレイヤー面の数。
pub fn count(state: &MistyState) -> usize {
    state
        .space
        .outputs()
        .map(|o| layer_map_for_output(o).layers().count())
        .sum()
}

/// anchorをAPIのbooleanへ変換する。
fn anchor_json(anchor: Anchor) -> serde_json::Value {
    serde_json::json!({
        "top": anchor.contains(Anchor::TOP),
        "bottom": anchor.contains(Anchor::BOTTOM),
        "left": anchor.contains(Anchor::LEFT),
        "right": anchor.contains(Anchor::RIGHT),
    })
}

/// `/api/layers` 用のレイヤー面一覧 (全出力)。
pub fn status_json(state: &MistyState) -> String {
    let mut layers = Vec::new();
    for output in state.space.outputs() {
        let map = layer_map_for_output(output);
        for surface in map.layers() {
            let Some(location) = layer_root_location(&map, surface) else {
                continue;
            };
            let Some(size) = crate::pointer::committed_surface_size(surface.wl_surface()) else {
                continue;
            };
            let cached = surface.cached_state();
            let anchor = cached.anchor;
            let margin = cached.margin;
            layers.push(serde_json::json!({
                "output": output.name(),
                "namespace": surface.namespace(),
                "layer": format!("{:?}", surface.layer()).to_lowercase(),
                "x": location.x,
                "y": location.y,
                "w": size.0,
                "h": size.1,
                // -1 は「面のサイズを使用」の意味
                "exclusive_zone": i32::from(cached.exclusive_zone),
                "anchor": anchor_json(anchor),
                "margin": {
                    "top": margin.top,
                    "right": margin.right,
                    "bottom": margin.bottom,
                    "left": margin.left,
                },
                "keyboard": format!("{:?}", cached.keyboard_interactivity).to_lowercase(),
            }));
        }
    }
    serde_json::to_string(&layers).unwrap_or_else(|_| "[]".into())
}

#[cfg(test)]
mod tests {
    use super::{
        anchor_json, arranged_root_location, hit_test_position, layer_surface_global_origin,
    };
    use smithay::{
        utils::{Logical, Point, Rectangle},
        wayland::shell::wlr_layer::Anchor,
    };

    fn p(x: f64, y: f64) -> Point<f64, Logical> {
        Point::from((x, y))
    }

    #[test]
    fn anchor_flags_are_exposed_individually() {
        let json = anchor_json(Anchor::TOP | Anchor::LEFT);
        assert_eq!(json["top"], true);
        assert_eq!(json["left"], true);
        assert_eq!(json["bottom"], false);
        assert_eq!(json["right"], false);
    }

    #[test]
    fn layer_hit_test_converts_global_to_output_local() {
        let hit = hit_test_position(p(2000.0, 300.0), p(1920.0, 0.0), p(10.0, 20.0));
        assert_eq!(hit, p(70.0, 280.0));
    }

    #[test]
    fn layer_surface_origin_includes_output_root_and_negative_child_offset() {
        let origin = layer_surface_global_origin(
            p(1920.0, 100.0),
            Point::<i32, Logical>::from((30, 40)),
            Point::<i32, Logical>::from((-10, -5)),
        );
        assert_eq!(origin, p(1940.0, 135.0));
    }

    #[test]
    fn merged_layer_bbox_does_not_move_the_root_origin() {
        // root 100x100 at (0,0), child 40x40 at (-20,-20):
        // merged bbox = (-20,-20,140,140), relative bboxも同値。
        let merged = Rectangle::new(
            Point::<i32, Logical>::from((-20, -20)),
            (140_i32, 140_i32).into(),
        );
        let relative = Rectangle::new(
            Point::<i32, Logical>::from((-20, -20)),
            (140_i32, 140_i32).into(),
        );
        assert_eq!(
            arranged_root_location(merged, relative),
            Point::<i32, Logical>::from((0, 0))
        );
    }
}
