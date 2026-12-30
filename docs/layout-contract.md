# レイアウト契約 (Layout Contract)

Misty の設定 JS が利用する **programmable layout の公開契約**。
対象は `__misty_on_layout` フック、`Misty.layout.*` ヘルパ、およびその入出力に
現れるフィールド。実装の正本は `src/layout.rs` / `src/js.rs` / `src/boot.js`、
既存の利用例は `examples/layout-example.js` と `docs/js-api.md` を参照。

> この文書は Core 1.0 の公開契約の一部。既存フィールドの削除・型変更・意味変更は
> メジャー互換破壊として扱う。追加フィールドは無視できる前提で受理する
> (未知の配置フィールドは無視、未知の入力フィールドはクライアント側で無視可能)。

## 1. 基本モデル

Misty は「レイアウトアルゴリズム」を Rust に固定せず、設定 JS が
`globalThis.__misty_on_layout(windows, output, outputs)` を定義していれば
その戻り値で窓を配置する。フックが無い・失敗した場合は Rust 内蔵グリッドへ
フォールバックする (failure isolation)。

配置の座標系は **出力 local の logical px**。

- `x` / `y`: 対象出力の左上を原点とする logical 座標。負値や出力外も指定可能。
- `w` / `h`: 窓の表示サイズ (logical px)。1 未満は不正としてスキップ。
- 物理pxへの変換・出力 transform の適用は compositor 側が行う。設定 JS は
  logical px だけを扱う。
- 出力の global 原点 (`OutputInfo.x/y`) は compositor が加算する。
- 窓の `window.margin` / フロート状態 / `minW` などの補正は §4 の順序で
  compositor が適用する。

## 2. 呼び出しタイミング

`__misty_on_layout` は次のような「再レイアウトが必要」なイベントの後、
メインループ内で 1 回呼ばれる (同一フレーム内の複数変更はまとめられる)。

- 起動時の出力・既存窓の初期配置
- 窓の生成・破棄・map/unmap・タイトル/状態変化・ワークスペース/最小化/フロート変更
- 出力の追加・削除・リサイズ・transform 変更、出力構成の切り替え
- 出力に紐づく layout / window 設定の変更、設定 JS のリロード
- `Misty.relayout()` (カメラ移動など JS 側の状態変化を反映する明示要求)
- layer-shell の排他ゾーン (`exclusive_zone`) 変更 (Waybar 等のバー起動・停止・
  リサイズ)。commit / ack_configure / destroy で usable area が変わると自動で
  再レイアウトされる
- window rule 適用、セッション復元、XWayland の状態変化

フックは毎フレーム呼ばれない。アニメーション中の補間は compositor の
`__misty_on_transition` / timeline が担当する。

## 3. 入力

### 3.1 `windows`

現在の窓の配列。**ID 昇順**で渡される。各要素は次のフィールドを持つ
(既存設定との互換のため、フィールドは追加のみ)。

| フィールド | 型 | 意味 |
|---|---|---|
| `id` | number | 窓 ID (`Misty.windows()` / `/api/windows` と同じ) |
| `x`, `y` | number | 現在の論理位置。JS 除外中の窓は除外前の位置 |
| `w`, `h` | number | 現在の表示サイズ (logical px) |
| `active` | boolean | 現在アクティブな窓か |
| `title` | string | タイトル |
| `appId` | string | xdg-shell の app_id / X11 の WM_CLASS |
| `x11` | boolean | XWayland の窓か |
| `maximized`, `fullscreen` | boolean | クライアント状態 |
| `output` | string | 現在所属する出力名。JS 除外中の窓は `""` |
| `minimized`, `alwaysOnTop` | boolean | WM フラグ |
| `workspace` | number \| null | WM ワークスペース (null は全ワークスペース) |
| `floating` | object \| null | ネイティブフロート矩形 (`{x,y,w,h}`) または null |
| `hidden` | boolean | JS 由来で除外中 (`hiddenBy:"js"`) の窓か |

- `hidden:true` の窓も入力に含まれる。再表示するには配置配列で `hidden:false`
  (または `hidden` 省略) の配置を返す。`remove` で再度除外することもできる。
- WM 由来で非表示の窓 (`minimized` / 別ワークスペース、`hiddenBy:"wm"`) は
  入力に含まれない。JS から復帰させる対象ではない。
- `floating:null` と `hidden:false` 等の省略可能値は JSON 上で省略される場合がある
  (`null` / 未定義を同等に扱う)。

### 3.2 `output`

フォーカス出力の `OutputInfo` (logical px)。ポインタ直下 > アクティブ窓の出力 >
先頭出力の順で選ばれる。`name`, `x`, `y`, `w`, `h`, `active`, `scale`,
`usableX`, `usableY`, `usableW`, `usableH`, `sceneId` を持ち、`outputs` の
1 要素と同じフィールド形状。`w`/`h` は出力全体のサイズで、排他ゾーン
(Waybar 等のバー) を避ける場合は `usableX/Y/W/H`
(出力 local 座標) を使う。例: `const x = output.usableX ?? 0;`。

