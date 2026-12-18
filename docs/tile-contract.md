# シーン / タイル内容契約 (Scene / Tile Content Contract)

Misty の内蔵 UI scene (overlay / layer / tile / 窓装飾) と、その中でも
**カスタムタイル** の公開契約。実装の正本は `src/tile.rs` / `src/layer.rs` /
`src/ui/scene.rs` / `src/ui/blitz.rs`、JS API の詳細は
[js-api.md](js-api.md)、HTML/CSS の対応範囲は [html-css.md](html-css.md) を参照。

> この文書は Core 1.0 の公開契約の一部。scene の HTML/CSS は Blitz の対応範囲に
> 依存するが、配置・source policy・入力順・focus/IME・DOM イベント・テーマ変数の
> 意味は Misty の契約として固定する。

## 1. scene の種類と共通原則

| scene | 定義元 | 領域 (logical px) | 用途 |
|---|---|---|---|
| overlay | `Misty.setOverlay` / `setOverlayFor` | 出力全体 (transform 前 mode 物理サイズ基準) | 画面全体の任意 UI |
| layer | `Misty.setLayer` / `setLayerFor` | 出力端に固定した帯。`size` は logical px、上限 512 | バー/パネル/ドック |
| tile | `Misty.setTile` / `setTileFor` | 出力 local の任意矩形 `rect` (logical px) | キャンバス上のタイル内容/ウィジェット |
| decoration | `__misty_on_decoration(win)` | 窓 + `inset*2` (logical px、inset 0〜256) | 窓枠/操作ボタン |

共通原則:

- **出力ごとに独立した document / hover / focus / scroll / text input state** を持つ。
  keyboard と IME の配送先は registry 全体で常に 1 つ。
- **描画順 (奥 → 手前)**: `background → tile → decoration → window → layer → overlay → cursor`。
- **入力順 (前面優先)**: `overlay → layer (高z順) → tile (高z順) → decoration (前面窓順)`。
  `input:false` の layer/tile/装飾は pointer を奪わない。
- **source policy は出力 detach で消えない**。出力を抜いても global / per-output
  定義は保持され、同じ出力名の replug で再適用される。scene / DOM / texture は
  破棄され、replug 後は新しい `sceneId` になる。
- **設定 reload 時**は source policy がリセットされ、新設定の再適用に任せる
  (`ResetAppliedState`)。
- **失敗隔離**: HTML の parse / 解決 / 描画が失敗しても compositor は落ちない。
  scene が無効なら描画をスキップし、エラーはログ/設定エラーに記録される。
- HTML 内の `<script>` は実行しない。動的挙動は設定 JS の `Misty.*` と
  `Misty.dom.*` で行う。外部 URL のアセット読み込みは拒否し、`/ui/` 名前空間
  (テンプレートの `ui/` と共有 `_shared/`) のみ許可する。
- テーマ CSS custom property (`--misty-accent` / `--misty-text` 等と
  `--misty-high-contrast`)、画像/SVG アセット、`data-misty` 要素イベントは
  全 scene 共通。テーマ CSS の変更・viewport 変更で document が再構築されるが、
  **同じ `id` / `data-misty` / `name` を持つ要素が残っていれば focus・text 入力値・
  selection・IME 対象を復元する**。identity が消えた場合は focus を解除する。

## 2. カスタムタイル API

```js
await Misty.setTile(id, spec);              // 全出力共通。spec=null/undefined で削除
await Misty.setTileFor(output, id, spec);   // 出力専用。null で専用定義を削除し global へ戻る
```

- 戻り値は `Promise<boolean>`。要求受理を示し、適用は次のフレーム。
- `id` は前後空白を除いて空不可、最大 64 文字。空/長すぎる ID、不正な spec は
  警告して無視される (既存定義は維持)。
- 出力専用定義は同じ `id` の global 定義を上書きする。専用定義が無い `id` は
  global 定義へフォールバックし、専用定義を削除すると global が再び有効になる。
- source policy のマップ (global / per-output 各々) は最大 16 件。上限超過時は
  警告して追加を拒否する。
- 有効な定義は `z` 昇順、同 `z` は `id` 辞書順で描画・入力判定される。
- `html` が空/空白のみの定義は `enabled=false` として描画されない
  (scene の生成対象から外れる)。

### spec フィールド

| フィールド | 型 | 既定 | 契約 |
|---|---|---|---|
| `html` | string | `""` | scene の HTML/CSS。空/空白のみなら描画しない |
| `rect` | object | **必須** | `{x,y,w,h}`。省略または object 以外は不正。各値は数値、既定 0、丸めあり |
| `rect.x`, `rect.y` | number | 0 | 出力 local logical px (負値可) |
| `rect.w`, `rect.h` | number | 0 | logical px。丸め後 0 以下なら描画しない。上限 16384 に clamp |
| `input` | boolean | `false` | `true` のときだけ pointer 入力の hit 対象になる |
| `z` | number | `0` | タイル同士の前後 (昇順で大きいほど前面)。i32 に丸め |

補足:

- 矩形の物理px変換は `logical * scale` を丸めて行う。scale 1.5 なら 100 logical px =
  150 物理px。
