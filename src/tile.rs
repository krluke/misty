//! カスタムタイル (E-1c) の source policy。
//!
//! タイルは **出力内の任意矩形** に置ける HTML scene である。
//!
//! - layer (E-1a) は出力の辺に固定する帯。
//! - 窓装飾 (E-1b) は窓に追従する frame。
//! - タイル (E-1c) は **JS が矩形を指定する** ので、タイルWM (Atlas) の
//!   セルやダッシュボードのウィジェットなど、格子に紐付かない用途にも
//!   使える。
//!
//! ここには **HTML source と配置** だけを保持する。DOM engine / hover /
//! focus / texture / アニメ状態は [`crate::ui::scene::UiScene`] が所有する。
//!
//! # 座標系
//!
//! 矩形の `x`/`y`/`w`/`h` は **出力 logical px** (layer の厚み、装飾の
//! inset と同じ単位) で、出力 local 座標系を使う。物理pxへの変換は出力
//! scale で行う。
//!
//! # 描画位置
//!
//! タイル scene は **窓より背面** に描画する
//! (`background → tile → decoration → window → layer → overlay`)。
//! そのためタイル矩形の中に窓がある場合、窓に隠れない部分 (余白) だけが
//! 見える。空のタイルなら矩形全体がそのまま見える。

use std::collections::HashMap;

use smithay::utils::{Physical, Rectangle, Size};

/// タイル矩形 (出力local logical px)。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TileRect {
    /// 左端 (出力local logical px)。
    pub(crate) x: i32,
    /// 上端 (出力local logical px)。
    pub(crate) y: i32,
    /// 幅 (logical px)。
    pub(crate) w: u32,
    /// 高さ (logical px)。
    pub(crate) h: u32,
}

impl TileRect {
    /// 矩形 (logical px) を作る。
    pub(crate) fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
}

/// タイル1つの定義。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TileSpec {
    /// タイルの id (`Nexus.setTile(id, ...)` の id)。
    pub(crate) id: String,
    /// HTML source。空文字なら「その出力では描画しない」。
    pub(crate) html: String,
    /// 描画矩形 (出力local logical px)。
    pub(crate) rect: TileRect,
    /// pointer / keyboard 入力を受け付けるか。
    ///
    /// 既定は false (タイルは背景に徹して、窓のクリックを奪わない)。
    pub(crate) input: bool,
    /// z-order。大きいほど前面 (タイル同士の場合)。
    pub(crate) z: i32,
}

impl TileSpec {
    /// 描画対象になるか (HTMLが空なら無効)。
    pub(crate) fn enabled(&self) -> bool {
        !self.html.trim().is_empty()
    }
}

/// タイルの source policy。
#[derive(Default)]
pub(crate) struct TileState {
    /// 全出力共通のタイル定義。
    global: HashMap<String, TileSpec>,
    /// 出力名ごとの専用タイル定義 (globalを上書き)。
    per_output: HashMap<String, HashMap<String, TileSpec>>,
}

/// 出力ごとのscene数とtexture数の暴走を防ぐ上限。
pub(crate) const MAX_TILES: usize = 16;
/// タイル矩形の最大幅/高 (logical px)。
pub(crate) const MAX_TILE_SIZE: u32 = 16384;

impl TileState {
    /// 全出力共通のタイルを設定する (None=削除)。
    pub(crate) fn set_global(&mut self, id: &str, spec: Option<TileSpec>) {
        match spec {
            Some(spec) => {
                if self.global.len() >= MAX_TILES && !self.global.contains_key(id) {
                    tracing::warn!("tile: too many global tiles (max {MAX_TILES})");
                    return;
                }
                self.global.insert(id.to_string(), spec);
            }
            None => {
                self.global.remove(id);
            }
        }
    }

    /// 出力専用のタイルを設定する (None=専用定義を削除しglobalへ戻る)。
    pub(crate) fn set_for_output(&mut self, output: &str, id: &str, spec: Option<TileSpec>) {
        let Some(spec) = spec else {
            if let Some(map) = self.per_output.get_mut(output) {
                map.remove(id);
                if map.is_empty() {
                    self.per_output.remove(output);
                }
            }
            return;
        };
        let map = self.per_output.entry(output.to_string()).or_default();
        if map.len() >= MAX_TILES && !map.contains_key(id) {
            tracing::warn!("tile: too many per-output tiles (max {MAX_TILES})");
            return;
        }
        map.insert(id.to_string(), spec);
    }

    /// 設定リロード時など、source policyを初期化する。
    pub(crate) fn reset(&mut self) {
        self.global.clear();
        self.per_output.clear();
    }

