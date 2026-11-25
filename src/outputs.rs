//! 出力 (モニタ) の選択・スナップショット生成。
//!
//! winitバックエンドでもDRMでも共通に使えるよう、出力依存の判定をここへ集約する。
//! 現状の描画backendはwinitのみだが、座標系・フォーカス出力の決定はbackend非依存。

use super::*;

/// 指定した論理座標を含む出力を返す。
pub(crate) fn at(state: &NexusState, pos: Point<f64, Logical>) -> Option<Output> {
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
pub(crate) fn origin(state: &NexusState, output: &Output) -> Point<f64, Logical> {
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

/// 排他ゾーンを除いた利用可能領域をグローバル論理座標で返す。
pub(crate) fn usable_area(state: &NexusState, output: &Output) -> Rectangle<i32, Logical> {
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
pub(crate) fn focused(state: &NexusState) -> Option<Output> {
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
pub(crate) fn infos(state: &NexusState) -> Vec<js::OutputInfo> {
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
            let usable = usable_area(state, o);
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
                make: "Nexus".into(),
                model: "Test".into(),
            },
        );
        let other = Output::new(
            "same".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Nexus".into(),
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
                make: "Nexus".into(),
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
    fn logical_size_divides_by_scale() {
        let output = Output::new(
            "test".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Nexus".into(),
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
