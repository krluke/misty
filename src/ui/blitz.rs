//! Blitz ベースの UI エンジン。
//!
//! HTML を `blitz-html` でパース → `blitz-dom`(Stylo/Taffy) でスタイル解決・
//! レイアウト → `blitz-paint` で anyrender 描画命令 → `anyrender_vello_cpu`
//! (純Rust CPU) で RGBA8 にラスタライズする。

use std::num::NonZeroUsize;

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{
    ns, BaseDocument, Document as _, DocumentConfig, LocalName, NodeData, NodeId, QualName,
    ScrollBehavior,
};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::events::{BlitzImeEvent, BlitzKeyEvent, KeyState, UiEvent};
use blitz_traits::shell::{ColorScheme, Viewport};
use keyboard_types::{Code, Key, Location, Modifiers, NamedKey};

use super::assets::{FailedAssets, LocalNet};
use super::{
    UiElementEvent, UiEngine, UiFrame, UiHit, UiHover, UiImeEvent, UiKey, UiMods, UiNamedKey,
    UiSemantics,
};

/// 相対URLの解決先 base URI のフォールバック。
///
/// `/ui/` 名前空間 (テンプレート `ui/`・共有 `_shared/` 等) を指す。
/// base URI を設定しないとBlitzの `resolve_url` が data: URL に対してpanicし、
/// `<img src="foo.png">` ひとつで scene ごと壊れるため。
const FALLBACK_BASE_URL: &str = "file:///ui/";

pub struct BlitzEngine {
    doc: Option<HtmlDocument>,
    width: u32,
    height: u32,
    scale: f64,
    /// 相対URLの解決に使う base URI (テンプレートの index.html など)。
    base_url: Option<String>,
    /// アセット探索ルートの上書き (既定はテンプレート/共有ルート)。
    ///
    /// `None` のときは実行時のテンプレート設定から算出する。
    /// テストでは一時ディレクトリを探索ルートとして差し込む。
    asset_roots: Option<Vec<std::path::PathBuf>>,
    /// 読み込みに失敗したアセットURL (scene-local)。
    ///
    /// Blitz は background/mask 画像の失敗を要素へ伝播しないので、
    /// ローダー側の記録で「壊れた画像」を判定する。
    failures: FailedAssets,
    /// CSSアニメーションに渡す時刻の基準 (set_htmlごとにリセット)。
    start: std::time::Instant,
    /// 直近に読み込んだHTML (同一なら文書を再利用してアニメを進める)。
    last_html: Option<String>,
    /// 直近の `render()` の所要時間 (ms)。診断用。
    render_ms: f64,
    /// 描画先 (vello_cpu)。サイズ変更時のみ作り直す (画像キャッシュを維持)。
    renderer: Option<(VelloCpuImageRenderer, u32, u32)>,
    /// 最後に enter した `data-misty` 要素 (enter/leave の差分検出用)。
    hover: Option<NodeId>,
    /// 現在フォーカス中の要素 (focus/blur の差分検出用)。
    focus: Option<NodeId>,
    /// `handle_key` が生成した要素イベント (Enter/Space による click)。
    pending_key_events: Vec<UiElementEvent>,
    /// Brief grace window for restoring focus across transient document
    /// rebuilds (for example async config reload: reset -> default -> new HTML).
    pending_focus: Option<(FocusSnapshot, std::time::Instant)>,
    focus_grace_until: Option<std::time::Instant>,
    /// テーマの CSS custom property 宣言 (document 先頭に注入する)。
    ///
    /// 空文字なら注入しない。変更すると既存 document は古くなるため、
    /// `last_html` を落として次の `ensure_html` で作り直させる。
    theme_css: String,
}

impl Default for BlitzEngine {
    fn default() -> Self {
        Self {
            doc: None,
            width: 0,
            height: 0,
            scale: 1.0,
            base_url: None,
            asset_roots: None,
            failures: FailedAssets::default(),
            start: std::time::Instant::now(),
            last_html: None,
            render_ms: 0.0,
            renderer: None,
            hover: None,
            focus: None,
            pending_key_events: Vec::new(),
            pending_focus: None,
            focus_grace_until: None,
            theme_css: String::new(),
        }
    }
}

impl BlitzEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 相対資産を解決する base URI を設定する (テンプレート読み込み時に使う)。
    ///
    /// base URI が変わった場合、既存 document の相対URL解決結果も古くなるため、
    /// 次回 `ensure_html` で document を作り直させる。
    pub fn set_base_url(&mut self, base: Option<String>) {
        if self.base_url != base {
            self.base_url = base;
            self.last_html = None;
        }
    }

    /// アセット探索ルートを差し替える (テスト用)。
    ///
    /// `None` へ戻すと実行時のテンプレート設定から算出する。
    #[cfg(test)]
    pub(crate) fn set_asset_roots(&mut self, roots: Option<Vec<std::path::PathBuf>>) {
        if self.asset_roots != roots {
            self.asset_roots = roots;
            self.last_html = None;
        }
    }

    /// アセット探索ルート (テンプレートの `ui/`、共有 `_shared/` 等)。
    fn resolve_asset_roots(&self) -> Vec<std::path::PathBuf> {
        if let Some(roots) = &self.asset_roots {
            return roots.clone();
        }
        let mut roots = crate::js::ui_search_roots();
        if let Some(t) = crate::js::active_template() {
            roots.push(t.dir);
        }
        roots
    }

    /// テーマの CSS custom property 宣言を設定する。
    ///
    /// 値は document 先頭に注入する HTML 断片 (通常は `<style>...</style>`)。
    /// 変更された場合、既存 document は古いテーマの custom property を
    /// 掴んだままになるため `last_html` を落として作り直しさせる。
    /// 戻り値は「変更されたか」。
    pub fn set_theme_css(&mut self, css: &str) -> bool {
        if self.theme_css == css {
            return false;
        }
        self.theme_css = css.to_string();
        self.last_html = None;
        true
    }

    /// 現在注入されているテーマ CSS (回帰テスト用)。
    #[cfg(test)]
    pub(crate) fn theme_css(&self) -> &str {
        &self.theme_css
    }

    /// HTML と viewport が同じなら document を再利用して `false`、
    /// 変更された場合だけ新しい document を作って `true` を返す。
    pub fn ensure_html(
        &mut self,
        html: &str,
        width: u32,
        height: u32,
        scale: f64,
    ) -> anyhow::Result<bool> {
        let unchanged = self.doc.is_some()
            && self.last_html.as_deref() == Some(html)
            && self.width == width.max(1)
            && self.height == height.max(1)
            && self.scale == scale;
        if unchanged {
            return Ok(false);
        }
        self.set_html(html, width, height, scale)?;
        Ok(true)
    }

    /// 現在の document を保持しているか。
    pub fn has_document(&self) -> bool {
        self.doc.is_some()
    }

    /// scene に読み込まれた画像資源のサマリ (デバッグ用)。
    ///
    /// `<img>` と `background-image` / `mask-image` の読み込み状況を返す。
    /// decode 済みかどうかは kind (`raster`/`svg`) と寸法で見分ける。
    pub(crate) fn image_summary(&self) -> Vec<UiImageInfo> {
        let Some(doc) = self.doc.as_ref() else {
            return Vec::new();
        };
        let mut out: Vec<UiImageInfo> = Vec::new();
        let mut stack = vec![doc.root_node().id];
        while let Some(id) = stack.pop() {
            let Some(node) = doc.get_node(id) else {
                continue;
            };
            if let Some(element) = node.element_data() {
                let src = element.attr(blitz_dom::LocalName::from("src"));
                match element.image_data() {
                    Some(data) => {
                        out.push(image_info(src.unwrap_or_default(), data));
                    }
                    None => {
                        // `<img>` が要求されたが画像データが無い場合。
                        // ローダーが失敗を記録していれば error、
                        // そうでなければ読み込み中 (loading)。
                        // (失敗しても scene 自体は生き残る)
                        if element.name.local == *"img" {
                            if let Some(src) = src {
                                let src = src.to_string();
                                let kind = if self.failures.contains(&src) {
                                    "error"
                                } else {
                                    "loading"
                                };
                                out.push(UiImageInfo {
                                    url: src,
                                    kind,
                                    width: 0,
                                    height: 0,
                                });
                            }
                        }
                    }
                }
                for resource in element.background_images.iter().flatten() {
                    out.push(self.resource_image_info(resource));
                }
                for resource in element.mask_images.iter().flatten() {
                    out.push(self.resource_image_info(resource));
                }
            }
            for child in node.children.iter().rev() {
                stack.push(*child);
            }
        }
        out
    }

    /// `background-image` / `mask-image` の読み込み状況をサマリへ変換する。
    ///
    /// Blitz は background/mask 画像の失敗を要素へ伝播しない (status が
    /// `Loading` のまま) なので、ローダー側の失敗記録も見て `error` とする。
    fn resource_image_info(&self, resource: &blitz_dom::node::ImageResourceData) -> UiImageInfo {
        use blitz_dom::node::Status;
        let mut info = image_info(resource.url.as_str(), &resource.image);
        let failed = self.failures.contains(resource.url.as_str());
        match resource.status {
            Status::Error => {
                info.kind = "error";
                info.width = 0;
                info.height = 0;
            }
            Status::Loading => {
                info.kind = if failed { "error" } else { "loading" };
                info.width = 0;
                info.height = 0;
            }
            Status::Ok => {}
        }
        info
    }

    /// interactive scene の canonical viewport (physical px, scale)。
    pub(crate) fn viewport(&self) -> (u32, u32, f64) {
        (self.width, self.height, self.scale)
    }

    /// DOM 上で focus されている要素があるか。
    pub fn has_focus(&self) -> bool {
        self.focused_node_id().is_some()
    }

    /// Allow focus restoration to survive transient intermediate documents
    /// during a config reload. Explicit source/theme rebuilds without this
    /// window still clear focus when the focused identity disappears.
    pub(crate) fn arm_focus_restore_grace(&mut self) {
        self.focus_grace_until = Some(std::time::Instant::now() + FOCUS_RESTORE_GRACE);
    }

    fn focus_grace_active(&self, now: std::time::Instant) -> bool {
        self.focus_grace_until.is_some_and(|until| now <= until)
    }

    /// Whether an element focus is temporarily pending restoration across
    /// document rebuilds within the grace window.
    pub(crate) fn has_pending_focus(&self) -> bool {
        let now = std::time::Instant::now();
        self.pending_focus
            .as_ref()
            .is_some_and(|(_, at)| now.duration_since(*at) <= FOCUS_RESTORE_GRACE)
            && self.focus_grace_active(now)
    }

    pub(crate) fn has_focus_or_pending(&self) -> bool {
        self.has_focus() || self.has_pending_focus()
    }

    /// 実際にfocusされているNodeId。
    ///
    /// Blitzの `get_focussed_node_id()` は未focus時にrootへfallbackするため、
    /// FOCUS stateを持つnodeだけを採用する。
    pub(crate) fn focused_node_id(&self) -> Option<NodeId> {
        let doc = self.doc.as_ref()?;
        actual_focus_id(doc)
    }

    /// focused text inputのIME compositionを同期的に解除する。
    ///
    /// focus変更は古いIME targetのtransactionをdropするだけでは不十分で、
    /// 旧editorへ表示されたpreeditも残らないよう、target失效前にclearする。
    pub(crate) fn clear_ime_composition(&mut self) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Some(id) = actual_focus_id(doc) else {
            return false;
        };
        let mut cleared = false;
        doc.with_text_input(id, |mut driver| {
            if driver.editor.raw_compose().is_some() {
                driver.clear_compose();
                cleared = true;
            }
        });
        cleared
    }

    /// フォーカス中のテキスト入力の現在の文字列を返す。
    pub fn focused_text(&self) -> Option<String> {
        let doc = self.doc.as_ref()?;
        let id = focused_enabled_text_input_id(doc)?;
        let node = doc.get_node(id)?;
        let data = node.element_data()?.text_input_data()?;
        Some(data.editor.raw_text().to_string())
    }

    /// セレクタに一致する要素のスクロール量 `(x, y)` を CSS px で返す。
    #[cfg(test)]
    pub fn element_scroll_offset(&self, selector: &str) -> Option<(f64, f64)> {
        let doc = self.doc.as_ref()?;
        let id = doc.query_selector(selector).ok()??;
        let node = doc.get_node(id)?;
        let offset = node.scroll_offset();
        Some((offset.x, offset.y))
    }

    /// 現在の document を描画して premultiplied RGBA8 の Pixmap を返す。
    ///
    /// interactive scene の document lifecycle は registry が所有するため、
    /// このAPIはdocumentの生成・置換を行わない。
    pub fn render_current(&mut self) -> Option<tiny_skia::Pixmap> {
        let frame = self.render().ok()?;
        Self::to_pixmap(frame)
    }

    /// HTML を描画して premultiplied RGBA8 の Pixmap を返す (失敗時 None)。
    /// 既存のオーバーレイ経路 (tiny_skia::Pixmap) にそのまま載せるための便宜API。
    pub fn render_html(
        &mut self,
        html: &str,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Option<tiny_skia::Pixmap> {
        // HTML/viewport が変わった時だけ文書を作り直す。同一なら文書を保持し、
        // render() 内で時刻を進めてCSSアニメーションを継続させる。
        let unchanged = self.last_html.as_deref() == Some(html)
            && self.width == width
            && self.height == height
            && self.scale == scale;
        if !unchanged && self.set_html(html, width, height, scale).is_err() {
            return None;
        }
        let frame = self.render().ok()?;
        Self::to_pixmap(frame)
    }

    fn to_pixmap(frame: UiFrame) -> Option<tiny_skia::Pixmap> {
        let size = tiny_skia::IntSize::from_wh(frame.width, frame.height)?;
        tiny_skia::Pixmap::from_vec(frame.rgba, size)
    }

    /// タイトルバー (幅 w, 高さ TITLEBAR_H) を描く。
    pub fn render_titlebar(&mut self, w: u32, title: &str) -> Option<tiny_skia::Pixmap> {
        let h = crate::TITLEBAR_H as u32;
        let w = w.max(1);
        let text = if title.is_empty() {
            "(untitled)"
        } else {
            title
        };
        let text = text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let html = format!(
            "<html><body style=\"margin:0\">\
             <div style=\"display:flex;flex-direction:column;justify-content:center;\
             height:{h}px;padding:0 10px;background:#1a2138;color:#e8ecf8;\
             font-size:13px;font-weight:bold;overflow:hidden\">{text}</div>\
             </body></html>"
        );
        self.render_html(&html, w, h, 1.0)
    }
}