    /// 指定出力で有効になるタイル定義 (出力専用 → 全出力共通 の順)。
    ///
    /// 並び順は z-order (大きいほど前面)、同zならid順。
    pub(crate) fn effective_specs(&self, output: &str) -> Vec<TileSpec> {
        let mut specs: Vec<TileSpec> = Vec::new();
        for (id, spec) in &self.global {
            let spec = self
                .per_output
                .get(output)
                .and_then(|map| map.get(id))
                .cloned()
                .unwrap_or_else(|| spec.clone());
            specs.push(spec);
        }
        for (id, spec) in self.per_output.get(output).into_iter().flatten() {
            if !self.global.contains_key(id) {
                specs.push(spec.clone());
            }
        }
        specs.retain(|spec| spec.enabled());
        specs.sort_by(|a, b| a.z.cmp(&b.z).then_with(|| a.id.cmp(&b.id)));
        specs
    }

    /// 出力名 → 専用タイルのid一覧 (観測用)。
    pub(crate) fn per_output_ids(&self) -> std::collections::BTreeMap<String, Vec<String>> {
        self.per_output
            .iter()
            .map(|(output, map)| {
                let mut ids: Vec<String> = map.keys().cloned().collect();
                ids.sort();
                (output.clone(), ids)
            })
            .collect()
    }

    /// global タイルのid一覧 (観測用)。
    pub(crate) fn global_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.global.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// global タイルの定義一覧 (id 順。観測用)。
    pub(crate) fn global_specs(&self) -> Vec<(&str, &TileSpec)> {
        let mut specs: Vec<(&str, &TileSpec)> = self
            .global
            .iter()
            .map(|(id, spec)| (id.as_str(), spec))
            .collect();
        specs.sort_by_key(|(id, _)| *id);
        specs
    }

    /// 出力別のタイル定義一覧 (出力名 → id → 定義。観測用)。
    pub(crate) fn per_output_specs(&self) -> Vec<(&str, Vec<(&str, &TileSpec)>)> {
        let mut out: Vec<(&str, Vec<(&str, &TileSpec)>)> = Vec::new();
        for (output, map) in &self.per_output {
            let mut specs: Vec<(&str, &TileSpec)> =
                map.iter().map(|(id, spec)| (id.as_str(), spec)).collect();
            specs.sort_by_key(|(id, _)| *id);
            out.push((output.as_str(), specs));
        }
        out.sort_by_key(|(output, _)| *output);
        out
    }

    /// タイル定義を検証する。矩形の大きさの上限を正規化する。
    pub(crate) fn normalize(mut spec: TileSpec) -> TileSpec {
        spec.rect.w = spec.rect.w.min(MAX_TILE_SIZE);
        spec.rect.h = spec.rect.h.min(MAX_TILE_SIZE);
        spec
    }
}

