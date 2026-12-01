//! テーマ (E-3)。
//!
//! 共有テーマ (global) と出力別テーマ (per-output patch) を保持し、
//! scene の document に **CSS custom property** として注入する。
//!
//! # 全体像
//!
//! - テーマは Rust 側の state (`ThemeState`) が正本。JS/HTTP は patch を
//!   要求し、メインループが適用する (他 API と同じ non-blocking 契約)。
//! - 適用すると各出力の「有効テーマ」 (global + その出力の patch) を計算し、
//!   その出力に属する scene の document へ CSS custom property を注入する。
//! - scene は出力ごとに独立した document を持つため、per-output テーマが
//!   自然に「出力単位」で効く。
//!
//! # CSS custom property
//!
//! 注入するのは html 要素への custom property 宣言のみ (`<style>` ブロック)。
//! scene 側の CSS は `var(--nexus-accent)` などで参照する。
//!
//! ```css
//! html { --nexus-accent: #5b6cff; --nexus-text: #eaf2fb; ... }
//! .bar { background: var(--nexus-panel); color: var(--nexus-text); }
//! ```

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

/// テーマ1件。scene 側からは CSS custom property として見える。
///
/// 値は「そのまま CSS へ流し込む文字列」なので、適用時に検証して
/// CSS _break-out を防ぐ (不正値は拒否して既定値を維持する)。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Theme {
    /// 暗い背景かどうか (UI 側が `color-scheme` として参照する)。
    pub dark: bool,
    /// アクセント色 (主色)。
    pub accent: String,
    /// 本文色。
    pub text: String,
    /// 補助文字色 (キャプション等)。
    pub muted: String,
    /// 背景色。
    pub background: String,
    /// パネル (バー/カード等) の背景色。
    pub panel: String,
    /// パネルの強調背景色 (hover 等)。
    pub panel_alt: String,
    /// 境界線色。
    pub border: String,
    /// 角丸半径 (CSS 長さ)。
    pub radius: String,
    /// 基準フォント (CSS font-family)。
    pub font: String,
    /// 名前付きフォント (UI 側で `var(--nexus-font-<name>)` として参照)。
    pub fonts: BTreeMap<String, String>,
    /// 文字サイズ倍率 (1.0 = 等倍)。
    pub text_scale: f64,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            dark: true,
            accent: "#5b6cff".to_string(),
            text: "#eaf2fb".to_string(),
            muted: "#8fa3b8".to_string(),
            background: "#0d1117".to_string(),
            panel: "#16202e".to_string(),
            panel_alt: "#1d2a3a".to_string(),
            border: "#2b3a4a".to_string(),
            radius: "10px".to_string(),
            font: "sans-serif".to_string(),
            fonts: BTreeMap::new(),
            text_scale: 1.0,
        }
    }
}

/// 色として許可する CSS キーワード (少数のみ)。
const COLOR_KEYWORDS: &[&str] = &[
    "transparent",
    "currentcolor",
    "inherit",
    "initial",
    "unset",
    "none",
];

impl Theme {
    /// テーマ値を CSS へ安全に流し込める形へ検証する。
    ///
    /// 色は `#rgb` / `#rgba` / `#rrggbb` / `#rrggbbaa` と、許可リストの
    /// キーワードのみを受け入れる (CSS 構文の-break out を防ぐため)。
    fn valid_color(value: &str) -> bool {
        let v = value.trim();
        if COLOR_KEYWORDS.contains(&v.to_ascii_lowercase().as_str()) {
            return true;
        }
        let Some(hex) = v.strip_prefix('#') else {
            return false;
        };
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
        matches!(hex.len(), 3 | 4 | 6 | 8)
    }

    /// フォント宣言として安全な文字だけを残して検証する。
    ///
    /// `;` `}` `{` `(` `)` `<` `>` `\` と制御文字は CSS 規則を壊しうるため
    /// 拒否する (引用符と空白・読点・ハイフンは許可する)。
    fn valid_font(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= 256
            && !value.chars().any(|c| {
                c.is_control()
                    || matches!(
                        c,
                        ';' | '}' | '{' | '(' | ')' | '<' | '>' | '\\' | '@' | '$' | '`'
                    )
            })
    }

