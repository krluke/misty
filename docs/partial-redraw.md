# 部分再描画 (dirty region) の設計と現状

内蔵オーバーレイ (Blitz + vello_cpu) の描画を「変化した領域だけ」に絞れるかを
調査した結果と、Core 1.0 までの実装方針。実装の正本は `src/render.rs` の
`pixel_diff_bbox` / `update_output_overlay` / `overlay_damage`。

## 現状 (R-1 実装後)

- `blitz_paint::paint_scene()` は文書全体を走査して anyrender の描画命令を積み、
  戻り値は `()` で damage rect は返さない。
- `anyrender_vello_cpu::VelloCpuImageRenderer::render_to_vec()` はターゲット全面を
  ラスタライズする。vello_cpu にも「この矩形だけ描く」公開 API は無い (内部タイル処理は
  非公開)。したがって **再ラスタ自体は依然として全面** が基本。
- 一方、レンダリング結果の比較と GPU テクスチャ更新は差分ベースにした:
  - `OutputOverlay.last_pixels` に前回の pixmap を保持し、`pixel_diff_bbox` が
    変化ピクセルの外接矩形 `last_diff` を求める。
  - ピクセルが不変の periodic/dirty 再描画では、`update_output_overlay` は
    texture を再 import せずキャッシュを再利用する (`None` を返す)。静的 UI の
    idle 再描画は animating hash / 無変化検出で 0 回/秒に抑えられる。
  - ピクセルが変化した場合は差分 bbox を `Prepared.overlay_damage` として DRM の
    部分 damage に追加する (`damage_area` / `damage_rects` で観測可能)。
    transform 出力・HUD 表示中など一部の経路は従来どおり全画面 damage になる。
  - `winit` のスワップチェーンは内容を保持しないため、winit 自身の描画は
    全面 clear + 全面 draw + 全面 submit のまま (DRM バックエンドが部分更新対象)。
  - R-6 の occlusion 短絡で、不透明要素に完全被覆された下位要素の描画は省略する。
- 描画先はサイズ変更時のみ作り直し、毎回 `reset()` して再利用している。
  `multithreading` 有効化で 1080p 全面ラスタはデバッグ約 70ms / リリース約 1.8ms。

## 調査した選択肢

### 1. upstream に damage rect を追加する

`blitz-paint` が「スタイル/レイアウトが変わったノードの矩形和」を返し、
`vello_cpu` がシザー矩形付きで描けるようになれば、再ラスタ自体を dirty 領域へ
絞れる。両クレートとも beta で公開 API 変更が必要なため、Core 1.0 では必須にしない。

### 2. 変化検出の粒度を上げる (upstream 不要)

- HTML/CSS 文字列と時刻のハッシュで変化が無ければスキップ (実装済み)。
- `Misty.dom.*` の変更対象セレクタから bounding box だけ別 document として描き直す案は、
  レイアウト連鎖 (隣接要素の再配置) を扱えず壊れやすいため採用しない。

### 3. レイヤ分割 (upstream 不要)

バー・ランチャー・通知など独立領域を別々の Blitz 文書に分け、変化したレイヤだけ
再ラスタして合成する。ヒットテスト/座標変換/テンプレート API の分割が必要で
アーキテクチャ変更が大きい。複数 UI を同時にアニメさせる用途で必要になったら検討する。

### 4. 部分コピーだけ最適化する

全面ラスタした結果のうち変化領域だけをサーフェスへコピー/アップロードする方式。
ラスタ時間は減らないが、GPU テクスチャ再 import と DRM damage の削減には効く。
R-1 はこの方式を採用している (差分 bbox の検出と damage 追加)。

## 方針

1. 再ラスタは **全面ラスタ + アイドルスキップ** を維持し、差分 bbox の texture 再 import
   抑制と部分 damage で更新コストを抑える。
2. 再検討の閾値: 目標解像度で `overlay_ms` がフレーム予算の 20% を超える、
   または 4K 等で 4ms を超える場合。`/api/stats/frame` の `overlay_ms` /
   `overlay_renders` / `overlay_animating` / `damage_area` / `damage_rects` で計測する。
3. 閾値を超えた場合のみ、選択肢 1 (upstream の damage rect + render region) を
   第一候補として R-2 (GPU migration) と併せて再評価する。
