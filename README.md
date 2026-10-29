# Nexus Compositor (仮称)

Web-Driven, Visual-Art Wayland Compositor powered by Rust & Web Technologies

デスクトップ全体を一つのインタラクティブなキャンバスとして、HTML/CSS/JSで
操作感やデザイン自体をプログラミングできるWaylandコンポジタ。
JS単一言語で配置・アニメ・装飾・UIを即時リロードし、失敗時は内蔵フォールバックで安全に動く。

## 起動方法

```bash
# 開発環境 (Rust / Wayland / Mesa / weston・foot・alacritty・swaybg等)
nix develop

# 起動 (親Wayland上に実画面大で開く。ソケット: wayland-nexus-0)
# 既定は Atlas 標準モード (端末＝タイル・方眼・フォーカス枠)。設定が無くても内蔵。
cargo run

# 明示指定の例
NEXUS_CONFIG=samples/configs/standard.js cargo run  # 最小タイリング + 外部ランチャー
NEXUS_CONFIG=samples/configs/grid.js cargo run      # 単純グリッド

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
| `NEXUS_BRIDGE_PORT` | HTTPブリッジのポート (既定3939) |
| `NEXUS_BRIDGE_TOKEN` | 設定時は状態変更系APIに `X-Nexus-Token` / `Authorization: Bearer` 必須 |
| `NEXUS_BRIDGE_INSECURE` | `1` で認証を無効化 (テスト専用) |
| `NEXUS_NO_FULLSCREEN` | `1` で起動時フルスクリーン要求を無効化 |
| `NEXUS_NO_XWAYLAND` | `1` でXWayland起動を無効化 (既定は `Xwayland` がPATHにあれば有効) |
| `NEXUS_SCALE` | 出力のフラクショナルスケール (既定 `1.0`、0.5〜4.0)。入力座標も自動変換 |
| `NEXUS_REFRESH` | winit: 出力リフレッシュレートHz (既定 `60`)。DRM: 優先するモードのHz (無ければ実モード) |
| `NEXUS_BACKEND` | `winit` / `drm` / `auto` (既定 `auto`)。`auto`は親ディスプレイ無し+`/dev/dri/card*`でDRM (単一出力) |
| `NEXUS_DRM_DEVICE` | DRMバックエンドで使う `/dev/dri/cardN` を明示 (既定: udevのprimary GPU) |
| `NEXUS_DPMS_TIMEOUT` | DRM: 無操作で画面を消すまでの秒数 (既定 `300`、`0`で無効)。入力で復帰 |
| `NEXUS_TILES_ONLY` | Atlas: `1` でタイル追加を空タイルのみにする (タイリング確認用) |
| `NEXUS_TILE_TERM` | Atlas: タイルに載せる端末コマンド (既定 `foot`) |
| `NEXUS_SUPER` | Atlas: `1` でキーバインドを Ctrl+Alt から Super(logo) に切替 (実機用) |
| `NEXUS_JS_TEST` | `1` でJS→foot起動の非同期往復テスト |
| `NEXUS_SESSION_RESTORE` | `1` でセッション復元を有効化 (起動argv/フラグを自動保存、次回起動時に再実行) |
| `NEXUS_SESSION_FILE` | セッションJSONの保存先 (既定 `$XDG_STATE_HOME/nexus/session.json`) |
| `NEXUS_UI_TEST` / `NEXUS_UI_TEST_HTML` | 内蔵HTMLレンダラのPNG出力テスト |
| `RUST_LOG` | ログレベル (例: `RUST_LOG=warn cargo run`) |
| `XCURSOR_THEME` / `XCURSOR_SIZE` | 名前付きカーソルのテーマ・サイズ |

### 設定ファイルの解決順

`$NEXUS_CONFIG` > `./nexus.js` > `~/.config/nexus/compositor.js`。
`NEXUS_CONFIG` を明示した場合は他へフォールバックしない (存在しなければ警告して
設定なし。一時的な消失では既定設定へ戻さず前回のまま維持する)。
`Super/Ctrl+Alt+R` で再読み込み (購読と `__nexus_on_layout` はリセットされる)。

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

> 既定の `samples/configs/atlas.js` は上表を独自表で**置き換える**
> (Ctrl+Alt+矢印でフォーカス、`Ctrl+Alt+Enter`=端末タイル追加、`Ctrl+Alt+M`=メニュー、
> `Ctrl+Alt+T`=foot起動 など)。上の表は「JSがキーバインドを設定しない場合」の
> Rust内蔵既定。Atlasを実機でSuper運用するには `NEXUS_SUPER=1` を設定する。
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

## 最小構成 (`samples/configs/standard.js`)

任意の最小構成 (`NEXUS_CONFIG=samples/configs/standard.js`)。**Compositorは最小限**で、
ランチャー等は外部クライアントに委譲する (バーは搭載しない)。開いた窓は正方形に
近い格子へ自動タイル配置される。既定は Atlas 標準モード (`atlas.js`)。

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

## Atlas試作 (`samples/configs/atlas.js`)

起動直後はセンタータイル (メニュー画面)。入室後に2次元グリッド内で自由配置。
全キーCtrl+Alt (ネスト対策)。**実機は `NEXUS_SUPER=1` で Super 運用に切替**。

| キー | 動作 |
|---|---|
| Ctrl+Alt+A | アプリランチャー (外部 wofi `--show drun`) |
| Ctrl+Alt+M | メニュー⇔作業空間 |
| Ctrl+Alt+N / D | (メニュー) ワークスペース作成 / 削除 |
| Ctrl+Alt+1..4 | ワークスペース選択 |
| Ctrl+Alt+-/+ / スクロール | ズーム (全体→1/2→1/3→1/4→単一セル) |
| Ctrl+Alt+O / G | 単一セル⇔グリッド全体 |
| Ctrl+Alt+Enter | 端末タイル追加 (foot。`NEXUS_TILE_TERM` で変更) |
| Ctrl+Alt+Shift+Enter | 空タイル追加 (タイリング確認用) |
| Ctrl+Alt+←→↑↓ | タイルのフォーカス移動 (可視端で無限キャンバスをパン) |
| Ctrl+Alt+`\` / `[` / `]` | 長辺分割 / 縦合成 / 横合成 |
| Ctrl+Alt+Shift+hjkl | 窓サイズ (±1セル) |
| Ctrl+Alt+左ドラッグ | 窓を掴んで移動、離した位置のセルへスナップ |

標準では**タイルは端末そのもの**で、`Ctrl+Alt+Enter` が端末を起動してその
区画へ載せる。分割すると両区画に端末が載り、`Ctrl+Alt+Q` で端末ごと区画を削除。
方眼は表示し、フォーカス中の端末は青枠で示す (空きタイルの基盤塗りはしない)。
出現は即時、移動/レイアウトはタイル同様にアニメーション、全体表示 (`Ctrl+Alt+O`)
は端末をミニチュア表示 (文字ごと縮小)。合成 (`Ctrl+Alt+[`/`]`) はフォーカス中の
端末が残り、相手側の端末は閉じる。**フロート窓 (ダイアログ等) はタイルに載せず**、
**全画面/最大化は出力全体を専有**する。タイリングそのものを確認したいときは
`NEXUS_TILES_ONLY=1` で起動すると空タイル＋基盤の従来モードになる (個別には
Ctrl+Alt+Shift+Enter)。詳細設計は
[`docs/atlas-tile-window.md`](docs/atlas-tile-window.md)。

## Web UIサンプル (`samples/`)

- `samples/taskbar/`・`samples/launcher/`: ブラウザプレビュー用
  (`firefox samples/taskbar/taskbar.html`)。`mock-nexus.js` が `Nexus` APIを模倣
- `samples/configs/`: `standard`/`grid`/`stack`/`cascade`/`keybinds-example`/
  `transition-example`/`effects-example`/`input-example`/`atlas`
- `samples/nexus-bridge.js`: 実機ブリッジ実装 (127.0.0.1で実データ接続)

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
  /api/apps /api/theme /api/stats/cpu /api/stats/memory /api/stats/frame
  /api/state /api/config /api/errors /api/debug /api/ime /api/layers
  /api/marks /events(SSE) /ui/<path>`