impl BlitzEngine {
    /// 物理pxを文書のCSS pxへ変換する (viewport は物理px + scale)。
    fn css_coords(&self, x: f32, y: f32) -> (f32, f32) {
        let s = self.scale.max(f64::EPSILON) as f32;
        (x / s, y / s)
    }

    /// `data-misty` 要素のイベントを組み立てる。
    fn element_event(
        &self,
        kind: &'static str,
        node: NodeId,
        x: f32,
        y: f32,
    ) -> Option<UiElementEvent> {
        let doc = self.doc.as_ref()?;
        let n = doc.get_node(node)?;
        let el = n.element_data()?;
        Some(UiElementEvent {
            kind,
            tag: el.name.local.to_string(),
            id: el.id.as_ref().map(|a| a.to_string()),
            x,
            y,
        })
    }

    /// `(x, y)` (物理px) にある要素をヒットテストする。
    /// `data-misty` 要素の子を指した場合も、その祖先を interactive として返す。
    pub fn hit(&self, x: f32, y: f32) -> Option<UiHit> {
        let doc = self.doc.as_ref()?;
        let (cx, cy) = self.css_coords(x, y);
        let hr = doc.hit(cx, cy)?;
        let misty = doc.closest(hr.node_id, "[data-misty]").ok().flatten();
        let target = misty.unwrap_or(hr.node_id);
        let node = doc.get_node(target)?;
        let el = node.element_data();
        let (tag, id) = match el {
            Some(el) => (
                el.name.local.to_string(),
                el.id.as_ref().map(|a| a.to_string()),
            ),
            None => (String::new(), None),
        };
        Some(UiHit {
            tag,
            id,
            x: hr.x,
            y: hr.y,
            interactive: misty.is_some(),
        })
    }

    /// ポインタ位置のホバーを更新する。`:hover` の CSS 反映と
    /// `data-misty` 要素の enter/leave イベントを行う。
    pub fn hover_to(&mut self, px: f32, py: f32) -> UiHover {
        let mut out = UiHover::default();
        let (x, y) = self.css_coords(px, py);
        let (old, new, changed) = {
            let Some(doc) = self.doc.as_mut() else {
                return out;
            };
            let changed = doc.set_hover_to(x, y);
            let new = doc
                .get_hover_node_id()
                .and_then(|id| doc.closest(id, "[data-misty]").ok().flatten());
            (self.hover, new, changed)
        };
        out.changed = changed;
        if old == new {
            return out;
        }
        self.hover = new;
        if let Some(o) = old {
            out.events.extend(self.element_event("leave", o, x, y));
        }
        if let Some(n) = new {
            out.events.extend(self.element_event("enter", n, x, y));
        }
        out
    }

    /// ポインタ位置の `data-misty` 要素へフォーカスを移す (`:focus` を反映)。
    pub fn focus_at(&mut self, px: f32, py: f32) -> Vec<UiElementEvent> {
        let mut out = Vec::new();
        let (x, y) = self.css_coords(px, py);
        let (target, disabled) = {
            let Some(doc) = self.doc.as_ref() else {
                return out;
            };
            let Some(hr) = doc.hit(x, y) else {
                return out;
            };
            let target = doc.closest(hr.node_id, "[data-misty]").ok().flatten();
            let disabled = target
                .and_then(|id| doc.get_node(id))
                .and_then(|node| node.element_data())
                .map(|element| element.has_attr(LocalName::from("disabled")))
                .unwrap_or(false);
            (target, disabled)
        };
        let Some(target) = target else {
            return out;
        };
        if disabled {
            return out;
        }
        self.pending_focus = None;
        self.focus_grace_until = None;
        let old = self.focused_node_id();
        if old != Some(target) {
            // 旧inputのpreeditを残さないよう、focus移動前に解除する。
            self.clear_ime_composition();
        }
        let changed = {
            let Some(doc) = self.doc.as_mut() else {
                return out;
            };
            doc.set_focus_to(target)
        };
        let new = self.focused_node_id();
        self.focus = new;
        if !changed || old == new {
            return out;
        }
        if let Some(old) = old {
            out.extend(self.element_event("blur", old, x, y));
        }
        out.extend(self.element_event("focus", target, x, y));
        out
    }

    /// 現在の hover を解除する (leave イベントを返す)。
    pub fn clear_hover_ui(&mut self) -> UiHover {
        let old = self.hover.take();
        let changed = self
            .doc
            .as_mut()
            .map(|doc| doc.clear_hover())
            .unwrap_or(false);
        let mut out = UiHover {
            changed,
            ..Default::default()
        };
        if let Some(old) = old {
            out.events
                .extend(self.element_event("leave", old, 0.0, 0.0));
        }
        out
    }

    /// フォーカスを解除する (blur イベントを返す)。
    pub fn clear_focus_ui(&mut self) -> Option<UiElementEvent> {
        self.pending_focus = None;
        self.focus_grace_until = None;
        let old = self.focused_node_id().or(self.focus);
        // focus無効化前にIME compositionをclearする。
        self.clear_ime_composition();
        if let Some(doc) = self.doc.as_mut() {
            doc.clear_focus();
        }
        self.focus = None;
        self.element_event("blur", old?, 0.0, 0.0)
    }

    /// ポインタ位置の要素をスクロールする (ホイール相当、祖先/ビューポートへ連鎖)。
    /// 変化があれば true (呼び出し側はクライアントへ流さない)。
    pub fn scroll_at(&mut self, px: f32, py: f32, dx: f64, dy: f64) -> bool {
        let (x, y) = self.css_coords(px, py);
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        match doc.hit(x, y) {
            Some(hit) => doc.scroll_node_by_has_changed(hit.node_id, dx, dy, |_| {}),
            None => doc.scroll_viewport_by_has_changed(dx, dy),
        }
    }

