//! 描画テクスチャのキャッシュ群 (タイトルバー/方眼/Marks縁/screencopy)。
//! NexusState からサブステートとして分離 (挙動は不変)。

use super::*;

/// サイズや内容が変わったときだけ再生成するGPUテクスチャ。
#[derive(Default)]
pub(crate) struct TexCaches {
    /// タイトルバーテクスチャキャッシュ: (w,title)
    pub(crate) title_tex: HashMap<(i32, String), TextureBuffer<GlesTexture>>,
    /// 方眼テクスチャキャッシュ
    pub(crate) grid_tex: Option<(GridTexKey, GlesTexture)>,
    /// Marks縁テクスチャキャッシュ
    pub(crate) mark_tex: HashMap<MarkTexKey, GlesTexture>,
    /// screencopy 用オフスクリーンテクスチャ (サイズ一致時に再利用)
    pub(crate) screencopy_tex: Option<GlesTexture>,
}
