# テンプレート (Templates)

Nexus Compositor は「Compositor は最小限」に保ち、見た目・操作・ワークフローを
**設定JS (テンプレート)** で表現します。`templates/<name>/config.js` がその単位で、
ログイン画面から選んだり、`--template` で切り替えたりできます。

## 構造

```
templates/
  atlas/            # 既定テンプレート (白黒ダッシュボード + ワークスペース)
    config.js
    README.md
    ui/             # 任意: `/ui/` で配信される資産 (ブラウザUI用)
  standard/         # 最小タイリング + 外部ランチャー
    config.js
    README.md
  _shared/          # 全テンプレート共有 (taskbar/launcher, nexus-bridge.js 等)
examples/           # 機能単位のサンプル (テンプレートではない)
```

- `config.js` がエントリ。V8 上で評価され、**挙動** (配置・キー・`Nexus.*`) を担当。
- `ui/index.html` があれば **UI本体 (見た目)** として読み込まれ、Blitz
  (本物のCSS) で描画されます。`ui/` 配下の画像/CSSは `/ui/...` で解決。
- `template.json` … 名前・説明などのメタ (`GET /api/templates` の `items`)。
- `README.md` は人間向けの説明 (任意)。

分担の目安: **見た目は `ui/index.html` + CSS**、**挙動は `config.js`**。
`Nexus.setOverlay(html)` を `config.js` から呼べばUIを上書き/差し替えできます。

## 選ぶ

```sh
nexus-compositor --template atlas         # CLI
NEXUS_TEMPLATE=standard nexus-compositor  # 環境変数
NEXUS_CONFIG=examples/grid.js nexus-compositor  # 任意ファイル (最優先)
```

NixOS (`programs.nexus`) では `templates = [ "atlas" "standard" ]` を設定すると、
テンプレートごとの `.desktop` が `services.displayManager.sessionPackages` に
追加され、**ログイン画面 (Ly/greetd 等) で選べます**。

利用可能な一覧は `GET /api/templates` で取得できます。

## 解決順

1. `$NEXUS_CONFIG` (ファイル。存在しなければフォールバックしない)
2. `$NEXUS_TEMPLATE` (既定 `atlas`)
3. `./nexus.js` (自分所有・group/other 書込不可のときのみ)
4. `~/.config/nexus/compositor.js`
5. `./templates/atlas/config.js` (開発時)
6. バイナリ内蔵の Atlas

テンプレート名は次の探索ルートから解決します (先勝ち):

1. `$NEXUS_TEMPLATE_DIR` (コロン区切りで複数可)
2. `./templates`
3. `$XDG_CONFIG_HOME/nexus/templates` (無ければ `~/.config/nexus/templates`)
4. `/usr/share/nexus/templates`
5. `/run/current-system/sw/share/nexus/templates` (NixOS)

## 雛形から作る

```sh
nexus-compositor --new-template my-theme
```

`templates/_template/` をコピーして `templates/my-theme/` を生成します
(`{{name}}` / `{{displayName}}` を展開)。`NEXUS_TEMPLATE_DIR` を設定していれば
そのディレクトリへ作成します。ただし `NEXUS_TEMPLATE_DIR` は
**既に存在するディレクトリ**のときだけ使われ、存在しない場合は
`./templates` にフォールバックします (親ディレクトリは自動生成されない)。
`NEXUS_TEMPLATE_DIR` に複数のディレクトリをコロン区切りで指定した場合も、
雛形生成は最初の1つだけを使います。

- `template.json` … `{ "name", "displayName", "description", "author", "version" }`。
  `GET /api/templates` の `items` に載り、NixOS module の表示名にも使えます。
  任意で `requires` を書けます (`--check-template` が互換性を検証):
  `{ "requires": { "api": 1, "minVersion": "0.1.0" } }`。
- `ui/index.html` … UI本体 (Blitzで描画される本物のHTML/CSS)。`ui/` 配下の
  画像/CSSは `<img src="/ui/x.png">` / `<link href="/ui/x.css">` で参照できます。

## JS を分割する (`//@nexus-import`)

`config.js` が大きくなったら、行頭ディレクティブで同ディレクトリの JS を
取り込めます (ビルド手順は不要。読み込み時に再帰展開されます)。

```js
// config.js
//@nexus-import "./lib/state.js"
//@nexus-import "./lib/tiling.js"
//@nexus-import "./lib/menu.js"
```

