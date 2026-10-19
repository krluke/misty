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
| Ctrl+Alt+1..4 | WS選択・切替 |
| Ctrl+Alt+-/+ または Ctrl+Alt+スクロール | ズームアウト/イン (全体→1/2→1/3→1/4→単一セル。フォーカスタイル基準) |
| Ctrl+Alt+O / Ctrl+Alt+G | 単一セル⇔グリッド全体をトグル (2回目で復帰。光学ズームで内容ごと縮小) |
| Ctrl+Alt+Enter | タイルを1つ追加 (単一セル表示=そのセル、縮小表示=占有領域の短い辺を1マス伸ばし、もう一方の辺を揃えて正方形に近づける。同寸なら下。全体表示中は無効) |
| Ctrl+Alt+Q | フォーカスタイルを削除 (タイルが無ければ最前面の窓を閉じる) |
| Ctrl+Alt+T | アプリ起動 (作業空間のみ) |
| Ctrl+Alt+←/→ (↑↓) | タイルのフォーカス移動 |
| Ctrl+Alt+`\` | フォーカスタイルを長辺方向へ2分割 |
| Ctrl+Alt+`[` / `]` | フォーカスタイルと縦 / 横に合成 |
| Ctrl+Alt+Shift+hjkl | 窓のサイズ (±1セル。作業空間のみ) |
| Ctrl+Alt+左ドラッグ | 窓を掴んで移動。離した位置のセルへスナップ (作業空間のみ) |

- グリッド寸法は画面アスペクト比に従う (8x8)。窓はセル矩形所属、範囲外は `hidden`
- **タイル**: グリッド上の矩形で、WSごとに保持。WSを開いた直後は未作成=非表示。
  `Ctrl+Alt+Enter` で作成し、分割/合成でレイアウトを組む。空きタイルは不透明
  クリーム色 (`#f3ebe0`)、フォーカスタイルは青枠 (`#6ea8ff`) で示す。
  **実ウィンドウと同じ形** (窓余白ぶん内側 + 同じ角丸半径 `radius`) で描くため、
  タイルの枚数・区切りが一目で分かる。窓が載っているタイルは基盤を描かない。
  タイルは本来の大きさを保持し、ズームに追従して表示領域へ収まる (例: 2x2表示の
  縦長1x2タイルは単一セル表示で1x1になり、縮小で元の1x2へ戻る)
