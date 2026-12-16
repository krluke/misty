# Atlas (例: ワークスペース + メニュー)

`Atlas` は `templates/atlas/config.js` に実装された例テンプレートです。既定
テンプレートは `standard` で、Atlas はバイナリに内蔵されず実行時に読み込まれます。
`NEXUS_TEMPLATE=atlas` か `--template atlas` で選びます (設定ファイルが無い場合は
Rust のグリッド配置と内蔵キーバインドへフォールバックします)。

ゲームメニュー風の「ワークスペース＝タイル群」をJSだけで構築し、本コンポジタの
API（レイアウト委託・Marks・カメラ・HTMLオーバーレイ・キーバインド）を示す
ショーケース。

## モデル

- 起動直後はセンターメニュー。入室後は2次元グリッド内で自由配置。
- メニューは白黒基調の最小ダッシュボード。日付/時刻、ワークスペース一覧、
  バッテリー・CPU・メモリ・Wi-Fi の状態を1画面に表示する。
- タイルは端末そのもの。分割・合成・ズーム・カメラ移動をキーで操作。
- フロート窓（ダイアログ等）はタイルに載せない。全画面/最大化は出力全体を専有。
- 空きタイルは暗いグレーで塗り、フォーカス中は白枠。窓ありタイルは `passthrough`。
- 失敗時は既定 overlay の設定エラーバナーを表示し、Rust のグリッド配置と内蔵
  キーバインドで動作を継続する。

詳細設計は [`docs/atlas-tile-window.md`](../../docs/atlas-tile-window.md) を参照。

## 起動

```bash
NEXUS_TEMPLATE=atlas cargo run                     # 明示
cargo run                                          # 既定は standard
NEXUS_SUPER=1 NEXUS_BACKEND=drm ./target/release/nexus-compositor
```

ネスト実行では親コンポジタがSuperを横取りするため、既定は Ctrl+Alt。
実機でSuper運用するには `NEXUS_SUPER=1` を設定する。

## 構成 (config.js + lib/)

`config.js` は起動/キーバインド/フックを担当し、大きい処理は `lib/` に分割
(`//@nexus-import` で読み込み時に展開)。WS名とカメラ位置は `Nexus.saveState` で
永続化し、次回起動時に復元する (タイル/窓は復元しない)。

- `lib/tiling.js` … タイル操作・窓↔タイル統合・ゾーン配置・WS適用
- `lib/menu.js` … メニュー/作業空間バーの HTML と Marks 描画
- `lib/system.js` … システム状態 (CPU/メモリ/バッテリ/ネット) の取得

`lib/` 配下のJSだけを変更してもホットリロードされます (import 依存も変更検出に
含まれるため。メインの `config.js` を触らなくてよい)。

## キーバインド

