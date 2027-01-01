//! 描画テクスチャのキャッシュ群 (タイトルバー/方眼/Marks縁/screencopy)。
//! MistyState からサブステートとして分離 (挙動は不変)。

use super::*;

/// サイズや内容が変わったときだけ再生成するGPUテクスチャ。
#[derive(Default)]
pub(crate) struct TexCaches {
    /// タイトルバーテクスチャキャッシュ: (w,title)
    pub(crate) title_tex: HashMap<(i32, String), TextureBuffer<GlesTexture>>,
    /// 方眼テクスチャキャッシュ (出力ごと。サイズ/scale が異なる出力が同時に動くため)
    pub(crate) grid_tex: HashMap<String, (GridTexKey, GlesTexture)>,
    /// Marks縁テクスチャキャッシュ
    pub(crate) mark_tex: HashMap<MarkTexKey, GlesTexture>,
    /// screencopy 用オフスクリーンテクスチャ (サイズ一致時に再利用)
    pub(crate) screencopy_tex: Option<GlesTexture>,
}

/// シーン要素キャッシュの一致判定キー。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SceneKey {
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) commits: u64,
    pub(crate) windows: usize,
    /// windowのmap/raise/unmapによるstack順序の世代。
    pub(crate) stack_revision: u64,
    pub(crate) scale: f64,
    pub(crate) transform: Transform,
    /// 出力のグローバル論理原点。出力移動後の古い要素再利用を防ぐ。
    pub(crate) origin_x: f64,
    pub(crate) origin_y: f64,
}

/// 前回描画時のウィンドウの描画境界と不透明度。
///
/// アニメーションで位置・サイズ・フェードが変わったとき、旧新両方の
/// 矩形を部分damageへ出すために使う。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WindowDrawState {
    pub(crate) bounds: Rectangle<i32, Physical>,
    /// 実際に描画したクライアントsurface領域 (装飾・影を含まない)。
    /// 装飾の外接矩形が同じでも、クライアントのバッファサイズや光学スケールが
    /// 変われば旧領域を消すdamageが必要になる。
    pub(crate) surface_bounds: Rectangle<i32, Physical>,
    pub(crate) alpha_bits: u32,
}

/// ポインタ移動だけのフレームで要素構築を省略するためのキャッシュ。
#[derive(Default)]
pub(crate) struct SceneCache {
    /// 直近に安定状態で構築したシーンのキー (Noneなら再利用不可)
    pub(crate) key: Option<SceneKey>,
    /// 直近に安定状態で構築した描画要素
    pub(crate) elements: Vec<MistyRenderElement>,
    /// 前回描画時のウィンドウごとの描画境界 (ID → bounds/alpha)。
    pub(crate) window_draw: HashMap<u32, WindowDrawState>,
    /// キャッシュ再利用回数 (診断用)
    pub(crate) hits: u64,
    /// 再構築回数 (診断用)
    pub(crate) misses: u64,
}

#[cfg(test)]
mod tests {
    use super::{SceneCache, SceneKey};
    use smithay::utils::Transform;

    fn key() -> SceneKey {
        SceneKey {
            w: 1920,
            h: 1080,
            commits: 7,
            windows: 2,
            stack_revision: 4,
            scale: 1.5,
            transform: Transform::Normal,
            origin_x: 0.0,
            origin_y: 0.0,
        }
    }

    #[test]
    fn scene_key_changes_with_scene_inputs() {
        assert_eq!(key(), key());
        let mut changed = key();
        changed.commits += 1;
        assert_ne!(key(), changed);
        changed = key();
        changed.stack_revision += 1;
        assert_ne!(key(), changed);
        changed = key();
        changed.scale = 2.0;
        assert_ne!(key(), changed);
        changed = key();
        changed.origin_x = 1920.0;
        assert_ne!(key(), changed);
    }

    #[test]
    fn scene_cache_starts_empty() {
        let cache = SceneCache::default();
        assert!(cache.key.is_none());
        assert!(cache.elements.is_empty());
        assert_eq!(cache.hits, 0);
        assert_eq!(cache.misses, 0);
    }
}
