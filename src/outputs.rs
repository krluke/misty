//! 出力 (モニタ) の選択・スナップショット生成。
//!
//! winitバックエンドでもDRMでも共通に使えるよう、出力依存の判定をここへ集約する。
//! 現状の描画backendはwinitのみだが、座標系・フォーカス出力の決定はbackend非依存。

use super::*;

/// 指定した論理座標を含む出力を返す。
pub(crate) fn at(state: &MistyState, pos: Point<f64, Logical>) -> Option<Output> {
    state
        .space
        .outputs()
        .find(|o| {
            state
                .space
                .output_geometry(o)
                .map(|g| g.to_f64().contains(pos))
                .unwrap_or(false)
        })
        .cloned()
}

/// 出力のグローバル論理原点 (画面左上の座標)。
///
/// `Space` が管理する出力位置を第一の基準にする。フォールバックは
/// `wl_output` が保持する現在位置。
pub(crate) fn origin(state: &MistyState, output: &Output) -> Point<f64, Logical> {
    state
        .space
        .output_geometry(output)
        .map(|g| g.loc.to_f64())
        .unwrap_or_else(|| output.current_location().to_f64())
}

/// グローバル論理座標を出力ローカル座標へ変換する。
pub(crate) fn local_point(
    global: Point<f64, Logical>,
    output_origin: Point<f64, Logical>,
) -> Point<f64, Logical> {
    global - output_origin
}

/// 出力layoutの矩形一覧 (グローバル論理座標)。
///
/// 隣接した出力は辺を共有するため、カーソルは境界を横断できる
/// (矩形は **union** として扱う)。
pub(crate) fn layout_rects(state: &MistyState) -> Vec<Rectangle<f64, Logical>> {
    state
        .space
        .outputs()
        .map(|o| {
            let (w, h) = logical_size(o);
            Rectangle::new(
                origin(state, o),
                Size::<f64, Logical>::from((w as f64, h as f64)),
            )
        })
        .collect()
}

/// ポインタ位置を出力layoutのunionへ収める (純関数)。
///
/// - いずれかの出力矩形の **内側** ならそのまま (隣接出力の境界を横断できる)。
/// - 外側なら最も近い出力の縁へ丸める (上下と外周はブロックされる)。
/// - 出力矩形が1つも無い (未接続) なら位置を変えない。
pub(crate) fn confine_to_layout(
    rects: &[Rectangle<f64, Logical>],
    pos: Point<f64, Logical>,
) -> Point<f64, Logical> {
    if rects.is_empty() {
        return pos;
    }
    // 出力内 (境界を含む) ならそのまま。隣接出力の横断を許すため。
    if rects.iter().any(|r| r.contains(pos)) {
        return pos;
    }
    // 外側なら最も近い出力の縁へ丸める。
    let mut best: Option<(f64, Point<f64, Logical>)> = None;
    for rect in rects {
        // 右端/下端は「その出力の最後のピクセル」まで許す (カーソルは画面内)。
        let max_x = (rect.loc.x + rect.size.w - 1.0).max(rect.loc.x);
        let max_y = (rect.loc.y + rect.size.h - 1.0).max(rect.loc.y);
        let x = pos.x.clamp(rect.loc.x, max_x);
        let y = pos.y.clamp(rect.loc.y, max_y);
        let dist = (x - pos.x) * (x - pos.x) + (y - pos.y) * (y - pos.y);
        if best.map(|(d, _)| dist < d).unwrap_or(true) {
            best = Some((dist, Point::from((x, y))));
        }
    }
    best.map(|(_, p)| p).unwrap_or(pos)
}

/// ポインタを画面内 (出力layoutのunion) へ拘束する。
///
/// 出力がないとき (未接続) は位置を変えない。
pub(crate) fn confine_pointer(state: &MistyState, pos: Point<f64, Logical>) -> Point<f64, Logical> {
    confine_to_layout(&layout_rects(state), pos)
}

/// 排他ゾーンを除いた利用可能領域をグローバル論理座標で返す。
pub(crate) fn usable_area(state: &MistyState, output: &Output) -> Rectangle<i32, Logical> {
    global_usable_area(origin(state, output), layer_shell::usable_area(output))
}

/// 出力ローカルな利用可能領域へ出力originを加える。
///
/// `LayerMap::non_exclusive_zone()` の `loc` はtop/left anchorの排他ゾーンで
/// 0とは限らないため、sizeだけでなくlocもグローバル座標へ移す必要がある。
fn global_usable_area(
    origin: Point<f64, Logical>,
    local: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    Rectangle::new(
        Point::from((
            (origin.x + local.loc.x as f64).round() as i32,
            (origin.y + local.loc.y as f64).round() as i32,
        )),
        local.size,
    )
}

