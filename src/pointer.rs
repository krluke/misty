//! ポインタのヒットテスト/フォーカス/ズーム座標変換。
//!
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;

use smithay::{
    backend::renderer::{buffer_dimensions, utils::RendererSurfaceStateUserData},
    desktop::WindowSurfaceType,
    wayland::{compositor, viewporter::ViewportCachedState},
};

pub(crate) enum PointerFocus {
    Window(Window),
    Layer(smithay::desktop::LayerSurface),
    /// session-lockの出力専用surface。
    Lock(session_lock::MistyLockSurface),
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
    /// global logical deltaからsurface-local deltaへの係数。
    pub(crate) scale: (f64, f64),
}

impl PointerTarget {
    pub(crate) fn window(&self) -> Option<&Window> {
        match &self.focus {
            PointerFocus::Window(window) => Some(window),
            PointerFocus::Layer(_) | PointerFocus::Lock(_) => None,
        }
    }
}

/// pointer constraintの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConstraintKind {
    Locked,
    Confined,
}

/// constraint requestの現在状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConstraintPhase {
    /// focus/region条件成立待ち。
    Pending,
    /// clientへlocked/confined eventを送り、拘束中。
    Active,
    /// persistent constraintが一度deactivateされた状態。再focusでreactivate可能。
    Inactive,
    /// oneshot constraintがdeactivate済み。reactivateしない。
    Defunct,
}

/// constraint面ごとの座標変換。
///
/// `origin` はunderlying surfaceのglobal logical原点、`display_origin` は
/// 表示矩形のglobal logical原点、`size` はsurface-local logical寸法、
/// `scale` はglobal display座標からsurface-local座標への係数。
///
/// XDG window geometryにはsurface-local originへのオフセットがある。
/// そのオフセットは光学ズームのscale対象ではなく、surface-local座標へ
/// 戻してから加える必要がある。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ConstraintGeometry {
    origin: Point<f64, Logical>,
    display_origin: Point<f64, Logical>,
    /// underlying surfaceのlogical size。
    size: (f64, f64),
    /// compositor上の表示logical size。
    display_size: (f64, f64),
    /// global display座標からsurface-local座標への係数。
    scale: (f64, f64),
}

impl ConstraintGeometry {
    pub(crate) fn origin(self) -> Point<f64, Logical> {
        self.origin
    }

    /// global display座標からsurface-local座標への係数。
    pub(crate) fn scale(self) -> (f64, f64) {
        self.scale
    }

    /// global display座標をunderlying surface-local座標へ変換する。
    pub(crate) fn global_to_local(self, pos: Point<f64, Logical>) -> Point<i32, Logical> {
        let local = self.global_to_local_f64(pos);
        Point::from((local.x.round() as i32, local.y.round() as i32))
    }

    /// global display座標をunderlying surface-local座標へ変換する (fractional保持)。
    pub(crate) fn global_to_local_f64(self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let surface_offset = self.display_origin - self.origin;
        Point::from((
            (pos.x - self.display_origin.x) * self.scale.0 + surface_offset.x,
            (pos.y - self.display_origin.y) * self.scale.1 + surface_offset.y,
        ))
    }

    /// Smithayへ渡すglobal compositor座標へ変換する。
    ///
    /// focus originとしてunderlying surface originを渡すため、
    /// `location - origin` がsurface-local座標になる。
    pub(crate) fn smithay_location(self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        self.display_origin
            + Point::from((
                (pos.x - self.display_origin.x) * self.scale.0,
                (pos.y - self.display_origin.y) * self.scale.1,
            ))
    }

    /// rendererがunderlying surfaceを描画するglobal origin。
    ///
    /// XDG window geometryのlocal originがdisplay originへ対応するよう、
    /// geometry offsetはrenderer側の縮小係数で補正する。
    pub(crate) fn render_origin(self) -> Point<f64, Logical> {
        let render_scale = self.render_scale();
        let geometry_offset = self.display_origin - self.origin;
        Point::from((
            self.display_origin.x - geometry_offset.x * render_scale.0,
            self.display_origin.y - geometry_offset.y * render_scale.1,
        ))
    }

