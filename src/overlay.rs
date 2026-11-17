//! 内蔵HTMLオーバーレイの状態とテクスチャキャッシュ。
//!
//! 複数出力でも壊れないよう、**描画状態は出力ごとに独立**に持つ。
//! (テクスチャ/内容ハッシュ/アニメ判定を全出力で共有すると、
//!  異なる解像度の出力が2台以上ある場合に「毎回HTMLを再描画する」
//!  「アニメ判定が相互に汚す」という問題が起こる。)

use super::*;

/// 全出力共通のオーバーレイ定義と、出力ごとの描画状態。
#[derive(Default)]
pub(crate) struct OverlayState {
    /// JS指定のオーバーレイHTML (None=内蔵既定)。全出力共通。
    pub(crate) custom: Option<String>,
    /// 出力名ごとの専用オーバーレイHTML (`Nexus.setOverlayFor`)。
    pub(crate) per_output: HashMap<String, String>,
    /// 出力ごとの描画状態 (キー=出力名)。
    pub(crate) outputs: HashMap<String, OutputOverlay>,
}

/// 出力1つ分のオーバーレイ描画状態。
#[derive(Default)]
pub(crate) struct OutputOverlay {
    /// 現在表示中のGPUテクスチャ。
    pub(crate) tex: Option<GlesTexture>,
    /// 前回描画したHTMLのハッシュ (内容不変の再生成スキップ用)。
    pub(crate) html_hash: u64,
    /// 直近に描画した画像の内容ハッシュ (アニメ検出用)。
    pub(crate) framesig: u64,
    /// 再描画が必要か。
    pub(crate) dirty: bool,
    /// この出力の描画カウンタ (既定オーバーレイの時計更新用)。
    pub(crate) frame: u64,
    /// CSSアニメ/トランジション等で内容が変化し続けているか。
    pub(crate) animating: bool,
}

impl OverlayState {
    /// 全出力共通のHTMLを設定する (None=内蔵既定へ戻す)。
    /// 出力ごとの状態は残し、再描画だけを要求する。
    pub(crate) fn set_custom(&mut self, html: Option<String>) {
        self.custom = html;
        self.mark_dirty();
    }

    /// 出力専用のHTMLを設定する (None=その出力の専用を解除)。
    pub(crate) fn set_for_output(&mut self, name: &str, html: Option<String>) {
        match html {
            Some(h) if !h.is_empty() => {
                self.per_output.insert(name.to_string(), h);
            }
            _ => {
                self.per_output.remove(name);
            }
        }
        self.mark_dirty_output(name);
    }

    /// 全出力を再描画対象にする。
    pub(crate) fn mark_dirty(&mut self) {
        for ov in self.outputs.values_mut() {
            ov.dirty = true;
        }
    }

    /// 指定出力だけ再描画対象にする。
    pub(crate) fn mark_dirty_output(&mut self, name: &str) {
        if let Some(ov) = self.outputs.get_mut(name) {
            ov.dirty = true;
        }
    }

    /// 設定リロード時など，全部初期化する。
    pub(crate) fn reset(&mut self) {
        self.custom = None;
        self.per_output.clear();
        self.outputs.clear();
    }

    /// いずれかの出力がアニメーション中か (連続描画の判定)。
    pub(crate) fn any_animating(&self) -> bool {
        self.outputs.values().any(|o| o.animating)
    }

    /// 描画済みテクスチャがあるか (入力のオーバーレイ操作判定用)。
    pub(crate) fn has_texture(&self) -> bool {
        self.outputs.values().any(|o| o.tex.is_some())
    }

    /// 存在しなくなった出力の状態を捨てる (出力の挿抜時)。
    pub(crate) fn prune(&mut self, live: &[String]) {
        self.outputs.retain(|k, _| live.iter().any(|l| l == k));
        self.per_output.retain(|k, _| live.iter().any(|l| l == k));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_output_state_is_independent() {
        let mut st = OverlayState::default();
        st.outputs.insert(
            "A".into(),
            OutputOverlay {
                dirty: true,
                ..Default::default()
            },
        );
        st.outputs.insert(
            "B".into(),
            OutputOverlay {
                dirty: false,
                ..Default::default()
            },
        );
        // 出力Aだけをdirtyにする → BはDirtyにならない (相互に影響しない)。
        st.mark_dirty_output("A");
        assert!(st.outputs["A"].dirty);
        assert!(!st.outputs["B"].dirty);
        // 全出力dirtyは両方へ効く。
        st.mark_dirty();
        assert!(st.outputs["A"].dirty && st.outputs["B"].dirty);
    }

    #[test]
    fn per_output_html_is_separate_from_global() {
        let mut st = OverlayState::default();
        st.set_custom(Some("<span>global</span>".into()));
        st.set_for_output("A", Some("<span>A</span>".into()));
        assert_eq!(st.custom.as_deref(), Some("<span>global</span>"));
        assert_eq!(
            st.per_output.get("A").map(|s| s.as_str()),
            Some("<span>A</span>")
        );
        assert!(!st.per_output.contains_key("B"));
        // 解除すると専用だけ消え、全体は残る。
        st.set_for_output("A", None);
        assert!(!st.per_output.contains_key("A"));
        assert!(st.custom.is_some());
    }

    #[test]
    fn any_animating_aggregates_outputs() {
        let mut st = OverlayState::default();
        assert!(!st.any_animating());
        st.outputs.insert(
            "A".into(),
            OutputOverlay {
                animating: true,
                ..Default::default()
            },
        );
        assert!(st.any_animating());
    }

    #[test]
    fn prune_drops_removed_outputs() {
        let mut st = OverlayState::default();
        st.outputs.insert("A".into(), OutputOverlay::default());
        st.outputs.insert("B".into(), OutputOverlay::default());
        st.set_for_output("A", Some("<span>A</span>".into()));
        st.prune(&["A".to_string()]);
        assert!(st.outputs.contains_key("A"));
        assert!(!st.outputs.contains_key("B"));
        assert!(st.per_output.contains_key("A"));
    }
}