- 例: 2x2 (グリッド数4) にズームアウトし `Enter` を2回 → 左右に縦長タイル
  (1x2) が並ぶ。片方を `\` で分割すると3枚、さらに分割で4枚。
  `[` で縦合成、`]` で横合成して戻せる
- ズーム段は 1→2→3→4→8 セル (`ZOOMS`)。**ズームのたびにフォーカスタイルを
  画面中央に表示**する
- **無限キャンバス航行**: `←→↑↓` は可視領域内でフォーカスタイルを移動する
  (カメラは動かさない)。フォーカスタイルが押下方向の可視端に接していると、
  フォーカスは据え置きでビューポートを (可視セル数−1) だけ押下方向へシフトし、
  先頭側に新たな列/行が現れ窓は反対端へ移る。画面外にタイルがあっても端では
  パン優先。1x1表示・グリッド全体表示では通常移動 (カメラはフォーカスへ追従)。
  窓フォーカス・タイルクリックは画面外へ出るときだけ追従する
- **カメラ移動でタイルはスライドする**: パンで可視域からはみ出すタイルも即時
  クリップせず、画面外へ/から同じカメラ変換で滑らかに出入りする (可視域外の
  タイルも描画マージンぶん Marks に残す)。1画面以上離れたタイルだけカリングする。
  合成タイルが境界で分割されることはない
- 拡大縮小はアニメーションし、`Nexus.configure({animations:{zoom:{...}}})` で
  時間・easing・ON/OFF を設定できる (既定 240ms / `cubic-out`)
- **カメラ移動のアニメーション**: パン/ズームでは全タイル基盤 (Marks) を
  **1つのカメラ変換でまとめて**窓と同じ時間・easingでスライドさせる (位置・
  サイズとも補間。JSが `setMarks(marks,{camera})` で前フレーム→今回の変換を渡す)。
  変換の無い構造編集 (追加/分割/合成/削除/ドラッグ/新規窓) は即時配置。
  `Nexus.configure({animations})` の `enabled`/`duration`/`easing` に従う
- カメラ移動アニメの品質は `Nexus.configure({animations:{marks}})` で切替:
  `low`=即時 / `medium`=拡縮描画 (軽量) / `high`=サイズ変化中だけ角丸を
  毎フレーム生成して等倍描画 (滑らか・滲みなし、負荷高め)。Atlas既定は `high`。
  大きなMarksは生成解像度を長辺512pxに抑え描画時に拡大し (毎フレーム生成の負荷を
  抑制)、アニメ終了後の静止フレームは等倍テクスチャで滲まずに描く。
  平行移動は共通の等倍描画
- タイル基盤の角丸は塗り・縁とも端を丸めて幅を導出し、隣接タイルの継ぎ目を揃える。
  カメラ移動 (パン) ではサイズが変わらないため、合成タイルが変形しない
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
- 見た目の契約: `__nexus_on_style(win)` が窓ごとに
  `{effects:{...}, window:{titlebar}}` を返す (レイアウト/フォーカス/タイトル変化時のみ
  JS実行、結果は窓ID単位でキャッシュ)。未定義の窓は `Nexus.configure` の全体設定へ
  フォールバック
- 操作の契約: `Nexus.setInputPolicy({clickToFocus, raiseOnClick,
  blurOnBackgroundClick, focusNewWindows, dragButton, dragMods})` で
  クリック・ドラッグ・新規窓フォーカスの振る舞いを宣言できる
- `Nexus.windows()` / `Nexus.output()` / `Nexus.outputs()` は同期スナップショット、
  操作系 (`spawn`/`focus`/`closeActive`/`configure`/`setKeybinds`/`setOverlay`/
  `relayout`/`setMarks`/`sleep`/`apps.launch`ほか) はPromise
- イベント: `window-opened` (`{id,title,appId,pid,cmd}`)、`window-updated`
  (`{id,title,appId,maximized,fullscreen}`)、`window-closed` (`{id}`)、
  `key` (`{name}`)、`mark` (`{name}`)。`on()` は解除関数を返す
- `capabilities()`: `windows/spawn/layout/overlay/configure/keybinds/sleep/apps/
  theme/stats/bridge/animations/effects/style/input-policy/input/hit-test`
- 生入力フック: `Nexus.setInputCapture({pointer,keyboard,axis,grabPointer,grabKeyboard})`
  ＋ `__nexus_on_input(ev)`。`{handled:true}` で消費、`{pass:true}` で通常処理。
  `Nexus.hitTest(x,y)` は直近レイアウトの窓/Markを返す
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
| `animations.*` | — | スライド+フェード (`enabled/duration/easing/fade/slide/reduceMotion`)、拡大縮小 (`zoom.enabled/duration/easing`)、カメラ移動品質 (`marks: low/medium/high`) |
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

`border`付きは縁を描画、`fill`付きは塗り (全窓の背後)、`radius`付きは
塗り・縁を角丸にする。`name`付きはクリックで `mark` イベントを配送
(窓フォーカス・ポインタ転送は消費)。どちらもない・不正エントリは捨てる (上限64件)。
`x/y`は負値/画面外も可 (退場アニメ用に保持)。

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
  /api/overlay /api/configure /api/marks /api/input /api/hit-test`
- `GET /api/debug` は最終フレームで有効な描画レイヤー
  (overlay/grid/titlebar/marks/shadow/border) を返す。窓の上に謎の帯が出る時の
  切り分けに使う
- 127.0.0.1のみ。`NEXUS_BRIDGE_TOKEN`設定時は全APIに`Authorization: Bearer <token>`必須。
  外部Originからのリクエストは403。CORSはローカルOriginのみエコー。同時64接続上限

## 動作確認

```bash
nix develop
cargo test          # 単体テスト49件 (anim/effects/js/bridge/webui/keybind)
./tests/e2e.sh      # headless統合テスト114件 (起動・spawn・装飾・メタデータ・close・API・ブリッジ認証・idle-notify・IME (text-input/input-method)・per-windowスタイル/入力ポリシー・生入力/ヒットテスト・UI PNG生成・Atlasタイル/航行/スライド/カメラアニメ品質・ログ検査)
cargo run
```

