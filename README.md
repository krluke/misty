# Nexus Compositor (仮称)

Web-Driven, Visual-Art Wayland Compositor powered by Rust & Web Technologies

デスクトップ全体を一つのインタラクティブなキャンバスとして、HTML/CSS/JSで操作感やデザイン自体をプログラミングできる次世代Waylandコンポジタを目指すプロジェクト。
JS単一言語で配置・アニメ・装飾・UIを即時リロードし、失敗時は内蔵フォールバックで安全に動く。

## 起動方法

```bash
# 開発環境に入る (Rust / Wayland / Mesa / weston・foot・alacritty等)
nix develop

# 起動 (親Wayland上に実画面大で開く。ソケット: wayland-nexus-0)
# リポジトリ直下では既定でAtlas (タイル・ワークスペース) が起動する
cargo run

# 明示指定・内蔵グリッド・別設定の例
NEXUS_CONFIG=samples/configs/atlas.js cargo run
NEXUS_CONFIG=samples/configs/grid.js cargo run

# 別ターミナルでクライアントを出す
WAYLAND_DISPLAY=wayland-nexus-0 foot
WAYLAND_DISPLAY=wayland-nexus-0 alacritty
```

ネスト実行時は親コンポジタ (niri等) がSuper系を横取りするため、
Nexusウィンドウにフォーカスを当てて **Ctrl+Alt+?** を使う。
実機直起動 (Phase 5) ではSuper系がそのまま使える。

### 環境変数

| 変数 | 用途 |
|---|---|
| `NEXUS_CONFIG` | JS設定ファイルのパス (既定の解決順より優先) |
| `NEXUS_BRIDGE_PORT` | HTTPブリッジのポート (既定3939) |
| `NEXUS_BRIDGE_TOKEN` | 設定時は全APIに `Authorization: Bearer <token>` 必須 |
| `NEXUS_NO_FULLSCREEN` | `1` で起動時フルスクリーン要求を無効化 (ウィンドウのまま) |
| `NEXUS_JS_TEST` | `1` でJS→foot起動の非同期往復テストを実行 |
| `NEXUS_UI_TEST` / `NEXUS_UI_TEST_HTML` | 内蔵HTMLレンダラのPNG出力テスト |
| `RUST_LOG` | ログレベル (例: `RUST_LOG=warn cargo run`) |
| `XCURSOR_THEME` / `XCURSOR_SIZE` | 名前付きカーソルのテーマ・サイズ |

### 設定ファイルの解決順

`$NEXUS_CONFIG` > `./nexus.js` > `~/.config/nexus/compositor.js`。
`Super/Ctrl+Alt+R` で再読み込み (購読と `__nexus_on_layout` はリセットされる)。

## キーバインド (内蔵既定)

| キー | 動作 |
|---|---|
| Super+T / Ctrl+Alt+T | footを起動 |
| Super+Enter / Ctrl+Alt+Enter | alacrittyを起動 |
| Super+Q / Ctrl+Alt+Q | 操作中ウィンドウを閉じる |
| Super+J/K / Ctrl+Alt+J/K | フォーカスを次 / 前へ巡回 |
| Super+R / Ctrl+Alt+R | JS設定ファイルを再読み込み |
| Super+Esc / Ctrl+Alt+Esc | コンポジタ終了 (単押しEscはクライアントに転送) |

設定ファイルで `Nexus.setKeybinds([...])` を定義すると宣言表が優先される
(空配列で内蔵既定に戻る)。アクションは `spawn:<cmd>` / `close` /
`focus-next` / `focus-prev` / `reload` / `quit` / `emit:<name>`。
`emit:<name>` はJSへ `key` イベント (`{type:"key", name}`) を配送する
(Atlas等のJS駆動操作用)。XKBコードは押下時の `hotkey candidate: code=N` ログで実測できる。

## Atlas試作 (`samples/configs/atlas.js`)

起動直後はセンタータイル (ゲームのメニュー画面相当)。アプリ起動はできず、
WS作成・選択のみ。入室後にNiri的なグリッド内自由配置が始まる。
全キーCtrl+Alt (ネスト対策。実機では `["logo"]` 置換でSuper運用可)。

```bash
NEXUS_CONFIG=samples/configs/atlas.js cargo run
```

| キー | 動作 |
|---|---|
| Ctrl+Alt+M | メニュー⇔作業空間を往復 |
| Ctrl+Alt+N / D | (メニュー) WS作成 / 削除 |
| Ctrl+Alt+1..4、`[`/`]` | WS選択・切替 |
| Ctrl+Alt+-/+ | ズームアウト/イン (全体→1/2→1/4→単一セル) |
| Ctrl+Alt+O / Ctrl+Alt+G | 単一セル⇔グリッド全体をトグル (2回目で復帰。光学ズームで内容ごと縮小) |
| Ctrl+Alt+hjkl | カメラパン (作業空間のみ) |
| Ctrl+Alt+Shift+hjkl | タイル結合 (幅/高さ±1、作業空間のみ) |
| Ctrl+Alt+T/Q | 起動/閉じる (作業空間のみ) |

