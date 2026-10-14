# Nexus Compositor (仮称)

Web-Driven, Visual-Art Wayland Compositor powered by Rust & Web Technologies

デスクトップ全体を一つのインタラクティブなキャンバスとして、HTML/CSS/JSで操作感やデザイン自体をプログラミングできる次世代Waylandコンポジタを目指すプロジェクト。

## Phase 1: コア基盤 (Rust + Smithay) — 現在地

- `flake.nix`: NixOS向け再現性開発環境 (Rust 1.87+ / Wayland / Mesa / libinput / weston等)
- `src/main.rs`: Smithay 0.7ベースの最小Waylandコンポジタ (winit nestedバックエンド)
  - 親Waylandセッション上にウィンドウとして起動
  - `wayland-nexus-0` ソケットで外部クライアント (Alacritty等) を受け付け
  - xdg-shell toplevelのマッピング・GLESレンダリング・簡易入力中継
  - `Esc` で終了

## 使い方

```bash
# 開発環境に入る
nix develop

# 起動 (親Wayland上でwinitウィンドウが開く)
cargo run

# 別ターミナルでクライアントを出す
WAYLAND_DISPLAY=wayland-nexus-0 alacritty
WAYLAND_DISPLAY=wayland-nexus-0 foot
```

## キーバインド (Super または Ctrl+Alt)

| キー | 動作 |
|---|---|
| Super+T / Ctrl+Alt+T | footを起動 |
| Super+Enter / Ctrl+Alt+Enter | alacrittyを起動 |
| Super+Q / Ctrl+Alt+Q | 操作中ウィンドウを閉じる |
| Super+J/K / Ctrl+Alt+J/K | フォーカスを次 / 前へ巡回 |
| Super+R / Ctrl+Alt+R | JS設定ファイルを再読み込み |
| Super+Esc / Ctrl+Alt+Esc | コンポジタ終了 (単押しEscはクライアントに転送) |

> ネスト実行時は親コンポジタ (niri等) がSuper系を横取りするため、
> Nexusウィンドウにフォーカスを当てて **Ctrl+Alt+?** を使う。
> (niriデフォルトはCtrl+Alt+T/Q/J/K/Enterを使っていないため素通しされる)
> 実機直起動 (Phase 5) ではSuper系がそのまま使える。

ウィンドウはグリッドタイリングで自動配置される (1枚→全画面、2枚→左右、4枚→2x2…)。
設定ファイルで `__nexus_on_layout` を定義するとJSが配置を決める。

## JS設定ファイルの例 (`~/.config/nexus/compositor.js`)

```js
// 全ウィンドウをフルスクリーンに積む
globalThis.__nexus_on_layout = (windows, output) => {
  return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: output.w, h: output.h }));
};

Nexus.on("window-opened", (e) => {
  const ws = Nexus.windows();
  console.log(`opened id=${e.id}, now ${ws.length} window(s)`);
});
```

## 描画機能のトグル (`Nexus.configure`)

描画に直接関わる機能は設定ファイルからON/OFFできる
(省略時は現状維持、未知キーは無視＝将来互換):

```js
Nexus.configure({ cursor: false }); // クライアントカーソルを描かず親カーソル表示
```

| キー | 既定 | 説明 |
|---|---|---|
| `cursor` | true | クライアントのカーソル面を描画する |
| `animations.*` | — | Phase 4: スライド+フェード (`enabled/duration/easing/fade/slide/reduceMotion`) |
| `layout.*` | — | 内蔵グリッドの `gap`(8)/`margin`(0) |

## Web UIサンプル (`samples/`)

compositorに組み込む前のデザイン・ロジック試作。ブラウザでそのまま開いて
プレビューでき、`samples/mock-nexus.js` がcompositor側の `Nexus` APIを模倣する。
サンプルJSはDOMガード付きのため、そのまま `NEXUS_CONFIG` に指定しても
compositor内でエラーにならない (将来のDOM描画層でそのまま動く想定)。

```bash
# ブラウザプレビュー
firefox samples/taskbar/taskbar.html
firefox samples/launcher/launcher.html

# compositor互換チェック (DOM初期化はスキップされエラーなしのはず)
NEXUS_CONFIG=samples/taskbar/taskbar.js cargo run
```

