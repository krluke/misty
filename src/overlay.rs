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
    /// 直近に「detach済み出力のsourceを保持している」と報告した出力名。
    ///
    /// 保持対象は出力の插抜以外では変化しない。毎ループ同じ集合をログへ
    /// 書くとログが膨れ上がるため、変更検知に使う。
    last_retained: Vec<String>,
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
    /// Previous pixmap bytes for dirty-rectangle detection (R-1).
    pub(crate) last_pixels: Option<Vec<u8>>,
    /// Bounding box of pixels differing from the previous frame (physical px).
    pub(crate) last_diff: Option<(i32, i32, i32, i32)>,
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
        self.last_retained.clear();
    }

    /// 存在しなくなった出力の source override は**捨てない**。
    ///
    /// unplug/replugで同じ出力名へ戻ったときに、以前の専用overlayを同じ
    /// sceneへ再適用するため。detachされた出力のscene/DOM/textureの破棄は
    /// [`crate::ui::scene::UiSceneRegistry::sync_outputs`] が担当する。
    ///
    /// 戻り値は detach済み出力に残っている per-output source の出力名一覧。
    /// 前回から集合が変わらないときは `None` を返す (呼び出し側はログを
    /// 出さない)。毎ループで同じ集合をログへ書かないための変更検知。
    ///
    /// 呼び出しは [`crate::state::NexusState::prepare_ui_scenes`] のみ。
    /// 出力集合変化の共有chokepointにすることで、headless backendでも
    /// 同じ経路を通り、headless E2Eで回帰を検出できる。
    pub(crate) fn on_outputs_changed(&mut self, live: &[String]) -> Option<Vec<String>> {
        let mut retained: Vec<String> = self
            .per_output
            .keys()
            .filter(|name| !live.iter().any(|live| live == *name))
            .cloned()
            .collect();
        retained.sort();
        if retained == self.last_retained {
            // 保持対象は変化していない。ログスパム防止のため報告しない。
            return None;
        }
        self.last_retained = retained.clone();
        Some(retained)
    }

    /// 指定出力へ適用する source。出力専用 → 全出力共通の順。
    pub(crate) fn source_for_output(&self, output: &str) -> Option<&str> {
        self.per_output
            .get(output)
            .map(String::as_str)
            .or(self.custom.as_deref())
    }

    /// per-output source policyを持つ出力名 (観測用)。
    ///
    /// detach済み出力のentryも含む。source policyは出力のdetachで消さない。
    pub(crate) fn per_output_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.per_output.keys().cloned().collect();
        names.sort();
        names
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
    fn output_set_change_keeps_per_output_sources() {
        // unplug/replugで同じ出力名へ戻ったときに、以前の専用overlayを
        // 再適用できる。detachされた出力のsource policyは消さない。
        let mut st = OverlayState::default();
        st.set_for_output("A", Some("<span>A</span>".into()));
        st.set_for_output("B", Some("<span>B</span>".into()));
        // Bは未接続の出力名。設定時点で存在しなくても保持する。
        let retained = st.on_outputs_changed(&["A".to_string()]);
        assert_eq!(retained, Some(vec!["B".to_string()]));
        assert_eq!(st.source_for_output("A"), Some("<span>A</span>"));
        assert_eq!(st.source_for_output("B"), Some("<span>B</span>"));
        // Bが再接続したら、専用overlayがそのまま適用される。
        let retained = st.on_outputs_changed(&["A".to_string(), "B".to_string()]);
        assert_eq!(retained, Some(Vec::new()));
        assert_eq!(st.source_for_output("B"), Some("<span>B</span>"));
    }

    #[test]
    fn retained_sources_are_reported_only_when_the_set_changes() {
        // 保持対象は出力の插抜以外では変化しない。毎ループで同じ集合を
        // 報告すると、ログが毎フレーム書かれて膨れ上がる (実機では
        // 3時間で149MB / 81万行のログスパム发生过)。
        let mut st = OverlayState::default();
        st.set_for_output("A", Some("<span>A</span>".into()));
        st.set_for_output("B", Some("<span>B</span>".into()));

        // 最初は保持対象 (B) が報告される。
        assert_eq!(
            st.on_outputs_changed(&["A".to_string()]),
            Some(vec!["B".to_string()])
        );
        // 同じ live集合が続いたら二度目以降は報告しない。
        assert_eq!(st.on_outputs_changed(&["A".to_string()]), None);
        assert_eq!(st.on_outputs_changed(&["A".to_string()]), None);

        // Bが再接続して保持対象が空になったら、変化として報告する。
        assert_eq!(
            st.on_outputs_changed(&["A".to_string(), "B".to_string()]),
            Some(Vec::new())
        );
        assert_eq!(
            st.on_outputs_changed(&["A".to_string(), "B".to_string()]),
            None
        );

        // 別の未接続出力の source が追加されたら保持対象が変わる。
        st.set_for_output("C", Some("<span>C</span>".into()));
        assert_eq!(
            st.on_outputs_changed(&["A".to_string(), "B".to_string()]),
            Some(vec!["C".to_string()])
        );
    }

    #[test]
    fn reset_clears_the_reported_retained_sources() {
        let mut st = OverlayState::default();
        st.set_for_output("A", Some("<span>A</span>".into()));
        st.set_for_output("B", Some("<span>B</span>".into()));
        assert_eq!(
            st.on_outputs_changed(&["A".to_string()]),
            Some(vec!["B".to_string()])
        );
        // 設定リロードで policy を消したら保持対象も空になる。
        // (保持対象は空なのでログは出ない。報告も変化なし。)
        st.reset();
        assert_eq!(st.on_outputs_changed(&["A".to_string()]), None);
        assert!(st.per_output_names().is_empty());
    }
}