/// 操作対象 (フォーカス) の出力を返す。priority:
/// 1. ポインタ直下の出力
/// 2. アクティブウィンドウの出力
/// 3. 最初の出力 (フォールバック)
pub(crate) fn focused(state: &MistyState) -> Option<Output> {
    if let Some(output) = at(state, state.pointer_pos) {
        return Some(output);
    }
    if let Some(win) = state.active_window.as_ref() {
        if let Some(output) = state.space.outputs_for_element(win).into_iter().next() {
            return Some(output);
        }
    }
    state.space.outputs().next().cloned()
}

/// 出力scaleとしてサポートする最小値。
pub(crate) const MIN_OUTPUT_SCALE: f64 = 0.5;
/// 出力scaleとしてサポートする最大値。
pub(crate) const MAX_OUTPUT_SCALE: f64 = 4.0;

/// output-management等から受理するscaleかを検証する。
pub(crate) fn scale_is_supported(scale: f64) -> bool {
    scale.is_finite() && (MIN_OUTPUT_SCALE..=MAX_OUTPUT_SCALE).contains(&scale)
}

/// 環境変数等のscale文字列を共通範囲へ正規化する。
///
/// `NaN`/±infinityは数値として受理せず、呼び出し側では既定scaleへ戻す。
/// 範囲外は従来の互換性のためmin/maxへ丸める。
pub(crate) fn parse_scale(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|scale| scale.is_finite())
        .map(|scale| scale.clamp(MIN_OUTPUT_SCALE, MAX_OUTPUT_SCALE))
}

/// 出力のfractional scale (通常1.0)。
///
/// 全てのscale設定経路は `MIN_OUTPUT_SCALE..=MAX_OUTPUT_SCALE` へ制限する。
/// ここで別の値をclampすると、Wayland logical coordinateとJS/layoutの
/// coordinate spaceが不一致になるため、検証済み値をそのまま使う。
pub(crate) fn scale(output: &Output) -> f64 {
    let scale = output.current_scale().fractional_scale();
    debug_assert!(
        scale_is_supported(scale),
        "unsupported output scale was configured: {scale}"
    );
    scale
}

/// interactive overlay documentのcanonical物理サイズ。
///
/// DRM compositorは出力transformをscene全体に後で適用するため、overlayを
/// transform前のmodeサイズで焼く。document準備・physical render・hit testは
/// このサイズを共通利用する。
pub(crate) fn overlay_physical_size(output: &Output) -> Size<i32, Physical> {
    output
        .current_mode()
        .map(|mode| mode.size)
        .unwrap_or_else(|| {
            let (w, h) = logical_size(output);
            let scale = scale(output);
            Size::from((
                (w as f64 * scale).round() as i32,
                (h as f64 * scale).round() as i32,
            ))
        })
}

/// 出力のdisplay space物理サイズ (transform適用後のmodeサイズ)。
///
/// scene (窓・layer・cursor) はこの領域へ描画する。Wayland可視のlogical spaceは
/// post-transformなので、`logical_size` の物理版に相当する。
///
/// overlay DOM は source space (mode.size) のまま焼き、描画時にtransformする。
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn display_physical_size(output: &Output) -> Size<i32, Physical> {
    let transform = output.current_transform();
    output
        .current_mode()
        .map(|mode| transform.transform_size(mode.size))
        .unwrap_or_else(|| {
            let (w, h) = logical_size(output);
            let scale = scale(output);
            Size::from((
                (w as f64 * scale).round() as i32,
                (h as f64 * scale).round() as i32,
            ))
        })
}

/// transform前のsource logical領域の正確なサイズ。
fn source_logical_size_f64(output: &Output) -> Size<f64, Logical> {
    let scale = scale(output).max(0.1);
    output
        .current_mode()
        .map(|mode| mode.size.to_f64().to_logical(scale))
        .unwrap_or_else(|| {
            let (w, h) = logical_size(output);
            Size::from((w as f64, h as f64))
        })
}

/// transform後・表示上(output-local)のlogical座標を、transform前の
/// source-local logical座標へ逆変換する。
pub(crate) fn inverse_transform_local_point(
    output: &Output,
    local: Point<f64, Logical>,
) -> Point<f64, Logical> {
    let transformed = output
        .current_transform()
        .transform_size(source_logical_size_f64(output));
    output
        .current_transform()
        .invert()
        .transform_point_in(local, &transformed)
}

