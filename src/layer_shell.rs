//! wlr-layer-shell-unstable-v1 (パネル/バー/壁紙/ロック画面)。
//!
//! レイヤー面は通常の xdg 窓とは別の `LayerMap` で管理する。描画順は
//! Background → Bottom → (通常窓) → Top → Overlay。入力を優先する面も同じ順で、
//! 前面のレイヤーがヒットした場合は背後の窓へ流さない。
//! 排他ゾーン (`exclusive_zone`) は Smithay の `LayerMap::arrange` が扱う。

use std::time::Duration;

use smithay::{
    backend::renderer::{
        element::{
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            Kind,
        },
        gles::GlesRenderer,
    },
    desktop::{layer_map_for_output, LayerSurface, PopupKind, PopupManager, WindowSurfaceType},
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    utils::{IsAlive, Logical, Point, Rectangle, Scale},
    wayland::shell::{
        wlr_layer::{
            Anchor, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceConfigure,
            WlrLayerShellHandler, WlrLayerShellState,
        },
        xdg::PopupSurface,
    },
};

use crate::NexusState;

impl WlrLayerShellHandler for NexusState {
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
        // 初期configureは必ず送る。送らないとクライアントはsurfaceをmapしない。
        layer.layer_surface().with_pending_state(|state| {
            if state.size.is_none() {
                state.size = Some((1, 1).into());
            }
        });
        layer.layer_surface().send_configure();
        self.redraw_dirty = true;
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        for output in self.space.outputs().cloned().collect::<Vec<_>>() {
            let mut map = layer_map_for_output(&output);
            let found = map
                .layers()
                .find(|l| l.wl_surface() == surface.wl_surface())
                .cloned();
            if let Some(layer) = found {
                map.unmap_layer(&layer);
            }
        }
        self.redraw_dirty = true;
    }

    fn ack_configure(&mut self, surface: WlSurface, _configure: LayerSurfaceConfigure) {
        if !surface.alive() {
            return;
        }
        // 面が載っている出力だけをarrangeする (マルチ出力で先頭出力を誤操作しない)。
        if let Some(output) = output_for_surface(self, &surface) {
            layer_map_for_output(&output).arrange();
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

/// レイヤー面を載せている出力を返す。
fn output_for_surface(state: &NexusState, surface: &WlSurface) -> Option<Output> {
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

/// レイヤー面のコミット後に配置を更新する。`arrange` はサイズ変化時に
/// configure を自動送信する (初期configure送信後)。
pub fn on_commit(state: &mut NexusState, surface: &WlSurface) {
    let Some(output) = output_for_surface(state, surface) else {
        return;
    };
    state.redraw_dirty = true;
    layer_map_for_output(&output).arrange();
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
            let Some(geo) = map.layer_geometry(surface) else {
                continue;
            };
            let location = geo.loc.to_physical_precise_round(scale);
            // ポップアップ (メニュー等) はレイヤー面より前面に描く
            for (popup, popup_location) in PopupManager::popups_for_surface(surface.wl_surface()) {
                let offset =
                    (popup_location - popup.geometry().loc).to_physical_precise_round(scale);
                out.extend(render_elements_from_surface_tree::<
                    _,
                    WaylandSurfaceRenderElement<GlesRenderer>,
                >(
                    renderer,
                    popup.wl_surface(),
                    location + offset,
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
            out.extend(render_elements_from_surface_tree::<
                _,
                WaylandSurfaceRenderElement<GlesRenderer>,
            >(
                renderer,
                surface.wl_surface(),
                location,
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }
    }
    out
}

/// 指定レイヤー群のうちカーソル下にある面 (前面優先) を返す。
/// 戻り値は (実際の入力面, そのグローバル原点, レイヤー面ハンドル)。
pub fn target_under(
    output: &Output,
    pos: Point<f64, Logical>,
    layers: &[Layer],
) -> Option<(WlSurface, Point<f64, Logical>, LayerSurface)> {
    let map = layer_map_for_output(output);
    for layer in layers {
        for surface in map.layers_on(*layer).rev() {
            let Some(geo) = map.layer_geometry(surface) else {
                continue;
            };
            if let Some((wl_surface, offset)) =
                surface.surface_under(pos - geo.loc.to_f64(), WindowSurfaceType::ALL)
            {
                return Some((wl_surface, (geo.loc + offset).to_f64(), surface.clone()));
            }
        }
    }
    None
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
pub fn count(state: &NexusState) -> usize {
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
pub fn status_json(state: &NexusState) -> String {
    let mut layers = Vec::new();
    for output in state.space.outputs() {
        let map = layer_map_for_output(output);
        for surface in map.layers() {
            let Some(geo) = map.layer_geometry(surface) else {
                continue;
            };
            let cached = surface.cached_state();
            let anchor = cached.anchor;
            let margin = cached.margin;
            layers.push(serde_json::json!({
                "output": output.name(),
                "namespace": surface.namespace(),
                "layer": format!("{:?}", surface.layer()).to_lowercase(),
                "x": geo.loc.x,
                "y": geo.loc.y,
                "w": geo.size.w,
                "h": geo.size.h,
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
    use super::anchor_json;
    use smithay::wayland::shell::wlr_layer::Anchor;

    #[test]
    fn anchor_flags_are_exposed_individually() {
        let json = anchor_json(Anchor::TOP | Anchor::LEFT);
        assert_eq!(json["top"], true);
        assert_eq!(json["left"], true);
        assert_eq!(json["bottom"], false);
        assert_eq!(json["right"], false);
    }
}