- パスはそのファイルからの相対。`lib/` などに分けて 1 ファイル 1 責務に。
- 循環参照は自動でスキップ、深さ上限は 16。見つからない参照は警告＋エラー記録。
- import先とメイン設定で同じスコープに同じ `const` / `let` / `class` を宣言すると、
  設定全体が `SyntaxError` になります。この実装は重複した識別子だけ 자동으로
  `var` 相当へ変換し、後続の初期化で上書きされるようにします。重複しない宣言は
  原来的 `const` / `let` / `class` のままです。
- 展開は**ファイル設定でのみ**有効です (バイナリ内蔵の既定 Atlas には効きません)。
- **ホットリロードは import 先も監視**します。メインの `config.js` を触らなくても
  `lib/*.js` を保存すれば再読み込みされます (変更検出は全依存ファイルの内容ハッシュ)。

## 検証する (`--check-template`)

Compositor を起動せずに、テンプレート/設定 JS を検証できます。

```sh
nexus-compositor --check-template atlas          # テンプレート名
nexus-compositor --check-template ./my/config.js # ファイルパス
```

- **構文エラー** (実行はせず `new Function` でコンパイル検証)
- **未知の API** (`Nexus.<name>` が既知のAPI一覧に無い)
- `template.json` の不備 (テンプレート名指定時)

問題があれば内容を出力し **終了コード 2** で終了します。CI やエディタの保存時
フックに使えます。設定が起動時に失敗した場合は、内蔵フォールバック overlay に
直近のエラーが赤字で表示されます (無言で消えない)。

さらに `cargo test` では次を常時検証します:

- **同梱テンプレート全件**の構文/未知API (`shipped_templates_pass_check`)。
- **共通JSヘルパ** (`Nexus.layout.*`, `Nexus.ui.*`) の動作
  (`js_layout_and_ui_helpers`)。deno CLI 不要で CI に乗ります。

## HTML/CSS をどこまで使えるか

内蔵オーバーレイは **Blitz (Stylo) による本物のHTML/CSS** で描画します
(`<style>`/class/CSS変数/`@media`/grid/絶対配置/グラデ/影/`@keyframes` 等)。
`<script>`実行・動画・WebGL は未対応で、それらが要る場合は **外部ブラウザ経路**
(`/ui/` + ブリッジAPI) を使います。対比と具体例は [`docs/html-css.md`](html-css.md)。

## 表現のヒント

- アニメーション: `Nexus.onFrame(cb)` (毎フレーム) と `Nexus.tween(from,to,ms,{...})`
  (時間ベース補間)。CSS の `transition`/`@keyframes` はBlitz側で再生される。
  `Nexus.setOverlay` による差替え自体は即時反映 (画面全体のクロスフェードはしない)。
- 見た目: 内蔵は **本物のCSS** (Blitz/Stylo)。`ui/index.html` に `<style>` や
  class で自由にデザインできます。
- 部品: `Nexus.ui` (col/row/text/button/panel/bar/menu/spacer/progress, theme)。
  ブラウザプレビューは [`templates/_shared/ui/demo.html`](../templates/_shared/ui/demo.html)。

## 作る (手動)

1. `templates/<name>/` を作り、`config.js` を置く。
2. `Nexus.*` API で配置 (`__nexus_on_layout`)・見た目 (`Nexus.configure`)・
   キーバインド (`Nexus.setKeybinds`)・HTML オーバーレイ (`Nexus.setOverlay`) を記述。
   API は [`docs/js-api.md`](../docs/js-api.md) を参照。
3. 見た目は `ui/index.html` (+ `ui/*.css`/画像) に置く。共有資産は
   `templates/_shared/` を参照 (`/ui/taskbar/taskbar.html` 等)。

### 注意

- 内蔵レンダラは **Blitz** (`src/ui/blitz.rs`)。本物のCSSが使えます。
  ただし `<script>` は実行せず、資産は `/ui/` 配下のみ (外部URLは拒否)。
- `/ui/` の資産はブラウザUI (`templates/_shared/taskbar` 等) 用です。
- 設定が例外で失敗しても Compositor はフォールバックし、動作を継続します。

## コミュニティへの配布

- テンプレートは 1 ディレクトリで完結します。配布はディレクトリを
  `~/.config/nexus/templates/<name>/` か、`NEXUS_TEMPLATE_DIR` の指す場所へ
  置くだけです。
- 追加のランタイム依存を持たせないでください (JS と `/ui/` の静的資産のみ)。
