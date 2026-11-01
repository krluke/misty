//! Blitz ベースの UI エンジン。
//!
//! HTML を `blitz-html` でパース → `blitz-dom`(Stylo/Taffy) でスタイル解決・
//! レイアウト → `blitz-paint` で anyrender 描画命令 → `anyrender_vello_cpu`
//! (純Rust CPU) で RGBA8 にラスタライズする。

use anyrender_vello_cpu::VelloCpuScenePainter;
use blitz_dom::{BaseDocument, DocumentConfig};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};

use super::assets::LocalNet;
use super::{UiEngine, UiFrame};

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
        }
    }
}

impl BlitzEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 相対資産を解決する base URI を設定する (テンプレート読み込み時に使う)。
    pub fn set_base_url(&mut self, base: Option<String>) {
        self.base_url = base;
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
    /// `(x, y)` (物理px) にある要素をヒットテストする。
    pub fn hit(&self, x: f32, y: f32) -> Option<super::UiHit> {
        let doc = self.doc.as_ref()?;
        let hr = doc.hit(x, y)?;
        let node = doc.get_node(hr.node_id)?;
        let el = node.element_data();
        let (tag, id) = match el {
            Some(el) => (
                el.name.local.to_string(),
                el.id.as_ref().map(|a| a.to_string()),
            ),
            None => (String::new(), None),
        };
        let interactive = el
            .and_then(|el| el.attr(blitz_dom::LocalName::from("data-nexus")))
            .is_some();
        Some(super::UiHit {
            tag,
            id,
            x: hr.x,
            y: hr.y,
            interactive,
        })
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
        Ok(())
    }

    fn render(&mut self) -> anyhow::Result<UiFrame> {
        let Some(doc) = self.doc.as_mut() else {
            anyhow::bail!("blitz: no document");
        };
        let (w, h, scale) = (self.width, self.height, self.scale);
        let now = self.start.elapsed().as_secs_f64();
        let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // CSSアニメーション/トランジションを進める (damage駆動で安価)。
            doc.resolve(now);
            let mut painter = VelloCpuScenePainter::new(w as u16, h as u16);
            blitz_paint::paint_scene(&mut painter, doc, scale, w, h, 0, 0);
            let pixmap = painter.finish();
            UiFrame {
                width: w,
                height: h,
                rgba: pixmap.data_as_u8_slice().to_vec(),
            }
        }));
        frame.map_err(|_| anyhow::anyhow!("blitz: render panicked"))
    }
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
}
