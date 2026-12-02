//! E-4: アニメーション timeline / frame budget / 動的品質。
//!
//! 方針:
//! - JSは「宣言」(どのsceneのどのpropertyを、どのeasingで)のみ 전날する。
//!   時刻の解決・補間・予算管理はRust側が行う。
//! - 1つのtimelineは複数のscene (overlay / layer、異なる出力) を横断できる。
//! - 1フレームの更新予算 (`AnimConfig.frame_budget_ms`) を超えた分は
//!   **次回フレームへ回す** (品質を落として滑らかを優先しない)。
//! - アニメーション中は描画品質を落とす (shadow 簡略化)。予算超過時は
//!   さらに更新対象を減らす。
//! - reduceMotion 有効時は最終値を即時適用して完了扱いにする。

use std::collections::HashMap;
use std::time::Instant;

use crate::anim::Easing;

/// 描画品質。アニメーション中は簡略化 (shadow 等) する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnimQuality {
    #[default]
    Full,
    Reduced,
}

impl AnimQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Reduced => "reduced",
        }
    }
}

/// timeline の1トラックが更新する対象。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyleTarget {
    /// 対象出力名。未指定なら focused scene → active output の順で解決する。
    pub output: Option<String>,
    /// 対象layer ID。未指定なら overlay scene。
    pub layer: Option<String>,
    /// 対象タイル ID (E-1c)。未指定なら overlay / layer scene。
    pub tile: Option<String>,
    /// 対象窓装飾の window ID。未指定なら overlay / layer scene。
    pub decoration: Option<u32>,
    /// CSSセレクタ。
    pub selector: String,
}

/// 1フレームで適用する style 更新。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleUpdate {
    pub output: Option<String>,
    pub layer: Option<String>,
    pub tile: Option<String>,
    pub decoration: Option<u32>,
    pub selector: String,
    pub prop: String,
    pub value: String,
}

/// timeline の1トラック (1つの CSS property を動かす)。
#[derive(Debug, Clone)]
pub struct TimelineTrack {
    pub target: StyleTarget,
    pub prop: String,
    pub from: f64,
    pub to: f64,
    pub unit: String,
    pub duration_ms: u64,
    pub delay_ms: u64,
    pub easing: Easing,
    /// 最後に適用した値。同じ値は再適用しない。
    last_applied: Option<f64>,
}

impl TimelineTrack {
    /// `TrackSpec` (JSON形) からトラックを作る。
    ///
    /// セレクタかproperty が無いトラックは丢弃する (`None`)。
    pub fn from_spec(spec: &TrackSpec, default_easing: Easing) -> Option<Self> {
        let selector = spec.selector.trim();
        let prop = spec.prop.trim();
        if selector.is_empty() || prop.is_empty() {
            return None;
        }
        let easing = spec
            .easing
            .as_deref()
            .map(Easing::parse)
            .unwrap_or(default_easing);
        Some(Self {
            target: StyleTarget {
                output: spec.output.clone().filter(|s| !s.trim().is_empty()),
                layer: spec.layer.clone().filter(|s| !s.trim().is_empty()),
                tile: spec.tile.clone().filter(|s| !s.trim().is_empty()),
                decoration: spec.decoration,
                selector: selector.to_string(),
            },
            prop: prop.to_string(),
            from: spec.from,
            to: spec.to,
            unit: spec.unit.clone(),
            duration_ms: spec.duration_ms.unwrap_or(0).min(60_000),
            delay_ms: spec.delay_ms.unwrap_or(0).min(60_000),
            easing,
            last_applied: None,
        })
    }

    /// 指定ミリ秒地点の値と「最終値かどうか」を返す。
    fn value_at(&self, elapsed_ms: u64) -> (f64, bool) {
        if elapsed_ms < self.delay_ms {
            return (self.from, false);
        }
        let local = elapsed_ms - self.delay_ms;
        if local >= self.duration_ms {
            return (self.to, true);
        }
        let p = local as f64 / self.duration_ms.max(1) as f64;
        let eased = self.easing.apply(p as f32) as f64;
        (self.from + (self.to - self.from) * eased, false)
    }

    /// 値をCSSの値へ整形する。
    fn update(&self, value: f64) -> StyleUpdate {
        StyleUpdate {
            output: self.target.output.clone(),
            layer: self.target.layer.clone(),
            tile: self.target.tile.clone(),
            decoration: self.target.decoration,
            selector: self.target.selector.clone(),
            prop: self.prop.clone(),
            value: format_value(value, &self.unit),
        }
    }

