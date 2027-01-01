//! 窓ごとの decoration scene 解決 (`__misty_on_decoration`)。
//!
//! JSフック `__misty_on_decoration(win)` が窓ごとに返す
//! `{html, inset, input}` を解決し、[`crate::ui::scene::UiSceneRegistry`] の
//! `SceneSlot::Decoration` scene へ反映する。
//!
//! 装飾 scene は window より背面 (`background → decoration → window →
//! layer → overlay`) に描画される。server-side の固定装飾 (dim / titlebar /
//! border) は装飾 scene を持つ窓では無効化され、shadow は従来どおり
//! server-side が残す。
//!
//! focus / hover の変化時は `decoration_dirty` が立ち、フックへ新しい
//! 窓JSON (`active` / `hovered` を含む) を渡して再解決する。

use std::collections::{HashMap, HashSet};

use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};

use super::MistyState;
use crate::js::MistyJs;
use crate::windows::{
    window_title_appid, window_toplevel_states, window_wl_surface, DecorationSpec,
};

/// 装飾余白の上限 (logical px)。暴走した inset を防ぐ。
pub(crate) const MAX_DECORATION_INSET: i32 = 256;

/// `__misty_on_decoration` の戻り値。
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct DecorationSpecJson {
    /// 装飾 HTML。
    pub(crate) html: Option<String>,
    /// 窓の周囲へ出す余白 (logical px)。
    pub(crate) inset: Option<i32>,
    /// pointer 入力を受け付けるか (既定 false = client へ素通し)。
    pub(crate) input: Option<bool>,
}

impl DecorationSpecJson {
    /// 解決済みの装飾定義へ正規化する。
    fn normalize(self) -> DecorationSpec {
        DecorationSpec {
            html: self.html.unwrap_or_default(),
            inset: self.inset.unwrap_or(0).clamp(0, MAX_DECORATION_INSET),
            input: self.input.unwrap_or(false),
        }
    }
}

/// 装飾 scene を解決・同期する。
///
/// - `decoration_dirty` のときだけ JS フックを呼び、窓ごとの定義を更新する。
/// - 出力ごとに装飾 scene の document / viewport を現在の窓矩形へ合わせる。
/// - 装飾が無くなった窓の scene は破棄する。
pub(crate) fn decoration_step(state: &mut MistyState, js: &mut MistyJs) {
    if state.decoration_dirty {
        state.decoration_dirty = false;
        resolve_decorations(state, js);
    }
    sync_decoration_scenes(state);
}

/// JSフックへ窓ごとの装飾を問い合わせてキャッシュする。
fn resolve_decorations(state: &mut MistyState, js: &mut MistyJs) {
    let active_surface = state.active_window.as_ref().and_then(window_wl_surface);
    let hovered = state.hovered_window;
    let mut decorations: HashMap<u32, DecorationSpec> = HashMap::new();
    for window in state.space.elements().cloned().collect::<Vec<_>>() {
        let Some(surface) = window_wl_surface(&window) else {
            continue;
        };
        let Some(id) = state.windows.window_ids.get(&surface).copied() else {
            continue;
        };
        let (title, app_id) = window_title_appid(&window);
        let (maximized, fullscreen) = window_toplevel_states(&window);
        let active = active_surface.as_ref() == Some(&surface);
        let win_json = serde_json::json!({
            "id": id,
            "title": title,
            "appId": app_id,
            "active": active,
            "hovered": hovered == Some(id),
            "maximized": maximized,
            "fullscreen": fullscreen,
        })
        .to_string();
        let Some(spec_json) = js.request_decoration(&win_json) else {
            continue;
        };
        let spec = match serde_json::from_str::<DecorationSpecJson>(&spec_json) {
            Ok(spec) => spec.normalize(),
            Err(e) => {
                tracing::warn!("decoration: invalid JSON for id={id}, ignored: {e}");
                continue;
            }
        };
        if !spec.enabled() {
            continue;
        }
        decorations.insert(id, spec);
    }
    state.windows.window_decorations = decorations;
}

/// 出力上の窓 1件の描画に必要な情報 (id / 位置 / サイズ)。
type DecorationWindow = (u32, Point<f64, Logical>, (i32, i32));