- グリッド寸法は画面アスペクト比に従う (8列×行数自動)。窓はセル矩形所属、範囲外は `hidden`
- 意味分区: 端末/ブラウザ/チャット/メディアをゾーンへ自動吸着、未知は可視優先仮置き＋確定時再配置
- センタータイル: 行確定メニュー (⬢ Nexus＋時刻、WS行＋新規行)。行クリックで入室・作成
- 方眼グリッドは作業空間のみ薄表示。メニュー中は全窓除外
- `xdg-decoration` を実装し常にサーバ側装飾 (`server_side`) を返す。winit系
  (Alacritty/foot 等) が自前のタイトルバーと✕ボタンを窓の上に被せてこない
- 窓上部にCompositor描画の名前欄を出す場合は `Nexus.configure({window:{titlebar:true}})`

## JS設定ファイルの例

```js
// 全ウィンドウをフルスクリーンに積む
globalThis.__nexus_on_layout = (windows, output) => {
  return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: output.w, h: output.h }));
};

// 個別トランジション指定 (省略・nullは全体設定にフォールバック)
globalThis.__nexus_on_transition = (kind, win) => {
  if (kind === "open") return { duration: 350, fade: true };
  return null;
};

Nexus.on("window-opened", (e) => {
  const ws = Nexus.windows();
  console.log(`opened id=${e.id}, now ${ws.length} window(s)`);
});

// カメラ移動後の再レイアウト要求
Nexus.on("key", (e) => { /* cam更新 */ Nexus.relayout(); });
```

- レイアウト契約: `__nexus_on_layout(windows, output, outputs)` が
  `[{id,x,y,w,h,hidden?,z?,output?}]` を返すとそれで配置。
  入力 `windows` は `[{id,x,y,w,h,active,title,appId,maximized,fullscreen,output}]`。
  未定義・失敗時はRust内蔵グリッド (gap/margin・最大化/フルスクリーン対応) にフォールバック
- `hidden:true` で除外 (id対応維持・一覧に `hidden:true` で載る。`focus`で復帰)、
  `z` 数値昇順で重ね順、含まれない窓には触らない
- `Nexus.windows()` / `Nexus.output()` / `Nexus.outputs()` は同期スナップショット、
  操作系 (`spawn`/`focus`/`closeActive`/`configure`/`setKeybinds`/`setOverlay`/
  `relayout`/`setMarks`/`sleep`/`apps.launch`ほか) はPromise
- イベント: `window-opened` (`{id,title,appId,pid,cmd}`)、`window-updated`
  (`{id,title,appId,maximized,fullscreen}`)、`window-closed` (`{id}`)、
  `key` (`{name}`)、`mark` (`{name}`)。`on()` は解除関数を返す
- `capabilities()`: `windows/spawn/layout/overlay/configure/keybinds/sleep/apps/
  theme/stats/bridge/animations/effects`
- 詳細は `docs/js-api.md` を参照

## 描画機能の設定 (`Nexus.configure`)

省略時は現状維持、未知キーは無視 (将来互換):

```js
Nexus.configure({ cursor: false }); // クライアントカーソルを描かず親カーソル表示
Nexus.configure({ animations: { duration: 220, easing: "cubic-out" } });
Nexus.configure({ effects: { shadows: true, borderWidth: 3, borderColor: "#ff5555" } });
Nexus.configure({ layout: { gap: 12, margin: 16 } });
Nexus.configure({ grid: { show: true, step: 240, color: "#ffffff", alpha: 0.08 } });
```

| キー | 既定 | 説明 |
|---|---|---|
| `cursor` | true | クライアントカーソル面を描画 |
| `overlay` | true | 内蔵HTMLオーバーレイを描画 |
| `animations.*` | — | スライド+フェード (`enabled/duration/easing/fade/slide/reduceMotion`) |
| `effects.*` | — | シャドウ (`shadows/shadowColor/shadowOpacity/shadowBlur/shadowOffsetX\|Y`)、ディム (`dim/dimStrength`)、角丸 (`radius`)、選択縁 (`borderWidth/borderColor`) |
| `layout.*` | — | 内蔵グリッドの `gap`(8)/`margin`(0) |
| `window.*` | — | 窓余白 `margin`(0)と名前欄 `titlebar`(false) |
| `grid.*` | — | 方眼グリッド (`show/step/color/alpha`)。窓の上・オーバーレイの下 |

## 画面注釈 (`Nexus.setMarks`)

