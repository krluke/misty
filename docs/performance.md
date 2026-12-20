# 性能基準と実機計測

この文書は Core 1.0 の性能判定基準と、参照実機での計測方法・結果・既知の制限を記録する。
値は release/system binary と実機 DRM session を前提とする。

- 参照実機: NixOS (`x86_64-linux`), Intel Core i5-1135G7, eDP 1920x1080 (60Hz)
  - 2画面検証時は eDP + HDMI の 1920x1080 構成
- renderer: Misty の CPU raster (Blitz / anyrender_vello_cpu) + DRM 出力。
  `/api/stats/frame` の `last_frame_ms` は render 呼び出しの所要時間、
  `overlay_ms` は直近の HTML scene 描画時間、`frames_total` / `frames_skipped` は
  描画実行 / 視覚変化なしでの skip 回数。
- 最終更新: 2026-12-20

## 計測スクリプト

```sh
# 現在の Misty session に対して実行 (bridge token は runtime dir から自動取得)
bash scripts/device-verify/performance-check.sh

# 対象出力や時間の上書き
MISTY_PERF_OUTPUT=misty-drm-EmbeddedDisplayPort-1 \
MISTY_PERF_DURATION=5 MISTY_PERF_DAILY_DURATION=3 \
  bash scripts/device-verify/performance-check.sh
```

`performance-check.sh` は公開 HTTP bridge のみを使い、一時的な全画面 CSS
アニメーション overlay を対象出力の `per-output overlay-for` に設定して計測後
解除する。既存の global overlay や他出力の overlay は変更しない。対象出力に
既存の per-output overlay がある場合は上書きを避けて SKIP する。

計測は次の 3 段階:

1. **idle**: 2 秒間、視覚変化がない間に描画が skip されること
   (`frames_skipped` が増えること) を確認する。
2. **daily interactive workload**: 現在開いている window と layer bar (Waybar 等) を
   維持したまま、合成 pointer motion を約 60Hz で 3 秒間送り、render 時間と
   frame 数を計測する。
3. **full-screen CSS animation stress**: 対象出力の全面を覆う CSS アニメーションを
   1 秒 warmup 後に 5 秒間動かし、`last_frame_ms` / `overlay_ms` / frame 数を計測する。
   `effective_fps` は診断値として表示する。

環境変数: `MISTY_BASE`, `MISTY_TOKEN`, `MISTY_PERF_OUTPUT`,
`MISTY_PERF_DURATION`, `MISTY_PERF_WARMUP`, `MISTY_PERF_IDLE_DURATION`,
`MISTY_PERF_DAILY_DURATION`, `MISTY_PERF_MODE=gate|stress|auto`。

## 判定基準 (Core 1.0 / 1920x1080)

| workload | 指標 | 基準 |
|---|---|---|
| idle | `frames_skipped` の増加 | visual change なしで描画を skip する (`> 0`) |
| daily interactive (bar + windows + pointer motion) | `last_frame_ms` p95 | `<= 8 ms` (CPU renderer の frame budget)。60fps の 16.67ms 以内に収まること |
| full-screen CSS animation (gate: window なし) | `last_frame_ms` p95 / max | `<= 20 ms` / `<= 30 ms` |
| 同 (gate) | `overlay_ms` p95 | `<= 4 ms` |
| 同 (stress: window あり) | `last_frame_ms` p95 / max | `<= 20 ms` / `<= 30 ms` |
| 同 (stress) | `overlay_ms` p95 | `<= 5 ms` |
| 共通 (animation) | `frames_skipped` / `overlay_renders` | `frames_skipped == 0`、`overlay_renders > 0` |

`MISTY_PERF_MODE=auto` は、window が無ければ `gate`、あれば `stress` を選ぶ。
`effective_fps` は vblank pacing と window / 負荷の影響を受けるため診断値として記録する。
Core 1.0 の 60fps 目標は **daily interactive workload が 8ms CPU frame budget 内で
出力 60Hz cadence を維持できること** とし、連続フルスクリーンアニメーションの
実効 fps は現状の既知の制限として下記に記録する。

## 実機計測結果 (2026-12-20)

### 1. clean reference session (eDP 1920x1080 / Waybar layer のみ / windows=0, gate)

- idle: 2.0s で `frames_total_delta=2`, `frames_skipped_delta=116`
- daily: 2.98s, `frames=172`, `last_frame_ms` avg=0.72ms / **p95=0.62ms** / max=22.15ms
- full-screen animation: 5.00s, `frames=176`, `overlay_renders=176`,
  `frames_skipped=0`, effective fps=35.20 (diagnostic)
  - `last_frame_ms`: avg=17.12ms / p95=17.95ms / max=19.46ms
  - `overlay_ms`: avg=2.91ms / p95=3.51ms / max=3.61ms
- 結果: **PASS=6 / FAIL=0** (同一 session の反復実行では effective fps は
  35〜58fps の範囲で変動した)

### 2. real workload stress (eDP 1920x1080 / Waybar layer + foot + Firefox / windows=2, stress)

- 構成: Waybar layer 1 個、foot terminal と Firefox を左右に 2 分割表示
- idle: 2.0s で `frames_total_delta=17`, `frames_skipped_delta=41`
  (Firefox/foot の client 更新を含む)
- daily: 2.98s, `frames=172`, `last_frame_ms` avg=0.49ms / **p95=1.58ms** / max=13.23ms
- full-screen animation: 5.00s, `frames=259`, `overlay_renders=259`,
  `frames_skipped=0`, effective fps=51.79 (diagnostic)
  - `last_frame_ms`: avg=17.13ms / p95=17.86ms / max=18.29ms
  - `overlay_ms`: avg=3.41ms / p95=3.99ms / max=4.64ms
- 結果: **PASS=6 / FAIL=0**

### 3. 既存の 2画面 30分 soak (eDP + HDMI 1920x1080, 両画面フルアニメーション)

- 1801.54s / PASS (failures 0)。358 samples で安定。
- 両出力同時フルアニメーション時の `last_frame_ms` は平均約 25.5ms / 最大 28.37ms
  (約 38fps 相当)。通常の静止・単画面操作は 1.5〜3ms 台だった。

## 既知の制限と R-2 (GPU migration) の判断

- **連続フルスクリーン CSS アニメーションは 60fps を安定維持できていない**:
  1 画面 1080p の clean session でも effective fps は 35〜58fps でばらつき、
  `last_frame_ms` は約 17〜18ms (pacing は 20ms 以下)、`overlay_ms` は約 3.5ms。
  2画面同時フルスクリーンでは約 38fps。CPU overlay raster 自体は 4ms 予算内だが、
  frame 完了 / vblank pacing を含む実効 fps は 60Hz を安定して満たさない。
- **daily interactive workload は 60Hz の frame budget 内**:
  Waybar + foot + Firefox + pointer motion で `last_frame_ms` p95 は 0.6〜1.6ms と
  8ms 予算に対して十分な余裕がある。
- したがって Core 1.0 では daily interactive の 60fps を品質基準とし、連続フル
  スクリーンアニメーションは stress 計測として監視する。**R-2 (GPU renderer
  migration) は v1.0.0 の blocker にはせず P1 の再評価項目として保留**する。
  連続フルスクリーンアニメーションで 60fps が必須要件になった場合、または
  4K・高アニメーションで `overlay_ms` p95 が 4ms を超える場合は R-2 の spike を
  開始する。