```bash
# プロトコル側の検証
WAYLAND_DISPLAY=wayland-nexus-0 wayland-info
# wl_compositor / xdg_wm_base / wl_shm / wl_seat(nexus-seat-0) /
# wl_output(nexus-winit-0) / wl_data_device_manager が出ればOK (27グローバル)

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
- [x] Atlas Step 6: タイル編集 (追加/分割/合成/フォーカス移動/ズーム)
  - `Ctrl+Alt+Enter`追加、`←→↑↓`フォーカス、`\`長辺分割、`[`縦/`]`横合成、
    `-/+`ズーム。WS入場直後はタイル非表示、空きタイルのみクリーム基盤を描画
- [x] Atlas Step 7: タイル基盤を実ウィンドウと同じ形に (窓余白ぶん内側＋
  同じ角丸半径)。Marksに `radius` を追加し、塗りを角丸テクスチャで描画。
  複数タイルでも区切り・枚数が一目で分かる
- [x] Atlas Step 8: タイル生成を全体表示中は無効化。タイルは本来の大きさ(base)を
  保持し、ズームに追従して表示領域へ収まる (2x2表示の縦長1x2は単一セルで1x1、
  縮小で1x2へ復帰)。生成/分割/合成時にbaseを更新
- [x] Atlas Step 9: フォーカスタイルを削除 (`Ctrl+Alt+Q`)。タイルが無ければ
  従来どおり最前面の窓を閉じる (`Nexus.closeActive()` にフォールバック)
- [x] Atlas Step 10: ズーム段に3x3を追加 (1→2→3→4→8)。ズームのたび
  フォーカスタイルを画面中央へ。Ctrl+Alt+スクロールでもズーム。拡大縮小の
  アニメーション (`animations.zoom`) を設定可能に
- [x] Atlas Step 11: 無限キャンバス航行。`←→↑↓` は可視領域内でフォーカス移動
  (カメラ固定)。可視端ではフォーカス据え置きでビューポートを (可視セル数−1)
  だけパンし、窓は反対端へ移る。1x1/全体表示は通常移動＋追従
- [x] Atlas Step 12: カメラ移動スライド。パンで可視域からはみ出すタイルも即時
  クリップせず、画面外へ/から同じカメラ変換で滑らかに出入りする (可視域外の
  タイルも描画マージンぶん Marks に残し、1画面以上離れたものだけカリング)
- [x] Atlas Step 13: カメラ移動のアニメーション。パン/ズームで全タイル基盤
  (Marks) を1つのカメラ変換でまとめて補間 (位置・サイズ)。JSが前フレーム→
  今回の変換を `setMarks(marks,{camera})` で渡す。構造編集は即時配置。
  品質 `animations.marks` (low/medium/high、Atlas既定high) を追加
- [ ] Phase 5: 実機NixOSデプロイ (DRM/udev/libseatバックエンド追加)

### 構想：タイル・ワークスペース (Atlas、決定)

2次元空間全体をグリッドとして捉え、固定サイズの枠組みを**タイル**と呼ぶ。
ユーザーはタイルにアプリを配置し、ズームイン/アウトで表示タイル量を調整し、
アプリのサイズを調整できる。タイルを表示する枠組みを**ワークスペース**と捉え、
グリッド内にいくつも配置できる。すなわち「視点移動＋アプリ配置＋サイズ調整」。
ワークスペースには名前を付け、キー切替と画面内クリックの両方で移動できる
インタラクティブな選択UIを持つ。

タイルと実ウィンドウの対応・フォーカス統合・ズーム方式の設計は
[`docs/atlas-tile-window.md`](docs/atlas-tile-window.md) を参照。

- タイル: 固定枠。アプリ配置・結合 (colspan/rowspan拡張)・サイズ調整の単位
- 正方グリッド (8x8)。セルは画面アスペクト比と同形で画面にフィット。
  空きフォーカスタイルのみタイル基盤 (不透明クリーム色) を表示し、
  使用中は消す (窓上の帯に見せない)
- センタータイル: 単一タイル・単一グリッドのメニュー画面。アプリ起動不可、
  WS作成・選択のみ。行確定レイアウトでMarks座標と一致させる
- ワークスペース: 名前付きカメラ `{name, cx, cy, z}`。グリッド内に複数配置可。
  メニュー行クリック・`M`キー等で入室し、Niri的自由配置が始まる。
   新規WSは中央単セル＋単一タイルから始まり、最初のTerminalが中央に入る
- ズーム: 矩形ビューポート (全体→1/2→1/3→1/4→単一セル)。セルは常に画面一面を埋める。
  `Ctrl+Alt+-`で拡大、`Ctrl+Alt++`で縮小、`Ctrl+Alt+スクロール`も同様。`Ctrl+Alt+O`は
  単一セル⇔全体のトグル。フォーカスタイルは常に中央に表示し、拡大縮小は
  `animations.zoom` で時間・easingを設定 (ネストでniriがSuperを横取りするため
  Ctrl+Alt。実機ではSuperに置換可)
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
- Atlas Step 6: タイル基盤の単色バッファ取込のチャンネル順を修正
  (cream `#f3ebe0` が青系に化けていた。`effects.rs::ensure_fill`)
