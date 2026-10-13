//! Phase 4: アニメーション・トランジション基盤。
//!
//! 方針 (前回合意のハイブリッド設計):
//! - JSは「指示」(期間・easing・ON/OFF)のみ。60fps補間・合成はRust側
//! - 位置スライド + フェード (alpha) を扱う。サイズはconfigure即時反映
//!   (アニメ中のconfigure連打はクライアント負荷になるため)
//! - close後のフェードアウト・完全なdamage追跡は将来拡張

use std::{collections::HashMap, time::Instant};

/// イージング種別。JSの文字列指定 (`linear`/`cubic-out`/`cubic-in-out`) に対応。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Easing {
    Linear,
    #[default]
    CubicOut,
    CubicInOut,
}

impl Easing {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "linear" => Self::Linear,
            "cubic-in-out" | "ease-in-out" => Self::CubicInOut,
            _ => Self::CubicOut,
        }
    }

    /// t in [0,1] -> eased [0,1]
    pub fn apply(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::CubicOut => 1.0 - (1.0 - t).powi(3),
            Self::CubicInOut => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
        }
    }
}

/// JS (`Nexus.configure({animations})`) からの設定。省略時は現状維持。
#[derive(Debug, Clone, Copy)]
pub struct AnimConfig {
    pub enabled: bool,
    pub duration_ms: u64,
    pub easing: Easing,
    pub fade: bool,
    pub slide: bool,
}

impl Default for AnimConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: 220,
            easing: Easing::CubicOut,
            fade: true,
            slide: true,
        }
    }
}

/// `animations` キーのJSON形。すべて省略可。
#[derive(Debug, Default, serde::Deserialize)]
pub struct AnimConfigJson {
    pub enabled: Option<bool>,
    #[serde(rename = "duration")]
    pub duration_ms: Option<u64>,
    pub easing: Option<String>,
    pub fade: Option<bool>,
    pub slide: Option<bool>,
    #[serde(rename = "reduceMotion")]
    pub reduce_motion: Option<bool>,
}

/// `__nexus_on_transition(kind, win)` の返値形。すべて省略可で全体設定にフォールバック。
#[derive(Debug, Default, serde::Deserialize)]
pub struct TransitionSpec {
    #[serde(rename = "duration")]
    pub duration_ms: Option<u64>,
    pub easing: Option<String>,
    pub fade: Option<bool>,
    pub slide: Option<bool>,
}

impl AnimConfig {
    /// 個別指定を全体設定に重ねた実効設定を作る。
    pub fn with_override(&self, spec: &TransitionSpec) -> AnimConfig {
        let mut out = *self;
        if let Some(v) = spec.duration_ms {
            out.duration_ms = v.min(2000);
        }
        if let Some(e) = &spec.easing {
            out.easing = Easing::parse(e);
        }
        if let Some(v) = spec.fade {
            out.fade = v;
        }
        if let Some(v) = spec.slide {
            out.slide = v;
        }
        out
    }

    pub fn apply_json(&mut self, j: &AnimConfigJson) {
        if let Some(v) = j.enabled {
            self.enabled = v;
        }
        if let Some(v) = j.duration_ms {
            self.duration_ms = v.min(2000);
        }
        if let Some(e) = &j.easing {
            self.easing = Easing::parse(e);
        }
        if let Some(v) = j.fade {
            self.fade = v;
        }
        if let Some(v) = j.slide {
            self.slide = v;
        }
        // reduceMotionはテーマ由来の非常停止: trueなら全体を無効化する
        if j.reduce_motion == Some(true) {
            self.enabled = false;
        }
    }
}

/// トランジション種別 (将来の`__nexus_on_transition`フック用に保持)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    Open,
    Move,
}

#[derive(Debug, Clone, Copy)]
struct Transition {
    from_x: f64,
    from_y: f64,
    to_x: f64,
    to_y: f64,
    fade_in: bool,
    start: Instant,
    duration_ms: u64,
    easing: Easing,
}

/// ウィンドウID毎の進行中トランジション管理。
#[derive(Debug, Default)]
pub struct AnimManager {
    active: HashMap<u32, Transition>,
}