    /// セレクタの要素をスクロールする (`Misty.dom.scrollBy`)。
    pub fn dom_scroll(&mut self, selector: &str, dx: f64, dy: f64) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Ok(Some(id)) = doc.query_selector(selector) else {
            return false;
        };
        doc.scroll_by(id, dx, dy, ScrollBehavior::Instant);
        true
    }

    /// セレクタの要素へフォーカスする (`Misty.dom.focus`)。
    pub fn dom_focus(&mut self, selector: &str) -> bool {
        let (id, disabled) = {
            let Some(doc) = self.doc.as_ref() else {
                return false;
            };
            let Ok(Some(id)) = doc.query_selector(selector) else {
                return false;
            };
            let disabled = doc
                .get_node(id)
                .and_then(|node| node.element_data())
                .map(|element| element.has_attr(LocalName::from("disabled")))
                .unwrap_or(false);
            (id, disabled)
        };
        if disabled {
            return false;
        }
        self.pending_focus = None;
        self.focus_grace_until = None;
        let old = self.focused_node_id();
        if old != Some(id) {
            self.clear_ime_composition();
        }
        let changed = {
            let Some(doc) = self.doc.as_mut() else {
                return false;
            };
            doc.set_focus_to(id)
        };
        self.focus = self.focused_node_id();
        changed
    }

    /// 構造DOM mutation後にlayout/paint treeを即時更新する。
    ///
    /// Blitz betaの `set_inner_html` は旧childをNode slabからdropする。
    /// 次の `resolve()` までは親nodeの `paint_children` にdrop済みNodeIdが
    /// 残り、headlessように直後にhit-testすると `Option::unwrap()` panicする。
    /// 入力 routingがmutation直後にもdocumentalyseを使うため、ここでresolveする。
    fn resolve_after_structural_mutation(&mut self) {
        let now = self.start.elapsed().as_secs_f64();
        if let Some(doc) = self.doc.as_mut() {
            doc.resolve(now);
        }
    }

    /// DOM mutation後のcanonical focusをmirrorへ同期する。
    ///
    /// Blitz betaはfocused nodeの削除でcanonical focusを解除するが、disabled
    /// 属性追加ではfocusを保持する。disabled text inputはbrowser相当でfocusを
    /// 解除し、keyboard/IME recipientから外す。
    fn sync_focus_after_mutation(&mut self) -> bool {
        let Some(doc) = self.doc.as_ref() else {
            self.focus = None;
            return false;
        };
        let actual = actual_focus_id(doc);
        let disabled = actual
            .and_then(|id| doc.get_node(id))
            .and_then(|node| node.element_data())
            .map(|element| element.has_attr(LocalName::from("disabled")))
            .unwrap_or(false);
        if disabled {
            // disabled追加後もBlitzはcanonical focusを保持するため、
            // compositionを解除してから明示的にblurする。
            self.clear_ime_composition();
            if let Some(doc) = self.doc.as_mut() {
                doc.clear_focus();
            }
            self.focus = None;
            return true;
        }
        let changed = self.focus != actual;
        self.focus = actual;
        changed
    }

    /// 属性を設定する (`Misty.dom.setAttribute`)。
    pub fn dom_set_attribute(&mut self, selector: &str, name: &str, value: &str) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Ok(Some(id)) = doc.query_selector(selector) else {
            return false;
        };
        let qn = QualName::new(None, ns!(), LocalName::from(name));
        doc.mutate().set_attribute(id, qn, value);
        self.sync_focus_after_mutation();
        true
    }

    /// 属性を削除する (`Misty.dom.removeAttribute`)。
    pub fn dom_remove_attribute(&mut self, selector: &str, name: &str) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Ok(Some(id)) = doc.query_selector(selector) else {
            return false;
        };
        let local = LocalName::from(name);
        let qn = doc
            .get_node(id)
            .and_then(|n| n.element_data())
            .and_then(|el| {
                el.attrs
                    .iter()
                    .find(|a| a.name.local == local)
                    .map(|a| a.name.clone())
            })
            .unwrap_or_else(|| QualName::new(None, ns!(), local.clone()));
        doc.mutate().clear_attribute(id, qn);
        self.sync_focus_after_mutation();
        true
    }

    /// クラスを追加/削除/トグルする。`add` は Some(true)=追加, Some(false)=削除, None=トグル。
    fn modify_class(&mut self, selector: &str, class: &str, add: Option<bool>) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Ok(Some(id)) = doc.query_selector(selector) else {
            return false;
        };
        let local = LocalName::from("class");
        let current = {
            let Some(n) = doc.get_node(id) else {
                return false;
            };
            let Some(el) = n.element_data() else {
                return false;
            };
            el.attr(local.clone()).unwrap_or("").to_string()
        };
        let mut classes: Vec<&str> = current.split_whitespace().collect();
        let has = classes.contains(&class);
        let want_add = add.unwrap_or(!has);
        if want_add == has {
            return false;
        }
        if want_add {
            classes.push(class);
        } else {
            classes.retain(|c| *c != class);
        }
        let value = classes.join(" ");
        let qn = QualName::new(None, ns!(), local);
        doc.mutate().set_attribute(id, qn, &value);
        self.sync_focus_after_mutation();
        true
    }

    pub fn dom_add_class(&mut self, selector: &str, class: &str) -> bool {
        self.modify_class(selector, class, Some(true))
    }

    pub fn dom_remove_class(&mut self, selector: &str, class: &str) -> bool {
        self.modify_class(selector, class, Some(false))
    }

    pub fn dom_toggle_class(&mut self, selector: &str, class: &str) -> bool {
        self.modify_class(selector, class, None)
    }

    /// セレクタに一致する要素へインラインstyleを設定する。
    pub fn dom_set_style(&mut self, selector: &str, prop: &str, value: &str) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Ok(Some(id)) = doc.query_selector(selector) else {
            return false;
        };
        doc.mutate().set_style_property(id, prop, value);
        self.sync_focus_after_mutation();
        true
    }

    /// セレクタに一致する要素の現在のtext contentを返す (test用)。
    #[cfg(test)]
    pub fn dom_text(&self, selector: &str) -> Option<String> {
        let doc = self.doc.as_ref()?;
        let id = doc.query_selector(selector).ok()??;
        Some(doc.get_node(id)?.text_content())
    }

    /// セレクタに一致する要素のtext contentを安全に差し替える。
    ///
    /// 値が同じ場合はdocumentを更新しない。document全体を再生成しないため、
    /// 別要素のDOM focusやtext input stateを維持できる。
    pub fn dom_set_text(&mut self, selector: &str, text: &str) -> bool {
        let mut structural = false;
        {
            let Some(doc) = self.doc.as_mut() else {
                return false;
            };
            let Ok(Some(id)) = doc.query_selector(selector) else {
                return false;
            };
            let current = doc
                .get_node(id)
                .map(|node| node.text_content())
                .unwrap_or_default();
            let text_id = doc.get_node(id).and_then(|node| {
                if node.children.len() != 1 {
                    return None;
                }
                let child = node.children[0];
                doc.get_node(child)
                    .filter(|child| matches!(&child.data, NodeData::Text(_)))
                    .map(|_| child)
            });
            let is_plain_text = doc.get_node(id).is_some_and(|node| {
                node.children.is_empty() || (node.children.len() == 1 && text_id.is_some())
            });
            if current == text && is_plain_text {
                return false;
            }
            if let Some(text_id) = text_id {
                // 単一text nodeだけなら直接更新し、elementのfocus stateを保てる。
                doc.mutate().set_node_text(text_id, text);
            } else {
                // 混在したelement childや複数childは残さず、値をliteral textへ
                // 置き換える。HTML parserへ渡さずtext nodeを作るため、`<`/`&`を
                // markupとして解釈しない。markupを受け取るAPIはsetHtmlだけ。
                let mut mutator = doc.mutate();
                let text_id = mutator.create_text_node(text);
                mutator.replace_children(id, &[text_id]);
                structural = true;
            }
        }
        if structural {
            self.resolve_after_structural_mutation();
        }
        self.sync_focus_after_mutation();
        true
    }

    /// セレクタに一致する要素の innerHTML を差し替える。
    pub fn dom_set_inner_html(&mut self, selector: &str, html: &str) -> bool {
        {
            let Some(doc) = self.doc.as_mut() else {
                return false;
            };
            let Ok(Some(id)) = doc.query_selector(selector) else {
                return false;
            };
            doc.mutate().set_inner_html(id, html);
        }
        self.resolve_after_structural_mutation();
        self.sync_focus_after_mutation();
        true
    }
}

/// root fallbackを除いた実際のfocused node。
fn actual_focus_id(doc: &BaseDocument) -> Option<NodeId> {
    let id = doc.get_focussed_node_id()?;
    doc.get_node(id)?.is_focussed().then_some(id)
}

const FOCUS_RESTORE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Focused element identity and text input state captured before a document
/// rebuild (theme CSS change, viewport change, source reload).
#[derive(Debug, Clone)]
struct FocusSnapshot {
    id: Option<String>,
    data_misty: Option<String>,
    name: Option<String>,
    text: Option<(String, usize, usize)>,
}

fn capture_focus_snapshot(doc: &BaseDocument) -> Option<FocusSnapshot> {
    let id = actual_focus_id(doc)?;
    let node = doc.get_node(id)?;
    let element = node.element_data()?;
    let attr = |name: &str| {
        element
            .attr(LocalName::from(name))
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let snapshot = FocusSnapshot {
        id: attr("id"),
        data_misty: attr("data-misty"),
        name: attr("name"),
        text: element.text_input_data().map(|data| {
            let range = data.editor.raw_selection().text_range();
            (data.editor.raw_text().to_string(), range.start, range.end)
        }),
    };
    if snapshot.id.is_none() && snapshot.data_misty.is_none() && snapshot.name.is_none() {
        return None;
    }
    Some(snapshot)
}

fn find_focus_target(doc: &BaseDocument, snapshot: &FocusSnapshot) -> Option<NodeId> {
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if let Some(element) = node.element_data() {
            let attr = |name: &str| {
                element
                    .attr(LocalName::from(name))
                    .filter(|value| !value.is_empty())
            };
            let matches = if let Some(wanted) = snapshot.id.as_deref() {
                attr("id") == Some(wanted)
            } else if let Some(wanted) = snapshot.data_misty.as_deref() {
                attr("data-misty") == Some(wanted)
            } else if let Some(wanted) = snapshot.name.as_deref() {
                attr("name") == Some(wanted)
            } else {
                false
            };
            if matches {
                return Some(id);
            }
        }
        for child in node.children.iter().rev() {
            stack.push(*child);
        }
    }
    None
}