/// 出力ごとに装飾 scene の document / viewport を窓矩形へ合わせる。
fn sync_decoration_scenes(state: &mut MistyState) {
    let outputs: Vec<smithay::output::Output> = state.space.outputs().cloned().collect();
    let now = std::time::Instant::now();
    for output in &outputs {
        let scale = crate::outputs::scale(output);
        let output_origin = crate::outputs::origin(state, output);
        // テーマの custom property を先に適用する (document 生成より前)。
        state.apply_theme_to_output(output);
        // 出力上の窓 (id / 位置 / サイズ) を先に集める (registry更新中は
        // state の可変借用が要るため)。
        let entries: Vec<DecorationWindow> = state
            .space
            .elements_for_output(output)
            .filter_map(|window| {
                let surface = window_wl_surface(window)?;
                let id = *state.windows.window_ids.get(&surface)?;
                let base_loc = state.space.element_location(window)?;
                let base_size = state
                    .windows
                    .window_display
                    .get(&surface)
                    .copied()
                    .or_else(|| state.windows.window_sizes.get(&surface).copied())
                    .unwrap_or((0, 0));
                // ウィンドウの位置・サイズアニメーション中は、装飾枠も
                // 補間後の矩形へ追従させる (クライアント面だけが動いて
                // 枠が取り残されたり、旧サイズのまま伸縮して見えるのを防ぐ)。
                let (loc, size) = match state.anim.peek(id, now) {
                    Some((fx, fy, fw, fh, _)) => (
                        Point::<f64, Logical>::from((fx, fy)),
                        ((fw.round() as i32).max(1), (fh.round() as i32).max(1)),
                    ),
                    None => (base_loc.to_f64(), base_size),
                };
                Some((id, loc, size))
            })
            .collect();
        let mut wanted: HashSet<u32> = HashSet::new();
        for (id, loc, (w, h)) in entries {
            let Some(spec) = state.windows.window_decorations.get(&id) else {
                continue;
            };
            if !spec.enabled() {
                continue;
            }
            if w <= 0 || h <= 0 {
                continue;
            }
            wanted.insert(id);
            let rect = decoration_rect(loc, output_origin, (w, h), spec.inset, scale);
            // client が所有する領域 = 窓本体 (装飾のinset部分だけ input を受ける)。
            let inner = window_rect(loc, output_origin, (w, h), scale);
            state.ui_scenes.ensure_decoration_document(
                output,
                id,
                &crate::ui::scene::DecorationSceneSpec {
                    html: &spec.html,
                    rect,
                    inner: Some(inner),
                    scale,
                    accepts_input: spec.input,
                },
            );
        }
        // 装飾が無くなった (閉じた / hook戻りnull / 出力から外れた) scene は破棄する。
        let existing: Vec<u32> = state
            .ui_scenes
            .decoration_scenes(output)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        for id in existing {
            if !wanted.contains(&id) {
                if let Some(scene_id) = state.ui_scenes.detach_decoration(output, id) {
                    tracing::info!(
                        "ui decoration scene detached: output={} window={} scene={}",
                        output.name(),
                        id,
                        scene_id.value()
                    );
                }
            }
        }
    }
    // 装飾 document の差し替えは描画結果が変わるため、再描画を要求する。
    // (layer scene の `ensure_layer_scenes` と同じ扱い。これが無いと
    //  document だけが変わったフレームが描画されず、装飾が古いまま残る。)
    if state.ui_scenes.take_decoration_document_changed() {
        state.redraw_dirty = true;
    }
}

/// 窓の周囲 (inset) を含む装飾の描画矩形 (出力local物理px) を求める。
pub(crate) fn decoration_rect(
    global_origin: Point<f64, Logical>,
    output_origin: Point<f64, Logical>,
    size: (i32, i32),
    inset: i32,
    scale: f64,
) -> Rectangle<i32, Physical> {
    let inset = inset.max(0) as f64;
    let local = crate::outputs::local_point(global_origin, output_origin);
    let phys: Point<i32, Physical> = local.to_physical_precise_round(Scale::from(scale));
    let inset_phys = ((inset * scale).round() as i32).max(0);
    let size = Size::<i32, Physical>::from((
        (((size.0 as f64) + 2.0 * inset) * scale).round() as i32,
        (((size.1 as f64) + 2.0 * inset) * scale).round() as i32,
    ));
    Rectangle::new(
        Point::<i32, Physical>::from((phys.x - inset_phys, phys.y - inset_phys)),
        size,
    )
}

/// 窓本体の矩形 (出力local物理px) を求める。
///
/// 装飾 scene の client 所有領域。window 本体へ pointer を素通しする。
pub(crate) fn window_rect(
    global_origin: Point<f64, Logical>,
    output_origin: Point<f64, Logical>,
    size: (i32, i32),
    scale: f64,
) -> Rectangle<i32, Physical> {
    let local = crate::outputs::local_point(global_origin, output_origin);
    let phys: Point<i32, Physical> = local.to_physical_precise_round(Scale::from(scale));
    let size = Size::<i32, Physical>::from((
        ((size.0 as f64) * scale).round() as i32,
        ((size.1 as f64) * scale).round() as i32,
    ));
    Rectangle::new(phys, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_normalization_clamps_inset_and_defaults_input() {
        let spec = DecorationSpecJson {
            html: Some("<div></div>".into()),
            inset: Some(10_000),
            input: None,
        }
        .normalize();
        assert!(spec.enabled());
        assert_eq!(spec.inset, MAX_DECORATION_INSET);
        assert!(!spec.input);

        let empty = DecorationSpecJson {
            html: Some("   ".into()),
            ..Default::default()
        }
        .normalize();
        assert!(!empty.enabled());
        assert_eq!(empty.inset, 0);
    }

    #[test]
    fn decoration_rect_expands_the_window_by_the_inset() {
        let origin = Point::<f64, Logical>::from((0.0, 0.0));
        let rect = decoration_rect(origin, origin, (200, 100), 6, 1.0);
        assert_eq!(rect.loc.x, -6);
        assert_eq!(rect.loc.y, -6);
        assert_eq!(rect.size.w, 212);
        assert_eq!(rect.size.h, 112);
    }

    #[test]
    fn decoration_rect_scales_the_inset_and_the_window() {
        let origin = Point::<f64, Logical>::from((0.0, 0.0));
        let rect = decoration_rect(origin, origin, (200, 100), 6, 1.5);
        assert_eq!(rect.loc.x, -9);
        assert_eq!(rect.loc.y, -9);
        assert_eq!(rect.size.w, 318);
        assert_eq!(rect.size.h, 168);
    }

    #[test]
    fn decoration_rect_is_output_local() {
        let global = Point::<f64, Logical>::from((1920.0, 100.0));
        let output_origin = Point::<f64, Logical>::from((1920.0, 0.0));
        let rect = decoration_rect(global, output_origin, (200, 100), 0, 1.0);
        assert_eq!(rect.loc.x, 0);
        assert_eq!(rect.loc.y, 100);
        assert_eq!(rect.size.w, 200);
        assert_eq!(rect.size.h, 100);
    }
}