    /// rendererのunderlying surface→display logical座標への係数。
    pub(crate) fn render_scale(self) -> (f64, f64) {
        (
            if self.size.0 > 0.0 {
                self.display_size.0 / self.size.0
            } else {
                1.0
            },
            if self.size.1 > 0.0 {
                self.display_size.1 / self.size.1
            } else {
                1.0
            },
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct ConstraintEntry {
    kind: ConstraintKind,
    phase: ConstraintPhase,
    geometry: Option<ConstraintGeometry>,
}

/// surfaceごとのpointer constraint状態を追跡する。
#[derive(Debug, Default)]
pub(crate) struct ConstraintTracker {
    entries: HashMap<WlSurface, ConstraintEntry>,
}

impl ConstraintTracker {
    pub(crate) fn insert(&mut self, surface: WlSurface, kind: ConstraintKind) {
        self.entries.insert(
            surface,
            ConstraintEntry {
                kind,
                phase: ConstraintPhase::Pending,
                geometry: None,
            },
        );
    }

    pub(crate) fn phase(&self, surface: &WlSurface) -> Option<ConstraintPhase> {
        self.entries.get(surface).map(|entry| entry.phase)
    }

    pub(crate) fn kind(&self, surface: &WlSurface) -> Option<ConstraintKind> {
        self.entries.get(surface).map(|entry| entry.kind)
    }

    pub(crate) fn set_phase(&mut self, surface: &WlSurface, phase: ConstraintPhase) {
        if let Some(entry) = self.entries.get_mut(surface) {
            entry.phase = phase;
        }
    }

    pub(crate) fn set_geometry(&mut self, surface: &WlSurface, geometry: ConstraintGeometry) {
        if let Some(entry) = self.entries.get_mut(surface) {
            entry.geometry = Some(geometry);
        }
    }

    pub(crate) fn geometry(&self, surface: &WlSurface) -> Option<ConstraintGeometry> {
        self.entries.get(surface).and_then(|entry| entry.geometry)
    }

    pub(crate) fn remove(&mut self, surface: &WlSurface) {
        self.entries.remove(surface);
    }

    pub(crate) fn surfaces(&self) -> Vec<WlSurface> {
        self.entries.keys().cloned().collect()
    }

    fn pending_for(&self, surface: &WlSurface) -> Option<ConstraintKind> {
        self.entries.get(surface).and_then(|entry| {
            (entry.phase == ConstraintPhase::Pending || entry.phase == ConstraintPhase::Inactive)
                .then_some(entry.kind)
        })
    }
}

/// constraint motionの純粋な判断結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConstraintMotionDecision {
    /// 通常のabsolute/relative motionを処理する。
    Forward,
    /// absolute位置は保持し、relative motionだけ維持する。
    RelativeOnly,
}

/// kind/入力種別/領域内判定からmotion政策を決める。
///
/// locked中は入力元のabsolute/relativeの別にかかわらず、
/// `wl_pointer.motion`だけを止め、`zwp_relative_pointer_v1.relative_motion`
/// は維持する。absolute入力から算出したdeltaもrelative eventとして残す。
/// confinedでも領域外でabsolute位置を保持する一方、clipping前のunclipped
/// relative motionはdropしない。
pub(crate) fn constraint_motion_decision(
    kind: ConstraintKind,
    _absolute: bool,
    inside_region: bool,
) -> ConstraintMotionDecision {
    match kind {
        ConstraintKind::Locked => ConstraintMotionDecision::RelativeOnly,
        ConstraintKind::Confined if !inside_region => ConstraintMotionDecision::RelativeOnly,
        ConstraintKind::Confined => ConstraintMotionDecision::Forward,
    }
}

/// focus Surface・surface内・constraint region内というactivation条件。
fn constraint_activation_allowed(focused: bool, in_surface: bool, in_region: bool) -> bool {
    focused && in_surface && in_region
}

/// カーソル位置の入力対象を返す。
/// レイヤー面は Overlay → Top → 通常窓 → Bottom → Background の順に優先する。
pub(crate) fn pointer_target(
    state: &MistyState,
    pos: Point<f64, Logical>,
) -> Option<PointerTarget> {
    // lock中は通常window/layerへ一切focusしない。lock surfaceだけが入力対象。
    if state.session_lock.active() {
        let output = crate::outputs::at(state, pos).or_else(|| active_output(state))?;
        let surface = session_lock::surface_for_output(state, &output)?.clone();
        let wl_surface = surface.wl_surface().clone();
        let origin = crate::outputs::origin(state, &output);
        return Some(PointerTarget {
            focus: PointerFocus::Lock(surface),
            surface: wl_surface,
            origin,
            location: pos,
            scale: (1.0, 1.0),
        });
    }

    // ポインタ直下の出力を優先することで、マルチモニタでも正しいバー/背景を拾う。
    let output = crate::outputs::at(state, pos).or_else(|| active_output(state));
    if let Some(output) = output.as_ref() {
        if let Some((surface, origin, layer)) =
            layer_shell::target_under(state, output, pos, &[WlrLayer::Overlay, WlrLayer::Top])
        {
            return Some(PointerTarget {
                focus: PointerFocus::Layer(layer),
                surface,
                origin,
                location: pos,
                scale: (1.0, 1.0),
            });
        }
    }
    if let Some(target) = window_target(state, pos) {
        return Some(target);
    }
    let output = output?;
    layer_shell::target_under(
        state,
        &output,
        pos,
        &[WlrLayer::Bottom, WlrLayer::Background],
    )
    .map(|(surface, origin, layer)| PointerTarget {
        focus: PointerFocus::Layer(layer),
        surface,
        origin,
        location: pos,
        scale: (1.0, 1.0),
    })
}

/// XDG window geometryのlocal offsetを補正したunderlying surface origin。
///
/// SmithayのSpaceはwindow geometryの位置をmap locationへ置くが、underlying
/// `wl_surface`は `xdg_surface.set_window_geometry` のlocだけ左上へずれる。
/// client surface-local座標へ変換するにはこの補正が必要。
#[cfg(test)]
fn window_surface_origin(
    map_location: Point<i32, Logical>,
    window_geometry: Rectangle<i32, Logical>,
) -> Point<f64, Logical> {
    map_location.to_f64() - window_geometry.loc.to_f64()
}

/// XDG window geometry originをunderlying wl_surface-local座標へ戻す。
///
/// input regionはwindow geometryではなくunderlying surfaceの座標系で判定する。
#[cfg(test)]
fn window_surface_local_point(
    scaled: Point<f64, Logical>,
    window_geometry: Rectangle<i32, Logical>,
) -> Point<f64, Logical> {
    scaled + window_geometry.loc.to_f64()
}

/// 現在のSpace位置と表示サイズから通常窓の座標変換を作る。
fn window_geometry_for_current_display(
    state: &MistyState,
    win: &Window,
    surface: &WlSurface,
) -> Option<ConstraintGeometry> {
    let display_origin = state.space.element_location(win)?.to_f64();
    let surface_size = committed_surface_size(surface)?;
    let display_size = state
        .windows
        .window_display
        .get(surface)
        .copied()
        .or_else(|| state.windows.window_sizes.get(surface).copied())
        .unwrap_or(surface_size);
    window_geometry_for_display(
        state,
        win,
        surface,
        display_origin,
        (display_size.0 as f64, display_size.1 as f64),
    )
}

/// 通常窓を表示サイズへスケールすべきか (光学ズームまたはズームアニメーション中)。
///
/// 通常の configure で表示サイズと canvas が一致している場合は、クライアントが
/// CSD の影マージンや端末セル境界の都合で commit した surface/geometry サイズを
/// そのまま等倍描画する。surface 全体のサイズを基準に表示矩形へ引き伸ばすと、
/// CSD マージンの非対称さやクライアント側のサイズ丸めが縦横別の非一様スケールに
/// なって内容のアスペクト比が崩れる。
fn should_scale_window_to_display(
    canvas: Option<(i32, i32)>,
    target_display: Option<(i32, i32)>,
    display_size: (f64, f64),
) -> bool {
    let optical_zoom = matches!(
        (canvas, target_display),
        (Some(canvas), Some(target)) if canvas != target
    );
    let animating = target_display.is_some_and(|(w, h)| {
        (display_size.0 - w as f64).abs() > 0.5 || (display_size.1 - h as f64).abs() > 0.5
    });
    optical_zoom || animating
}

/// window geometry (CSD の影を除く内容矩形) と表示矩形から座標変換を作る。
fn constraint_geometry_for_window(
    window_geometry: Rectangle<i32, Logical>,
    surface_size: (i32, i32),
    display_origin: Point<f64, Logical>,
    display_size: (f64, f64),
    scale_to_display: bool,
) -> Option<ConstraintGeometry> {
    if display_size.0 <= 0.0 || display_size.1 <= 0.0 {
        return None;
    }
    let content_size = if window_geometry.size.w > 0 && window_geometry.size.h > 0 {
        (window_geometry.size.w as f64, window_geometry.size.h as f64)
    } else if surface_size.0 > 0 && surface_size.1 > 0 {
        (surface_size.0 as f64, surface_size.1 as f64)
    } else {
        return None;
    };
    let geometry_offset = window_geometry.loc.to_f64();
    let effective_display_size = if scale_to_display {
        display_size
    } else {
        content_size
    };
    Some(ConstraintGeometry {
        origin: display_origin - geometry_offset,
        display_origin,
        size: content_size,
        display_size: effective_display_size,
        scale: (
            content_size.0 / effective_display_size.0,
            content_size.1 / effective_display_size.1,
        ),
    })
}

/// 通常窓の座標変換を、任意のdisplay origin/sizeで構築する。
///
/// rendererのアニメーション中座標にも同じ式を使うため、publicSurfaceの
/// originとsizeだけを 引数化し、global/local変換を一箇所に集約する。
pub(crate) fn window_geometry_for_display(
    state: &MistyState,
    win: &Window,
    surface: &WlSurface,
    display_origin: Point<f64, Logical>,
    display_size: (f64, f64),
) -> Option<ConstraintGeometry> {
    let surface_size = committed_surface_size(surface)?;
    let resize_pending = state.windows.pending_canvas_resize.contains_key(surface);
    let scale_to_display = resize_pending
        || should_scale_window_to_display(
            state.windows.window_sizes.get(surface).copied(),
            state.windows.window_display.get(surface).copied(),
            display_size,
        );
    constraint_geometry_for_window(
        win.geometry(),
        surface_size,
        display_origin,
        display_size,
        scale_to_display,
    )
}

/// カーソル位置にある通常窓を返す。光学ズーム中は「表示矩形」で判定し、
/// XDG subsurface/popupまで含めた実際のleaf surfaceへfocusする。
///
/// Smithayの`surface_under`はinput regionとsurface treeの前後関係を判定すると
/// 同時に、root window座標系でのleaf originを返す。このoriginをrootの
/// geometryへ合成することで、motion・relative motion・constraintのすべてが
/// 同じsurface-local座標系を使う。
fn window_target(state: &MistyState, pos: Point<f64, Logical>) -> Option<PointerTarget> {
    for win in state.space.elements().rev() {
        let Some(root_surface) = window_wl_surface(win) else {
            continue;
        };
        if state.is_closing(win) {
            continue;
        }
        if let Some(id) = state.windows.window_ids.get(&root_surface).copied() {
            if state.windows.noninteractive_windows.contains(&id) {
                continue;
            }
            if let Some(clip) = state.windows.window_clips.get(&id) {
                if !clip.contains(pos.x, pos.y) {
                    continue;
                }
            }
        }
        let Some(root_geometry) = window_geometry_for_current_display(state, win, &root_surface)
        else {
            continue;
        };
        let relative = pos - root_geometry.display_origin;
        if relative.x < 0.0
            || relative.y < 0.0
            || relative.x >= root_geometry.display_size.0
            || relative.y >= root_geometry.display_size.1
        {
            continue;
        }

        let root_local = root_geometry.global_to_local_f64(pos);
        let Some((leaf, leaf_offset)) = win.surface_under(root_local, WindowSurfaceType::ALL)
        else {
            continue;
        };
        let Some(geometry) =
            leaf_geometry_for_window(root_geometry, &root_surface, &leaf, leaf_offset)
        else {
            continue;
        };
        return Some(PointerTarget {
            focus: PointerFocus::Window(win.clone()),
            surface: leaf,
            origin: geometry.origin(),
            location: geometry.smithay_location(pos),
            scale: geometry.scale(),
        });
    }
    None
}

/// XDG windowのroot/leaf surfaceからleaf-local geometryを作る。
fn leaf_geometry_for_window(
    root_geometry: ConstraintGeometry,
    root_surface: &WlSurface,
    leaf: &WlSurface,
    leaf_offset: Point<i32, Logical>,
) -> Option<ConstraintGeometry> {
    if leaf == root_surface {
        return Some(root_geometry);
    }
    let size = committed_surface_size(leaf)?;
    if size.0 <= 0 || size.1 <= 0 {
        return None;
    }
    let scale = root_geometry.scale();
    Some(ConstraintGeometry {
        origin: root_geometry.origin + leaf_offset.to_f64(),
        display_origin: root_geometry.display_origin,
        size: (size.0 as f64, size.1 as f64),
        display_size: (size.0 as f64 / scale.0, size.1 as f64 / scale.1),
        scale,
    })
}

/// underlying wl_surfaceのcommitted logical sizeを返す。
///
/// これはSmithayの`RendererSurfaceState::surface_size()` (= `SurfaceView.dst`) を
/// 基準とする。`surface_size` は `buffer / buffer_scale / client_scale` なので、
/// XWayland HiDPI (client_scale > 1) でも client space と compositor logical
/// space の不整合が生じず、レンダラーがすでに client_scale を適用済みの
/// SurfaceView.dst をそのまま表示サイズとして扱う。
///
/// 従来の実装は `buffer / buffer_scale` (client_scale 未適用) を返していたため、
/// client_scale=2 のとき `render_scale = display / surface_size = 1/2` となり、
/// `ScaledSurface` 経由で窓内容が左上へ半分×半分に縮小描画されていた。
///
/// pointer constraintのinput/constraint regionはsurface-local座標であり、
/// XDG window geometryではなく、buffer/viewportが定めるunderlying surfaceの
/// boundsで区切られなければならない。
pub(crate) fn committed_surface_size(surface: &WlSurface) -> Option<(i32, i32)> {
    with_states(surface, |states| {
        // viewporter の指定があれば、その論理サイズを優先する。
        let viewport_size = states
            .cached_state
            .get::<ViewportCachedState>()
            .current()
            .size();
        if let Some(size) = viewport_size {
            return Some((size.w, size.h));
        }

        // renderer が commit 後に構築した SurfaceView.dst (client_scale 適用済み)。
        // commit() は on_commit_buffer_handler の後に refresh_window_geometry を
        // 呼ぶため、通常はここで renderer state が得られる。
        if let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() {
            if let Ok(data) = data.lock() {
                if let Some(size) = data.surface_size() {
                    return Some((size.w, size.h));
                }
            }
        }

        // フォールバック: バッファ生サイズ / buffer_scale (client_scale 未適用)。
        // renderer state がまだ構築されていない surface などで使う。
        let mut attributes = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>();
        let scale = attributes.current().buffer_scale;
        let transform = attributes.current().buffer_transform.into();
        let buffer = match &attributes.current().buffer {
            Some(smithay::wayland::compositor::BufferAssignment::NewBuffer(buffer)) => {
                Some(buffer.clone())
            }
            _ => None,
        }
        .or_else(|| {
            states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|data| data.lock().ok())
                .and_then(|data| data.buffer().map(|buffer| (**buffer).clone()))
        })?;

        let size = buffer_dimensions(&buffer)?.to_logical(scale, transform);
        Some((size.w, size.h))
    })
}

/// surface tree内のtarget surfaceの(root-relative)位置を返す。
///
/// `base`はroot treeの基準位置。subsurfaceのWL_SURFACE.offsetとviewport
/// offsetはrendererのcommit済みSurfaceViewから読むため、hit test・描画・
/// constraintで同じ位置を使う。
pub(crate) fn surface_tree_location(
    root: &WlSurface,
    target: &WlSurface,
    base: Point<i32, Logical>,
) -> Option<Point<i32, Logical>> {
    let found = std::cell::RefCell::new(None);
    compositor::with_surface_tree_downward(
        root,
        base,
        |_, states, location: &Point<i32, Logical>| {
            let mapped = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|data| data.lock().ok())
                .and_then(|data| data.view());
            if let Some(view) = mapped {
                let mut next = *location;
                next += view.offset;
                compositor::TraversalAction::DoChildren(next)
            } else {
                compositor::TraversalAction::SkipChildren
            }
        },
        |surface, states, location: &Point<i32, Logical>| {
            let mapped = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|data| data.lock().ok())
                .and_then(|data| data.view());
            if let Some(view) = mapped {
                let mut location = *location;
                location += view.offset;
                if surface == target {
                    *found.borrow_mut() = Some(location);
                }
            }
        },
        |_, _, _| found.borrow().is_none(),
    );
    found.into_inner()
}

