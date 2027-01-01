//! Phase 4: アニメーション・トランジション基盤。
//!
//! 方針 (前回合意のハイブリッド設計):
//! - JSは「指示」(期間・easing・ON/OFF)のみ。60fps補間・合成はRust側
//! - 位置・サイズ補間 + フェード (alpha) を扱う。
//! - ズーム時のconfigureは既定で即時、`resize: "defer"` で完了後へ遅延できる
//! - close時のフェード期間・easingもwindow単位で上書き可能

use std::{collections::HashMap, time::Instant};

/// イージング種別。JSの文字列指定 (`linear`/`cubic-out`/`cubic-in-out` 等) に対応。
///
/// JS側 (`Misty.ease`) と同じ曲線を使う。未指定・未知の指定は `cubic-out`。
/// 一括管理のため、全体の既定は `AnimConfig.easing` で指定する。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Easing {
    Linear,
    CubicIn,
    #[default]
    CubicOut,
    CubicInOut,
    QuadIn,
    QuadOut,
    QuadInOut,
    SineIn,
    SineOut,
    SineInOut,
    BackIn,
    BackOut,
    /// CSS `cubic-bezier(x1, y1, x2, y2)`。x1/x2 は [0,1]。
    CubicBezier(f32, f32, f32, f32),
}

fn parse_cubic_bezier(s: &str) -> Option<Easing> {
    let lower = s.trim().to_ascii_lowercase();
    let inner = lower.strip_prefix("cubic-bezier(")?;
    let inner = inner.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return None;
    }
    let v: Vec<f32> = parts
        .iter()
        .map(|part| part.parse::<f32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if v.iter().any(|n| !n.is_finite()) {
        return None;
    }
    let (x1, y1, x2, y2) = (v[0], v[1], v[2], v[3]);
    if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
        return None;
    }
    Some(Easing::CubicBezier(x1, y1, x2, y2))
}

fn cubic_bezier_coord(t: f32, a1: f32, a2: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * u * u * t * a1 + 3.0 * u * t * t * a2 + t * t * t
}

impl Easing {
    pub fn parse(s: &str) -> Self {
        if let Some(bezier) = parse_cubic_bezier(s) {
            return bezier;
        }
        match s.trim().to_ascii_lowercase().as_str() {
            "linear" => Self::Linear,
            "cubic-in" | "ease-in" => Self::CubicIn,
            "cubic-out" | "ease-out" => Self::CubicOut,
            "cubic-in-out" | "ease-in-out" => Self::CubicInOut,
            "quad-in" => Self::QuadIn,
            "quad-out" => Self::QuadOut,
            "quad-in-out" => Self::QuadInOut,
            "sine-in" => Self::SineIn,
            "sine-out" => Self::SineOut,
            "sine-in-out" => Self::SineInOut,
            "back-in" => Self::BackIn,
            "back-out" => Self::BackOut,
            _ => Self::CubicOut,
        }
    }

