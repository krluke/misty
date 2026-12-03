//! 通知 / OSD (E-5)。
//!
//! 通知は Rust 側の state が正本。JS/HTTP は push / dismiss を要求し、
//! メインループが適用する (他 API と同じ non-blocking 契約)。
//!
//! # 全体像
//!
//! - 通知1件は出力ごとに **1つの scene** (`SceneSlot::Notification(id)`) になる。
//!   scene は出力ごとに独立した document を持つので、テーマ (E-3) の
//!   custom property もそのまま解決される。
//! - 同じ出力には同時に `MAX_VISIBLE_PER_OUTPUT` 件まで表示し、残りは
//!   **queue** で待つ (前面的が dismiss / 期限切れになると昇格する)。
//! - 並び順は priority (大きいほど前面)、同 priority なら作成順 (古いほど前面)。
//! - TTL 切れ / dismiss / 上限超過で state から消え、scene も破棄される。
//!
//! # 表示位置
//!
//! 通知は出力の **右下** に段積みする (BAR がある上端を避け、OSD の定石)。
//! 1件の大きさは logical px で指定し (既定 360x64)、出力 scale で物理pxへ
//! 変換する。

use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// 1出力で同時に表示する通知の上限。これを超えた分は queue で待つ。
pub(crate) const MAX_VISIBLE_PER_OUTPUT: usize = 3;
/// compositor 全体で保持する通知の上限 (state の暴走防止)。
pub(crate) const MAX_NOTIFICATIONS: usize = 32;
/// 通知の HTML の上限 (byte)。
const MAX_HTML_BYTES: usize = 64 * 1024;
/// 通知 id の上限 (文字数)。
const MAX_ID_LEN: usize = 64;
/// TTL の上限 (ms)。0 は「自動消滅しない」。
const MAX_TTL_MS: u64 = 10 * 60 * 1000;
/// 通知の既定幅 (logical px)。
const DEFAULT_WIDTH: u32 = 360;
/// 通知の既定高さ (logical px)。
const DEFAULT_HEIGHT: u32 = 64;
/// 通知の幅の上限 (logical px)。
const MAX_WIDTH: u32 = 960;
/// 通知の高さの上限 (logical px)。
const MAX_HEIGHT: u32 = 480;
/// 出力の右端から通知までの余白 (logical px)。
pub(crate) const MARGIN: u32 = 16;
/// 通知同士の縦方向の隙間 (logical px)。
const GAP: u32 = 8;

/// 通知ゾーン (通知 toast が現れる場所) の幅 (logical px)。
///
/// 既定の通知サイズ (360x64) と一致させる。通知ゾーン表示・公開は
/// この矩形を正本とする。
pub(crate) const ZONE_WIDTH: u32 = DEFAULT_WIDTH;
/// 通知ゾーン (通知 toast が現れる場所) の高さ (logical px)。
pub(crate) const ZONE_HEIGHT: u32 = DEFAULT_HEIGHT;
/// 通知ゾーン枠の角丸半径 (logical px)。
pub(crate) const ZONE_RADIUS: u32 = 10;
/// 通知ゾーン枠の線幅 (logical px)。
pub(crate) const ZONE_BORDER: u32 = 1;
/// 通知ゾーン枠の不透明度 (0-255)。控えめに不至于見せないための薄さ。
pub(crate) const ZONE_ALPHA: u8 = 72;

/// 通知1件の定義 (入力)。
///
/// `Nexus.notify(spec)` / `POST /api/notify` の JSON を受け取る。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NotificationSpec {
    /// 明示的な通知 id (省略時は自動採番)。
    pub(crate) id: Option<String>,
    /// 表示する HTML。`title` / `body` が無い場合は必須。
    pub(crate) html: Option<String>,
    /// 既定 toast の表題 (プレーンテキスト)。
    pub(crate) title: Option<String>,
    /// 既定 toast の本文 (プレーンテキスト)。
    pub(crate) body: Option<String>,
    /// 対象出力名。`None` はアクティブ出力 (追加時に固定される)。
    pub(crate) output: Option<String>,
    /// 優先度。大きいほど前面。
    pub(crate) priority: i32,
    /// 表示時間 (ms)。0 は自動消滅しない。
    pub(crate) ttl_ms: Option<u64>,
    /// 通知の幅 (logical px)。
    pub(crate) width: Option<u32>,
    /// 通知の高さ (logical px)。
    pub(crate) height: Option<u32>,
}

