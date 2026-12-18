//! フレーム統計・damage 推定 (診断用)。
//! NexusState からサブステートとして分離 (挙動は不変)。

use super::*;

/// 1フレームあたりの統計。`/api/stats/frame` とFPS表示に使う。
#[derive(Debug, Default)]
pub(crate) struct FrameStats {
    /// 診断用: commit総数
    pub(crate) commits: u64,
    /// 診断用: 前回の (windows, elements, commits)
    pub(crate) last_frame_stats: Option<(usize, usize, u64)>,
    /// 描画フレーム総数 (成功したrender呼び出し)
    pub(crate) frames_total: u64,
    /// 視覚変化なしで描画スキップした回数
    pub(crate) frames_skipped: u64,
    /// 直近フレームの所要時間 (ms)
    pub(crate) last_frame_ms: f64,
    /// 直近のオーバーレイ(HTML)描画の所要時間 (ms)
    pub(crate) overlay_ms: f64,
    /// オーバーレイを再描画した回数
    pub(crate) overlay_renders: u64,
    /// Elements skipped by the occlusion short-circuit on the last rebuilt scene (R-6).
    pub(crate) occluded_elements: usize,
    /// FPSの指数移動平均 (描画実行フレーム基準)
    pub(crate) fps_ema: f64,
    /// 直前フレームの変化領域が画面全体だったか (damage把握用)
    pub(crate) damage_full: bool,
    /// 直前フレームの変化矩形数
    pub(crate) damage_rects: u32,
    /// 直前フレームの変化面積 (px^2)
    pub(crate) damage_area: u64,
    /// プレゼンテーション順序 (wp-presentation用)
    pub(crate) presentation_seq: u64,
    /// `/api/debug` スナップショットの更新判定用シグネチャ
    pub(crate) debug_sig: Option<u64>,
}

impl NexusState {
    /// 1フレームの所要時間を記録し、FPSの指数移動平均を更新する。
    pub(crate) fn record_frame(&mut self, dur: std::time::Duration) {
        let ms = dur.as_secs_f64() * 1000.0;
        self.stats.last_frame_ms = ms;
        if ms > 0.0 {
            let inst = 1000.0 / ms;
            self.stats.fps_ema = if self.stats.fps_ema <= 0.0 {
                inst
            } else {
                self.stats.fps_ema * 0.9 + inst * 0.1
            };
        }
        self.stats.frames_total += 1;
        js::set_frame_stats(self.frame_stats_json());
    }

    /// 直前フレームの変化領域 (推定) を記録する。
    pub(crate) fn note_damage(&mut self, full: bool, rects: u32, area: u64) {
        self.stats.damage_full = full;
        self.stats.damage_rects = rects;
        self.stats.damage_area = area;
    }

    /// `/api/stats/frame` 用のフレーム統計JSON。
    pub(crate) fn frame_stats_json(&self) -> String {
        let textures =
            self.tex.title_tex.len() + self.tex.mark_tex.len() + self.ui_scenes.texture_count();
        let scene_hits = self.scenes.values().map(|scene| scene.hits).sum::<u64>();
        let scene_misses = self.scenes.values().map(|scene| scene.misses).sum::<u64>();
        serde_json::json!({
            "frames_total": self.stats.frames_total,
            "frames_skipped": self.stats.frames_skipped,
            "last_frame_ms": (self.stats.last_frame_ms * 100.0).round() / 100.0,
            "overlay_ms": (self.stats.overlay_ms * 100.0).round() / 100.0,
            "overlay_renders": self.stats.overlay_renders,
            "occluded_elements": self.stats.occluded_elements,
            "overlay_animating": self.ui_scenes.any_animating(),
            "fps": (self.stats.fps_ema * 10.0).round() / 10.0,
            "textures": textures,
            "windows": self.space.elements().count(),
            "commits": self.stats.commits,
            "session_locked": self.session_lock.active(),
            "session_lock_confirmed": self.session_lock.locked,
            "session_lock_fallback_outputs": session_lock::fallback_output_count(self),
            // D-4: 現在のlock ownerとgeneration、recovery引き継ぎの可否。
            "session_lock_owner": self
                .session_lock
                .owner()
                .map(|owner| owner.as_str())
                .unwrap_or("none"),
            "session_lock_owner_generation": self.session_lock.owner_generation(),
            "session_lock_recovery_available": self.session_lock.recovery_available(),
            "layer_surfaces": layer_shell::count(self),
            "damage_full": self.stats.damage_full,
            "damage_rects": self.stats.damage_rects,
            "damage_area": self.stats.damage_area,
            "scene_cache_hits": scene_hits,
            "scene_cache_misses": scene_misses,
            // アニメーションtimelineの予算・品質 (予算超過が分かる)。
            "animation": self.animation_stats_json(),
        })
        .to_string()
    }
}

/// 次フレームの締切を進める (ドリフト補正つき)。
///
/// 前回の締切に間隔を足して基準を維持する。大きく遅延して締切が現在時刻より
/// 過去になった場合のみ現在時刻基準へ戻し、キャッチアップ連打を防ぐ。
pub(crate) fn advance_frame_deadline(
    prev: std::time::Instant,
    now: std::time::Instant,
    interval: std::time::Duration,
) -> std::time::Instant {
    let next = prev + interval;
    if next <= now {
        now + interval
    } else {
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn frame_deadline_tracks_cadence() {
        let t0 = Instant::now();
        let interval = Duration::from_millis(16);
        // 予定通り (遅延なし) なら基準を維持する
        let d1 = advance_frame_deadline(t0, t0, interval);
        assert_eq!(d1, t0 + interval);
        // 1ms遅れても基準は変わらない (ドリフトしない)
        let d2 = advance_frame_deadline(d1, d1 + Duration::from_millis(1), interval);
        assert_eq!(d2, t0 + interval * 2);
    }

    #[test]
    fn frame_deadline_recovers_from_lag() {
        let t0 = Instant::now();
        let interval = Duration::from_millis(16);
        // 大幅に遅れたら現在時刻基準へ戻す
        let late = t0 + Duration::from_millis(100);
        let d = advance_frame_deadline(t0, late, interval);
        assert_eq!(d, late + interval);
    }
}