impl AnimManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 目標配置へのトランジションを開始する。
    /// - 新規ウィンドウ (`is_new`) はフェードイン付き
    /// - 既存の移動は位置スライドのみ
    /// - 無効時・変化なし・期間0は登録せず即時配置に任せる
    pub fn start(
        &mut self,
        id: u32,
        from: (i32, i32),
        to: (i32, i32),
        is_new: bool,
        cfg: &AnimConfig,
        now: Instant,
    ) -> TransitionKind {
        let kind = if is_new {
            TransitionKind::Open
        } else {
            TransitionKind::Move
        };
        if !cfg.enabled || cfg.duration_ms == 0 {
            self.active.remove(&id);
            return kind;
        }
        let moved = cfg.slide && (from.0 != to.0 || from.1 != to.1);
        let fade = cfg.fade && is_new;
        if !moved && !fade {
            self.active.remove(&id);
            return kind;
        }
        self.active.insert(
            id,
            Transition {
                from_x: from.0 as f64,
                from_y: from.1 as f64,
                to_x: to.0 as f64,
                to_y: to.1 as f64,
                fade_in: fade,
                start: now,
                duration_ms: cfg.duration_ms,
                easing: cfg.easing,
            },
        );
        kind
    }

    /// 現在の補間位置・不透明度を返す。完了済みは除去してNone。
    /// 戻り値: (x, y, alpha)
    pub fn sample(&mut self, id: u32, now: Instant) -> Option<(f64, f64, f32)> {
        let t = self.active.get(&id)?;
        let elapsed = now.duration_since(t.start).as_millis() as f64;
        let total = t.duration_ms.max(1) as f64;
        let p = t.easing.apply((elapsed / total) as f32);
        let x = t.from_x + (t.to_x - t.from_x) * p as f64;
        let y = t.from_y + (t.to_y - t.from_y) * p as f64;
        let alpha = if t.fade_in { p.clamp(0.0, 1.0) } else { 1.0 };
        if elapsed >= total {
            self.active.remove(&id);
            return None;
        }
        Some((x, y, alpha))
    }

    /// 破棄されたウィンドウの残骸掃除。
    pub fn remove(&mut self, id: u32) {
        self.active.remove(&id);
    }

    pub fn has_active(&self) -> bool {
        !self.active.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.active.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{AnimConfig, AnimManager, Easing};
    use std::time::{Duration, Instant};

    #[test]
    fn easing_bounds() {
        for e in [Easing::Linear, Easing::CubicOut, Easing::CubicInOut] {
            assert!((e.apply(0.0) - 0.0).abs() < 1e-6);
            assert!((e.apply(1.0) - 1.0).abs() < 1e-6);
            let m = e.apply(0.5);
            assert!(m > 0.0 && m < 1.0, "mid must be interior");
        }
        assert!(Easing::CubicOut.apply(0.5) > 0.5);
    }

    #[test]
    fn easing_parse() {
        assert_eq!(Easing::parse("linear"), Easing::Linear);
        assert_eq!(Easing::parse("cubic-in-out"), Easing::CubicInOut);
        assert_eq!(Easing::parse("unknown"), Easing::CubicOut);
    }

    #[test]
    fn move_completes_and_prunes() {
        let mut m = AnimManager::new();
        let cfg = AnimConfig::default();
        let t0 = Instant::now();
        m.start(1, (0, 0), (100, 0), false, &cfg, t0);
        assert_eq!(m.len(), 1);
        // 期間内は補間値を返す
        let mid = t0 + Duration::from_millis(cfg.duration_ms / 2);
        let (x, _, a) = m.sample(1, mid).expect("active");
        assert!(x > 0.0 && x < 100.0);
        assert_eq!(a, 1.0);
        // 期間後は除去してNone
        let end = t0 + Duration::from_millis(cfg.duration_ms + 50);
        assert!(m.sample(1, end).is_none());
        assert_eq!(m.len(), 0);
    }

    #[test]
    fn disabled_registers_nothing() {
        let mut m = AnimManager::new();
        let mut cfg = AnimConfig::default();
        cfg.enabled = false;
        m.start(1, (0, 0), (100, 100), true, &cfg, Instant::now());
        assert_eq!(m.len(), 0);
    }

    #[test]
    fn override_spec() {
        let cfg = AnimConfig::default();
        let spec: super::TransitionSpec =
            serde_json::from_str(r#"{"duration":100,"easing":"linear","fade":false}"#)
                .expect("parse");
        let eff = cfg.with_override(&spec);
        assert_eq!(eff.duration_ms, 100);
        assert_eq!(eff.easing, Easing::Linear);
        assert!(!eff.fade);
        assert_eq!(eff.slide, cfg.slide);
        // 空指定は全体設定のまま
        let empty: super::TransitionSpec =
            serde_json::from_str(r#"{"unknown":1}"#).expect("parse");
        let eff2 = cfg.with_override(&empty);
        assert_eq!(eff2.duration_ms, cfg.duration_ms);
    }

    #[test]
    fn config_json_reduce_motion_disables() {
        let mut cfg = AnimConfig::default();
        let j = super::AnimConfigJson {
            reduce_motion: Some(true),
            ..Default::default()
        };
        cfg.apply_json(&j);
        assert!(!cfg.enabled);
    }
}