| キー | 動作 |
|---|---|
| Ctrl+Alt+A | アプリランチャー (外部 wofi `--show drun`) |
| Ctrl+Alt+M | メニュー⇔作業空間 |
| Ctrl+Alt+バッククォート (`\`) | 作業空間→メニュー (初期画面) |
| Ctrl+Alt+↑↓ / ←→ | (メニュー) 行を選択 |
| Ctrl+Alt+Enter | (メニュー) 選択中の行を開く / (作業空間) 端末タイル追加 |
| Ctrl+Alt+N / D | (メニュー) ワークスペース作成 / 削除 |
| Ctrl+Alt+1..9 | ワークスペース選択 |
| Ctrl+Alt+-/+ / スクロール | ズーム (3x3→2x2→単一セル。縮小は3x3まで)。カメラ枠は固定で中央寄せしない |
| Ctrl+Alt+I | 開発用インスペクタ HUD (窓/marks/エラー) の切替 |
| Ctrl+Alt+Shift+Enter | 空タイル追加 (タイリング確認用) |
| Ctrl+Alt+←→↑↓ | タイルのフォーカス移動 (可視内は固定、画面外へ移る時だけ追従) |
| Ctrl+Alt+`\` / `[` / `]` | 長辺分割 / 縦合成 / 横合成 |
| Ctrl+Alt+Shift+hjkl | 窓サイズ (±1セル) |
| Ctrl+Alt+左ドラッグ | 窓を掴んで移動、離した位置のセルへスナップ |
| ホイール (空き領域) | ズーム (窓の上ではアプリのスクロールへ通す) |
| メニュー行クリック | そのワークスペースへ入室 (`+ New` 行で作成) |
| タイルをダブルクリック | そのタイルを分割 |

標準では**タイルは端末そのもの**で、`Ctrl+Alt+Enter` が端末を起動してその区画へ
載せる。分割すると両区画に端末が載り、`Ctrl+Alt+Q` で端末ごと区画を削除する。
方眼を表示し、フォーカス中の端末は白枠で示す（空きタイルの基盤塗りはしない）。
出現は即時、移動/レイアウトはタイル同様にアニメーションする。合成
(`Ctrl+Alt+[`/`]`) はフォーカス中の端末が残り、相手側の端末は閉じる。

タイリングそのものを確認したいときは `NEXUS_TILES_ONLY=1` で起動すると
空タイル＋基盤の従来モードになる（個別には `Ctrl+Alt+Shift+Enter`）。

## 環境変数 (Atlas固有)

| 変数 | 用途 |
|---|---|
| `NEXUS_TILES_ONLY` | `1` でタイル追加を空タイルのみにする (タイリング確認用) |
| `NEXUS_TILE_TERM` | タイルに載せる端末コマンド (既定 `foot`) |
| `NEXUS_SUPER` | `1` でキーバインドを Ctrl+Alt から Super(logo) に切替 (実機用) |

## 評価 (2026-10)

**強み**: 設定1ファイルで menu→workspace→tile のモデル、カメラズーム/
オーバービュー、Marksによる枠とアフィン補間アニメ、HTMLオーバーレイを実装。
失敗時は既定 overlay の設定エラーバナーを表示し、Rust のグリッド配置と内蔵
キーバインドで動作を継続する。

**課題 (優先度順)**

| 重要度 | 課題 | 内容 / 対応 |
|---|---|---|
| P1 | マルチ出力のAtlas対応 | 出力別オーバーレイ (`Nexus.setOverlayFor`) と出力別レイアウトの土台は基盤側に実装済み。Atlas 側は `Nexus.output()` のみ使用・drag-dropも出力ローカル前提で、2台目では配置が破綻 |
| P1 | ポインタ操作がほぼ無い | 追加/削除/分割/ズーム/WS切替にUIが無い。スクロールズームも未実装 |
| P1 | 排他ゾーン (`usable`) 無視 | パネルと重なる |
| P2 | JS状態の永続化無し | WS/タイル/カメラは揮発。リロードで `home` に戻る |
| P2 | Super運用の不整合 | `NEXUS_SUPER=1` でも `setInputPolicy` 未使用でドラッグは Ctrl+Alt のまま |
| P2 | 発見性/エラー表示/a11y | キー凡例なし、エラーは `/api/errors` のみ、`reduceMotion` 無視、a11yツリー無し |

## 改善履歴

- 初期メニューを白黒基調の最小ダッシュボードに刷新。日付/時刻に加え、
  バッテリー・CPU・メモリ・Wi-Fi の状態をピル表示し、行の高さを画面に合わせて
  自動調整するようにした。ワークスペース行は矢印キーでも選択できる
  (`templates/atlas/config.js`)。
- システム状態取得のため `Nexus.stats.battery()` / `Nexus.stats.network()` を追加
  (`/api/stats/battery` `/api/stats/network`)。バッテリーは `/sys/class/power_supply`、
  ネットワークは `/sys/class/net` と `/proc/net/wireless` を読む
  (`src/js.rs`, `src/boot.js`, `src/bridge.rs`)。
- 窓を載せたタイルの装飾マークがクリックを奪い、アプリへ入力が届かなかった。
  `setMarks` に `passthrough` を追加し、当該マークはクリックを消費しない
  (`src/main.rs`, `src/input.rs`, `templates/atlas/config.js`)。
- 20秒の時計ループが設定リロードで停止せず蓄積していた。`Nexus.setInterval` を
  追加し、リロード時に全タイマを停止
  (`src/boot.js`, `templates/atlas/config.js`, `docs/js-api.md`)。

## テスト

- e2e は Atlas のタイル追加・航行・カメラアニメ・メニューを検証する。
- `scripts/drm-smoke.sh` は既定で `examples/grid.js` を使う（Atlasはメニュー画面で窓を
  隠すため「spawn foot が可視」を検証できない）。`NEXUS_CONFIG` で上書きできる。
