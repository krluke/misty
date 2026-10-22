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

/// JS/HTTPブリッジ用の出力一覧を作る。`active` はフォーカス出力。
pub(crate) fn infos(state: &NexusState) -> Vec<js::OutputInfo> {
    let active = focused(state).map(|o| o.name());
    state
        .space
        .outputs()
        .map(|o| {
            let (w, h) = o
                .current_mode()
                .map(|m| (m.size.w, m.size.h))
                .unwrap_or((0, 0));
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
