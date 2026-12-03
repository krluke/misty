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
            element::texture::TextureBuffer,
            gles::{GlesRenderer, GlesTexture},
            ImportMem,
        },
    },
    utils::{Buffer as BufferCoord, Size, Transform},
};

/// RGB色 (シャドウ・縁用)。
pub type Rgb = (u8, u8, u8);

/// `#rgb` / `#rrggbb` をパースする。不正時はNone。
pub fn parse_hex_color(s: &str) -> Option<Rgb> {
    let hex = s.trim().strip_prefix('#')?;
    let bytes = |h: &str| -> Option<Rgb> {
        match h.len() {
            3 => {
                let n = |i: usize| u8::from_str_radix(&h[i..i + 1].repeat(2), 16).ok();
                Some((n(0)?, n(1)?, n(2)?))
            }
            6 => Some((
                u8::from_str_radix(&h[0..2], 16).ok()?,
                u8::from_str_radix(&h[2..4], 16).ok()?,
                u8::from_str_radix(&h[4..6], 16).ok()?,
            )),
            _ => None,
        }
    };
    bytes(hex)
}

/// JS (`Nexus.configure({effects})`) からの設定。省略時は現状維持。
#[derive(Debug, Clone, Copy)]
pub struct EffectsConfig {
    pub enabled: bool,
    pub shadows: bool,
    pub dim: bool,
    pub dim_strength: f32,
    pub radius: i32,
    /// シャドウの色・不透明度・ブラー(余白)・オフセット
    pub shadow_color: Rgb,
    pub shadow_opacity: f32,
    pub shadow_blur: i32,
    pub shadow_offset: (i32, i32),
    /// アクティブ窓の縁 (幅0で無効)
    pub border_width: i32,
    pub border_color: Rgb,
}

impl Default for EffectsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            shadows: true,
            dim: true,
            dim_strength: 0.18,
            radius: 12,
            shadow_color: (0, 0, 0),
            shadow_opacity: 1.0,
            shadow_blur: 24,
            shadow_offset: (0, 6),
            border_width: 2,
            border_color: (91, 108, 255),
        }
    }
}

crate::schema::json_schema! {
    /// `effects` キーのJSON形。すべて省略可。
    ///
    /// 受理キーの正本は [`EffectsConfigJson::KEYS`] (検証側 `src/config.rs` が参照)。
    #[derive(Debug, Default, serde::Deserialize)]
    pub struct EffectsConfigJson {
        pub enabled: Option<bool> => "enabled",
        pub shadows: Option<bool> => "shadows",
        pub dim: Option<bool> => "dim",
        pub dim_strength: Option<f32> => "dimStrength",
        pub radius: Option<i32> => "radius",
        pub shadow_color: Option<String> => "shadowColor",
        pub shadow_opacity: Option<f32> => "shadowOpacity",
        pub shadow_blur: Option<i32> => "shadowBlur",
        pub shadow_offset_x: Option<i32> => "shadowOffsetX",
        pub shadow_offset_y: Option<i32> => "shadowOffsetY",
        pub border_width: Option<i32> => "borderWidth",
        pub border_color: Option<String> => "borderColor",
    }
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
        if let Some(s) = &j.shadow_color {
            if let Some(c) = parse_hex_color(s) {
                self.shadow_color = c;
            }
        }
        if let Some(v) = j.shadow_opacity {
            self.shadow_opacity = v.clamp(0.0, 1.0);
        }
        if let Some(v) = j.shadow_blur {
            self.shadow_blur = v.clamp(0, 64);
        }
        if let Some(v) = j.shadow_offset_x {
            self.shadow_offset.0 = v.clamp(-64, 64);
        }
        if let Some(v) = j.shadow_offset_y {
            self.shadow_offset.1 = v.clamp(-64, 64);
        }
        if let Some(v) = j.border_width {
            self.border_width = v.clamp(0, 8);
        }
        if let Some(s) = &j.border_color {
            if let Some(c) = parse_hex_color(s) {
                self.border_color = c;
            }
        }
    }

    pub fn shadows_active(&self) -> bool {
        self.enabled && self.shadows && self.shadow_opacity > 0.001 && self.shadow_blur > 0
    }

    pub fn dim_active(&self) -> bool {
        self.enabled && self.dim && self.dim_strength > 0.001
    }

    pub fn border_active(&self) -> bool {
        self.enabled && self.border_width > 0
    }
}

