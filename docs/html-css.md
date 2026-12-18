# HTML / CSS の使い方（Blitzエンジンと外部ブラウザ）

Misty には HTML/CSS を使う経路が **2つ** あります。用途で使い分けます。

| | 内蔵オーバーレイ (Blitz) | 外部ブラウザ Web UI (`/ui/` + `/api`) |
|---|---|---|
| 実行主体 | Compositor内の **Blitz** (`src/ui/blitz.rs`): html5ever→Stylo(CSS)→Taffy(layout)→Parley(text)→vello_cpu(CPU raster) | 本物のブラウザ (Firefox/WPE等) をクライアント起動 |
| HTML | ほぼフルHTML (`<style>`, class, `@media`, grid, table, absolute…) | フルHTML5 |
| CSS | **本物のCSS** (Stylo) | フルCSS |
| JS | 設定JS (`config.js`, deno) から `Misty.dom.*` と要素イベントを利用可能。**HTML内`<script>`/HTML内JSは未対応** | 任意のJS (DOM/イベント/Canvas/WebGL) |
| 画像/CSS資産 | `<img>`・`<link rel=stylesheet>` など **`/ui/` 配下のみ** (外部URLは拒否) | 何でも |
| 動画 | 不可 | `<video>` 可 |
| 追加依存 | Rustクレート (Blitz/Stylo/Parley/vello_cpu) | ブラウザが必要 |
| 用途 | デスクトップUI・メニュー・常設バー (Compositor一体) | 本格Web・動画・WebGL |

---

## 1. 内蔵オーバーレイ (Blitz)

`Misty.setOverlay(html)` あるいは テンプレートの `ui/index.html` を、
Compositor が **Blitz** で解釈し、**CPUでオフスクリーン描画**してレイヤとして
合成します。外部クライアント無しでUIを出せます。

### 使える範囲

- **本物のHTML/CSS** (Servo由来の **Stylo**): `<style>` ブロック、`class`/`id`
  セレクタ、CSS変数 (`--x` / `var()`)、`@media`、flex/**grid**/table/block/inline、
  `position: absolute/fixed`、グラデーション、`border`、`box-shadow`、
  `transform`/`transition`/`@keyframes` など。テキストは **Parley** で整形。
