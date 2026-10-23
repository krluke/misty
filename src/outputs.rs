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

/// 出力のfractional scale (通常1.0)。
pub(crate) fn scale(output: &Output) -> f64 {
    output.current_scale().fractional_scale().max(0.1)
}

/// 出力の論理サイズ (物理modeをscaleで割った値)。
pub(crate) fn logical_size(output: &Output) -> (i32, i32) {
    let s = scale(output).max(0.1);
    output
        .current_mode()
        .map(|m| {
            (
                (m.size.w as f64 / s).round() as i32,
                (m.size.h as f64 / s).round() as i32,
            )
        })
        .unwrap_or((0, 0))
}

/// JS/HTTPブリッジ用の出力一覧を作る。`active` はフォーカス出力。
pub(crate) fn infos(state: &NexusState) -> Vec<js::OutputInfo> {
    let active = focused(state).map(|o| o.name());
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
            let usable = layer_shell::usable_area(o);
            js::OutputInfo {
                name: o.name(),
                x,
                y,
                w,
                h,
                active: active.as_deref() == Some(o.name().as_str()),
                scale: o.current_scale().fractional_scale(),
                usable_x: usable.loc.x,
                usable_y: usable.loc.y,
                usable_w: usable.size.w,
                usable_h: usable.size.h,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
