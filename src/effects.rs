//! Phase 4.2: GLSLを使わない軽量エフェクト (シャドウ・フォーカスディム)。
//!
//! 方針:
//! - カスタムGLESシェーダは使わず、既存`TextureRenderElement`の重ね描画で実現する
//! - シャドウ: tiny-skia生成の多層角丸テクスチャを窓の背後に敷く (簡易ソフト感)
//! - ディム: 1x1黒テクスチャを非アクティブ窓サイズに引き伸ばし、低alphaで被せる
//! - 真の角丸クリップ・背景ブラーはカスタムシェーダが必要なため将来拡張
//! - import失敗時はエフェクトをskip (panicしない)

use std::collections::HashMap;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportMem,
            element::texture::TextureBuffer,
            gles::{GlesRenderer, GlesTexture},
        },
    },
    utils::{Buffer as BufferCoord, Size, Transform},
};

/// JS (`Nexus.configure({effects})`) からの設定。省略時は現状維持。
#[derive(Debug, Clone, Copy)]
pub struct EffectsConfig {
    pub enabled: bool,
    pub shadows: bool,
    pub dim: bool,
    pub dim_strength: f32,
    pub radius: i32,
}

impl Default for EffectsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            shadows: true,
            dim: true,
            dim_strength: 0.18,
            radius: 12,
        }
    }
}

/// `effects` キーのJSON形。すべて省略可。
#[derive(Debug, Default, serde::Deserialize)]
pub struct EffectsConfigJson {
    pub enabled: Option<bool>,
    pub shadows: Option<bool>,
    pub dim: Option<bool>,
    #[serde(rename = "dimStrength")]
    pub dim_strength: Option<f32>,
    pub radius: Option<i32>,
}

impl EffectsConfig {
    pub fn apply_json(&mut self, j: &EffectsConfigJson) {
        if let Some(v) = j.enabled {
            self.enabled = v;
        }
        if let Some(v) = j.shadows {
            self.shadows = v;
        }
        if let Some(v) = j.dim {
            self.dim = v;
        }
        if let Some(v) = j.dim_strength {
            self.dim_strength = v.clamp(0.0, 0.6);
        }
        if let Some(v) = j.radius {
            self.radius = v.clamp(0, 32);
        }
    }

    pub fn shadows_active(&self) -> bool {
        self.enabled && self.shadows && self.radius > 0
    }

    pub fn dim_active(&self) -> bool {
        self.enabled && self.dim && self.dim_strength > 0.001
    }
}

#[derive(Default)]
pub struct EffectsCache {
    shadows: HashMap<(i32, i32, i32), TextureBuffer<GlesTexture>>,
    dim: Option<TextureBuffer<GlesTexture>>,
}

impl EffectsCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// (w,h,radius) のシャドウテクスチャを返す。失敗時はNone。
    pub fn shadow_for(
        &mut self,
        renderer: &mut GlesRenderer,
        w: i32,
        h: i32,
        radius: i32,
    ) -> Option<&TextureBuffer<GlesTexture>> {
        if w < 1 || h < 1 {
            return None;
        }
        // GPUメモリ肥大防止: 種類が増えすぎたら全破棄 (窓サイズは通常少数)
        if self.shadows.len() > 32 {
            self.shadows.clear();
        }
        let key = (w, h, radius);
        if !self.shadows.contains_key(&key) {
            let buf = build_shadow(renderer, w, h, radius)?;
            self.shadows.insert(key, buf);
        }
        self.shadows.get(&key)
    }

    /// 引き伸ばし用1x1黒テクスチャ。失敗時はNone。
    pub fn dim_tex(
        &mut self,
        renderer: &mut GlesRenderer,
    ) -> Option<&TextureBuffer<GlesTexture>> {
        if self.dim.is_none() {
            let tex = renderer
                .import_memory(
                    &[0, 0, 0, 255],
                    Fourcc::Abgr8888,
                    Size::<i32, BufferCoord>::from((1, 1)),
                    false,
                )
                .ok()?;
            self.dim = Some(TextureBuffer::from_texture(
                renderer,
                tex,
                1,
                Transform::Normal,
                None,
            ));
        }
        self.dim.as_ref()
    }
}

/// シャドウ余白と落下オフセット。
pub const SHADOW_PAD: i32 = 24;
pub const SHADOW_OFFSET_Y: i32 = 6;

/// シャドウ用pixmapを生成してimportする。3層の角丸で簡易的な柔らかさを出す。
fn build_shadow(
    renderer: &mut GlesRenderer,
    w: i32,
    h: i32,
    radius: i32,
) -> Option<TextureBuffer<GlesTexture>> {
    let pad = SHADOW_PAD;
    let (pw, ph) = (w + pad * 2, h + pad * 2);
    let mut pixmap = tiny_skia::Pixmap::new(pw as u32, ph as u32)?;
    let r = (radius as f32).min(w as f32 / 2.0).min(h as f32 / 2.0);
    // 外→内の3層 (薄→濃)。オフセットは最内層のみに寄せる
    fill_rounded(
        &mut pixmap,
        2.0,
        2.0,
        (pw - 4) as f32,
        (ph - 4) as f32,
        r + 8.0,
        (0, 0, 0, 28),
    );
    fill_rounded(
        &mut pixmap,
        8.0,
        8.0,
        (pw - 16) as f32,
        (ph - 16) as f32,
        r + 4.0,
        (0, 0, 0, 45),
    );
    fill_rounded(
        &mut pixmap,
        (pad - 4) as f32,
        (pad - 4) as f32,
        (w + 8) as f32,
        (h + 8) as f32,
        r,
        (0, 0, 0, 90),
    );
    let tex = renderer
        .import_memory(
            pixmap.data(),
            Fourcc::Abgr8888,
            Size::<i32, BufferCoord>::from((pw, ph)),
            false,
        )
        .ok()?;
    Some(TextureBuffer::from_texture(
        renderer,
        tex,
        1,
        Transform::Normal,
        None,
    ))
}

fn fill_rounded(
    pixmap: &mut tiny_skia::Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    rgba: (u8, u8, u8, u8),
) {
    use tiny_skia::{FillRule, Paint, PathBuilder, Rect as SkRect, Transform as SkTransform};
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
    paint.anti_alias = true;
    if radius <= 0.0 {
        if let Some(rect) = SkRect::from_xywh(x, y, w, h) {
            pixmap.fill_rect(rect, &paint, SkTransform::identity(), None);
        }
        return;
    }
    let r = radius.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    if let Some(path) = pb.finish() {
        pixmap.fill_path(&path, &paint, FillRule::Winding, SkTransform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::EffectsConfig;

    #[test]
    fn defaults_on() {
        let c = EffectsConfig::default();
        assert!(c.shadows_active());
        assert!(c.dim_active());
    }

    #[test]
    fn json_clamps() {
        let mut c = EffectsConfig::default();
        c.apply_json(&super::EffectsConfigJson {
            dim_strength: Some(5.0),
            radius: Some(99),
            ..Default::default()
        });
        assert!((c.dim_strength - 0.6).abs() < 1e-6);
        assert_eq!(c.radius, 32);
    }

    #[test]
    fn disable_all() {
        let mut c = EffectsConfig::default();
        c.apply_json(&super::EffectsConfigJson {
            enabled: Some(false),
            ..Default::default()
        });
        assert!(!c.shadows_active());
        assert!(!c.dim_active());
    }
}