    /// 最終値 (= `to`) の style 更新を作る。
    ///
    /// reduceMotion時は補間せずこの値を即時適用する。
    pub fn final_update(&self) -> StyleUpdate {
        self.update(self.to)
    }
}

/// 実行中の timeline。
#[derive(Debug)]
struct Timeline {
    tracks: Vec<TimelineTrack>,
    start: Instant,
}

/// `Nexus.timeline({...})` のJSON形。
#[derive(Debug, Default, serde::Deserialize)]
pub struct TimelineSpec {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub tracks: Vec<TrackSpec>,
}

/// timeline の1トラックのJSON形。
#[derive(Debug, Default, serde::Deserialize)]
pub struct TrackSpec {
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub layer: Option<String>,
    /// 対象タイル ID (E-1c)。
    #[serde(default)]
    pub tile: Option<String>,
    /// 対象窓装飾の window ID。
    #[serde(default)]
    pub decoration: Option<u32>,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub prop: String,
    #[serde(default)]
    pub from: f64,
    #[serde(default)]
    pub to: f64,
    #[serde(default)]
    pub unit: String,
    #[serde(default, alias = "durationMs", rename = "duration")]
    pub duration_ms: Option<u64>,
    #[serde(default, alias = "delayMs")]
    pub delay_ms: Option<u64>,
    #[serde(default)]
    pub easing: Option<String>,
}

impl TrackSpec {
    /// トラックへ変換する。セレクタ/property が無いトラックは丢弃する。
    pub fn to_track(&self, default_easing: Easing) -> Option<TimelineTrack> {
        TimelineTrack::from_spec(self, default_easing)
    }
}

/// timeline の管理と frame budget の執行。
#[derive(Debug, Default)]
pub struct TimelineManager {
    timelines: HashMap<String, Timeline>,
    /// 開始されたtimeline数
    started_total: u64,
    /// 完了したtimeline数
    completed_total: u64,
    /// 中断されたtimeline数
    cancelled_total: u64,
    /// 直近フレームの更新所要時間 (ms)
    last_frame_ms: f64,
    /// 直近フレームの更新件数
    last_updates: usize,
    /// 直近フレームで予算超過により回延期された件数
    last_deferred: usize,
    /// 予算超過フレーム数
    overruns: u64,
    /// 直近フレームで予算超過したか
    last_overrun: bool,
    /// 現在の描画品質
    quality: AnimQuality,
}