/// XDG window/popup tree内のtarget surfaceをroot-relative位置で返す。
fn window_surface_relative_location(
    win: &Window,
    target: &WlSurface,
) -> Option<Point<i32, Logical>> {
    let root = win.wl_surface()?;
    if let Some(location) = surface_tree_location(root.as_ref(), target, Point::from((0, 0))) {
        return Some(location);
    }

    let window_geometry = win.geometry();
    for (popup, popup_location) in PopupManager::popups_for_surface(root.as_ref()) {
        let base = window_geometry.loc + popup_location - popup.geometry().loc;
        if let Some(location) = surface_tree_location(popup.wl_surface(), target, base) {
            return Some(location);
        }
    }
    None
}

/// constraint対象面の現在geometryを返す。
fn constraint_geometry_for_surface(
    state: &MistyState,
    surface: &WlSurface,
) -> Option<ConstraintGeometry> {
    for win in state.space.elements().rev() {
        let Some(root_surface) = win.wl_surface() else {
            continue;
        };
        let Some(relative) = window_surface_relative_location(win, surface) else {
            continue;
        };
        let Some(root_geometry) = window_geometry_for_current_display(state, win, &root_surface)
        else {
            continue;
        };
        return leaf_geometry_for_window(root_geometry, &root_surface, surface, relative);
    }

    layer_shell::surface_geometry(state, surface).map(|(origin, size)| ConstraintGeometry {
        origin,
        display_origin: origin,
        size: (size.0 as f64, size.1 as f64),
        display_size: (size.0 as f64, size.1 as f64),
        scale: (1.0, 1.0),
    })
}

