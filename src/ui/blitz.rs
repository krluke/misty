//! Blitz ベースの UI エンジン。
//!
//! HTML を `blitz-html` でパース → `blitz-dom`(Stylo/Taffy) でスタイル解決・
//! レイアウト → `blitz-paint` で anyrender 描画命令 → `anyrender_vello_cpu`
//! (純Rust CPU) で RGBA8 にラスタライズする。

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{
    ns, BaseDocument, Document as _, DocumentConfig, LocalName, NodeData, NodeId, QualName,
    ScrollBehavior,
};
use blitz_html::HtmlDocument;
use blitz_traits::events::{BlitzImeEvent, BlitzKeyEvent, KeyState, UiEvent};
use blitz_traits::shell::{ColorScheme, Viewport};
use keyboard_types::{Code, Key, Location, Modifiers, NamedKey};

use super::assets::LocalNet;
use super::{
    UiElementEvent, UiEngine, UiFrame, UiHit, UiHover, UiImeEvent, UiKey, UiMods, UiNamedKey,
};

pub struct BlitzEngine {
    doc: Option<HtmlDocument>,
    width: u32,
    height: u32,
    scale: f64,
    /// 相対URLの解決に使う base URI (テンプレートの index.html など)。
    base_url: Option<String>,
    /// CSSアニメーションに渡す時刻の基準 (set_htmlごとにリセット)。
    start: std::time::Instant,
    /// 直近に読み込んだHTML (同一なら文書を再利用してアニメを進める)。
    last_html: Option<String>,
    /// 直近の `render()` の所要時間 (ms)。診断用。
    render_ms: f64,
    /// 描画先 (vello_cpu)。サイズ変更時のみ作り直す (画像キャッシュを維持)。
    renderer: Option<(VelloCpuImageRenderer, u32, u32)>,
    /// 最後に enter した `data-nexus` 要素 (enter/leave の差分検出用)。
    hover: Option<NodeId>,
    /// 現在フォーカス中の要素 (focus/blur の差分検出用)。
    focus: Option<NodeId>,
}

impl Default for BlitzEngine {
    fn default() -> Self {
        Self {
            doc: None,
            width: 0,
            height: 0,
            scale: 1.0,
            base_url: None,
            start: std::time::Instant::now(),
            last_html: None,
            render_ms: 0.0,
            renderer: None,
            hover: None,
            focus: None,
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

    /// DOM 上で focus されている要素があるか。
    pub fn has_focus(&self) -> bool {
        self.doc
            .as_ref()
            .and_then(|doc| doc.get_focussed_node_id())
            .is_some()
    }

    /// フォーカス中のテキスト入力の現在の文字列を返す。
    pub fn focused_text(&self) -> Option<String> {
        let doc = self.doc.as_ref()?;
        let id = doc.get_focussed_node_id()?;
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

    /// `data-nexus` 要素のイベントを組み立てる。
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
    /// `data-nexus` 要素の子を指した場合も、その祖先を interactive として返す。
    pub fn hit(&self, x: f32, y: f32) -> Option<UiHit> {
        let doc = self.doc.as_ref()?;
        let (cx, cy) = self.css_coords(x, y);
        let hr = doc.hit(cx, cy)?;
        let nexus = doc.closest(hr.node_id, "[data-nexus]").ok().flatten();
        let target = nexus.unwrap_or(hr.node_id);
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
            interactive: nexus.is_some(),
        })
    }

    /// ポインタ位置のホバーを更新する。`:hover` の CSS 反映と
    /// `data-nexus` 要素の enter/leave イベントを行う。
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
                .and_then(|id| doc.closest(id, "[data-nexus]").ok().flatten());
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

    /// ポインタ位置の `data-nexus` 要素へフォーカスを移す (`:focus` を反映)。
    pub fn focus_at(&mut self, px: f32, py: f32) -> Vec<UiElementEvent> {
        let mut out = Vec::new();
        let (x, y) = self.css_coords(px, py);
        let target = {
            let Some(doc) = self.doc.as_ref() else {
                return out;
            };
            let Some(hr) = doc.hit(x, y) else {
                return out;
            };
            doc.closest(hr.node_id, "[data-nexus]").ok().flatten()
        };
        let Some(target) = target else {
            return out;
        };
        let changed = {
            let Some(doc) = self.doc.as_mut() else {
                return out;
            };
            doc.set_focus_to(target)
        };
        if !changed || self.focus == Some(target) {
            return out;
        }
        if let Some(o) = self.focus.replace(target) {
            out.extend(self.element_event("blur", o, x, y));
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
        let old = self.focus.take()?;
        if let Some(doc) = self.doc.as_mut() {
            doc.clear_focus();
        }
        self.element_event("blur", old, 0.0, 0.0)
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

    /// セレクタの要素をスクロールする (`Nexus.dom.scrollBy`)。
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

    /// セレクタの要素へフォーカスする (`Nexus.dom.focus`)。
    pub fn dom_focus(&mut self, selector: &str) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Ok(Some(id)) = doc.query_selector(selector) else {
            return false;
        };
        let changed = doc.set_focus_to(id);
        if changed {
            self.focus = Some(id);
        }
        changed
    }

    /// 属性を設定する (`Nexus.dom.setAttribute`)。
    pub fn dom_set_attribute(&mut self, selector: &str, name: &str, value: &str) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Ok(Some(id)) = doc.query_selector(selector) else {
            return false;
        };
        let qn = QualName::new(None, ns!(), LocalName::from(name));
        doc.mutate().set_attribute(id, qn, value);
        true
    }

    /// 属性を削除する (`Nexus.dom.removeAttribute`)。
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
        if current == text {
            return false;
        }
        let text_id = doc.get_node(id).and_then(|node| {
            node.children.iter().copied().find(|child| {
                doc.get_node(*child)
                    .is_some_and(|child| matches!(&child.data, NodeData::Text(_)))
            })
        });
        if let Some(text_id) = text_id {
            // text nodeを直接更新すればelementのfocus stateを保てる。
            doc.mutate().set_node_text(text_id, text);
        } else {
            let escaped = text
                .replace('&', "&#38;")
                .replace('<', "&#60;")
                .replace('>', "&#62;");
            doc.mutate().set_inner_html(id, &escaped);
        }
        true
    }

