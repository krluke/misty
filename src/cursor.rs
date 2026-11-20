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
        renderer::{element::memory::MemoryRenderBuffer, gles::GlesRenderer},
    },
    utils::{Buffer as BufferCoord, Physical, Point, Size, Transform},
};
use xcursor::{
    parser::{parse_xcursor, Image},
    CursorTheme,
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
/// (icon名, scale) -> (memory buffer, hotspot)
/// HWカーソル面はメモリ裏付けの要素のみコピー可能なため、GPUテクスチャではなく
/// `MemoryRenderBuffer` で保持する。
#[derive(Default)]
pub struct CursorThemeCache {
    buffers: HashMap<String, (MemoryRenderBuffer, Point<i32, Physical>)>,
}

impl CursorThemeCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 名前付きカーソルを解決/生成する。
    /// 失敗時は`None`を返し、呼び出し側はカーソル描画を skip する。
    pub fn get_or_load(
        &mut self,
        _renderer: &mut GlesRenderer,
        icon: &str,
        scale: u32,
    ) -> Option<(&MemoryRenderBuffer, Point<i32, Physical>)> {
        let key = format!("{icon}:{scale}");
        if !self.buffers.contains_key(&key) {
            let data = self.load_icon(icon, scale)?;
            self.buffers.insert(key.clone(), data);
        }
        let (buffer, hotspot) = self.buffers.get(&key)?;
        Some((buffer, *hotspot))
    }

    fn load_icon(
        &mut self,
        icon: &str,
        scale: u32,
    ) -> Option<(MemoryRenderBuffer, Point<i32, Physical>)> {
        let theme =
            CursorTheme::load(&std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into()));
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

        // xcursorの画素は RGBA バイト順。DRMカーソル面/BOは ARGB8888
        // (メモリ上は B,G,R,A) のため R と B を入れ替える。
        // 値はプリマルチプライドのまま (KMSカーソル面はプリマルチプライド前提)。
        let mut argb = rgba;
        for px in argb.chunks_mut(4) {
            px.swap(0, 2);
        }
        let buffer = MemoryRenderBuffer::from_slice(
            &argb,
            Fourcc::Argb8888,
            Size::<i32, BufferCoord>::from((w, h)),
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

#[cfg(test)]
mod tests {
    use super::{fallback_cursor, pick_image};
    use xcursor::parser::Image;

    fn image(width: u32) -> Image {
        Image {
            size: width,
            width,
            height: width,
            xhot: 0,
            yhot: 0,
            delay: 0,
            pixels_rgba: vec![0; (width * width * 4) as usize],
            pixels_argb: vec![0; (width * width * 4) as usize],
        }
    }

    #[test]
    fn picks_cursor_nearest_to_requested_size() {
        let images = [image(16), image(24), image(48)];
        assert_eq!(pick_image(&images, 25).unwrap().width, 24);
        assert_eq!(pick_image(&images, 40).unwrap().width, 48);
        assert!(pick_image(&[], 24).is_none());
    }

    #[test]
    fn fallback_cursor_has_valid_rgba_pixels() {
        let (w, h, xhot, yhot, pixels) = fallback_cursor();
        assert_eq!((w, h), (32, 32));
        assert!((0..w).contains(&xhot) && (0..h).contains(&yhot));
        assert_eq!(pixels.len(), (w * h * 4) as usize);
        assert!(pixels.chunks(4).any(|px| px[3] == 255));
        assert!(pixels.chunks(4).all(|px| px[3] == 0 || px[3] == 255));
    }
}