- `samples/taskbar/`: 下部タスクバー (ウィンドウボタン・時計・起動ボタン)
- `samples/launcher/`: 中央ランチャー (検索フィルタ・矢印キー操作・Enter起動)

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
  (`file://` では従来通りモック)。`Nexus.windows()` は直近スナップショットの
  同期返却＋SSE受信で更新する (stale-while-revalidate)
- API: `GET /api/windows /api/output /events(SSE) /ui/<path>`、
  `POST /api/spawn /api/focus /api/close /api/configure`
- 127.0.0.1のみ。`NEXUS_BRIDGE_TOKEN`設定時は全APIに`Authorization: Bearer <token>`必須。
  外部Originからのリクエストは403。CORSはローカルOriginのみエコー (ワイルドカードなし)

## 動作確認

```bash
nix develop
cargo test          # 単体テスト (キーバインド表など)
./tests/e2e.sh      # headless統合テスト (起動・spawn・メタデータ・close・ログ検査)
cargo run
```

```bash
# プロトコル側の検証
WAYLAND_DISPLAY=wayland-nexus-0 wayland-info
# wl_compositor / xdg_wm_base / wl_shm / wl_seat(nexus-seat-0) /
# wl_output(nexus-winit-0) / wl_data_device_manager が出ればOK

# 実クライアントの検証
WAYLAND_DISPLAY=wayland-nexus-0 foot
# `new toplevel mapped` がログに出ればOK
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

切り分けで否定済みの仮説 (参考):
- 10bitカラーフォーマット (`color_bits: 30`) — 無罪。anvilも同設定で動作する
- GPUドライバ / ソフトウェアGL / 親コンポジタ (niri・weston) — いずれでも再現した
- `submit()` のdamage引数 (`None` vs `Some`) — 無関係

## ロードマップ

- [x] Phase 1: Smithay最小コンポジタ + flake.nix (winit nested)
- [x] Phase 1.1: フォーカス管理 (pointer enter/leave、click-to-focus、activate+raise、新規ウィンドウのフォーカス獲得)
- [x] Phase 1.2: グリッドタイリング + キーバインド (Super+T/Q/J/K/Enter) + toplevel破棄処理
- [x] Phase 1.3: dmabuf対応 (`zwp_linux_dmabuf_v1` v3広告 + `bind_wl_display`)
  - GPUクライアント (alacritty等) がバッファを確保できるように
- [x] Phase 1.4: クライアント描画修正 (`on_commit_buffer_handler` の呼び忘れ)
  - `commit()` でバッファを取り込んでおらず、全クライアントが透明スキップされていた
  - 検証: footで `9 element(s)` の描画要素を確認
- [x] Phase 2.1: JSランタイム基盤 (deno_core 0.412埋め込み)
  - `src/js.rs` + `src/boot.js`: 同期op (`log/spawn/windows/closeActive/focus`) と
    window-opened/closedイベント配送。非同期opはPhase 2.x (要tokio駆動)
  - JSは `Nexus.spawn / Nexus.windows / Nexus.closeActive / Nexus.focus / Nexus.on` を使う
  - 検証: `NEXUS_JS_TEST=1 cargo run` でJS→foot起動→toplevel→JS通知の往復を確認
- [x] Phase 2.2: JS設定ファイル + JS主導レイアウト基盤
- [x] Phase 2.3: 基盤固め (開発者が自由に実装できる土台)
  - xdg_popup対応: 追跡・配置・grab・破棄掃除 (描画はWindow側が自動包含)
  - data-deviceフォーカス追従: キーボードフォーカス変更時にcopy/paste対象を更新
  - `wp_fractional_scale_manager_v1` / `wp_viewporter` グローバル広告
- [x] Phase 2.4: 残りprotocol埋め
  - `xdg_activation_v1` (要求→フォーカス移動)、primary selection、
    single-pixel-buffer、toplevel-icon、system-bell
- [x] Phase 2.5: クライアントカーソル描画 + 描画トグル機構
  - SHMカーソル面の追跡・ホットスポット・最前面描画、描画中は親カーソルを隠す
  - `Nexus.configure({cursor})` でON/OFF (第1号、将来の描画機能も同方式)
  - 検証: トグル往復・foot回帰OK。実カーソル表示は実機で要目視
- [x] Phase 2.6: 非同期op・タイマ駆動 (tokio current-thread統合)
  - メインループ内で `run_event_loop` を2ms予算ポーリング (止めない設計)
  - `Nexus.sleep(ms)` op (`#[op2(async(deferred), fast)]`)
  - 注意: deno_core 0.412はasync opを呼び出し時に即時pollするため、
    全スクリプト実行はtokioリアクタ内 (`exec` 経由) で行う
  - 検証: `NEXUS_JS_TEST=1` で sleep(150)→spawn→通知の非同期往復を確認