- P1-7: `ext-idle-notify-v1` を実装。`idle-inhibit` を `set_is_inhibited` へ反映し、
  入力のたびにアイドルタイマーをリセット
- P1-6: CapsLock/NumLock/AltGr をキーバインド条件 (`mods`) に追加し、
  `Nexus.modifiers()` で現在状態を公開
- P1-9: xdg_popup の位置を出力矩形に対して `ConstraintAdjustment`
  (flip/slide/resize) で補正してから configure するよう修正
- P2: 視覚変化 (commit数・ポインタ・ウィンドウ数・dirtyフラグ・アニメ中) を検出し、
  無変化時は `render()` をスキップ。grimで無変化2枚がバイト一致、変化時は再描画を確認
- 入力修正: ポインタ座標をsurface原点基準に修正し、光学ズーム時は表示矩形で
  ヒットテスト＋バッファ座標へ逆スケール。ホイール/タッチパッドのスクロール転送を追加
- フォーカス調整: 背景クリックで全窓を非アクティブ化し、close時は最前面の残存窓へ
  フォーカス。新規窓は画面中心からスライドイン (仮配置 (100,100) のチラつき解消)
- 描画調整: 方眼グリッドを窓の背面へ。非アクティブ窓のdimを角丸クリップ
  (窓と同形の黒塗りテクスチャ。四隅の直線的なdimを解消)
- 移動/API: `Ctrl+Alt+左ドラッグ`で窓を掴み、離すと `window-drag-drop` を発行
  (Atlasが最寄りセルへスナップ)。`Nexus.blur()` を追加。タイル×窓の統合設計は
  [`docs/atlas-tile-window.md`](docs/atlas-tile-window.md)
- タイル×窓の統合: 窓はタイルの「中身」(`Tile.win`)。新規窓はフォーカスタイル
  (無ければ最寄り空き/新規1x1タイル) へ割当。`←→↑↓`とタイルクリック(`tile:<i>`mark)
  で窓フォーカスも追従。フォーカスタイルはreflow、非フォーカスは光学ズーム
- タイル合成の整合性修正: 構造操作を正準サイズ `base` で行い、単一セル表示時に
  縦合成タイルへ横合成してしまう不整合 (重なり/L字) を解消
- タイル追加の配置修正: 縮小表示では列優先で最初の空きセルを探し、その下方向の
  連続空きを縦タイル化 (従来は空の列が無いと何も追加されなかった)。既存タイルが
  ある場合は可視領域の占有 bbox の短い辺を1マス伸ばし、もう一方の辺を bbox に
  揃えて正方形に近づける (左上1x1→下1x1→右1x2、上2マス→下2x1)
- JS実行時クラッシュ修正: deno_coreアイソレートをtokioリアクタ内で生成し、
  遅延タスク (`Nexus.sleep` 等) でのabort ("V8 posted a delayed task") を解消
- ズーム強化: ズーム段に3x3を追加 (1→2→3→4→8)。ズーム・フォーカス移動のたび
  フォーカスタイルを画面中央へ。Ctrl+Alt+スクロールを `Ctrl+Alt+-/+` と等価に処理。
  サイズ変化を補間する `animations.zoom` (enabled/duration/easing) を追加し、
  ズーム/リサイズを滑らかに (遷移種別 `zoom` を `__nexus_on_transition` で上書き可)
- 無限キャンバス航行: `←→↑↓` のフォーカス移動を「可視領域内は移動、可視端では
  フォーカス据え置きでビューポートを (可視セル数−1) パン、窓は反対端へ」に変更。
  1x1/全体表示は通常移動＋追従。窓/タイルのフォーカスは画面外へ出るときだけ追従
