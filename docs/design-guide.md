# Misty Design Guide — プログラマブル・デスクトップのデザイン

Misty は「レイアウトアルゴリズム」と「画面上の UI」をどちらもコードで定義できる
Wayland compositor です。この文書は、Misty 上で**一貫性があり、軽く、アクセシブルな
デスクトップ体験**をデザインするための考え方と、実際に使える API・制約をまとめます。

> 対象読者: Template / 設定 JS / 内蔵 Blitz scene を書く人、およびその上に
> WebDesk などの Web UI を載せる人。
>
> 関連文書:
> [js-api.md](js-api.md) / [html-css.md](html-css.md) /
> [layout-contract.md](layout-contract.md) / [tile-contract.md](tile-contract.md) /
> [performance.md](performance.md) / [security.md](security.md) /
> WebDesk のデザインガイド (`misty-webdesk/docs/design-guide.md`)

---

## 1. デザインの基本モデル

Misty の画面は「1 枚のキャンバス」ではなく、**役割の異なる scene の合成**です。
デザインはまず「何をどの scene に置くか」を決めることから始まります。

### 1.1 描画順と入力順

奥から手前への描画順:

```text
background → tile → decoration → window → layer → overlay → cursor
```

入力（pointer hit）は前面優先で解決されます:

```text
overlay → layer (高 z 順) → tile (高 z 順) → decoration (前面窓順) → window
```

- `input: false` の layer / tile / decoration は pointer を奪いません
- overlay は出力全体を覆い、常に最前面です
- 1 つの scene に many-purpose な UI を詰め込まず、役割ごとに分けると
  入力・focus・fallback の挙動が予測しやすくなります

### 1.2 何を使うか（早見表）

| 作りたいもの | 使う仕組み | 備考 |
|---|---|---|
| 背景・壁紙・アンビエント | 外部 layer-shell クライアント、または WebDesk の `background` surface（native / WebKit） | Core の `background` layer は外部クライアント用 |
| バー / パネル / ドック | `Misty.setLayer` / `setLayerFor`（Blitz）、または WebDesk の `layer: "top"` surface | Blitz は軽量、WebDesk はリッチ |
| 画面全体のランチャー / ダッシュボード | `Misty.setOverlay` / `setOverlayFor`（Blitz）、または WebDesk の `overlay` surface | 同時に focus を持つ scene は 1 つだけ |
| タイル内のバッジ / ウィジェット / キャンバス | `Misty.setTile` / `setTileFor`（Blitz） | 窓より背面。`input: false` が既定 |
| ウィンドウ枠・タイトルバー | `__misty_on_decoration`（Blitz）+ `__misty_on_style` | `inset` と `gap` の計算が重要 |
| ウィンドウの影・角丸・縁 | `Misty.configure({ effects, window })` + `__misty_on_style` | server-side 装飾 |
| リッチな Web UI（Canvas/WebGL/IME/複数画面） | WebDesk host（WebKitGTK）の layer-shell surface | `misty-webdesk` 側の設計 |

### 1.3 座標系・出力・スケール

- レイアウトと Blitz scene の座標は **出力ローカルの logical px**
- 物理ピクセルへの変換は出力 `scale` を compositor が適用します
  - 例: `scale = 1.5` のとき 100 logical px = 150 physical px
- 排他ゾーン（パネル等）を避けるには `output.usableX / usableY / usableW / usableH`
  を使います
- `Misty.outputs()` / `output` 引数の `x/y` は出力の global 原点です。
  レイアウト配置では出力ローカル座標を返してください
- overlay は transform 前の mode 物理サイズ基準の source 座標です。
  fractional scale でも **source 座標を logical px と混同しない** よう注意してください
- 出力ごとに scene / theme / camera を独立させられます。マルチモニタでは
  「出力ごとの役割」を決めると設計が安定します（例: 左=作業、右=監視）

---

## 2. ビジュアル・トークン（テーマ）

### 2.1 テーマ patch と CSS 変数

`Misty.setTheme(patch)` / `Misty.setThemeFor(output, patch)`（または
`Misty.theme.set` / `setFor`）で scene の先頭に CSS custom property が注入されます。