/// 影テクスチャのキー: (幅, 高さ, ぼかし, r, g, b, オフセット)
type ShadowKey = (i32, i32, i32, u8, u8, u8, i32);
/// 縁テクスチャのキー: (幅, 高さ, 角丸, r, g, b, 線幅)
type BorderKey = (i32, i32, i32, i32, u8, u8, u8);
/// 角丸塗りのキー: (幅, 高さ, 角丸, r, g, b)
type RoundFillKey = (i32, i32, i32, u8, u8, u8);

#[derive(Default)]
pub struct EffectsCache {
    shadows: HashMap<ShadowKey, TextureBuffer<GlesTexture>>,
    borders: HashMap<BorderKey, TextureBuffer<GlesTexture>>,
    fills: HashMap<Rgb, TextureBuffer<GlesTexture>>,
    round_fills: HashMap<RoundFillKey, TextureBuffer<GlesTexture>>,
    /// カメラアニメHigh用: 補間サイズの角丸塗り。毎フレーム破棄する。
    anim_fills: HashMap<RoundFillKey, TextureBuffer<GlesTexture>>,
}

/// High品質アニメ塗りの生成解像度上限 (長辺px)。描画時に目標サイズへ拡大する。
const MAX_ANIM_FILL: i32 = 512;

impl EffectsCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// シャドウテクスチャを返す。失敗時はNone。
    pub fn shadow_for(
        &mut self,
        renderer: &mut GlesRenderer,
        w: i32,
        h: i32,
        cfg: &EffectsConfig,
    ) -> Option<(&TextureBuffer<GlesTexture>, i32)> {
        if w < 1 || h < 1 {
            return None;
        }
        // GPUメモリ肥大防止: 種類が増えすぎたら全破棄 (窓サイズは通常少数)
        if self.shadows.len() > 32 {
            self.shadows.clear();
        }
        let pad = cfg.shadow_blur;
        let (r, g, b) = cfg.shadow_color;
        let key = (w, h, cfg.radius, r, g, b, pad);
        if let std::collections::hash_map::Entry::Vacant(e) = self.shadows.entry(key) {
            let buf = build_shadow(renderer, w, h, cfg)?;
            e.insert(buf);
        }
        self.shadows.get(&key).map(|b| (b, pad))
    }

    /// アクティブ縁テクスチャを返す。失敗時はNone。
    pub fn border_for(
        &mut self,
        renderer: &mut GlesRenderer,
        w: i32,
        h: i32,
        cfg: &EffectsConfig,
    ) -> Option<&TextureBuffer<GlesTexture>> {
        if w < 1 || h < 1 || cfg.border_width < 1 {
            return None;
        }
        if self.borders.len() > 32 {
            self.borders.clear();
        }
        let (r, g, b) = cfg.border_color;
        let key = (w, h, cfg.radius, cfg.border_width, r, g, b);
        if let std::collections::hash_map::Entry::Vacant(e) = self.borders.entry(key) {
            let buf = build_border(renderer, w, h, cfg)?;
            e.insert(buf);
        }
        self.borders.get(&key)
    }

    /// 引き伸ばし用1x1単色バッファの準備 (Marks塗り用)。
    pub fn ensure_fill(&mut self, renderer: &mut GlesRenderer, color: Rgb) {
        if self.fills.contains_key(&color) {
            return;
        }
        if self.fills.len() > 16 {
            self.fills.clear();
        }
        let (r, g, b) = color;
        // Abgr8888指定のimportはメモリをRGBA順で読むため、そのまま並べる
        let px = [r, g, b, 255];
        let Ok(tex) = renderer.import_memory(
            &px,
            Fourcc::Abgr8888,
            Size::<i32, BufferCoord>::from((1, 1)),
            false,
        ) else {
            return;
        };
        let buf = TextureBuffer::from_texture(renderer, tex, 1, Transform::Normal, None);
        self.fills.insert(color, buf);
    }

    pub fn fill_buffer(&self, color: Rgb) -> Option<&TextureBuffer<GlesTexture>> {
        self.fills.get(&color)
    }

    /// 角丸塗りテクスチャの準備 (Marks塗り用)。窓と同じ角丸形状でタイルを塗る。
    /// radius<=0は ensure_fill を使う想定。
    pub fn ensure_round_fill(
        &mut self,
        renderer: &mut GlesRenderer,
        w: i32,
        h: i32,
        radius: i32,
        color: Rgb,
    ) {
        if w < 1 || h < 1 {
            return;
        }
        let (r, g, b) = color;
        let key = (w, h, radius, r, g, b);
        if self.round_fills.contains_key(&key) {
            return;
        }
        if self.round_fills.len() > 32 {
            self.round_fills.clear();
        }
        let Some(mut pixmap) = tiny_skia::Pixmap::new(w as u32, h as u32) else {
            return;
        };
        fill_rounded(
            &mut pixmap,
            0.0,
            0.0,
            w as f32,
            h as f32,
            radius.max(0) as f32,
            (r, g, b, 255),
        );
        let Ok(tex) = renderer.import_memory(
            pixmap.data(),
            Fourcc::Abgr8888,
            Size::<i32, BufferCoord>::from((w, h)),
            false,
        ) else {
            return;
        };
        let buf = TextureBuffer::from_texture(renderer, tex, 1, Transform::Normal, None);
        self.round_fills.insert(key, buf);
    }

    pub fn round_fill_buffer(
        &self,
        w: i32,
        h: i32,
        radius: i32,
        color: Rgb,
    ) -> Option<&TextureBuffer<GlesTexture>> {
        let (r, g, b) = color;
        self.round_fills.get(&(w, h, radius, r, g, b))
    }

    /// カメラアニメHigh用: 補間サイズの角丸塗りをその場で生成する。
    /// キャッシュは毎フレーム `clear_anim_fills` で破棄する前提で容量制限しない。
    /// 毎フレーム生成するため、長辺を `MAX_ANIM_FILL` に制限した縮小テクスチャを作り、
    /// 描画時に目標サイズへ拡大する (大きなタイルでの生成コスト/メモリを抑える)。
    /// アニメ終了後の静止フレームは通常キャッシュの等倍テクスチャで描くため滲まない。
    pub fn ensure_anim_round_fill(
        &mut self,
        renderer: &mut GlesRenderer,
        w: i32,
        h: i32,
        radius: i32,
        color: Rgb,
    ) {
        if w < 1 || h < 1 {
            return;
        }
        let (r, g, b) = color;
        let key = (w, h, radius, r, g, b);
        if self.anim_fills.contains_key(&key) {
            return;
        }
        let long = w.max(h);
        let (tw, th, tr) = if long > MAX_ANIM_FILL {
            let s = MAX_ANIM_FILL as f64 / long as f64;
            (
                (w as f64 * s).round().max(1.0) as i32,
                (h as f64 * s).round().max(1.0) as i32,
                (radius as f64 * s).round().max(0.0) as i32,
            )
        } else {
            (w, h, radius)
        };
        let Some(mut pixmap) = tiny_skia::Pixmap::new(tw as u32, th as u32) else {
            return;
        };
        fill_rounded(
            &mut pixmap,
            0.0,
            0.0,
            tw as f32,
            th as f32,
            tr.max(0) as f32,
            (r, g, b, 255),
        );
        let Ok(tex) = renderer.import_memory(
            pixmap.data(),
            Fourcc::Abgr8888,
            Size::<i32, BufferCoord>::from((tw, th)),
            false,
        ) else {
            return;
        };
        let buf = TextureBuffer::from_texture(renderer, tex, 1, Transform::Normal, None);
        self.anim_fills.insert(key, buf);
    }

    pub fn anim_round_fill_buffer(
        &self,
        w: i32,
        h: i32,
        radius: i32,
        color: Rgb,
    ) -> Option<&TextureBuffer<GlesTexture>> {
        let (r, g, b) = color;
        self.anim_fills.get(&(w, h, radius, r, g, b))
    }

    /// カメラアニメHigh用の使い捨てテクスチャを破棄する (毎フレーム先頭で呼ぶ)。
    pub fn clear_anim_fills(&mut self) {
        self.anim_fills.clear();
    }
}

