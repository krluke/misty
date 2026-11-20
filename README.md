# Nexus Compositor (仮称)

Web-Driven, Visual-Art Wayland Compositor powered by Rust & Web Technologies

デスクトップ全体を一つのインタラクティブなキャンバスとして、HTML/CSS/JSで
操作感やデザイン自体をプログラミングできるWaylandコンポジタ。
JS単一言語で配置・アニメ・装飾・UIを即時リロードし、失敗時は内蔵フォールバックで安全に動く。

## ドキュメント

- [テンプレート](docs/templates.md) — 作品単位の作り方・選び方・探索順
- [HTML/CSS の使い方](docs/html-css.md) — 内蔵(Blitz: 本物CSS) と 外部ブラウザ(フルHTML/CSS/JS)
- [Atlas (既定テンプレート)](templates/atlas/README.md) — 白黒ダッシュボード/ワークスペース/タイルの操作
- [Standard (最小テンプレート)](templates/standard/README.md)
- [JS API リファレンス](docs/js-api.md)
- [Atlas タイルウィンドウ設計](docs/atlas-tile-window.md)

## 起動方法

```bash
# 開発環境 (Rust / Wayland / Mesa / weston・foot・alacritty・swaybg等)
nix develop

# 起動 (親Wayland上に実画面大で開く。ソケット: wayland-nexus-0)
# 既定テンプレートは Atlas (templates/atlas/README.md)。設定が無くても内蔵。
cargo run

# テンプレート/サンプルの指定
NEXUS_TEMPLATE=standard cargo run            # 最小タイリング + 外部ランチャー
nexus-compositor --template atlas            # CLI でも指定可
NEXUS_CONFIG=examples/grid.js cargo run      # 単発の機能サンプル

# 別ターミナルでクライアントを出す
WAYLAND_DISPLAY=wayland-nexus-0 foot
WAYLAND_DISPLAY=wayland-nexus-0 swaybg -c 202830   # layer-shell背景
```

ネスト実行時は親コンポジタがSuper系を横取りするため、Nexusウィンドウに
フォーカスを当てて **Ctrl+Alt+?** を使う。実機直起動 (Phase 5) ではSuper系が使える。

### 環境変数

| 変数 | 用途 |
|---|---|
| `NEXUS_CONFIG` | JS設定ファイルのパス (既定の解決順より優先) |
| `NEXUS_TEMPLATE` | 使用テンプレート名 (既定 `atlas`)。`--template` でも指定可 |
| `NEXUS_TEMPLATE_DIR` | テンプレート探索ディレクトリ (コロン区切りで複数可) |
| `NEXUS_CONFIG_WATCH` | `1` で設定ファイルを自動リロード (既定 `1`) |
| `NEXUS_SOCKET` | Waylandソケット名 (既定 `wayland-nexus-0`。e2eの並列実行用) |
| `NEXUS_BRIDGE_PORT` | HTTPブリッジのポート (既定3939) |
| `NEXUS_BRIDGE_SOCK` | HTTPブリッジのunix socket (既定 `$XDG_RUNTIME_DIR/nexus-bridge.sock`) |
| `NEXUS_BRIDGE_TOKEN` | 設定時は **全 `/api/*` と `/events`** に `X-Nexus-Token` / `Authorization: Bearer` 必須 (未設定なら自動生成) |
| `NEXUS_BRIDGE_INSECURE` | `1` で認証を無効化 (テスト専用) |
| `NEXUS_NO_FULLSCREEN` | `1` で起動時フルスクリーン要求を無効化 |
| `NEXUS_NO_XWAYLAND` | `1` でXWayland起動を無効化 (既定は `Xwayland` がPATHにあれば有効) |
| `NEXUS_SCALE` | 出力のフラクショナルスケール (既定 `1.0`、0.5〜4.0)。入力座標も自動変換 |
| `NEXUS_OUTPUT` | DRM: 使用する出力 (カンマ区切りの名前/コネクタid/接続順index)。未設定で全出力 |
| `NEXUS_REFRESH` | winit: 出力リフレッシュレートHz (既定 `60`)。DRM: 優先するモードのHz |
| `NEXUS_BACKEND` | `winit` / `drm` / `headless` / `auto` (既定 `auto`)。`auto`は親ディスプレイ無し+`/dev/dri/card*`と`/dev/dri/renderD*`の両方があればDRM |
| `NEXUS_HEADLESS_SIZE` | `headless`: 仮想出力サイズ `WxH` (既定 `1280x800`)。描画は行わない |
| `NEXUS_HEADLESS_OUTPUTS` | `headless`: 仮想出力の個数 (既定1、最大8)。マルチ出力検証用 |
| `NEXUS_DRM_DEVICE` | DRMバックエンドで使う `/dev/dri/cardN` を明示 (既定: udevのprimary GPU) |
| `NEXUS_SEAT` | DRM: seat名 (既定 `seat0`)。`NEXUS_DRM_NO_SEAT=1` 時の直接openでも seat garture に使う |
| `NEXUS_DRM_NO_SEAT` | `1` で seat 無しでも `/dev/dri/*` を直接 open する (SSH起動用。VT切替/pause通知は使えない) |
| `NEXUS_DPMS_TIMEOUT` | DRM: 無操作で画面を消すまでの秒数 (既定 `300`、`0`で無効)。入力で復帰 |
| `NEXUS_XKB_LAYOUT` / `_VARIANT` / `_OPTIONS` / `_MODEL` / `_RULES` | 起動時のXKB設定。未設定は `XKB_DEFAULT_*` に委ねる |
| `NEXUS_KEY_REPEAT_DELAY` / `_RATE` | キーリピートの開始ms (既定200) と周波数Hz (既定25) |
| `NEXUS_ALLOW_EVAL` | `1` で `/api/eval` を許可 (既定は無効。任意JS実行のため本番では有効化しない) |
| `NEXUS_INSPECT` | `1` でテンプレート開発用インスペクタ HUD を表示 (窓/marks/エラー等) |
| `NEXUS_REDUCE_MOTION` | `1` で `Nexus.reducedMotion()` が true (テンプレートがアニメを抑制) |
| `NEXUS_IME_CLIENTS` | 外部IMEとして許可する実行ファイル名 (カンマ区切り。既定 `fcitx5,fcitx,ibus-daemon,ibus`)。空でIME無効 |
| `NEXUS_DATA_CONTROL_CLIENTS` | data-control (クリップボード非フォーカス読取) を許可する実行ファイル名 (カンマ区切り)。**未設定なら誰も使えない** (fail-closed) |
| `NEXUS_SESSION_LOCK_CLIENTS` | session-lock を許可する実行ファイル名 (カンマ区切り)。**未設定なら誰も使えない** (fail-closed) |
| `NEXUS_TRUST_CWD` | `1` で作業ディレクトリ相対の設定 (`./nexus.js` 等) を無条件に読込 (既定は自分所有or root所有かつgroup/other書込不可なら読込、他は無視) |
| `NEXUS_JS_TEST` | `1` でJS→foot起動の非同期往復テスト |
| `NEXUS_SESSION_RESTORE` | `1` でセッション復元を有効化 (起動argv/フラグを自動保存、次回起動時に再実行) |
| `NEXUS_SESSION_FILE` | セッションJSONの保存先 (既定 `$XDG_STATE_HOME/nexus/session.json`) |
| `NEXUS_UI_TEST` / `NEXUS_UI_TEST_HTML` | 内蔵HTMLレンダラのPNG出力テスト |
| `RUST_LOG` | ログレベル (例: `RUST_LOG=warn cargo run`) |
| `XCURSOR_THEME` / `XCURSOR_SIZE` | 名前付きカーソルのテーマ・サイズ |

Atlas固有 (`NEXUS_TILES_ONLY` / `NEXUS_TILE_TERM` / `NEXUS_SUPER`) は
[Atlas README](templates/atlas/README.md) を参照。

### 設定ファイルの解決順

`$NEXUS_CONFIG` > `$NEXUS_TEMPLATE`(既定 `atlas`) > `./nexus.js` >
`~/.config/nexus/compositor.js` > `./templates/atlas/config.js` > 内蔵 Atlas。
テンプレートは `templates/<name>/config.js` を探索する (詳細は
[`docs/templates.md`](docs/templates.md))。
`NEXUS_CONFIG` を明示した場合は他へフォールバックしない (存在しなければ警告して
**内蔵 Atlas** で起動する。自動リロードはファイルが一時的に消失しても
前回の設定を維持し、内蔵 Atlas へ戻さない)。
`Super/Ctrl+Alt+R` で再読み込み (購読と `__nexus_on_layout` はリセットされる)。

### 設定ファイルの信頼チェック

読み込んで実行するJS (テンプレート設定・`./nexus.js`・
`~/.config/nexus/compositor.js`・`//@nexus-import` で読み込むJS) は、
**所有者が本人か root** かつ **group/other が書き込めない** 場合だけ
読み込む。他ユーザーが改変できるファイルは実行しない。
`NEXUS_TRUST_CWD=1` を付けると CWD 相対のファイル (と import) は
無条件に読み込む。

## キーバインド (内蔵既定)