- `POST`: `/api/spawn /api/focus /api/close /api/relayout
  /api/launch /api/keybinds /api/overlay /api/configure /api/marks /api/input
  /api/hit-test /api/emit /api/eval /api/config/validate /api/errors/clear
  /api/window/flags /api/window/rules /api/workspace`
- 127.0.0.1のみバインド。外部Originは403。CORSはローカルOriginのみエコー。
  同時64接続＋レート制限 (認証通過後のみ課金)。トークンはヘッダ
  (`X-Nexus-Token` / `Authorization: Bearer`) で渡す (`?token=` は不可)。
  読み取り系GETと`/events`はCookie (`nexus_token`) も許容 (EventSource用)。
  `/ui/<path>` の静的配信はトークン不要。ヘッダ各行8KiB・合計64KiB、
  本文1MiB (超過は413)。SSEは同時16接続まで (超過は503)。
  `$XDG_RUNTIME_DIR/nexus-bridge.sock` (unix, 0600) も提供。親ディレクトリが
  本人専用 (0700相当) ならunix接続はトークン省略で信頼する。
  `NEXUS_BRIDGE_INSECURE=1` でトークン不要 (開発専用)。トークンを生成できない
  場合 (乱数源異常) はTCPを起動しない。

## 実機DRMバックエンド (単一出力)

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
- 最初の接続済みコネクタ1つだけを駆動する (ホットプラグ・複数出力は未対応)。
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

### 旧ノート実機テスト (Tiger Lake / iris の例)

検証機の例: Fujitsu FMVWE3U27 (i3-1115G4 / Intel UHD Graphics / 4GB RAM /
1920x1080 / UEFI)。Tiger Lake は Mesa `iris` で GLES 3.2 に対応するため、
DRM/GBM/EGL の実機検証に適している。

1. 既存NixOSを再利用する場合も、SSH・`video`グループ・flakesを有効化する。
2. 現機で release ビルドし、同一commitのリポジトリへバイナリを配置する。
3. 旧機では `nix develop .#runtime` で実行用closureのみ取得する
   (rustc/cargoを含まない)。
4. Ly等のDMを止め、物理TTYでスモークを実行する。SSHはログ閲覧と
   ブリッジAPI専用 (logindはSSHセッションにseatを割り当てない)。
5. 安定後、Lyのログイン画面にNexusを追加する (下記)。

```bash
# 現機
nix develop --command cargo build --release --locked --features drm
scp target/release/nexus-compositor luke@192.168.3.3:~/Compositor/target/release/

# 旧機 (物理TTY)
sudo systemctl stop display-manager
cd ~/Compositor
nix develop .#runtime --command env \
  NEXUS_DRM_DEVICE=/dev/dri/card1 \
  NEXUS_DRM_SMOKE_BIN=$PWD/target/release/nexus-compositor \
  NEXUS_DRM_REQUIRE=1 ./scripts/drm-smoke.sh > /tmp/nexus-smoke.out 2>&1
cat /tmp/nexus-smoke.out
./scripts/nexus-session.sh
```

`card0` が simpledrm、`card1` が i915 の構成では
`NEXUS_DRM_DEVICE=/dev/dri/card1` を明示する。`scripts/report-spec.sh` で
モデル/GPU/コネクタ/render nodeを確認できる。

DRM起動中はコンポジタがTTYを占有し、スモークの `PASS/FAIL` が見えなくなる。
上記のように `> /tmp/nexus-smoke.out 2>&1` でファイルへ逃がし、終了後に `cat` する
(`scripts/drm-smoke.sh` 自身も `/tmp/nexus-drm-smoke-result.*.log` に同内容を残す)。
スモークは既定で `samples/configs/grid.js` を使う (既定configのAtlasはメニュー画面で
窓を隠すため「spawn foot が可視」を検証できない)。上書きは `NEXUS_CONFIG` で。

`fish` では `VAR=値 cmd` が使えないため `env VAR=値 cmd` か
`set -x VAR 値` を使う。`nix develop` 内はNix storeの `systemctl` がPATH先頭に
来ることがある。DM操作はシェルを抜けるか `/run/current-system/sw/bin/systemctl` を使う。

`WARN Unable to become drm master, assuming unprivileged mode` が出る場合は、
停止したDMの旧セッションが残っている。`loginctl list-sessions` で確認し
`loginctl terminate-session <ID>` で終了してから再実行する。

Lyへ追加する場合 (NixOS):

Lyは `${sessionData.desktops}/share/wayland-sessions` を読むため、
`services.displayManager.sessionPackages` に `.desktop` を追加する
(NixOSの型検査で `passthru.providedSessions` が必要):

```nix
services.displayManager.sessionPackages = [
  # リスト内の関数適用は丸括弧で囲む (囲まないと2要素に分解される)
  ((pkgs.runCommand "nexus-session" { } ''
    mkdir -p $out/share/wayland-sessions
    cat > $out/share/wayland-sessions/nexus.desktop <<EOF
    [Desktop Entry]
    Name=Nexus
    Comment=Web-driven Wayland compositor
    Exec=${pkgs.writeShellScript "nexus-session-exec" ''
      export PATH=/run/current-system/sw/bin:$PATH
      export NEXUS_DRM_DEVICE=/dev/dri/card1   # 単一GPU機では省略可 (udev primary)
      exec /home/luke/Compositor/scripts/nexus-session.sh
    ''}
    Type=Application
    DesktopNames=Nexus
    EOF
  '').overrideAttrs (_: {
    passthru.providedSessions = [ "nexus" ];
  }))
];
```

