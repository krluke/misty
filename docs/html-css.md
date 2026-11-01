# HTML / CSS の使い方（内蔵オーバーレイと外部ブラウザ）

Nexus には HTML/CSS を使う経路が **2つ** あります。用途で使い分けます。

| | 内蔵オーバーレイ (`Nexus.setOverlay`) | 外部ブラウザ Web UI (`/ui/` + `/api`) |
|---|---|---|
| 実行主体 | Compositor内のCPUレンダラ (`src/webui.rs`) | 本物のブラウザ (Firefox/WPE等) をクライアント起動 |
| HTML | サブセット (下記) | フルHTML5 |
| CSS | **インライン `style=""` のみ** | フルCSS (`<style>`, 外部CSS, アニメ, メディアクエリ) |
| JS | 設定JSのみ (DOM操作不可) | 任意のJS (DOM/イベント/Canvas/WebGL) |
| 画像 | `<img src="/ui/x.png">` (PNG) | 何でも |
| 動画 | 不可 | `<video>` 可 |
| 追加依存 | なし | ブラウザが必要 |
| 用途 | HUD・メニュー・常設バー | 本格UI・動画・Webアプリ |

---

## 1. 内蔵オーバーレイ (軽量・依存なし)

`Nexus.setOverlay(html)` は Compositor が **CPUで直接描画** します。テクスチャを
GPUへ上げて合成するため、外部クライアント無しでUIを出せます。

### 使える範囲

- タグ: 任意の要素は「ボックス」として扱われます。`h1-h4`/`b`/`strong` は
  太字/サイズの既定付き。`<img>` は画像。`<style>`・`<link>`・`<script>`・
  `<head>`・`<title>`・`<meta>` は**無視**されます。
- CSS(**インラインのみ**): `display`(flex/block/none)・`flex-direction`・
  `justify-content`・`align-items`・`gap`・`padding`・`margin`・`width`/`height`(px/%)・
  `background(-color)`・`color`・`font-size`・`font-weight`・`border-radius`・
  `flex-grow`・`opacity`・`font-family`・`transform`(`translate()/scale()/rotate()`)・
  `transition`。
- 色: `#rgb` `#rgba` `#rrggbb` `#rrggbbaa`、`rgb()/rgba()`、16基本色+拡張名。
- **未対応**: `class`、`<style>`、`position`、`z-index`(DOM順)、`border`、
  `box-shadow`、`text-align`、グラデーション、`background-image`、`overflow`、
  `min/max-*`、`aspect-ratio`、`@media`。

対策:
- スタイルは **inline** で書く。`Nexus.ui.style({...})` が camelCase→kebab と px 付与をします。
- 中央寄せなどのレイアウトは flex の `justify-content`/`align-items` を使う。
- 部品は `Nexus.ui`（`templates/_shared/ui/README.md`）を使うと組みやすい。

### 例: 画像 + アニメーション + トランジション

```js
const { col, row, text, panel } = Nexus.ui;
Nexus.configure({ overlay: true, cursor: true });

// 静的: ロゴ画像を配置 (templates/<name>/ui/logo.png)
const card = (t) => panel([
  `<img src="/ui/logo.png" style="width:96px;height:96px" data-fit="contain">`,
  text(`Hello  ${(t ?? 0).toFixed(2)}`),
  `<div style="display:flex;flex-direction:row;gap:8px">` +
    `<div style="width:60px;height:8px;background:#4a5fb0;border-radius:4px;opacity:${t ?? 1}"></div>` +
  `</div>`,
], { width: 320 });

Nexus.setOverlay(card());

// transition: setOverlay を差し替えると全体がクロスフェードする
Nexus.setOverlay(`<div style="transition:300ms;width:100%;height:100%">${card(1)}</div>`);

// 毎フレームアニメーション
let phase = 0;
Nexus.onFrame(() => { phase += 0.03; Nexus.setOverlay(card(0.5 + 0.5 * Math.sin(phase))); });
```

`<img>` は `templates/<name>/ui/` と `templates/_shared/` から PNG を読み込みます。
`data-fit="contain|cover|fill"`、`width/height` 未指定なら画像の実寸。

---

## 2. 外部ブラウザ Web UI (フル HTML/CSS)

**本格的な HTML/CSS/JS/動画**が必要な場合はこの経路を使います。Compositor は
ローカル HTTP ブリッジを提供し、ブラウザUIは `/api`(REST) と `/events`(SSE)、
`/ui/<path>`(静的配信) で駆動します。

```
外部ブラウザ (Firefox/WPE/Chromium)
  ├─ templates/<name>/ui/index.html  (自由な HTML/CSS/JS)
  ├─ fetches  http://127.0.0.1:3939/api/...        (状態取得/操作)
  └─ SSE      http://127.0.0.1:3939/events         (イベント購読)
```