/// surfaceのcommitted input regionを取得する。
fn surface_input_region(
    surface: &WlSurface,
) -> Option<smithay::wayland::compositor::RegionAttributes> {
    with_states(surface, |states| {
        let mut guard = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>();
        guard.current().input_region.clone()
    })
}

/// constraintのcommitted regionを取得する。
fn constraint_region(
    state: &MistyState,
    surface: &WlSurface,
) -> Option<smithay::wayland::compositor::RegionAttributes> {
    let pointer = state.pointer.clone();
    with_pointer_constraint(surface, &pointer, |constraint| {
        constraint.and_then(|constraint| constraint.region().cloned())
    })
}

/// global位置がconstraintの有効領域 (surface bounds/input region/constraint region) 内に無いか。
pub(crate) fn constraint_position_allowed(
    state: &MistyState,
    surface: &WlSurface,
    geometry: ConstraintGeometry,
    pos: Point<f64, Logical>,
) -> bool {
    let local = geometry.global_to_local(pos);
    if local.x < 0
        || local.y < 0
        || local.x as f64 >= geometry.size.0
        || local.y as f64 >= geometry.size.1
    {
        return false;
    }

    if let Some(input_region) = surface_input_region(surface) {
        if !input_region.contains(local) {
            return false;
        }
    }

    if let Some(region) = constraint_region(state, surface) {
        if !region.contains(local) {
            return false;
        }
    }
    true
}

/// 指定surfaceと位置がconstraintのactivation条件を満たすか。
fn constraint_can_activate(
    state: &MistyState,
    surface: &WlSurface,
    pos: Point<f64, Logical>,
) -> bool {
    let focused = state
        .pointer
        .current_focus()
        .as_ref()
        .is_some_and(|focus| focus == surface);
    let Some(geometry) = constraint_geometry_for_surface(state, surface) else {
        return false;
    };
    let in_surface = {
        let local = geometry.global_to_local(pos);
        local.x >= 0
            && local.y >= 0
            && (local.x as f64) < geometry.size.0
            && (local.y as f64) < geometry.size.1
    };
    let in_region = constraint_position_allowed(state, surface, geometry, pos);
    constraint_activation_allowed(focused, in_surface, in_region)
}