`providedSessions` は必須で、`.desktop` のベース名 (`nexus`) と一致させる
(`sessionPackages` の型が `passthru.providedSessions` を検査する)。

`sudo nixos-rebuild switch` 後、Lyの一覧に Niri と Nexus が並ぶ。
`nexus-session.sh` は `NEXUS_BACKEND=drm` を設定して起動する。Super運用に
する場合は `Exec` を `env NEXUS_SUPER=1 /home/luke/Compositor/scripts/nexus-session.sh`
のようにする。

現時点の制限:

- 単一出力・単一GPU。出力の抜き差し (ホットプラグ) は未対応。
- HWカーソルプレーンは使わず、カーソルはソフトウェア描画。
- direct scanout / dmabuf feedback / explicit sync は未対応
  (screencopy はDRM経路にも接続済みで `grim` が使える)。
- CIではコンパイル/lintのみ検証し、実機描画は検証しない
  (VM/vkmsの自動化はロードマップ Phase 6)。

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

未検証: サスペンド/蓋、マルチ出力、明示的なexplicit-sync/dmabuf feedbackの
ネゴシエーション (描画自体はGLクライアントで確認済み)。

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
を検証する (現状 198 項目)。CIは `.github/workflows/ci.yml`
(fmt/clippy/test/e2e)。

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
| コア | `wl_compositor` `wl_subcompositor` `wl_shm` `wl_seat` `wl_output` `wl_data_device` `primary-selection` |
| shell | `xdg_wm_base` (装飾=server-side固定) `xdg_popup` `xdg-activation` `xdg-decoration` `xdg-dialog` `xdg-toplevel-icon` `xdg-system-bell` `xdg-foreign-v2` |
| 入力 | `wl_pointer/keyboard` `wl_touch` `relative-pointer` `pointer-constraints` (locked/confined) `keyboard-shortcuts-inhibit` `pointer-gestures` (疑似入力で発火可) `tablet`(無) |
| IME | `zwp_text_input_manager_v3` `zwp_input_method_manager_v2` (候補ウィンドウ追従) |
| 表示 | `wlr-layer-shell` `wp-tearing-control-v1` `fractional-scale` `viewporter` `presentation-time` `content-type` `alpha-modifier` `commit-timing` `fifo` `single-pixel-buffer` `cursor-shape` |
| dmabuf | `zwp_linux_dmabuf_v1` (explicit-sync/feedback は無) |
| 選択 | `wl_data_device` `primary-selection` `zwlr-data-control-v1` `ext-data-control-v1` (クリップボードマネージャ向け) |
| セッション | `idle-inhibit` `ext-idle-notify-v1` `ext-session-lock-v1` |
| サンドボックス | `wp-security-context-v1` (専用ソケット経由で接続する隔離クライアント) |
| キャプチャ | `zwlr-screencopy-v1` (wl_shmのみ。grim等) |
| トップレベル | `ext-foreign-toplevel-list-v1` |
| X11 | `Xwayland` + `xwayland-shell-v1` (X11クライアントを通常窓として統合。クリップボード/Primaryを双方向ブリッジ) |
| 未実装 | `image-copy-capture` `drm-lease` `color-management` `ext-input-capture` |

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
  オーバーレイ。ウィンドウ内容は commit で更新。**部分再描画・explicit-sync・
  GPUテキストは無し** (winit はスワップチェーンを保持しないため全面描画のまま)。
- **WM**: 配置はJS委託＋内蔵グリッド (排他ゾーン反映)。フォーカス巡回・click-to-focus・
  ドラッグ移動・最大化/フルスクリーン。`Nexus.setWindowFlags` でフロート
  (ドラッグ移動/右ドラッグリサイズを保持)/最小化/常に前面/所属ワークスペースを指定でき、
  `Nexus.setWorkspace` で表示集合を切り替える。

## 現状評価 (2026-10)

実測 (コード量・プロトコル面・テスト・実行ログ) とコード/設定レビューに基づく自己評価。
**位置づけ: 実験的Alpha。設計思想は堅実でプロトコル面は広いが、daily driver には
マルチ出力・入力設定・電源/運用・セキュリティ既定値の穴が残る。**

| 観点 | 評価 | 根拠 |
|---|---|---|
| アーキテクチャ思想 | ◎ | JS/HTTP駆動設定＋HTTPブリッジで挙動を1ファイルに記述。ホットリロード＋失敗時フォールバック |
| プロトコル実装量 | ○ | 35+委譲。IME/layer-shell/pointer-constraints/ショートカット抑止/data-control/session-lock/tearing-control/screencopy/XWayland 対応 |
| ウィンドウ管理 | ○ | 配置はJS委託＋排他ゾーン反映。フロート (移動/リサイズ)/最小化/常に前面/WS毎表示集合をネイティブ指定可 |
| 描画性能 | △→○ | 無変化スキップ＋FPS観測＋シーン再利用＋refresh基準frame pacing。**DRMでDPMSと部分再描画 (ポインタ/commit) を実機検証済み**。occlusion短絡/HWカーソル/direct scanout/GPUテキストは未 |
| 入力 | △ | 生入力フック・IME・拘束/抑止/ロック・touch・疑似ジェスチャAPI対応。**XKBレイアウトが既定固定 (US配列以外は実質不可)・libinputデバイス設定なし・実ジェスチャ未配線・tabletはスタブ** |
| 安定性/防御 | ○ | 非テストコードの `unwrap()` は0。ただし潜在panic 1件 (`xwayland`) |
| セキュリティ | △ | ブリッジは unix socket＋トークン+Origin検査で堅牢。一方で `/api/eval`(debug既定有効)・`spawn`・CWD自動読込・session-lock の既定が危険側 |
| テスト | ○ | 単体91 (golden画像差分含む)＋e2e (198項目)＋CI (fmt/clippy/test/e2e)。**DRMゲートのテストはCI未実行** |
| 構造 | △ | `main.rs` 3.5k行モノリス＋約52フィールドの god state、winit/DRMループが約150–200行重複 |