### 起動 (キオスク)

```bash
TOKEN=$(cat "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/nexus-bridge-token")
env -u LD_LIBRARY_PATH WAYLAND_DISPLAY=wayland-nexus-0 firefox \
  --kiosk --no-remote --profile /tmp/nexus-ui \
  "http://127.0.0.1:3939/ui/index.html#token=$TOKEN"
```

`#token=...` はフラグメントで渡します（サーバには送信されない）。`/api/*` を叩くには
トークンが必要です（`templates/_shared/nexus-bridge.js` が URL フラグメントから拾います）。

### 主要API

- `GET`: `/api/windows /api/output(/s) /api/state /api/config /api/apps /api/theme
  /api/stats/* /api/ime /api/layers /api/marks /events(SSE)`
- `POST`: `/api/spawn /api/focus /api/close /api/launch /api/relayout /api/configure
  /api/input /api/keybinds /api/window/flags /api/workspace …`

### 例 (最小のブラウザUI)

```html
<!DOCTYPE html><html><head><meta charset="utf-8">
<style>
  body { margin:0; font-family: system-ui; background:#0b1020; color:#e8ecf8; }
  .bar { display:flex; gap:8px; padding:8px; background:#151b2e; }
  .win { padding:6px 10px; border-radius:8px; background:#1f2740; }
  @keyframes pulse { 50% { opacity:.6 } }
  .live { animation: pulse 1.5s infinite; }
</style></head>
<body>
  <div class="bar"><strong>Nexus</strong><span id="clock"></span>
    <span class="spacer" style="flex:1"></span>
    <span class="win live" id="count">0</span></div>
  <div id="list"></div>
  <video id="v" autoplay loop muted style="width:320px"></video>

  <script src="/ui/nexus-bridge.js"></script>
  <script>
    // nexus-bridge.js が globalThis.Nexus を提供する (window-opened 等は SSE で追従)。
    function refresh() {
      const ws = Nexus.windows();   // 直近キャッシュを同期返却
      document.getElementById("count").textContent = ws.length;
      document.getElementById("list").innerHTML =
        ws.map(w => `<div class="win">${w.title || w.appId || w.id}</div>`).join("");
    }
    Nexus.on("bridge-ready", refresh);
    Nexus.on("window-opened", refresh);
    Nexus.on("window-closed", refresh);
    Nexus.on("window-updated", refresh);
    setInterval(() => document.getElementById("clock").textContent =
      new Date().toLocaleTimeString(), 1000);
  </script>
</body></html>
```

ブラウザUIは **通常のウィンドウ/全画面クライアント**として表示されます（Compositor は
`wlr-layer-shell` も実装しているため、将来的にバー専用レイヤー化も可能）。
`templates/_shared/taskbar`・`launcher` が実例です。

### プレビュー

ブラウザでそのまま開けます（`templates/_shared/mock-nexus.js` が `Nexus` API を模倣）:

```
firefox templates/_shared/ui/demo.html
```

---

## 3. 画像・映像

- **画像 (内蔵)**: `<img src="/ui/x.png">`（PNG）。`data-fit` で収め方。
- **画像/映像 (ブラウザ)**: `<img>` / `<video>` / `<canvas>` / WebGL など自由。
- **動画クライアント**: `mpv` 等のGPUクライアントを通常の窓として起動すれば
  dmabuf 経路で再生できます（`Nexus.spawn("mpv file.mp4")`）。

```js
Nexus.spawn("mpv --no-config /path/video.mp4");
```

## 4. アニメーション

- **内蔵**: `Nexus.onFrame(cb)`（毎フレーム）/ `Nexus.tween(from,to,ms,{easing,...})` /
  CSS `transition`（オーバーレイ差し替え時のクロスフェード）/ `transform` / `opacity`。
- **ブラウザ**: CSS animations / Web Animations API / `requestAnimationFrame` など全て。

## 5. 限界と将来計画

- 内蔵レンダラは**フルHTML/CSSではありません**（上記サブセット）。`<style>`/`class`/
  `position`/グラデーション等が必要なら、外部ブラウザ経路を使ってください。
- ロードマップ（README「表現力の拡張計画」）:
  - Phase D: 出力別バー/装飾/カスタムタイル、Canvas。
  - Phase E: GPU描画 (vello/wgpu) とアニメ基盤、blur/影。
  - Phase F: WebKitGTK 等の組み込み（フルHTML5/動画。任意・非コア）。
- 非目標: 汎用ブラウザの再実装、任意 `<script>` 実行、ネットワーク既定許可。