impl NotificationSpec {
    /// JSON から spec を作る。不正な値は `Err` (patch 全体を拒否する)。
    pub(crate) fn from_json(value: &Value) -> Result<Self, String> {
        let Some(map) = value.as_object() else {
            return Err("notification: expected an object".into());
        };
        let mut spec = Self::default();

        for (key, val) in map {
            match key.as_str() {
                "id" => {
                    let Some(s) = val.as_str() else {
                        return Err("notification: id must be a string".into());
                    };
                    let s = s.trim();
                    if s.is_empty() {
                        return Err("notification: id must not be empty".into());
                    }
                    if s.len() > MAX_ID_LEN
                        || !s
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    {
                        return Err(format!("notification: invalid id '{s}'"));
                    }
                    spec.id = Some(s.to_string());
                }
                "html" => {
                    let Some(s) = val.as_str() else {
                        return Err("notification: html must be a string".into());
                    };
                    if s.len() > MAX_HTML_BYTES {
                        return Err(format!(
                            "notification: html is too large ({} > {MAX_HTML_BYTES} bytes)",
                            s.len()
                        ));
                    }
                    spec.html = Some(s.to_string());
                }
                "title" => {
                    let Some(s) = val.as_str() else {
                        return Err("notification: title must be a string".into());
                    };
                    spec.title = Some(s.to_string());
                }
                "body" => {
                    let Some(s) = val.as_str() else {
                        return Err("notification: body must be a string".into());
                    };
                    spec.body = Some(s.to_string());
                }
                "output" => {
                    let Some(s) = val.as_str() else {
                        return Err("notification: output must be a string".into());
                    };
                    let s = s.trim();
                    spec.output = if s.is_empty() {
                        None
                    } else {
                        Some(s.to_string())
                    };
                }
                "priority" => {
                    let Some(n) = val.as_i64() else {
                        return Err("notification: priority must be a number".into());
                    };
                    spec.priority = n.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                }
                // `ttl` は `ttlMs` の別名 (ms)。
                "ttl" | "ttlMs" => {
                    let Some(n) = val.as_u64() else {
                        return Err("notification: ttl must be a non-negative number".into());
                    };
                    spec.ttl_ms = Some(n.min(MAX_TTL_MS));
                }
                "width" => {
                    let Some(n) = val.as_u64() else {
                        return Err("notification: width must be a non-negative number".into());
                    };
                    spec.width = Some((n as u32).clamp(64, MAX_WIDTH));
                }
                "height" => {
                    let Some(n) = val.as_u64() else {
                        return Err("notification: height must be a non-negative number".into());
                    };
                    spec.height = Some((n as u32).clamp(24, MAX_HEIGHT));
                }
                // 未知キーは前方互換のため無視する。
                _ => {}
            }
        }
        Ok(spec)
    }
}

/// 出力未指定の spec に入力を出力名に固定する。
///
/// 通知の行き先 (出力) は **追加した時点** で決める。毎フレーム解決すると、
/// ポインタを別画面へ動かした瞬間に通知が画面間を移動してしまう。
/// 出力名を解決できない場合は `None` のまま (出力未接続時は表示されない)。
pub(crate) fn resolve_target_output(spec: &mut NotificationSpec, active: Option<&str>) {
    if spec.output.is_none() {
        spec.output = active.map(str::to_string);
    }
}

/// 通知1件 (保持状態)。
#[derive(Clone, Debug)]
pub(crate) struct Notification {
    /// 通知 id。
    pub(crate) id: String,
    /// 描画する HTML。
    pub(crate) html: String,
    /// 対象出力名。`None` は出力を解決できない (出力未接続)。
    pub(crate) output: Option<String>,
    /// 優先度。大きいほど前面。
    pub(crate) priority: i32,
    /// 期限。`None` は自動消滅しない。
    pub(crate) expires_at: Option<Instant>,
    /// 作成順 (古いほど前面)。
    pub(crate) seq: u64,
    /// 幅 (logical px)。
    pub(crate) width: u32,
    /// 高さ (logical px)。
    pub(crate) height: u32,
}

/// 通知追加の結果。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PushOutcome {
    /// 追加 (または差し替え) された通知 id。
    pub(crate) id: String,
    /// 上限超過で **捨てられた** 通知 id (あれば)。
    ///
    /// 捨てられた通知の scene も破棄される (消えたのと同じ扱い)。
    pub(crate) dropped: Option<String>,
}