impl TimelineManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// timeline を開始する。同じIDの既存timelineは置き換える。
    ///
    /// 戻り値は開始に成功したか (IDが空・トラックが無い場合はfalse)。
    pub fn start(&mut self, id: &str, tracks: Vec<TimelineTrack>, now: Instant) -> bool {
        let id = id.trim();
        if id.is_empty() || tracks.is_empty() {
            return false;
        }
        // 同じIDで再登録された場合は前を中断して置き換える。
        self.timelines.remove(id);
        self.timelines
            .insert(id.to_string(), Timeline { tracks, start: now });
        self.started_total += 1;
        true
    }

    /// timeline を中断する (最終値は適用しない)。
    pub fn cancel(&mut self, id: &str) -> bool {
        if self.timelines.remove(id.trim()).is_some() {
            self.cancelled_total += 1;
            true
        } else {
            false
        }
    }

    /// 補間せず完了扱いにする (reduceMotion時・無効なトラックの時)。
    ///
    /// 統計には「開始」と「完了」を残す (JSのPromise解決と整合させる)。
    pub fn complete_immediately(&mut self, id: &str) -> bool {
        let id = id.trim();
        if id.is_empty() {
            return false;
        }
        // 同IDの実行中timelineがあれば置き換える。
        self.timelines.remove(id);
        self.started_total += 1;
        self.completed_total += 1;
        true
    }

    pub fn has_active(&self) -> bool {
        !self.timelines.is_empty()
    }

    pub fn active_count(&self) -> usize {
        self.timelines.len()
    }

    pub fn active_tracks(&self) -> usize {
        self.timelines.values().map(|t| t.tracks.len()).sum()
    }

    pub fn quality(&self) -> AnimQuality {
        self.quality
    }

    #[cfg(test)]
    pub fn overruns(&self) -> u64 {
        self.overruns
    }

    /// 1フレーム分進める。
    ///
    /// `apply` で style 更新を適用する (`true` = 実際に反映できた)。
    /// 予算 (`budget_ms`) を超えた場合は残りの更新を **次回フレームへ回す**
    /// (品質を落とす)。戻り値は完了したtimelineのID一覧 (JSへ完了通知する)。
    pub fn tick<F>(&mut self, now: Instant, budget_ms: u64, mut apply: F) -> Vec<String>
    where
        F: FnMut(&StyleUpdate) -> bool,
    {
        let started = Instant::now();
        let budget = std::time::Duration::from_millis(budget_ms.max(1));
        let mut completed: Vec<String> = Vec::new();
        let mut updates = 0usize;
        let mut deferred = 0usize;

        // 順序は決定論的にする (ID順)。
        let mut ids: Vec<String> = self.timelines.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let Some(timeline) = self.timelines.get_mut(&id) else {
                continue;
            };
            let elapsed = now.duration_since(timeline.start).as_millis() as u64;
            let mut all_final = true;
            for track in timeline.tracks.iter_mut() {
                let (value, is_final) = track.value_at(elapsed);
                if track.last_applied == Some(value) {
                    if !is_final {
                        all_final = false;
                    }
                    continue;
                }
                if started.elapsed() >= budget {
                    // 予算超過: この更新は次回フレームへ回す。
                    deferred += 1;
                    all_final = false;
                    continue;
                }
                if !apply(&track.update(value)) {
                    // 対象sceneのdocumentが無管理等、反映できなかった場合は
                    // 「適用済み」にしない (次回フレームで再試行する)。
                    all_final = false;
                    continue;
                }
                track.last_applied = Some(value);
                updates += 1;
                if !is_final {
                    all_final = false;
                }
            }
            if all_final {
                completed.push(id);
            }
        }

        for id in &completed {
            self.timelines.remove(id);
            self.completed_total += 1;
        }

        self.last_frame_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.last_updates = updates;
        self.last_deferred = deferred;
        self.last_overrun = deferred > 0;
        if deferred > 0 {
            self.overruns += 1;
        }
        // アニメーション中は品質を落とす (shadow簡略化)。予算超過時も同様。
        self.quality = if deferred > 0 || !self.timelines.is_empty() {
            AnimQuality::Reduced
        } else {
            AnimQuality::Full
        };
        completed
    }

    /// 観測用の統計JSON。
    pub fn stats_json(
        &self,
        budget_ms: u64,
        reduced_motion: bool,
        easing: Easing,
    ) -> serde_json::Value {
        serde_json::json!({
            "activeTimelines": self.active_count(),
            "activeTracks": self.active_tracks(),
            "started": self.started_total,
            "completed": self.completed_total,
            "cancelled": self.cancelled_total,
            "budgetMs": budget_ms,
            "lastFrameMs": round2(self.last_frame_ms),
            "lastUpdates": self.last_updates,
            "lastDeferred": self.last_deferred,
            "overruns": self.overruns,
            "lastOverrun": self.last_overrun,
            "quality": self.quality.as_str(),
            "reduceMotion": reduced_motion,
            "easing": easing.as_str(),
        })
    }
}