```js
await Nexus.setMarks([
  { x: 100, y: 200, w: 300, h: 200, border: "#00cc66", border_width: 3, name: "ws:0" },
]);
Nexus.on("mark", (e) => { /* e.name === "ws:0" */ });
```

`border`付きは縁を描画、`name`付きはクリックで `mark` イベントを配送
(窓フォーカス・ポインタ転送は消費)。どちらもない・不正エントリは捨てる (上限32件)。

## Web UIサンプル (`samples/`)

- `samples/taskbar/`・`samples/launcher/`: ブラウザプレビュー用
  (`firefox samples/taskbar/taskbar.html`)。`mock-nexus.js` が `Nexus` APIを模倣
- `samples/configs/`: `grid`/`stack`/`cascade`/`keybinds-example`/
  `transition-example`/`effects-example`/`atlas` (JS配置集)
- `samples/mock-nexus.js`・`samples/nexus-bridge.js`: プレビュー用モックと実機ブリッジ実装

## 実画面でのWeb UI (HTTPブリッジ)

compositorは `http://127.0.0.1:3939/` でローカルHTTPブリッジを出す
(失敗時は無効化、`$NEXUS_BRIDGE_PORT` で変更可)。ブラウザをNexusの
クライアントとして動かし、実データ駆動のWeb UIを表示できる：

```bash
# 1. compositor起動 (別ターミナル)
nix develop
cargo run

# 2. ブラウザをNexusのクライアントとしてキオスク起動 (素の環境で)
env -u LD_LIBRARY_PATH WAYLAND_DISPLAY=wayland-nexus-0 firefox \
  --kiosk --no-remote --profile /tmp/nexus-ui \
  http://127.0.0.1:3939/ui/taskbar/taskbar.html
```

- `127.0.0.1` で開くと `samples/nexus-bridge.js` が実データ接続に切替
  (`file://` では従来通りモック)。参照系は直近スナップショットの
  同期返却＋SSE受信で更新する (stale-while-revalidate)
- API: `GET /api/windows /api/output /api/outputs /api/version /api/capabilities
  /api/apps /api/theme /api/stats/cpu /api/stats/memory /api/debug /events(SSE) /ui/<path>`、
  `POST /api/spawn /api/focus /api/close /api/relayout /api/launch /api/keybinds
  /api/overlay /api/configure /api/marks`
- `GET /api/debug` は最終フレームで有効な描画レイヤー
  (overlay/grid/titlebar/marks/shadow/border) を返す。窓の上に謎の帯が出る時の
  切り分けに使う
- 127.0.0.1のみ。`NEXUS_BRIDGE_TOKEN`設定時は全APIに`Authorization: Bearer <token>`必須。
  外部Originからのリクエストは403。CORSはローカルOriginのみエコー。同時64接続上限

## 動作確認

```bash
nix develop
cargo test          # 単体テスト31件 (anim/effects/js/bridge/webui/keybind)
./tests/e2e.sh      # headless統合テスト39件 (起動・spawn・装飾・メタデータ・close・API・ログ検査)
cargo run
```

```bash
# プロトコル側の検証
WAYLAND_DISPLAY=wayland-nexus-0 wayland-info
# wl_compositor / xdg_wm_base / wl_shm / wl_seat(nexus-seat-0) /
# wl_output(nexus-winit-0) / wl_data_device_manager が出ればOK (26グローバル)

# 実クライアントの検証
WAYLAND_DISPLAY=wayland-nexus-0 foot
# `new toplevel mapped` がログに出ればOK (foot警告0件)
```

## トラブルシューティング

### `EGLCreateSurface(BadAlloc)` / `BAD_SURFACE` が毎フレーム出る (解決済み)

原因: `render()` 内で `frame.finish()` 後に呼んでいた `renderer.wait(&sync)`。
`wait()` 内部の `make_current()` (サーフェスなし) がEGLウィンドウサーフェスの
状態を壊し、直後の `eglSwapBuffers` が `BAD_SURFACE` になる。
smithayは自動再作成を試みるが、Mesaが古いサーフェスを掴んだまま
`EGL_BAD_ALLOC` を返すため永久に復帰しない楔状態だった
(上流anvilのwinitバックエンドは `wait()` を呼んでいない)。

対策: `wait()` を呼ばず、`finish()` の返す `SyncPoint` は破棄する。
単一GLESバックエンドではswapが暗黙同期を提供するため問題ない。

## ロードマップ

- [x] Phase 1: Smithay最小コンポジタ + flake.nix (winit nested)
  - フォーカス管理、グリッドタイリング+キーバインド、dmabuf、クライアント描画修正
  - xdg_popup / data-device・primary-selection追従 / fractional-scale・viewporter /
    xdg-activation・single-pixel・toplevel-icon・system-bell /
    relative-pointer・idle-inhibit・presentation・content-type・alpha・
    commit-timing・fifo・foreign-toplevel-list・xdg-dialog /
    cursor-shape+テーマカーソル