- カメラ移動スライド: パンで可視域からはみ出すタイルも即時クリップせず、画面外へ/
  から同じカメラ変換で滑らかに出入りする (可視域外のタイルも描画マージンぶん Marks に
  残し、1画面以上離れたものだけカリング)。旧 `cameraReflow` (即時クリップ) は廃止
- カメラ移動アニメーション: パン/ズームで全タイル基盤 (Marks) を1つのカメラ変換で
  まとめて補間 (`anim.rs` の `RectAnim`/`Affine`。JSが前フレーム→今回の変換を渡す。
  構造編集は即時配置)
- P1 見た目の自由: 汎用フック経路 (`__nexus_hook`/`op_nexus_hook_result`) を追加し、
  `__nexus_on_style(win)` で窓ごとに effects (影・dim・角丸・縁) とタイトルバーを
  上書き可能に。変化時のみJSを呼び、結果は窓ID単位でキャッシュ (毎フレームJSなし)
- P1 操作の自由: `Nexus.setInputPolicy({...})` を追加。click-to-focus /
  raise-on-click / 背景blur / 新規窓フォーカス / ドラッグボタン・修飾キーを
  JSから宣言でき、ハードコードされていた入力挙動を置換

### Phase 5に向けた拡張ポイント

- `Cargo.toml` のsmithay featuresに `backend_drm, backend_udev, backend_session_libseat, backend_libinput, renderer_multi` を追加
- `flake.nix` には既に `libdrm, seatd, systemd(libudev), libinput, vulkan-loader` を含めてある

## 現状評価 (2026-10)

実測 (コード量・プロトコル面・テスト・実行ログ) に基づく自己評価。
**位置づけ: 実験的Alpha。設計は堅実だが、入力・描画ループ・安全性が実運用の阻塞点。**

| 観点 | 評価 | 根拠 |
|---|---|---|
| アーキテクチャ | ◎ | JS駆動設定＋HTTPブリッジで挙動を1ファイル (`nexus.js`) に記述できる |
| プロトコル実装量 | ○ | 30+を委譲。IME (text-input-v3 + input-method-v2) 対応。layer-shell/screencopy/xwayland/session-lock/explicit-sync が欠落 |
| ウィンドウ管理 | △ | 配置はJS委託。フォーカス追従・窓巡回・WS毎窓集合・フロート・常に前面が無い |
| 入力 | ○ | ポインタ座標をsurface原点基準に修正し、光学ズーム時は表示矩形でヒットテスト＋バッファ座標へ逆スケール。ホイール/タッチパッドのスクロール転送 (Ctrl+Alt同時押下時はズーム)。キー自動繰り返し、Caps/Num/AltGr。生入力フック＋グラブ (`setInputCapture`/`__nexus_on_input`) と `hitTest`。**IME (text-input-v3 + input-method-v2) 対応＝任意言語入力可**。タッチ/ペン/ジェスチャーは無し |
| 描画性能 | △ | 変化検出で無変化時は描画スキップ (P2)。要素単位damage・vsyncは未対応、pixmapはCPU生成 |
| 安定性/防御 | ○ | 非テストコードの `unwrap/expect` 撤廃済。ブリッジは既定 unix socket＋トークン必須 |
| テスト | ◎ | 単体49＋e2e 114 (Atlasタイル/航行/スライド/カメラアニメ・タイル×窓・per-windowスタイル/入力ポリシー・生入力/ヒットテスト・UI PNG生成・idle-notify・キーボード状態・ポインタ座標変換含む)。CI (`.github/workflows/ci.yml`) あり |
| 構造 | △ | `NexusState` 82フィールドのゴッドオブジェクト、`main.rs` 4,000行超にWM/描画/設定が同居 |

**要約**: 「設計 (作曲) は良いが実運用 (演奏) が未達」。特に**入力**と**描画ループ**が
実機デプロイ (Phase 5) の前に必ず塞ぐべき項目。

### 次期優先項目と状態 (2026-10 レビュー)

自由度 (見た目・空間配置・操作体型) を上げるための優先項目。状態を実測で記載する。