/// Restore focus and text input state in a freshly created document when an
/// element with the same identity (`id` / `data-misty` / `name`) exists.
fn restore_focus_snapshot(doc: &mut BaseDocument, snapshot: &FocusSnapshot) -> bool {
    let Some(target) = find_focus_target(doc, snapshot) else {
        return false;
    };
    if let Some((text, start, end)) = snapshot.text.as_ref() {
        let start = (*start).min(text.len());
        let end = (*end).min(text.len());
        if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return false;
        }
        doc.with_text_input(target, |mut driver| {
            driver.editor.set_text(text);
            driver.select_byte_range(start, end);
        });
    }
    doc.set_focus_to(target);
    actual_focus_id(doc).is_some()
}

/// focus中かつenabledなテキスト入力node。
fn focused_enabled_text_input_id(doc: &BaseDocument) -> Option<NodeId> {
    let id = actual_focus_id(doc)?;
    let element = doc.get_node(id)?.element_data()?;
    if element.has_attr(LocalName::from("disabled")) {
        return None;
    }
    element.text_input_data().is_some().then_some(id)
}

impl UiEngine for BlitzEngine {
    fn set_html(&mut self, html: &str, width: u32, height: u32, scale: f64) -> anyhow::Result<()> {
        let (width, height) = (width.max(1), height.max(1));
        let focus_now = std::time::Instant::now();
        let grace_active = self.focus_grace_active(focus_now);
        let current_focus = self
            .doc
            .as_ref()
            .and_then(|doc| capture_focus_snapshot(doc));
        let restore_snapshot = current_focus.clone().or_else(|| {
            if !grace_active {
                return None;
            }
            self.pending_focus
                .as_ref()
                .filter(|(_, at)| focus_now.duration_since(*at) <= FOCUS_RESTORE_GRACE)
                .map(|(snapshot, _)| snapshot.clone())
        });
        // Blitzはbetaのため、パース/解決のpanicを隔離する。
        let roots = self.resolve_asset_roots();
        // document を作り直すので、前の読み込み失敗記録は引き継がない。
        self.failures.clear();
        // テーマの custom property 宣言を先頭に足す (scene は
        // `var(--misty-*)` で参照する)。document は出力ごとに独立なので、
        // per-output テーマもそのまま効く。
        let source = if self.theme_css.is_empty() {
            html.to_string()
        } else {
            format!("{}{}", self.theme_css, html)
        };
        let config = DocumentConfig {
            // 相対URLは `/ui/` 名前空間へ解決する (base 未設定時のフォールバック)。
            // base が無いとBlitzの `resolve_url` が data: URL に対してpanicする。
            base_url: Some(
                self.base_url
                    .clone()
                    .unwrap_or_else(|| FALLBACK_BASE_URL.to_string()),
            ),
            net_provider: Some(LocalNet::with_failures(roots, self.failures.clone())),
            // `Misty.dom.setHtml` / focused element removalはdocument mutatorの
            // innerHTML parserを使う。dummy providerではmutationが空振りする。
            html_parser_provider: Some(std::sync::Arc::new(HtmlProvider)),
            ..DocumentConfig::default()
        };
        let (doc, restored_ok) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut doc = HtmlDocument::from_html(&source, config);
            {
                let inner: &mut BaseDocument = &mut doc;
                inner.set_viewport(Viewport::new(
                    width,
                    height,
                    scale as f32,
                    ColorScheme::Light,
                ));
                inner.resolve(0.0);
            }
            let restored = restore_snapshot
                .as_ref()
                .is_some_and(|snapshot| restore_focus_snapshot(&mut doc, snapshot));
            if restored {
                doc.resolve(0.0);
            }
            (doc, restored)
        }))
        .map_err(|_| anyhow::anyhow!("blitz: set_html panicked"))?;
        if restored_ok {
            self.pending_focus = None;
            self.focus_grace_until = None;
        } else if let Some(snapshot) = current_focus {
            // Keep identity across transient intermediate documents only while
            // a config-reload grace window is active. Expires quickly and is
            // cleared by any explicit focus interaction.
            self.pending_focus = if grace_active {
                Some((snapshot, focus_now))
            } else {
                self.focus_grace_until = None;
                None
            };
        } else if !grace_active || !self.has_pending_focus() {
            self.pending_focus = None;
        }
        let restored_focus = actual_focus_id(&doc);
        self.doc = Some(doc);
        self.width = width;
        self.height = height;
        self.scale = scale;
        self.start = std::time::Instant::now();
        self.last_html = Some(html.to_string());
        // 新しい文書では以前の NodeId は無効。focusは同一identityが残れば復元する。
        self.hover = None;
        self.focus = restored_focus;
        self.pending_key_events.clear();
        Ok(())
    }

    fn render(&mut self) -> anyhow::Result<UiFrame> {
        let (w, h, scale) = (self.width, self.height, self.scale);
        let now = self.start.elapsed().as_secs_f64();
        let t0 = std::time::Instant::now();
        // フィールドを個別に借用する (doc と renderer を同時に可変借用するため)。
        let Self { doc, renderer, .. } = self;
        let Some(doc) = doc.as_mut() else {
            anyhow::bail!("blitz: no document");
        };
        // サイズ変更時のみ描画先を作り直す (画像キャッシュを維持する)。
        if renderer.as_ref().map(|(_, rw, rh)| (*rw, *rh)) != Some((w, h)) {
            *renderer = Some((VelloCpuImageRenderer::new(w, h), w, h));
        }
        let (r, _, _) = renderer.as_mut().expect("renderer just created");
        let mut rgba: Vec<u8> = Vec::new();
        let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // ローカル資源 (画像/CSS) の読み込み応答を document へ適用する。
            // `LocalNet` は同期応答だが、適用は document のメッセージキュー
            // 経由なので、描画前に取り込む必要がある。
            doc.handle_messages();
            // CSSアニメーション/トランジションを進める (damage駆動で安価)。
            doc.resolve(now);
            // 描画先を再利用するので、前フレームの命令を必ず破棄する。
            r.reset();
            // anyrender の ImageRenderer 経由で描画する (内部で flush を呼ぶため
            // vello_cpu の multithreading でも安全)。
            r.render_to_vec(
                |painter| blitz_paint::paint_scene(painter, doc, scale, w, h, 0, 0),
                &mut rgba,
            );
        }));
        self.render_ms = t0.elapsed().as_secs_f64() * 1000.0;
        frame.map_err(|_| anyhow::anyhow!("blitz: render panicked"))?;
        Ok(UiFrame {
            width: w,
            height: h,
            rgba,
        })
    }

    fn last_render_ms(&self) -> f64 {
        self.render_ms
    }

    fn wants_keyboard(&self) -> bool {
        self.focused_is_text_input()
    }

    fn wants_tab(&self) -> bool {
        self.focused_node_id().is_some()
    }

    fn wants_activation(&self) -> bool {
        self.focused_activation_target().is_some()
    }

    fn take_pending_element_events(&mut self) -> Vec<UiElementEvent> {
        std::mem::take(&mut self.pending_key_events)
    }

    fn focused_semantics(&self) -> Option<UiSemantics> {
        let doc = self.doc.as_ref()?;
        let id = actual_focus_id(doc)?;
        let dom_node = doc.get_node(id)?;
        let element = dom_node.element_data()?;
        // Blitz の AccessKit ツリーから role/description/disabled を得る。
        let tree = doc.build_accessibility_tree();
        let node = tree
            .nodes
            .iter()
            .find(|(node_id, _)| node_id.0 == id.as_u64())
            .map(|(_, node)| node);
        let role = node
            .map(|node| format!("{:?}", node.role()))
            .unwrap_or_else(|| "Unknown".to_string());
        let label = node
            .and_then(|node| node.label())
            .map(str::to_string)
            .or_else(|| {
                let text = dom_node.text_content();
                let text = text.trim();
                (!text.is_empty()).then(|| text.to_string())
            })
            .or_else(|| {
                ["placeholder", "title"]
                    .into_iter()
                    .find_map(|name| element.attr(LocalName::from(name)))
                    .map(str::to_string)
            });
        let description = node.and_then(|node| node.description()).map(str::to_string);
        let disabled = element.has_attr(LocalName::from("disabled"))
            || node.is_some_and(|node| node.is_disabled());
        Some(UiSemantics {
            role,
            label,
            description,
            disabled,
        })
    }

    fn accessibility_tree_json(&self) -> Option<serde_json::Value> {
        let doc = self.doc.as_ref()?;
        let tree = doc.build_accessibility_tree();
        let nodes: Vec<serde_json::Value> = tree
            .nodes
            .iter()
            .map(|(id, node)| {
                let children: Vec<u64> = node.children().iter().map(|child| child.0).collect();
                serde_json::json!({
                    "id": id.0,
                    "role": format!("{:?}", node.role()),
                    "label": node.label(),
                    "description": node.description(),
                    "disabled": node.is_disabled(),
                    "hidden": node.is_hidden(),
                    "children": children,
                })
            })
            .collect();
        Some(serde_json::json!({
            "focus": tree.focus.0,
            "nodes": nodes,
        }))
    }

    fn handle_key(&mut self, key: &UiKey) -> bool {
        let is_tab = key.named == Some(UiNamedKey::Tab);
        // Enter/Space は focus 中の非テキスト操作要素 (`data-misty`) の
        // 活性化キーとして click イベントを発火する。テキスト入力中は
        // 従来どおり Blitz の text input 編集へ流す。
        let is_activation = !key.mods.ctrl
            && !key.mods.alt
            && !key.mods.meta
            && (key.named == Some(UiNamedKey::Enter) || key.text.as_deref() == Some(" "));
        if is_activation && !self.focused_is_text_input() {
            let Some(target) = self.focused_activation_target() else {
                return false;
            };
            let event = {
                let Some(doc) = self.doc.as_ref() else {
                    return false;
                };
                let Some(node) = doc.get_node(target) else {
                    return false;
                };
                let abs = node.absolute_position(0.0, 0.0);
                let frame = node.final_layout();
                let x = abs.x + frame.content_box_x() + frame.content_box_width() / 2.0;
                let y = abs.y + frame.content_box_y() + frame.content_box_height() / 2.0;
                self.element_event("click", target, x, y)
            };
            if let Some(event) = event {
                self.pending_key_events.push(event);
                return true;
            }
            return false;
        }
        if !is_tab && !self.focused_is_text_input() {
            return false;
        }
        if is_tab && self.focused_node_id().is_none() {
            return false;
        }
        let kt_key = match key.named {
            Some(UiNamedKey::Enter) => Key::Named(NamedKey::Enter),
            Some(UiNamedKey::Backspace) => Key::Named(NamedKey::Backspace),
            Some(UiNamedKey::Delete) => Key::Named(NamedKey::Delete),
            Some(UiNamedKey::ArrowLeft) => Key::Named(NamedKey::ArrowLeft),
            Some(UiNamedKey::ArrowRight) => Key::Named(NamedKey::ArrowRight),
            Some(UiNamedKey::ArrowUp) => Key::Named(NamedKey::ArrowUp),
            Some(UiNamedKey::ArrowDown) => Key::Named(NamedKey::ArrowDown),
            Some(UiNamedKey::Home) => Key::Named(NamedKey::Home),
            Some(UiNamedKey::End) => Key::Named(NamedKey::End),
            Some(UiNamedKey::PageUp) => Key::Named(NamedKey::PageUp),
            Some(UiNamedKey::PageDown) => Key::Named(NamedKey::PageDown),
            Some(UiNamedKey::Tab) => Key::Named(NamedKey::Tab),
            Some(UiNamedKey::Escape) => Key::Named(NamedKey::Escape),
            None => match &key.text {
                Some(t) if !t.is_empty() => Key::Character(t.clone()),
                // 印刷不能で名前も無いキーは消費だけして捨てる。
                _ => return true,
            },
        };
        if is_tab {
            // Tabはfocusを移す。旧inputのcompositionを残さないよう先にclear。
            self.clear_ime_composition();
        }
        let event = BlitzKeyEvent {
            key: kt_key,
            code: Code::Unidentified,
            modifiers: kt_modifiers(&key.mods),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: key.text.clone().map(Into::into),
        };
        if let Some(doc) = self.doc.as_mut() {
            doc.handle_ui_event(UiEvent::KeyDown(event));
        }
        self.sync_focus_after_mutation();
        true
    }

    fn caret_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let doc = self.doc.as_ref()?;
        let id = focused_enabled_text_input_id(doc)?;
        let node = doc.get_node(id)?;
        let data = node.element_data()?.text_input_data()?;
        // parley のカーソル矩形 (デバイスpx, テキスト先頭基準)。
        let cursor = data.editor.cursor_geometry(1.5)?;
        let scale = self.scale.max(f64::EPSILON);
        let abs = node.absolute_position(0.0, 0.0);
        let frame = node.final_layout();
        let y_off = node.text_input_v_centering_offset(self.scale);
        // scroll_offset は CSS px。単一行は水平、複数行は垂直方向に適用する。
        let (scroll_x, scroll_y) = if data.is_multiline {
            (0.0, data.scroll_offset as f64)
        } else {
            (data.scroll_offset as f64, 0.0)
        };
        let x = abs.x as f64 + frame.content_box_x() as f64 + cursor.x0 / scale - scroll_x;
        let y = abs.y as f64 + frame.content_box_y() as f64 + y_off + cursor.y0 / scale - scroll_y;
        let w = ((cursor.x1 - cursor.x0) / scale).max(1.0) as f32;
        let h = ((cursor.y1 - cursor.y0) / scale).max(1.0) as f32;
        Some((x as f32, y as f32, w, h))
    }

    fn surrounding_text(&self) -> Option<(String, usize, usize)> {
        let doc = self.doc.as_ref()?;
        let id = focused_enabled_text_input_id(doc)?;
        let node = doc.get_node(id)?;
        let data = node.element_data()?.text_input_data()?;
        // バイト位置で返す (text-input-v3 の set_surrounding_text 仕様)。
        let text = data.editor.raw_text().to_string();
        let range = data.editor.raw_selection().text_range();
        Some((text, range.end, range.start))
    }

    fn handle_ime(&mut self, event: UiImeEvent) {
        if let UiImeEvent::DeleteSurrounding { before, after } = &event {
            // delete surroundingはselectionを除いてcursor前後をbyte単位で
            // 削除する。Blitz betaのBlitzImeEvent実装はTODOのため、Parley
            // editorを直接操作する。
            self.clear_ime_composition();
            let Some(doc) = self.doc.as_mut() else {
                return;
            };
            let Some(id) = focused_enabled_text_input_id(doc) else {
                return;
            };
            doc.with_text_input(id, |mut driver| {
                if let Some(before) = NonZeroUsize::new(*before) {
                    driver.delete_bytes_before_selection(before);
                }
                if let Some(after) = NonZeroUsize::new(*after) {
                    driver.delete_bytes_after_selection(after);
                }
            });
            return;
        }

        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let ime = match event {
            UiImeEvent::Commit(text) => BlitzImeEvent::Commit(text),
            UiImeEvent::Preedit { text, cursor } => BlitzImeEvent::Preedit(text, cursor),
            UiImeEvent::DeleteSurrounding { .. } => unreachable!(),
            UiImeEvent::Enabled => BlitzImeEvent::Enabled,
            UiImeEvent::Disabled => BlitzImeEvent::Disabled,
        };
        doc.handle_ui_event(UiEvent::Ime(ime));
    }
}