    /// 設定へ書き戻すための名前。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::CubicIn => "cubic-in",
            Self::CubicOut => "cubic-out",
            Self::CubicInOut => "cubic-in-out",
            Self::QuadIn => "quad-in",
            Self::QuadOut => "quad-out",
            Self::QuadInOut => "quad-in-out",
            Self::SineIn => "sine-in",
            Self::SineOut => "sine-out",
            Self::SineInOut => "sine-in-out",
            Self::BackIn => "back-in",
            Self::BackOut => "back-out",
            Self::CubicBezier(..) => "cubic-bezier",
        }
    }

    /// t in [0,1] -> eased [0,1]
    ///
    /// `back-*` は Overshoot するため [0,1] を超えることがある (意図的)。
    pub fn apply(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::CubicIn => t.powi(3),
            Self::CubicOut => 1.0 - (1.0 - t).powi(3),
            Self::CubicInOut => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
            Self::QuadIn => t * t,
            Self::QuadOut => 1.0 - (1.0 - t) * (1.0 - t),
            Self::QuadInOut => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(2) / 2.0
                }
            }
            Self::SineIn => 1.0 - (t * std::f32::consts::FRAC_PI_2).cos(),
            Self::SineOut => (t * std::f32::consts::FRAC_PI_2).sin(),
            Self::SineInOut => (1.0 - (t * std::f32::consts::PI).cos()) / 2.0,
            Self::BackIn => {
                // 標準の back-in 曲線 (JS側 `backin` と同じ)。
                const C1: f32 = 1.70158;
                const C3: f32 = C1 + 1.0;
                C3 * t * t * t - C1 * t * t
            }
            Self::BackOut => {
                const C1: f32 = 1.70158;
                const C3: f32 = C1 + 1.0;
                let u = t - 1.0;
                1.0 + C3 * u * u * u + C1 * u * u
            }
            Self::CubicBezier(x1, y1, x2, y2) => {
                if t <= 0.0 {
                    return 0.0;
                }
                if t >= 1.0 {
                    return 1.0;
                }
                // CSSのprogress xから媒介変数tを求める。Newton法→二分法。
                let x1 = *x1;
                let y1 = *y1;
                let x2 = *x2;
                let y2 = *y2;
                let mut guess = t;
                for _ in 0..8 {
                    let x = cubic_bezier_coord(guess, x1, x2) - t;
                    if x.abs() < 1e-6 {
                        break;
                    }
                    let u = 1.0 - guess;
                    let dx = 3.0 * u * u * x1
                        + 6.0 * u * guess * (x2 - x1)
                        + 3.0 * guess * guess * (1.0 - x2);
                    if dx.abs() < 1e-6 {
                        break;
                    }
                    guess = (guess - x / dx).clamp(0.0, 1.0);
                }
                if (cubic_bezier_coord(guess, x1, x2) - t).abs() > 1e-4 {
                    let mut lo = 0.0f32;
                    let mut hi = 1.0f32;
                    for _ in 0..32 {
                        guess = 0.5 * (lo + hi);
                        let x = cubic_bezier_coord(guess, x1, x2);
                        if (x - t).abs() < 1e-5 {
                            break;
                        }
                        if x < t {
                            lo = guess;
                        } else {
                            hi = guess;
                        }
                    }
                }
                cubic_bezier_coord(guess, y1, y2)
            }
        }
    }
}

/// 拡大縮小 (ズーム) アニメーション。サイズ変化を伴うレイアウトに使う。
/// `Misty.configure({animations:{zoom:{enabled,duration,easing}}})` で指定。
#[derive(Debug, Clone, Copy)]
pub struct ZoomAnim {
    pub enabled: bool,
    pub duration_ms: u64,
    pub easing: Easing,
}

impl Default for ZoomAnim {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: 240,
            easing: Easing::CubicOut,
        }
    }
}

/// カメラ移動時のタイル基盤 (Marks) アニメーション品質。
/// - `Low`: 補間しない (即時配置)
/// - `Medium`: 目標サイズの角丸テクスチャを縮尺して描く (軽い。既定)
/// - `High`: 補間サイズの角丸テクスチャを毎フレーム生成する (重いが滑らかで滲まない)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkQuality {
    Low,
    #[default]
    Medium,
    High,
}

impl MarkQuality {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "low" | "off" | "none" | "false" => Some(MarkQuality::Low),
            "medium" | "med" | "mid" | "normal" => Some(MarkQuality::Medium),
            "high" | "quality" => Some(MarkQuality::High),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MarkQuality::Low => "low",
            MarkQuality::Medium => "medium",
            MarkQuality::High => "high",
        }
    }
}

/// JS (`Misty.configure({animations})`) からの設定。省略時は現状維持。
#[derive(Debug, Clone, Copy)]
pub struct AnimConfig {
    pub enabled: bool,
    /// reduceMotion (視差効果を減らす)。有効時はアニメーションを
    /// 即時反映へ落とす (timelineも最終値へ即時適用)。
    pub reduced_motion: bool,
    pub duration_ms: u64,
    pub easing: Easing,
    pub fade: bool,
    pub slide: bool,
    /// 拡大縮小 (サイズ変化) 専用の期間・easing・ON/OFF
    pub zoom: ZoomAnim,
    /// カメラ移動時のタイル基盤 (Marks) アニメーション品質
    pub marks: MarkQuality,
    /// 1フレームのアニメーション更新予算 (ms)。超過分は次回フレームへ回す。
    pub frame_budget_ms: u64,
    /// `__misty_on_transition` の `from` 上書き (出力ローカル論理px)。
    pub from_rect: Option<TransitionRect>,
    /// サイズ変化時のconfigureタイミング。
    pub resize_mode: ResizeMode,
}

/// トランジション開始矩形 (出力ローカル論理px)。
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
pub struct TransitionRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// ズーム時のクライアント再configureポリシー。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResizeMode {
    /// 現行どおり即時configure。
    #[default]
    Immediate,
    /// アニメーション完了までconfigureを遅延し、旧バッファをスケール表示。
    Defer,
}

impl ResizeMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "immediate" | "now" => Some(Self::Immediate),
            "defer" | "deferred" | "after" | "end" => Some(Self::Defer),
            _ => None,
        }
    }
}

