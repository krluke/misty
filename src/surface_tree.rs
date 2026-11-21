//! Wayland surface treeの描画順をNexusの描画規約へ正規化する。
//!
//! Smithay 0.7の`render_elements_from_surface_tree`はtop-to-bottom順で
//! 要素を返す。Nexusは要素列を先に描いて後続要素を前面に置くため、各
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

/// top-firstのsurface tree要素をbottom-to-topのgroupへ変換する。
fn bottom_to_top<T>(mut top_first: Vec<T>) -> Vec<T> {
    top_first.reverse();
    top_first
}

/// surface treeをNexusのbottom-to-top描画順で返す。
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
