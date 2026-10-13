//! 名前付きカーソル (`cursor-shape` やfallback `Named`) のテーマ描画。
//!
//! 方針:
//! - XCURSORテーマからアイコンを読み、テクスチャにして描画する
//! - アニメーションカーソルは最初のフレームのみ (基盤としての簡易実装)
//! - 読み込み失敗時は小さな代替データを使う

use std::{collections::HashMap, io::Read};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportMem,
            element::texture::TextureBuffer,
            gles::{GlesRenderer, GlesTexture},
        },
    },
    utils::{Buffer as BufferCoord, Physical, Point, Size, Transform},
};
use xcursor::{
    CursorTheme,
    parser::{Image, parse_xcursor},
};

/// 解決できなかった場合の代替カーソル画像 (32x32 RGBA)。
fn fallback_cursor() -> (i32, i32, i32, i32, Vec<u8>) {
    let w = 32;
    let h = 32;
    let mut data = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            // 白矢印の簡易形
            if (y >= x && x < 14 && y < 20) || (x > 8 && y > 8 && x < 13 && y < 13) {
                data[i] = 255;
                data[i + 1] = 255;
                data[i + 2] = 255;
                data[i + 3] = 255;
            }
        }
    }
    (w, h, 1, 1, data) // (width, height, xhot, yhot, pixels_rgba)
}

/// 名前付きカーソルのテーマキャッシュ。
/// (icon名, scale) -> (texture, hotspot)
/// rendererと同一コンテキストで再利用する前提。
#[derive(Default)]
pub struct CursorThemeCache {
    textures: HashMap<String, (TextureBuffer<GlesTexture>, Point<i32, Physical>)>,
}

impl CursorThemeCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 名前付きカーソルtextureを解決/生成する。
    /// GPU import失敗時は`None`を返し、呼び出し側はカーソル描画を skip する
    /// (従来の`expect`panicを避ける)。
    pub fn get_or_load(
        &mut self,
        renderer: &mut GlesRenderer,
        icon: &str,
        scale: u32,
    ) -> Option<(&TextureBuffer<GlesTexture>, Point<i32, Physical>)> {
        let key = format!("{icon}:{scale}");
        if !self.textures.contains_key(&key) {
            let Some(data) = self.load_icon(renderer, icon, scale) else {
                return None;
            };
            self.textures.insert(key.clone(), data);
        }
        let (buffer, hotspot) = self.textures.get(&key)?;
        Some((buffer, *hotspot))
    }

    fn load_icon(
        &mut self,
        renderer: &mut GlesRenderer,
        icon: &str,
        scale: u32,
    ) -> Option<(TextureBuffer<GlesTexture>, Point<i32, Physical>)> {
        let theme = CursorTheme::load(
            &std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into()),
        );
        let size = std::env::var("XCURSOR_SIZE")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(24);

        let path = theme.load_icon(icon);
        let (w, h, xhot, yhot, rgba) = match path
            .and_then(|p| std::fs::File::open(p).ok())
            .and_then(|mut f| {
                let mut buf = Vec::new();
                f.read_to_end(&mut buf).ok().map(|_| buf)
            })
            .and_then(|buf| parse_xcursor(&buf))
            .and_then(|images| pick_image(&images, size * scale))
        {
            Some(img) => (
                img.width as i32,
                img.height as i32,
                img.xhot as i32,
                img.yhot as i32,
                img.pixels_rgba,
            ),
            None => fallback_cursor(),
        };

        // メモリ画像をテクスチャとして取り込む (失敗時は描画skipのためNone)
        let texture = match renderer.import_memory(
            &rgba,
            Fourcc::Abgr8888,
            Size::<i32, BufferCoord>::from((w, h)),
            false,
        ) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("cursor texture import failed, skipping cursor: {e:?}");
                return None;
            }
        };
        let buffer = TextureBuffer::from_texture(
            renderer,
            texture,
            (scale as i32).max(1),
            Transform::Normal,
            None,
        );
        Some((buffer, (xhot, yhot).into()))
    }
}

/// 指定サイズに最も近い画像から最初のフレームを選ぶ。
fn pick_image(imgs: &[Image], size: u32) -> Option<Image> {
    let target = size as i32;
    imgs.iter()
        .min_by_key(|img| (img.width as i32 - target).abs())
        .cloned()
}