impl Default for AnimConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            reduced_motion: false,
            duration_ms: 220,
            easing: Easing::CubicOut,
            fade: true,
            slide: true,
            zoom: ZoomAnim::default(),
            marks: MarkQuality::default(),
            frame_budget_ms: DEFAULT_FRAME_BUDGET_MS,
            from_rect: None,
            resize_mode: ResizeMode::Immediate,
        }
    }
}

/// 既定の1フレームアニメーション予算 (ms)。
pub const DEFAULT_FRAME_BUDGET_MS: u64 = 8;

crate::schema::json_schema! {
    /// `animations` キーのJSON形。すべて省略可。
    ///
    /// 受理キーの正本は [`AnimConfigJson::KEYS`] (検証側 `src/config.rs` が参照)。
    #[derive(Debug, Default, serde::Deserialize)]
    pub struct AnimConfigJson {
        pub enabled: Option<bool> => "enabled",
        pub duration_ms: Option<u64> => "duration",
        pub easing: Option<String> => "easing",
        pub fade: Option<bool> => "fade",
        pub slide: Option<bool> => "slide",
        pub reduce_motion: Option<bool> => "reduceMotion",
        pub zoom: Option<ZoomAnimJson> => "zoom",
        /// `animations.marks`: "low" | "medium" | "high"
        pub marks: Option<String> => "marks",
        /// `animations.frameBudget`: 1フレームのアニメーション更新予算 (ms)
        pub frame_budget_ms: Option<u64> => "frameBudget",
    }
}

crate::schema::json_schema! {
    /// `animations.zoom` のJSON形。
    #[derive(Debug, Default, serde::Deserialize)]
    pub struct ZoomAnimJson {
        pub enabled: Option<bool> => "enabled",
        pub duration_ms: Option<u64> => "duration",
        pub easing: Option<String> => "easing",
    }
}

/// `__misty_on_transition(kind, win)` の返値形。すべて省略可で全体設定にフォールバック。
#[derive(Debug, Default, serde::Deserialize)]
pub struct TransitionSpec {
    #[serde(rename = "duration")]
    pub duration_ms: Option<u64>,
    pub easing: Option<String>,
    pub fade: Option<bool>,
    pub slide: Option<bool>,
    /// 開始矩形 (出力ローカル論理px)。未指定なら従来どおり。
    pub from: Option<TransitionRect>,
    /// `"immediate"` | `"defer"`。ズーム時のconfigureタイミング。
    pub resize: Option<String>,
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
        if let Some(from) = spec.from {
            if from.w.is_finite() && from.h.is_finite() && from.w > 0.0 && from.h > 0.0 {
                out.from_rect = Some(from);
            }
        }
        if let Some(resize) = &spec.resize {
            if let Some(mode) = ResizeMode::parse(resize) {
                out.resize_mode = mode;
            } else {
                tracing::warn!("transition: unknown resize mode '{resize}', ignored");
            }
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
        if let Some(s) = &j.marks {
            if let Some(q) = MarkQuality::parse(s) {
                self.marks = q;
            } else {
                tracing::warn!("animations.marks: unknown quality '{s}', ignored");
            }
        }
        // reduceMotionはテーマ由来の非常停止: 有効ならアニメーションを
        // 一切動かさない (enabled は保持し、解除できるようにする)。
        // 環境変数 (ユーザー設定) は設定ファイルより優先する。
        if let Some(v) = j.reduce_motion {
            self.reduced_motion = v || crate::env_flag("MISTY_REDUCE_MOTION");
        }
        if let Some(v) = j.frame_budget_ms {
            self.frame_budget_ms = v.clamp(1, 100);
        }
        if let Some(z) = &j.zoom {
            if let Some(v) = z.enabled {
                self.zoom.enabled = v;
            }
            if let Some(v) = z.duration_ms {
                self.zoom.duration_ms = v.min(2000);
            }
            if let Some(e) = &z.easing {
                self.zoom.easing = Easing::parse(e);
            }
        }
    }

    /// アニメーションを実際に動かすか (reduceMotion 時は動かさない)。
    pub fn animations_enabled(&self) -> bool {
        self.enabled && !self.reduced_motion
    }

    /// 拡大縮小 (サイズ変化) 用の実効設定。ズーム専用の期間・easingを当て、
    /// 無効時は全体を無効化して即時反映にする。
    pub fn zoomed(&self) -> AnimConfig {
        let mut c = *self;
        c.duration_ms = self.zoom.duration_ms;
        c.easing = self.zoom.easing;
        if !self.zoom.enabled {
            c.enabled = false;
        }
        c
    }
}