/// 通知の state (queue + 期限)。
#[derive(Default)]
pub(crate) struct NotificationState {
    items: Vec<Notification>,
    /// 作成順カウンタ。
    next_seq: u64,
    /// 自動採番カウンタ。
    next_id: u64,
}

impl NotificationState {
    /// 通知を追加する。
    ///
    /// 同じ id が既にある場合は **差し替える** (古い scene は作り直される)。
    pub(crate) fn push(&mut self, spec: &NotificationSpec) -> Result<PushOutcome, String> {
        let html = match (&spec.html, &spec.title, &spec.body) {
            (Some(html), _, _) if !html.trim().is_empty() => html.clone(),
            (_, Some(title), body) => default_toast_html(Some(title.as_str()), body.as_deref()),
            (_, None, Some(body)) => default_toast_html(None, Some(body.as_str())),
            _ => {
                return Err("notification: html or title/body is required".into());
            }
        };
        if html.len() > MAX_HTML_BYTES {
            return Err(format!(
                "notification: html is too large ({} > {MAX_HTML_BYTES} bytes)",
                html.len()
            ));
        }

        let id = match &spec.id {
            Some(id) => id.clone(),
            None => {
                self.next_id = self.next_id.saturating_add(1);
                format!("n{}", self.next_id)
            }
        };
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        let ttl = spec.ttl_ms.unwrap_or(0);
        let item = Notification {
            id: id.clone(),
            html,
            output: spec.output.clone(),
            priority: spec.priority,
            expires_at: if ttl > 0 {
                Some(Instant::now() + Duration::from_millis(ttl))
            } else {
                None
            },
            seq,
            width: spec.width.unwrap_or(DEFAULT_WIDTH),
            height: spec.height.unwrap_or(DEFAULT_HEIGHT),
        };

        // 同じ id は差し替える。
        if let Some(existing) = self.items.iter_mut().find(|n| n.id == id) {
            *existing = item;
            return Ok(PushOutcome { id, dropped: None });
        }
        self.items.push(item);
        // 上限を超えたら「優先度が最も低く、かつ最も古い」ものを捨てる。
        let mut dropped = None;
        while self.items.len() > MAX_NOTIFICATIONS {
            let victim = self
                .items
                .iter()
                .enumerate()
                .min_by_key(|(_, n)| (n.priority, n.seq))
                .map(|(i, _)| i);
            if let Some(i) = victim {
                dropped = Some(self.items.remove(i).id);
            } else {
                break;
            }
        }
        Ok(PushOutcome { id, dropped })
    }

    /// 通知を id で消す。戻り値は「消せたか」。
    pub(crate) fn dismiss(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|n| n.id != id);
        self.items.len() != before
    }

    /// 期限切れの通知を回収する。戻り値は消えた通知 id 一覧。
    pub(crate) fn expire(&mut self, now: Instant) -> Vec<String> {
        let mut expired = Vec::new();
        self.items.retain(|n| match n.expires_at {
            Some(at) if at <= now => {
                expired.push(n.id.clone());
                false
            }
            _ => true,
        });
        expired
    }

    /// 通知の件数。
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    /// 通知が無ければ true。
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 通知の参照一覧 (observability / 描画順序の決定)。
    #[cfg(test)]
    pub(crate) fn items(&self) -> &[Notification] {
        &self.items
    }

    /// 通知 id の一覧 (観測用)。
    #[cfg(test)]
    pub(crate) fn ids(&self) -> Vec<String> {
        self.items.iter().map(|n| n.id.clone()).collect()
    }

    /// 通知の target 出力名を解決する。
    ///
    /// 通常は `resolve_target_output` で追加時に固定済みなので
    /// `item.output` がそのまま使われる。`None` (出力未接続時に追加された
    /// 通知) のときだけアクティブ出力へフォールバックする。
    pub(crate) fn target_output(
        &self,
        item: &Notification,
        active: Option<&str>,
    ) -> Option<String> {
        item.output.clone().or_else(|| active.map(str::to_string))
    }

    /// 指定出力で表示する通知 (queue の先頭から `MAX_VISIBLE_PER_OUTPUT` 件)。
    ///
    /// 並び順は priority (大きいほど前面)、同 priority なら作成順 (古いほど前面)。
    pub(crate) fn visible_for(&self, output: &str, active: Option<&str>) -> Vec<&Notification> {
        let mut items: Vec<&Notification> = self
            .items
            .iter()
            .filter(|n| self.target_output(n, active).as_deref() == Some(output))
            .collect();
        items.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.seq.cmp(&b.seq)));
        items.truncate(MAX_VISIBLE_PER_OUTPUT);
        items
    }

    /// 通知の公開 JSON (件数と各通知の要約)。
    pub(crate) fn to_json(&self) -> Value {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|n| {
                let ttl_ms = n.expires_at.map(|at| {
                    at.saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(u128::from(u64::MAX)) as u64
                });
                json!({
                    "id": n.id,
                    "output": n.output,
                    "priority": n.priority,
                    "width": n.width,
                    "height": n.height,
                    "expiresInMs": ttl_ms,
                })
            })
            .collect();
        json!({
            "items": items,
            "count": self.items.len(),
            "maxVisiblePerOutput": MAX_VISIBLE_PER_OUTPUT,
        })
    }
}

