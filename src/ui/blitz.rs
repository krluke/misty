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
}

impl Default for BlitzEngine {
    fn default() -> Self {
        Self {
            doc: None,
            width: 0,
            height: 0,
            scale: 1.0,
            base_url: None,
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
        if self.set_html(html, width, height, scale).is_err() {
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
        Ok(())
    }

    fn render(&mut self) -> anyhow::Result<UiFrame> {
        let Some(doc) = self.doc.as_mut() else {
            anyhow::bail!("blitz: no document");
        };
        let (w, h, scale) = (self.width, self.height, self.scale);
        let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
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
