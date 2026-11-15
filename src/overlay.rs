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
    /// 現在表示中のオーバーレイ画像 (transitionで使う)。
    pub(crate) last: Option<tiny_skia::Pixmap>,
    /// クロスフェード元/先。
    pub(crate) prev: Option<tiny_skia::Pixmap>,
    pub(crate) next: Option<tiny_skia::Pixmap>,
    /// 進行中のクロスフェード (開始時刻, 時間ms)。
    pub(crate) trans: Option<(std::time::Instant, u32)>,
    /// 直近に描画したオーバーレイの内容ハッシュ (アニメ検出用)。
    pub(crate) framesig: u64,
    /// CSSアニメ/トランジション等で内容が変化し続けているか (連続描画の判定)。
    pub(crate) animating: bool,
    /// 出力名ごとの専用オーバーレイ (`Nexus.setOverlayFor`)。
    pub(crate) per_output: std::collections::HashMap<String, PerOutputOverlay>,
}

/// 出力専用オーバーレイ。出力ごとに別のHTMLを描く (transition は使わない)。
#[derive(Default)]
pub(crate) struct PerOutputOverlay {
    pub(crate) html: String,
    /// 直近レンダリングの内容ハッシュ。
    pub(crate) hash: u64,
    /// テクスチャ化済みのサイズ。
    pub(crate) size: (i32, i32),
    /// 出力別オーバーレイのテクスチャ。
    pub(crate) tex: Option<GlesTexture>,
}