/// 通知の描画領域 (出力local物理px) を求める。
///
/// 出力の **右下** に段積みする。index 0 が最も重要 (右下に一番近い位置) で、
/// 往后は上へ積み上がる。logical px の指定を出力 scale で物理pxへ変換する。
pub(crate) fn notification_rect(
    width: u32,
    height: u32,
    index: usize,
    physical: smithay::utils::Size<i32, smithay::utils::Physical>,
    scale: f64,
) -> smithay::utils::Rectangle<i32, smithay::utils::Physical> {
    let w = ((width as f64) * scale).round().max(1.0) as i32;
    let h = ((height as f64) * scale).round().max(1.0) as i32;
    let margin = ((MARGIN as f64) * scale).round().max(0.0) as i32;
    let gap = ((GAP as f64) * scale).round().max(0.0) as i32;
    let out_w = physical.w.max(1);
    let out_h = physical.h.max(1);
    // 右下へ寄せつつ、出力を超えないようclipする。
    let x = (out_w - margin - w).max(0);
    let y = (out_h - margin - h - (index as i32) * (h + gap)).max(0);
    smithay::utils::Rectangle::new((x, y).into(), (w.min(out_w), h.min(out_h)).into())
}

/// 通知ゾーンの矩形 (出力local logical px) を求める。
///
/// 通知 toast (既定 360x64) が現れる位置そのもの。通知が無い出力でも
/// 「通知が出る場所」を示す枠 (通知ゾーン表示) をこの矩形へ描く。
pub(crate) fn notification_zone_rect(
    output_w: i32,
    output_h: i32,
) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
    let w = (ZONE_WIDTH as i32).min(output_w.max(0));
    let h = (ZONE_HEIGHT as i32).min(output_h.max(0));
    let x = (output_w - MARGIN as i32 - w).max(0);
    let y = (output_h - MARGIN as i32 - h).max(0);
    smithay::utils::Rectangle::new((x, y).into(), (w, h).into())
}

/// 通知ゾーンの矩形 (出力local物理px) を求める。
///
/// 通知 toast と同じ計算 (`notification_rect`) を使うので、枠と通知の
/// 位置がずれない。
pub(crate) fn notification_zone_physical(
    physical: smithay::utils::Size<i32, smithay::utils::Physical>,
    scale: f64,
) -> smithay::utils::Rectangle<i32, smithay::utils::Physical> {
    notification_rect(ZONE_WIDTH, ZONE_HEIGHT, 0, physical, scale)
}

/// HTML の特殊文字 (& < > " ') をエスケープする。
///
/// `title` / `body` はプレーンテキストとして扱い、既定 toast の HTML に
/// 埋め込む。通知内容経由の markup injection を防ぐ。
fn escape_html(text: &str) -> String {
    // 数値文字参照で書く (名前付き実体より変換の事故が起きにくい)。
    const AMP: &str = "&#38;";
    const LT: &str = "&#60;";
    const GT: &str = "&#62;";
    const QUOT: &str = "&#34;";
    const APOS: &str = "'";
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str(AMP),
            '<' => out.push_str(LT),
            '>' => out.push_str(GT),
            '"' => out.push_str(QUOT),
            '\'' => out.push_str(APOS),
            _ => out.push(ch),
        }
    }
    out
}