- 資産: `<img src="/ui/xxx.png">` や `<link rel="stylesheet" href="/ui/x.css">`。
  `/ui/` とテンプレートの `ui/` 配下のみ読めます (`file:` のみ、外部URLは拒否)。
  画像はPNG/GIF/JPEG/WebP/SVGに対応し、読み込みバイトはプロセス共有LRUキャッシュ、
  decode済み画像はscene-local cacheです (上限・観測方法は
  [`js-api.md`](js-api.md#画像-svg-アセット-img--background-image--ui) を参照)。
- **インタラクション**: `:hover` / `:focus` はポインタ・クリックに追従します。
  `overflow:auto` の要素はホイールでスクロールします。`data-misty` 要素に
  対するクリック/enter/leave/focus/blur は `__misty_on_element(ev)` へ届きます
  (詳細は [`js-api.md`](js-api.md))。キーボードでも操作でき、Tab でフォーカスが
  移動し、フォーカス中の `data-misty` コントロールは Enter / Space で
  `click` を発火します。`Misty.dom.{setStyle,setText,setHtml,
  setAttribute,removeAttribute,addClass,removeClass,toggleClass,focus,scrollBy}`
  で文書を直接書き換えられます。複数出力ではdocument/hover/focus/scroll/
  text inputをscene-localに分離し、keyboard/IMEはregistry全体で一つの
  global focused sceneへだけ配送します。`Misty.dom.*`の最後のoptional引数で
  出力名を指定できます。
- **DOM mutation**: `setText`は値をliteral textとして扱い、混在した子要素を
  1個のtext nodeへ置換します。markupを生成するAPIは`setHtml`です。構造DOM mutation
  の適用時にはBlitzのlayout/paint treeを直ちに再buildするため、
  `setHtml`/`setText`による要素差し替え後も直後のhit-testは新しいtreeを安全に
  参照します。
- **focus/IME lifecycle**: focused inputの削除・置換や`disabled`属性追加は
  global focusを解除し、IME targetとcompositionを破棄します。blurred sceneの
  text input値は保持されますが、key/IME recipientにはなりません。
  `Misty.configure({overlay:false})`は全sceneのfocus/IME/transactionを解除し、
  animation bookkeepingも停止します。再度`overlay:true`へ戻してもfocusは
  自動復元されません。
- **テキスト入力**: `<input data-misty="...">` はクリックでフォーカスし、
  ラテン文字と編集キーを直接受け付けます (Tier 1)。さらに外部IME
  (fcitx5等) による変換入力にも対応しています (Tier 2、実機検証済み)。
  詳細は [`ime.md`](ime.md) を参照。
- 注意 (現状の制限):
  - **HTML内`<script>` は実行しません**。動的な挙動は `config.js` (deno) 側の
    `Misty.*`から行います。設定JSから利用できるDOM APIと、HTML内JSで利用できる
    browser-standard DOM APIは別物です。
  - 動画/WebGL/WebSocket などは対象外 (必要なら外部ブラウザ経路 or 将来の WPE)。
  - Blitz は beta のため、失敗時はオーバーレイをスキップしてCompositorは継続します。
  - Blitz の再ラスタは全面ラスタが基本です。R-1 で前回フレームとの pixmap 差分 bbox を
    求め、未変化時の texture 再 import を省略し、DRM へは差分矩形だけを damage として
    渡します。詳細は [`partial-redraw.md`](partial-redraw.md) を参照。

### 例 (本物のCSS)

```html
<style>
  :root { --accent: #4a5fb0; }
  .card { display:flex; flex-direction:column; gap:12px; padding:32px;
          background:#151b2e; border-radius:24px; box-shadow:0 0 0 1px #2a3358 inset; }
  .dot { width:64px; height:64px; border-radius:999px; background:var(--accent);
         animation: pulse 1.6s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: .35; } }
</style>
<div class="card"><div class="dot"></div><div>Hello</div></div>
```

- レイアウトが動く画面では `Misty.onFrame(cb)` で `Misty.setOverlay(...)` を
  呼び直すか、CSSアニメーションに任せます。
- 部品集 `Misty.ui` はテンプレート配布物側のアセットで、コアには同梱しません
  (`Misty-Ecosystem/misty-ui/templates/_shared/ui/README.md`)。

### テーマの CSS custom property (`--misty-*`)

Compositor 側のテーマ (E-3) は、各scene document の **先頭** に
`<style>html{...}</style>` として注入され、custom property として
子要素へ継承されます。

```css
/* theme.css (scene 側) */
.bar {
  background: var(--misty-panel);
  color: var(--misty-text);
  border: 1px solid var(--misty-border);
  border-radius: var(--misty-radius);
}
.title { color: var(--misty-muted); }
.accent { background: var(--misty-accent); }
.mono { font-family: var(--misty-font-mono, monospace); }
```

| 変数 | 既定値 | 由来 (テーマ patch のキー) |
|---|---|---|
| `--misty-accent` | `#5b6cff` | `accent` |
| `--misty-text` | `#eaf2fb` | `text` |
| `--misty-muted` | `#8fa3b8` | `muted` |
| `--misty-background` | `#0d1117` | `background` |
| `--misty-panel` | `#16202e` | `panel` |
| `--misty-panel-alt` | `#1d2a3a` | `panelAlt` |
| `--misty-border` | `#2b3a4a` | `border` |
| `--misty-radius` | `10px` | `radius` |
| `--misty-font` | `sans-serif` | `font` |
| `--misty-text-scale` | `1` | `textScale` |
| `--misty-scheme` | `dark` | `dark` (`dark`/`light`) |
| `--misty-font-<name>` | (未定義) | `fonts.<name>` (例: `--misty-font-mono`) |

- テーマの `<style>` は先頭に入るため、scene 側のCSSが **同詳細度** で
  `html`/`body` に custom property を宣言すれば上書きできる
  (CSSのsource order)。
- テーマは出力別に差し替えられる (`Misty.setThemeFor(output, patch)`)。
  scene は出力ごとに独立したdocumentを持つため、per-output テーマが
  そのまま出力単位で効く。
- テーマを変えると対象出力のscene document が作り直され、custom property
  が解決し直される (同時に scene-local DOM state と focus/IME は失われる)。
- テーマの追加・変更は `Misty.setTheme(patch)` / `Misty.setThemeFor(output, patch)`、
  観測は `Misty.theme.get()`。詳細は
  [`js-api.md`](js-api.md#mistysetthemepatch--mistysetthemeforoutputname-patch) を参照。

### 通知 (E-5) の toast

> **削除済み (2026-12-16)**: コアの通知モジュール (`notification.rs`)、
> `Misty.notify` / `Misty.dismissNotification` / `Misty.notifications` /
> `Misty.notificationZone`、通知 HTTP API (`/api/notify*` / `/api/notifications` /
> `/api/notification-zone`)、通知 scene と通知ゾーン表示は削除されました。
> 通知 UI・キュー・描画はコアに戻さず、将来は外部 notifier (D-Bus
> `org.freedesktop.Notifications` 等) と汎用の overlay / layer 能力で
> 再構成します。既定 overlay は設定エラーバナーのみを表示します。

### カスタムタイル (E-1c)

`Misty.setTile(id, {html, rect, input, z})` で指定した矩形には、overlay と
別の document を持つ **HTML scene** が描画される。タイル scene は
**窓より背面** (`background → tile → decoration → window → layer → overlay`)
なので、矩形の中に窓があると窓に隠れない余白部分だけがvisibleになる。
空タイルなら矩形全体がそのまま見える。

```css
/* タイル scene の viewport はタイル矩形そのもの (% / px で配置する) */
.tile-badge {
  position: absolute;
  left: 10px;
  top: 8px;
  padding: 3px 8px;
  border-radius: 999px;
  background: rgba(6, 6, 6, .78);
  border: 1px solid rgba(255, 255, 255, .14);
  color: #8d8d8d;
  font: 10px sans-serif;
}
```

- 矩形の `x`/`y`/`w`/`h` は **出力 local logical px** (layerの厚み、装飾の
  insetと同じ単位)。物理pxへの変換は出力scaleで行う。
- タイル scene のdocumentにもテーマの custom property (`--misty-*`) が注入される。
- 既定 `input:false` のタイルはクリックを奪わない (背景に徹する)。
  `input:true` にすると `overlay → layer → tile → decoration` の順で
  interactive要素のhit対象になる。
- 詳細は [`js-api.md`](js-api.md#mistysettileid-spec--mistysettileforoutputname-id-spec)
  を参照。

---

## 2. 外部ブラウザ Web UI (フル HTML/CSS/JS/動画)

**任意のJS・DOMイベント・動画・WebGL**が必要な場合はこの経路を使います。
Compositor はローカル HTTP ブリッジを提供し、ブラウザUIは `/api`(REST) と
`/events`(SSE)、`/ui/<path>`(静的配信) で駆動します。

### 起動 (キオスク)

```bash
TOKEN=$(cat "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/misty-bridge-token")
env -u LD_LIBRARY_PATH WAYLAND_DISPLAY=wayland-misty-0 firefox \
  --kiosk --no-remote --profile /tmp/misty-ui \
  "http://127.0.0.1:3939/ui/index.html#token=$TOKEN"
```

`misty-bridge.js` が `globalThis.Misty`（`windows()` は同期キャッシュ、
`on("window-opened"…)` はSSE）を提供します。ブラウザUIは通常のウィンドウ/
全画面クライアントとして表示されます。`Misty-Ecosystem/misty-ui/templates/_shared/{taskbar,launcher}` が実例。

外部ブラウザの起動監督・出力固定・自動再起動・dashboard 例は、コアから分離した
`../Misty-Ecosystem/misty-web`（`host/misty_web_host.py`）を参照。クライアント側は
`POST /api/rules` の汎用 window rule（`output`/`fullscreen`/`consumeCloseKeys`）を
使う。

### プレビュー

```
firefox Misty-Ecosystem/misty-ui/templates/_shared/ui/demo.html   # mock-misty.js でAPI模倣
```

---

## 3. 画像・映像

- **画像 (内蔵)**: `<img src="/ui/x.png">` (PNG/JPEG等、`/ui/` 配下のみ)。
- **画像/映像 (ブラウザ)**: `<img>` / `<video>` / `<canvas>` / WebGL など自由。
- **動画クライアント**: `Misty.spawn("mpv /path/video.mp4")` でdmabuf再生。

## 4. アニメーション

- **内蔵**: CSS `animation`/`transition`/`@keyframes`、`transform`/`opacity` に加え、
  `Misty.onFrame(cb)`（毎フレーム）/ `Misty.tween(from,to,ms,{easing,...})`。
- **ブラウザ**: CSS animations / Web Animations / rAF など全て。

## 5. ロードマップ (2026-11監査)

- **M3**: DOM/要素イベント (`Misty.on("element", …)`、`Misty.dom.*`) と
  クリック/ホバー/スクロール/テキスト入力、literal `setText` / markup `setHtml`、
  global focus/IME lifecycleは **実装済み** (上記「使える範囲」参照)。
  `Misty.dom.*`のrequest自体はメインループで適用されるためPromise結果は
  次のフレームで確定しますが、構造mutationが適用された時点でlayout/paint tree
  は再buildされます。残るのは一般DOM APIの拡張と部分再描画です。
- **M6**: 出力別のDOM/`UiScene`分離は **実装済み**。残るのはBlitz sceneの
  damage管理 (部分再描画) です。
- **M7**: Canvas/WebGL/Three.jsはBlitzへ移植せず、browser/WPEをWayland
  clientとして起動する。`webview-wpe` / `webview-webkitgtk`連携は任意feature
  または外部processとして検討する。
- **GPU**: `wgpu` + Vello等へのrenderer全体migration。部分GPU overlayの
  hybrid構成は採らない。

Three.js等のページはブラウザ内で完結させる。deno_core設定JSへThree.jsを
読み込んでも、ブラウザ固有のCanvas/WebGL APIは用意されない。