```js
Misty.setTheme({
  dark: true,
  accent: "#6fb6ff",
  text: "#eaf3ff",
  muted: "#8fa9ca",
  background: "#07101f",
  panel: "#0a1222",
  panelAlt: "#111d33",
  border: "#2a3a55",
  radius: 12,
  font: "Inter, system-ui, sans-serif",
  fonts: { mono: "JetBrains Mono, monospace" },
  textScale: 1.0,
});

// 右のモニタだけ少し落ち着いたアクセントに
Misty.setThemeFor("HDMI-A-1", { accent: "#67f0d0" });
```

| 変数 | 既定値 | patch キー |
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
| `--misty-scheme` | `dark` | `dark`（`dark` / `light`） |
| `--misty-font-<name>` | 未定義 | `fonts.<name>` |
| `--misty-high-contrast` | 未定義 / `1` | `Misty.configure({ accessibility: { highContrast: true } })` または `MISTY_HIGH_CONTRAST=1` |

色の値は `#rgb` / `#rgba` / `#rrggbb` / `#rrggbbaa` と
`transparent` / `currentColor` / `inherit` / `initial` / `unset` / `none` のみ
受理されます。CSS injection を避けるため、テーマ API に任意の CSS 文字列を
渡さないでください。

### 2.2 デザイン上の推奨

- **意味のあるトークンを使う**: `var(--misty-panel)` 等を使い、直値の色を散らさない
- **アクセントは 1〜2 色**: `accent` と必要なら出力別の `accent` 差分に留める
- **状態は色だけに頼らない**: active / focus / hover は色 + 形状 + ラベルで示す
- **高コントラスト**: `--misty-high-contrast: 1` のときに枠線・コントラストを
  強める CSS を用意する
- **テーマ変更のコスト**: テーマ変更で scene document が再構築されます。
  同じ `id` / `data-misty` / `name` の要素が残る場合は focus・入力値・selection・
  IME 対象が復元されますが、複雑な DOM state は増やしすぎないのが安全です
- **WebDesk との関係**: WebDesk は独自の CSS 変数群を持ちますが、Core の
  Theme API / `snapshot.theme` を正本として取り込む設計にすると、Core 側の
  Blitz 装飾と WebDesk の見た目を揃えられます

---

## 3. タイポグラフィとアセット

- フォントは `font` / `fonts` で指定します。Blitz はローカルに存在するフォントを
  前提とし、外部 URL のフォント読み込みは不可です
- `textScale` はアクセシビリティ設定として尊重し、文字サイズを固定 px で
  決め打ちしない
- 画像は `/ui/` 配下のみ読み込めます（PNG / JPEG / GIF / WebP / SVG）。
  `file:` や外部 URL は拒否されます
- `Misty.setOverlay` / `setLayer` / `setTile` / `__misty_on_decoration` に渡す
  HTML は信頼された設定コードからのみ生成してください
- **Blitz でできないこと**: `<script>` 実行、動画、WebGL、WebSocket、
  Canvas API は対象外です。これらが必要な場合は外部ブラウザ / WebDesk の
  WebKit surface を使います

---

## 4. レイアウトとスペーシング

### 4.1 レイアウト関数

`__misty_on_layout(windows, output, outputs)` は
`{ id, x, y, w, h, hidden?, z?, output?, bufW?, bufH?, minW?, minH?, maxW?, maxH? }`
の配列（または `{ placements, remove }` の v2 形式）を返します。

```js
globalThis.__misty_on_layout = (windows, output) => {
  const x0 = output.usableX ?? 0;
  const y0 = output.usableY ?? 0;
  const w = output.usableW ?? output.w;
  const h = output.usableH ?? output.h;
  const gap = 16;
  const cols = Math.max(1, Math.ceil(Math.sqrt(windows.length)));
  const rows = Math.max(1, Math.ceil(windows.length / cols));
  const cw = Math.floor((w - gap * (cols - 1)) / cols);
  const ch = Math.floor((h - gap * (rows - 1)) / rows);
  return windows
    .filter((win) => win.workspace == null || win.workspace === Misty.workspace())
    .map((win, i) => ({
      id: win.id,
      output: output.name,
      x: x0 + (i % cols) * (cw + gap),
      y: y0 + Math.floor(i / cols) * (ch + gap),
      w: cw,
      h: ch,
    }));
};
```

設計の原則:

- **`usable*` を基準にする**（パネルや layer-shell の exclusive zone を避ける）
- **`margin` は窓側、`gap` はレイアウト側**。両方足されることに注意する
- 端の余白と装飾の `inset` を揃える（下記 5 章）
- 別 workspace の窓はレイアウト入力から除外する。`Misty.workspace()` を正とする
- 浮動窓・最小化・最大化の状態を壊さない。レイアウト関数は配置計算に専念する
- 出力ごとに異なるレイアウト方針を `output.name` で切り替えてよい

### 4.2 窓の状態とフック

| フック / API | 役割 |
|---|---|
| `__misty_on_layout(windows, output, outputs)` | 配置の計算 |
| `__misty_on_transition(kind, win)` | `open` / `move` / `zoom` のトランジション |
| `__misty_on_style(win)` | 窓ごとの `effects` / `titlebar` 上書き |
| `__misty_on_decoration(win)` | 窓装飾 scene の HTML / inset / input |
| `Misty.setWindowRules(rules)` | appId / title / cmd / workspace / floating 等の宣言的ルール |
| `Misty.setWindowFlags(id, flags)` | 実行時のフロート・最小化・固定・workspace |
| `Misty.setInputPolicy(policy)` | ドラッグ / リサイズのボタン・修飾キー |
| `Misty.setKeybinds(table)` | キーバインド |

### 4.3 window rules と workspace

- `workspace` rule は「このアプリはこの workspace に置く」という宣言に使う
- 新規ウィンドウを現在 workspace に割り当てる場合は Template 側で
  `window-opened` を見て `Misty.setWindowFlags(id, { workspace })` を呼ぶ
- 外部クライアントや Core の workspace 切替に追従するため、
  `state-changed.workspace` / `Misty.workspace()` を正本にする

---

## 5. ウィンドウ装飾のデザイン

### 5.1 server-side effects

`Misty.configure({ effects, window })` は全ウィンドウの基本スタイルです。

```js
Misty.configure({
  window: { margin: 8, titlebar: false },
  effects: {
    enabled: true,
    shadows: true,
    shadowColor: "#000000",
    shadowOpacity: 0.45,
    shadowBlur: 28,
    shadowOffsetY: 8,
    dim: true,
    dimStrength: 0.18,
    radius: 12,
    borderWidth: 2,
    borderColor: "#5b6cff",
  },
});
```

`__misty_on_style(win)` はウィンドウごとに上書きできます。

```js
globalThis.__misty_on_style = (win) => {
  if (!win.active) return { effects: { dimStrength: 0.3, radius: 8 } };
  if (/firefox/i.test(win.appId || "")) {
    return { effects: { borderColor: "#ff8a3d" } };
  }
  return null;
};
```

### 5.2 カスタム装飾（`__misty_on_decoration`）

```js
globalThis.__misty_on_decoration = (win) => {
  const ring = win.active ? "var(--misty-accent)" : "var(--misty-border)";
  return {
    html: `<style>
      html,body { margin:0; background:transparent; }
      .frame { position:absolute; inset:24px; border:8px solid ${ring};
               border-radius:16px; box-sizing:border-box; }
      .close { position:absolute; right:0; top:0; width:24px; height:24px;
               border:0; border-radius:8px; background:var(--misty-panel-alt);
               color:var(--misty-text); }
    </style>
    <div class="frame"></div>
    <button class="close" data-misty="close" aria-label="Close">×</button>`,
    inset: 32,
    input: true,
  };
};
```

装飾のレイアウト計算は**必ず確認**してください。

- `inset` は窓の周囲に確保する幅です。装飾 scene の viewport は「窓 + insets」
- 枠を窓に密着させるには CSS 側で `inset: inset - border幅`
  - 例: `inset: 32` + `border: 8px` なら `.frame { inset: 24px; }`
- レイアウトの `gap` は `inset * 2` 以上にする（装飾同士の重なりを防ぐ）
- 画面端の余白は `margin + gap >= inset` になるようにする
- `input: true` にしないとクリック/フォーカスは装飾に届きません。
  既定は `false` で、窓本体への入力は client に素通しされます
- 装飾 scene を持つと server-side の titlebar / border / dim は無効になり、
  shadow は残ります。**どちらを主役にするか**を決めてください
- 装飾は前面の 1 つの `data-misty` コントロールだけが global focus を持ちます

---