詳細な課題・セキュリティ所見・Atlas評価・改善計画は
「[総合レビューと改善計画 (2026-10)](#総合レビューと改善計画-2026-10)」を参照。

## 総合レビューと改善計画 (2026-10)

コードベース全体と既定設定 Atlas をレビューした結果と、着手順の提案。

### A. アーキテクチャ / コード健全性

**良い点**

- 描画と入力はバックエンド非依存に共有済み (`prepare_scene`/`draw_main_scene`、
  `input::process_input_event`)。今回のDRM部分再描画もこの共有経路に載った。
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
   切断後コールバックで abort し得る唯一の現実的クラッシュ。→ 修正済 (下記「すぐ効く改善」)。
4. **DRMゲートのテストがCI未実行**: `render.rs` のdamageテストと `input.rs` のVTテストは
   `#[cfg(all(test, feature = "drm"))]` だがCIは feature 無しで `cargo test`。
5. **`/api/eval` がデバッグビルドで既定有効**: 任意JSをメインループ上で最大2秒実行。
   `spawn` は任意コマンド実行。トークン必須だが既定値の危険性を明示する。

### B. セキュリティ所見

**堅牢な点**: トークンは `getrandom`＋定数時間比較、TCPは `127.0.0.1` のみ、Origin厳格一致、
CORSは `*` にしない、接続上限 (64/16)、変更系の監査ログ、乱数源異常時はTCPを起動しない。

**注意点 (リスク順)**

| 重要度 | 事項 | 内容 |
|---|---|---|
| 高 (設計上) | `POST /api/spawn` | 認証済みなら任意プログラム実行。トークン漏洩＝セッション掌握 |
| 高 (debug) | `POST /api/eval` | 任意JS実行。debug既定有効、releaseは `NEXUS_ALLOW_EVAL=1` |
| 中 | CWDの `./nexus.js` 自動実行 | 信頼できないディレクトリで起動すると任意コード実行 |
| 中 | data-control述語が `\|_| true` | クリップボードが全クライアントに開放 |
| 低-中 | session-lock | 任意クライアントがロック可能 (DoS / フィッシング)。タイムアウト無し |
| 低-中 | 資源枯渇 | screencopy pendingが無制限・クライアント数上限無し |
| 低 | レート制限 | プロセス全体で1バケット (per-peerでない)。読み取りは対象外 |

### C. 機能・プロトコルの欠落 (daily driverを阻む順)

- **マルチ出力が根本未対応**: DRMは起動時に先頭connector+CRTCを1つだけ確保。
  `DrmOutputManager`・udevホットプラグ・`wlr-output-management-v1`・`NEXUS_OUTPUT` が無い。
- **explicit-sync / linux-dmabuf feedback 無し**: GPUアプリのカクつき/tearing。
- **XWaylandスケーリング無し** (HiDPIでX11アプリが小さい/ぼやける)、X11の
  interactive move/resizeも空実装。
- **入力設定が皆無**: XKBは既定固定 (US配列以外は実質使えない)、libinputの
  タップ/自然スクロール/加速/パーム検出も設定不可。
- **suspend/蓋/logind inhibitor 無し**、**自動再起動/NixOS module 無し**。
- P1: 実タッチパッドジェスチャが捨てられている (`_ => {}`、疑似APIのみ) /
  screencopyはshmのみ / foreign-toplevelはtitle・app_idのみ / tabletはスタブ。

### D. Atlas (既定設定) の評価

Atlas は `include_str!` で**バイナリ内蔵の既定設定**であり、リポジトリ既定の
フォールバックでもある。役割は「ゲームメニュー風ワークスペース＝タイル群」を
JSだけで構築し、本コンポジタのAPI力を示すショーケース。

**強み**: 設定1ファイルで menu→workspace→tile のモデル、カメラズーム/オーバービュー、
marksによる枠とアフィン補間アニメ、HTMLオーバーレイを実装。失敗時はRustの
内蔵グリッド＋既定キーへ静かにフォールバック。

**課題 (優先度順)**

| 重要度 | 課題 | 内容 / 対応 |
|---|---|---|
| P0 | タイルのマークがクリックを奪う | 窓を持つタイル全面に `name:"tile:N"` のマークが張られ、`input.rs` が名前付きマーク上の押下を消費してクライアントへ転送しない。→ マークに `passthrough` を追加し、窓ありタイルは透過させる (下記「すぐ効く改善」で対応) |
| P0 | リロードで時計ループが漏れる | 20秒 `for(;;)` がリセットで停止されずリロード毎に増殖。→ `Nexus.setInterval` を追加しリセットで全停止 (対応) |
| P1 | マルチ出力非対応 | `Nexus.output()` のみ使用、drag-dropも出力ローカル前提。2台目で配置が破綻 |
| P1 | ポインタ操作がほぼ無い | 追加/削除/分割/ズーム/WS切替にUIが無く、README記載のスクロールズームも未実装 |
| P1 | 排他ゾーン (`usable`) 無視 | パネルと重なる |
| P2 | JS状態の永続化無し | WS/タイル/カメラは揮発。リロードで `home` に戻る |
| P2 | Super運用の不整合 | `NEXUS_SUPER=1` でも `setInputPolicy` 未使用でドラッグは Ctrl+Alt のまま |
| P2 | 発見性/エラー表示/a11y | キー凡例なし、エラーは `/api/errors` のみ、`reduceMotion` 無視、a11yツリー無し |

### E. すぐ効く改善 (実装済み)

1. `xwayland.rs` の潜在panic (`expect`) を除去。
2. CI に `cargo test --features drm` を追加 (DRMゲートのdamage/VTテストを実行)。
3. Atlas: マークの `passthrough` でタイル内アプリへクリックを届ける。
4. Atlas/JS: `Nexus.setInterval` を追加し、リロードでタイマを確実に停止。

### F. ロードマップ補正

Phase 2 (ループ共通化＋headless) を Phase 3 の残りより先に置く。理由: winit/DRM
の重複を解消するとドリフトが止まり、headless バックエンドでDRMロジックを CI 検証
できるようになるため。以降は Phase 4 (マルチ出力) → Phase 5 (運用) → Phase 6 (CI/VM)。

## 残作業 (優先順)

| # | 項目 | 難度 | 状態 |
|---|---|---|---|
| 1 | layer-shell `exclusive_zone` をウィンドウ配置へ反映 | 低 | 完了 |
| 2 | `pointer-constraints` (locked/confined pointer) | 低 | 完了 |
| 3 | `keyboard-shortcuts-inhibit` | 低 | 完了 |
| 4 | `/api/stats/frame` (FPS/frame time/texture数) | 低 | 完了 |
| 5 | `zwlr-data-control-v1` (クリップボード管理) | 中 | 完了 |
| 6 | `ext-session-lock-v1` | 中 | 完了 |
| 7 | `wp-tearing-control-v1` | 中 | 完了 |
| 8 | damage tracking / 部分再描画 (DRM: ポインタ移動＋クライアントcommit、age履歴union付き) | 中〜高 | 完了 |
| 9 | `wlr-screencopy` (画面キャプチャ) | 高 | 完了 |
| 10 | touch / pointer-gestures | 中 | 一部 (winit touch転送＋疑似ジェスチャAPIは完了。実ジェスチャはDRM後) |
| 11 | explicit-sync (linux-dmabuf feedback) | 高 | 未着手 |
| 12 | `xwayland` | 高 (環境依存) | 完了 (X11窓統合＋クリップボード/Primary双方向ブリッジ) |
| 13 | `main.rs` 分割 / `NexusState` サブステート化 | 高 | 一部 (stats/windows/caches/protocols 等を抽出。ハンドラ/ループ/state本体は未分割) |
| 14 | マルチ出力 / DRMバックエンド実機 | 高 (要crate) | 一部 (`--features drm` で単一出力のDRM描画ループ。複数出力/ホットプラグ/HWカーソル/scanout未対応・実機検証はTTYで別途) |
| 15 | 描画最適化 (シーン要素キャッシュ / 変化時のみ再構築) | 中 | 完了 |
| 16 | ピクセル回帰テスト (CPU描画＋実フレームのgolden差分) | 中 | 完了 |
| 17 | ウィンドウ管理 (フロート/最小化/常に前面/WS毎窓集合) | 中 | 完了 |
| 18 | 設定ホットリロード / 適用シーケンス / 構造化エラー | 中 | 完了 |
| 19 | 開発用 `/api/eval` / `/api/config` / `/api/config/validate` | 中 | 完了 |
| 20 | `close(id)` / spawnオプション / `hiddenBy` / `window-moved` | 低 | 一部 |
| 21 | ウィンドウルール + モーダルダイアログ自動フロート + セッション復元 | 中 | 完了 |
| 22 | レイアウト契約v2 (差分パッチ / 制約 / ネイティブプリセット) | 高 | 完了 |
| 23 | 入力バインド拡張 (任意JSアクション / 条件 / ジェスチャ) | 中 | 一部 (`when` 条件＋疑似ジェスチャAPIは完了。実ジェスチャはDRM後) |
| 24 | 出力ごとの状態へ分割 (マルチ出力/DRMの前提) | 高 | 一部 (フォーカス出力・出力別グリッドは完了。DRM実機はブロック) |
| 25 | frame pacing / GPUテキスト / 部分再描画 | 高 | 一部 (frame pacing＋DRM部分再描画 (ポインタ/commit)＋DPMS完了。GPUテキスト・occlusion短絡・HWカーソル・direct scanoutは未着手) |
| 26 | テスト分離 (動的ポート/ソケット、分割、並列) | 中 | 完了 |
| 27 | アクセシビリティ / フラクショナルスケール | 高 | 一部 (フラクショナルスケール (`NEXUS_SCALE`) 完了。アクセシビリティは未着手) |

### 実行時の環境変数 (抜粋)

| 変数 | 既定 | 用途 |
|---|---|---|
| `NEXUS_SOCKET` | `wayland-nexus-0` | コンポジタのWaylandソケット名 (e2eの並列実行用) |
| `NEXUS_BRIDGE_PORT` | `3939` | HTTPブリッジのポート |
| `NEXUS_BRIDGE_SOCK` | `$XDG_RUNTIME_DIR/nexus-bridge.sock` | HTTPブリッジのunix socket |
| `NEXUS_BRIDGE_TOKEN` | 自動生成 | ブリッジ認証トークン (未指定なら自動生成) |
| `NEXUS_BRIDGE_INSECURE` | 無効 | `1` でトークン認証を無効化 (開発専用) |
| `NEXUS_CONFIG` | 自動探索 | 設定JSのパス |
| `NEXUS_CONFIG_WATCH` | `1` | 設定ファイルの自動リロード (`0`で無効) |
| `NEXUS_SESSION_RESTORE` | 無効 | `1` でセッション保存・復元を有効化 |
| `NEXUS_SESSION_FILE` | `$XDG_STATE_HOME/nexus/session.json` | セッションJSONの保存先 |
| `NEXUS_ALLOW_EVAL` | デバッグビルドのみ有効 | `/api/eval` をリリースでも許可 |
| `NEXUS_BACKEND` | `auto` | `winit`/`drm`/`auto`。`auto`は親Wayland/X11無し+`/dev/dri/card*`でDRM |
| `NEXUS_DRM_DEVICE` | udev primary | DRMバックエンドのカードノードを明示 (vkms/第2GPUで便利) |

DRM/libinput/session バックエンドは `--features drm` で Smithay の
`backend_drm`/`backend_gbm`/`backend_libinput`/`backend_udev`/
`backend_session_libseat` を有効化できる (`Cargo.toml` の `[features] drm`)。
`NEXUS_BACKEND=drm` (または `auto`) で単一出力の描画ループを起動できる
(libseat + udev + GBM/GLES + libinput)。`SIGINT`/`SIGTERM` でセッション保存して
終了し、screencopy はDRM経路にも接続済み。複数出力・ホットプラグ・HWカーソル・
direct scanout・dmabuf feedback・explicit sync は未対応。実DRM seat/出力が無い
CIではコンパイル/lintのみ検証するため、`scripts/drm-smoke.sh` と実機TTYで別途
確認する (ロードマップ参照)。

## 開発ロードマップ (実機DRM → daily driver)

方針: winit を開発/CI、DRM を実機の主軸にする。JS/HTTP駆動アーキテクチャは
不変。各フェーズで `./scripts/check.sh` を緑に保つ。対象は AMD/Intel (Mesa) を
第一とし、まず単一出力を固め、マルチ出力は後段に回す。

### 実機前チェック (Phase 0 の先行修正)

| 項目 | 状態 |
|---|---|
| GBM確保フラグに `SCANOUT` を追加 | 完了 (`src/backend_drm.rs`) |
| DRMデバイスを明示する `NEXUS_DRM_DEVICE` (vkms/第2GPU) | 完了 |
| `SIGINT`/`SIGTERM` で安全終了 (セッション保存) | 完了 (`src/main.rs` の `signals`) |
| コネクタ物理サイズ (mm) を `wl_output` へ反映 | 完了 |
| screencopy をDRM経路へ接続 (`grim` 用) | 完了 (`src/render.rs`) |
| `NEXUS_BACKEND=auto` (既定) | 完了 |
| 画面の向き (Transform) | 完了 (実機で正立を確認) |
| VT切替/復帰 (`Ctrl+Alt+F1..F12`) | 完了 (`libinput.suspend/resume` + `activate(false)`) |
| 実機ブリングアップ (旧ノート) | 完了 (スモーク6/6・目視・VT復帰) |

### フェーズ

| フェーズ | 状態 | 主眼 | 主な項目 | 完了条件 |
|---|---|---|---|---|
| **1. 単一出力DRM安定化** | 完了 | 実機の穴を潰す | pause/activateのbuffer再構成、XWayland/dmabuf/screencopy実機検証、seatd/logind差 | `scripts/drm-smoke.sh` と実機チェックリストが緑 |
| **2. バックエンド抽象化＋ループ統合** | 未着手 | 重複解消・テスト土台 | winit/DRMの共通コアループ抽出、`Backend` trait、headlessバックエンド新設、lib/bin分割 | winit/DRM/headless が同一コアを共有、回帰なし |
| **3. 描画性能** | 一部完了 (DPMS・部分再描画・アイドルスキップ) | 体感品質 | damage追跡→部分再描画、HWカーソル、direct scanout、explicit-sync/linux-dmabuf feedback、GPUテキスト | アイドル低負荷・スクロール滑らか |
| **4. マルチ出力/ホットプラグ** | 未着手 | daily driverの必須要件 | `DrmOutputManager`/`DrmOutput` へ移行、udev追加/削除、出力別 layout/overlay/scene、`wlr-output-management-v1`、`NEXUS_OUTPUT` | 抜き差し・2画面が安定 |
| **5. セッション/運用** | 一部完了 (Ly起動/ログアウト確認済み) | 実運用 | systemd unit & NixOS module、DRM lease、`wp-security-context`、suspend/lid/DPMS、CLI | display-manager から起動可 |
| **6. 自動テスト/リリース** | 未着手 (winit e2e 198件はあり) | 回帰防止・配布 | NixOS VMテスト (virtio-gpu) でDRM起動+ブリッジ+screencopy、CIでvkmsが使えるか検証、ファズ、ドキュメント、flake app/package | CI/nightly でDRMスモークが緑 |

> 現況 (2026-10): Phase 0/1 完了 (DRM起動・入力・VT・Ly起動・XWayland/dmabuf/
> screencopy を実機確認)。Phase 3 の DPMS と部分再描画 (ポインタ/commit) も実機確認済み。
> 次は Phase 2 (ループ共通化＋headless) を先に行い、その後 Phase 4 (マルチ出力) へ。
> 詳細は「総合レビューと改善計画 (2026-10)」。

### 日常使い (daily driver) への具体ロードマップ

最終目標は「毎日使えて、壊れにくい」コンポジタ。ここでは各項目を
**何を実装するか / どう変わるか / なぜ安定に効くか** まで書く。
上から着手し、各項目で `./scripts/check.sh` を緑に保つ。

#### 用語ミニ辞典

- **Compositor (コンポジタ)**: 各アプリの画面を1枚に合成し、画面・入力・
  ウィンドウ管理を担うソフト。Waylandの世界では「表示サーバー兼WM」。
- **バックエンド**: 画面の出し方。`winit`=開発用 (既存デスクトップ内の
  1ウィンドウ)、`DRM`=実機の画面を直接駆動、`headless`=画面なし (テスト)。
- **Wayland / X11**: アプリとの会話の方式。X11=古い方式。**XWayland** は
  X11アプリをWayland上で動かす翻訳層。
- **DRM/KMS**: Linuxカーネルが画面を制御する仕組み。解像度・リフレッシュ・
  出力の切替を担う。**GBM/EGL/GLES**=GPUで描くためのバッファとAPI。
- **libinput**: キーボード・マウス・タッチパッドの入力を受け取るライブラリ。
- **damage (ダメージ)**: 前フレームから「変わった領域」。部分再描画に使う。
- **scanout (スキャンアウト)**: GPUバッファをディスプレイへ直送すること。
- **direct scanout**: 全画面アプリのバッファを合成せず直送する最適化。
- **dmabuf**: GPUメモリをアプリと共有する仕組み (コピーを避ける)。
- **explicit-sync / dmabuf feedback**: GPUの描画完了タイミングと、
  使えるバッファ形式をアプリと正確に取り決める仕組み。
- **ホットプラグ**: モニタを挿し抜きしたときに自動で認識すること。
- **DPMS**: 一定時間で画面を消す省電力機能。

#### 「日常使いできる」の達成基準

- [ ] ブラウザ/ターミナル/エディタ/画像ビューアが普通に動き、固まらない
- [ ] 音・ネット・クリップボード・スクショ(画面キャプチャ)・画面共有が動く
- [ ] ノートPCとして蓋を閉じてスリープ、開いて復帰できる
- [ ] 外部モニタを挿し抜きしても安定 (マルチ出力・ホットプラグ)
- [ ] 2〜3時間使ってもファンが回り続けない/バッテリーが異常に減らない
- [ ] クラッシュしても再ログインで復帰でき、設定が壊れない
- [ ] `services.nexus.enable = true;` のように入れて更新できる (再現性)

#### Phase 1: 実機ギャップの消化 (完了)

| 項目 | 状態 | 何を実装/検証するか | どう変わるか | 安定性への効果 |
|---|---|---|---|---|
| 権限 (ACL/logind) | 完了 | `video`グループ無しでもuaccess ACLでDRM/入力に触れることを確認 | 設定手順が減る | 環境差での起動失敗を防ぐ |
| XWayland実検証 | 完了 | X11アプリ (`xeyes`) が起動・描画 (`x11:true`, `XEyes`) | 古いアプリ・Wine/Steam等が動く | 対応アプリが一気に増える |
| dmabuf (linux-dmabuf) | 完了 | GLクライアント (`es2gears_wayland`) がdmabuf経由で描画 | ブラウザ動画・ゲーム等のGPUアプリが滑らかに | GPUアプリが起動しない問題を解消 |
| screencopy | 完了 | `grim` で1920x1080 PNGを取得 (xeyes/gearsの内容一致) | スクショ/画面共有が使える | 日常機能の欠落を解消 |

検証用クライアント `xeyes` (X11) と `mesa-demos` (`es2gears_wayland`, EGL/GLES) を
`devShells.runtime` に追加した (`grim` は既存)。

> `bind_wl_display failed (EGL_WL_bind_wayland_display)` は旧 `wl_drm` 経路の
> 警告で実害なし。現行の `zwp_linux_dmabuf_v1` は `EGL_EXT_image_dma_buf_import`
> (+modifiers) 経由で、GLクライアントが実機で正しく描画されることを確認した。

#### Phase 2: バックエンド抽象化＋ループ統合 (土台)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| 共通コアループ抽出 | winit/DRMで重複したループを1つに | 挙動が両者で一致 | 片方だけ壊れる事故を防ぐ |
| `Backend` trait | 画面の出し方を差し替え可能に | 将来の新バックエンドが楽 | 変更の影響範囲を限定 |
| headlessバックエンド | 画面なしで起動するモード | CI/VMテストで自動検証可能 | 回帰を自動で検出 |

#### Phase 3: 描画性能 (体感・省電力)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| damage追跡→部分再描画 | 変わった矩形だけ描く (現状は毎フレーム全画面) | スクロールが滑らか、ファンが静か、電池が持つ | 発熱・電力問題を根本から軽減 |
| アイドル時スキップ/DPMS | 変化が無ければ描かない・画面を消す | 待機時の消費が激減 | バッテリー駆動時間が伸びる |
| HWカーソル | カーソルをGPUプレーンで描く | カーソルが軽い・遅延が減る | ちらつき/取りこぼしを減らす |
| direct scanout | 全画面アプリを合成せず直送 | 動画/ゲームが滑らか・低遅延 | 全画面時の負荷を削減 |
| explicit-sync / dmabuf feedback | GPU同期とバッファ形式を正確に取決め | カクつき/tearingが減る | ドライバ差の不具合を回避 |
| GPUテキスト | 文字描画をGPUで | 端末/UIの文字が軽く大量表示でも滑らか | CPU負荷を削減 |

> 進捗: 変化が無いフレームのスキップ (既存)、DRM の DPMS 消灯/入力復帰
> (`NEXUS_DPMS_TIMEOUT`、実入力/疑似入力ベース)、ポインタ移動時のカーソル矩形と
> クライアント内容 (commit) のサーフェス単位部分再描画 (バッファageに応じた
> damage履歴union付き) を実装。HWカーソル・direct scanout は未着手。

#### Phase 4: マルチ出力/ホットプラグ (必須要件)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| `DrmOutputManager`移行 | 複数出力を扱う構造へ (現状は最初の1出力決め打ち) | 2画面が使える | 出力まわりの作り直しを一度で済ませる |
| udev追加/削除 | 挿抜イベントで出力を増減 | HDMI/USB-Cモニタを挿すだけで認識 | 抜き差しでクラッシュしない |
| 出力別 layout/overlay | 画面ごとに配置・UIを分ける | ノート+外部モニタが自然に使える | 出力ごとの破綻を防ぐ |
| `wlr-output-management-v1` | `wlr-randr` 等から解像度/配置/回転を変更 | GUIツールで画面設定 | 設定変更で壊れない |
| `NEXUS_OUTPUT` | 環境変数で使用出力を指定 | テスト/特殊構成が楽 | 誤爆を防ぐ |

#### Phase 5: 運用・セッション (実運用)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| NixOS module | `services.nexus` 相当を提供 | `configuration.nix` 数行で導入/更新 | 手作業ミスと再現性問題を解消 |
| flake `app`/`package` | `nix run .#nexus` 等 | インストール/起動が簡単 | 配布と更新が安全 |
| 自動再起動 | クラッシュ時にsystemdで復帰 | 固まっても自動で戻る | 可用性が大きく向上 |
| suspend/lid/DPMS | 蓋・スリープ・画面オフと復帰 | ノートPCとして普通に使える | 復帰不能の回避 |
| CLI | `--config` 等の起動オプション | 起動方法を柔軟に | 設定ミスの切分けが容易 |
| DRM lease / security-context | 特殊用途 (VR等) / サンドボックス | 高度な用途に対応 | 優先度は低め |

#### Phase 6: 自動テスト/リリース (回帰防止)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| NixOS VMテスト (virtio-gpu) | 仮想GPUでDRM起動〜描画を自動検証 | 変更ごとに壊れていないか確認 | 手元で気付かない回帰を防ぐ |
| CIヘッドレススモーク (vkms) | `scripts/drm-smoke.sh` をCIで実行 | マージ前にDRM経路を検証 | 実機に行く前に落とせる |
| 実機チェックリストのスクリプト化 | `scripts/report-spec.sh` を拡張 | 機種ごとの結果を記録 | 環境差の切り分けが速い |
| fuzz/ドキュメント | 入力パーサ/設定の堅牢化 | 異常入力で落ちにくい | 攻撃・破損への耐性 |

#### マイルストーン (目安)

- **短期 (まず動くもの)**: 完了 (Phase 1: XWayland/dmabuf/screencopyを実機確認)。
- **中期 (毎日使える)**: Phase 3 の damage/部分再描画とアイドル/DPMS で省電力・体感を改善。
- **中期 (環境が広がる)**: Phase 4 のマルチ出力/ホットプラグで外部モニタ運用。
- **長期 (安心して使える)**: Phase 5 のNixOS module・自動再起動・suspend、Phase 6 のCI/VMテスト。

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

- `POST /api/eval` はトークン必須。リリースビルドでは `NEXUS_ALLOW_EVAL=1`
  が無い限り無効 (デバッグビルドでは既定で有効)。
- 設定ファイルは既定で監視する。無効化は `NEXUS_CONFIG_WATCH=0`。
- 変更系APIは受付後に `appliedSeq` が増える。自動化は `/api/state` の
  `appliedSeq` を待つことで、固定sleepなしに適用完了を判定できる
  (設定ホットリロード完了時も増える)。

### 改善候補と対応状況

コードレビューで挙げた点の記録。修正済みは取り込み済み、未対応は今後の課題。

**修正済み**

- 設定リロード時に `appliedSeq` が増えず「適用完了」を待てなかった。
  `NexusJs::pump` が「適用したか」を返すようにし、リロードも変更として
  数える (`src/js.rs`, `src/main.rs`)。
- wlr-screencopy が `TextureMapping::flipped()` を無視し、常に領域全体を
  `Vec` にコピーしていた。マッピングの向きで行順を決め、宛先 `wl_shm` へ
  直接行コピーするよう変更 (`src/screencopy.rs`)。規約は「上端起点マッピング
  → 反転して下端起点バッファ + `Flags::YInvert`」(wlrootsと同じ)。
- `/api/config/validate` がネストした未知キー (例 `configure.grid.shw`) を
  検出できなかった。`configure`/`inputPolicy`/`inputCapture`/`windowFlags`/
  `keybinds` の許可キーを検証するようにした (`src/config.rs`)。
  実行時パースは将来互換のため未知キーを無視する挙動のまま。
- bridge の unix socket を無条件に削除していた。接続できない stale な
  socket のみ除去し、稼働中インスタンスの socket や通常ファイルは壊さない
  (`src/bridge.rs`)。
- `Nexus.close/focus/setWindowFlags` の id 変換を `>>> 0` に統一
  (実害は無かったが意図を明確化) (`src/boot.js`)。
- screencopy の `copy_with_damage` が `damage` イベントを送っていなかった。
  version 2 以上で `ready` 前に全画面 damage を送る (`src/screencopy.rs`)。
- `/api/close` が不正な `id` を黙って `CloseActive` に読み替えていた。
  `id` 省略時のみアクティブ窓、不正値は 400。`focus`/`workspace` も
  u32 範囲を検査する (`src/bridge.rs`, `src/wm.rs`)。
- `NEXUS_CONFIG` 明示時に存在しない場合、黙って別の設定へフォールバックし、
  監視ループが既定設定を再適用していた。明示時はフォールバックせず、
  一時的な消失 (signature `None`) ではリロードしない (`src/js.rs`,
  `src/main.rs`)。
- `percent_decode` が非ASCIIをバイト単位で `char` 化して壊していた。
  UTF-8 として復元するよう修正 (`src/bridge.rs`)。
- dmabuf import を無条件に成功扱いしていた。renderer の広告フォーマット集合を
  保持し、非対応フォーマットは `failed()` で拒否する (`src/main.rs`)。
- `/api/configure`・`/api/keybinds`・`/api/window/flags` が保存前に検証せず
  200 を返していた。`/api/config/validate` と同じ規則で検査し、不正は 400
  (`src/bridge.rs`)。
- bridge のヘッダ行/合計に上限が無く、本文超過を黙って切り捨てていた。
  行8KiB・合計64KiB、本文1MiB (超過413)、SSE同時16接続 (超過503) に制限
  (`src/bridge.rs`)。
- トークンを定数時間比較し、生成トークンファイルを 0600 に揃えた。
  stale unix socket は `ECONNREFUSED` のときだけ削除する (`src/bridge.rs`)。
- `/api/eval` にタイムアウト (2秒) と結果サイズ上限 (1MiB)、`record_error`
  に1件あたり8KiBの上限を追加 (`src/js.rs`)。
- `/api/state`・`/api/config` のスナップショットを毎ループ JSON 化していた。
  適用時と最大250ms間隔に間引く (`src/main.rs`)。
- 設定監視が mtime+size のみで、同サイズ・同一秒の高速編集を取りこぼしていた。
  ファイル内容のハッシュ比較へ変更 (`src/js.rs`, `src/main.rs`)。
- `/api/eval` が無効時も capabilities に `eval` を載せていた。
  `NEXUS_ALLOW_EVAL`/デバッグ判定に連動して出し分ける (`src/js.rs`)。
- e2e の close が配列先頭ウィンドウ依存、hotreload に固定 sleep が残っていた。
  appId指定＋ポーリングへ変更し、内容ハッシュ化で sleep を削除 (`tests/e2e.sh`)。
- 宣言的ウィンドウルール、モーダル自動フロート、セッション復元を追加
  (`src/rules.rs`, `src/session.rs`, `src/main.rs`)。
- レイアウト契約v2として `{placements,remove}`、`minW/minH/maxW/maxH`、
  内蔵プリセット (`grid`/`columns`/`rows`/`master`) を追加
  (`src/layout.rs`, `src/config.rs`)。
- 日常用の強化: フォーカス出力の抽象化と出力別グリッド (`src/outputs.rs`,
  `src/layout.rs`)、winit touch転送 (`src/main.rs`)、セッションの起動argv保存＋
  デバウンス自動保存 (`src/session.rs`)、キーバインドの `when` 条件
  (`src/keybinds.rs`)、capabilities に `touch`/`multi-output`/`output-focus`/
  `keybind-conditions`/`session-restore` を追加。
- 起動したクライアントがゾンビ化していた (`Child` を放置)。`Nexus.spawn` /
  `apps.launch` / セッション復元の子を保持し、メインループで `try_wait` 回収
  (`src/main.rs`)。
- layer-shell が常に先頭出力を `arrange`/集計していた。面が載っている出力だけを
  操作し、`count`/`/api/layers` は全出力を集計するよう修正 (`src/layer_shell.rs`)。
- `.desktop` の `Exec` でクォート内の連続空白が潰れていた。フィールドコード除去後の
  空白正規化をクォート対応にし、クォート内は保持 (`src/js.rs`)。
- ブリッジの読み取り系GETがloopback TCPで無認証だった。`/api/*` と `/events` を
  トークン必須にし、`/ui/*` のみ公開。unix socketは親ディレクトリが本人専用
  (0700相当) のときだけ信頼し、レート制限は認証後に課金。乱数源異常時はTCPを
  起動しない (fail closed)。Cookie (`nexus_token`) を読み取りGETとSSEに限り許容
  (`src/bridge.rs`)。
- セッション保存を0600 (ディレクトリ0700) で書き、他ユーザから読めないように
  した (`src/session.rs`)。
- 内蔵HTMLレンダラの再帰走査に深さ上限 (256) を設け、深いネストでのスタック
  オーバーフローを防止 (`src/webui.rs`)。
- `/api/ime`・`/api/layers` のスナップショットを毎ループ生成していた。
  他スナップショットと同じく適用時+最大250ms間隔へ (`src/main.rs`)。
- winit のリサイズ時モードが refresh=60Hz 固定だった。`NEXUS_REFRESH` の設定値を
  反映 (`src/input.rs`)。
- `XwmHandler::xwm_state` が `disconnected` 後の遅延コールバックで panic し得た。
  `disconnected` で `X11Wm` を破棄せず保持し panic 経路をなくした (`src/xwayland.rs`)。
- CI に `cargo test --features drm` を追加し、DRMゲートの damage/VT テストを実行
  (`.github/workflows/ci.yml`)。
- Atlas: 窓を載せたタイルの装飾マークがクリックを奪い、アプリへ入力が届かなかった。
  `setMarks` に `passthrough` を追加し、当該マークはクリックを消費しない
  (`src/main.rs`, `src/input.rs`, `samples/configs/atlas.js`)。
- Atlas: 20秒の時計ループが設定リロードで停止せず蓄積していた。
  `Nexus.setInterval` を追加し、リロード時に全タイマを停止
  (`src/boot.js`, `samples/configs/atlas.js`, `docs/js-api.md`)。

**未対応の改善候補**

- winit の `render()` は毎フレーム全画面 damage で submit する (`src/render.rs`)。
  winit はスワップチェーンを保持しないため部分再描画はDRMのみ対応 (実装済み)。
- 疑似ジェスチャは `PointerHandle` へ流す。実入力 (libinput) のジェスチャは未配線。
- 既知のバックエンドギャップ: dmabuf screencopy / Linux-dmabuf feedback・
  explicit-sync / 複数出力・ホットプラグ / HWカーソル / direct scanout / GPUテキスト
  (ロードマップ参照)。

## 現時点では不要

- 3D/美麗エフェクト (blur等): CPU raster がボトルネックのため damage が先
- Rustプラグイン機構: JSで十分
- 汎用WMの完全再現: niri/Swayと競わず、JS駆動＋空間認知 (Atlas) に特化
