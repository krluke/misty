//! Wayland surface treeの描画順をMistyの描画規約へ正規化する。
//!
//! Smithay 0.7の`render_elements_from_surface_tree`はtop-to-bottom順で
//! 要素を返す。Mistyは要素列を先に描いて後続要素を前面に置くため、各
//! surface treeを独立したgroupとしてbottom-to-topへ変換する必要がある。

use smithay::{
    backend::renderer::{
        element::{
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            Kind,
        },
        ImportAll, Renderer,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Physical, Point, Scale},
};

/// front-to-backの要素列をbottom-to-topのgroupへ変換する。
///
/// Smithayのsurface tree、およびwindow/layer popupを含む完全なgroupは
/// front-to-back/top-firstで返す。Mistyは要素列を先に描いて後続要素を前面に
/// 置くため、group境界で一度だけ反転する。
pub(crate) fn bottom_to_top<T>(mut front_to_back: Vec<T>) -> Vec<T> {
    front_to_back.reverse();
    front_to_back
}

/// surface treeをMistyのbottom-to-top描画順で返す。
///
/// reverseするのはsurface treeのgroup内だけ。呼び出し側が連結するwindow間、
/// layer間、popup間の既存z-orderは維持する。
pub(crate) fn render_elements_bottom_to_top<R, E>(
    renderer: &mut R,
    surface: &WlSurface,
    location: impl Into<Point<i32, Physical>>,
    scale: impl Into<Scale<f64>>,
    alpha: f32,
) -> Vec<E>
where
    R: Renderer + ImportAll,
    R::TextureId: Clone + 'static,
    E: From<WaylandSurfaceRenderElement<R>>,
{
    bottom_to_top(render_elements_from_surface_tree::<R, E>(
        renderer,
        surface,
        location,
        scale,
        alpha,
        Kind::Unspecified,
    ))
}

#[cfg(test)]
mod tests {
    use super::bottom_to_top;

    #[test]
    fn reverses_a_complete_window_group_once() {
        // SmithayのWindow group: child popup, parent popup, rootの順に
        // front-to-back。各tree内部も同じfront-to-back順。
        let smithay_group = vec![
            "child-popup-top",
            "child-popup-bottom",
            "parent-popup-top",
            "parent-popup-bottom",
            "root-top",
            "root-bottom",
        ];
        assert_eq!(
            bottom_to_top(smithay_group),
            [
                "root-bottom",
                "root-top",
                "parent-popup-bottom",
                "parent-popup-top",
                "child-popup-bottom",
                "child-popup-top",
            ]
        );
    }

    #[test]
    fn reverses_x11_surface_tree_group() {
        // X11 fallbackもroot/subsurfaceを同じsurface tree groupとして返す。
        let x11_group = vec!["x11-child-top", "x11-root-bottom"];
        assert_eq!(
            bottom_to_top(x11_group),
            ["x11-root-bottom", "x11-child-top"]
        );
    }

    #[test]
    fn reverses_only_within_a_surface_tree_group() {
        let groups = [
            vec!["first-top", "first-middle", "first-bottom"],
            vec!["second-top", "second-bottom"],
        ];
        let flattened = groups
            .into_iter()
            .flat_map(bottom_to_top)
            .collect::<Vec<_>>();
        assert_eq!(
            flattened,
            [
                "first-bottom",
                "first-middle",
                "first-top",
                "second-bottom",
                "second-top",
            ]
        );
    }
}
