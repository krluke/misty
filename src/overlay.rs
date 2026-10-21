//! 内蔵HTMLオーバーレイの状態とテクスチャキャッシュ。
//! NexusState からサブステートとして分離 (挙動は不変)。

use super::*;

#[derive(Default)]
pub(crate) struct OverlayState {
    /// JS指定のオーバーレイHTML (None=内蔵既定)
    pub(crate) custom: Option<String>,
    /// オーバーレイのGPUテクスチャ (dirty時に再生成)
    pub(crate) tex: Option<GlesTexture>,
    pub(crate) tex_size: (i32, i32),
    pub(crate) dirty: bool,
    pub(crate) frame: u64,
    /// 前回描画したHTMLのハッシュ (内容不変の再生成スキップ用)
    pub(crate) html_hash: u64,
}
