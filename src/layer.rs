//! 出力別 layer (バー/パネル) の source policy。
//!
//! overlay の [`crate::overlay::OverlayState`] と同じく、**HTML source と配置**だけを
//! ここに保持する。DOM engine / hover / focus / texture / アニメ状態は
//! [`crate::ui::scene::UiScene`] が所有する。
//!
//! policy は出力の detach で消さない。detach 済み出力の per-output layer は保持し、
//! replug で同じ出力名へ戻ったときに再適用する (scene/DOM/texture の破棄は
//! [`crate::ui::scene::UiSceneRegistry::sync_outputs`] が担当)。

use std::collections::HashMap;

use smithay::utils::{Physical, Rectangle, Size};

/// layer の固定辺。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LayerAnchor {
    Top,
    Bottom,
    Left,
    Right,
}

impl LayerAnchor {
    /// 設定文字列からanchorを解釈する。
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "top" => Some(LayerAnchor::Top),
            "bottom" => Some(LayerAnchor::Bottom),
            "left" => Some(LayerAnchor::Left),
            "right" => Some(LayerAnchor::Right),
            _ => None,
        }
    }

    /// 設定文字列へ戻す。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            LayerAnchor::Top => "top",
            LayerAnchor::Bottom => "bottom",
            LayerAnchor::Left => "left",
            LayerAnchor::Right => "right",
        }
    }
}

/// layer 1つの定義。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerSpec {
    /// layer の id (`Nexus.setLayer(id, ...)` の id)。
    pub(crate) id: String,
    /// HTML source。空文字なら「その出力では描画しない」。
    pub(crate) html: String,
    /// 固定辺。
    pub(crate) anchor: LayerAnchor,
    /// anchor方向の厚み (logical px)。
    pub(crate) size: u32,
    /// pointer / keyboard 入力を受け付けるか。
    pub(crate) input: bool,
    /// z-order。大きいほど前面。
    pub(crate) z: i32,
}

impl LayerSpec {
    /// 描画対象になるか (HTMLが空なら無効)。
    pub(crate) fn enabled(&self) -> bool {
        !self.html.trim().is_empty()
    }
}

/// layer の source policy。
#[derive(Default)]
pub(crate) struct LayerState {
    /// 全出力共通のlayer定義。
    global: HashMap<String, LayerSpec>,
    /// 出力名ごとの専用layer定義 (globalを上書き)。
    per_output: HashMap<String, HashMap<String, LayerSpec>>,
}

/// layer定義の上限 (出力ごとのscene数とtexture数の暴走を防ぐ)。
const MAX_LAYERS: usize = 16;
/// layerの厚みの上限 (logical px)。
const MAX_LAYER_SIZE: u32 = 512;

impl LayerState {
    /// 全出力共通のlayerを設定する (None=削除)。
    pub(crate) fn set_global(&mut self, id: &str, spec: Option<LayerSpec>) {
        match spec {
            Some(spec) => {
                if self.global.len() >= MAX_LAYERS && !self.global.contains_key(id) {
                    tracing::warn!("layer: too many global layers (max {MAX_LAYERS})");
                    return;
                }
                self.global.insert(id.to_string(), spec);
            }
            None => {
                self.global.remove(id);
            }
        }
    }

    /// 出力専用のlayerを設定する (None=専用定義を削除しglobalへ戻す)。
    pub(crate) fn set_for_output(&mut self, output: &str, id: &str, spec: Option<LayerSpec>) {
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
        if map.len() >= MAX_LAYERS && !map.contains_key(id) {
            tracing::warn!("layer: too many per-output layers (max {MAX_LAYERS})");
            return;
        }
        map.insert(id.to_string(), spec);
    }

    /// 設定リロード時など、source policyを初期化する。
    pub(crate) fn reset(&mut self) {
        self.global.clear();
        self.per_output.clear();
    }