    /// 角丸半径を CSS 長さへ正規化する (数値は px 扱い)。
    fn normalize_radius(value: &Value) -> Result<String, String> {
        match value {
            Value::Number(n) => {
                let px = n.as_f64().unwrap_or(0.0);
                if !px.is_finite() {
                    return Err("radius: not a finite number".into());
                }
                Ok(format!("{}px", px.clamp(0.0, 64.0)))
            }
            Value::String(s) => {
                let s = s.trim();
                let Some(num) = s.strip_suffix("px") else {
                    return Err("radius: only '<n>px' is supported".into());
                };
                let px: f64 = num
                    .trim()
                    .parse()
                    .map_err(|_| "radius: not a number".to_string())?;
                if !px.is_finite() {
                    return Err("radius: not a finite number".into());
                }
                Ok(format!("{}px", px.clamp(0.0, 64.0)))
            }
            _ => Err("radius: expected a number or '<n>px' string".into()),
        }
    }

    /// patch オブジェクトをテーマへ反映する。
    ///
    /// 未知キーは無視する (前方互換)。不正な値が1つでもあれば `Err` を返し、
    /// **patch 全体を適用しない** (atomic)。テーマが中途半端な状態で
    /// 止まらないことを保証するため、検証してからまとめて適用する。
    pub(crate) fn merge_patch(&mut self, patch: &Value) -> Result<(), String> {
        let Some(map) = patch.as_object() else {
            return Err("theme: expected an object".into());
        };
        let mut errors: Vec<String> = Vec::new();
        // --- 1) 検証 (この段階では self を変更しない) ---
        let mut dark: Option<bool> = None;
        let mut colors: Vec<(&str, String)> = Vec::new();
        let mut radius: Option<String> = None;
        let mut font: Option<String> = None;
        let mut fonts: Vec<(String, String)> = Vec::new();
        let mut text_scale: Option<f64> = None;
        for (key, value) in map {
            match key.as_str() {
                "dark" => match value.as_bool() {
                    Some(v) => dark = Some(v),
                    None => errors.push("dark: expected a boolean".into()),
                },
                "accent" | "text" | "muted" | "background" | "panel" | "panelAlt" | "border" => {
                    let Some(s) = value.as_str() else {
                        errors.push(format!("{key}: expected a color string"));
                        continue;
                    };
                    if !Self::valid_color(s) {
                        errors.push(format!("{key}: invalid color '{s}'"));
                        continue;
                    }
                    colors.push((key.as_str(), s.trim().to_string()));
                }
                "radius" => match Self::normalize_radius(value) {
                    Ok(v) => radius = Some(v),
                    Err(e) => errors.push(e),
                },
                "font" => {
                    let Some(s) = value.as_str() else {
                        errors.push("font: expected a string".into());
                        continue;
                    };
                    if !Self::valid_font(s) {
                        errors.push("font: invalid font declaration".into());
                        continue;
                    }
                    font = Some(s.trim().to_string());
                }
                "fonts" => {
                    let Some(obj) = value.as_object() else {
                        errors.push("fonts: expected an object".into());
                        continue;
                    };
                    for (name, font_value) in obj {
                        let Some(s) = font_value.as_str() else {
                            errors.push(format!("fonts.{name}: expected a string"));
                            continue;
                        };
                        if !Self::valid_font(s) {
                            errors.push(format!("fonts.{name}: invalid font declaration"));
                            continue;
                        }
                        if name.len() > 64
                            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                        {
                            errors.push(format!("fonts.{name}: invalid name"));
                            continue;
                        }
                        fonts.push((name.clone(), s.trim().to_string()));
                    }
                }
                "textScale" => {
                    let Some(n) = value.as_f64() else {
                        errors.push("textScale: expected a number".into());
                        continue;
                    };
                    if !n.is_finite() {
                        errors.push("textScale: not a finite number".into());
                        continue;
                    }
                    text_scale = Some(n.clamp(0.5, 3.0));
                }
                // 未知キーは前方互換のため無視する。
                _ => {}
            }
        }
        if !errors.is_empty() {
            // atomic: 1項目でも不正なら何も適用しない。
            return Err(errors.join("; "));
        }
        // --- 2) 適用 ---
        if let Some(v) = dark {
            self.dark = v;
        }
        for (key, value) in colors {
            match key {
                "accent" => self.accent = value,
                "text" => self.text = value,
                "muted" => self.muted = value,
                "background" => self.background = value,
                "panel" => self.panel = value,
                "panelAlt" => self.panel_alt = value,
                "border" => self.border = value,
                _ => unreachable!(),
            }
        }
        if let Some(v) = radius {
            self.radius = v;
        }
        if let Some(v) = font {
            self.font = v;
        }
        for (name, value) in fonts {
            self.fonts.insert(name, value);
        }
        if let Some(v) = text_scale {
            self.text_scale = v;
        }
        Ok(())
    }