/// 新規constraintを登録し、条件成立済みならactive化する。
pub(crate) fn register_constraint(
    state: &mut MistyState,
    surface: &WlSurface,
    kind: ConstraintKind,
) {
    state.pointer_constraints.insert(surface.clone(), kind);
    let pos = state.pointer_pos;
    activate_constraint_if_ready(state, surface, pos);
}

/// pending constraintを、focus/region条件成立時にactive化する。
pub(crate) fn activate_constraint_if_ready(
    state: &mut MistyState,
    surface: &WlSurface,
    pos: Point<f64, Logical>,
) {
    if state.pointer_constraints.pending_for(surface).is_none() {
        return;
    }
    if !constraint_can_activate(state, surface, pos) {
        return;
    }
    let Some(geometry) = constraint_geometry_for_surface(state, surface) else {
        return;
    };
    let pointer = state.pointer.clone();
    let activated = with_pointer_constraint(surface, &pointer, |constraint| match constraint {
        Some(constraint) if !constraint.is_active() => {
            constraint.activate();
            true
        }
        Some(_) => true,
        None => false,
    });
    if activated {
        state
            .pointer_constraints
            .set_phase(surface, ConstraintPhase::Active);
        state.pointer_constraints.set_geometry(surface, geometry);
        tracing::debug!("pointer constraint activated");
    }
}

/// constraintを明示的にdeactivateする。
///
/// one-shotはSmithay内部のentryも削除されるためDefunct、persistentはInactive
/// として残し、再focus時に再activationを試行する。
pub(crate) fn deactivate_constraint(state: &mut MistyState, surface: &WlSurface) {
    let pointer = state.pointer.clone();
    let deactivated = with_pointer_constraint(surface, &pointer, |constraint| match constraint {
        Some(constraint) if constraint.is_active() => {
            constraint.deactivate();
            true
        }
        Some(_) => false,
        None => false,
    });
    if deactivated {
        let persistent =
            with_pointer_constraint(surface, &pointer, |constraint| constraint.is_some());
        state.pointer_constraints.set_phase(
            surface,
            if persistent {
                ConstraintPhase::Inactive
            } else {
                ConstraintPhase::Defunct
            },
        );
        tracing::debug!("pointer constraint deactivated");
    }
}

/// Smithay内部状態とMisty trackerを同期する。
pub(crate) fn reconcile_constraints(state: &mut MistyState) {
    let focused = state.pointer.current_focus();
    for surface in state.pointer_constraints.surfaces() {
        let pointer = state.pointer.clone();
        let (exists, is_active) = with_pointer_constraint(&surface, &pointer, |constraint| {
            (
                constraint.is_some(),
                constraint.is_some_and(|constraint| constraint.is_active()),
            )
        });
        if !exists {
            state.pointer_constraints.remove(&surface);
            continue;
        }

        let phase = state.pointer_constraints.phase(&surface);
        if is_active {
            if phase != Some(ConstraintPhase::Active) {
                state
                    .pointer_constraints
                    .set_phase(&surface, ConstraintPhase::Active);
            }
            if focused.as_ref() != Some(&surface) || !surface.alive() {
                deactivate_constraint(state, &surface);
            }
        } else if phase == Some(ConstraintPhase::Active) {
            // focus leaveでSmithayが先にdeactivateしたケース。
            state
                .pointer_constraints
                .set_phase(&surface, ConstraintPhase::Inactive);
        }
    }
}

/// 現在activeなconstraintを返す。
///
/// active constraintの選択は候補hit targetではなく、`wl_pointer`の現在のfocus
/// 基準で行う。別surfaceへの移動提案で bypass できないようにするため。
pub(crate) fn active_constraint(
    state: &mut MistyState,
) -> Option<(WlSurface, ConstraintKind, ConstraintGeometry)> {
    reconcile_constraints(state);
    let surface = state.pointer.current_focus()?;
    if state.pointer_constraints.phase(&surface) != Some(ConstraintPhase::Active) {
        return None;
    }
    let kind = state.pointer_constraints.kind(&surface)?;
    let pointer = state.pointer.clone();
    let protocol_active = with_pointer_constraint(&surface, &pointer, |constraint| {
        constraint.is_some_and(|constraint| constraint.is_active())
    });
    if !protocol_active {
        state
            .pointer_constraints
            .set_phase(&surface, ConstraintPhase::Inactive);
        return None;
    }
    let geometry = constraint_geometry_for_surface(state, &surface)
        .or_else(|| state.pointer_constraints.geometry(&surface))?;
    state.pointer_constraints.set_geometry(&surface, geometry);
    Some((surface, kind, geometry))
}

/// focus解除後に解除対象grabへ戻す必要があるかを判定する。
///
/// active grabの開始surfaceが対象surfaceと一致する場合だけ解除する。
/// 別surface開始のgrabや開始focusなしのgrabは巻き込み解除しない。
fn should_unset_grab_after_focus_clear<T: PartialEq>(
    grab_start_focus: Option<&T>,
    target: &T,
) -> bool {
    grab_start_focus == Some(target)
}

/// constraint対象面が利用不能になった時のcleanup。
///
/// targetを消しただけで拘束を黙って残すことを防ぎ、pointer focusを終了して
/// Smithayのleave処理でconstraintをdeactivateする。
pub(crate) fn on_target_unavailable(state: &mut MistyState, surface: &WlSurface) {
    let focused = state.pointer.current_focus();
    if focused.as_ref() == Some(surface) {
        let now = state.clock.now().as_millis();
        let pointer = state.pointer.clone();
        // 先にfocusを解除する。Smithay 0.7の`unset_grab(restore_focus=true)`は
        // pending focusへmotionを戻すため、順序が逆だとconstraint active中の
        // surfaceへ`wl_pointer.motion`が誤送信される。motion(None)後は
        // pending focusもNoneなので、grab終了時のrestore motionもsurfaceへ
        // 戻らない。
        pointer.motion(
            state,
            None,
            &smithay::input::pointer::MotionEvent {
                location: state.pointer_pos,
                serial: SERIAL_COUNTER.next_serial(),
                time: now,
            },
        );
        // active grabの開始surfaceが対象surfaceと一致する場合だけ解除する。
        // 別surface開始のgrabをこのcleanupで巻き込み解除しない。
        let grab_start_focus = pointer
            .grab_start_data()
            .and_then(|data| data.focus)
            .map(|(focus, _)| focus);
        if should_unset_grab_after_focus_clear(grab_start_focus.as_ref(), surface) {
            pointer.unset_grab(state, SERIAL_COUNTER.next_serial(), now);
        }
        pointer.frame(state);
    } else {
        deactivate_constraint(state, surface);
    }
    reconcile_constraints(state);
}