    /// 指定出力で有効になるlayer定義 (出力専用 → 全出力共通 の順)。
    ///
    /// 並び順は z-order (大きいほど前面)、同zならid順。
    pub(crate) fn effective_specs(&self, output: &str) -> Vec<LayerSpec> {
        let mut specs: Vec<LayerSpec> = Vec::new();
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

    /// 出力名 → 専用layerのid一覧 (観測用)。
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

    /// global layerのid一覧 (観測用)。
    pub(crate) fn global_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.global.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// layer定義を検証する。anchor/thicknessの上限を正規化する。
    pub(crate) fn normalize(mut spec: LayerSpec) -> LayerSpec {
        spec.size = spec.size.clamp(1, MAX_LAYER_SIZE);
        spec
    }
}

/// layer の描画領域 (transform前のsource physical px) を求める。
///
/// 出力のoverlayと同じ座標系 (mode物理サイズ) を使い、layerの厚みは
/// logical px から出力scaleで物理pxへ変換する。出力に収まらない厚さは
/// 出力サイズでclipする。
pub(crate) fn layer_rect(
    spec: &LayerSpec,
    physical: Size<i32, Physical>,
    scale: f64,
) -> Option<Rectangle<i32, Physical>> {
    let w = physical.w.max(1);
    let h = physical.h.max(1);
    let thickness = ((spec.size as f64) * scale).round().max(1.0) as i32;
    let (loc, size) = match spec.anchor {
        LayerAnchor::Top => ((0, 0), (w, thickness.min(h))),
        LayerAnchor::Bottom => ((0, (h - thickness).max(0)), (w, thickness.min(h))),
        LayerAnchor::Left => ((0, 0), (thickness.min(w), h)),
        LayerAnchor::Right => (((w - thickness).max(0), 0), (thickness.min(w), h)),
    };
    if size.0 <= 0 || size.1 <= 0 {
        return None;
    }
    Some(Rectangle::new(loc.into(), size.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: &str, html: &str, z: i32) -> LayerSpec {
        LayerSpec {
            id: id.to_string(),
            html: html.to_string(),
            anchor: LayerAnchor::Top,
            size: 34,
            input: true,
            z,
        }
    }

    #[test]
    fn anchor_parsing_is_case_insensitive_and_rejects_unknown() {
        assert_eq!(LayerAnchor::parse("TOP"), Some(LayerAnchor::Top));
        assert_eq!(LayerAnchor::parse(" bottom "), Some(LayerAnchor::Bottom));
        assert_eq!(LayerAnchor::parse("left"), Some(LayerAnchor::Left));
        assert_eq!(LayerAnchor::parse("right"), Some(LayerAnchor::Right));
        assert_eq!(LayerAnchor::parse("center"), None);
        assert_eq!(LayerAnchor::Top.as_str(), "top");
    }

    #[test]
    fn per_output_overrides_global_and_falls_back_on_removal() {
        let mut state = LayerState::default();
        state.set_global("bar", Some(spec("bar", "<b>global</b>", 0)));
        // 専用定義はglobalを上書きする。
        state.set_for_output("HDMI", "bar", Some(spec("bar", "<b>hdmi</b>", 0)));
        let specs = state.effective_specs("HDMI");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].html, "<b>hdmi</b>");

        // 専用定義を削除するとglobalへ戻る。
        state.set_for_output("HDMI", "bar", None);
        let specs = state.effective_specs("HDMI");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].html, "<b>global</b>");
    }

    #[test]
    fn per_output_only_layer_applies_to_that_output() {
        let mut state = LayerState::default();
        state.set_for_output("HDMI", "dock", Some(spec("dock", "<i>dock</i>", 0)));
        assert_eq!(state.effective_specs("HDMI").len(), 1);
        assert!(state.effective_specs("eDP").is_empty());
    }

    #[test]
    fn empty_html_disables_the_layer_for_that_output() {
        let mut state = LayerState::default();
        state.set_global("bar", Some(spec("bar", "<b>global</b>", 0)));
        state.set_for_output("HDMI", "bar", Some(spec("bar", "  ", 0)));
        assert!(state.effective_specs("HDMI").is_empty());
        assert_eq!(state.effective_specs("eDP").len(), 1);
    }

    #[test]
    fn specs_are_ordered_by_z_then_id() {
        let mut state = LayerState::default();
        state.set_global("b", Some(spec("b", "<b>b</b>", 1)));
        state.set_global("a", Some(spec("a", "<b>a</b>", 1)));
        state.set_global("front", Some(spec("front", "<b>f</b>", 5)));
        let specs = state.effective_specs("eDP");
        let ids: Vec<&str> = specs.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "front"]);
    }

    #[test]
    fn global_layer_limit_is_enforced() {
        let mut state = LayerState::default();
        for i in 0..MAX_LAYERS {
            state.set_global(
                &format!("l{i}"),
                Some(spec(&format!("l{i}"), "<b>x</b>", 0)),
            );
        }
        state.set_global("overflow", Some(spec("overflow", "<b>x</b>", 0)));
        assert!(!state.global_ids().contains(&"overflow".to_string()));
        assert_eq!(state.global_ids().len(), MAX_LAYERS);
    }

    #[test]
    fn size_is_clamped() {
        let mut s = spec("bar", "<b>x</b>", 0);
        s.size = 0;
        let s = LayerState::normalize(s);
        assert_eq!(s.size, 1);
        let mut s = spec("bar", "<b>x</b>", 0);
        s.size = 10_000;
        let s = LayerState::normalize(s);
        assert_eq!(s.size, MAX_LAYER_SIZE);
    }

    #[test]
    fn per_output_layer_limit_is_enforced() {
        let mut state = LayerState::default();
        for i in 0..MAX_LAYERS {
            state.set_for_output(
                "HDMI",
                &format!("l{i}"),
                Some(spec(&format!("l{i}"), "<b>x</b>", 0)),
            );
        }
        state.set_for_output("HDMI", "overflow", Some(spec("overflow", "<b>x</b>", 0)));
        let ids = state.per_output_ids();
        let hdmi = ids.get("HDMI").expect("hdmi layers");
        assert!(!hdmi.contains(&"overflow".to_string()));
        assert_eq!(hdmi.len(), MAX_LAYERS);
    }

    #[test]
    fn layer_rect_uses_anchor_and_logical_thickness() {
        let physical = Size::<i32, Physical>::new(1920, 1080);
        // scale 1.0 のとき logical px == physical px。
        let mut s = spec("bar", "<b>x</b>", 0);
        s.anchor = LayerAnchor::Top;
        s.size = 40;
        let rect = layer_rect(&s, physical, 1.0).expect("top layer");
        assert_eq!(rect.loc.x, 0);
        assert_eq!(rect.loc.y, 0);
        assert_eq!(rect.size.w, 1920);
        assert_eq!(rect.size.h, 40);

        s.anchor = LayerAnchor::Bottom;
        let rect = layer_rect(&s, physical, 1.0).expect("bottom layer");
        assert_eq!(rect.loc.y, 1040);
        assert_eq!(rect.size.h, 40);

        s.anchor = LayerAnchor::Left;
        s.size = 64;
        let rect = layer_rect(&s, physical, 1.0).expect("left layer");
        assert_eq!(rect.loc.x, 0);
        assert_eq!(rect.loc.y, 0);
        assert_eq!(rect.size.w, 64);
        assert_eq!(rect.size.h, 1080);

        s.anchor = LayerAnchor::Right;
        let rect = layer_rect(&s, physical, 1.0).expect("right layer");
        assert_eq!(rect.loc.x, 1856);
        assert_eq!(rect.size.w, 64);
    }

    #[test]
    fn layer_rect_scales_thickness_and_clips_to_output() {
        let physical = Size::<i32, Physical>::new(1920, 1080);
        let mut s = spec("bar", "<b>x</b>", 0);
        s.anchor = LayerAnchor::Top;
        s.size = 30;
        // fractional scale では logical px を物理pxへ変換する。
        let rect = layer_rect(&s, physical, 1.5).expect("scaled layer");
        assert_eq!(rect.size.h, 45);

        // 出力より厚いlayerは出力サイズでclipする。
        s.size = 4000;
        let rect = layer_rect(&s, physical, 1.0).expect("clipped layer");
        assert_eq!(rect.size.h, 1080);
    }
}