| キー | 動作 |
|---|---|
| Super+T / Ctrl+Alt+T | footを起動 |
| Super+Enter / Ctrl+Alt+Enter | alacrittyを起動 |
| Super+Q / Ctrl+Alt+Q | 操作中ウィンドウを閉じる |
| Super+J/K / Ctrl+Alt+J/K | フォーカスを次 / 前へ巡回 |
| Super+R / Ctrl+Alt+R | JS設定ファイルを再読み込み |
| Super+Esc / Ctrl+Alt+Esc | コンポジタ終了 (単押しEscはクライアントへ転送) |

`Nexus.setKeybinds([...])` で宣言表を定義すると優先される (空配列で既定に戻る)。
アクションは `spawn:<cmd>` / `close` / `focus-next` / `focus-prev` / `reload` /
`quit` / `emit:<name>`。XKBコードは押下時の `hotkey candidate: code=N` ログで実測できる。

> Atlas は独自のキーバインド表で置き換える。詳細は
> [Atlas README](templates/atlas/README.md#キーバインド) を参照。
> DRMバックエンドでは `Ctrl+Alt+F1..F12` でVT切替できる。

## JS設定の要点

```js
// レイアウト: 配列 (v1) または {placements, remove} (v2) を返す
globalThis.__nexus_on_layout = (windows, output) => ({
  placements: windows.map((w) => ({
    id: w.id, x: 0, y: 0, w: output.w, h: output.h,
    minW: 320, minH: 200, // v2: タイル窓の表示サイズ制約
  })),
  remove: [],
});

// 窓ごとの見た目
globalThis.__nexus_on_style = (win) => ({ effects: { radius: 10 }, window: {} });

Nexus.setInputPolicy({ clickToFocus: true, raiseOnClick: true, dragMods: ["ctrl","alt"] });
Nexus.on("window-opened", (e) => console.log(e.id));

// 宣言的ウィンドウルール (条件は appId/title/cmd の部分一致。後勝ち)
Nexus.setWindowRules([
  { appId: "pavucontrol", floating: true, alwaysOnTop: true },
  { title: "Picture-in-Picture", floating: { x: 40, y: 40, w: 480, h: 270 } },
]);
```

- 同期スナップショット: `Nexus.windows()` / `Nexus.output()` / `Nexus.outputs()`
- Promise操作: `spawn`/`focus`/`closeActive`/`configure`/`setKeybinds`/`setOverlay`/
  `relayout`/`setMarks`/`sleep`/`setInterval`/`apps.launch` ほか
- イベント: `window-opened`/`window-updated`/`window-closed`/`key`/`mark`/`window-drag-drop`
- 生入力: `Nexus.setInputCapture({pointer,keyboard,axis,grabPointer,grabKeyboard})`
  ＋ `__nexus_on_input(ev)` (`{handled:true}` で消費 / `{pass:true}` で通常処理)、
  `Nexus.hitTest(x,y)`
- `capabilities()`: 下記「実装状態」の機能一覧を返す
- 詳細は [`docs/js-api.md`](docs/js-api.md)

### 描画機能の設定 (`Nexus.configure`)

省略時は現状維持、未知キーは無視 (将来互換)。

```js
Nexus.configure({ cursor: false });
Nexus.configure({ animations: { duration: 220, easing: "cubic-out" } });
Nexus.configure({ effects: { shadows: true, borderWidth: 3, borderColor: "#ff5555" } });
Nexus.configure({ layout: { gap: 12, margin: 16, preset: "master" } });
Nexus.configure({ grid: { show: true, step: 240, color: "#ffffff", alpha: 0.08 } });
Nexus.configure({ window: { titlebar: true, margin: 8 } });
```

| キー | 説明 |
|---|---|
| `cursor` | クライアントカーソル面を描画 |
| `overlay` | 内蔵HTMLオーバーレイを描画 |
| `animations.*` | スライド+フェード、拡大縮小 `zoom`、カメラ移動品質 `marks: low/medium/high` |
| `effects.*` | シャドウ、ディム、角丸 `radius`、選択縁 |
| `layout.*` | 内蔵レイアウトの `gap`/`margin`/`preset` (`grid`/`columns`/`rows`/`master`) |
| `window.*` | 窓余白 `margin`、名前欄 `titlebar` |
| `grid.*` | 方眼グリッド `show/step/color/alpha` |

### 画面注釈 (`Nexus.setMarks`)

```js
await Nexus.setMarks([{ x: 100, y: 200, w: 300, h: 200, border: "#00cc66", name: "ws:0" }]);
```

`border`付きは縁、`fill`付きは全窓背後の塗り、`radius`付きは角丸。
`name`付きはクリックで `mark` イベントを配送 (上限64件)。

## 最小構成 (`templates/standard/config.js`)

任意の最小構成 (`NEXUS_TEMPLATE=standard`)。**Compositorは最小限**で、
ランチャー等は外部クライアントに委譲する (バーは搭載しない)。開いた窓は正方形に
近い格子へ自動タイル配置される。既定は Atlas (`atlas.js`)。

| キー (実機Super) | 動作 |
|---|---|
| Super+Enter | 端末 (foot) を起動 |
| Super+D | ランチャー (wofi `--show drun`) を起動 |
| Super+Q | アクティブ窓を閉じる |
| Super+H/J/K/L | フォーカス移動 |
| Super+R | 設定リロード |
| Super+Shift+Q | 終了 |

- ネスト実行時は親コンポジタがSuperを横取りするため、`standard.js` の `mods` を
  `["ctrl","alt"]` に置き換えて試す。
- ランチャーの見た目・キー操作は wofi 側の設定 (`~/.config/wofi/`) で完結し、
  Compositorの設定とは独立。
- `~/.config/nexus/compositor.js` に置けば、任意のディレクトリからでも既定になる。

## テンプレート (`templates/`) と機能サンプル (`examples/`)

`templates/<name>/config.js` がログイン時に選べる「作品」の単位。

- `templates/atlas/`: 既定テンプレート (ゲームメニュー風ワークスペース)。`README.md` 同梱
- `templates/standard/`: 最小タイリング + 外部ランチャー
- `templates/_shared/`: 全テンプレート共有のブラウザUI資産 (`taskbar`/`launcher`、
  `nexus-bridge.js`、`mock-nexus.js`)
- `examples/`: 機能単位のサンプル (`grid`/`stack`/`cascade`/`effects-example`/
  `style-input-example`/`input-example`/`keybinds-example`/`transition-example`)

選び方:

```sh
nexus-compositor --template atlas      # または NEXUS_TEMPLATE=standard
NEXUS_CONFIG=examples/grid.js cargo run  # 単発のサンプルを試す
```

`GET /api/templates` で利用可能な一覧を取得できる。NixOS では
`programs.nexus.templates` に列挙すると、ログイン画面 (Ly/greetd) に
テンプレートごとのセッションが並ぶ。詳細は [`docs/templates.md`](docs/templates.md)。

ブラウザプレビュー: `firefox templates/_shared/taskbar/taskbar.html`
(`mock-nexus.js` が `Nexus` APIを模倣、`nexus-bridge.js` は実機ブリッジ接続)。

## 開発者向け機能 (テンプレート制作)

テンプレート作者のための足場・部品・表現手段。詳細は
[`docs/templates.md`](docs/templates.md) と [`docs/js-api.md`](docs/js-api.md)。

### アニメーション (フレーム)

- `Nexus.onFrame(cb)` … 毎フレーム `cb(now)`。購読中は連続描画。解除関数を返す。
- `Nexus.ease(name|fn)` … `linear`/`easeInOut`/`cubicOut`/`sineInOut`/`backOut` 等。
- `Nexus.tween(from,to,ms,{easing,onUpdate,onComplete})` … 時間ベース補間 (Promise)。

```js
Nexus.tween(0, 1, 300, { easing: "cubicOut", onUpdate: v => Nexus.setOverlay(card(v)) });
```

### 内蔵UIエンジン (Blitz)

内蔵オーバーレイは **Blitz** (`src/ui/blitz.rs`) に置き換えました
(html5ever→Stylo(CSS)→Taffy(layout)→Parley(text)→vello_cpu(CPU描画))。

- `Nexus.setOverlay(html)` と テンプレートの `templates/<name>/ui/index.html` を
  **本物のHTML/CSS** で描画 (`<style>`/class/CSS変数/`@media`/grid/絶対配置/
  グラデ/影/`@keyframes` 等)。
- 資産は `/ui/` とテンプレートの `ui/` 配下のみ (`<img>`/`<link>`。外部URLは拒否)。
- `<script>` は実行しない。挙動は `config.js` (deno) の `Nexus.*` で。
  DOM操作は `Nexus.dom.setStyle/setText/setHtml`、要素クリックは
  `data-nexus` + `__nexus_on_element`。ホバー/フォーカス/スクロール/テキスト入力
  (Tier 1) と外部IME (Tier 2) に対応。動画/WebGL は外部ブラウザ or 将来のWPE。
- 旧 `src/webui.rs` (独自サブセット) は削除。失敗時はオーバーレイをスキップし
  Compositorは継続 (Blitzはbetaのためpanic隔離あり)。

### 部品集 `Nexus.ui`

`Nexus.ui` (`templates/_shared/ui/ui.js`、boot.jsに同梱) が
`col/row/text/button/panel/bar/menu/spacer/progress/theme/style` を提供。
単一実装をブラウザプレビュー (`templates/_shared/ui/demo.html`) と共有。

```js
const { col, row, text, button } = Nexus.ui;
Nexus.setOverlay(col([ text("Hi"), row([ button("OK") ]) ]));
```

### テンプレートの雛形

```sh
nexus-compositor --new-template my-theme   # templates/my-theme/ を生成
```

`template.json` (name/displayName/description/author/version) を持ち、
`GET /api/templates` の `items` に載る。

## 表現力の拡張計画 (Web UI / Canvas / アニメーション)

> 状態: **一部実装済み**。内蔵はBlitzへ移行済み (本物CSS/画像/transform/transition/アニメ)。以下は残りの計画。

### 目的

- メニュー・バー・装飾・背景・カスタムタイルを、設定JSから**HTML/CSS/Canvas**で
  自由に表現する。
- 動的なアニメーションと、静かで落ち着いたデザインの両方を同じ基盤で実現する。
- Rustを再ビルドせず、ユーザー（開発者）が設定とJSだけで拡張できるようにする。
- 「コンポジタは最小・UIはJS」という既存方針を維持する。

### 設計方針

1. **二層の描画API**
   - 宣言的: HTMLサブセット + CSS (レイアウト・装飾・画像・グラデーション)
   - 命令的: Canvas 2D (図形・パス・テキスト・画像合成・毎フレーム描画)
2. **3つのアンカー**
   - `overlay`: 画面全体 (既存 `Nexus.setOverlay`)
   - `layer`: 出力ごとのバー/パネル (新規)
   - `window`/`tile`: 窓・タイルに追従する装飾・背景・カスタムタイル (新規)
3. **静的UIは再描画しない、動的UIはフレーム駆動**
   - 内容ハッシュ + dirty矩形。アニメ中だけ `Nexus.on("frame")` で更新する。
4. **安全側のデフォルト**
   - 外部URL・ネットワーク読込は既定で禁止 (明示許可制)。
   - HTML深さ・画像サイズ・Canvasサイズ・1フレームの描画命令数に上限。
   - 解析/描画失敗時はそのレイヤだけスキップし、コンポジタは落とさない。
5. **段階的進化**
   - CPU (Blitz/vello_cpu) → GPU (anyrender_vello) → フルWeb (WPE/WebKitGTK, 任意feature)。
   - フルWebエンジンは既定にせず、feature か外部クライアントを推奨。

### 現状のベースライン (2026-10)

| 項目 | 現状 (Blitz移行後) |
|---|---|
| オーバーレイHTML | `Nexus.setOverlay(html)` / `templates/<name>/ui/index.html`。ほぼフルHTML |
| CSS | **本物のCSS (Stylo)**: `<style>`/class/CSS変数/`@media`/grid/flex/絶対配置/グラデ/影 |
| 画像/SVG | `/ui/` 配下の画像。SVG は Blitz の `svg` feature で対応可能 (既定on) |
| 動画 | 無し (外部ブラウザ or 将来のWPE) |
| opacity/border/transform | 対応 |
| アニメーション | CSS `animation`/`transition`/`@keyframes` を自動で連続描画 |
| 入力 | `data-nexus` 要素のクリック/ホバー/フォーカス/スクロールを `__nexus_on_element` へ。`<input data-nexus>` は直接入力 (Tier 1) と外部IME (Tier 2) に対応 |
| 配置 | 全画面overlayのみ (出力別layer/窓別tileは未) |
| プログラムからのDOM操作 | `Nexus.dom.setStyle/setText/setHtml` |

### アーキテクチャ

```
設定JS (Nexus.*)
   │  JsRequest
   ▼
UiScene: HTML/CSS + Canvas 2D 命令
   │
   ├─ html5ever  → DOM
   ├─ Stylo      → CSS (スタイル解決)
   ├─ taffy      → レイアウト
   ├─ parley     → テキスト整形
   └─ anyrender/vello_cpu → 背景/枠/図形/画像 (CPU)
   │
   ▼
Pixmap (dirty矩形) ──> GLテクスチャ
   │
   ▼
render.rs: background → decoration → window → layer → overlay → IME/cursor
```

追加/拡張するモジュール (予定):

| モジュール | 役割 |
|---|---|
| `src/ui/blitz.rs` | Blitz(本物CSS) UIエンジン、`/ui/`資産ローダ |
| `src/canvas.rs` (新規) | Canvas 2Dサブセット、パス/グラデ/テキスト/画像 |
| `src/image_cache.rs` (新規) | PNG/JPEG/WebP/SVGのデコードとLRU |
| `src/ui_scene.rs` (新規) | overlay/layer/window のシーン管理とz順・入力 |
| `src/render.rs` | レイヤ合成、dirty矩形、テクスチャ再利用 |
| `src/boot.js` | 新API、`frame` イベント、Canvasラッパ |
| `docs/js-api.md` | APIリファレンス |

### 対象要素とAPI草案

```js
// 1) 全画面オーバーレイ (既存の拡張)
await Nexus.setOverlay(`<div style="...">...</div>`);

// 2) 出力バー/パネル (新規)
await Nexus.setLayer("bar", {
  output: "eDP-1", anchor: "top", height: 34,
  html: `<div style="...">...</div>`,
  input: true,          // HTML要素へクリックを渡す
});

// 3) 窓・タイル装飾 (新規)
globalThis.__nexus_on_decoration = (win) => ({
  html: `<div class="frame" style="...">...</div>`,
  inset: 6,
});
await Nexus.setTileOverlay(tileId, { html: `...`, input: false });

// 4) 背景 (新規)
await Nexus.setBackground({ type: "gradient", angle: 135, colors: ["#0d1122", "#1a2138"] });
await Nexus.setBackground({ type: "image", src: "file:///home/me/wall.png", fit: "cover" });

// 5) Canvas 2D (新規)
const c = Nexus.canvas({ id: "clock", w: 320, h: 120 });
const g = c.getContext("2d");
g.fillStyle = "#0d1122"; g.fillRect(0, 0, 320, 120);
g.fillStyle = "#9fe6a0"; g.font = "28px sans-serif";
g.fillText("12:34", 24, 72);
await c.commit();

// 6) フレーム駆動アニメーション (新規)
Nexus.on("frame", (e) => {           // {t, dt, output}
  const a = (e.t / 1000) % 1;
  g.clearRect(0, 0, 320, 120);
  g.globalAlpha = 0.5 + 0.5 * Math.sin(a * Math.PI * 2);
  g.fillRect(0, 0, 320, 120);
  c.commit();
});
```

- `input: true` のレイヤは HTML ヒットテストを行い、`Nexus.on("html-click")` /
  `html-hover` / `html-focus` を配送する (Marksの代替ではなく併用)。
- Canvasは `id` 単位でテクスチャを保持し、`commit()` 時のみ転送する。
- `__nexus_on_decoration` は窓ごとに呼ばれ、結果をキャッシュする。

### 実装フェーズ

| フェーズ | 内容 | 主なAPI | 優先度 |
|---|---|---|---|
| A | CSS表現力 + dirty矩形 | 既存 `setOverlay`/`setLayer` | P0 |
| B | 画像・SVG・背景 | `<img>`, `setBackground` | P1 |
| C | Canvas 2D + 入力 | `Nexus.canvas`, `on("frame")`, `on("html-*")` | P1 |
| D | レイヤ/アンカー | `setLayer`, `__nexus_on_decoration`, `setTileOverlay` | P1 |
| E | GPU描画 + アニメ基盤 | `vello/wgpu`, easing/timeline | P2 |
| F | フルWebエンジン (任意) | WebKitGTK feature / 外部クライアント | P3 |

#### Phase A: CSS表現力と再描画効率

- `linear-gradient`/`radial-gradient`, `box-shadow`, `opacity`, `border`,
  `transform` (translate/scale/rotate), `overflow:hidden`, `position:absolute`,
  `z-index`, `background-image`, `letter-spacing`, `line-height`, `text-align`。
- オーバーレイを**dirty矩形のみ**再描画し、内容ハッシュで静的UIの再生成を抑える。
- 目標: 静的メニュー/バーで毎フレーム再描画しない。

#### Phase B: 画像・SVG・背景

- `<img src>` と `background-image`。`file://` と `data:` を許可、`http(s)` は
  明示許可制。PNG/JPEG/WebPは `image` crate、SVGは `resvg`。
- デコード結果をLRUキャッシュ (サイズ上限付き)。背景は `cover/contain/tile`。
- 目標: 壁紙・アイコン・ロゴを設定だけで表示。

#### Phase C: Canvas 2Dとインタラクション

- `fillRect`/`strokeRect`/`clearRect`/`beginPath`/`moveTo`/`lineTo`/`arc`/
  `closePath`/`fill`/`stroke`/`fillText`/`drawImage`/`globalAlpha`/`save`/`restore`/
  `translate`/`scale`/`rotate`/グラデーション。
- `Nexus.on("frame")` (t, dt, output) と `requestAnimationFrame` 相当。
- HTML要素のヒットテストと `html-click`/`html-hover`/`html-focus`。
- 目標: 時計・メーター・簡易グラフ・アニメ背景をJSだけで描く。

#### Phase D: レイヤ/アンカー

- `overlay` (全画面) に加え、`layer` (出力別バー) と `window/tile` (装飾・タイル) を
  シーンとして管理。z順は background → decoration → window → layer → overlay。
- 出力ごとの排他ゾーン (`usable`) と連動し、バーが窓を隠さない。
- 目標: 出力別バー、窓枠/影/ラベル、カスタムタイル (HTML/Canvas) を実現。

#### Phase E: GPU描画とアニメーション基盤

- `vello`/`wgpu` によるベクタ・文字・影・ブラーのGPU描画 (CPUフォールバック維持)。
- easing/タイムライン、`reduceMotion` 連動、フレーム予算 (例: 8ms) と
  動的品質 (アニメ中は影を簡略化)。
- 目標: 60fpsの滑らかなアニメと大画面での軽量描画。

#### Phase F: フルWebエンジン (任意・非コア)

- WebKitGTK等をfeature化、またはlayer-shellクライアントとして外部実行。
- フルHTML5/動画/フォームが必要な場合の逃げ道。コアの依存は増やさない。

### 性能目標

- 静的UI: アイドル時にオーバーレイ再描画0回/秒。
- アニメ: 1920x1080で60fps、1フレーム8ms以内 (CPUは30fps目標)。
- 変更時のみテクスチャ転送。Canvasは `commit()` 単位。

### セキュリティと安定性

- 外部リソースは許可リスト制。`data:`/`file://` はサイズ上限。
- HTML深さ (既存256)、画像/Canvasの最大辺・総ピクセル、命令数/フレームに上限。
- 失敗はレイヤ単位で隔離 (パース/デコード/描画エラーで全体を落とさない)。
- `Nexus.setOverlay` 等は信頼済み設定からのみ呼ばれる前提を維持。

### テスト計画

- 単体: CSSパーサ/レイアウト、Canvas命令、画像デコード、ヒットテスト。
- ピクセル: 既存 `NEXUS_UI_TEST` を拡張 (グラデ/影/画像/Canvasのゴールデン)。
- e2e: レイヤ/装飾/タイルの描画、`html-click`、`frame` アニメ、出力別バー。
- 性能: `damage_area`/`last_frame_ms` で静的時の再描画0を検証。

### 非目標

- 汎用ブラウザの再実装、任意の `<script>` 実行、3D、ネットワーク既定許可。
- Rustプラグイン機構 (JS/HTMLで足りる範囲を優先)。

### マイルストーン (目安)

- **M1 完了**: 内蔵UIをBlitzへ移行 (本物のCSS/画像/transform/transition)。
- **M2 完了**: `/ui/` 資産ローダ (画像/CSSをファイル限定で許可)。
- **M3 ほぼ完了**: CSSアニメの連続描画、`Nexus.dom.*` (setStyle/setText/setHtml/
  setAttribute/removeAttribute/addClass/removeClass/toggleClass/focus/scrollBy)、
  `data-nexus` 要素の click/enter/leave/focus/blur (`__nexus_on_element`)、
  `:hover`/`:focus` の反映、`overflow:auto` のホイールスクロール、
  オーバーレイ `<input>` へのキーボード入力 (Tier 1、ラテン文字+編集キー)。
  部分再描画の設計調査は [`docs/partial-redraw.md`](docs/partial-redraw.md)、
  IME統合のスコープ判断と実装は [`docs/ime.md`](docs/ime.md)
  (Tier 2 = プロセス内 text-input-v3 クライアントで外部IME連携。
  候補位置追従まで実装し、実機 fcitx5 + mozc で変換・確定を検証済み)。
- **M4 完了**: `templates/<name>/ui/index.html` をUIとして読み込み。
- **M5 一部完了 (描画性能)**: Blitz のラスタライズを
  `anyrender_vello_cpu/multithreading` で並列化し、描画先(`VelloCpuImageRenderer`)を
  サイズ変更時のみ作り直す (画像キャッシュ維持・毎フレームの確保を削減)。
  `painter.finish()` は multithreading 時に `flush()` を要求するため
  `anyrender::ImageRenderer` 経由に変更。`/api/stats/frame` に `overlay_ms` /
  `overlay_renders` / `overlay_animating` を追加。
  1080p のアニメ継続で **デバッグ 278ms→約70ms (約4倍)、リリース約1.8ms/フレーム**。
  残: GPU (`anyrender_vello` + dmabuf/EGLImage) によるゼロコピー、dirty領域のみの再描画。
- M6 未 (任意): フルWebエンジン連携 (`webview-wpe` / `webview-webkitgtk`)。

## HTTPブリッジ

compositorは `http://127.0.0.1:3939/` でローカルHTTPブリッジを出す。
**`/api/*` と `/events` は読み取りも含めてトークン必須** (loopbackは他ユーザからも
到達できるため)。トークンは起動時に生成され
`$XDG_RUNTIME_DIR/nexus-bridge-token` (0600) に書かれる。ブラウザをキオスク起動
するときはURLフラグメントで渡す (フラグメントはサーバへ送信されない):

```bash
TOKEN=$(cat "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/nexus-bridge-token")
env -u LD_LIBRARY_PATH WAYLAND_DISPLAY=wayland-nexus-0 firefox \
  --kiosk --no-remote --profile /tmp/nexus-ui \
  "http://127.0.0.1:3939/ui/taskbar/taskbar.html#token=$TOKEN"
```

- `GET`: `/api/windows /api/output /api/outputs /api/version /api/capabilities
  /api/apps /api/theme /api/stats/cpu /api/stats/memory
  /api/stats/battery /api/stats/network /api/stats/frame
  /api/state /api/config /api/errors /api/debug /api/ime /api/layers
  /api/marks /api/templates /api/xwayland /events(SSE) /ui/<path>`
- `POST`: `/api/spawn /api/focus /api/close /api/relayout
  /api/launch /api/keybinds /api/overlay /api/overlay-for /api/configure /api/marks /api/input
  /api/hit-test /api/emit /api/eval /api/config/validate /api/errors/clear
  /api/window/flags /api/window/rules /api/workspace`
- 127.0.0.1のみバインド。外部Originは403。CORSはローカルOriginのみエコー。
  同時64接続＋レート制限 (認証通過後のみ課金)。接続処理は固定ワーカープール
  (接続毎にOSスレッドを作らない)。トークンはヘッダ
  (`X-Nexus-Token` / `Authorization: Bearer`) で渡す (`?token=` は不可)。
  読み取り系GETと`/events`はCookie (`nexus_token`) も許容 (EventSource用)。
  `/ui/<path>` の静的配信はトークン不要。ヘッダ各行8KiB・合計64KiB、
  本文1MiB (超過は413)。SSEは同時16接続まで (超過は503)。
  `$XDG_RUNTIME_DIR/nexus-bridge.sock` (unix, 0600) も提供。親ディレクトリが
  本人専用 (0700相当) ならunix接続はトークン省略で信頼する。
  `NEXUS_BRIDGE_INSECURE=1` でトークン不要 (開発専用)。トークンを生成できない
  場合 (乱数源異常) はTCPを起動しない。

## 実機DRMバックエンド (マルチ出力)

`--features drm` で libseat + udev + GBM/GLES + libinput の実機バックエンドを
ビルドできる。**TTYから起動すること** (Waylandセッション上で起動するとGPUの
DRM masterを奪い合うため動かない)。既定ビルド (winit) には影響しない。
`NEXUS_BACKEND=auto` (既定) は親Wayland/X11が無く `/dev/dri/card*` があれば
DRM、それ以外はwinitを選ぶ。

```bash
# ビルド
nix develop --command cargo build --release --features drm

# TTY (Ctrl+Alt+F3等) に切り替えてから
NEXUS_BACKEND=drm ./target/release/nexus-compositor
# デバイス/モードを明示する例 (vkms・第2GPU・120Hz優先モード)
NEXUS_BACKEND=drm NEXUS_DRM_DEVICE=/dev/dri/card1 NEXUS_REFRESH=120 \
  NEXUS_SUPER=1 ./target/release/nexus-compositor
```

前提:

- libseat が使えること (seatd または systemd-logind)。seatd の例:
  `sudo systemctl enable --now seatd`。ユーザーは `video` グループに所属。
- 接続済みコネクタをすべて駆動し、左から右へ並べる。挿抜は udev イベントで即時、
  加えて2秒間隔でも再走査する。`NEXUS_OUTPUT` で使用出力を絞れる。
- XWayland を使う場合は TTY 側でも `Xwayland` が PATH にあること。

### VM / vkms で先に試す (推奨)

実機前に **vkms (仮想KMS)** や **QEMU + virtio-gpu** で先に検証できる。
`scripts/drm-smoke.sh` はDRM起動〜ブリッジAPI (出力/クライアント起動/ヒット
テスト/疑似入力/フレーム統計) までを自動確認する。

```bash
sudo modprobe vkms                       # /dev/dri/cardN が増える
NEXUS_DRM_DEVICE=/dev/dri/cardN ./scripts/drm-smoke.sh
# DRM不可でも失敗扱いにする場合
NEXUS_DRM_REQUIRE=1 ./scripts/drm-smoke.sh
```

- vkms は入力を持たないため、確認はブリッジAPIの疑似入力で行う。
- 目視確認は QEMU (`-device virtio-gpu-pci`) か実機TTYで行う。
- 先に `weston --backend=drm-backend.so` 等が動くか確認すると切り分けやすい。
- `scripts/drm-smoke.sh` は親Wayland上での誤爆を防ぐため、TTY外では
  `NEXUS_DRM_DEVICE` 未指定だと実行を拒否する。

### 実機検証結果 (Fujitsu FMVWE3U27 / i915 / NixOS)

2026-10時点で確認できたこと (commit `626470a`):

- `scripts/drm-smoke.sh` 6/6 (起動・出力・foot spawn・hit-test・疑似入力・frame統計)
- 目視: 全画面描画・入力・アニメーション (ネストより滑らか)
- Atlas (既定config) と standard.js の両方で起動
- `Ctrl+Alt+F1..F12` のVT切替と復帰 (libinput suspend/resume + DRM activate)
- 終了 (`Ctrl+Alt+Esc`) でTTYコンソールへ復帰
- `nix develop .#runtime` による実行用closure配布 (rustc/cargoなし)
- Ly (`services.displayManager.sessionPackages`) の一覧に表示され、
  起動・ログアウトできる (Niriと併存)
- XWayland: `xeyes` が `x11:true` / `XEyes` としてマップ・描画
- dmabuf: GLクライアント `es2gears_wayland` がdmabuf経由で描画
- screencopy: `grim` で1920x1080 PNGを取得 (xeyes/gearsが写る)
- 権限: `video`グループ無しでも `/dev/dri/card1` に `user:luke:rw-` (uaccess ACL)

2026-10-30 追加で確認 (入力設定):

- `Nexus.configure({keyboard:{layout:"jp",variant:"kana",repeatDelay,repeatRate}})`
  で実行時にXKB切替・リピート変更が反映される (`/api/state` の `keyboard` で確認)。
- `Nexus.configure({input:{...}})` でタッチパッド (`06CB:CE2B`, `event7`) へ
  タップ/タップドラッグ/自然スクロール/加速/加速プロファイルが適用される。
  非対応デバイス (キーボード等) は警告のみで継続する。
- 起動時点で既存デバイスを把握できるよう、libinput の初回 `dispatch` を追加
  (これが無いと最初の入力までデバイス設定が適用されなかった)。
- 修正: i915 で `gbm surface: AsDmabufError(UnsupportedBuffer)` となっていた
  問題を、smithay の `backend_gbm_has_fd_for_plane` 有効化で解消 (tiled/CCSの
  マルチプレーンdmabuf exportに対応)。

未検証: サスペンド/蓋、2画面実機、明示的なexplicit-sync/dmabuf feedbackの
ネゴシエーション (描画自体はGLクライアントで確認済み)。

`card0` が simpledrm、`card1` が i915 の構成では
`NEXUS_DRM_DEVICE=/dev/dri/card1` を明示する。`scripts/report-spec.sh` で
モデル/GPU/コネクタ/render nodeを確認できる。DRM起動中はコンポジタがTTYを占有し、
スモークの `PASS/FAIL` が見えなくなるため `> /tmp/nexus-smoke.out 2>&1` で
ファイルへ逃がす。

`fish` では `VAR=値 cmd` が使えないため `env VAR=値 cmd` か
`set -x VAR 値` を使う。`nix develop` 内はNix storeの `systemctl` がPATH先頭に
来ることがある。DM操作はシェルを抜けるか `/run/current-system/sw/bin/systemctl` を使う。

`WARN Unable to become drm master, assuming unprivileged mode` が出る場合は、
停止したDMの旧セッションが残っている。`loginctl list-sessions` で確認し
`loginctl terminate-session <ID>` で終了してから再実行する。

### NixOS (`programs.nexus`)

flake は `packages` / `apps` / `overlays` / `nixosModules` を同梱する。
モジュール名は既存の Sonatype Nexus (`services.nexus`) と衝突するため
`programs.nexus` にしている。

```nix
# flake 入力
inputs.nexus.url = "github:krluke/Compositor";
inputs.nexus.inputs.nixpkgs.follows = "nixpkgs";

# configuration.nix
{ inputs, ... }: {
  imports = [ inputs.nexus.nixosModules.default ];
  programs.nexus = {
    enable = true;
    user = "luke";                 # 既存ユーザー。DRM/input は logind 経由。
    template = "atlas";            # autoStart サービスが使うテンプレート
    templates = [ "atlas" "standard" ];  # ログイン画面に並べるテンプレート
    # configFile = "/home/luke/nexus.js";
    # settings.NEXUS_DPMS_TIMEOUT = "600";
    # autoStart = false;           # Ly/greetd から起動する場合は false
  };
}
```

- `enable = true` は tty1 上に systemd サービスとして起動し、終了/クラッシュ時に
  `Restart=always` で自動再起動する (`programs.nexus.autoRestart`)。
- display-manager から起動する場合は `autoStart = false;` にすると、
  `templates` ごとの `.desktop`（`Nexus (atlas)` / `Nexus (standard)` 等）を
  `services.displayManager.sessionPackages` に提供する。ログイン画面で選べる。
  詳細は [`docs/templates.md`](docs/templates.md)。
- suspend/蓋閉じは logind がセッションを pause → libseat 経由で DRM/input を
  解放し、復帰時に再取得する。lid の挙動は
  `services.logind.settings.Login.HandleLidSwitch = "suspend";` 等で設定する。

`nix run github:krluke/Compositor` でもDRMセッションとして起動できる。CLI:

```sh
nexus-compositor --backend drm --config ./nexus.js --scale 1.5
# --output / --refresh / --drm-device / --socket も同様 (NEXUS_* を上書き)
```

現時点の制限:

- 単一GPU。出力の挿抜は udev イベント＋2秒ポーリングで追従する。
- 描画は `DrmCompositor` 経由。シーンをオフスクリーンテクスチャに焼いて
  主面へ合成し、カーソルは **HWカーソルプレーン** へ載せる
  (名前付きカーソルはメモリ裏付け要素、クライアントのshmカーソルも対応)。
  カーソル面が使えない場合 (サイズ超過/HiDPI/非対応フォーマット) は
  主面へのソフトウェア描画へ自動フォールバックする。
- direct scanout は未対応。シーンを事前合成するため、全画面アプリも
  クライアントdmabufを直接scanoutせず合成する。
- explicit sync は未対応。linux-dmabuf feedback はDRMで対応
  (screencopy はDRM経路にも接続済みで `grim` が使える)。
- CIではコンパイル/lintのみ検証し、実機描画は検証しない
  (VM/vkmsの自動化はロードマップ Phase 6)。

## 動作確認

```bash
nix develop
./scripts/check.sh  # fmt/clippy/test/e2e を一括実行 (CHECK_E2E=0でe2e省略)
cargo test          # 単体テスト (golden画像回帰を含む)
UPDATE_GOLDEN=1 cargo test golden_  # CPU描画goldenを意図的に更新
UPDATE_GOLDEN=1 ./tests/e2e.sh      # 実フレームgoldenを意図的に更新
./tests/e2e.sh      # headless統合テスト (要: 親Wayland。weston --backend=headless)
                    # ソケット/ポートは自動で分離される (並列実行可)
cargo run
```

e2e は compositor を起動し、HTTPブリッジ経由で起動・spawn・装飾・API・
ブリッジ認証・idle-notify・IME・layer-shell (swaybg)・拡張プロトコルのグローバル
広告 (pointer-constraints/ショートカット抑止/data-control/tearing-control/
session-lock)・フレーム統計・生入力/ヒットテスト・UI PNG・Atlasタイル/航行/
カメラアニメ・ウィンドウルール・レイアウト契約v2・セッション復元 (argv含む)・
XWayland (X11窓のマップ/close)・ログ衛生・golden画像一致 (CPU描画と実フレーム)
を検証する (現状 235 項目)。CIは `.github/workflows/ci.yml`
(fmt/clippy/test/e2e、`--features drm` のテスト含む)。Cargo registryと `target/` は
依存lock/rustc/nixpkgsをキーにした `actions/cache` で再利用できる。

## トラブルシューティング

### `EGLCreateSurface(BadAlloc)` / `BAD_SURFACE` が毎フレーム出る

`render()` 内で `frame.finish()` 後に `renderer.wait(&sync)` を呼ぶと、
`wait()` 内の `make_current()` (サーフェスなし) がEGLウィンドウサーフェスを
壊し、直後の `eglSwapBuffers` が `BAD_SURFACE` になる。本コンポジタは
`wait()` を呼ばず `finish()` の `SyncPoint` を破棄する (単一GLESでは
swapが暗黙同期を提供)。

## 実装状態

プロトコル/機能の対応状況。`委譲` は smithay のハンドラを登録して実装。

### プロトコル

| 区分 | 対応 |
|---|---|
| コア | `wl_compositor` `wl_shm` `wl_seat` `wl_output` `wl_data_device` `primary-selection` |
| shell | `xdg_wm_base` (装飾=server-side固定) `xdg_popup` `xdg-activation` `xdg-decoration` `xdg-dialog` `xdg-toplevel-icon` `xdg-system-bell` `xdg-foreign-v2` `xdg-toplevel-tag` |
| 入力 | `wl_pointer/keyboard` `wl_touch` `relative-pointer` `pointer-constraints` (locked/confined) `keyboard-shortcuts-inhibit` `pointer-gestures` (疑似入力で発火可) `tablet`(無) |
| IME | `zwp_text_input_manager_v3` `zwp_input_method_manager_v2` (候補ウィンドウ追従) `zwp_virtual_keyboard_manager_v1` (実行ファイル名の許可リスト制) |
| 表示 | `wlr-layer-shell` `wp-tearing-control-v1` `fractional-scale` `viewporter` `presentation-time` `content-type` `alpha-modifier` `commit-timing` `fifo` `single-pixel-buffer` `cursor-shape` `wlr-output-management-v1` |
| dmabuf | `zwp_linux_dmabuf_v1` (explicit-sync/feedback は無) |
| 選択 | `wl_data_device` `primary-selection` `zwlr-data-control-v1` `ext-data-control-v1` (クリップボードマネージャ向け。許可リスト未設定なら非広告) |
| セッション | `idle-inhibit` `ext-idle-notify-v1` `ext-session-lock-v1` (許可リスト未設定なら非広告) |
| サンドボックス | `wp-security-context-v1` (専用ソケット経由で接続する隔離クライアント) |
| キャプチャ | `zwlr-screencopy-v1` (wl_shmのみ。grim等) |
| トップレベル | `ext-foreign-toplevel-list-v1` |
| X11 | `Xwayland` + `xwayland-shell-v1` (X11クライアントを通常窓として統合。クリップボード/Primaryを双方向ブリッジ) |
| 未実装 | `wl_subcompositor` `image-copy-capture` `drm-lease` `color-management` `ext-input-capture` |

### 入力・描画・WM

- **入力**: ポインタ座標は surface 原点基準、光学ズーム時は表示矩形でヒットテスト＋
  バッファ座標へ逆スケール。ホイール/タッチパッドのスクロール転送、キー自動繰り返し、
  Caps/Num/AltGr。生入力フック＋グラブ＋ヒットテスト。IME＝任意言語。layer-shell
  へのポインタ/キーボードフォーカス。pointer-constraints (locked/confined)、
  キーボードショートカット抑止、セッションロック中の入力隔離。pointer-gestures は
  疑似入力で発火できる (実入力は winit に無く、DRM/libinput 移行後)。
  **タッチは winit のイベントを座標下の面へ `wl_touch` として転送** (`touch`
  capability)。ポインタジェスチャは `/api/input` の疑似入力 (`gesture-swipe-*`/
  `gesture-pinch-*`/`gesture-hold-*`) で `PointerHandle` へ流せる。ペン/タブレットは無し。
- **クリップボード**: Waylandの選択 (クリップボード/Primary) をX11クライアントへ、
  X11の選択をWaylandクライアントへ、XWayland経由で双方向に提供する。
- **描画**: 変化検出で無変化時は描画スキップ (`/api/stats/frame` で FPS/所要ms/
  キャッシュ数/変化領域推定を観測可)。シャドウ/ディム/角丸/縁/方眼/タイトル/HTML
  オーバーレイ。ウィンドウ内容は commit で更新。**DRMはポインタ移動とクライアント
  commit の部分再描画に対応** (winit はスワップチェーンを保持しないため全面描画)。
  explicit-sync・GPUテキストは無し。
- **WM**: 配置はJS委託＋内蔵グリッド (排他ゾーン反映)。フォーカス巡回・click-to-focus・
  ドラッグ移動・最大化/フルスクリーン。`Nexus.setWindowFlags` でフロート
  (ドラッグ移動/右ドラッグリサイズを保持)/最小化/常に前面/所属ワークスペースを指定でき、
  `Nexus.setWorkspace` で表示集合を切り替える。

## 現状評価 (2026-10-31)

実測 (コード量・プロトコル面・テスト・実行ログ) とコード/設定レビューに基づく自己評価。
**位置づけ: Beta相当。Phase 2/5 完了、Phase 3 は HWカーソルまで、Phase 4 は
マルチ出力＋udevホットプラグ＋`wlr-output-management-v1` (読み出し＋apply/test) まで実装済み。残る穴は direct scanout・
explicit-sync・2画面実機検証・Phase 6 のDRM自動テスト、
および `main.rs` モノリス分割。**

| 観点 | 評価 | 根拠 |
|---|---|---|
| アーキテクチャ思想 | ◎ | JS/HTTP駆動設定＋HTTPブリッジで挙動を1ファイルに記述。ホットリロード＋失敗時フォールバック |
| プロトコル実装量 | ○ | 41委譲。IME/layer-shell/pointer-constraints/ショートカット抑止/data-control/session-lock/tearing-control/screencopy/XWayland/xdg-toplevel-tag/XWayland-keyboard-grab/wlr-output-management 対応 |
| ウィンドウ管理 | ○ | 配置はJS委託＋排他ゾーン反映。フロート (移動/リサイズ)/最小化/常に前面/WS毎表示集合をネイティブ指定可 |
| 描画性能 | ○ | 無変化スキップ＋FPS観測＋シーン再利用＋refresh基準frame pacing。**DRMでDPMS・部分再描画・HWカーソルを実機検証済み**。dmabuf v4 feedbackも実装。occlusion短絡・direct scanout (事前合成のため)・explicit-sync・GPUテキストは未。UI(Blitz)のCPUラスタは `multithreading` で並列化 (1080pで約4倍) |
| 入力 | ○ | 生入力フック・IME・拘束/抑止/ロック・touch・疑似ジェスチャAPI対応。**XKBレイアウト/リピートを実行時設定可 (`Nexus.configure({keyboard})`)、libinputデバイス設定 (タップ/自然スクロール/加速/左右入替) 対応**。実ジェスチャ未配線・tabletはスタブ |
| 安定性/防御 | ○ | 非テストコードの `unwrap()` は0。xwayland の潜在panicも修正済み |
| セキュリティ | ○ | ブリッジは unix socket＋トークン+Origin検査で堅牢。`/api/eval` は既定無効 (`NEXUS_ALLOW_EVAL=1`)、設定JSの読込は所有権検査 (本人/root所有かつgroup/other書込不可)、CWD設定は `NEXUS_TRUST_CWD=1` 限定、data-control/session-lock は許可リスト未設定なら **広告しない** (fail-closed)、screencopy保留は64件上限、接続処理は固定ワーカープール。残: `spawn` |
| テスト | ○ | 単体159 (golden/Blitz描画含む)/DRM169＋e2e (235項目)＋CI (fmt/clippy/test/e2e、`--features drm` 含む) |
| 構造 | ○− | `main.rs` 2.2k行。共通コアループ (`backend::run_loop`)・描画要素 (`render`)・CLI (`cli`)・ポインタ/ヒットテスト (`pointer`)・全ハンドラ群 (`handlers`)・`NexusState` メソッド (`state`)・キーバインド型 (`keybinds`) は抽出済み。残るは `NexusState` struct 定義とプロトコル global 初期化 |

詳細な課題・セキュリティ所見・改善計画は「[総合レビューと改善計画](#総合レビューと改善計画-2026-10)」を参照。
Atlas固有の評価は [Atlas README](templates/atlas/README.md#評価-2026-10) を参照。

## 総合レビューと改善計画 (2026-10)

コードベース全体をレビューした結果と、着手順の提案。

### A. アーキテクチャ / コード健全性

**良い点**

- 描画と入力はバックエンド非依存に共有済み (`prepare_scene`/`draw_main_scene`、
  `input::process_input_event`)。DRM部分再描画もこの共有経路に載った。
- エラー処理は良好: 本番コードの `unwrap()` は0、`expect()` は3のみ。レンダ失敗は
  連続カウント＋backoffで回復 (`backend_drm.rs` の render backoff)。
- `unsafe` は8箇所のみ (signal/getrandom/liveness/EGL/screencopy) で境界が明確。
- ブリッジ隔離が良い: HTTPスレッドは `NexusState` に触れず `JsBridge` 経由で
  キュー投入のみ。ポイズン回復も実装。

**改善すべき点 (優先度順)**

1. **`main.rs` モノリス** (`main.rs`: ハンドラ群 / ポインタ・ヒットテスト /
   バックエンド選択・ループが同居、`NexusState` 約52フィールド)。全モジュールが
   `use super::*` で密結合。→ `state.rs` / `handlers/` / `loop.rs` へ分割。
2. **winit/DRMループの重複 (~150–200行)**: session復元・hotkey repeat・config watch・
   snapshot・damage判定・エラーbackoff が両方に存在しドリフト中 (damage/DPMSはDRMのみ)。
   → Phase 2 の「共通コアループ抽出」を先に実施。
3. **潜在panic**: `xwayland.rs` の `expect("XwmHandler called without X11Wm")`。
   切断後コールバックで abort し得た。→ 修正済み。
4. **DRMゲートのテスト**: `render.rs` のdamageテストと `input.rs` のVTテストは
   `#[cfg(all(test, feature = "drm"))]`。CIに `cargo test --features drm` を追加済み。
5. **`/api/eval` がデバッグビルドで既定有効**: 任意JSをメインループ上で最大2秒実行。
   `spawn` は任意コマンド実行。トークン必須だが既定値の危険性を明示する。

### B. セキュリティ所見

**堅牢な点**: トークンは `getrandom`＋定数時間比較、TCPは `127.0.0.1` のみ、Origin厳格一致、
CORSは `*` にしない、接続上限 (64/16)、変更系の監査ログ、乱数源異常時はTCPを起動しない。

**注意点 (リスク順)**

| 重要度 | 事項 | 内容 |
|---|---|---|
| 高 (設計上) | `POST /api/spawn` | 認証済みなら任意プログラム実行。トークン漏洩＝セッション掌握 |
| ~~高~~ 低 | `POST /api/eval` | **既定無効**。`NEXUS_ALLOW_EVAL=1` のときのみ任意JS実行 (起動時に警告ログ) |
| ~~中~~ 低 | CWDの設定読込 | 自分所有or root所有かつgroup/other書込不可のときのみ読込。他は無視し警告。`NEXUS_TRUST_CWD=1` で強制可 |
| ~~中~~ 低 | data-control述語 | `NEXUS_DATA_CONTROL_CLIENTS` で実行ファイル名を制限。**未設定なら誰も使えず、グローバルも広告しない** (fail-closed) |
| ~~低-中~~ 低 | session-lock | `NEXUS_SESSION_LOCK_CLIENTS` で制限。**未設定なら誰も使えず、グローバルも広告しない** (fail-closed) |
| ~~高~~ 低 | input-method / virtual-keyboard | 実行ファイル名の許可リストで制限 (`NEXUS_IME_CLIENTS`、既定 IME のみ) |
| ~~低~~ 低 | 資源枯渇 | screencopy pendingは64件上限、bridge接続は64件上限＋固定ワーカープール (接続毎にOSスレッドを作らない) |
| 低 | レート制限 | プロセス全体で1バケット (per-peerでない)。読み取りは対象外 |

### C. 機能・プロトコルの欠落 (daily driverを阻む順)

- **マルチ出力は部分対応**: 接続済みconnectorをすべて確保し、udevイベント＋
  2秒ポーリングで挿抜に追従。`wlr-output-management-v1` は読み出し＋構成 apply/test
  まで実装 (能動ブロードキャスト/DRM実モード切替は未)。出力別オーバーレイは
  `Nexus.setOverlayFor` で実装済み (描画状態も出力ごとに独立)。残: 2画面での
  実機検証 (2台目モニタ未所持)。
- **explicit-sync 無し**: GPUアプリのカクつき/tearing (linux-dmabuf v4 feedback
  は実装済み)。
- **XWaylandスケーリング無し** (HiDPIでX11アプリが小さい/ぼやける)、X11の
  interactive move/resizeも空実装。
- **パーム検出・感度カーブの細かい調整は未対応** (XKBレイアウト/リピートと
  libinputのタップ/自然スクロール/加速/左右入替は `Nexus.configure` で設定可)。
- **suspend/蓋は logind＋libseat で pause/activate に追従**。inhibitor は無し。
  **自動再起動/NixOS module は対応済み** (`programs.nexus`)。
- P1: 実タッチパッドジェスチャが捨てられている (`_ => {}`、疑似APIのみ) /
  screencopyはshmのみ / foreign-toplevelはtitle・app_idのみ / tabletはスタブ。

> 2026-10-31 の追加: HWカーソル (DrmCompositor)、linux-dmabuf v4 feedback、
> udevホットプラグ、flake package/app/overlay、`programs.nexus` NixOS module
> (自動再起動つき)、CLI、`/api/eval`/CWD設定の既定無効化 を実装。

### D. すぐ効く改善 (実装済み)

1. `xwayland.rs` の潜在panic (`expect`) を除去。
2. CI に `cargo test --features drm` を追加 (DRMゲートのdamage/VTテストを実行)。
3. `/api/eval` をビルド種別に関わらず既定無効化 (`NEXUS_ALLOW_EVAL=1` で有効)。
4. CWD相対の設定読込を `NEXUS_TRUST_CWD=1` 限定に。
5. screencopy の保留要求を64件上限に。

Atlas固有の改善 (`passthrough` / `Nexus.setInterval`) は
[Atlas README](templates/atlas/README.md#改善履歴) を参照。

### E. ロードマップ補正

Phase 2 (ループ共通化＋headless) を Phase 3 の残りより先に置く。理由: winit/DRM
の重複を解消するとドリフトが止まり、headless バックエンドでDRMロジックを CI 検証
できるようになるため。以降は Phase 4 (マルチ出力) → Phase 5 (運用) → Phase 6 (CI/VM)。

## 残作業 (未完了)

| # | 項目 | 難度 | 状態 |
|---|---|---|---|
| 1 | explicit-sync | 高 | 未着手 (linux-dmabuf v4 feedback は完了) |
| 2 | マルチ出力 / DRMバックエンド実機 | 高 | 一部 (`--features drm` でマルチ出力＋udevイベント/2秒ポーリングの挿抜追従、HWカーソル、wlr-output-management の読み出し＋apply/test。出力別オーバーレイ (`Nexus.setOverlayFor`) も実装済み。残: 能動ブロードキャスト・DRM実モード切替、direct scanout、2画面の実機検証) |
| 3 | `main.rs` 分割 / `NexusState` サブステート化 | 高 | ほぼ完了 (stats/windows/caches/protocols/render要素/cli/pointer/handlers 群/`NexusState`メソッド を抽出。残: struct定義と global 初期化) |
| 4 | touch / pointer-gestures | 中 | 一部 (winit touch転送＋疑似ジェスチャAPI。実ジェスチャはDRM後) |
| 5 | 入力バインド拡張 (任意JSアクション / 条件 / ジェスチャ) | 中 | 一部 (`when` 条件＋疑似ジェスチャAPI。実ジェスチャはDRM後) |
| 6 | 出力ごとの状態へ分割 (マルチ出力/DRMの前提) | 高 | 一部 (フォーカス出力・出力別グリッド・出力別オーバーレイ描画状態。DRM実機はブロック) |
| 7 | frame pacing / GPUテキスト / 部分再描画 | 高 | 一部 (frame pacing＋DRM部分再描画＋DPMS＋HWカーソル＋dmabuf feedback。GPUテキスト・occlusion短絡・direct scanoutは未着手) |
| 8 | アクセシビリティ | 高 | 未着手 (フラクショナルスケールは完了) |
| 9 | `close(id)` / spawnオプション / `hiddenBy` / `window-moved` | 低 | 一部 |

## 開発ロードマップ (実機DRM → daily driver)

方針: winit を開発/CI、DRM を実機の主軸にする。JS/HTTP駆動アーキテクチャは
不変。各フェーズで `./scripts/check.sh` を緑に保つ。対象は AMD/Intel (Mesa) を
第一とし、単一出力を固めたうえでマルチ出力を追加した。

### フェーズ

| フェーズ | 状態 | 主眼 | 主な項目 | 完了条件 |
|---|---|---|---|---|
| **1. 単一出力DRM安定化** | 完了 | 実機の穴を潰す | pause/activateのbuffer再構成、XWayland/dmabuf/screencopy実機検証、seatd/logind差 | `scripts/drm-smoke.sh` と実機チェックリストが緑 |
| **2. バックエンド抽象化＋ループ統合** | 完了 | 重複解消・テスト土台 | winit/DRMの共通コアループ抽出、`Backend` trait、headlessバックエンド新設 | winit/DRM/headless が同一コアを共有、回帰なし |
| **3. 描画性能** | 大部分完了 (DPMS・部分再描画・HWカーソル・dmabuf feedback) | 体感品質 | 部分再描画、HWカーソル(DRM)、direct scanout、explicit-sync、GPUテキスト | アイドル低負荷・スクロール滑らか |
| **4. マルチ出力/ホットプラグ** | 一部 | daily driverの必須要件 | 複数connector/CRTC同時駆動、udevイベント＋2秒ポーリングで挿抜追従、`NEXUS_OUTPUT`、`wlr-output-management-v1` (読み出し＋apply/test)。出力別オーバーレイ (`Nexus.setOverlayFor`) も実装。残: 能動ブロードキャスト・DRM実モード切替、2画面検証 | 抜き差し・2画面が安定 |
| **5. セッション/運用** | 概ね完了 | 実運用 | NixOS module (`programs.nexus`)・flake app/package・自動再起動・CLI。残: DRM lease、`wp-security-context` | display-manager から起動可 |
| **6. 自動テスト/リリース** | 一部 (winit e2e 235件、flake app/package あり) | 回帰防止・配布 | NixOS VMテスト (virtio-gpu) でDRM起動+ブリッジ+screencopy、CIでvkms、ファズ | CI/nightly でDRMスモークが緑 |

> 現況 (2026-10-31): Phase 1・2 完了。Phase 3 は DPMS・部分再描画・
> HWカーソル・linux-dmabuf v4 feedback を実機 (i915) 確認済み。Phase 4 は
> マルチ出力＋udevホットプラグまで。Phase 5 は `programs.nexus` モジュール・
> flake package/app・自動再起動・CLI を実装。`wlr-output-management-v1` も
> 読み出し＋apply/test を実装。残る大物は direct scanout
> (要素ベース合成への移行)、explicit-sync、Phase 6 のDRM自動テスト。
> 詳細は「総合レビューと改善計画 (2026-10)」。

### 「日常使いできる」の達成基準

- [x] ターミナル/エディタ/X11アプリが動く (実機i915で確認)
- [~] ネット・クリップボード・スクショ (screencopy→grim) は動く。音は対象外、
  画面共有は portal/xdg-desktop-portal 未対応
- [~] 蓋を閉じてスリープ→復帰は logind＋libseat で追従 (inhibitor は無し)
- [~] 外部モニタの挿抜は udev＋ポーリングで追従。2画面同時駆動は実機未検証
- [~] 2〜3時間の電池/ファンは部分再描画・DPMS・HWカーソルで改善 (連続計測は未)
- [x] クラッシュ時は `programs.nexus` の `Restart=always` で自動再起動
- [x] `programs.nexus.enable = true;` のように入れて更新できる (再現性)

### Phase 2: バックエンド抽象化＋ループ統合 (土台)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| 共通コアループ抽出 | winit/DRMで重複したループを1つに | 挙動が両者で一致 | 片方だけ壊れる事故を防ぐ |
| `Backend` trait | 画面の出し方を差し替え可能に | 将来の新バックエンドが楽 | 変更の影響範囲を限定 |
| headlessバックエンド | 画面なしで起動するモード | CI/VMテストで自動検証可能 | 回帰を自動で検出 |

> 進捗: winit/DRM/headless の3バックエンドが `backend::Backend` trait を実装し、
> フレームペーシング・アイドル判定・描画エラー時のバックオフ・セッション保存を
> 含む毎周処理を `backend::run_loop` に一本化。バックエンド固有の「入力取り込み」と
> 「1フレーム描画」だけが trait 側に残る。headless (`NEXUS_BACKEND=headless`) は
> 仮想出力のみで描画せず、`scripts/headless-smoke.sh` をCIで実行する。

### Phase 3: 描画性能 (体感・省電力)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| damage追跡→部分再描画 | 変わった矩形だけ描く | スクロールが滑らか、ファンが静か、電池が持つ | 発熱・電力問題を根本から軽減 |
| アイドル時スキップ/DPMS | 変化が無ければ描かない・画面を消す | 待機時の消費が激減 | バッテリー駆動時間が伸びる |
| HWカーソル | カーソルをGPUプレーンで描く | カーソルが軽い・遅延が減る | ちらつき/取りこぼしを減らす |
| direct scanout | 全画面アプリを合成せず直送 | 動画/ゲームが滑らか・低遅延 | 全画面時の負荷を削減 |
| explicit-sync / dmabuf feedback | GPU同期とバッファ形式を正確に取決め | カクつき/tearingが減る | ドライバ差の不具合を回避 |
| GPUテキスト | 文字描画をGPUで | 端末/UIの文字が軽く大量表示でも滑らか | CPU負荷を削減 |

> 進捗: 変化が無いフレームのスキップ、DRM の DPMS 消灯/入力復帰
> (`NEXUS_DPMS_TIMEOUT`、実入力/疑似入力ベース)、クライアント内容 (commit) の
> サーフェス単位部分再描画、linux-dmabuf v4 feedback (DRM、レンダーノードと
> 対応フォーマットを広告。失敗時はv3へフォールバック) を実装。
>
> DRM経路は `DrmCompositor` へ移行し、**HWカーソルプレーン** を実装
> (名前付きカーソルはメモリ裏付け要素、クライアントshmカーソルも対応。
> 実機i915でカーソル面割当を確認)。direct scanout は未対応: シーンを
> オフスクリーンテクスチャへ事前合成する構成のため、クライアントdmabufの
> 直接scanoutには要素単位の合成 (グリッド/オーバーレイ/Marksの要素化) が
> 追加で必要。explicit-sync・GPUテキストも未着手。

### Phase 4: マルチ出力/ホットプラグ (必須要件)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| 複数出力構造 | `Vec<DrmOutput>` でconnector/CRTC/サーフェスを保持 | 2画面が使える | 出力まわりの作り直しを一度で済ませる |
| 挿抜追従 | udevイベント＋2秒間隔の再走査で出力を増減 | HDMI/USB-Cモニタを挿すだけで認識 | 抜き差しでクラッシュしない |
| 出力別 layout/overlay | 画面ごとに配置・UIを分ける | ノート+外部モニタが自然に使える | 出力ごとの破綻を防ぐ |
| `wlr-output-management-v1` | `wlr-randr` 等から解像度/配置/回転を変更 | GUIツールで画面設定 | 設定変更で壊れない |
| `NEXUS_OUTPUT` | 環境変数で使用出力を指定 | テスト/特殊構成が楽 | 誤爆を防ぐ |

> 進捗: DRMを `Vec<DrmOutput>` 構造へ移行し、接続済みconnectorをすべて左から右へ
> 並べて同時描画する。udevのDRMイベントで即時再走査し、2秒ポーリングを保険として
> 残す。`NEXUS_OUTPUT` で名前/コネクタid/接続順indexにより出力を絞れる。
> `wlr-output-management-v1` は読み出し＋apply/test を実装 (能動ブロードキャスト・
> DRM実モード切替は未)。出力別オーバーレイ (`Nexus.setOverlayFor`) は実装済み。
> 2画面の実機検証は未実施 (手順は [2画面 実機検証チェックリスト](docs/two-screen-check.md))。

### Phase 5: 運用・セッション (実運用)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| NixOS module | `programs.nexus` を提供 | `configuration.nix` 数行で導入/更新 | 手作業ミスと再現性問題を解消 |
| flake `app`/`package` | `nix run` / `nix build` と overlay | インストール/起動が簡単 | 配布と更新が安全 |
| 自動再起動 | クラッシュ時にsystemdで復帰 (`Restart=always`) | 固まっても自動で戻る | 可用性が大きく向上 |
| suspend/lid/DPMS | logind＋libseat の pause/activate に追従。lidはlogind設定 | ノートPCとして普通に使える | 復帰不能の回避 |
| CLI | `--config`/`--backend`/`--scale` 等 | 起動方法を柔軟に | 設定ミスの切分けが容易 |
| DRM lease / security-context | 特殊用途 (VR等) / サンドボックス | 高度な用途に対応 | 優先度は低め |

> 進捗: `programs.nexus` モジュール (tty1 systemdサービス＋`Restart=always`＋PAM
> ログインセッション、`autoStart=false` で display-manager からも起動可)、
> flake の `packages`/`apps`/`overlays`/`nixosModules`、CLI を実装。suspend/蓋は
> logind がセッションを pause → libseat 経由で追従する。DRM lease と
> `wp-security-context` は未着手。

### Phase 6: 自動テスト/リリース (回帰防止)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| NixOS VMテスト (virtio-gpu) | 仮想GPUでDRM起動〜描画を自動検証 | 変更ごとに壊れていないか確認 | 手元で気付かない回帰を防ぐ |
| CIヘッドレススモーク (vkms) | `scripts/drm-smoke.sh` をCIで実行 | マージ前にDRM経路を検証 | 実機に行く前に落とせる |
| 実機チェックリストのスクリプト化 | `scripts/report-spec.sh` を拡張 | 機種ごとの結果を記録 | 環境差の切り分けが速い |
| fuzz/ドキュメント | 入力パーサ/設定の堅牢化 | 異常入力で落ちにくい | 攻撃・破損への耐性 |

### マイルストーン (目安)

- **短期 (まず動くもの)**: 完了 (Phase 1: XWayland/dmabuf/screencopyを実機確認)。
- **中期 (毎日使える)**: ほぼ完了 (Phase 3: 部分再描画・DPMS・HWカーソル・dmabuf feedback)。
- **中期 (環境が広がる)**: ほぼ完了 (Phase 4: マルチ出力・udevホットプラグ。2画面検証が残)。
- **長期 (安心して使える)**: 概ね完了 (Phase 5: `programs.nexus`・自動再起動・CLI・suspend追従)。残は Phase 6 のCI/VMテスト。

設計は引き続き「JS/HTTP駆動・Compositorは最小」を維持する。

### 実機ブリングアップ runbook (Phase 1)

1. 健全性: 対象機で `weston --backend=drm-backend.so` 等の既知DRMコンポジタが動くか確認。
2. 依存: libdrm/libgbm/libEGL/libGLESv2/libinput/libudev/seatd。ユーザーは `video` グループ。
3. `XDG_RUNTIME_DIR` を設定し、TTYで `NEXUS_BACKEND=drm RUST_LOG=info` 起動。
4. 別TTY/SSHから `curl` (トークン: `$XDG_RUNTIME_DIR/nexus-bridge-token`) で観測・駆動。
5. 目視: 画面/カーソル/foot/XWayland/alacritty、VT切替復帰、終了で元の表示へ復帰。
6. 記録: `dmesg`/`journalctl -b`/GPUドライバ/ログ。失敗はバグ一覧化。
7. 復旧: SSH常時確保。別VT→`systemctl restart display-manager`。最終手段はSysRq。

### 開発用APIの位置づけ

- `POST /api/eval` はトークン必須かつ、ビルド種別に関わらず
  `NEXUS_ALLOW_EVAL=1` が無い限り無効 (開発時のみ有効化する)。
- 設定ファイルは既定で監視する。無効化は `NEXUS_CONFIG_WATCH=0`。
- 変更系APIは受付後に `appliedSeq` が増える。自動化は `/api/state` の
  `appliedSeq` を待つことで、固定sleepなしに適用完了を判定できる
  (設定ホットリロード完了時も増える)。

## 現時点では不要

- 3D/美麗エフェクト (blur等): CPU raster がボトルネックのため damage が先。
  ブラー/影のGPU描画は「表現力の拡張計画」Phase E で再検討する
- Rustプラグイン機構: JSで十分
- 汎用WMの完全再現: niri/Swayと競わず、JS駆動＋空間認知 (Atlas) に特化