| # | 項目 | 状態 | 内容・ブロッカー |
|---|---|---|---|
| A | 生入力イベント＋モード/グラブ＋ヒットテスト | 完了 | `Nexus.setInputCapture` で key/pointer/axis を `__nexus_on_input` へ配送。`{handled}` で消費、`grabPointer`/`grabKeyboard` で既定消費。`Nexus.hitTest`、`POST /api/input`・`/api/hit-test` |
| B | DRM/libinput/session バックエンド (実機) | ブロック | `input`/`udev`/`libseat` がCargoキャッシュ未取得＋`crates.io` 遮断 (403) でビルド不可。ネットワーク開放後に着手 |
| C | layer-shell / IME / screencopy / xwayland | IME完了 / 他未着手 | **IME (text-input-v3 + input-method-v2) 実装済＝任意言語対応**。候補ウィンドウ追従描画・`/api/ime`。残りは layer-shell > screencopy > xwayland (xwaylandは実行環境依存) |
| D | 描画: 要素単位 damage / シェーダ・マテリアル / blur・clip | 一部 | 無変化スキップ・pixmapキャッシュ済。per-window effects で blur の一部。要素damage・カスタムシェーダ・clip は未着手 |
| E | `main.rs` 分割・マルチ出力・配置制約 | 未着手 | `NexusState`/`main.rs` が巨大。マルチ出力は winit 単一ウィンドウのバックエンド制約で不可 (DRM移行後) |
| F | CI ＋ ピクセル/入力 e2e | 完了 | `.github/workflows/ci.yml` (nix develop＋weston headless)。e2e に生入力・ヒットテスト・UI PNG 生成検証を追加 |

## 改善ロードマップ

各段階に完了条件 (DoD) を付す。P0は安全のため即着手。

### P0: 安全・クラッシュ防止 (1〜2週間)

| # | タスク | 対象 | DoD | 状態 |
|---|---|---|---|---|
| P0-1 | `Origin` 検査を完全一致化。`contains` 廃止 | `bridge.rs` | `http://evil.com/?x=127.0.0.1` が403 | 完了 |
| P0-2 | ブリッジを既定で unix socket (0600)＋状態変更系トークン必須化 | `bridge.rs` | トークン無しで `spawn/close/...` が403 | 完了 |
| P0-3 | `expect/unwrap` 撤廃 (特に `html parse failed`) | `webui.rs` 他 | 不正HTMLでもパニックしない | 完了 |
| P0-4 | キー自動繰り返し対応 (押下フラグ＋タイマーで合成) | `main.rs` `HeldHotkey` | 押しっぱなしでWS移動が連続 | 完了 |
| P0-5 | `thread::sleep` を calloop の dispatch タイムアウトへ置換 | `main.rs` メインループ | sleepを廃止し入力レイテンシを低減 | 完了 |
| P0-6 | 設定リロード時にRust側状態を明示初期化 | `js.rs`/`main.rs` `reset_applied_state` | リロードで古いキー割当/マークが残存しない | 完了 |
| P0-7 | `/api/*` の監査ログ (呼び出し元・引数) と rate limit | `bridge.rs` 全体 | spawn/launch/overlay が全て記録される | 完了 |

### P1: 本物のデスクトップ環境化 (1〜2ヶ月)

| # | タスク | 状態 |
|---|---|---|
| P1-1 | text-input-v3 + input-method-v2 実装 (任意言語のIME) | 完了 |
| P1-2 | 日本語フォント/合成テキストの再描画経路 | |
| P1-3 | フォーカス管理 (focus_follows_mouse、窓巡回、raise_on_click) | |
| P1-4 | WS毎の窓集合・復元 (現状WS切替はカメラ移動のみ) | |
| P1-5 | フロート窓 (自由移動・最小化・常に前面) | |
| P1-6 | CapsLock/NumLock/AltGr のキーボード状態管理 | 完了 |
| P1-7 | アイドル/画面消灯防止 (`inhibitors` が書かれるだけで未使用) | 完了 |
| P1-8 | かな/英数切替などのキーsymbol反映 | |
| P1-9 | xdg_popup 位置解決の完全化 | 完了 |
| P1-10 | ポインタ座標の修正 (surface原点)・光学ズーム逆スケール・スクロール転送 | 完了 |
| P1-11 | フォーカス/描画の一貫性 (背景クリックで非アクティブ化、close時フォーカス移動、開くアニメを画面中心に、グリッド背面化、角丸dim) | 完了 |
| P1-12 | タイルスナップ式ドラッグ移動 (`Ctrl+Alt+左ドラッグ`→`window-drag-drop`) と `Nexus.blur()` | 完了 |
| P1-13 | タイル×窓の統合 (窓はタイルの `win`、割当/フォーカス同期/reflow-optical/`tile:<i>` mark) | 完了 |
| P1-14 | 生入力フック＋グラブ (`setInputCapture`/`__nexus_on_input`/`hitTest`/`/api/input`/`/api/hit-test`) | 完了 |