/// シャドウ用pixmapを生成してimportする。3層の角丸で簡易的な柔らかさを出す。
/// 色は設定色、濃さは描画時alpha (`shadow_opacity`) で掛けるため素地は固定。
fn build_shadow(
    renderer: &mut GlesRenderer,
    w: i32,
    h: i32,
    cfg: &EffectsConfig,
) -> Option<TextureBuffer<GlesTexture>> {
    let pad = cfg.shadow_blur.max(8);
    let (pw, ph) = (w + pad * 2, h + pad * 2);
    let mut pixmap = tiny_skia::Pixmap::new(pw as u32, ph as u32)?;
    let r = (cfg.radius as f32).min(w as f32 / 2.0).min(h as f32 / 2.0);
    let (cr, cg, cb) = cfg.shadow_color;
    let third = (pad as f32 / 3.0).max(2.0);
    // 外→内の3層 (薄→濃)
    fill_rounded(
        &mut pixmap,
        2.0,
        2.0,
        (pw - 4) as f32,
        (ph - 4) as f32,
        r + third * 2.0,
        (cr, cg, cb, 28),
    );
    fill_rounded(
        &mut pixmap,
        third,
        third,
        (pw as f32) - third * 2.0,
        (ph as f32) - third * 2.0,
        r + third,
        (cr, cg, cb, 45),
    );
    fill_rounded(
        &mut pixmap,
        (pad - 4) as f32,
        (pad - 4) as f32,
        (w + 8) as f32,
        (h + 8) as f32,
        r,
        (cr, cg, cb, 90),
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

/// アクティブ縁用pixmapを生成する。窓より一回り大きい角丸ストローク。
fn build_border(
    renderer: &mut GlesRenderer,
    w: i32,
    h: i32,
    cfg: &EffectsConfig,
) -> Option<TextureBuffer<GlesTexture>> {
    border_texture(
        renderer,
        w,
        h,
        cfg.radius,
        cfg.border_width,
        cfg.border_color,
    )
}

/// 汎用縁テクスチャ (Marks表示用に公開)。(w,h)の矩形を囲むストローク。
pub(crate) fn border_texture(
    renderer: &mut GlesRenderer,
    w: i32,
    h: i32,
    radius: i32,
    border_width: i32,
    color: Rgb,
) -> Option<TextureBuffer<GlesTexture>> {
    let tex = import_border_gl(renderer, w, h, radius, border_width, color)?;
    Some(TextureBuffer::from_texture(
        renderer,
        tex,
        1,
        Transform::Normal,
        None,
    ))
}

/// 縁pixmapを直接GLESテクスチャ化する (frame生成前の準備用)。
pub(crate) fn import_border_gl(
    renderer: &mut GlesRenderer,
    w: i32,
    h: i32,
    radius: i32,
    border_width: i32,
    color: Rgb,
) -> Option<GlesTexture> {
    let pixmap = border_pixmap(w, h, radius, border_width, color)?;
    let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
    renderer
        .import_memory(
            pixmap.data(),
            Fourcc::Abgr8888,
            Size::<i32, BufferCoord>::from((pw, ph)),
            false,
        )
        .ok()
}

pub(crate) fn border_pixmap(
    w: i32,
    h: i32,
    radius: i32,
    border_width: i32,
    color: Rgb,
) -> Option<tiny_skia::Pixmap> {
    use tiny_skia::{Paint, PathBuilder, Stroke, Transform as SkTransform};
    let bw = border_width as f32;
    if bw < 1.0 || w < 1 || h < 1 {
        return None;
    }
    let (pw, ph) = (w + border_width * 2, h + border_width * 2);
    let mut pixmap = tiny_skia::Pixmap::new(pw as u32, ph as u32)?;
    let r = (radius as f32 + bw)
        .min(pw as f32 / 2.0)
        .min(ph as f32 / 2.0);
    let inset = bw / 2.0 + 1.0;
    let (bw_w, bw_h) = ((pw as f32) - inset * 2.0, (ph as f32) - inset * 2.0);
    if bw_w <= 0.0 || bw_h <= 0.0 {
        return None;
    }
    let mut pb = PathBuilder::new();
    let (x, y) = (inset, inset);
    pb.move_to(x + r, y);
    pb.line_to(x + bw_w - r, y);
    pb.quad_to(x + bw_w, y, x + bw_w, y + r);
    pb.line_to(x + bw_w, y + bw_h - r);
    pb.quad_to(x + bw_w, y + bw_h, x + bw_w - r, y + bw_h);
    pb.line_to(x + r, y + bw_h);
    pb.quad_to(x, y + bw_h, x, y + bw_h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    let path = pb.finish()?;
    let (cr, cg, cb) = color;
    let mut paint = Paint::default();
    paint.set_color_rgba8(cr, cg, cb, 255);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: bw,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, SkTransform::identity(), None);
    Some(pixmap)
}

/// 通知ゾーン表示用の角丸枠pixmapを生成する。
///
/// テクスチャサイズはちょうど (w,h)。枠は矩形の **内側** へ
/// `border/2` ほど inset した角丸ストロークで、通知 toast の位置を
/// 控えめに示す (通知ゾーン表示)。
pub(crate) fn zone_frame_pixmap(
    w: i32,
    h: i32,
    radius: f32,
    border: f32,
    color: Rgb,
    alpha: u8,
) -> Option<tiny_skia::Pixmap> {
    use tiny_skia::{Paint, PathBuilder, Stroke, Transform as SkTransform};
    if w < 1 || h < 1 || border < 1.0 || alpha == 0 {
        return None;
    }
    let mut pixmap = tiny_skia::Pixmap::new(w as u32, h as u32)?;
    let inset = border / 2.0;
    let (bw, bh) = ((w as f32) - border, (h as f32) - border);
    if bw <= 0.0 || bh <= 0.0 {
        return None;
    }
    let r = radius.max(0.0).min(bw / 2.0).min(bh / 2.0);
    let mut pb = PathBuilder::new();
    let (x, y) = (inset, inset);
    pb.move_to(x + r, y);
    pb.line_to(x + bw - r, y);
    pb.quad_to(x + bw, y, x + bw, y + r);
    pb.line_to(x + bw, y + bh - r);
    pb.quad_to(x + bw, y + bh, x + bw - r, y + bh);
    pb.line_to(x + r, y + bh);
    pb.quad_to(x, y + bh, x, y + bh - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    let path = pb.finish()?;
    let (cr, cg, cb) = color;
    let mut paint = Paint::default();
    paint.set_color_rgba8(cr, cg, cb, alpha);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: border,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, SkTransform::identity(), None);
    Some(pixmap)
}

/// 方眼グリッドpixmapを生成する。市松塗り (タイル識別用)＋1px線を引く。
pub(crate) fn grid_pixmap(
    w: i32,
    h: i32,
    step_x: i32,
    step_y: i32,
    color: Rgb,
    fill: Option<(Rgb, f32)>,
) -> Option<tiny_skia::Pixmap> {
    use tiny_skia::{Paint, Rect as SkRect, Transform as SkTransform};
    if w < 1 || h < 1 || step_x < 20 || step_y < 20 {
        return None;
    }
    let mut pixmap = tiny_skia::Pixmap::new(w as u32, h as u32)?;
    // 市松塗り (偶数マス目のみ。タイルの区別用)
    if let Some(((fr, fg, fb), fa)) = fill {
        let alpha = (fa.clamp(0.0, 0.5) * 255.0) as u8;
        if alpha > 0 {
            let mut paint = Paint::default();
            paint.set_color_rgba8(fr, fg, fb, alpha);
            paint.anti_alias = false;
            let mut row = 0;
            let mut y = 0;
            while y < h {
                let mut col = 0;
                let mut x = 0;
                while x < w {
                    if (col + row) % 2 == 0 {
                        if let Some(rect) = SkRect::from_xywh(
                            x as f32,
                            y as f32,
                            step_x.min(w - x) as f32,
                            step_y.min(h - y) as f32,
                        ) {
                            pixmap.fill_rect(rect, &paint, SkTransform::identity(), None);
                        }
                    }
                    col += 1;
                    x += step_x;
                }
                row += 1;
                y += step_y;
            }
        }
    }
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.0, color.1, color.2, 255);
    paint.anti_alias = false;
    let mut x = 0;
    while x < w {
        if let Some(rect) = SkRect::from_xywh(x as f32, 0.0, 1.0, h as f32) {
            pixmap.fill_rect(rect, &paint, SkTransform::identity(), None);
        }
        x += step_x;
    }
    let mut y = 0;
    while y < h {
        if let Some(rect) = SkRect::from_xywh(0.0, y as f32, w as f32, 1.0) {
            pixmap.fill_rect(rect, &paint, SkTransform::identity(), None);
        }
        y += step_y;
    }
    Some(pixmap)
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
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            SkTransform::identity(),
            None,
        );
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
        assert!(!c.border_active());
    }

    #[test]
    fn color_and_border_parse() {
        assert_eq!(super::parse_hex_color("#ff0000"), Some((255, 0, 0)));
        assert_eq!(super::parse_hex_color("#0f0"), Some((0, 255, 0)));
        assert_eq!(super::parse_hex_color("red"), None);
        let mut c = EffectsConfig::default();
        c.apply_json(&super::EffectsConfigJson {
            shadow_color: Some("#123456".into()),
            border_width: Some(0),
            border_color: Some("bogus".into()),
            ..Default::default()
        });
        assert_eq!(c.shadow_color, (0x12, 0x34, 0x56));
        assert!(!c.border_active());
        // 不正色は現状維持
        assert_eq!(c.border_color, (91, 108, 255));
    }
}