/// transform前のsource-local logical座標を表示上(output-local)へ変換する。
#[cfg(test)]
fn transform_local_point(output: &Output, local: Point<f64, Logical>) -> Point<f64, Logical> {
    output
        .current_transform()
        .transform_point_in(local, &source_logical_size_f64(output))
}

/// source-localの矩形を表示上(output-local)のlogical矩形へ変換する。
///
/// 回転だけでなく反転も矩形全体を反転させるため、top-leftだけを
/// `transform_point_in` へ通すと候補windowの位置がずれる。矩形用の
/// `transform_rect_in` を使い、originと寸法も同時に変換する。
fn transform_overlay_rect(output: &Output, rect: (f32, f32, f32, f32)) -> Rectangle<f64, Logical> {
    let source = Rectangle::new(
        Point::<f64, Logical>::from((rect.0 as f64, rect.1 as f64)),
        Size::<f64, Logical>::from((rect.2 as f64, rect.3 as f64)),
    );
    output
        .current_transform()
        .transform_rect_in(source, &source_logical_size_f64(output))
}

/// source-localのIME cursor矩形を、dummy surfaceのglobal logical座標へ変換する。
///
/// dummy text-input surfaceはglobal origin (0,0)にあるため、出力originを加える。
/// 90/270度回転時は矩形寸法も入れ替える。
pub(crate) fn overlay_rect_to_global(
    state: &MistyState,
    output: &Output,
    rect: (f32, f32, f32, f32),
) -> (f32, f32, f32, f32) {
    let display = transform_overlay_rect(output, rect);
    let global = display.loc + origin(state, output);
    (
        global.x as f32,
        global.y as f32,
        display.size.w as f32,
        display.size.h as f32,
    )
}

/// 出力の論理サイズ (transform後の物理modeをscaleで割った値)。
///
/// `Space::output_geometry()` と同じ「transform → scale → ceil」の順で
/// 計算する。途中|round|にすると、fractional scaleや回転出力で1px 차이가
/// 生まれ、window/layer/JS側の座標系がずれる。
pub(crate) fn logical_size(output: &Output) -> (i32, i32) {
    let scale = scale(output).max(0.1);
    output
        .current_mode()
        .map(|mode| {
            let logical = output
                .current_transform()
                .transform_size(mode.size)
                .to_f64()
                .to_logical(scale);
            (logical.w.ceil() as i32, logical.h.ceil() as i32)
        })
        .unwrap_or((0, 0))
}

/// フォーカスoutputとのidentity一致を判定する。
fn is_active_output(active: Option<&Output>, output: &Output) -> bool {
    active.is_some_and(|active| active == output)
}

