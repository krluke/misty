# テンプレート (Templates)

Misty Compositor は「Compositor は最小限」に保ち、見た目・操作・ワークフローを
**設定JS (テンプレート)** で表現します。`templates/<name>/config.js` がその単位で、
ログイン画面から選んだり、`--template` で切り替えたりできます。

## 構造

UX テンプレートはコアへ同梱しません。ユーザーが他の Repository やローカルで用意した
テンプレートディレクトリを `MISTY_TEMPLATE_DIR` 等で読み込みます。コア repo に残るのは
雛形 (`_template`) と、探索・検証・`/ui/` 配信の機構だけです。単一の ecosystem
リポジトリを同梱・公開・前提にしません。

```
ユーザーが用意する外部テンプレート (例):
  my-templates/
    standard/         # 例: 最小タイリング + 外部ランチャー
      config.js
      README.md
    atlas/            # 例: ダッシュボード + ワークスペース
      config.js
      README.md
      ui/             # 任意: `/ui/` で配信される資産 (ブラウザUI用)
    _shared/          # 任意: テンプレート間の共有資産 (taskbar/launcher 等)

Compositor/ (コア)
  templates/_template/  # `--new-template` の雛形 (UX ではない)
  examples/             # 機能単位のサンプル (テンプレートではない)
```

コア repo の `examples/` は機能単位のサンプルで、テンプレート配布物ではありません。
`templates/_template` は雛形生成のためのスケルトンで、`/api/templates` の一覧には
出ません (`_` 始まりは除外)。

- `config.js` がエントリ。V8 上で評価され、**挙動** (配置・キー・`Misty.*`) を担当。
- `ui/index.html` があれば **UI本体 (見た目)** として読み込まれ、Blitz
  (本物のCSS) で描画されます。`ui/` 配下の画像/CSSは `/ui/...` で解決。
- `template.json` … 名前・説明などのメタ (`GET /api/templates` の `items`)。
- `README.md` は人間向けの説明 (任意)。

分担の目安: **見た目は `ui/index.html` + CSS**、**挙動は `config.js`**。
`Misty.setOverlay(html)` を `config.js` から呼べばUIを上書き/差し替えできます。

## 選ぶ

```sh
misty-compositor --template standard        # CLI
MISTY_TEMPLATE=atlas misty-compositor       # 環境変数
MISTY_CONFIG=examples/grid.js misty-compositor  # 任意ファイル (最優先)
```

外部テンプレートを使う場合は `MISTY_TEMPLATE_DIR` にその templates ディレクトリを指定します:

```sh
MISTY_TEMPLATE_DIR=~/my-templates misty-compositor --template atlas
```

NixOS (`programs.misty`) では `templateDir = ./templates;` と
`templates = [ "atlas" "standard" ];` を設定すると、テンプレートごとの `.desktop` が
`services.displayManager.sessionPackages` に追加され、
**ログイン画面 (Ly/greetd 等) で選べます** (既定の `templates` は空。コアは
UX テンプレートを同梱しないため)。

利用可能な一覧は `GET /api/templates` で取得できます。

## 解決順

1. `$MISTY_CONFIG` (ファイル。存在しなければフォールバックしない)
2. `$MISTY_TEMPLATE` (既定 `standard`)
3. `./misty.js` (自分所有・group/other 書込不可のときのみ)
4. `~/.config/misty/compositor.js`
5. `./templates/standard/config.js` (配布テンプレートを置いた場合の開発時フォールバック)

既定テンプレート名は `standard` ですが、コアにテンプレートは同梱しません。
バイナリへ `include_str!` もせず、実行時に探索ルートから読み込みます。
設定が見つからない場合は Rust フォールバック (グリッド配置と内蔵キーバインド) で起動し、
既定 overlay は設定エラーバナーだけを表示します。`MISTY_CONFIG` を明示して存在しない
場合も別テンプレートへはフォールバックしません。

テンプレート名は次の探索ルートから解決します (先勝ち):

1. `$MISTY_TEMPLATE_DIR` (コロン区切りで複数可)
2. `./templates`
3. `$XDG_CONFIG_HOME/misty/templates` (無ければ `~/.config/misty/templates`)
4. `/usr/share/misty/templates`
5. `/run/current-system/sw/share/misty/templates` (NixOS)

## 雛形から作る

```sh
misty-compositor --new-template my-theme
```

`templates/_template/` をコピーして `templates/my-theme/` を生成します
(`{{name}}` / `{{displayName}}` を展開)。`MISTY_TEMPLATE_DIR` を設定していれば
そのディレクトリへ作成します。ただし `MISTY_TEMPLATE_DIR` は
**既に存在するディレクトリ**のときだけ使われ、存在しない場合は
`./templates` にフォールバックします (親ディレクトリは自動生成されない)。
`MISTY_TEMPLATE_DIR` に複数のディレクトリをコロン区切りで指定した場合も、
雛形生成は最初の1つだけを使います。