/// トランジション種別。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    Open,
    Move,
    /// サイズ変化を伴う (拡大縮小・リサイズ)
    Zoom,
}

impl TransitionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Move => "move",
            Self::Zoom => "zoom",
        }
    }
}

/// `__misty_on_transition("close", win)` の解決結果をキャッシュする。
#[derive(Debug, Clone, Copy)]
pub struct CloseSpec {
    pub duration_ms: u64,
    pub easing: Easing,
    pub fade: bool,
}

impl CloseSpec {
    pub fn from_config(cfg: &AnimConfig) -> Self {
        Self {
            duration_ms: cfg.duration_ms,
            easing: cfg.easing,
            fade: cfg.fade,
        }
    }
}

/// 画面上の整数矩形 (Marksの位置・サイズ補間用)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// カメラ移動のアフィン変換。前フレームの画面座標→今回の目標座標を表す。
/// 目標矩形 `(x,y,w,h)` に対して
/// `x' = sx*x + tx`, `w' = sx*w + tw` (y/hも同様) で今回の位置になる。
/// JS側がカメラ (cx,cy,vw,vh) の変化から算出して渡す。
#[derive(Debug, Clone, Copy)]
pub struct Affine {
    pub sx: f64,
    pub sy: f64,
    pub tx: f64,
    pub ty: f64,
    pub tw: f64,
    pub th: f64,
}

impl Affine {
    #[cfg(test)]
    pub fn identity() -> Self {
        Self {
            sx: 1.0,
            sy: 1.0,
            tx: 0.0,
            ty: 0.0,
            tw: 0.0,
            th: 0.0,
        }
    }

    /// 実質的に移動なし (=補間不要) か。
    pub fn is_identity(&self) -> bool {
        (self.sx - 1.0).abs() < 1e-4
            && (self.sy - 1.0).abs() < 1e-4
            && self.tx.abs() < 0.5
            && self.ty.abs() < 0.5
            && self.tw.abs() < 0.5
            && self.th.abs() < 0.5
    }