- [x] Phase 2.7: ニッチprotocol群
  - relative-pointer (move delta送信)、idle-inhibit、presentation-time、
    content-type、alpha-modifier、commit-timing、fifo、
    foreign-toplevel-list (タスクバー用)、xdg-dialog
- [x] Phase 2.8: cursor-shape + テーマカーソル描画
  - `wp_cursor_shape_manager_v1` 広告 (v2)。クライアントのshape要求は
    `CursorImageStatus::Named` に自動マッピング
  - XCURSORテーマ (`$XCURSOR_THEME`/`$XCURSOR_SIZE`) からアイコンを
    読み、テクスチャ化してキャッシュ (`src/cursor.rs`)。
    アニメは先頭フレームのみ (簡易実装)
  - `NexusRenderElement` enum で surface/texture 要素を統合
  - 検証: wayland-infoで26グローバル、foot警告 0件、回帰OK

- [ ] Phase 3: Web UI (タスクバー等の実制作)
- [x] Phase 3.1: 内蔵HTMLレンダラ + オーバーレイ合成 (本丸の第一歩)
  - `src/webui.rs`: html5everパース → Taffyレイアウト → tiny-skia描画
    (+cosmic-textテキスト)。Chromium級ではなくサブセット実装
  - 対応: div/span/p/button/h1-h4、display(flex/block/none)、flex-direction、
    justify-content、align-items、gap、padding、margin、width/height(px/%)、
    background(-color)、color、font-size、border-radius、flex-grow
  - 透過PixmapをGLESテクスチャ化し、ウィンドウ上・カーソル下に合成。
    再生成はdirty時＋約1秒毎 (時計更新)。`Nexus.configure({overlay})` でON/OFF
  - 検証: `NEXUS_UI_TEST=1` でPNG出力→目視 (タスクバー描画を確認)。
    GL上の色合い・実画面表示は実機で要確認
- [x] Phase 3.2: 開発者向け基盤 (JS API拡充)
  - ウィンドウメタデータ: `title`/`appId`/`pid`/`cmd` をスナップショット・
    イベント (`window-opened`/`window-updated`) に追加。pidはWayland
    credentials、cmdは `/proc/pid/exe` 由来
  - `Nexus.setOverlay(html)`: オーバーレイ内容をJS設定から差し替え
    (空で内蔵既定)。`NEXUS_UI_TEST_HTML` で描画検証可
  - `Nexus.setKeybinds([...])`: 宣言的キーバインド
    (`spawn:`/`close`/`focus-next`/`focus-prev`/`reload`/`quit`)。
    空配列でRust内蔵既定に戻る。単体テスト付き
  - `docs/js-api.md`: 正式APIリファレンス
  - `samples/configs/`: grid/stack/cascade/keybinds-example
  - `tests/e2e.sh`: headless統合テスト (7項目)。`cargo test` と併用
  - 検証: e2e全件通過、footメタデータ (`foot`/`foot`/pid) 確認
- [x] Phase 3.3: Stage 1 API (非同期化+core/apps/theme/stats)
  - 設計原則に沿い操作系をPromise化 (`spawn`/`focus`/`closeActive`/
    `configure`/`setKeybinds`/`setOverlay`/`sleep`/`apps.launch` ほか)。
    参照系 (`windows()`/`output()`) は同期スナップショットのまま
  - `on()` は解除関数を返す。`version()`/`capabilities()`/`ready()` 追加
  - `apps.list/search/categories/launch`: `.desktop` 走査 (Execの `%f` 除去・
    argv分割・シェル不経由起動)。`theme.get/on` (v1静的既定)、
    `stats.cpu/memory` (/proc直読み・非ブロック)
  - `dev.mock` 拡張 (mock-nexus.jsが新形状に追従)。HTTPブリッジにも
    `/api/version` 等9エンドポイント追加
  - 検証: 単体10件・e2e 18件通過
