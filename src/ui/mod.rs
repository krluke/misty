//! UIエンジン抽象化。HTML/CSS を解釈して描画結果（RGBA）を返す。
//!
//! 現行のバックエンドは Blitz (`blitz.rs`)。
//! 将来 `webview-wpe` / `webview-webkitgtk` を同じ trait で追加する。

pub mod assets;
pub mod blitz;
pub(crate) mod scene;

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

    /// フォーカス中の要素がテキスト入力を受け付けるか。
    ///
    /// true の間、キーボードと IME はクライアントへ流さず本エンジンへ渡す。
    fn wants_keyboard(&self) -> bool {
        false
    }

    /// DOM focusが存活しており、Tab navigationを受け付けるか。
    ///
    /// text input以外のcontrolへfocusが移っても、Tab/Shift+Tabだけは文書へ
    /// 渡して次focusへ進める必要がある。
    fn wants_tab(&self) -> bool {
        false
    }

    /// フォーカス中の非テキスト操作要素が Enter/Space の活性化キーを受け取るか。
    ///
    /// キーボードだけで UI を操作するため、`data-misty` を持つ focus 可能な
    /// コントロールにフォーカスがある間は活性化キーを文書へ渡す。
    fn wants_activation(&self) -> bool {
        false
    }

    /// キーを文書へ渡す。消費した (クライアントへ流さない) なら true。
    fn handle_key(&mut self, key: &UiKey) -> bool {
        let _ = key;
        false
    }

    /// `handle_key` が生成した要素イベント (キーボードからの click 等) を取り出す。
    fn take_pending_element_events(&mut self) -> Vec<UiElementEvent> {
        Vec::new()
    }

    /// フォーカス中の要素のアクセシビリティ semantics (role/label 等)。
    fn focused_semantics(&self) -> Option<UiSemantics> {
        None
    }

    /// Read-only accessibility snapshot for external bridges (AccessKit tree).
    fn accessibility_tree_json(&self) -> Option<serde_json::Value> {
        None
    }

    /// IME (変換) イベントを文書へ渡す。Tier 2 (外部IME連携) で使用。
    fn handle_ime(&mut self, event: UiImeEvent) {
        let _ = event;
    }

    /// テキスト入力カーソルの矩形 (CSS px, viewport 座標)。
    /// IME 候補ウィンドウ配置に使う。Tier 2 で使用。
    fn caret_rect(&self) -> Option<(f32, f32, f32, f32)> {
        None
    }

    /// フォーカス中のテキスト入力の周辺テキスト `(text, cursor_bytes, anchor_bytes)`。
    /// IME の文脈変換 (`set_surrounding_text`) に使う。Tier 2 で使用。
    fn surrounding_text(&self) -> Option<(String, usize, usize)> {
        None
    }
}

/// 修飾キー状態 (プラットフォーム非依存)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UiMods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

/// オーバーレイへ渡すキー (プラットフォーム非依存)。
#[derive(Debug, Clone)]
pub struct UiKey {
    /// レイアウト解決済みの文字。Ctrl+C 等では修飾前の文字 ("c")。
    pub text: Option<String>,
    /// 意味を持つキー (方向/Backspace 等)。
    pub named: Option<UiNamedKey>,
    pub mods: UiMods,
}

/// 名前付きキー。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiNamedKey {
    Enter,
    Backspace,
    Delete,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    Escape,
}

/// オーバーレイの IME イベント (Wayland の入力メソッドから翻訳)。
/// Tier 2 (外部IME連携) で使用する。詳細は `docs/ime.md`。
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiImeEvent {
    /// 確定文字列。
    Commit(String),
    /// 変換中文字列。`cursor` は (begin, end) のバイト位置。None でクリア。
    Preedit {
        text: String,
        cursor: Option<(usize, usize)>,
    },
    /// カーソル周辺の削除要求 (前/後のバイト数)。
    DeleteSurrounding { before: usize, after: usize },
    /// IME 有効化。
    Enabled,
    /// IME 無効化。
    Disabled,
}

/// ヒットテスト結果 (要素情報)。
#[derive(Debug, Clone)]
pub struct UiHit {
    pub tag: String,
    pub id: Option<String>,
    /// 要素ボックス内の相対座標。
    pub x: f32,
    pub y: f32,
    /// `data-misty` 属性を持つ = テンプレートが操作を希望している要素。
    pub interactive: bool,
}

/// フォーカス中の要素のアクセシビリティ semantics (AccessKit 由来)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSemantics {
    /// AccessKit の Role 名 (例: `"Button"`, `"TextInput"`)。
    pub role: String,
    /// `aria-label` または要素のテキスト/プレースホルダ。
    pub label: Option<String>,
    /// `aria-description`。
    pub description: Option<String>,
    /// `aria-disabled` / disabled。
    pub disabled: bool,
}

/// オーバーレイ要素のイベント (`__misty_on_element` へ渡す)。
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
    /// `data-misty` 要素の enter/leave イベント。
    pub events: Vec<UiElementEvent>,
}

#[cfg(test)]
mod tests {
    use super::{UiHover, UiImeEvent, UiMods};

    #[test]
    fn ui_modifiers_default_to_unmodified() {
        let mods = UiMods::default();
        assert!(!mods.ctrl);
        assert!(!mods.alt);
        assert!(!mods.shift);
        assert!(!mods.meta);
    }

    #[test]
    fn hover_starts_without_changes_or_events() {
        let hover = UiHover::default();
        assert!(!hover.changed);
        assert!(hover.events.is_empty());
    }

    #[test]
    fn ime_events_compare_by_payload() {
        assert_eq!(
            UiImeEvent::Commit("a".into()),
            UiImeEvent::Commit("a".into())
        );
        assert_ne!(
            UiImeEvent::Commit("a".into()),
            UiImeEvent::Commit("b".into())
        );
    }
}