/// タイルの描画領域 (出力local物理px) を求める。
///
/// 矩形の logical px を出力scaleで物理pxへ変換する。出力から1画面以上
/// 外れたタイルは描かない (marks と同じ culling。カメラ pan で画面外へ
/// 出たタイルが巨大な texture を生成するのを防ぐ)。
pub(crate) fn tile_rect(
    spec: &TileSpec,
    physical: Size<i32, Physical>,
    scale: f64,
) -> Option<Rectangle<i32, Physical>> {
    let out_w = physical.w.max(1);
    let out_h = physical.h.max(1);
    let x = ((spec.rect.x as f64) * scale).round() as i32;
    let y = ((spec.rect.y as f64) * scale).round() as i32;
    let w = ((spec.rect.w as f64) * scale).round().max(0.0) as i32;
    let h = ((spec.rect.h as f64) * scale).round().max(0.0) as i32;
    if w <= 0 || h <= 0 {
        return None;
    }
    // 1画面ぶん以上離れたタイルは描かない。
    if x + w < -out_w || x > out_w * 2 || y + h < -out_h || y > out_h * 2 {
        return None;
    }
    Some(Rectangle::new((x, y).into(), (w, h).into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: &str, html: &str, z: i32) -> TileSpec {
        TileSpec {
            id: id.to_string(),
            html: html.to_string(),
            rect: TileRect::new(0, 0, 100, 50),
            input: false,
            z,
        }
    }

    #[test]
    fn per_output_overrides_global_and_falls_back_on_removal() {
        let mut state = TileState::default();
        state.set_global("t", Some(spec("t", "<b>global</b>", 0)));
        state.set_for_output("HDMI", "t", Some(spec("t", "<b>hdmi</b>", 0)));
        let specs = state.effective_specs("HDMI");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].html, "<b>hdmi</b>");

        state.set_for_output("HDMI", "t", None);
        let specs = state.effective_specs("HDMI");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].html, "<b>global</b>");
    }

    #[test]
    fn per_output_only_tile_applies_to_that_output() {
        let mut state = TileState::default();
        state.set_for_output("HDMI", "t", Some(spec("t", "<i>dock</i>", 0)));
        let specs = state.effective_specs("HDMI");
        assert_eq!(specs.len(), 1);
        assert!(state.effective_specs("eDP").is_empty());
    }

    #[test]
    fn empty_html_disables_the_tile_for_that_output() {
        let mut state = TileState::default();
        state.set_global("t", Some(spec("t", "<b>x</b>", 0)));
        state.set_for_output("HDMI", "t", Some(spec("t", "  ", 0)));
        assert!(state.effective_specs("HDMI").is_empty());
        assert_eq!(state.effective_specs("eDP").len(), 1);
    }

    #[test]
    fn specs_are_ordered_by_z_then_id() {
        let mut state = TileState::default();
        state.set_global("b", Some(spec("b", "<b>b</b>", 1)));
        state.set_global("a", Some(spec("a", "<b>a</b>", 1)));
        state.set_global("front", Some(spec("front", "<b>f</b>", 5)));
        let specs = state.effective_specs("eDP");
        let ids: Vec<&str> = specs.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "front"]);
    }

    #[test]
    fn global_tile_limit_is_enforced() {
        let mut state = TileState::default();
        for i in 0..MAX_TILES {
            state.set_global(
                &format!("t{i}"),
                Some(spec(&format!("t{i}"), "<b>x</b>", 0)),
            );
        }
        state.set_global("overflow", Some(spec("overflow", "<b>x</b>", 0)));
        assert!(!state.global_ids().contains(&"overflow".to_string()));
        assert_eq!(state.global_ids().len(), MAX_TILES);
    }

    #[test]
    fn per_output_tile_limit_is_enforced() {
        let mut state = TileState::default();
        for i in 0..MAX_TILES {
            state.set_for_output(
                "HDMI",
                &format!("t{i}"),
                Some(spec(&format!("t{i}"), "<b>x</b>", 0)),
            );
        }
        state.set_for_output("HDMI", "overflow", Some(spec("overflow", "<b>x</b>", 0)));
        let ids = state.per_output_ids();
        let hdmi = ids.get("HDMI").expect("hdmi tiles");
        assert!(!hdmi.contains(&"overflow".to_string()));
        assert_eq!(hdmi.len(), MAX_TILES);
    }

    #[test]
    fn size_is_clamped() {
        let mut s = spec("t", "<b>x</b>", 0);
        s.rect = TileRect::new(0, 0, 100_000, 100_000);
        let s = TileState::normalize(s);
        assert_eq!(s.rect.w, MAX_TILE_SIZE);
        assert_eq!(s.rect.h, MAX_TILE_SIZE);
    }

    #[test]
    fn tile_rect_converts_logical_to_physical() {
        let physical = Size::<i32, Physical>::new(1920, 1080);
        let mut s = spec("t", "<b>x</b>", 0);
        s.rect = TileRect::new(100, 200, 400, 300);
        let rect = tile_rect(&s, physical, 1.0).expect("tile");
        assert_eq!(rect.loc.x, 100);
        assert_eq!(rect.loc.y, 200);
        assert_eq!(rect.size.w, 400);
        assert_eq!(rect.size.h, 300);

        // fractional scale では logical px を物理pxへ変換する。
        let rect = tile_rect(&s, physical, 1.5).expect("scaled tile");
        assert_eq!(rect.loc.x, 150);
        assert_eq!(rect.loc.y, 300);
        assert_eq!(rect.size.w, 600);
        assert_eq!(rect.size.h, 450);
    }

    #[test]
    fn zero_sized_tiles_are_not_drawn() {
        let physical = Size::<i32, Physical>::new(1920, 1080);
        let mut s = spec("t", "<b>x</b>", 0);
        s.rect = TileRect::new(0, 0, 0, 100);
        assert!(tile_rect(&s, physical, 1.0).is_none());
        s.rect = TileRect::new(0, 0, 100, 0);
        assert!(tile_rect(&s, physical, 1.0).is_none());
    }

    #[test]
    fn far_off_screen_tiles_are_culled() {
        let physical = Size::<i32, Physical>::new(1920, 1080);
        let mut s = spec("t", "<b>x</b>", 0);
        // 1画面より外側 (右) は描かない。
        s.rect = TileRect::new(1920 * 3, 0, 100, 100);
        assert!(tile_rect(&s, physical, 1.0).is_none());
        // 画面外へ少しはみ出すだけなら残す (pan 時のスライド用)。
        s.rect = TileRect::new(1920 - 10, 0, 100, 100);
        assert!(tile_rect(&s, physical, 1.0).is_some());
        // 上方向のはみ出しも残す。
        s.rect = TileRect::new(0, -10, 100, 100);
        assert!(tile_rect(&s, physical, 1.0).is_some());
    }
}
