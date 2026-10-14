# Nexus Compositor (仮称)

Web-Driven, Visual-Art Wayland Compositor powered by Rust & Web Technologies

デスクトップ全体を一つのインタラクティブなキャンバスとして、HTML/CSS/JSで操作感やデザイン自体をプログラミングできる次世代Waylandコンポジタを目指すプロジェクト。
JS単一言語で配置・アニメ・装飾・UIを即時リロードし、失敗時は内蔵フォールバックで安全に動く。

## 起動方法

```bash
# 開発環境に入る (Rust / Wayland / Mesa / weston・foot・alacritty等)
nix develop

# 起動 (親Wayland上にwinitウィンドウが開く。ソケット: wayland-nexus-0)
cargo run

# Atlas (タイル・ワークスペース試作) で起動
NEXUS_CONFIG=samples/configs/atlas.js cargo run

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

2次元グリッド＋カメラ＋名前付きワークスペースの看板配置試作。
全キーCtrl+Alt (ネスト対策。実機では `["logo"]` 置換でSuper運用可)。

```bash
NEXUS_CONFIG=samples/configs/atlas.js cargo run
```

| キー | 動作 |
|---|---|
| Ctrl+Alt+-/+ | ズームアウト/イン (可視スパン 1→2→4→8) |
| Ctrl+Alt+O | 全体表示トグル (Niriの `Super+O` 相当) |
| Ctrl+Alt+hjkl | カメラパン |
| Ctrl+Alt+Shift+hjkl | タイル結合 (幅/高さ±1) |
| Ctrl+Alt+1..4、`[`/`]` | WS切替 |
| Ctrl+Alt+N/W | WS作成/削除 |
| Ctrl+Alt+T/Q | 起動/閉じる |

- 8x8グリッド、窓はセル矩形 `{col,row,cs,rs}` に所属。範囲外は `hidden`
- 意味分区: 端末/ブラウザ/チャット/メディアをゾーンへ自動吸着、未知は螺旋配置
- センタータイル: 中央に現WS名の大文字＋下部情報バー (時刻・WS一覧・カメラ)
- 方眼グリッド (S>1で薄表示)、WS緑縁 (全体表示時)。緑縁・中央大文字の
  クリックで該当WSへ移動 (`Nexus.setMarks` + `Nexus.on("mark")`)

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
  /api/apps /api/theme /api/stats/cpu /api/stats/memory /events(SSE) /ui/<path>`、
  `POST /api/spawn /api/focus /api/close /api/relayout /api/launch /api/keybinds
  /api/overlay /api/configure /api/marks`
- 127.0.0.1のみ。`NEXUS_BRIDGE_TOKEN`設定時は全APIに`Authorization: Bearer <token>`必須。
  外部Originからのリクエストは403。CORSはローカルOriginのみエコー。同時64接続上限

## 動作確認

```bash
nix develop
cargo test          # 単体テスト29件 (anim/effects/js/bridge/webui/keybind)
./tests/e2e.sh      # headless統合テスト (起動・spawn・メタデータ・close・Stage1 API・outputs・ログ検査)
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
- [x] Atlas Step 1-4: `emit:`キー動作+`key`イベント、`relayout`、タイル・カメラ・WS・
  意味分区・螺旋・Overview・緑縁・中央タイル・方眼・Marks (`samples/configs/atlas.js`)
- [ ] Phase 5: 実機NixOSデプロイ (DRM/udev/libseatバックエンド追加)

### 構想：タイル・ワークスペース (Atlas、決定)

2次元空間全体をグリッドとして捉え、固定サイズの枠組みを**タイル**と呼ぶ。
ユーザーはタイルにアプリを配置し、ズームイン/アウトで表示タイル量を調整し、
アプリのサイズを調整できる。タイルを表示する枠組みを**ワークスペース**と捉え、
グリッド内にいくつも配置できる。すなわち「視点移動＋アプリ配置＋サイズ調整」。
ワークスペースには名前を付け、キー切替と画面内クリックの両方で移動できる
インタラクティブな選択UIを持つ。

- タイル: 固定枠。アプリ配置・結合 (colspan/rowspan拡張)・サイズ調整の単位
- ズーム: 可視スパン `S ∈ {1,2,4,8}`。`Ctrl+Alt+-`で拡大、`Ctrl+Alt++`で縮小
  (ネストでniriがSuperを横取りするためCtrl+Alt。実機ではSuperに置換可)
- ワークスペース: 名前付きカメラ `{name, cx, cy, S}`。グリッド内に複数配置可
- 操作: パン・ズーム・名前切替・結合・画面内選択肢クリックで移動
- 実装: `__nexus_on_layout` + `hidden`/`z` + `__nexus_on_transition` +
  `emit:<name>`キー動作。範囲外は`hidden`、ズーム遷移は既存スライドで自動アニメ化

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