- `template.json` … 名前・説明などのメタ (`GET /api/templates` の `items`)。
- `ui/index.html` … UI本体 (Blitzで描画される本物のHTML/CSS)。`ui/` 配下の
  画像/CSSは `<img src="/ui/x.png">` / `<link href="/ui/x.css">` で参照できます。

## テンプレート契約 (公開契約)

この節は外部テンプレートとコアの間の契約。

### 構成とエントリ

- テンプレートは 1 ディレクトリで完結する。必須は `config.js` のみ。
  `template.json`・`ui/index.html`・`ui/` 配下の静的資産は任意。
- 実行時に追加のバイナリ/ランタイム依存を持たせない (JS と `/ui/` の静的資産のみ)。
- `config.js` は V8 (deno_core) 上で評価され、`Misty.*` と `__misty_on_*` フックを
  定義する。起動時に `globalThis.Misty` が注入され、`src/boot.js` が API を提供する。
- `ui/index.html` は Blitz で描画され、`/ui/` 名前空間 (テンプレートの `ui/` と
  共有 `_shared/`) の静的資産だけを参照できる。外部 URL は拒否する。
- テンプレート名は空でなく、`.` 始まり・`/`・`\`・`..` を含まない。探索時は
  `_` / `.` 始まりのディレクトリを除外する。
- 探索順は `$MISTY_TEMPLATE_DIR` (コロン区切り複数可) > `./templates` >
  `$XDG_CONFIG_HOME/misty/templates` > `/usr/share/misty/templates` >
  `/run/current-system/sw/share/misty/templates`。同名は先勝ち。
- 所有権検査: 設定・テンプレート `config.js`・import 先は本人または root 所有で、
  group/other 書込不可のものだけを使う。CWD 相対 `./misty.js` は同じ検査を通過した
  場合のみ (または `MISTY_TRUST_CWD=1` 明示時) 読む。`MISTY_CONFIG` 明示時にファイルが
  無ければ別設定へフォールバックしない。テンプレート指定が無い/見つからない場合は
  Rust フォールバックで起動する。

### `template.json` の契約

```json
{
  "name": "my-theme",
  "displayName": "My Theme",
  "description": "...",
  "author": "...",
  "version": "0.1.0",
  "requires": { "api": 1, "minVersion": "0.1.0" }
}
```

| フィールド | 型 | 契約 |
|---|---|---|
| `name` | string | 必須 (`--check-template` で検証)。ディレクトリ名と一致させる |
| `displayName` | string | 任意。`/api/templates` / NixOS session の表示名に使われる |
| `description`, `author`, `version` | string | 任意のメタ情報。`version` はテンプレート自身の版 |
| `requires` | object | 任意。未知キーは無視 (前方互換) |
| `requires.api` | integer | 省略可。指定時は compositor の API メジャー `1` と一致必須 |
| `requires.minVersion` | string | 省略可。`X.Y.Z` 形式の semver。compositor の version がこれ以上であること |

`requires` の検証は `--check-template` で行う。`requires` が object でない、
`api != 1`、`minVersion` が semver でない/未来版、のいずれかはエラーになる。
`GET /api/templates` は `name` / `displayName` / `dir` などのメタを返す。

### `--check-template` の契約

- 構文エラー: 設定 JS を実行せず `new Function` でコンパイル検証する。
- 未知 API: `Misty.<name>` の参照が既知のメンバ一覧に無ければ `unknown API` を報告する。
- `template.json` 不備: `name` 欠落、`requires` の型/互換性不正を報告する。
- 問題があれば内容を出力して終了コード **2**。無ければ終了コード 0。
- テンプレート名 (`standard`) でも、`config.js` のパスでも指定できる。
  パス指定時は親ディレクトリの `template.json` も検証対象になる。

## JS を分割する (`//@misty-import`)

`config.js` が大きくなったら、行頭ディレクティブで同ディレクトリの JS を
取り込めます (ビルド手順は不要。読み込み時に再帰展開されます)。

```js
// config.js
//@misty-import "./lib/state.js"
//@misty-import "./lib/tiling.js"
//@misty-import "./lib/menu.js"
```

- パスはそのファイルからの相対。`lib/` などに分けて 1 ファイル 1 責務に。
- 循環参照は自動でスキップ、深さ上限は 16。見つからない参照は警告＋エラー記録。
- import先とメイン設定で同じスコープに同じ `const` / `let` / `class` を宣言した場合は、
  重複した識別子だけを `var` 相当へ緩めて後続の初期化で上書きできるようにします
  (`SyntaxError` で設定全体を失わない)。重複しない宣言は元の `const` / `let` /
  `class` のままです。
- import 先にもメイン設定と同じ所有権検査を適用します。信頼できないファイルは
  エラーとして拒否します。
- 展開は**ファイル設定でのみ**有効です。深さ上限は 16、循環参照はスキップ。
- **ホットリロードは import 先も監視**します。メインの `config.js` を触らなくても
  `lib/*.js` を保存すれば再読み込みされます (変更検出は全依存ファイルの内容ハッシュ)。

## 外部 UI との Template 制御チャネル