/// Blitz のテキスト入力状態を参照するヘルパ。
impl BlitzEngine {
    /// フォーカス中の非テキスト操作要素 (`data-misty` 祖先) を返す。
    ///
    /// disabled のコントロールとテキスト入力は活性化対象にしない。
    fn focused_activation_target(&self) -> Option<NodeId> {
        let doc = self.doc.as_ref()?;
        let id = actual_focus_id(doc)?;
        let node = doc.get_node(id)?;
        let element = node.element_data()?;
        if element.has_attr(LocalName::from("disabled")) || element.text_input_data().is_some() {
            return None;
        }
        doc.closest(id, "[data-misty]").ok().flatten()
    }

    /// フォーカス中の要素が `<input>`/`<textarea>` か。
    fn focused_is_text_input(&self) -> bool {
        let Some(doc) = self.doc.as_ref() else {
            return false;
        };
        let Some(id) = focused_enabled_text_input_id(doc) else {
            return false;
        };
        doc.get_node(id)
            .and_then(|n| n.element_data())
            .map(|el| el.text_input_data().is_some())
            .unwrap_or(false)
    }
}

/// `UiMods` → keyboard-types の修飾状態。
fn kt_modifiers(mods: &UiMods) -> Modifiers {
    let mut m = Modifiers::empty();
    m.set(Modifiers::CONTROL, mods.ctrl);
    m.set(Modifiers::ALT, mods.alt);
    m.set(Modifiers::SHIFT, mods.shift);
    m.set(Modifiers::META, mods.meta);
    m
}

/// 読み込み済み画像資源のサマリ (デバッグ用)。
#[derive(Debug, Clone)]
pub(crate) struct UiImageInfo {
    /// `<img src>` の値、または background/mask 画像の解決済みURL。
    pub url: String,
    /// `raster` / `svg` / `none`。
    pub kind: &'static str,
    pub width: u32,
    pub height: u32,
}