- [x] Phase 2: JSランタイム基盤 (deno_core埋め込み・tokio非同期・設定ファイル・JS主導レイアウト)
- [x] Phase 3: 内蔵HTMLレンダラ+オーバーレイ、JS API拡充 (`apps/theme/stats`、宣言キーバインド、HTTPブリッジ)
  - `src/webui.rs`: div/span/p/button/h1-h4/b/strong、flex/block、gap/padding/margin、
    width/height、background、color (拡張色)、font-size、font-weight、
    border-radius、flex-grow
- [x] Phase 4.1: アニメ基盤 (`src/anim.rs`: スライド+フェード・easing・窓別指定・破棄フェードアウト)
- [x] Phase 4.2: エフェクト (`src/effects.rs`: シャドウ・ディム・選択縁、JSから全項目デザイン可)
- [x] Atlas Step 1-5: `emit:`キー動作+`key`イベント、`relayout`、タイル・カメラ・WS・
  意味分区・Marks・方眼・センタータイル=メニュー制 (`samples/configs/atlas.js`。
  Overviewは廃止、起動直後はメニューでアプリ起動不可)
- [ ] Phase 5: 実機NixOSデプロイ (DRM/udev/libseatバックエンド追加)

### 構想：タイル・ワークスペース (Atlas、決定)

2次元空間全体をグリッドとして捉え、固定サイズの枠組みを**タイル**と呼ぶ。
ユーザーはタイルにアプリを配置し、ズームイン/アウトで表示タイル量を調整し、
アプリのサイズを調整できる。タイルを表示する枠組みを**ワークスペース**と捉え、
グリッド内にいくつも配置できる。すなわち「視点移動＋アプリ配置＋サイズ調整」。
ワークスペースには名前を付け、キー切替と画面内クリックの両方で移動できる
インタラクティブな選択UIを持つ。

- タイル: 固定枠。アプリ配置・結合 (colspan/rowspan拡張)・サイズ調整の単位
- 正方グリッド (8x8)。セルは画面アスペクト比と同形で画面にフィット。
  空きフォーカスタイルのみタイル基盤 (不透明クリーム色) を表示し、
  使用中は消す (窓上の帯に見せない)
- センタータイル: 単一タイル・単一グリッドのメニュー画面。アプリ起動不可、
  WS作成・選択のみ。行確定レイアウトでMarks座標と一致させる
- ワークスペース: 名前付きカメラ `{name, cx, cy, z}`。グリッド内に複数配置可。
  メニュー行クリック・`M`キー等で入室し、Niri的自由配置が始まる。
   新規WSは中央単セル＋単一タイルから始まり、最初のTerminalが中央に入る
- ズーム: 矩形ビューポート (全体→1/2→1/4→単一セル)。セルは常に画面一面を埋める。
  `Ctrl+Alt+-`で拡大、`Ctrl+Alt++`で縮小。`Ctrl+Alt+O`は単一セル⇔全体のトグル
  (ネストでniriがSuperを横取りするためCtrl+Alt。実機ではSuperに置換可)
- タイル色分け: 方眼の市松塗り＋薄枠線 (`grid: {stepX,stepY,fill,fillAlpha}`)
- 作業空間では情報バー非表示 (オーバーレイ描画停止)。方眼のみ薄表示
- 操作: メニュー往復・名前切替・作成/削除、作業空間でパン・ズーム・結合
- 実装: `__nexus_on_layout` + `hidden`/`z` + `__nexus_on_transition` +
  `emit:<name>`キー動作。メニュー中は全窓除外、ズーム遷移は既存スライドで自動アニメ化

### 既知の不足 (footが警告する未実装protocol)

- なし (警告0件まで解消)

### 改善履歴 (2026-10レビュー対応済み)

- High: Esc単押し終了→修飾付きのみ、CORS縮小+トークン認証、カーソルpanic除去、
  パストラバーサル対策、spawn引数対応、設定リロード残留除去、popup描画確認
- Medium: アイドル時pacing、テキスト高速化、オーバーレイハッシュスキップ、
  configure差分化・pidキャッシュ、apps TTLキャッシュ、接続上限、primary-selection追従
- Low: 単一出力ヘルパー、CSS拡充、CIテスト、flake.lock運用、LICENSE、`RUST_LOG`対応

### Phase 5に向けた拡張ポイント

- `Cargo.toml` のsmithay featuresに `backend_drm, backend_udev, backend_session_libseat, backend_libinput, renderer_multi` を追加
- `flake.nix` には既に `libdrm, seatd, systemd(libudev), libinput, vulkan-loader` を含めてある