    /// テーマの CSS custom property 宣言 (scene の document 先頭に注入する)。
    ///
    /// `html` セレクタを使うのは、Blitz の HTML パーサが `html` 要素を
    /// 必ず作るため (`:root` の実装差に依存しない)。custom property は
    /// 継承されるので子要素へ伝播する。
    ///
    /// 戻り値は **そのまま document に注入できる `<style>` ブロック**。
    /// 先頭 (scene の CSS より前) に注入するので、scene 側の CSS が
    /// 同じ詳細度で `html`/`body` に custom property を宣言すれば
    /// テーマを上書きできる (CSS の source order による)。
    pub(crate) fn css_variables(&self) -> String {
        let mut out = String::from("<style>html{");
        out.push_str(&format!("--nexus-accent:{};", self.accent));
        out.push_str(&format!("--nexus-text:{};", self.text));
        out.push_str(&format!("--nexus-muted:{};", self.muted));
        out.push_str(&format!("--nexus-background:{};", self.background));
        out.push_str(&format!("--nexus-panel:{};", self.panel));
        out.push_str(&format!("--nexus-panel-alt:{};", self.panel_alt));
        out.push_str(&format!("--nexus-border:{};", self.border));
        out.push_str(&format!("--nexus-radius:{};", self.radius));
        out.push_str(&format!("--nexus-font:{};", self.font));
        out.push_str(&format!("--nexus-text-scale:{};", self.text_scale));
        out.push_str(&format!(
            "--nexus-scheme:{};",
            if self.dark { "dark" } else { "light" }
        ));
        for (name, font) in &self.fonts {
            out.push_str(&format!("--nexus-font-{name}:{font};"));
        }
        out.push_str("}</style>");
        out
    }

    /// テーマの公開JSON (1件)。
    pub(crate) fn to_json(&self) -> Value {
        let mut fonts = Map::new();
        for (name, font) in &self.fonts {
            fonts.insert(name.clone(), Value::String(font.clone()));
        }
        json!({
            "dark": self.dark,
            "accent": self.accent,
            "text": self.text,
            "muted": self.muted,
            "background": self.background,
            "panel": self.panel,
            "panelAlt": self.panel_alt,
            "border": self.border,
            "radius": self.radius,
            "font": self.font,
            "fonts": Value::Object(fonts),
            "textScale": self.text_scale,
        })
    }
}

/// テーマ状態 (global + 出力別 patch)。
#[derive(Clone, Debug, Default)]
pub(crate) struct ThemeState {
    /// 共有テーマ。
    global: Theme,
    /// 出力名ごとの patch (global へ上書き合成する)。
    per_output: BTreeMap<String, Value>,
}

impl ThemeState {
    /// 共有テーマへの patch を適用する。
    pub(crate) fn set_global(&mut self, patch: &Value) -> Result<(), String> {
        let mut theme = self.global.clone();
        theme.merge_patch(patch)?;
        self.global = theme;
        Ok(())
    }