/// `ImageData` をサマリへ変換する。
fn image_info(url: &str, data: &blitz_dom::node::ImageData) -> UiImageInfo {
    use blitz_dom::node::ImageData;
    match data {
        ImageData::Raster(raster) => UiImageInfo {
            url: url.to_string(),
            kind: "raster",
            width: raster.width,
            height: raster.height,
        },
        ImageData::Svg(svg) => {
            // 宣言された width/height が無ければusvgの解決済みサイズを使う。
            let width = svg
                .intrinsic_width()
                .unwrap_or_else(|| svg.tree.size().width());
            let height = svg
                .intrinsic_height()
                .unwrap_or_else(|| svg.tree.size().height());
            UiImageInfo {
                url: url.to_string(),
                kind: "svg",
                width: width.max(0.0) as u32,
                height: height.max(0.0) as u32,
            }
        }
        ImageData::None => UiImageInfo {
            url: url.to_string(),
            kind: "none",
            width: 0,
            height: 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// テスト用アセット (16x16 PNG) の置き場所。
    fn asset_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("assets")
    }

    #[test]
    fn renders_img_element_from_the_asset_root() {
        let mut eng = BlitzEngine::new();
        eng.set_asset_roots(Some(vec![asset_root()]));
        let html = r#"<style>html,body{margin:0}</style>
            <img src="pixel_16x16.png" style="width:16px;height:16px">"#;
        let pm = eng.render_html(html, 16, 16, 1.0).expect("render");
        // 左上は不透明赤、右上は不透明青 (premultiplied RGBA)。
        assert_eq!(pixel(&pm, 1, 1), [255, 0, 0, 255]);
        assert_eq!(pixel(&pm, 14, 1), [0, 0, 255, 255]);
        // 読み込み済み画像として観測できる。
        let images = eng.image_summary();
        let image = images
            .iter()
            .find(|i| i.url.contains("pixel_16x16.png"))
            .expect("image summary");
        assert_eq!(image.kind, "raster");
        assert_eq!((image.width, image.height), (16, 16));
    }

    #[test]
    fn broken_image_does_not_break_the_scene() {
        let mut eng = BlitzEngine::new();
        eng.set_asset_roots(Some(vec![asset_root()]));
        // 存在しない画像と壊れた (PNGではない) 画像を混ぜても、
        // scene 自体は描画し続ける。
        let html = r#"<style>html,body{margin:0}</style>
            <div style="width:8px;height:8px;background:#00ff00"></div>
            <img src="missing.png" style="width:8px;height:8px">"#;
        let pm = eng.render_html(html, 16, 16, 1.0).expect("render");
        assert_eq!(pixel(&pm, 1, 1), [0, 255, 0, 255]);
        // 失敗した画像は "error" として観測できる (scene は生きている)。
        let images = eng.image_summary();
        assert!(images
            .iter()
            .any(|i| i.kind == "error" && i.url.contains("missing.png")));
    }

    #[test]
    fn background_image_is_loaded_from_the_asset_root() {
        let mut eng = BlitzEngine::new();
        eng.set_asset_roots(Some(vec![asset_root()]));
        let html = r#"<style>html,body{margin:0}</style>
            <div style="width:16px;height:16px;background-image:url(pixel_16x16.png)"></div>"#;
        let pm = eng.render_html(html, 16, 16, 1.0).expect("render");
        assert_eq!(pixel(&pm, 1, 1), [255, 0, 0, 255]);
        let images = eng.image_summary();
        assert!(images
            .iter()
            .any(|i| i.kind == "raster" && i.url.contains("pixel_16x16.png")));
    }

    #[test]
    fn broken_background_image_is_reported_as_error() {
        // 壊れた背景画像も `<img>` と同じく "error" として観測できる
        // (scene 自体は壊れない)。
        let mut eng = BlitzEngine::new();
        eng.set_asset_roots(Some(vec![asset_root()]));
        let html = r#"<style>html,body{margin:0}</style>
            <div style="width:16px;height:16px;background:#00ff00"></div>
            <div style="width:16px;height:16px;background-image:url(missing-bg.png)"></div>"#;
        let pm = eng.render_html(html, 16, 16, 1.0).expect("render");
        assert_eq!(pixel(&pm, 1, 1), [0, 255, 0, 255]);
        let images = eng.image_summary();
        assert!(
            images
                .iter()
                .any(|i| i.kind == "error" && i.url.contains("missing-bg.png")),
            "broken background image must be reported as error: {images:?}"
        );
    }

    #[test]
    fn relative_image_without_base_url_resolves_into_the_ui_namespace() {
        // base URL が無い状態でも相対URLが `/ui/` 名前空間へ解決され、
        // scene が壊れない (Blitzの `resolve_url` panic を避ける)。
        let mut eng = BlitzEngine::new();
        eng.set_asset_roots(Some(vec![asset_root()]));
        let html = r#"<style>html,body{margin:0}</style>
            <img src="pixel_16x16.png" style="width:16px;height:16px">"#;
        let pm = eng.render_html(html, 16, 16, 1.0).expect("render");
        assert_eq!(pixel(&pm, 1, 1), [255, 0, 0, 255]);
    }

    #[test]
    fn css_animation_advances() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>@keyframes p{50%{opacity:.1}}
            .d{width:40px;height:40px;background:#f00;animation:p 1s linear infinite}</style>
            <div class="d"></div>"#;
        let a = eng.render_html(html, 64, 64, 1.0).expect("a");
        std::thread::sleep(std::time::Duration::from_millis(400));
        let b = eng.render_html(html, 64, 64, 1.0).expect("b");
        assert_ne!(a.data(), b.data(), "animation should change pixels");
    }

    #[test]
    fn static_render_is_stable_across_calls() {
        // 描画先を再利用するため、前フレームの命令を reset で破棄できていないと
        // 半透明要素が再描画ごとに濃くなる。3回描いて同一であることを確認する。
        let mut eng = BlitzEngine::new();
        let html = r#"<div style="width:100%;height:100%;background:rgba(10,20,30,0.5)"></div>"#;
        let a = eng.render_html(html, 32, 32, 1.0).expect("a");
        let b = eng.render_html(html, 32, 32, 1.0).expect("b");
        let c = eng.render_html(html, 32, 32, 1.0).expect("c");
        assert_eq!(a.data(), b.data(), "second render must match first");
        assert_eq!(b.data(), c.data(), "third render must match second");
    }

    /// 透明でないピクセルの外接矩形を返す (x0,y0,x1,y1)。
    fn bbox(pm: &tiny_skia::Pixmap) -> Option<(u32, u32, u32, u32)> {
        let (mut x0, mut y0) = (u32::MAX, u32::MAX);
        let (mut x1, mut y1) = (0u32, 0u32);
        let mut found = false;
        for y in 0..pm.height() {
            for x in 0..pm.width() {
                if pixel(pm, x, y)[3] > 0 {
                    found = true;
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
        }
        found.then_some((x0, y0, x1, y1))
    }

    #[test]
    fn fractional_scale_renders_at_device_size() {
        // fractional scale 1.5 のとき:
        // - CSS viewport は 物理px / scale (1280x720)
        // - 描画は物理px (1920x1080) のまま、scale 倍で拡大される
        let html = r#"<div style="display:flex;width:1280px;height:720px;align-items:center;justify-content:center;font-size:48px">DISPLAY 1</div>"#;
        let mut eng = BlitzEngine::new();
        let pm = eng.render_html(html, 1920, 1080, 1.5).expect("render");
        assert_eq!((pm.width(), pm.height()), (1920, 1080));
        let (x0, y0, x1, y1) = bbox(&pm).expect("non-empty render");
        // 48px の文字は 1.5 倍 (72px 程度) で描画される。
        let text_h = y1 - y0;
        assert!(
            text_h >= 50,
            "text should be scaled by 1.5 (height={text_h})"
        );
        // 画面中央付近に配置される (隅や下端に寄らない)。
        let cx = (x0 + x1) / 2;
        assert!(
            (cx as i64 - 960).abs() < 100,
            "text should be centered (cx={cx})"
        );
    }

    #[test]
    fn renders_sized_box() {
        let mut eng = BlitzEngine::new();
        let pm = eng
            .render_html(
                r#"<div style="width:32px;height:32px;background:#ff0000"></div>"#,
                64,
                64,
                1.0,
            )
            .expect("render");
        assert_eq!((pm.width(), pm.height()), (64, 64));
        assert!(
            pm.data().chunks(4).any(|p| p[3] > 0),
            "expected non-empty render"
        );
    }

    fn pixel(pm: &tiny_skia::Pixmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * pm.width() + x) * 4) as usize;
        let d = pm.data();
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    #[test]
    fn dom_class_operations_recolor() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}
            .box{width:64px;height:64px;background:#ff0000}
            .on{background:#00ff00}</style>
            <div id="b" class="box"></div>"#;
        let a = eng.render_html(html, 64, 64, 1.0).expect("a");
        assert_eq!(pixel(&a, 32, 32), [255, 0, 0, 255]);

        assert!(eng.dom_add_class("#b", "on"));
        let b = eng.render_html(html, 64, 64, 1.0).expect("b");
        assert_eq!(pixel(&b, 32, 32), [0, 255, 0, 255], "class should apply");

        assert!(eng.dom_remove_class("#b", "on"));
        let c = eng.render_html(html, 64, 64, 1.0).expect("c");
        assert_eq!(pixel(&c, 32, 32), [255, 0, 0, 255]);

        assert!(eng.dom_toggle_class("#b", "on"));
        let d = eng.render_html(html, 64, 64, 1.0).expect("d");
        assert_eq!(pixel(&d, 32, 32), [0, 255, 0, 255]);

        assert!(eng.dom_toggle_class("#b", "on"));
        let e = eng.render_html(html, 64, 64, 1.0).expect("e");
        assert_eq!(pixel(&e, 32, 32), [255, 0, 0, 255]);
    }

    #[test]
    fn dom_attribute_operations() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}
            #b{width:64px;height:64px;background:#ff0000}
            #b[data-on]{background:#0000ff}</style>
            <div id="b"></div>"#;
        eng.render_html(html, 64, 64, 1.0).expect("a");
        assert!(eng.dom_set_attribute("#b", "data-on", ""));
        let b = eng.render_html(html, 64, 64, 1.0).expect("b");
        assert_eq!(pixel(&b, 32, 32), [0, 0, 255, 255]);
        assert!(eng.dom_remove_attribute("#b", "data-on"));
        let c = eng.render_html(html, 64, 64, 1.0).expect("c");
        assert_eq!(pixel(&c, 32, 32), [255, 0, 0, 255]);
    }

    #[test]
    fn dom_text_update_is_idempotent_and_preserves_input_focus() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input{font-size:16px;width:60px;height:24px}</style>
            <input id="i" data-misty="field"><span id="clock">--:--</span>"#;
        eng.render_html(html, 128, 32, 1.0).expect("base");
        let events = eng.focus_at(8.0, 8.0);
        assert!(events.iter().any(|e| e.kind == "focus"), "{events:?}");
        let key = UiKey {
            text: Some("a".to_string()),
            named: None,
            mods: UiMods::default(),
        };
        assert!(eng.handle_key(&key));
        eng.render_html(html, 128, 32, 1.0).expect("typed");

        assert!(eng.dom_set_text("#clock", "12:34"));
        assert_eq!(eng.dom_text("#clock").as_deref(), Some("12:34"));
        assert!(!eng.dom_set_text("#clock", "12:34"));
        eng.render_html(html, 128, 32, 1.0).expect("status update");
        assert!(eng.has_focus());
        assert!(eng.wants_keyboard());
        assert_eq!(focused_text(&eng), "a");
    }

    #[test]
    fn dom_set_text_treats_value_as_literal_text() {
        let mut eng = BlitzEngine::new();
        let html = r#"<span id="text">old <b>child</b></span><span id="html">old</span>"#;
        eng.render_html(html, 128, 32, 1.0).expect("base");

        assert!(eng.dom_set_text("#text", "<b>A&B</b>"));
        assert_eq!(eng.dom_text("#text").as_deref(), Some("<b>A&B</b>"));
        let doc = eng.doc.as_ref().expect("document");
        let id = doc
            .query_selector("#text")
            .ok()
            .flatten()
            .expect("text node");
        let node = doc.get_node(id).expect("text element");
        assert_eq!(node.children.len(), 1, "old element child must be removed");
        assert!(matches!(
            &doc.get_node(node.children[0]).expect("text child").data,
            NodeData::Text(_)
        ));

        assert!(eng.dom_set_inner_html("#html", "<b>A&B</b>"));
        assert_eq!(eng.dom_text("#html").as_deref(), Some("A&B"));
    }

    #[test]
    fn dom_set_inner_html_rebuilds_hit_tree() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}
            #host{position:absolute;left:10px;top:10px;width:100px;height:30px}
            #new{display:block;width:100px;height:30px}</style>
            <div id="host">old</div>"#;
        eng.render_html(html, 128, 64, 1.0).expect("base");

        assert!(eng.dom_set_inner_html(
            "#host",
            "<button id=\"new\" data-misty=\"new\">new</button>"
        ));

        // Blitz betaはsetInnerHtmlで旧childをdropする。resolve前にhit-testすると
        // stale paint childを参照してpanicする。
        let hit = eng.hit(20.0, 20.0).expect("new child is hit-testable");
        assert_eq!(hit.id.as_deref(), Some("new"));
        assert!(hit.interactive);
    }

    #[test]
    fn empty_document_has_no_actual_focus() {
        let mut eng = BlitzEngine::new();
        eng.render_html("<div>not focused</div>", 64, 32, 1.0)
            .expect("base");
        assert!(!eng.has_focus());
        assert!(!eng.wants_keyboard());
        assert!(!eng.wants_tab());
    }

    #[test]
    fn disabled_focused_input_rejects_keyboard_and_ime() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input{font-size:16px;width:60px;height:24px}</style>
            <input id="i" data-misty="field">"#;
        eng.render_html(html, 64, 32, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        assert!(eng.wants_keyboard());

        assert!(eng.dom_set_attribute("#i", "disabled", ""));

        assert!(!eng.has_focus());
        assert!(!eng.wants_keyboard());
        assert!(!eng.handle_key(&UiKey {
            text: Some("x".into()),
            named: None,
            mods: UiMods::default(),
        }));
        assert!(eng.caret_rect().is_none());
        assert!(eng.surrounding_text().is_none());
    }

    #[test]
    fn tab_navigation_continues_after_focus_leaves_text_input() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input,button{display:block;font-size:16px;width:60px;height:24px}</style>
            <input id="i" data-misty="field"><button id="b" data-misty="button">B</button>
            <input id="j" data-misty="field2">"#;
        eng.render_html(html, 80, 96, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        assert!(eng.wants_keyboard());

        let tab = UiKey {
            text: None,
            named: Some(UiNamedKey::Tab),
            mods: UiMods::default(),
        };
        assert!(eng.handle_key(&tab));
        assert!(eng.has_focus());
        assert!(
            !eng.wants_keyboard(),
            "button focus does not capture text keys"
        );
        assert!(eng.wants_tab(), "Tab remains available after leaving input");

        let shift_tab = UiKey {
            text: None,
            named: Some(UiNamedKey::Tab),
            mods: UiMods {
                shift: true,
                ..UiMods::default()
            },
        };
        assert!(eng.handle_key(&shift_tab));
        assert!(
            eng.wants_keyboard(),
            "Shift+Tab moves focus back to the text input"
        );

        assert!(eng.handle_key(&tab));
        assert!(!eng.wants_keyboard());
        assert!(eng.handle_key(&tab));
        assert!(eng.wants_keyboard(), "next Tab returns to a text input");
    }

    #[test]
    fn focused_control_activates_on_enter_and_space() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input,button{display:block;font-size:16px;width:60px;height:24px}</style>
            <input id="i" data-misty="field"><button id="b" data-misty="button">B</button>"#;
        eng.render_html(html, 80, 96, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        assert!(eng.wants_keyboard());
        assert!(
            !eng.wants_activation(),
            "text input uses the editor, not control activation"
        );

        let tab = UiKey {
            text: None,
            named: Some(UiNamedKey::Tab),
            mods: UiMods::default(),
        };
        assert!(eng.handle_key(&tab));
        assert!(!eng.wants_keyboard());
        assert!(eng.wants_activation(), "focused button is activatable");

        let enter = UiKey {
            text: None,
            named: Some(UiNamedKey::Enter),
            mods: UiMods::default(),
        };
        assert!(eng.handle_key(&enter));
        let events = eng.take_pending_element_events();
        assert_eq!(events.len(), 1, "Enter emits one click: {events:?}");
        assert_eq!(events[0].kind, "click");
        assert_eq!(events[0].tag, "button");
        assert_eq!(events[0].id.as_deref(), Some("b"));
        assert!(eng.take_pending_element_events().is_empty());

        let space = UiKey {
            text: Some(" ".into()),
            named: None,
            mods: UiMods::default(),
        };
        assert!(eng.handle_key(&space));
        let events = eng.take_pending_element_events();
        assert_eq!(events.len(), 1, "Space emits one click: {events:?}");
        assert_eq!(events[0].kind, "click");
        assert_eq!(events[0].id.as_deref(), Some("b"));

        // 修飾付きの Space (ショートカット) は活性化しない。
        assert!(!eng.handle_key(&UiKey {
            text: Some(" ".into()),
            named: None,
            mods: UiMods {
                ctrl: true,
                ..UiMods::default()
            },
        }));
        assert!(eng.take_pending_element_events().is_empty());

        // disabled になった control は活性化しない。
        assert!(eng.dom_set_attribute("#b", "disabled", ""));
        assert!(!eng.wants_activation());
        assert!(!eng.handle_key(&enter));
        assert!(eng.take_pending_element_events().is_empty());
    }

    #[test]
    fn focused_semantics_exposes_accesskit_role_and_label() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input,button{display:block;font-size:16px;width:80px;height:24px}</style>
            <input id="i" data-misty="field" aria-label="Name field">
            <button id="b" data-misty="button" aria-label="Save" aria-description="Writes changes">Save</button>"#;
        eng.render_html(html, 96, 96, 1.0).expect("base");
        assert!(eng.dom_focus("#i"));
        let input = eng.focused_semantics().expect("input semantics");
        assert_eq!(input.role, "TextInput");
        assert_eq!(input.label.as_deref(), Some("Name field"));
        assert!(!input.disabled);

        assert!(eng.dom_focus("#b"));
        let button = eng.focused_semantics().expect("button semantics");
        assert_eq!(button.role, "Button");
        assert_eq!(button.label.as_deref(), Some("Save"));
        assert_eq!(button.description.as_deref(), Some("Writes changes"));
        assert!(!button.disabled);

        assert!(eng.dom_set_attribute("#b", "aria-disabled", "true"));
        let aria_disabled = eng.focused_semantics().expect("aria-disabled keeps focus");
        assert!(aria_disabled.disabled);
        assert!(eng.dom_set_attribute("#b", "disabled", ""));
        assert!(
            eng.focused_semantics().is_none(),
            "disabled attribute clears focus"
        );
    }

    #[test]
    fn hover_and_focus() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}
            #h{width:32px;height:32px;background:#ff0000}
            #h:hover{background:#0000ff}
            #h:focus{background:#00ff00}</style>
            <div id="h" data-misty="btn"></div>"#;
        eng.render_html(html, 64, 64, 1.0).expect("base");

        let hovered = eng.hover_to(16.0, 16.0);
        assert!(hovered.changed);
        assert_eq!(hovered.events.len(), 1);
        assert_eq!(hovered.events[0].kind, "enter");
        let a = eng.render_html(html, 64, 64, 1.0).expect("hover");
        assert_eq!(pixel(&a, 16, 16), [0, 0, 255, 255], ":hover should apply");

        let events = eng.focus_at(16.0, 16.0);
        assert_eq!(events.len(), 1, "first focus emits only focus: {events:?}");
        assert_eq!(events[0].kind, "focus");
        let b = eng.render_html(html, 64, 64, 1.0).expect("focus");
        assert_eq!(pixel(&b, 16, 16), [0, 255, 0, 255], ":focus should apply");

        let left = eng.hover_to(60.0, 60.0);
        assert!(left.events.iter().any(|e| e.kind == "leave"));
    }

    #[test]
    fn keyboard_edits_focused_input() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input{font-size:16px;width:60px;height:24px}</style>
            <input id="i" data-misty="field">"#;
        eng.render_html(html, 64, 32, 1.0).expect("base");
        assert!(!eng.wants_keyboard(), "no input focused yet");

        let events = eng.focus_at(8.0, 8.0);
        assert!(events.iter().any(|e| e.kind == "focus"), "{events:?}");
        assert!(eng.wants_keyboard(), "input focused should accept keys");

        let key = UiKey {
            text: Some("a".to_string()),
            named: None,
            mods: UiMods::default(),
        };
        assert!(eng.handle_key(&key));
        eng.render_html(html, 64, 32, 1.0).expect("render");
        assert_eq!(focused_text(&eng), "a");

        let backspace = UiKey {
            text: None,
            named: Some(UiNamedKey::Backspace),
            mods: UiMods::default(),
        };
        assert!(eng.handle_key(&backspace));
        eng.render_html(html, 64, 32, 1.0).expect("render");
        assert_eq!(focused_text(&eng), "");
    }

    #[test]
    fn ime_commit_edits_focused_input() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input{font-size:16px;width:60px;height:24px}</style>
            <input id="i" data-misty="field">"#;
        eng.render_html(html, 64, 32, 1.0).expect("base");
        let events = eng.focus_at(8.0, 8.0);
        assert!(events.iter().any(|e| e.kind == "focus"), "{events:?}");

        eng.handle_ime(UiImeEvent::Commit("あ".to_string()));
        eng.render_html(html, 64, 32, 1.0).expect("render");
        assert_eq!(focused_text(&eng), "あ");
    }

    #[test]
    fn ime_transaction_clears_preedit_before_commit() {
        let mut eng = BlitzEngine::new();
        let html = r#"<input id="i" data-misty="field">"#;
        eng.render_html(html, 128, 32, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));

        // text-input-v3 transaction order: clear old preedit, then commit.
        eng.handle_ime(UiImeEvent::Preedit {
            text: "ほん".into(),
            cursor: Some((6, 6)),
        });
        assert_eq!(focused_text(&eng), "ほん");
        eng.handle_ime(UiImeEvent::Preedit {
            text: String::new(),
            cursor: None,
        });
        eng.handle_ime(UiImeEvent::Commit("本".into()));
        assert_eq!(focused_text(&eng), "本");
    }

    #[test]
    fn delete_surrounding_removes_utf8_bytes_around_cursor() {
        let mut eng = BlitzEngine::new();
        let html = r#"<input id="i" data-misty="field">"#;
        eng.render_html(html, 128, 32, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        for text in ["日", "本"] {
            assert!(eng.handle_key(&UiKey {
                text: Some(text.into()),
                named: None,
                mods: UiMods::default(),
            }));
        }
        eng.render_html(html, 128, 32, 1.0).expect("typed");
        assert_eq!(focused_text(&eng), "日本");

        // before=3 removes exactly one three-byte UTF-8 character.
        eng.handle_ime(UiImeEvent::DeleteSurrounding {
            before: 3,
            after: 0,
        });
        assert_eq!(focused_text(&eng), "日");

        // Move the cursor before the final character, then delete after it.
        assert!(eng.handle_key(&UiKey {
            text: None,
            named: Some(UiNamedKey::ArrowLeft),
            mods: UiMods::default(),
        }));
        eng.handle_ime(UiImeEvent::DeleteSurrounding {
            before: 0,
            after: 3,
        });
        assert_eq!(focused_text(&eng), "");
    }

    #[test]
    fn focus_change_clears_old_composition() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input{display:block;font-size:16px;width:80px;height:24px}</style>
            <input id="a" data-misty="a"><input id="b" data-misty="b">"#;
        eng.render_html(html, 128, 64, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        eng.handle_ime(UiImeEvent::Preedit {
            text: "ほ".into(),
            cursor: Some((3, 3)),
        });
        assert_eq!(focused_text(&eng), "ほ");

        assert!(eng.focus_at(8.0, 40.0).iter().any(|e| e.kind == "focus"));
        assert_eq!(focused_text(&eng), "");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        assert_eq!(
            focused_text(&eng),
            "",
            "the old input must not retain its preedit"
        );
    }

    #[test]
    fn disabling_focused_input_clears_composition() {
        let mut eng = BlitzEngine::new();
        let html = r#"<input id="i" data-misty="field">"#;
        eng.render_html(html, 128, 32, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        eng.handle_ime(UiImeEvent::Preedit {
            text: "ほ".into(),
            cursor: Some((3, 3)),
        });

        assert!(eng.dom_set_attribute("#i", "disabled", ""));
        assert!(!eng.has_focus());
        assert!(eng.dom_remove_attribute("#i", "disabled"));
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        assert_eq!(focused_text(&eng), "");
    }

    #[test]
    fn cjk_text_renders() {
        // 複雑スクリプト (日本語) の分節で panic/データ欠落が起きないこと。
        let mut eng = BlitzEngine::new();
        let html = r#"<div style="width:120px;font-size:16px">日本語のテキストを折り返して表示します。</div>"#;
        let pm = eng.render_html(html, 120, 120, 1.0).expect("render cjk");
        assert!(pm.data().chunks(4).any(|p| p[3] > 0), "cjk should render");
    }

    #[test]
    fn caret_rect_tracks_input() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}
            input{font-size:16px;width:200px;height:24px;padding:0;border:0}</style>
            <input id="i" data-misty="f">"#;
        eng.render_html(html, 200, 32, 1.0).expect("base");
        assert!(eng.caret_rect().is_none(), "no caret before focus");

        eng.focus_at(8.0, 8.0);
        let r0 = eng.caret_rect().expect("caret after focus");
        for _ in 0..3 {
            eng.handle_key(&UiKey {
                text: Some("a".to_string()),
                named: None,
                mods: UiMods::default(),
            });
        }
        eng.render_html(html, 200, 32, 1.0).expect("render");
        let r1 = eng.caret_rect().expect("caret after typing");
        assert!(
            r1.0 > r0.0,
            "caret should move right after typing: {r0:?} -> {r1:?}"
        );
    }

    fn focused_text(eng: &BlitzEngine) -> String {
        let doc = eng.doc.as_ref().expect("doc");
        let id = actual_focus_id(doc).expect("focused node");
        doc.get_node(id)
            .and_then(|n| n.element_data())
            .and_then(|el| el.text_input_data())
            .map(|td| td.editor.raw_text().to_string())
            .unwrap_or_default()
    }

    #[test]
    fn document_rebuild_restores_focus_and_text_input_state() {
        use crate::ui::UiEngine as _;
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input{display:block;font-size:16px;width:80px;height:24px}</style>
            <input id="i" data-misty="field"><button id="b" data-misty="button">B</button>"#;
        eng.render_html(html, 200, 64, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        for text in ["a", "b"] {
            assert!(eng.handle_key(&UiKey {
                text: Some(text.into()),
                named: None,
                mods: UiMods::default(),
            }));
        }
        assert_eq!(focused_text(&eng), "ab");

        // A theme change invalidates `last_html`; the next render rebuilds the
        // document, but focus, text input value and selection survive by identity.
        assert!(eng.set_theme_css("<style>html{--misty-accent:#123456}</style>"));
        eng.render_html(html, 200, 64, 1.0).expect("themed render");
        assert!(eng.has_focus());
        assert!(eng.wants_keyboard());
        assert_eq!(focused_text(&eng), "ab");
        assert_eq!(eng.surrounding_text(), Some(("ab".to_string(), 2, 2)));

        // Focus on a non-text control is restored too.
        assert!(eng.dom_focus("#b"));
        assert!(eng.set_theme_css("<style>html{--misty-accent:#654321}</style>"));
        eng.render_html(html, 200, 64, 1.0)
            .expect("button themed render");
        assert!(eng.has_focus());
        assert!(!eng.wants_keyboard());
        assert!(eng.wants_activation());

        // If the identity disappears from the new document, focus is released.
        assert!(eng.set_theme_css("<style>html{--misty-accent:#000000}</style>"));
        eng.render_html("<div>replaced</div>", 200, 64, 1.0)
            .expect("replaced render");
        assert!(!eng.has_focus());
    }

    #[test]
    fn transient_document_rebuild_restores_focus_within_grace_window() {
        use crate::ui::UiEngine as _;
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}input{font-size:16px;width:80px;height:24px}</style>
            <input id="q" data-misty="q">"#;
        eng.render_html(html, 100, 32, 1.0).expect("base");
        assert!(eng.focus_at(8.0, 8.0).iter().any(|e| e.kind == "focus"));
        assert!(eng.handle_key(&UiKey {
            text: Some("z".into()),
            named: None,
            mods: UiMods::default(),
        }));
        assert_eq!(focused_text(&eng), "z");

        // Simulate reset -> default overlay -> re-applied config HTML.
        eng.arm_focus_restore_grace();
        eng.render_html("<div>transient empty</div>", 100, 32, 1.0)
            .expect("transient");
        assert!(!eng.has_focus());
        assert!(eng.has_pending_focus());
        eng.render_html(html, 100, 32, 1.0).expect("restored");
        assert!(eng.has_focus());
        assert_eq!(focused_text(&eng), "z");
        assert!(!eng.has_pending_focus());
    }

    #[test]
    fn surrounding_text_reflects_input() {
        use crate::ui::UiEngine as _;
        let mut eng = BlitzEngine::new();
        let html = r#"<input id="i" data-misty="f">"#;
        eng.render_html(html, 200, 32, 1.0).expect("base");
        assert!(
            eng.surrounding_text().is_none(),
            "no surrounding before focus"
        );
        eng.focus_at(8.0, 8.0);
        for _ in 0..2 {
            eng.handle_key(&UiKey {
                text: Some("a".to_string()),
                named: None,
                mods: UiMods::default(),
            });
        }
        eng.render_html(html, 200, 32, 1.0).expect("render");
        let (text, cursor, anchor) = eng.surrounding_text().expect("surrounding");
        assert_eq!(text, "aa");
        assert_eq!(cursor, 2, "cursor in bytes");
        assert_eq!(anchor, 2, "anchor in bytes");
    }

    #[test]
    fn scroll_moves_content() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}
            #c{width:64px;height:64px;overflow:auto}
            #a{width:64px;height:64px;background:#ff0000}
            #b{width:64px;height:64px;background:#0000ff}</style>
            <div id="c"><div id="a"></div><div id="b"></div></div>"#;
        let a = eng.render_html(html, 64, 64, 1.0).expect("a");
        assert_eq!(pixel(&a, 20, 20), [255, 0, 0, 255], "top shows first block");

        // ユーザー向けデルタ: 負の y で下方向へスクロールする。
        assert!(eng.scroll_at(20.0, 20.0, 0.0, -64.0), "wheel should scroll");
        let b = eng.render_html(html, 64, 64, 1.0).expect("b");
        assert_eq!(pixel(&b, 20, 20), [0, 0, 255, 255], "shows second block");

        assert!(eng.dom_scroll("#c", 0.0, -64.0));
        let c = eng.render_html(html, 64, 64, 1.0).expect("c");
        assert_eq!(pixel(&c, 20, 20), [255, 0, 0, 255], "scrolled back");
    }

    /// Q-3: 回帰 fuzz corpus (HTML/CSS 入力) が panic せず scene を落とさない。
    #[test]
    fn fuzz_corpus_scene_documents_never_panic() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fuzz-corpus");
        let mut count = 0usize;
        for entry in std::fs::read_dir(&dir).expect("fuzz corpus directory") {
            let path = entry.expect("dir entry").path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if !name.starts_with("scene_") || !name.ends_with(".html") {
                continue;
            }
            let html = std::fs::read_to_string(&path).expect("corpus file");
            let mut eng = BlitzEngine::new();
            eng.set_asset_roots(Some(vec![std::env::temp_dir()]));
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = eng.render_html(&html, 64, 64, 1.0);
            }));
            assert!(outcome.is_ok(), "scene corpus {name} panicked");
            // Deterministic mutation fuzzing of the HTML/CSS corpus.
            let bytes = html.as_bytes();
            let mut seed = 0x243f6a8885a308d3_u64 ^ (count as u64 + 1);
            for iteration in 0..8_u64 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let mut mutated = bytes.to_vec();
                if !mutated.is_empty() {
                    match (seed + iteration) % 3 {
                        0 => mutated.truncate((seed as usize) % mutated.len()),
                        1 => {
                            let index = (seed as usize) % mutated.len();
                            let alphabet = b"<>/\"'{};:&";
                            mutated[index] = alphabet[((seed >> 8) as usize) % alphabet.len()];
                        }
                        _ => {
                            let index = (seed as usize) % (mutated.len() + 1);
                            mutated.insert(index, b'<');
                        }
                    }
                }
                let mutated_html = String::from_utf8_lossy(&mutated).into_owned();
                let mut mutated_engine = BlitzEngine::new();
                mutated_engine.set_asset_roots(Some(vec![std::env::temp_dir()]));
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = mutated_engine.render_html(&mutated_html, 64, 64, 1.0);
                }));
                assert!(
                    outcome.is_ok(),
                    "scene corpus {name} mutation {iteration} panicked"
                );
            }
            count += 1;
        }
        assert!(count >= 3, "expected scene corpus files, got {count}");
    }
}