/// 既定の toast HTML を組み立てる。
///
/// テーマ (E-3) の custom property を使い、通知の中身为プレーンテキストとして
/// エスケープする。
pub(crate) fn default_toast_html(title: Option<&str>, body: Option<&str>) -> String {
    let mut parts = String::new();
    if let Some(title) = title.filter(|t| !t.trim().is_empty()) {
        parts.push_str(&format!(
            "<span class=\"title\">{}</span>",
            escape_html(title)
        ));
    }
    if let Some(body) = body.filter(|b| !b.trim().is_empty()) {
        parts.push_str(&format!(
            "<span class=\"body\">{}</span>",
            escape_html(body)
        ));
    }
    format!(
        r#"<style>html,body{{margin:0;background:transparent}}
.toast{{position:absolute;left:0;top:0;right:0;bottom:0;box-sizing:border-box;
  display:flex;align-items:center;padding:0 14px;
  border-radius:var(--nexus-radius,10px);
  background:var(--nexus-panel,#16202e);color:var(--nexus-text,#eaf2fb);
  border:1px solid var(--nexus-border,#2b3a4a);
  font:14px var(--nexus-font,sans-serif);overflow:hidden}}
.accent{{flex:0 0 auto;width:4px;height:28px;border-radius:2px;margin-right:10px;
  background:var(--nexus-accent,#5b6cff)}}
.text{{display:flex;flex-direction:column;justify-content:center;min-width:0;overflow:hidden}}
.title{{font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}}
.body{{color:var(--nexus-muted,#8fa3b8);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}}
</style><div class="toast"><span class="accent"></span><span class="text">{parts}</span></div>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(v: Value) -> NotificationSpec {
        NotificationSpec::from_json(&v).expect("spec")
    }

    #[test]
    fn push_requires_html_or_text() {
        let mut state = NotificationState::default();
        assert!(state.push(&spec(json!({}))).is_err());
        assert!(state.push(&spec(json!({"title": "ok"}))).is_ok());
        assert!(state.push(&spec(json!({"body": "ok"}))).is_ok());
        assert!(state.push(&spec(json!({"html": "<b>x</b>"}))).is_ok());
        assert_eq!(state.len(), 3);
    }

    #[test]
    fn push_generates_an_id_and_dismiss_removes_it() {
        let mut state = NotificationState::default();
        let id = state
            .push(&spec(json!({"title": "hello"})))
            .expect("push")
            .id;
        assert!(!id.is_empty());
        assert_eq!(state.len(), 1);
        assert!(state.dismiss(&id));
        assert!(!state.dismiss(&id));
        assert_eq!(state.len(), 0);
    }

    #[test]
    fn the_same_id_replaces_the_previous_notification() {
        let mut state = NotificationState::default();
        let id = state
            .push(&spec(json!({"id": "x", "title": "one"})))
            .expect("push")
            .id;
        assert_eq!(id, "x");
        state
            .push(&spec(json!({"id": "x", "title": "two"})))
            .expect("push");
        assert_eq!(state.len(), 1);
        assert!(state.ids().contains(&"x".to_string()));
    }

    #[test]
    fn invalid_ids_are_rejected() {
        // 不正な id は spec の段階で拒否される (state には何も入らない)。
        for bad in [
            json!({"id": "", "title": "x"}),
            json!({"id": "a b", "title": "x"}),
            json!({"id": "a<b", "title": "x"}),
        ] {
            assert!(NotificationSpec::from_json(&bad).is_err(), "{bad}");
        }
        let mut state = NotificationState::default();
        assert!(state.push(&spec(json!({"title": "x"}))).is_ok());
        assert_eq!(state.len(), 1);
    }

    #[test]
    fn priority_orders_the_visible_set() {
        let mut state = NotificationState::default();
        state
            .push(&spec(json!({"id": "low", "title": "low", "priority": 1})))
            .unwrap();
        state
            .push(&spec(
                json!({"id": "high", "title": "high", "priority": 10}),
            ))
            .unwrap();
        state
            .push(&spec(json!({"id": "mid", "title": "mid", "priority": 5})))
            .unwrap();

        // 出力未指定の通知はアクティブ出力へ出る。
        let visible = state.visible_for("HDMI", Some("HDMI"));
        let ids: Vec<&str> = visible.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["high", "mid", "low"]);
    }

    #[test]
    fn the_queue_is_promoted_when_a_slot_frees_up() {
        let mut state = NotificationState::default();
        for i in 0..MAX_VISIBLE_PER_OUTPUT + 1 {
            state
                .push(&spec(json!({"id": format!("n{i}"), "title": "x"})))
                .unwrap();
        }
        // 先頭3件だけが表示される (残りは queue)。
        let visible = state.visible_for("HDMI", Some("HDMI"));
        assert_eq!(visible.len(), MAX_VISIBLE_PER_OUTPUT);
        assert_eq!(visible[0].id, "n0");
        assert_eq!(state.len(), MAX_VISIBLE_PER_OUTPUT + 1);

        // 先頭 dismiss すると次 Ones が昇格する。
        assert!(state.dismiss("n0"));
        let visible = state.visible_for("HDMI", Some("HDMI"));
        assert_eq!(visible.len(), MAX_VISIBLE_PER_OUTPUT);
        assert_eq!(visible[0].id, "n1");
    }

    #[test]
    fn per_output_targeting_is_respected() {
        let mut state = NotificationState::default();
        state
            .push(&spec(json!({"id": "a", "title": "x", "output": "HDMI"})))
            .unwrap();
        state.push(&spec(json!({"id": "b", "title": "x"}))).unwrap();

        // 明示指定は自分の出力だけ。
        assert_eq!(state.visible_for("HDMI", Some("eDP")).len(), 1);
        assert_eq!(state.visible_for("HDMI", Some("eDP"))[0].id, "a");
        // 出力未指定はアクティブ出力へ。
        assert_eq!(state.visible_for("eDP", Some("eDP")).len(), 1);
        assert_eq!(state.visible_for("eDP", Some("eDP"))[0].id, "b");
        // アクティブ出力が無ければ表示されない。
        assert!(state.visible_for("eDP", None).is_empty());
    }

    #[test]
    fn an_unspecified_output_is_pinned_at_add_time() {
        // 出力未指定の通知は、**追加した時点** のアクティブ出力へ固定する。
        // (毎フレーム解決すると、ポインタ移動で通知が画面間を移動してしまう)
        let mut s = spec(json!({"title": "x"}));
        assert!(s.output.is_none());
        super::resolve_target_output(&mut s, Some("eDP"));
        assert_eq!(s.output.as_deref(), Some("eDP"));

        // 明示指定は上書きしない。
        let mut s = spec(json!({"title": "x", "output": "HDMI"}));
        super::resolve_target_output(&mut s, Some("eDP"));
        assert_eq!(s.output.as_deref(), Some("HDMI"));

        // アクティブ出力を解決できなければ未指定のまま (表示されない)。
        let mut s = spec(json!({"title": "x"}));
        super::resolve_target_output(&mut s, None);
        assert!(s.output.is_none());
    }

    #[test]
    fn expiry_removes_notifications() {
        let mut state = NotificationState::default();
        let id = state
            .push(&spec(json!({"id": "x", "title": "x", "ttlMs": 1})))
            .unwrap()
            .id;
        assert_eq!(state.len(), 1);
        // 1ms 未満ではまだ消えない (時刻依存のテストを避けるため明示的にpastを渡す)。
        let past = Instant::now() + Duration::from_millis(10);
        let expired = state.expire(past);
        assert_eq!(expired, vec![id]);
        assert_eq!(state.len(), 0);
    }

    #[test]
    fn ttl_zero_never_expires() {
        let mut state = NotificationState::default();
        state
            .push(&spec(json!({"id": "x", "title": "x", "ttlMs": 0})))
            .unwrap();
        let expired = state.expire(Instant::now() + Duration::from_secs(3600));
        assert!(expired.is_empty());
        assert_eq!(state.len(), 1);
    }

    #[test]
    fn the_total_number_of_notifications_is_capped() {
        let mut state = NotificationState::default();
        for i in 0..MAX_NOTIFICATIONS + 5 {
            state
                .push(&spec(json!({"id": format!("n{i}"), "title": "x"})))
                .unwrap();
        }
        assert_eq!(state.len(), MAX_NOTIFICATIONS);
    }

    #[test]
    fn the_lowest_priority_notification_is_dropped_first() {
        let mut state = NotificationState::default();
        state
            .push(&spec(json!({"id": "low", "title": "x", "priority": 1})))
            .unwrap();
        state
            .push(&spec(json!({"id": "high", "title": "x", "priority": 100})))
            .unwrap();
        // 上限に達するま了一把する。
        let mut dropped: Vec<String> = Vec::new();
        for i in 0..MAX_NOTIFICATIONS {
            let outcome = state
                .push(&spec(
                    json!({"id": format!("f{i}"), "title": "x", "priority": 50}),
                ))
                .unwrap();
            if let Some(id) = outcome.dropped {
                dropped.push(id);
            }
        }
        assert_eq!(state.len(), MAX_NOTIFICATIONS);
        assert!(
            !state.ids().contains(&"low".to_string()),
            "low priority must be dropped"
        );
        assert!(
            state.ids().contains(&"high".to_string()),
            "high priority must be kept"
        );
        // 捨てられた通知の id も呼び出し側へ通知できる。
        // 最初に捨てられるのは優先度が最も低い "low"。
        assert_eq!(dropped.first().map(String::as_str), Some("low"));
        // 同じ優先度なら最も古いものから捨てる。
        assert_eq!(dropped.get(1).map(String::as_str), Some("f0"));
    }

    #[test]
    fn the_default_toast_escapes_markup() {
        let html = default_toast_html(Some("<b>"), Some("a & b"));
        // 生の markup は出ず、エスケープされた形だけになる。
        assert!(!html.contains("<b>"), "{html}");
        assert!(html.contains("&#60;b&#62;"), "{html}");
        assert!(html.contains("a &#38; b"), "{html}");
        // style ブロックと toast の要素自体は残る。
        assert!(html.contains("<div class=\"toast\">"), "{html}");
        assert!(html.contains("<style>"), "{html}");
    }

    #[test]
    fn the_default_toast_uses_theme_variables() {
        let html = default_toast_html(Some("title"), None);
        assert!(html.contains("var(--nexus-panel"), "{html}");
        assert!(html.contains("var(--nexus-accent"), "{html}");
    }

    #[test]
    fn the_notification_zone_is_the_bottom_right_of_the_output() {
        // 1920x1080 の出力: 右下 (margin 16) に 360x64。
        let rect = notification_zone_rect(1920, 1080);
        assert_eq!(rect.loc.x, 1920 - 16 - 360);
        assert_eq!(rect.loc.y, 1080 - 16 - 64);
        assert_eq!(rect.size.w, 360);
        assert_eq!(rect.size.h, 64);
    }

    #[test]
    fn the_notification_zone_is_clipped_to_small_outputs() {
        let rect = notification_zone_rect(320, 200);
        assert_eq!(rect.size.w, 320);
        assert_eq!(rect.size.h, 64);
        assert_eq!(rect.loc.x, 0);
        assert_eq!(rect.loc.y, 200 - 16 - 64);
    }

    #[test]
    fn the_notification_zone_matches_the_toast_rect() {
        use smithay::utils::{Physical, Size};
        let physical = Size::<i32, Physical>::from((1920, 1080));
        let zone = notification_zone_physical(physical, 1.0);
        let toast = notification_rect(DEFAULT_WIDTH, DEFAULT_HEIGHT, 0, physical, 1.0);
        assert_eq!(zone, toast);
        // scale 2.0 でも物理pxで一致する。
        let physical2 = Size::<i32, Physical>::from((3840, 2160));
        let zone2 = notification_zone_physical(physical2, 2.0);
        let toast2 = notification_rect(DEFAULT_WIDTH, DEFAULT_HEIGHT, 0, physical2, 2.0);
        assert_eq!(zone2, toast2);
        assert_eq!(zone2.size.w, 720);
        assert_eq!(zone2.size.h, 128);
    }

    #[test]
    fn width_and_height_are_clamped() {
        let mut state = NotificationState::default();
        state
            .push(&spec(
                json!({"id": "x", "title": "x", "width": 100000, "height": 1}),
            ))
            .unwrap();
        let item = &state.items()[0];
        assert_eq!(item.width, MAX_WIDTH);
        assert_eq!(item.height, 24);
    }

    #[test]
    fn json_exposes_the_count_and_the_items() {
        let mut state = NotificationState::default();
        state.push(&spec(json!({"id": "x", "title": "x"}))).unwrap();
        let json = state.to_json();
        assert_eq!(json["count"], 1);
        assert_eq!(json["items"][0]["id"], "x");
        assert_eq!(json["maxVisiblePerOutput"], MAX_VISIBLE_PER_OUTPUT);
    }
}