### 3.3 `outputs`

全出力の配列。各要素は `OutputInfo`:

| フィールド | 型 | 意味 |
|---|---|---|
| `name` | string | 出力名 (例 `misty-headless-0`) |
| `x`, `y` | number | 出力の global logical 原点 |
| `w`, `h` | number | 出力の logical サイズ |
| `active` | boolean | 現在フォーカス出力か |
| `scale` | number | fractional scale (通常 1.0) |
| `usableX`, `usableY`, `usableW`, `usableH` | number | 排他ゾーンを除いた利用可能領域 (出力 local logical px) |
| `sceneId` | number \| null | 出力 scene の世代 ID。未生成時は null (通常は接続時に生成済み) |

出力名は再接続で再利用され得るが、`sceneId` は unplug/replug で変化する。
出力の同一性判定が必要な場合は `sceneId` を使う。

## 4. 戻り値

### 4.1 v1: 配置配列

```js
[{ id, x, y, w, h, hidden?, z?, output?, bufW?, bufH?, minW?, minH?, maxW?, maxH? }, ...]
```

### 4.2 v2: オブジェクト形式

```js
{
  placements: [ /* v1 と同じ配置オブジェクト */ ],
  remove: [ /* JS 由来で非表示にする窓 ID */ ]
}
```

`placements` の別名として `patch` / `updates` / `windows` も受理する
(いずれか 1 つ)。`placements` を省略した場合は空配列扱い。`remove` は
省略可能で、指定 ID を `hidden:true` と同じく JS 除外にする。

### 4.3 フォールバック

次のいずれかは **Rust 内蔵グリッド** にフォールバックする。

- `__misty_on_layout` が未定義
- `null` / `undefined`
- JSON として不正、または配置配列の要素の型が不正
- フックが例外を投げた場合 (エラーはログに記録)

フォールバック時はログに `layout: invalid JSON from JS, using grid` 等が出る。
例外時は設定 JS のエラーにも記録される。

### 4.4 配置フィールド

| フィールド | 必須 | 既定 | 契約 |
|---|---|---|---|
| `id` | 必須 | — | 対象窓 ID |
| `x`, `y` | 必須 | — | 出力 local logical 座標 |
| `w`, `h` | 必須 | — | 表示サイズ (logical px)。1 未満はその配置をスキップ |
| `hidden` | 任意 | `false` | `true` で Space から外して保持 (`hiddenBy:"js"`)。`false` で復帰 |
| `z` | 任意 | なし | 数値昇順に窓を raise (同値は配置順)。フォーカスは変えない。指定が 1 つも無ければ重ね順不変。最後に `alwaysOnTop` 窓が前面化される |
| `output` | 任意 | window rule の固定出力 → フォーカス出力 | 所属出力名。未知の名前は警告してフォーカス出力扱い |
| `bufW`, `bufH` | 任意 | 表示サイズ | 両方指定時のみ有効。クライアントへ configure する canvas サイズ (光学ズーム用)。表示は `w`/`h` にスケールされる。フロート窓では無視 |
| `minW`, `minH` | 任意 | 1 | タイル窓の表示サイズ下限 (logical px)。フロート窓には適用しない |
| `maxW`, `maxH` | 任意 | 無制限 | タイル窓の表示サイズ上限。`max < min` のときは min を優先 |
| `clip` | 任意 | なし | `{x,y,w,h}` 出力 local logical px。描画とポインタ hit-test を矩形へクリップする |
| `interactive` | 任意 | 現状維持 (既定 true) | `false` でポインタ hit-test・クリックフォーカス・アクティブ化の対象から除外する (表示専用プレビュー) |
| `park` | 任意 | 現在位置 | `hidden:true` と併用する `{x,y}` 出力 local logical px。unhide 時の開始位置として保存する |

補足:

- 配置配列に含まれない窓には触らない (非表示にもならない)。明示的な除外は
  `hidden:true` または `remove`。
- 未知の窓 ID は警告してスキップ。WM 管理で非表示の窓への配置は無視される。
- `output` の指定が無い場合、window rule で固定された出力があればそれを優先し、
  無ければフォーカス出力を使う。
- 窓の `window.margin` は配置適用時に `x += m`, `y += m`,
  `w = max(1, w - 2*m)`, `h = max(1, h - 2*m)` として反映される。
  フロート窓はこの margin とレイアウト配置を上書きし、ネイティブフロート矩形で
  配置される。