- [x] Phase 4.1: アニメ基盤 (スライド+フェード、easing、JS設定)
  - `src/anim.rs`: `AnimManager`+`AnimConfig`。JSは指示のみ、補間・合成はRust
  - `Nexus.configure({animations})` (`enabled/duration/easing/fade/slide/reduceMotion`)
  - `__nexus_on_transition(kind, win)` で窓別指定 (例: `samples/configs/transition-example.js`)
  - 破棄フェードアウト (unmap遅延+減衰描画)
  - `capabilities`に`animations`追加。単体テスト6件
- [x] Phase 4.2: エフェクト (シャドウ・フォーカスディム・選択縁)
  - `src/effects.rs`: シャドウ(多層角丸テクスチャ)・ディム(黒1x1引伸ばし)・
    アクティブ縁(角丸ストローク)。カスタムシェーダ不要の重ね描画方式。
    真の角丸クリップ・背景ブラーは将来
  - `Nexus.configure({effects})` でJS側からデザイン可能:
    `enabled/shadows/shadowColor/shadowOpacity/shadowBlur/shadowOffsetX|Y/`
    `dim/dimStrength/radius/borderWidth/borderColor`
    (例: `samples/configs/effects-example.js`)
  - `capabilities`に`effects`追加。単体テスト4件
- [ ] Phase 5: 実機NixOSデプロイ (DRM/udev/libseatバックエンド追加)

### 構想：タイル・ワークスペース (Atlas、決定)
2次元空間全体をグリッドとして捉え、固定サイズの枠組みを**タイル**と呼ぶ。
ユーザーはタイルにアプリを配置し、ズームイン/アウトで表示タイル量を調整し、
アプリのサイズを調整できる。タイルを表示する枠組みを**ワークスペース**と捉え、
グリッド内にいくつも配置できる。すなわち「視点移動＋アプリ配置＋サイズ調整」。
ワークスペースには名前を付け、キー切替と画面内クリックの両方で移動できる
インタラクティブな選択UIを持つ。

- タイル: 固定枠。アプリ配置・結合 (colspan/rowspan拡張)・サイズ調整の単位
- ズーム: 可視スパン `S ∈ {1,2,4(,8)}`。`Super+-`で拡大 (1→2→4)、`Super++`で縮小
- ワークスペース: 名前付きカメラ `{name, cx, cy, S}`。グリッド内に複数配置可
- 操作: パン (`Super+hjkl`)・ズーム・名前切替 (`Super+1..9`)・結合
  (`Super+Shift+方向`)・画面内選択肢クリックで移動
- 実装方針: `__nexus_on_layout` + `hidden`/`z` + `__nexus_on_transition` +
  `emit:<name>`キー動作 (JSイベント駆動)。範囲外は`hidden`、ズーム遷移は
  既存スライドで自動アニメ化。センタータイル (時計・WS作成/選択) は
  オーバーレイの延長で段階的に対話化
- 試作: `samples/configs/atlas.js` (`NEXUS_CONFIG=samples/configs/atlas.js cargo run`)
  - 8x8グリッド・カメラ・名前付きWS・結合・`key`イベント駆動・WS表示オーバーレイ
  - 意味分区 (端末/ブラウザ/チャット/メディアをゾーンへ自動吸着、未知は螺旋配置)
  - 全キーCtrl+Alt (ネストでniriがSuperを横取りするため。実機ではSuperに置換可)
  - キー: `Ctrl+Alt+-/+`ズーム、`Ctrl+Alt+O`全体表示トグル (Niriの`Super+O`相当)、
    `Ctrl+Alt+hjkl`パン、`Ctrl+Alt+Shift+hjkl`結合、
    `Ctrl+Alt+1..4`/`Ctrl+Alt+[`/`]` WS切替、`Ctrl+Alt+N/W` WS作成/削除、
    `Ctrl+Alt+T/Q`起動/閉じる
  - センタータイル: 中央に現WS名の大文字 + 下部情報バー (時刻・WS一覧・カメラ)。
    中央大文字クリックでWorkspace 1へ移動 (`Nexus.setMarks`ホットスポット)
  - 方眼グリッド: 全体表示・ズーム時 (S>1) に薄く表示
    (`Nexus.configure({grid})`。窓の上・オーバーレイの下)
  - WS緑縁: 全体表示時は各WS領域を緑縁で表示。緑縁・中央大文字の
    クリックで該当WSへ移動 (`Nexus.on("mark")`)