### P2: 描画性能・体験 (1〜2ヶ月、P0-5と同時進行)

| # | タスク | 状態 |
|---|---|---|
| P2-1 | damage tracking / 部分再描画 | 一部 (無変化時は描画スキップ。要素単位damageは未対応) |
| P2-2 | calloop + vsync (PresentationFeedback 利用) | |
| P2-3 | overlay/grid pixmap の再生成を変更時のみに | 完了 (dirty/hashキャッシュ) |
| P2-4 | テクスチャキャッシュのキー改善 (タイトル本文をキーから除去) | |
| P2-5 | O(n²) 除去 (`window_by_id`/`refresh_snapshot`/`is_closing` の逆引き) | |
| P2-6 | レイアウト時のJSラウンドトリップを1回にバッチ化 | |
| P2-7 | `/api/debug` のJSON生成をプレビュー時のみに | |
| P2-8 | `space.elements().cloned()` を1フレーム1回へ | |
| P2-9 | `tracing` 既定を WARN へ、ホットパスの INFO 削除 | |

### P3: マルチMonitor・出力 (1ヶ月)

- 複数output対応 (現状 `active_output()` が単一前提)
- 出力ごとのスケール/回転/独立WS、`xdg-output` の完全実装

### P4: 実機デプロイ / Wayland on DRM (1〜2ヶ月)

- `backend_drm` + libseat/udev (Phase 5)
- `session-lock` (ロック画面)、greeter の分離

### P5: 出荷準備 (1ヶ月)

- ブリッジ認証のデフォルト有効化
- CI導入 (完了: `.github/workflows/ci.yml`。`nix develop` 下で `cargo test`＋headless weston 上の e2e)
- Clippy/fmt gate (完了: CI で `cargo fmt --check` と `cargo clippy -- -D warnings` を実行)
- README の記述を実態に合わせる (虚記載の削除)

## 改善案リスト (分野別)

### A. 入力・IME
1. text-input-v3 (compose/preedit/commit) 実装 — IME対応に必須
2. キー自動繰り返し (押下＋タイマー合成)
3. Caps/Num/Scroll ロック状態の管理と修飾キー状態機械
4. タッチ/ペン入力とタッチスクロール慣性
5. 画面端スワイプ (WS切替/Overview)、3本指/4本指ジェスチャー
6. pointer-constraints の活用 (locked-pointer)
7. キーボード焦点の追従ポリシー (`focus_new_windows`)
8. IME候補ウィンドウの配置

### B. 描画・性能
9. damage-based 部分再描画
10. calloop + frame pacing (sleep禁止)
11. ピクセルフォーマット/Alpha Mode の明示 (Opaque/Prefer)
12. シャドウ/縁のキャッシュキー安定化 (サイズでなく角丸radius基準＋LUT)
13. オーバーレイを変更時のみ再生成 (GPU texture化)
14. タイトル描画をフォントアトラス化 (タイトル本文をキーにしない)
15. マルチMonitor時の出力別renderパス
16. `OverlayMode`/`lastMode` のリファクタ
17. `closing` を Vec→HashSet 化、per-frame線形走査の排除

### C. ウィンドウ管理
18. フロート窓/最小化/常に手前
19. alt-tab相当の窓巡回 (候補は `apps.list` を利用)
20. WS毎の窓集合・復元
21. override-redirect / 親追従popup
22. min/max size・aspect制約の適用
23. 窓のwatchdog (kill/oom監視)
24. xdg-toplevel transaction frame 対応 (複数surface同時アニメ)
25. app icon (xdg_toplevel_icon) の描画利用