Template 固有の状態 (レイアウトモード、ギャップ、UI 設定など) を外部 WebDesk host / UI と
同期するための汎用 API があります。詳細は [`js-api.md`](js-api.md) と
[`bridge-api.md`](bridge-api.md) を参照してください。

```js
// config.js / lib/*.js
Misty.on("template-event", (e) => {
  if (e.name === "layout.set") {
    // e.payload を検証し、状態を更新して再レイアウト
    Misty.publishTemplateState({ layout: { mode: "columns", gap: 12 } });
    Misty.relayout();
  }
});
```

- 外部からは `POST /api/template/event` `{"name","payload"}` でイベントを送る
- Template は `Misty.publishTemplateState(state)` で最新状態を公開する
- 状態は `GET /api/template/state` と SSE `template-state` で観測できる
- 設定リロード時は状態をリセットして `template-reloaded` を通知する

WebDesk の `config.js` はウィンドウ配置の正本を保ち、Web UI は高レベルなイベントだけを送る
構成にします。`/api/emit` は experimental なテスト用 API なので、この経路には使いません。

## 検証する (`--check-template`)

Compositor を起動せずに、テンプレート/設定 JS を検証できます。

```sh
misty-compositor --check-template standard       # テンプレート名
misty-compositor --check-template ./my/config.js # ファイルパス
```

- **構文エラー** (実行はせず `new Function` でコンパイル検証)
- **未知の API** (`Misty.<name>` が既知のAPI一覧に無い)
- `template.json` の不備 (`name` 欠落、`requires.api` / `requires.minVersion` の契約違反)

問題があれば内容を出力し **終了コード 2** で終了します。CI やエディタの保存時
フックに使えます。設定が起動時に失敗した場合は、既定 overlay の `config error`
バナーに直近のエラーが表示されます (無言で消えない)。

さらに `cargo test` では次を常時検証します:

- 探索ルートの列挙と `--check-template` の機構
  (`lists_templates_from_search_roots` / `check_template_validates_a_fixture_config` /
  `check_template_validates_requires_contract`)。
- **共通JSヘルパ** (`Misty.layout.*`) の動作 (`js_layout_helpers`)。deno CLI 不要で
  CI に乗ります。`Misty.ui` はコア非同梱で、テンプレート配布物側の API です。

外部テンプレートの検証は、そのテンプレートの提供元で `--check-template` と
その独自 E2E を行います。コア Repository は特定のテンプレートを同梱・検証しません。

## HTML/CSS をどこまで使えるか

内蔵オーバーレイは **Blitz (Stylo) による本物のHTML/CSS** で描画します
(`<style>`/class/CSS変数/`@media`/grid/絶対配置/グラデ/影/`@keyframes` 等)。
`<script>`実行・動画・WebGL は未対応で、それらが要る場合は **外部ブラウザ経路**
(`/ui/` + ブリッジAPI) を使います。対比と具体例は [`docs/html-css.md`](html-css.md)。

## 表現のヒント

- アニメーション: `Misty.onFrame(cb)` (毎フレーム) と `Misty.tween(from,to,ms,{...})`
  (時間ベース補間)。CSS の `transition`/`@keyframes` はBlitz側で再生される。
  `Misty.setOverlay` による差替え自体は即時反映 (画面全体のクロスフェードはしない)。
- 見た目: 内蔵は **本物のCSS** (Blitz/Stylo)。`ui/index.html` に `<style>` や
  class で自由にデザインできます。
- 部品: `Misty.ui` を使う場合はユーザーが借用したテンプレート/ライブラリ側の
  アセットで、コアには同梱しません。

## 作る (手動)

1. `templates/<name>/` を作り、`config.js` を置く。
2. `Misty.*` API で配置 (`__misty_on_layout`)・見た目 (`Misty.configure`)・
   キーバインド (`Misty.setKeybinds`)・HTML オーバーレイ (`Misty.setOverlay`) を記述。
   API は [`docs/js-api.md`](../docs/js-api.md) を参照。
3. 見た目は `ui/index.html` (+ `ui/*.css`/画像) に置く。共有資産は
   ユーザーが用意した `_shared/` 等を参照する (`/ui/taskbar/taskbar.html` 等)。

### 注意

- 内蔵レンダラは **Blitz** (`src/ui/blitz.rs`)。本物のCSSが使えます。
  ただし `<script>` は実行せず、資産は `/ui/` 配下のみ (外部URLは拒否)。
- `/ui/` の資産はユーザー側のブラウザUI (taskbar / dashboard 等) 用です。
- 設定が例外で失敗しても Compositor は Rust フォールバックで動作を継続し、
  既定 overlay にエラーバナーを表示します。
- 通知 API・通知 UI・通知キューはコアから削除済みです。通知表示は将来、外部
  notifier と汎用の overlay / layer 能力で再構成します。

## コミュニティへの配布

- テンプレートは 1 ディレクトリで完結します。配布はディレクトリを
  `~/.config/misty/templates/<name>/` か、`MISTY_TEMPLATE_DIR` の指す場所へ
  置くだけです。
- 追加のランタイム依存を持たせないでください (JS と `/ui/` の静的資産のみ)。
