//! UIエンジン抽象化。HTML/CSS を解釈して描画結果（RGBA）を返す。
//!
//! 現行のバックエンドは Blitz (`blitz.rs`)。
//! 将来 `webview-wpe` / `webview-webkitgtk` を同じ trait で追加する。

pub mod assets;
pub mod blitz;

/// エンジンが1フレーム分に描画した結果。RGBA8 (premultiplied)。
pub struct UiFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// UIエンジン。HTML を与えてオフスクリーン描画する。
pub trait UiEngine {
    /// HTML を差し替える (viewport は物理px、scale は hidpi)。
    fn set_html(&mut self, html: &str, width: u32, height: u32, scale: f64) -> anyhow::Result<()>;

    /// 現在の文書を描画して RGBA を返す。
    fn render(&mut self) -> anyhow::Result<UiFrame>;

    /// 直近の `render()` に要した時間 (ms)。診断用 (既定 0)。
    fn last_render_ms(&self) -> f64 {
        0.0
    }
}

/// ヒットテスト結果 (要素情報)。
#[derive(Debug, Clone)]
pub struct UiHit {
    pub tag: String,
    pub id: Option<String>,
    /// 要素ボックス内の相対座標。
    pub x: f32,
    pub y: f32,
    /// `data-nexus` 属性を持つ = テンプレートが操作を希望している要素。
    pub interactive: bool,
}

/// オーバーレイ要素のイベント (`__nexus_on_element` へ渡す)。
#[derive(Debug, Clone)]
pub struct UiElementEvent {
    /// "click" / "enter" / "leave" / "focus" / "blur"
    pub kind: &'static str,
    pub tag: String,
    pub id: Option<String>,
    /// イベント発生位置 (CSS px, ビューポート座標)。
    pub x: f32,
    pub y: f32,
}

/// ホバー更新の結果。
#[derive(Debug, Default)]
pub struct UiHover {
    /// ホバー状態が変化した (`:hover` の再描画が必要)。
    pub changed: bool,
    /// `data-nexus` 要素の enter/leave イベント。
    pub events: Vec<UiElementEvent>,
}