- `minW`/`minH`/`maxW`/`maxH` は margin 適用後のタイル表示サイズに clamp される。
- `bufW`/`bufH` はタイル表示サイズとは独立にクライアントへ configure される
  (光学ズーム時は表示だけを縮小し、クライアントのレイアウトを再流動させない)。
- `z` のソートは安定 (同値は返却順)。配置された窓はアニメーション
  (`open`/`move`/`zoom`) の対象になる。完了時は `window-transition-done`
  イベント (`{id,kind}`) が発火する。
- `clip` は出力ローカル座標をグローバル座標へ変換して保持され、描画・入力判定の両方に効く。
- `hidden:true` の窓は `park` を保存位置として保持し、次に表示配置されたときの
  トランジション開始位置に使う。
- 出力の移動・scale 変更時は `wp_fractional_scale_v1` の通知も更新される。

## 5. `Misty.layout.*` ヘルパ契約

`__misty_on_layout` の戻り値 (v1 配列) を作るための純関数群。
`_p` は各座標を丸め、`w`/`h` を最低 1 にする。

| 関数 | 既定値・挙動 |
|---|---|
| `Misty.layout.fullscreen(windows, output, opts?)` | 全窓を `margin` 内で出力全面に重ねる |
| `Misty.layout.rows(windows, output, opts?)` | 縦等分。`gap`/`margin` 既定 0 |
| `Misty.layout.columns(windows, output, opts?)` | 横等分。`gap`/`margin` 既定 0 |
| `Misty.layout.grid(windows, output, opts?)` | グリッド。`cols` 既定 `ceil(sqrt(n))`、`gap`/`margin` 既定 0 |
| `Misty.layout.masterStack(windows, output, opts?)` | 左マスター + 右縦積み。`ratio` 既定 0.6、0.1〜0.9 に clamp、`gap`/`margin` 既定 0 |
| `Misty.layout.cell(col, row, opts, output)` | `{x,y,w,h}`。`cols`/`rows` 既定 1、`gap`/`margin` 既定 0 |
| `Misty.layout.cells(opts, output)` | 全セルの配列 `[{col,row,x,y,w,h}]` |

- 入力 `windows` は通常の窓配列、`output` は `OutputInfo` または `{w,h}`。
  `output` に `usable` (nested `{x,y,w,h}`) または `usableX/Y/W/H` (flat) が
  あれば、各ヘルパは排他ゾーンを除いた利用可能領域を配置基準にする。
  `{w,h}` だけの場合は従来どおり `(0,0)` から出力全体を使う。
- 各ヘルパは `window.margin` 等の compositor 側設定を適用しない。
  compositor が §4.4 の順序で補正する。
- ヘルパはスナップショット参照。非同期処理や状態更新は行わない。

## 6. 代表例

```js
// v1: 全窓を利用可能領域 (排他ゾーン除外) 全面に。ヘルパは output の
// usable* を自動で使うため、Waybar 等のバーの上に重ならない。
globalThis.__misty_on_layout = (windows, output) =>
  Misty.layout.fullscreen(windows, output, { margin: 8 });

// v1: アクティブ以外を JS 除外し、z を指定
globalThis.__misty_on_layout = (windows, output) =>
  windows.map((w) => ({
    id: w.id, x: 0, y: 0, w: output.w, h: output.h,
    hidden: !w.active && windows.length > 2,
    z: w.active ? 1 : 0,
  }));

// v2: 制約付き配置 + 明示削除
globalThis.__misty_on_layout = (windows, output) => ({
  placements: windows.map((w) => ({
    id: w.id, x: 0, y: 0, w: output.w, h: output.h,
    minW: 320, minH: 200, maxW: 1600,
  })),
  remove: windows.filter((w) => w.minimized).map((w) => w.id),
});

// 光学ズーム: canvas は 1920x1080 を維持し表示だけ 240x135
globalThis.__misty_on_layout = (windows) =>
  windows.map((w) => ({
    id: w.id, x: 0, y: 0, w: 240, h: 135, bufW: 1920, bufH: 1080,
  }));
```

## 7. 回帰テストと変更手順

- unit: `src/layout.rs` の `layout_output_v1_and_v2` / `presets_tile_without_overlap`、
  `src/js.rs` のレイアウトヘルパ検証 (`js_layout_helpers`)。`src/outputs.rs` の
  usable 座標テスト。
- E2E: `tests/e2e.sh` の layout helpers / `__misty_on_layout` v1/v2 / `relayout` /
  per-output / optical zoom / hidden 復帰の各セクション。layer-shell の
  exclusive zone commit/destroy による usable 更新・再レイアウトと、focused
  `output` 引数の `usable*` 検証も含む。
- 契約を変える場合は、まず本ドキュメントを更新し、`src/js.rs` の
  `Placement` / `OutputInfo` と互換テスト、`docs/js-api.md` を同じコミットで更新する。
  既存フィールドの削除・意味変更はメジャー変更として扱う。