    /// 出力別テーマの patch を適用する。
    ///
    /// patch は global への **差分** として保存する (global が変わっても
    /// 出力別の上書きは_relative_ なまま追従する)。
    ///
    /// 空オブジェクトを渡すと、その出力の patch を削除して global へ戻す。
    pub(crate) fn set_for_output(&mut self, output: &str, patch: &Value) -> Result<(), String> {
        let Some(map) = patch.as_object() else {
            return Err("theme: expected an object".into());
        };
        // 空 patch = 出力別テーマの解除 (global へ戻る)。
        if map.is_empty() {
            self.clear_for_output(output);
            return Ok(());
        }
        // 先に global へ適用して検証する (不正値は保存しない)。
        let mut probe = self.global.clone();
        if let Some(existing) = self.per_output.get(output) {
            probe.merge_patch(existing)?;
        }
        probe.merge_patch(patch)?;

        let mut merged = self
            .per_output
            .get(output)
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        for (k, v) in map {
            merged.insert(k.clone(), v.clone());
        }
        self.per_output
            .insert(output.to_string(), Value::Object(merged));
        Ok(())
    }

    /// 出力別テーマの patch を削除する (global へ戻る)。
    pub(crate) fn clear_for_output(&mut self, output: &str) {
        self.per_output.remove(output);
    }

    /// 指定出力の有効テーマ (global + その出力の patch)。
    pub(crate) fn effective(&self, output: &str) -> Theme {
        let mut theme = self.global.clone();
        if let Some(patch) = self.per_output.get(output) {
            // 保存済み patch は検証済みのはずだが、万一失敗しても既定へ落とす。
            let _ = theme.merge_patch(patch);
        }
        theme
    }

    /// 共有テーマ。
    pub(crate) fn global(&self) -> &Theme {
        &self.global
    }

