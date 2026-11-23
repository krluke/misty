//! 内蔵HTMLオーバーレイの source policy。
//!
//! HTML ソース (全体/出力別) だけをここに保持する。DOM engine、hover/focus、
//! scroll、texture、hash、アニメ状態は出力ごとの [`crate::ui::scene::UiScene`] が
//! 所有します。

use super::*;

/// 全出力共通のオーバーレイ定義と、出力ごとの source override。
#[derive(Default)]
pub(crate) struct OverlayState {
    /// JS指定のオーバーレイHTML (None=内蔵既定)。全出力共通。
    pub(crate) custom: Option<String>,
    /// 出力名ごとの専用オーバーレイHTML (`Nexus.setOverlayFor`)。
    pub(crate) per_output: HashMap<String, String>,
}

/// 出力1つ分のオーバーレイ描画状態。
///
/// source policy ではなく [`crate::ui::scene::UiScene`] が所有する。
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
    pub(crate) fn set_custom(&mut self, html: Option<String>) {
        self.custom = html.filter(|html| !html.is_empty());
    }

    /// 出力専用のHTMLを設定する (None/空文字=その出力の専用を解除)。
    pub(crate) fn set_for_output(&mut self, name: &str, html: Option<String>) {
        match html.filter(|html| !html.is_empty()) {
            Some(html) => {
                self.per_output.insert(name.to_string(), html);
            }
            None => {
                self.per_output.remove(name);
            }
        }
    }

    /// 設定リロード時など、source policyを初期化する。
    pub(crate) fn reset(&mut self) {
        self.custom = None;
        self.per_output.clear();
    }

    /// 存在しなくなった出力の source override を捨てる。
    pub(crate) fn prune(&mut self, live: &[String]) {
        self.per_output
            .retain(|name, _| live.iter().any(|live| live == name));
    }

    /// 指定出力へ適用する source。出力専用 → 全出力共通の順。
    pub(crate) fn source_for_output(&self, output: &str) -> Option<&str> {
        self.per_output
            .get(output)
            .map(String::as_str)
            .or(self.custom.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_output_source_is_separate_from_global() {
        let mut st = OverlayState::default();
        st.set_custom(Some("<span>global</span>".into()));
        st.set_for_output("A", Some("<span>A</span>".into()));
        assert_eq!(st.custom.as_deref(), Some("<span>global</span>"));
        assert_eq!(st.source_for_output("A"), Some("<span>A</span>"));
        assert_eq!(st.source_for_output("B"), Some("<span>global</span>"));
        assert!(!st.per_output.contains_key("B"));

        // 空文字とNoneは同じ「専用overrideを解除」を意味する。
        st.set_for_output("A", Some(String::new()));
        assert!(!st.per_output.contains_key("A"));
        assert_eq!(st.source_for_output("A"), Some("<span>global</span>"));
    }

    #[test]
    fn empty_global_source_falls_back_to_builtin() {
        let mut st = OverlayState::default();
        st.set_custom(Some(String::new()));
        assert!(st.custom.is_none());
        assert!(st.source_for_output("A").is_none());
    }

    #[test]
    fn prune_drops_removed_output_override() {
        let mut st = OverlayState::default();
        st.set_for_output("A", Some("<span>A</span>".into()));
        st.set_for_output("B", Some("<span>B</span>".into()));
        st.prune(&["A".to_string()]);
        assert!(st.per_output.contains_key("A"));
        assert!(!st.per_output.contains_key("B"));
    }
}