### D. プロトコル追加
26. text-input-v3 / input-method (最重要)
27. wlr-layer-shell (パネル/dock/通知)
28. wlr-screencopy (正当な画面キャプチャ手段)
29. data-control (アプリ間コピペ)
30. xdg-output 完全版
31. linux-dmabuf v3 + explicit sync
32. tearing-control
33. security-context / ext-session-lock-v1
34. wl-color-management (HDR/正確色)
35. presentation-time の completeイベント送出
36. xdg-foreign 系

### E. 配布・運用
37. systemd user unit + 自動起動
38. 単体実行可能な portable バイナリ
39. flake.lock 固定＋再現ビルド (CIでnix build)
40. journald 統合とログローテーション
41. Verbosity の実行時切替 (reload)
42. 設定バリデータ (syntax error時のfallback明示)
43. クラッシュレポート (panic時のlog/core保存)

### F. 安全性
44. unix socket + トークン必須をデフォルトに
45. spawn/launch の allow-list または明示確認
46. Origin 完全一致 + Host header 検証
47. `/ui/` のパストラバーサル再監査
48. ブリッジAPIのschema validation (型強制)
49. 接続数上限のper-IP化、SSEクライアントのリーク防止
50. loopback バインドの強制 (`0.0.0.0` 拒否)

### G. テスト・品質
51. CI導入 (README記載と実態の乖離を解消)
52. ピクセル回帰テスト (`NEXUS_UI_TEST` をe2eに組込、PNG比較)
53. 入力e2e (合成キーでのキー押下テスト)
54. 負荷テスト (50窓同時commit、巨大バッファ、slow client)
55. ファズ (不正protocolメッセージ、壊れたdmabuf)
56. Clippy `-D warnings` gate
57. `/api/stats` に frame/paint time、texture数を追加
58. 配置アルゴリズムのproperty test (矩形非重複の保証)

### H. 構造・設計
59. `main.rs` を `wm/`, `input/`, `render/`, `ipc/`, `config/` に分割
60. `NexusState` をサブステートへ分割
61. `window_by_id` を `HashMap<u32, WlSurface>` に
62. `bridge.rs` を独立クレート化
63. エラー型の統一 (`RenderError` → `CompositorError`)
64. `refresh_snapshot` と `layout_step` の重複JSON生成を単一関数化
65. `#[allow(dead_code)]` 13箇所の握りつぶしを設計で解消
66. 未使用の `TableseatHandler`/`commit_timing_state`/`overlay_tex_size` 削除
67. `use_system_lib` のバージョン差異テスト

### I. Atlas固有のUX
68. タイルのツールチップ (ホバーでタイトル・アイコン)
69. ドラッグ&ドロップでタイル移動
70. 端スナップで colspan/rowspan 自動拡張
71. Pan時の隣WSゴースト表示
72. メニューでのアプリ検索
73. タイル状態 (空き/使用中/閉じた) の視覚表現
74. WS移動の継続的アニメーション
75. タイル結合/分割のガイド表示
76. CPU/RAM/バッテリーのタイル埋込 (`stats.*` 利用)

### J. 観測可能性
77. `/api/debug` 拡張 (frame時間、texture数、cache hit/miss、layer境界)
78. Performance overlay (F3でFPS/layer queue表示)
79. レイアウトInspector (JS指示と最終配置のdiff表示)
80. tracing の構造化出力 (OpenTelemetry/JSON) とjournald連携

## 推奨着手順 (1スプリント単位)

```
Sprint 1 (安全・体感):  P0-1,2,3,4,5,6,7
Sprint 2 (速さ):        P2-1(部分), P2-5, P2-7, P2-9
Sprint 3 (日本語):      P1-1 (text-input), P1-6
Sprint 4 (WM本質):      P1-3,4,5, P2-3
Sprint 5 (出荷準備):    P4, P5(CI), README実態合わせ
```

費用対効果の高い順:
1. **P0-5** (sleep→calloop): レイテンシ/電力を一括改善
2. **P1-1** (IME): 日本語入力を解決し実用性を一段引き上げる
3. **P2-1** (damage): 発熱/電力の根本改善

## 現時点では不要なもの

- 3D/美麗エフェクト (blur等): CPU raster化がボトルネックのためP2が先
- Rustプラグイン機構: JSで十分、費用対効果が低い
- XWayland互換: 実装が巨大、純Wayland前提で問題なし
- 汎用WMの完全再現: niri/Swayと競わず、JS駆動＋空間認知 (Atlas) に特化