### 既知の不足 (footが警告する未実装protocol)

- なし (警告0件まで解消)

### 修正箇所・改善点リスト (2026-10-13レビュー)

優先度Highから着手。詳細は各ソースのコメント・ログを参照。

- [x] High: `Esc`単押しで即終了する (`src/main.rs`) → Super/Ctrl+Alt+Escのみ終了に変更済み
- [x] High: HTTPブリッジがCORS `*` + 認証なしで任意コマンド実行可 (`src/bridge.rs`) → Origin検査・CORS縮小・`NEXUS_BRIDGE_TOKEN`導入済み
- [x] High: カーソルtexture import失敗で`expect`panic (`src/cursor.rs`) → 失敗時は描画スキップに変更済み
- [x] High: `/ui/`配信のパストラバーサル検査が`..`文字列のみ (`src/bridge.rs`) → percent-decode+canonicalize検証済み
- [x] High: `spawn`が引数付きコマンドを起動できない (`src/main.rs`) → `split_argv`分割に変更済み
- [x] High: 設定リロード時に`__nexus_on_layout`が残留する (`src/js.rs`/`src/boot.js`) → リセット時に削除済み
- [x] High: popup描画の確認 → `Window::render_elements`がpopupを包含することを確認済み (smithay 0.7 `window.rs`)。対応不要
- [x] Medium: 常時フル再描画+ビジーループ (`src/main.rs`) → アイドル時約20fps pacing済み (完全なdamage追跡は将来)
- [x] Medium: テキスト描画の高速化 (`src/webui.rs`) → 矩形クリップ+不透明fast-path済み
- [x] Medium: オーバーレイを約1秒毎に無条件再生成 (`src/main.rs`) → HTMLハッシュ比較で内容不変時はスキップ済み
- [x] Medium: レイアウト毎に`send_configure`+`/proc`再読み (`src/main.rs`) → `pid/cmd`キャッシュ・差分時のみconfigure済み
- [x] Medium: `scan_apps()`が毎回FS走査 (`src/js.rs`) → 10秒TTLキャッシュ済み
- [ ] Medium: テキスト描画がピクセル毎ループ (`src/webui.rs`) → マスクblit化
- [x] Medium: 接続毎スレッド無制限 (`src/bridge.rs`) → 同時64上限済み
- [x] Medium: primary-selectionフォーカス未追従 (`src/main.rs`) → `set_primary_focus`追加済み
- [x] Low: 単一出力ヘルパー化 (`active_output`集約。マルチモニタは将来)
- [x] Low: CSSサブセット拡充 (拡張色16+・`font-weight:bold`・`b/strong`対応+単体テスト)
- [x] Low: CIテスト追加 (`webui`描画・`bridge` percent-decode/Originの`cargo test`)
- [x] Low: flake pin (`flake.lock`コミット済みで再現性確保。`nixos-unstable`追従+lock運用)
- [x] Low(一部): レイアウト入力拡充・`LICENSE`追加・`RUST_LOG`対応済み

### JS設定ファイルの詳細 (Phase 2.2)

- 解決順: `$NEXUS_CONFIG` > `./nexus.js` > `~/.config/nexus/compositor.js`
- Super/Ctrl+Alt+R で再読み込み
- レイアウト契約: `__nexus_on_layout(windows, output, outputs)` が
  `[{id,x,y,w,h,hidden?,z?,output?}]` を返すとそれで配置。
  入力`windows`は`[{id,x,y,w,h,active,title,appId,maximized,fullscreen,output}]`。
  未定義・失敗時はRust内蔵グリッドにフォールバック
- トランジション契約: `__nexus_on_transition(kind, win)` が
  `{duration?,easing?,fade?,slide?}` を返すと窓別指定 (省略は全体設定)
- `Nexus.windows()` → `[{id,...,maximized,fullscreen,hidden,output}]`、
  `Nexus.output()` → `{w,h}`、`Nexus.outputs()` → `[{name,x,y,w,h}]`
- `Nexus.configure({layout: {gap, margin}})` で内蔵グリッドの間隔・余白を調整

### Phase 5に向けた拡張ポイント

- `Cargo.toml` のsmithay featuresに `backend_drm, backend_udev, backend_session_libseat, backend_libinput, renderer_multi` を追加
- `flake.nix` には既に `libdrm, seatd, systemd(libudev), libinput, vulkan-loader` を含めてある