    /// 今回の矩形から前フレームの矩形を求める (逆変換)。
    fn inverse_rect(&self, r: Rect) -> Rect {
        let sx = if self.sx.abs() < 1e-6 { 1.0 } else { self.sx };
        let sy = if self.sy.abs() < 1e-6 { 1.0 } else { self.sy };
        Rect {
            x: ((r.x as f64 - self.tx) / sx).round() as i32,
            y: ((r.y as f64 - self.ty) / sy).round() as i32,
            w: (((r.w as f64 - self.tw) / sx).round() as i32).max(1),
            h: (((r.h as f64 - self.th) / sy).round() as i32).max(1),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RectTransition {
    from: Rect,
    to: Rect,
    start: Instant,
    duration_ms: u64,
    easing: Easing,
}

/// 名前付き矩形 (Marks等) の補間。カメラ移動やズームで動く/サイズが変わる
/// 注釈を、名前が一致する前回フレームの矩形から滑らかに動かす。
/// 名前が一致しない (新規) 矩形は補間せず即時配置する。
#[derive(Debug, Default)]
pub struct RectAnim {
    active: HashMap<String, RectTransition>,
    /// これまでに開始した補間の累計 (診断・テスト用)
    total: u64,
}

impl RectAnim {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_active(&self) -> bool {
        !self.active.is_empty()
    }

    /// これまでに開始した補間の累計数。
    pub fn total(&self) -> u64 {
        self.total
    }

    /// 完了した補間を除去する (毎フレーム呼ぶ)。
    pub fn tick(&mut self, now: Instant) {
        self.active
            .retain(|_, t| now.duration_since(t.start).as_millis() < t.duration_ms as u128);
    }

    /// 現在の補間矩形。補間が無ければNone (呼び出し側は目標矩形を使う)。
    pub fn sample(&self, name: &str, now: Instant) -> Option<(f64, f64, f64, f64)> {
        let t = self.active.get(name)?;
        let elapsed = now.duration_since(t.start).as_millis() as f64;
        let total = t.duration_ms.max(1) as f64;
        if elapsed >= total {
            return Some((t.to.x as f64, t.to.y as f64, t.to.w as f64, t.to.h as f64));
        }
        let p = t.easing.apply((elapsed / total) as f32) as f64;
        let lerp = |a: i32, b: i32| a as f64 + (b - a) as f64 * p;
        Some((
            lerp(t.from.x, t.to.x),
            lerp(t.from.y, t.to.y),
            lerp(t.from.w, t.to.w),
            lerp(t.from.h, t.to.h),
        ))
    }

    /// 新しい目標集合を登録する。`affine` があれば全Marksを同じ変換で前フレーム
    /// 位置からまとめて補間する (カメラ移動)。無い/恒等なら補間せず即時配置する
    /// (構造編集などのスナップ)。進行中の補間があれば現在位置から継続する。
    pub fn set(
        &mut self,
        targets: &[(String, Rect)],
        affine: Option<Affine>,
        cfg: &AnimConfig,
        now: Instant,
    ) {
        let mut next: HashMap<String, RectTransition> = HashMap::new();
        let animate = cfg.animations_enabled() && cfg.slide && cfg.duration_ms > 0;
        if let Some(a) = affine.filter(|a| animate && !a.is_identity()) {
            for (name, to) in targets {
                // 進行中なら現在の描画位置から継続、そうでなければ逆変換で前フレーム位置。
                let from = self
                    .sample(name, now)
                    .map(|(x, y, w, h)| Rect {
                        x: x.round() as i32,
                        y: y.round() as i32,
                        w: (w.round() as i32).max(1),
                        h: (h.round() as i32).max(1),
                    })
                    .unwrap_or_else(|| a.inverse_rect(*to));
                if from == *to {
                    continue;
                }
                next.insert(
                    name.clone(),
                    RectTransition {
                        from,
                        to: *to,
                        start: now,
                        duration_ms: cfg.duration_ms,
                        easing: cfg.easing,
                    },
                );
            }
        }
        self.total += next.len() as u64;
        self.active = next;
    }
}

#[derive(Debug, Clone, Copy)]
struct Transition {
    from_x: f64,
    from_y: f64,
    to_x: f64,
    to_y: f64,
    from_w: f64,
    from_h: f64,
    to_w: f64,
    to_h: f64,
    fade_in: bool,
    start: Instant,
    duration_ms: u64,
    easing: Easing,
    kind: TransitionKind,
}

/// ウィンドウID毎の進行中トランジション管理。
#[derive(Debug, Default)]
pub struct AnimManager {
    active: HashMap<u32, Transition>,
    completed: Vec<(u32, TransitionKind)>,
}

impl AnimManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 目標配置へのトランジションを開始する。
    /// - 新規ウィンドウ (`is_new`) はフェードイン付き
    /// - 位置のみの変化はスライド、サイズも変化すればズーム補間
    /// - 無効時・変化なし・期間0は登録せず即時配置に任せる
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        id: u32,
        from: (i32, i32, i32, i32),
        to: (i32, i32, i32, i32),
        is_new: bool,
        cfg: &AnimConfig,
        now: Instant,
    ) -> TransitionKind {
        let resized = (from.2, from.3) != (to.2, to.3);
        let kind = if is_new {
            TransitionKind::Open
        } else if resized {
            TransitionKind::Zoom
        } else {
            TransitionKind::Move
        };
        if !cfg.animations_enabled() || cfg.duration_ms == 0 {
            self.active.remove(&id);
            return kind;
        }
        let moved = cfg.slide && (from.0 != to.0 || from.1 != to.1);
        let fade = cfg.fade && is_new;
        if !moved && !resized && !fade {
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
                from_w: from.2 as f64,
                from_h: from.3 as f64,
                to_w: to.2 as f64,
                to_h: to.3 as f64,
                fade_in: fade,
                start: now,
                duration_ms: cfg.duration_ms,
                easing: cfg.easing,
                kind,
            },
        );
        kind
    }

    /// 現在の補間位置・サイズ・不透明度を返す。完了済みは除去してNone。
    /// 戻り値: (x, y, w, h, alpha)
    pub fn sample(&mut self, id: u32, now: Instant) -> Option<(f64, f64, f64, f64, f32)> {
        let t = self.active.get(&id)?;
        let elapsed = now.duration_since(t.start).as_millis() as f64;
        let total = t.duration_ms.max(1) as f64;
        let p = t.easing.apply((elapsed / total) as f32);
        let f = p as f64;
        let x = t.from_x + (t.to_x - t.from_x) * f;
        let y = t.from_y + (t.to_y - t.from_y) * f;
        let w = t.from_w + (t.to_w - t.from_w) * f;
        let h = t.from_h + (t.to_h - t.from_h) * f;
        let alpha = if t.fade_in { p.clamp(0.0, 1.0) } else { 1.0 };
        if elapsed >= total {
            let kind = t.kind;
            self.active.remove(&id);
            self.completed.push((id, kind));
            return None;
        }
        Some((x, y, w, h, alpha))
    }