/// surface破棄時にMisty側のtrackerを完全に削除する。
pub(crate) fn on_surface_destroyed(state: &mut MistyState, surface: &WlSurface) {
    on_target_unavailable(state, surface);
    state.pointer_constraints.remove(surface);
}

/// rendererがbuffer assignmentをconsumeする前のcommit処理。
///
/// null-bufferはここで検出し、対象surfaceのpointer focusとconstraintを
/// 解除する。geometryを使うactivation判定は、renderer stateとlayer配置の
/// 更新後へ遅延する。
pub(crate) fn on_commit_before_buffer(state: &mut MistyState, surface: &WlSurface) {
    let removed = with_states(surface, |states| {
        let mut guard = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>();
        matches!(
            guard.current().buffer,
            Some(smithay::wayland::compositor::BufferAssignment::Removed)
        )
    });
    if removed {
        on_target_unavailable(state, surface);
    }
}

/// commitしたsurfaceを所有するXDG windowのbboxを更新する。
///
/// `Window::on_commit()`はrenderer stateからwindow bboxを算出するため、
/// buffer import後・constraint再評価前に呼ぶ必要がある。subsurface commitも
/// rootまで辿ってowner windowを更新する。
pub(crate) fn refresh_window_geometry(state: &mut MistyState, surface: &WlSurface) {
    let mut root = surface.clone();
    while let Some(parent) = compositor::get_parent(&root) {
        if parent == root {
            break;
        }
        root = parent;
    }
    let Some(window) = state
        .space
        .elements()
        .find(|window| window_wl_surface(window).as_ref() == Some(&root))
    else {
        return;
    };
    window.on_commit();
}

/// renderer stateとlayer配置の更新後にconstraint状態を反映する。
pub(crate) fn on_commit_after_geometry(state: &mut MistyState, surface: &WlSurface) {
    let _ = surface;
    reconcile_constraints(state);
    if let Some((active_surface, ConstraintKind::Confined, geometry)) = active_constraint(state) {
        if !constraint_position_allowed(state, &active_surface, geometry, state.pointer_pos) {
            deactivate_constraint(state, &active_surface);
        }
    }

    if let Some(focused) = state.pointer.current_focus() {
        let pos = state.pointer_pos;
        activate_constraint_if_ready(state, &focused, pos);
    }
}

/// 光学ズーム時の座標変換。表示上の原点相対座標 `rel` をバッファ座標系へ
/// 逆スケールする (canvas==display のときは恒等)。Smithayへ渡す
/// `MotionEvent.location` は「原点 + この戻り値」で作る。
#[cfg(test)]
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

pub(crate) fn pointer_click_focus(
    state: &mut MistyState,
    pos: Point<f64, Logical>,
    scene_ui_interactive: bool,
) {
    let target = pointer_target(state, pos);
    let policy = state.input_policy;
    if let Some(window) = target.as_ref().and_then(|t| t.window().cloned()) {
        if policy.click_to_focus {
            if activate_window(state, &window) {
                let surface = window_wl_surface(&window);
                set_keyboard_focus(state, surface);
            }
        } else if policy.raise_on_click {
            // フォーカスは移さず最前面化だけ行う
            if !state.raise_window(&window) {
                tracing::warn!("pointer click: stack update refused");
                return;
            }
            raise_always_on_top(state);
            state.redraw_dirty = true;
        }
        return;
    }
    match target.as_ref().map(|t| &t.focus) {
        Some(PointerFocus::Layer(layer)) => {
            if layer.can_receive_keyboard_focus() {
                set_keyboard_focus(state, Some(layer.wl_surface().clone()));
            }
            return;
        }
        Some(PointerFocus::Lock(lock_surface)) => {
            crate::set_keyboard_focus_only(state, Some(lock_surface.wl_surface().clone()));
            return;
        }
        _ => {}
    }
    // sceneのinteractive要素へのクリックはdesktopの背景クリックではない。
    // ここでwindowをblurすると、scene focusとapplication keyboard focusが
    // 独立であるというcontractを壊し、scene focus解除後のapplication fallbackを
    // 失う (実機の2画面構成では、windowのない出力のoverlay clickで発生しうる)。
    if policy.blur_on_background_click && !scene_ui_interactive {
        // 背景クリック: 全窓を非アクティブ化しフォーカスを外す
        deactivate_all(state);
    }
}

/// JSブリッジ用: ID指定でフォーカスする。除去中は復帰させてから当てる。
pub(crate) fn focus_window_by_id(state: &mut MistyState, id: u32) {
    // 最小化中なら復帰させる。別WSの窓ならそのWSへ切り替える。
    let ws_before = state.wm.active_workspace;
    if let Some((win, hx, hy)) = state.windows.hidden_windows.get(&id).cloned() {
        let Some(surface) = window_wl_surface(&win) else {
            tracing::warn!("focus: hidden window id={id} lost toplevel");
            return;
        };
        // mapが拒否された場合はhidden recordとworkspace/focus状態を消費しない。
        if !state.map_window(win.clone(), Point::<i32, Logical>::from((hx, hy)), false) {
            tracing::warn!("focus: hidden window id={id} could not be restored");
            return;
        }
        // mapは既にwindowをstack topへ移すため、activationだけを更新する。
        // 新しいserialを採番せず、closing windowの既存slotを壊さない。
        state.windows.hidden_windows.remove(&id);
        state.windows.hidden_by_wm.remove(&id);
        state.wm.focus_workspace(id);
        state.wm.clear_minimized(id);
        if state.wm.active_workspace != ws_before {
            state.layout_dirty = true;
        }
        state.layout_dirty = true;
        tracing::info!("focus: window id={id} unhidden");
        activate_window_without_raise(state, &win);
        set_keyboard_focus(state, Some(surface));
        return;
    }
    let Some((win, surface)) = window_by_id(state, id) else {
        state.windows.hidden_by_wm.remove(&id);
        tracing::warn!("focus: unknown window id={id}");
        return;
    };
    // raise/activationが拒否された場合はworkspaceやminimized状態を消費しない。
    if !activate_window(state, &win) {
        tracing::warn!("focus: window id={id} stack update refused");
        return;
    }
    state.windows.hidden_by_wm.remove(&id);
    state.wm.focus_workspace(id);
    state.wm.clear_minimized(id);
    if state.wm.active_workspace != ws_before {
        state.layout_dirty = true;
    }
    set_keyboard_focus(state, Some(surface));
}