- 出力外へ大きく外れたタイルは texture 生成を避けるため culling される
  (出力矩形から 1 画面分以上離れた位置)。
- タイル scene の viewport は **rect の物理サイズ**。document 内の `%` や
  `position:absolute` は rect 全体を基準にする。

## 3. layer / overlay / decoration の補足契約

- layer の `anchor` は `top` / `bottom` / `left` / `right` (大文字小文字無視)、
  `size` は logical px で 1〜512 に clamp。`input` 既定 `true`、`z` 既定 0。
  layer 描画領域は transform 前の source 座標で、出力端から `size * scale` px の帯。
  複数 layer は `z` 昇順・同 `z` は id 順。入力は高 `z` 優先。
- overlay は出力全体。`Misty.setOverlay(html)` は global、`setOverlayFor(output, html)`
  は出力専用上書き (空文字で解除)。overlay の `input` 概念はなく描画面全体が対象。
- decoration は `__misty_on_decoration(win)` が `{html, inset, input}` を返した
  ときだけ生成。`html` 空なら装飾なし。`inset` は 0〜256 logical px に clamp、
  `input` 既定 `false`。装飾 scene は窓より背面で、**client 所有領域 (窓本体) は
  pointer 対象から除外**し、inset の枠部分だけが interactive。
- 入力対象は `data-misty` 属性を持つ要素 (祖先に `data-misty` があれば子要素の
  hit もその祖先に解決される)。`disabled` 属性付き要素は focus/活性化されない。

## 4. DOM / イベント / 入力契約

`Misty.dom.*` (`setStyle` / `setText` / `setHtml` / `setAttribute` /
`removeAttribute` / `addClass` / `removeClass` / `toggleClass` / `focus` /
`scrollBy`、必要なら `request` で layer / tile / decoration を対象指定) で、
対象 scene の document を直接更新できる。対象 scene 指定が無い場合は overlay。

- `data-misty` 要素の `click` / `enter` / `leave` / `focus` / `blur` は
  `__misty_on_element(ev)` に配送される。`ev` は
  `{kind, tag, id, x, y, output, sceneId}` (座標は scene の CSS px、出力と
  scene ID が付与される)。`handled:true` を返すとクリック等を消費する。
- キーボード: Tab / Shift+Tab で focus 巡回、focus 中の非テキスト
  `data-misty` コントロールは Enter / Space で `click` を発火する。
  `disabled` と修飾キー付き Space は活性化しない。
- テキスト入力: `<input data-misty>` / `<textarea>` は click または
  `Misty.dom.focus()` で focus し、直接入力と外部 IME (text-input-v3 /
  input-method-v2) の両方を受け付ける。focused input の削除・`disabled` 追加は
  focus/IME を解除し、composition を破棄する。

## 5. テーマ・アセット・観測

- scene document 先頭にテーマ CSS が注入される。主な変数は
  `--misty-accent`, `--misty-text`, `--misty-muted`, `--misty-background`,
  `--misty-panel`, `--misty-panel-alt`, `--misty-border`, `--misty-radius`,
  `--misty-font`, `--misty-text-scale`, `--misty-scheme`,
  `--misty-font-<name>`, `--misty-high-contrast`。全テーマ変数の一覧は
  [js-api.md](js-api.md) / [html-css.md](html-css.md) を参照。
- 画像は `<img src="/ui/...">` / CSS `background-image` 等で参照する。
  `LocalNet` が `/ui/` 名前空間のみ解決し、外部 URL は拒否する。画像は
  1 ファイル 8MiB、キャッシュ全体 32MiB / 128 エントリ、16Mpx の上限を持つ。
  壊れた画像でも scene は落ちない。
- 観測 API: `/api/state` の `uiScenes[]` (`output`, `sceneId`, `layer`,
  `decoration`, `tile`, `focused`, `hovered`, `wantsKeyboard`, `hasDocument`,
  `animating`, `viewport`, `focusedTextLen`, `focusedSemantics`, `images`)、
  `tileSources` / `layerSources` / `overlaySources`、`decorations[]`、
  `assetCache`。`/api/tiles` は有効タイル定義一覧を返す。
- snapshot は `GET /api/accessibility` で AccessKit semantics tree を read-only
  公開する (`{scenes:[{output,sceneId,layer,decoration,tile,focused,tree}]}`)。

## 6. 回帰テストと変更手順

- unit: `src/tile.rs` / `src/layer.rs` (source policy / 上限 / 変換)、
  `src/ui/blitz.rs` (DOM/イベント/focus/IME/テーマ再構築)、
  `src/ui/scene.rs` (scene registry / focus / source policy / multi-output)、
  `src/pixel_tests.rs` (pixel golden / 高コントラスト)。
- E2E: `tests/e2e.sh` の `custom tile scenes` / `UiScene` / `layer` / 窓装飾 /
  DOM / IME / accessibility / asset セクション。実機は `scripts/device-verify/`。
- 契約変更時は本ドキュメント、`docs/js-api.md`、`docs/html-css.md` の該当記述と
  回帰テストを同じコミットで更新する。既存フィールドの削除・意味変更は
  メジャー変更として扱う。