    /// 公開JSON。
    ///
    /// ```json
    /// { "global": {...}, "perOutput": { "HDMI-1": {...} } }
    /// ```
    pub(crate) fn to_json(&self) -> Value {
        let mut per_output = Map::new();
        for (name, patch) in &self.per_output {
            per_output.insert(name.clone(), patch.clone());
        }
        json!({
            "global": self.global.to_json(),
            "perOutput": Value::Object(per_output),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_matches_the_previous_static_stub() {
        let t = Theme::default();
        assert!(t.dark);
        assert_eq!(t.accent, "#5b6cff");
        assert_eq!(t.text_scale, 1.0);
    }

    #[test]
    fn merge_patch_updates_known_keys_and_ignores_unknown_ones() {
        let mut t = Theme::default();
        t.merge_patch(&json!({
            "accent": "#ff0000",
            "panelAlt": "#00ff00",
            "textScale": 1.5,
            "dark": false,
            "radius": 4,
            "unknownKey": 42,
        }))
        .expect("patch applies");
        assert_eq!(t.accent, "#ff0000");
        assert_eq!(t.panel_alt, "#00ff00");
        assert_eq!(t.text_scale, 1.5);
        assert!(!t.dark);
        assert_eq!(t.radius, "4px");
        // 未知キーは無視される (前方互換)。
        assert_eq!(t.accent, "#ff0000");
    }

    #[test]
    fn merge_patch_rejects_unsafe_colors() {
        let mut t = Theme::default();
        let err = t
            .merge_patch(&json!({"accent": "red;} body{display:none"}))
            .expect_err("injection is rejected");
        assert!(err.contains("accent"), "{err}");
        // 不正値は反映されない。
        assert_eq!(t.accent, "#5b6cff");
    }

    #[test]
    fn merge_patch_is_atomic_when_one_value_is_invalid() {
        let mut t = Theme::default();
        // 1項目でも不正なら patch 全体を適用しない (テーマが中途半端に
        // 止まらないことを保証する)。
        let err = t
            .merge_patch(&json!({"accent": "bad", "dark": false, "textScale": 1.5}))
            .expect_err("invalid patch is rejected");
        assert!(err.contains("accent"), "{err}");
        assert_eq!(t.accent, "#5b6cff");
        assert!(t.dark);
        assert_eq!(t.text_scale, 1.0);
    }

    #[test]
    fn merge_patch_accepts_hex_forms_and_keywords() {
        let mut t = Theme::default();
        t.merge_patch(&json!({
            "accent": "#abc",
            "text": "#aabbccdd",
            "muted": "transparent",
            "border": "CurrentColor",
        }))
        .expect("valid colors apply");
        assert_eq!(t.accent, "#abc");
        assert_eq!(t.text, "#aabbccdd");
        assert_eq!(t.muted, "transparent");
        assert_eq!(t.border, "CurrentColor");
    }

    #[test]
    fn merge_patch_rejects_unsafe_font_declarations() {
        let mut t = Theme::default();
        assert!(t.merge_patch(&json!({"font": "a; } body {"})).is_err());
        assert!(t
            .merge_patch(&json!({"fonts": {"x": "a; } body {"}}))
            .is_err());
        assert_eq!(t.font, "sans-serif");
    }

    #[test]
    fn css_variables_expose_the_documented_names() {
        let css = Theme::default().css_variables();
        for name in [
            "--nexus-accent",
            "--nexus-text",
            "--nexus-muted",
            "--nexus-background",
            "--nexus-panel",
            "--nexus-panel-alt",
            "--nexus-border",
            "--nexus-radius",
            "--nexus-font",
            "--nexus-text-scale",
            "--nexus-scheme",
        ] {
            assert!(css.contains(name), "{name} missing in {css}");
        }
        // document にそのまま注入できる <style> ブロックであること。
        assert!(css.starts_with("<style>html{"), "{css}");
        assert!(css.ends_with("}</style>"), "{css}");
    }

    #[test]
    fn css_variables_include_named_fonts() {
        let mut t = Theme::default();
        t.merge_patch(&json!({"fonts": {"mono": "monospace"}}))
            .expect("font applies");
        assert!(t.css_variables().contains("--nexus-font-mono:monospace;"));
    }

    #[test]
    fn per_output_patch_is_relative_to_the_global_theme() {
        let mut state = ThemeState::default();
        state.set_global(&json!({"accent": "#111111"})).unwrap();
        state
            .set_for_output("HDMI-1", &json!({"accent": "#222222"}))
            .unwrap();

        // 出力別は自分の patch を優先する。
        assert_eq!(state.effective("HDMI-1").accent, "#222222");
        // patch を持たない出力は global を使う。
        assert_eq!(state.effective("eDP-1").accent, "#111111");

        // global を変えても出力別 patch は相対のまま追従する。
        state
            .set_global(&json!({"accent": "#333333", "text": "#ffffff"}))
            .unwrap();
        assert_eq!(state.effective("HDMI-1").accent, "#222222");
        assert_eq!(state.effective("HDMI-1").text, "#ffffff");
        assert_eq!(state.effective("eDP-1").accent, "#333333");
    }

    #[test]
    fn per_output_patch_can_be_cleared() {
        let mut state = ThemeState::default();
        state
            .set_for_output("HDMI-1", &json!({"accent": "#222222"}))
            .unwrap();
        assert_eq!(state.to_json()["perOutput"]["HDMI-1"]["accent"], "#222222");
        // 空 patch を渡すと global へ戻る (解除)。
        state.set_for_output("HDMI-1", &json!({})).unwrap();
        assert!(state.to_json()["perOutput"]
            .as_object()
            .expect("perOutput object")
            .is_empty());
        assert_eq!(state.effective("HDMI-1").accent, Theme::default().accent);
    }

    #[test]
    fn per_output_patch_rejects_invalid_values_without_storing_them() {
        let mut state = ThemeState::default();
        assert!(state
            .set_for_output("HDMI-1", &json!({"accent": "bad"}))
            .is_err());
        assert!(state.to_json()["perOutput"]
            .as_object()
            .expect("perOutput object")
            .is_empty());
    }

    #[test]
    fn theme_json_exposes_global_and_per_output() {
        let mut state = ThemeState::default();
        state.set_global(&json!({"accent": "#abcdef"})).unwrap();
        state
            .set_for_output("HDMI-1", &json!({"panel": "#010203"}))
            .unwrap();
        let json = state.to_json();
        assert_eq!(json["global"]["accent"], "#abcdef");
        assert_eq!(json["perOutput"]["HDMI-1"]["panel"], "#010203");
    }
}