/// カーソル下の窓IDと名前付きMarkをJSONで返す (入力イベントへ添付する)。
pub(crate) fn hit_json(state: &MistyState, x: f64, y: f64) -> serde_json::Value {
    let mark = state
        .marks
        .iter()
        .rev()
        .find(|m| {
            x >= m.x as f64 && x < (m.x + m.w) as f64 && y >= m.y as f64 && y < (m.y + m.h) as f64
        })
        .and_then(|m| m.name.clone());
    let window = pointer_target(state, Point::<f64, Logical>::from((x, y))).and_then(|t| {
        let root = t.window().and_then(window_wl_surface)?;
        state.windows.window_ids.get(&root).copied()
    });
    serde_json::json!({ "mark": mark, "window": window })
}

/// `__misty_on_input` にイベントを渡し、消費すべきか返す。
/// - `{pass:true}` / `{handled:false}` → 通常処理へ
/// - `{handled:true}` → 消費 (クライアント・WM・キーバインドへ流さない)
/// - 戻りなし/null → グラブ中なら消費、それ以外は通常処理
pub(crate) fn js_input_handled(
    js: &mut js::MistyJs,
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

/// 直近レイアウトの窓と名前付きMarksを `Misty.hitTest` 用に保存する。
pub(crate) fn update_hit_scene(state: &MistyState) {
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
    use super::{
        constraint_activation_allowed, constraint_geometry_for_window, constraint_motion_decision,
        inverse_scaled, should_scale_window_to_display, should_unset_grab_after_focus_clear,
        window_surface_local_point, window_surface_origin, zoom_scroll_steps, ConstraintGeometry,
        ConstraintKind, ConstraintMotionDecision,
    };
    use smithay::utils::{Logical, Point, Rectangle, Size};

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

    #[test]
    fn constraint_activation_requires_focus_surface_and_region() {
        assert!(constraint_activation_allowed(true, true, true));
        assert!(!constraint_activation_allowed(false, true, true));
        assert!(!constraint_activation_allowed(true, false, true));
        assert!(!constraint_activation_allowed(true, true, false));
    }

    #[test]
    fn target_cleanup_only_releases_a_grab_started_on_the_target() {
        let target = "target";

        // 対象surface開始のgrabは、motionでfocusが外れた後も解除する。
        assert!(should_unset_grab_after_focus_clear(Some(&target), &target,));
        // 別surface開始のgrabは巻き込み解除しない。
        assert!(!should_unset_grab_after_focus_clear(
            Some(&"other"),
            &target,
        ));
        // 開始focusなしのgrabも対象 所有とみなさず維持する。
        assert!(!should_unset_grab_after_focus_clear(None, &target));
    }

    #[test]
    fn locked_constraint_holds_absolute_but_keeps_relative_motion() {
        // absolute入力でも位置は固定し、relative-pointer eventは維持する。
        assert_eq!(
            constraint_motion_decision(ConstraintKind::Locked, true, true),
            ConstraintMotionDecision::RelativeOnly
        );
        assert_eq!(
            constraint_motion_decision(ConstraintKind::Locked, false, true),
            ConstraintMotionDecision::RelativeOnly
        );
    }

    #[test]
    fn confined_constraint_holds_absolute_but_keeps_unclipped_relative_motion() {
        assert_eq!(
            constraint_motion_decision(ConstraintKind::Confined, true, false),
            ConstraintMotionDecision::RelativeOnly
        );
        assert_eq!(
            constraint_motion_decision(ConstraintKind::Confined, false, false),
            ConstraintMotionDecision::RelativeOnly
        );
        assert_eq!(
            constraint_motion_decision(ConstraintKind::Confined, false, true),
            ConstraintMotionDecision::Forward
        );
    }

    #[test]
    fn xdg_window_geometry_offset_moves_underlying_surface_origin() {
        let map_location = Point::<i32, Logical>::from((500, 300));
        let geometry = Rectangle::new(
            Point::<i32, Logical>::from((12, 8)),
            Size::from((400_i32, 300_i32)),
        );
        assert_eq!(
            window_surface_origin(map_location, geometry),
            Point::from((488.0, 292.0))
        );
    }

    #[test]
    fn xdg_input_region_uses_underlying_surface_coordinates() {
        let geometry = Rectangle::new(
            Point::<i32, Logical>::from((12, 8)),
            Size::from((400_i32, 300_i32)),
        );
        assert_eq!(
            window_surface_local_point(p(100.0, 50.0), geometry),
            p(112.0, 58.0)
        );
    }

    #[test]
    fn constraint_geometry_uses_surface_local_coordinates() {
        let geometry = ConstraintGeometry {
            origin: p(100.0, 200.0),
            display_origin: p(100.0, 200.0),
            size: (1600.0, 1200.0),
            display_size: (800.0, 600.0),
            // 表示800x600に対してcanvas 1600x1200 (光学ズーム2倍)
            scale: (2.0, 2.0),
        };
        assert_eq!(
            geometry.global_to_local(p(500.0, 500.0)),
            Point::from((800, 600))
        );
        assert_eq!(geometry.smithay_location(p(500.0, 500.0)), p(900.0, 800.0));
    }

    #[test]
    fn constraint_geometry_keeps_window_geometry_offset_outside_zoom_scale() {
        // 表示原点は (500, 300)、XDG geometry offset は (12, 8)。
        // underlying surface origin は (488, 292) になる。
        let geometry = ConstraintGeometry {
            origin: p(488.0, 292.0),
            display_origin: p(500.0, 300.0),
            size: (1600.0, 1200.0),
            display_size: (800.0, 600.0),
            // 表示800x600に対してcanvas 1600x1200 (光学ズーム2倍)
            scale: (2.0, 2.0),
        };
        assert_eq!(
            geometry.global_to_local(p(500.0, 300.0)),
            Point::from((12, 8))
        );
        assert_eq!(
            geometry.global_to_local(p(550.0, 350.0)),
            Point::from((112, 108))
        );
        // Smithayのfocus origin (488, 292) を引くとsurface-local座標になる。
        assert_eq!(geometry.smithay_location(p(550.0, 350.0)), p(600.0, 400.0));
    }

    #[test]
    fn renderer_and_pointer_use_the_same_optical_zoom_transform() {
        let geometry = ConstraintGeometry {
            origin: p(488.0, 292.0),
            display_origin: p(500.0, 300.0),
            size: (1600.0, 1200.0),
            display_size: (800.0, 600.0),
            scale: (2.0, 2.0),
        };

        // rendererはXDG geometry origin (12, 8) をdisplay originへ対応させる。
        // 1600x1200 underlying surfaceを0.5倍し、originだけ補正する。
        assert_eq!(geometry.render_origin(), p(494.0, 296.0));
        assert_eq!(geometry.render_scale(), (0.5, 0.5));

        // rendererの逆変換とpointerのglobal→local変換が同じsurface座標を返す。
        let global = p(550.0, 350.0);
        let render_origin = geometry.render_origin();
        let (sx, sy) = geometry.render_scale();
        let renderer_local = p(
            (global.x - render_origin.x) / sx,
            (global.y - render_origin.y) / sy,
        );
        let pointer_local = geometry.global_to_local(global);
        assert_eq!(renderer_local, p(112.0, 108.0));
        assert_eq!(pointer_local, Point::from((112, 108)));
    }

    #[test]
    fn csd_shadow_margins_do_not_stretch_window_content() {
        // Firefox: root surface 1952x1112 (CSD shadow margins), content geometry
        // (24,21,1904x1064), requested display size 1904x1064.
        let content = Rectangle::new(
            Point::<i32, Logical>::from((24, 21)),
            Size::from((1904_i32, 1064_i32)),
        );
        let geometry = constraint_geometry_for_window(
            content,
            (1952, 1112),
            p(8.0, 8.0),
            (1904.0, 1064.0),
            false,
        )
        .expect("window geometry");
        assert_eq!(geometry.render_scale(), (1.0, 1.0));
        assert_eq!(geometry.display_size, (1904.0, 1064.0));
        assert_eq!(geometry.render_origin(), p(-16.0, -13.0));
        // Display content origin maps to root-surface local (24,21); the content
        // subsurface at (24,21) then maps to local (0,0).
        assert_eq!(geometry.global_to_local(p(8.0, 8.0)), Point::from((24, 21)));
    }

    #[test]
    fn client_rounded_content_size_is_drawn_native_without_stretch() {
        // A normal window whose committed content is slightly smaller than the
        // configured display rect must stay 1:1 instead of being stretched.
        let content = Rectangle::new(
            Point::<i32, Logical>::from((0, 0)),
            Size::from((1902_i32, 1050_i32)),
        );
        let geometry = constraint_geometry_for_window(
            content,
            (1902, 1050),
            p(8.0, 8.0),
            (1904.0, 1064.0),
            false,
        )
        .expect("window geometry");
        assert_eq!(geometry.render_scale(), (1.0, 1.0));
        assert_eq!(geometry.display_size, (1902.0, 1050.0));
        assert_eq!(geometry.scale(), (1.0, 1.0));
        assert_eq!(geometry.render_origin(), p(8.0, 8.0));
    }

    #[test]
    fn optical_zoom_detection_distinguishes_canvas_and_display() {
        // Normal window: canvas == display target, no animation.
        assert!(!should_scale_window_to_display(
            Some((1904, 1064)),
            Some((1904, 1064)),
            (1904.008, 1064.2),
        ));
        // Optical zoom: canvas differs from display target.
        assert!(should_scale_window_to_display(
            Some((1600, 1200)),
            Some((800, 600)),
            (800.0, 600.0),
        ));
        // Mid-animation display size differs from the target.
        assert!(should_scale_window_to_display(
            Some((1200, 900)),
            Some((1200, 900)),
            (1000.0, 750.0),
        ));
    }

    #[test]
    fn optical_zoom_uses_content_size_not_shadow_margins() {
        let content = Rectangle::new(
            Point::<i32, Logical>::from((24, 21)),
            Size::from((1904_i32, 1064_i32)),
        );
        let geometry = constraint_geometry_for_window(
            content,
            (1952, 1112),
            p(8.0, 8.0),
            (952.0, 532.0),
            true,
        )
        .expect("window geometry");
        assert_eq!(geometry.render_scale(), (0.5, 0.5));
        assert_eq!(geometry.scale(), (2.0, 2.0));
        assert_eq!(geometry.render_origin(), p(-4.0, -2.5));
    }

    #[test]
    fn constraint_geometry_identity_when_surface_matches_display() {
        // surface size == display size: 通常窓では ScaledSurface を使わず等倍描画。
        // XWayland HiDPI (client_scale>1) の修正後も、committed_surface_size は
        // client_scale を適用済みの SurfaceView.dst を返すため、ここで scale=1 になる。
        let geometry = ConstraintGeometry {
            origin: p(100.0, 200.0),
            display_origin: p(100.0, 200.0),
            size: (800.0, 600.0),
            display_size: (800.0, 600.0),
            scale: (1.0, 1.0),
        };
        assert_eq!(geometry.render_scale(), (1.0, 1.0));
        assert_eq!(geometry.render_origin(), p(100.0, 200.0));
        // global_to_local は surface-local 座標 (display origin 基準)。
        assert_eq!(
            geometry.global_to_local(p(150.0, 250.0)),
            Point::from((50, 50))
        );
        // smithay_location は scale=1 なら global と等しい。
        assert_eq!(geometry.smithay_location(p(150.0, 250.0)), p(150.0, 250.0));
    }
}