/// JS/HTTPブリッジ用の出力一覧を作る。`active` はフォーカス出力。
pub(crate) fn infos(state: &MistyState) -> Vec<js::OutputInfo> {
    let active = focused(state);
    state
        .space
        .outputs()
        .map(|o| {
            let (w, h) = logical_size(o);
            let (x, y) = state
                .space
                .output_geometry(o)
                .map(|g| (g.loc.x, g.loc.y))
                .unwrap_or((0, 0));
            // The layout contract exposes usable* in output-local logical px.
            // Keep global coordinates only for internal global layout helpers.
            let usable = layer_shell::usable_area(o);
            js::OutputInfo {
                name: o.name(),
                x,
                y,
                w,
                h,
                // 同名のlive outputが存在しても、focusはOutput identityで判定する。
                active: is_active_output(active.as_ref(), o),
                scale: scale(o),
                usable_x: usable.loc.x,
                usable_y: usable.loc.y,
                usable_w: usable.size.w,
                usable_h: usable.size.h,
                scene_id: state.ui_scenes.scene_id(o).map(|id| id.value()),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_output_uses_identity_instead_of_name() {
        let active = Output::new(
            "same".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        let other = Output::new(
            "same".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        assert!(is_active_output(Some(&active), &active));
        assert!(!is_active_output(Some(&active), &other));
    }

    #[test]
    fn parsed_scale_rejects_non_finite_values_and_clamps_range() {
        assert_eq!(parse_scale("1.5"), Some(1.5));
        assert_eq!(parse_scale("0.1"), Some(MIN_OUTPUT_SCALE));
        assert_eq!(parse_scale("10"), Some(MAX_OUTPUT_SCALE));
        assert_eq!(parse_scale("NaN"), None);
        assert_eq!(parse_scale("inf"), None);
        assert_eq!(parse_scale("-inf"), None);
    }

    #[test]
    fn supported_scale_range_is_shared_by_all_output_paths() {
        assert!(scale_is_supported(MIN_OUTPUT_SCALE));
        assert!(scale_is_supported(1.0));
        assert!(scale_is_supported(MAX_OUTPUT_SCALE));
        assert!(!scale_is_supported(MIN_OUTPUT_SCALE - 0.01));
        assert!(!scale_is_supported(MAX_OUTPUT_SCALE + 0.01));
        assert!(!scale_is_supported(f64::NAN));
        assert!(!scale_is_supported(f64::INFINITY));
    }

    #[test]
    fn global_point_is_converted_to_output_local_coordinates() {
        let global = Point::<f64, Logical>::from((2000.0, 300.0));
        let origin = Point::<f64, Logical>::from((1920.0, 0.0));
        assert_eq!(
            local_point(global, origin),
            Point::<f64, Logical>::from((80.0, 300.0))
        );
    }

    /// 出力layoutの矩形をテスト用に作る。
    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rectangle<f64, Logical> {
        Rectangle::new(
            Point::<f64, Logical>::from((x, y)),
            Size::<f64, Logical>::from((w, h)),
        )
    }

    #[test]
    fn pointer_inside_the_layout_is_not_moved() {
        let rects = [
            rect(0.0, 0.0, 1920.0, 1080.0),
            rect(1920.0, 0.0, 1920.0, 1080.0),
        ];
        let inside = Point::<f64, Logical>::from((100.0, 200.0));
        assert_eq!(confine_to_layout(&rects, inside), inside);
    }

    #[test]
    fn pointer_crosses_the_shared_output_border() {
        // eDP (0..1920) と HDMI (1920..3840) の境界は横断できる。
        let rects = [
            rect(0.0, 0.0, 1920.0, 1080.0),
            rect(1920.0, 0.0, 1920.0, 1080.0),
        ];
        let border = Point::<f64, Logical>::from((1920.0, 500.0));
        assert_eq!(confine_to_layout(&rects, border), border);
        let on_hdmi = Point::<f64, Logical>::from((2500.0, 500.0));
        assert_eq!(confine_to_layout(&rects, on_hdmi), on_hdmi);
    }

    #[test]
    fn pointer_is_blocked_above_and_below_the_layout() {
        let rects = [
            rect(0.0, 0.0, 1920.0, 1080.0),
            rect(1920.0, 0.0, 1920.0, 1080.0),
        ];
        let above = Point::<f64, Logical>::from((500.0, -40.0));
        assert_eq!(
            confine_to_layout(&rects, above),
            Point::<f64, Logical>::from((500.0, 0.0))
        );
        let below = Point::<f64, Logical>::from((500.0, 1200.0));
        assert_eq!(
            confine_to_layout(&rects, below),
            Point::<f64, Logical>::from((500.0, 1079.0))
        );
    }

    #[test]
    fn pointer_is_blocked_at_the_outer_edges_of_the_layout() {
        let rects = [
            rect(0.0, 0.0, 1920.0, 1080.0),
            rect(1920.0, 0.0, 1920.0, 1080.0),
        ];
        let left = Point::<f64, Logical>::from((-30.0, 500.0));
        assert_eq!(
            confine_to_layout(&rects, left),
            Point::<f64, Logical>::from((0.0, 500.0))
        );
        let right = Point::<f64, Logical>::from((3900.0, 500.0));
        assert_eq!(
            confine_to_layout(&rects, right),
            Point::<f64, Logical>::from((3839.0, 500.0))
        );
    }

    #[test]
    fn pointer_stops_at_the_nearest_edge_when_outputs_have_a_gap() {
        // 出力間に隙間があれば、隙間へは入れず最も近い出力の縁で止まる。
        let rects = [
            rect(0.0, 0.0, 1920.0, 1080.0),
            rect(2000.0, 0.0, 1920.0, 1080.0),
        ];
        let in_gap = Point::<f64, Logical>::from((1950.0, 500.0));
        assert_eq!(
            confine_to_layout(&rects, in_gap),
            Point::<f64, Logical>::from((1919.0, 500.0))
        );
    }

    #[test]
    fn pointer_is_not_moved_without_any_output() {
        let pos = Point::<f64, Logical>::from((123.0, 456.0));
        assert_eq!(confine_to_layout(&[], pos), pos);
    }

    #[test]
    fn usable_area_keeps_local_exclusive_zone_offset() {
        let origin = Point::<f64, Logical>::from((1920.0, 100.0));
        let local = Rectangle::new(
            Point::<i32, Logical>::from((0, 32)),
            (1280_i32, 688_i32).into(),
        );
        let global = global_usable_area(origin, local);
        assert_eq!(global.loc, Point::<i32, Logical>::from((1920, 132)));
        assert_eq!(global.size, (1280_i32, 688_i32).into());
    }

    #[test]
    fn logical_size_applies_transform_before_fractional_scale_and_ceil() {
        let output = Output::new(
            "fractional".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        let mode = Mode {
            size: (1366, 768).into(),
            refresh: 60000,
        };
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(OutputScale::Fractional(1.25)),
            Some((0, 0).into()),
        );
        assert_eq!(logical_size(&output), (1093, 615));

        output.change_current_state(None, Some(Transform::_90), None, None);
        assert_eq!(logical_size(&output), (615, 1093));
    }

    #[test]
    fn rotated_overlay_uses_source_viewport_and_inverse_pointer_transform() {
        let output = Output::new(
            "rotated".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        output.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60000,
            }),
            Some(Transform::_90),
            Some(OutputScale::Fractional(1.0)),
            Some((0, 0).into()),
        );

        // document/render viewportはtransform前のmodeサイズ。
        assert_eq!(overlay_physical_size(&output), (1920, 1080).into());
        // 表示上(90度回転後)の座標をsource-localへ戻せる。
        let display = Point::<f64, Logical>::from((100.0, 200.0));
        let source = inverse_transform_local_point(&output, display);
        assert_eq!(source, Point::<f64, Logical>::from((200.0, 980.0)));
        assert_eq!(transform_local_point(&output, source), display);
    }

    #[test]
    fn transformed_overlay_rect_keeps_origin_and_size_consistent() {
        let output = Output::new(
            "transformed-rect".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        output.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60000,
            }),
            Some(Transform::Normal),
            Some(OutputScale::Fractional(1.0)),
            Some((0, 0).into()),
        );

        let rect = (100.0, 200.0, 30.0, 40.0);
        output.change_current_state(None, Some(Transform::_90), None, None);
        let rotated = transform_overlay_rect(&output, rect);
        assert_eq!(rotated.loc, Point::<f64, Logical>::from((840.0, 100.0)));
        assert_eq!(rotated.size, Size::<f64, Logical>::from((40.0, 30.0)));

        output.change_current_state(None, Some(Transform::_180), None, None);
        let rotated = transform_overlay_rect(&output, rect);
        assert_eq!(rotated.loc, Point::<f64, Logical>::from((1790.0, 840.0)));
        assert_eq!(rotated.size, Size::<f64, Logical>::from((30.0, 40.0)));

        output.change_current_state(None, Some(Transform::Flipped), None, None);
        let flipped = transform_overlay_rect(&output, rect);
        assert_eq!(flipped.loc, Point::<f64, Logical>::from((1790.0, 200.0)));
        assert_eq!(flipped.size, Size::<f64, Logical>::from((30.0, 40.0)));
    }

    #[test]
    fn display_physical_size_swaps_dimensions_for_quarter_turns() {
        let output = Output::new(
            "display-size".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        output.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60000,
            }),
            Some(Transform::Normal),
            Some(OutputScale::Fractional(1.0)),
            Some((0, 0).into()),
        );
        // 非回転: modeサイズそのまま (display space = source space)。
        assert_eq!(display_physical_size(&output), (1920, 1080).into());

        // 90/270度: display spaceは幅高が入れ替わる。
        output.change_current_state(None, Some(Transform::_90), None, None);
        assert_eq!(display_physical_size(&output), (1080, 1920).into());
        output.change_current_state(None, Some(Transform::_270), None, None);
        assert_eq!(display_physical_size(&output), (1080, 1920).into());

        // 180度: 寸法は変わらず、向きだけ変わる。
        output.change_current_state(None, Some(Transform::_180), None, None);
        assert_eq!(display_physical_size(&output), (1920, 1080).into());
    }

    #[test]
    fn logical_size_divides_by_scale() {
        let output = Output::new(
            "test".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        let mode = Mode {
            size: (1920, 1080).into(),
            refresh: 60000,
        };
        use smithay::output::Scale as OutputScale;
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(OutputScale::Fractional(1.0)),
            Some((0, 0).into()),
        );
        assert_eq!(logical_size(&output), (1920, 1080));
        output.change_current_state(None, None, Some(OutputScale::Fractional(2.0)), None);
        assert_eq!(logical_size(&output), (960, 540));
        assert!((scale(&output) - 2.0).abs() < f64::EPSILON);
    }
}