## 6. レイヤー・タイル・オーバーレイのデザイン

### 6.1 layer（バー / パネル / ドック）

```js
Misty.setLayer("bar", {
  html: `<div class="bar">
    <span class="brand">MISTY</span>
    <span class="spacer"></span>
    <button data-misty="overview" id="overview">Overview</button>
  </div>
  <style>
    html,body { margin:0; height:100%; background:transparent; }
    .bar { display:flex; align-items:center; gap:12px; height:100%;
           padding:0 14px; background:var(--misty-panel, #101827);
           color:var(--misty-text, #eaf2ff); border-bottom:1px solid var(--misty-border, #2a3a55); }
    button:focus { outline:2px solid var(--misty-accent, #6fb6ff); outline-offset:2px; }
  </style>`,
  anchor: "top",
  size: 40,
  input: true,
  z: 0,
});
```

- `anchor`: `top` / `bottom` / `left` / `right`
- `size`: logical px、1..512
- `z`: 大きいほど前面。同 z は id 順
- 1 出力あたり最大 16 layer
- `input:false` は表示専用（クリックを下へ通す）
- `Misty.setLayer` は外部の Wayland layer-shell クライアントとは別物です。
  Waybar 等の外部バーと併用する場合は、排他ゾーンと重なりを確認してください

### 6.2 tile（キャンバス上の任意ウィジェット）

```js
Misty.setTile("tile:stats", {
  rect: { x: 24, y: 64, w: 280, h: 160 },
  input: false,
  z: 1,
  html: `<div class="card">
    <b>BUILD</b><span id="status">…</span>
  </div>
  <style>
    html,body { margin:0; }
    .card { width:100%; height:100%; box-sizing:border-box; padding:12px;
            background:rgba(9,16,30,.78); border:1px solid var(--misty-border);
            border-radius:var(--misty-radius); color:var(--misty-text); }
  </style>`,
});
```

- `rect` は出力ローカル logical px。`%` は矩形全体（物理サイズ）基準
- 窓より背面に描画されるので、窓のない領域だけが見えます
- 1 出力あたり最大 16 tile。動的更新は `Misty.dom.request({ tile: "tile:stats", ... })`
- 重い更新は `setHtml` でツリー全体を作り直さず、`setText` / `setStyle` /
  `toggleClass` で部分更新する

### 6.3 overlay

```js
Misty.setOverlay(`<style>
  .launcher { position:absolute; inset:0; display:grid; place-items:center;
              background:rgba(4,8,16,.55); backdrop-filter:blur(6px); }
  .card { width:min(680px, 80vw); padding:20px; border-radius:16px;
          background:var(--misty-panel); border:1px solid var(--misty-border); }
</style>
<div class="launcher"><div class="card">…</div></div>`);
```

- overlay は出力全体を覆います。Blitz の CSS は `backdrop-filter` に制限があるため、
  半透明の単色/グラデーションを基本にします
- focus を持つ scene は全体で 1 つです。overlay を開いたらキーボード操作と
  `Esc` でのクローズ導線を用意してください
- `Misty.setOverlayFor(output, html)` で出力別の overlay も可能です
- 出力を抜いても source policy は保持され、再接続時に再適用されます

---

## 7. モーション・インタラクション設計

### 7.1 既定アニメーション

```js
Misty.configure({
  animations: {
    enabled: true,
    duration: 220,       // open/move の既定 (上限 2000)
    easing: "cubic-out",
    fade: true,
    slide: true,
    zoom: { enabled: true, duration: 240, easing: "cubic-out" },
    marks: "medium",     // カメラ移動時のタイル基盤品質
    frameBudget: 8,      // ms / frame
    reduceMotion: false,
  },
});
```

ウィンドウ個別のトランジションは `__misty_on_transition(kind, win)`:

```js
globalThis.__misty_on_transition = (kind, win) => {
  if (kind === "open") return { duration: 320, easing: "cubic-out", fade: true };
  if (kind === "zoom") return { duration: 180 };
  if (/firefox/i.test(win.appId || "")) return { duration: 120, fade: false };
  return null;
};
```

`kind` は `"open"` / `"move"` / `"zoom"` です。null / 未定義は全体設定へ
フォールバックします。

### 7.2 宣言型 timeline（Rust 補間）

```js
await Misty.timeline({
  id: "workspace-enter",
  tracks: [
    { selector: ".panel", prop: "opacity", from: 0, to: 1, duration: 260, easing: "cubic-out" },
    { layer: "bar", selector: ".ws-pill.active", prop: "opacity", from: 0.2, to: 1, duration: 200 },
    { decoration: 3, selector: ".frame", prop: "opacity", from: 0, to: 1, duration: 200 },
  ],
});
```

- `tracks[]` は `selector` + `prop` が必須。対象は `output` / `layer` / `tile` /
  `decoration` で指定します（優先順位: `decoration` > `tile` > `layer`）
- 1 つの timeline で複数 scene・複数出力を横断できます
- `Misty.cancelTimeline(id)` で中断すると最終値は適用されません
- 完了は `Misty.on("timeline-done", e => ...)` / Promise で観測できます

### 7.3 reduced motion と品質

- `MISTY_REDUCE_MOTION=1` が設定されていると `Misty.reducedMotion()` は true を返し、
  `Misty.tween` は即時最終値へジャンプします
- `Misty.configure({ animations: { reduceMotion: true } })` でも全体を停止できます
- CSS アニメーション中心の場合は `@media (prefers-reduced-motion: reduce)` も併記し、
  `Misty.animationState().reduceMotion` を確認してください
- animation 中は compositor が品質を `"reduced"` に落とすことがあります。
  `Misty.animationState()` の `overruns` / `lastDeferred` / `quality` を観測できます
- `Misty.onFrame` は登録中ずっと連続描画になります。毎フレーム処理が不要な場面では
  `Misty.timeline` / `Misty.tween` / `Misty.setInterval` を使ってください
- **デザイン原則**: 全画面の常時アニメーションは避け、opacity / transform など
  合成にやさしいプロパティを少ない要素数で動かす

### 7.4 パフォーマンス予算

実機 DRM 基準（詳細は [performance.md](performance.md)）:

| workload | 目標 |
|---|---|
| idle | 視覚変化がなければ描画を skip する |
| daily interactive（bar + windows + pointer motion） | `last_frame_ms` p95 ≤ 8ms |
| fullscreen CSS animation | `last_frame_ms` p95 ≤ 20ms / max ≤ 30ms |
| 同 | `overlay_ms` p95 ≤ 4〜5ms |

- 連続フルスクリーン CSS アニメーションは現状 60fps を安定維持しません
- タイル基盤のアニメ品質は `animations.marks` で調整できます
- 更新頻度の高いウィジェットは `Misty.dom.*` で部分更新し、scene 全体の
  `setOverlay` / `setLayer` 差し替えを避けてください

---

## 8. インタラクションとアクセシビリティ

### 8.1 `data-misty` コントロール

Blitz scene 内の操作要素には `data-misty` を付け、`__misty_on_element(ev)` で
処理します。

```html
<button data-misty="layout-cycle" id="layout-cycle">Columns</button>
```

```js
globalThis.__misty_on_element = (ev) => {
  if (ev.kind !== "click") return null;
  if (ev.id === "layout-cycle") {
    cycleLayout();
    return { handled: true };
  }
  return null;
};
```

- `ev.kind`: `click` / `enter` / `leave` / `focus` / `blur`
- `ev` には `tag`, `id`, `x`, `y`, `output`, `sceneId` が含まれます
- `{ handled: true }` で下のウィンドウへクリックを流しません
- Tab / Shift+Tab でフォーカス移動、フォーカス中のコントロールは
  Enter / Space で `click` が発火します
- `<input data-misty="...">` / `<textarea>` は直接入力と外部 IME に対応します。
  `data-misty` は入力要素自身に付けてください
- focus / hover / active の状態は CSS `:focus` / `:hover` / `:active` と
  `[aria-pressed="true"]` 等で明示的にスタイルしてください

### 8.2 フォーカスとキーボード

- フォーカスリングは必ず見えるように設計する（`:focus { outline: 2px solid ... }`）
- マウス専用操作を作らない。すべての操作にキーボード導線を用意する
- モーダル overlay を開いたら、初期フォーカスを主要入力へ `Misty.dom.focus()` で移す
- overlay を閉じたらフォーカスを通常ウィンドウへ戻す
- ショートカットは `Misty.setKeybinds` で定義し、`Misty.on("key", ...)` と連携する
- 1 つの global keyboard focus を意識し、複数 scene が同時にフォーカスを
  主張する設計にしない

### 8.3 高コントラスト・文字サイズ

- `--misty-high-contrast: 1` のとき、border / text / accent のコントラストを
  強める CSS を用意する
- `textScale` を尊重し、固定幅レイアウトでも文字がはみ出さない余白を確保する
- `Misty.configure({ accessibility: { highContrast: true } })` で明示的に有効化可能
- `/api/accessibility` は scene DOM の AccessKit semantics を返します。
  `data-misty`・ラベル・role を適切に付けると外部 AT 連携の土台になります

### 8.4 入力設計のチェック

- pointer hit は前面の `overlay → layer → tile → decoration` の順で解決される。
  意図しない scene がクリックを奪っていないか確認する
- `input:false` を既定にし、必要な要素だけ interactive にする
- ドラッグ・リサイズは `Misty.setInputPolicy` でボタン/修飾キーを明示する
- IME 入力欄を置く場合は、フォーカス可能な `<input data-misty>` を使い、
  変換中の Enter / Esc の挙動を確認する

---

## 9. レシピ

### 9.1 出力ごとにテーマを変える

```js
const outs = await Misty.outputs();
for (const out of outs) {
  Misty.setThemeFor(out.name, out.name.includes("HDMI")
    ? { accent: "#67f0d0", panel: "#08201c" }
    : { accent: "#6fb6ff" });
}
```

### 9.2 窓ごとに装飾と影を変える

```js
globalThis.__misty_on_style = (win) => {
  if (/pavucontrol/i.test(win.appId || "")) {
    return { effects: { radius: 18, shadowColor: "#1a3a2a", shadowBlur: 36 } };
  }
  return { effects: { borderColor: win.active ? "#6fb6ff" : "#2a3a55" } };
};
globalThis.__misty_on_decoration = (win) => {
  if (!/firefox/i.test(win.appId || "")) return null;
  return {
    html: `<style>
      .frame { position:absolute; inset:6px; border:2px solid var(--misty-accent);
               border-radius:14px; }
    </style><div class="frame"></div>`,
    inset: 8,
    input: false,
  };
};
```

### 9.3 workspace 切替に合わせてタイルをアニメーション

```js
Misty.on("state-changed", async (ev) => {
  if (!ev.domains || !ev.domains.includes("workspace")) return;
  await Misty.timeline({
    id: "ws-switch",
    tracks: [
      { layer: "bar", selector: ".ws-indicator", prop: "opacity", from: 0.4, to: 1, duration: 180 },
      { tile: "tile:stats", selector: ".card", prop: "opacity", from: 0.3, to: 1, duration: 220 },
    ],
  });
});
```

### 9.4 軽量な常設ウィジェットを更新する

```js
Misty.setTile("tile:clock", {
  rect: { x: 16, y: 70, w: 220, h: 60 },
  html: `<style>
    html,body{margin:0;height:100%}
    .clock{height:100%;display:grid;place-items:center;font:600 22px var(--misty-font);
           color:var(--misty-text);background:var(--misty-panel);border-radius:var(--misty-radius)}
  </style><div class="clock" id="clock">--:--</div>`,
});

Misty.setInterval(() => {
  Misty.dom.request({
    op: "setText",
    tile: "tile:clock",
    selector: "#clock",
    text: new Date().toTimeString().slice(0, 5),
  });
}, 1000);
```

---

## 10. デザインチェックリスト

- [ ] `usable*` を使い、排他ゾーン・スケールに依存していない
- [ ] `data-misty` 要素にフォーカス可能なキーボード導線がある
- [ ] focus / hover / active が色だけに依存していない
- [ ] `--misty-high-contrast` と `textScale` に追従する
- [ ] `Misty.reducedMotion()` / `animations.reduceMotion` を尊重している
- [ ] 常時フルスクリーンアニメーションを避け、更新は部分 DOM 更新にしている
- [ ] テーマ変更で scene document が再構築されることを理解している
- [ ] 装飾の `inset` / `gap` / `margin` の計算が合っている
- [ ] layer / tile の上限（各 16）と入力順を確認した
- [ ] 外部 URL・外部フォント・`<script>` に依存していない
- [ ] インスペクタ（`Misty.setInspect(true)`）と性能計測で確認した