    /// セレクタに一致する要素の innerHTML を差し替える (setText はエスケープして渡す)。
    pub fn dom_set_inner_html(&mut self, selector: &str, html: &str) -> bool {
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let Ok(Some(id)) = doc.query_selector(selector) else {
            return false;
        };
        doc.mutate().set_inner_html(id, html);
        true
    }
}

impl UiEngine for BlitzEngine {
    fn set_html(&mut self, html: &str, width: u32, height: u32, scale: f64) -> anyhow::Result<()> {
        let (width, height) = (width.max(1), height.max(1));
        // Blitzはbetaのため、パース/解決のpanicを隔離する。
        let mut roots = crate::js::ui_search_roots();
        if let Some(t) = crate::js::active_template() {
            roots.push(t.dir);
        }
        let config = DocumentConfig {
            base_url: self.base_url.clone(),
            net_provider: Some(LocalNet::new(roots)),
            ..DocumentConfig::default()
        };
        let doc = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut doc = HtmlDocument::from_html(html, config);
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
            doc
        }))
        .map_err(|_| anyhow::anyhow!("blitz: set_html panicked"))?;
        self.doc = Some(doc);
        self.width = width;
        self.height = height;
        self.scale = scale;
        self.start = std::time::Instant::now();
        self.last_html = Some(html.to_string());
        // 新しい文書では以前の NodeId は無効。
        self.hover = None;
        self.focus = None;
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

    fn handle_key(&mut self, key: &UiKey) -> bool {
        if !self.focused_is_text_input() {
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
        true
    }

    fn caret_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let doc = self.doc.as_ref()?;
        let id = doc.get_focussed_node_id()?;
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
        let id = doc.get_focussed_node_id()?;
        let node = doc.get_node(id)?;
        let data = node.element_data()?.text_input_data()?;
        // バイト位置で返す (text-input-v3 の set_surrounding_text 仕様)。
        let text = data.editor.raw_text().to_string();
        let range = data.editor.raw_selection().text_range();
        Some((text, range.end, range.start))
    }

    fn handle_ime(&mut self, event: UiImeEvent) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let ime = match event {
            UiImeEvent::Commit(text) => BlitzImeEvent::Commit(text),
            UiImeEvent::Preedit { text, cursor } => BlitzImeEvent::Preedit(text, cursor),
            UiImeEvent::DeleteSurrounding { before, after } => BlitzImeEvent::DeleteSurrounding {
                before_bytes: before,
                after_bytes: after,
            },
            UiImeEvent::Enabled => BlitzImeEvent::Enabled,
            UiImeEvent::Disabled => BlitzImeEvent::Disabled,
        };
        doc.handle_ui_event(UiEvent::Ime(ime));
    }
}

/// Blitz のテキスト入力状態を参照するヘルパ。
impl BlitzEngine {
    /// フォーカス中の要素が `<input>`/`<textarea>` か。
    fn focused_is_text_input(&self) -> bool {
        let Some(doc) = self.doc.as_ref() else {
            return false;
        };
        let Some(id) = doc.get_focussed_node_id() else {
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

#[cfg(test)]
mod tests {
    use super::*;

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
            <input id="i" data-nexus="field"><span id="clock">--:--</span>"#;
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
    fn hover_and_focus() {
        let mut eng = BlitzEngine::new();
        let html = r#"<style>body{margin:0}
            #h{width:32px;height:32px;background:#ff0000}
            #h:hover{background:#0000ff}
            #h:focus{background:#00ff00}</style>
            <div id="h" data-nexus="btn"></div>"#;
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
            <input id="i" data-nexus="field">"#;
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
            <input id="i" data-nexus="field">"#;
        eng.render_html(html, 64, 32, 1.0).expect("base");
        let events = eng.focus_at(8.0, 8.0);
        assert!(events.iter().any(|e| e.kind == "focus"), "{events:?}");

        eng.handle_ime(UiImeEvent::Commit("あ".to_string()));
        eng.render_html(html, 64, 32, 1.0).expect("render");
        assert_eq!(focused_text(&eng), "あ");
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
            <input id="i" data-nexus="f">"#;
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
        let id = doc.get_focussed_node_id().expect("focused node");
        doc.get_node(id)
            .and_then(|n| n.element_data())
            .and_then(|el| el.text_input_data())
            .map(|td| td.editor.raw_text().to_string())
            .unwrap_or_default()
    }

    #[test]
    fn surrounding_text_reflects_input() {
        use crate::ui::UiEngine as _;
        let mut eng = BlitzEngine::new();
        let html = r#"<input id="i" data-nexus="f">"#;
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
}