    /// 現在の補間位置・サイズ・不透明度を、状態を変更せずに参照する。
    /// 完了済み (elapsed >= duration) は None を返す。
    pub fn peek(&self, id: u32, now: Instant) -> Option<(f64, f64, f64, f64, f32)> {
        let t = self.active.get(&id)?;
        let elapsed = now.saturating_duration_since(t.start).as_millis() as f64;
        let total = t.duration_ms.max(1) as f64;
        if elapsed >= total {
            return None;
        }
        let p = t.easing.apply((elapsed / total) as f32);
        let f = p as f64;
        let x = t.from_x + (t.to_x - t.from_x) * f;
        let y = t.from_y + (t.to_y - t.from_y) * f;
        let w = t.from_w + (t.to_w - t.from_w) * f;
        let h = t.from_h + (t.to_h - t.from_h) * f;
        let alpha = if t.fade_in { p.clamp(0.0, 1.0) } else { 1.0 };
        Some((x, y, w, h, alpha))
    }

    /// 破棄されたウィンドウの残骸掃除。
    pub fn remove(&mut self, id: u32) {
        self.active.remove(&id);
        self.completed.retain(|(wid, _)| *wid != id);
    }

    pub fn is_active(&self, id: u32) -> bool {
        self.active.contains_key(&id)
    }

    /// 期限到来したトランジションを取り除き、(window id, kind) を返す。
    /// `sample` と異なり見た目のサンプルは行わないため、CoreStepから
    /// configure遅延の確定や `window-transition-done` 通知に使える。
    pub fn take_finished(&mut self, now: Instant) -> Vec<(u32, TransitionKind)> {
        let mut out = std::mem::take(&mut self.completed);
        let finished: Vec<u32> = self
            .active
            .iter()
            .filter_map(|(id, t)| {
                let elapsed = now.saturating_duration_since(t.start).as_millis();
                (elapsed >= t.duration_ms.max(1) as u128).then_some(*id)
            })
            .collect();
        for id in finished {
            if let Some(t) = self.active.remove(&id) {
                out.push((id, t.kind));
            }
        }
        out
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
        m.start(1, (0, 0, 100, 100), (100, 0, 100, 100), false, &cfg, t0);
        assert_eq!(m.len(), 1);
        // 期間内は補間値を返す
        let mid = t0 + Duration::from_millis(cfg.duration_ms / 2);
        let (x, _, _, _, a) = m.sample(1, mid).expect("active");
        assert!(x > 0.0 && x < 100.0);
        assert_eq!(a, 1.0);
        // 期間後は除去してNone
        let end = t0 + Duration::from_millis(cfg.duration_ms + 50);
        assert!(m.sample(1, end).is_none());
        assert_eq!(m.len(), 0);
    }