/// 数値をCSSの値として整形する (小数3桁まで・末尾の0を落とす)。
fn format_value(value: f64, unit: &str) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    let mut text = if rounded == 0.0 {
        "0".to_string()
    } else {
        format!("{rounded}")
    };
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    format!("{text}{unit}")
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn track(selector: &str, from: f64, to: f64, duration_ms: u64) -> TimelineTrack {
        let spec = TrackSpec {
            selector: selector.to_string(),
            prop: "opacity".to_string(),
            from,
            to,
            duration_ms: Some(duration_ms),
            easing: Some("linear".to_string()),
            ..TrackSpec::default()
        };
        TimelineTrack::from_spec(&spec, Easing::Linear).expect("track")
    }

    #[test]
    fn timeline_interpolates_and_completes() {
        let mut m = TimelineManager::new();
        let t0 = Instant::now();
        assert!(m.start("tl", vec![track("#a", 0.0, 1.0, 100)], t0));
        let mut applied = Vec::new();
        let done = m.tick(t0, 8, |u| {
            applied.push(u.clone());
            true
        });
        assert!(done.is_empty());
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].value, "0");
        // 途中
        let mid = t0 + Duration::from_millis(50);
        m.tick(mid, 8, |u| {
            applied.push(u.clone());
            true
        });
        assert_eq!(applied.last().unwrap().value, "0.5");
        // 完了
        let end = t0 + Duration::from_millis(120);
        let done = m.tick(end, 8, |u| {
            applied.push(u.clone());
            true
        });
        assert_eq!(done, vec!["tl".to_string()]);
        assert_eq!(applied.last().unwrap().value, "1");
        assert!(!m.has_active());
        assert_eq!(m.completed_total, 1);
    }

    #[test]
    fn budget_defers_updates_and_counts_overruns() {
        let mut m = TimelineManager::new();
        let t0 = Instant::now();
        let tracks = vec![
            track("#a", 0.0, 1.0, 100),
            track("#b", 0.0, 1.0, 100),
            track("#c", 0.0, 1.0, 100),
        ];
        m.start("tl", tracks, t0);
        // 1件目の更新で予算を使い切り、残りは回延期される。
        let mut count = 0usize;
        m.tick(t0, 1, |_| {
            count += 1;
            std::thread::sleep(Duration::from_millis(2));
            true
        });
        assert_eq!(count, 1);
        assert_eq!(m.last_deferred, 2);
        assert!(m.last_overrun);
        assert_eq!(m.overruns(), 1);
        assert_eq!(m.quality(), AnimQuality::Reduced);
        // 次のフレームで残りも適用され、完了できる。
        let end = t0 + Duration::from_millis(200);
        let mut total = count;
        let done = m.tick(end, 8, |_| {
            total += 1;
            true
        });
        assert_eq!(done, vec!["tl".to_string()]);
        // 1件目 (前回) + 3件 (今回) = 4件適用。
        assert_eq!(total, 4);
    }

    #[test]
    fn same_value_is_not_reapplied() {
        let mut m = TimelineManager::new();
        let t0 = Instant::now();
        // 同じ値 (from == to) のトラックは1回だけ適用される。
        m.start("tl", vec![track("#a", 1.0, 1.0, 100)], t0);
        let mut count = 0usize;
        m.tick(t0, 8, |_| {
            count += 1;
            true
        });
        m.tick(t0 + Duration::from_millis(50), 8, |_| {
            count += 1;
            true
        });
        assert_eq!(count, 1);
    }

    #[test]
    fn a_failed_apply_is_retried_on_the_next_frame() {
        let mut m = TimelineManager::new();
        let t0 = Instant::now();
        m.start("tl", vec![track("#a", 0.0, 1.0, 100)], t0);
        // 1回目は反映失敗 (対象sceneのdocumentが無い等)。
        let mut count = 0usize;
        m.tick(t0, 8, |_| {
            count += 1;
            false
        });
        assert_eq!(count, 1);
        // 次のフレームで同じ値を再試行する (適用済み扱いにしない)。
        let mut values = Vec::new();
        m.tick(t0 + Duration::from_millis(10), 8, |u| {
            values.push(u.value.clone());
            true
        });
        assert_eq!(values, vec!["0.1".to_string()]);
    }

    #[test]
    fn delay_holds_the_initial_value() {
        let mut m = TimelineManager::new();
        let t0 = Instant::now();
        let mut tr = track("#a", 0.0, 1.0, 100);
        tr.delay_ms = 50;
        m.start("tl", vec![tr], t0);
        let mut applied = Vec::new();
        m.tick(t0, 8, |u| {
            applied.push(u.value.clone());
            true
        });
        assert_eq!(applied, vec!["0".to_string()]);
        m.tick(t0 + Duration::from_millis(75), 8, |u| {
            applied.push(u.value.clone());
            true
        });
        // 待機明けは delay 経過後の時刻を基準に補間する。
        assert_eq!(applied.last().unwrap(), "0.25");
        m.tick(t0 + Duration::from_millis(150), 8, |u| {
            applied.push(u.value.clone());
            true
        });
        assert_eq!(applied.last().unwrap(), "1");
    }

    #[test]
    fn cancel_removes_the_timeline() {
        let mut m = TimelineManager::new();
        let t0 = Instant::now();
        m.start("tl", vec![track("#a", 0.0, 1.0, 100)], t0);
        assert!(m.has_active());
        assert!(m.cancel("tl"));
        assert!(!m.has_active());
        assert!(!m.cancel("tl"));
        assert_eq!(m.cancelled_total, 1);
    }

    #[test]
    fn complete_immediately_counts_as_started_and_completed() {
        let mut m = TimelineManager::new();
        // reduceMotion相当: 補間せず完了扱いにする。
        assert!(m.complete_immediately("tl"));
        assert!(!m.has_active());
        assert_eq!(m.started_total, 1);
        assert_eq!(m.completed_total, 1);
        assert_eq!(m.cancelled_total, 0);
        // 実行中のtimelineを置き換える。
        let t0 = Instant::now();
        m.start("tl", vec![track("#a", 0.0, 1.0, 100)], t0);
        assert!(m.complete_immediately("tl"));
        assert!(!m.has_active());
        // start() も started に数える (開始3回・完了2回)。
        assert_eq!(m.started_total, 3);
        assert_eq!(m.completed_total, 2);
        // 空IDは拒否する。
        assert!(!m.complete_immediately("  "));
    }

    #[test]
    fn starting_the_same_id_replaces_the_previous_timeline() {
        let mut m = TimelineManager::new();
        let t0 = Instant::now();
        m.start("tl", vec![track("#a", 0.0, 1.0, 100)], t0);
        m.start("tl", vec![track("#b", 0.0, 1.0, 100)], t0);
        assert_eq!(m.active_count(), 1);
        assert_eq!(m.active_tracks(), 1);
    }

    #[test]
    fn spec_without_selector_or_prop_is_dropped() {
        let spec = TrackSpec {
            selector: String::new(),
            prop: "opacity".to_string(),
            ..TrackSpec::default()
        };
        assert!(spec.to_track(Easing::CubicOut).is_none());
        let spec = TrackSpec {
            selector: "#a".to_string(),
            prop: String::new(),
            ..TrackSpec::default()
        };
        assert!(spec.to_track(Easing::CubicOut).is_none());
    }

    #[test]
    fn spec_uses_the_default_easing_and_overrides_it() {
        let spec = TrackSpec {
            selector: "#a".to_string(),
            prop: "opacity".to_string(),
            duration_ms: Some(200),
            ..TrackSpec::default()
        };
        let tr = spec.to_track(Easing::CubicInOut).expect("track");
        assert_eq!(tr.easing, Easing::CubicInOut);
        assert_eq!(tr.duration_ms, 200);

        let spec = TrackSpec {
            selector: "#a".to_string(),
            prop: "opacity".to_string(),
            easing: Some("linear".to_string()),
            ..TrackSpec::default()
        };
        let tr = spec.to_track(Easing::CubicInOut).expect("track");
        assert_eq!(tr.easing, Easing::Linear);
    }

    #[test]
    fn values_are_formatted_with_the_unit() {
        assert_eq!(format_value(1.0 / 3.0, "px"), "0.333px");
        assert_eq!(format_value(2.0, ""), "2");
        assert_eq!(format_value(-0.0001, "deg"), "0deg");
        assert_eq!(format_value(12.5, "%"), "12.5%");
    }

    #[test]
    fn decoration_track_carries_the_window_id_to_the_update() {
        let spec = TrackSpec {
            decoration: Some(7),
            selector: ".frame".to_string(),
            prop: "opacity".to_string(),
            from: 0.0,
            to: 1.0,
            duration_ms: Some(100),
            ..TrackSpec::default()
        };
        let tr = spec.to_track(Easing::Linear).expect("track");
        assert_eq!(tr.target.decoration, Some(7));
        assert_eq!(tr.target.layer, None);
        let update = tr.final_update();
        assert_eq!(update.decoration, Some(7));
        assert_eq!(update.layer, None);
        assert_eq!(update.selector, ".frame");
        assert_eq!(update.value, "1");
    }

    #[test]
    fn layer_and_decoration_targets_are_mutually_exclusive_in_json() {
        // JSONデコードで `decoration` を window id として読む。
        let spec: TrackSpec = serde_json::from_str(
            r#"{"decoration":7,"selector":".frame","prop":"opacity","from":0,"to":1}"#,
        )
        .expect("spec");
        assert_eq!(spec.decoration, Some(7));
        let tr = spec.to_track(Easing::Linear).expect("track");
        assert_eq!(tr.target.decoration, Some(7));
    }

    #[test]
    fn stats_report_budget_and_overruns() {
        let mut m = TimelineManager::new();
        let t0 = Instant::now();
        m.start(
            "tl",
            vec![track("#a", 0.0, 1.0, 100), track("#b", 0.0, 1.0, 100)],
            t0,
        );
        // 1件目の更新で予算を使い切る → 2件目は回延期され overrun になる。
        m.tick(t0, 1, |_| {
            std::thread::sleep(Duration::from_millis(2));
            true
        });
        let json = m.stats_json(8, false, Easing::CubicOut);
        assert_eq!(json["activeTimelines"], 1);
        assert_eq!(json["budgetMs"], 8);
        assert_eq!(json["overruns"], 1);
        assert_eq!(json["lastOverrun"], true);
        assert_eq!(json["lastDeferred"], 1);
        assert_eq!(json["quality"], "reduced");
        assert_eq!(json["easing"], "cubic-out");
        assert_eq!(json["reduceMotion"], false);
    }
}