    #[test]
    fn peek_reports_the_same_transform_without_completing_it() {
        let mut m = AnimManager::new();
        let cfg = AnimConfig {
            easing: Easing::Linear,
            ..Default::default()
        };
        let t0 = Instant::now();
        m.start(3, (0, 0, 100, 100), (100, 50, 200, 200), false, &cfg, t0);
        let mid = t0 + Duration::from_millis(cfg.duration_ms / 2);
        let peeked = m.peek(3, mid).expect("active");
        assert_eq!(m.len(), 1);
        let sampled = m.sample(3, mid).expect("active");
        assert_eq!(peeked, sampled);
        let end = t0 + Duration::from_millis(cfg.duration_ms + 10);
        assert!(m.peek(3, end).is_none());
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn zoom_interpolates_size() {
        let mut m = AnimManager::new();
        let mut cfg = AnimConfig::default();
        cfg.zoom.duration_ms = 200;
        let t0 = Instant::now();
        let kind = m.start(
            7,
            (0, 0, 100, 100),
            (0, 0, 200, 400),
            false,
            &cfg.zoomed(),
            t0,
        );
        assert_eq!(kind, super::TransitionKind::Zoom);
        let mid = t0 + Duration::from_millis(100);
        let (_, _, w, h, _) = m.sample(7, mid).expect("active");
        assert!(w > 100.0 && w < 200.0, "w={w}");
        assert!(h > 100.0 && h < 400.0, "h={h}");
    }

    #[test]
    fn zoom_disabled_is_instant() {
        let mut m = AnimManager::new();
        let mut cfg = AnimConfig::default();
        cfg.zoom.enabled = false;
        m.start(
            7,
            (0, 0, 100, 100),
            (0, 0, 200, 200),
            false,
            &cfg.zoomed(),
            Instant::now(),
        );
        assert_eq!(m.len(), 0);
    }

    #[test]
    fn disabled_registers_nothing() {
        let mut m = AnimManager::new();
        let cfg = AnimConfig {
            enabled: false,
            ..Default::default()
        };
        m.start(
            1,
            (0, 0, 10, 10),
            (100, 100, 10, 10),
            true,
            &cfg,
            Instant::now(),
        );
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
        let empty: super::TransitionSpec = serde_json::from_str(r#"{"unknown":1}"#).expect("parse");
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
        // reduceMotion有効時はアニメーションが動かない。
        // (enabled は保持し、解除できるようにする)
        assert!(cfg.reduced_motion);
        assert!(!cfg.animations_enabled());
        // 環境変数が有効なら設定より優先される。
        if !crate::env_flag("MISTY_REDUCE_MOTION") {
            cfg.apply_json(&super::AnimConfigJson {
                reduce_motion: Some(false),
                ..Default::default()
            });
            assert!(!cfg.reduced_motion);
            assert!(cfg.animations_enabled());
        }
    }

    #[test]
    fn config_json_frame_budget_is_clamped() {
        let mut cfg = AnimConfig::default();
        cfg.apply_json(&super::AnimConfigJson {
            frame_budget_ms: Some(3),
            ..Default::default()
        });
        assert_eq!(cfg.frame_budget_ms, 3);
        // 0は1msへ、100ms超は100msへ丸める。
        cfg.apply_json(&super::AnimConfigJson {
            frame_budget_ms: Some(0),
            ..Default::default()
        });
        assert_eq!(cfg.frame_budget_ms, 1);
        cfg.apply_json(&super::AnimConfigJson {
            frame_budget_ms: Some(1000),
            ..Default::default()
        });
        assert_eq!(cfg.frame_budget_ms, 100);
    }

    #[test]
    fn easing_registry_covers_the_named_curves() {
        use super::Easing;
        assert_eq!(Easing::parse("linear"), Easing::Linear);
        assert_eq!(Easing::parse("cubic-in"), Easing::CubicIn);
        assert_eq!(Easing::parse("cubic-out"), Easing::CubicOut);
        assert_eq!(Easing::parse("cubic-in-out"), Easing::CubicInOut);
        assert_eq!(Easing::parse("quad-in"), Easing::QuadIn);
        assert_eq!(Easing::parse("sine-out"), Easing::SineOut);
        assert_eq!(Easing::parse("back-out"), Easing::BackOut);
        // 未知の指定は既定 (cubic-out) へ戻る。
        assert_eq!(Easing::parse("nope"), Easing::CubicOut);
        // 全easingが 0→0 / 1→1 を満たす。
        for e in [
            Easing::Linear,
            Easing::CubicIn,
            Easing::CubicOut,
            Easing::CubicInOut,
            Easing::QuadIn,
            Easing::QuadOut,
            Easing::QuadInOut,
            Easing::SineIn,
            Easing::SineOut,
            Easing::SineInOut,
            Easing::BackIn,
            Easing::BackOut,
        ] {
            assert!((e.apply(0.0) - 0.0).abs() < 1e-6, "{e:?}");
            assert!((e.apply(1.0) - 1.0).abs() < 1e-6, "{e:?}");
            assert!(!e.as_str().is_empty());
        }
    }

    #[test]
    fn config_json_marks_quality() {
        use super::{AnimConfig, AnimConfigJson, MarkQuality};
        assert_eq!(AnimConfig::default().marks, MarkQuality::Medium);
        let mut cfg = AnimConfig::default();
        cfg.apply_json(&AnimConfigJson {
            marks: Some("high".into()),
            ..Default::default()
        });
        assert_eq!(cfg.marks, MarkQuality::High);
        cfg.apply_json(&AnimConfigJson {
            marks: Some("LOW".into()),
            ..Default::default()
        });
        assert_eq!(cfg.marks, MarkQuality::Low);
        // 未知の値は無視して現状維持
        cfg.apply_json(&AnimConfigJson {
            marks: Some("bogus".into()),
            ..Default::default()
        });
        assert_eq!(cfg.marks, MarkQuality::Low);
    }

    #[test]
    fn rect_anim_translates_together_with_affine() {
        use super::{Affine, AnimConfig, Rect, RectAnim};
        let mut m = RectAnim::new();
        let cfg = AnimConfig::default();
        let t0 = Instant::now();
        // カメラ右パン: 目標は右へ100pxずれた位置。前フレームは左へ100px。
        let a = Affine {
            sx: 1.0,
            sy: 1.0,
            tx: 100.0,
            ty: 0.0,
            tw: 0.0,
            th: 0.0,
        };
        let targets = [
            (
                "a".into(),
                Rect {
                    x: 200,
                    y: 0,
                    w: 10,
                    h: 10,
                },
            ),
            (
                "b".into(),
                Rect {
                    x: 400,
                    y: 0,
                    w: 10,
                    h: 10,
                },
            ),
        ];
        m.set(&targets, Some(a), &cfg, t0);
        assert!(m.has_active());
        // from は逆変換 (100px左) から始まり、両者同じだけ動く (相対距離不変)
        let mid = t0 + Duration::from_millis(cfg.duration_ms / 2);
        let (ax, _, _, _) = m.sample("a", mid).expect("a active");
        let (bx, _, _, _) = m.sample("b", mid).expect("b active");
        assert!(ax > 100.0 && ax < 200.0, "ax={ax}");
        assert!(((bx - ax) - 200.0).abs() < 0.5, "spacing bx-ax={}", bx - ax);
        // 完了後は恒等 → 補間なし (スナップ)
        let end = t0 + Duration::from_millis(cfg.duration_ms + 50);
        m.tick(end);
        assert!(!m.has_active());
        m.set(&targets, Some(Affine::identity()), &cfg, end);
        assert!(!m.has_active());
        // 変換なし (None) もスナップ
        m.set(&targets, None, &cfg, end);
        assert!(!m.has_active());
    }

    #[test]
    fn rect_anim_disabled_is_instant() {
        use super::{Affine, AnimConfig, Rect, RectAnim};
        let mut m = RectAnim::new();
        let cfg = AnimConfig {
            slide: false,
            ..Default::default()
        };
        let t0 = Instant::now();
        let a = Affine {
            sx: 1.0,
            sy: 1.0,
            tx: 100.0,
            ty: 0.0,
            tw: 0.0,
            th: 0.0,
        };
        m.set(
            &[(
                "a".into(),
                Rect {
                    x: 100,
                    y: 0,
                    w: 10,
                    h: 10,
                },
            )],
            Some(a),
            &cfg,
            t0,
        );
        assert!(!m.has_active());
    }
    #[test]
    fn cubic_bezier_parses_and_interpolates() {
        let e = Easing::parse("cubic-bezier(0.22, 0.8, 0.26, 1)");
        assert!(matches!(e, Easing::CubicBezier(..)));
        assert!((e.apply(0.0) - 0.0).abs() < 1e-6);
        assert!((e.apply(1.0) - 1.0).abs() < 1e-6);
        let mid = e.apply(0.5);
        assert!(mid > 0.5 && mid < 1.0, "mid={mid}");
        // 不正なx範囲・構文は既定へフォールバック
        assert_eq!(
            Easing::parse("cubic-bezier(1.5, 0, 0, 1)"),
            Easing::CubicOut
        );
        assert_eq!(Easing::parse("cubic-bezier(nope)"), Easing::CubicOut);
    }

    #[test]
    fn transition_spec_parses_from_and_defer_resize() {
        let cfg = AnimConfig::default();
        let spec: super::TransitionSpec = serde_json::from_str(
            r#"{"duration":380,"easing":"cubic-bezier(0.22,0.8,0.26,1)","fade":false,"from":{"x":1145,"y":11,"w":717,"h":403},"resize":"defer"}"#,
        )
        .expect("parse");
        let eff = cfg.with_override(&spec);
        assert_eq!(eff.duration_ms, 380);
        assert!(matches!(eff.easing, Easing::CubicBezier(..)));
        assert!(!eff.fade);
        assert_eq!(
            eff.from_rect,
            Some(super::TransitionRect {
                x: 1145.0,
                y: 11.0,
                w: 717.0,
                h: 403.0
            })
        );
        assert_eq!(eff.resize_mode, super::ResizeMode::Defer);
    }

    #[test]
    fn take_finished_reports_kind_and_removes() {
        let mut m = AnimManager::new();
        let cfg = AnimConfig::default();
        let t0 = Instant::now();
        m.start(3, (0, 0, 10, 10), (50, 0, 10, 10), false, &cfg, t0);
        assert!(m.is_active(3));
        assert!(m.take_finished(t0 + Duration::from_millis(10)).is_empty());
        let done = m.take_finished(t0 + Duration::from_millis(cfg.duration_ms + 1));
        assert_eq!(done, vec![(3, super::TransitionKind::Move)]);
        assert!(!m.is_active(3));
    }
}
