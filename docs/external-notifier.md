# 外部 notifier (mako / dunst 等) の利用

Misty Compositor は通知 UI・キュー・D-Bus 通知デーモンを同梱しない
(2026-12-16 にコアから通知モジュールと通知 API を削除済み)。通知の表示は
標準の Wayland プロトコル (`wlr-layer-shell-unstable-v1`) と
D-Bus `org.freedesktop.Notifications` を使う外部デーモンに任せる。

本ドキュメントは、外部 notifier を実際に動作させるためにコアが提供する能力と、
mako を例にした起動手順・検証手順を示す。mako や dunst のバイナリ・設定ファイル・
systemd unit はこの Repository に含めない。利用環境の Nix / ディストリビューションの
パッケージとして別途導入する。

## コアが提供する能力 (これだけで外部 notifier が動く)

外部 notifier は通常の Wayland クライアントとして次を使う:

| プロトコル / 能力 | 用途 | コア側の実装 |
|---|---|---|
| `zwlr_layer_shell_v1` | 通知を出力端へ重ねる layer surface の作成 | `src/layer_shell.rs` |
| initial configure の仕様準拠 | client の initial commit 後に anchor / size を反映した configure を送る | `new_layer_surface` では送らず、`on_commit` で `arrange()` 後に `send_pending_configure()` |
| `wl_surface.frame` callback | 通知の描画完了・クリック後の破棄を進める | 描画 backend は render 後、headless も commit 契機で `layer_shell::send_frames` |
| pointer enter / motion / button | 通知のホバー・クリック dismiss | 通常の入力経路と、検証用の `/api/input` (`forward:true`) |
| `wl_seat` / `wl_output` / `wl_shm` / `wl_compositor` | layer client の基本依存 | 標準実装 |

コアに通知専用の API・プロトコル・scene slot は無い。`/api/notify*` は存在しない。
通知 UI を Misty の内蔵 HTML で描きたい場合は、外部 notifier ではなく
`Misty.setLayer` / `Misty.setOverlay` を使う汎用 layer 能力で設定 JS 側に書く。

## mako を使う手順

### 1. notifier を導入する (Nix の例)

```sh
# compositor を起動した環境で、mako と通知送信用の libnotify を用意する
nix shell nixpkgs#mako nixpkgs#libnotify
```

ディストリビューションの場合は `mako` と `libnotify` (`notify-send`) を
パッケージマネージャから導入する。バイナリは compositor の Repository には入らない。

### 2. D-Bus セッションバスと一緒に起動する

mako は D-Bus の `org.freedesktop.Notifications` を所有し、Wayland クライアントとして
layer surface を作る。`nix develop` の devShell が設定する `LD_LIBRARY_PATH` 等を
継承すると、devShell 外のバイナリが Nix store の glibc を引き込んで起動に失敗する
ことがある。その場合は以下のように devShell のライブラリ変数を外して起動する。

```sh
# 例: 既存の Wayland セッションで compositor が wayland-misty-0 を公開している場合
env -u LD_LIBRARY_PATH -u LIBGL_DRIVERS_PATH -u __EGL_VENDOR_LIBRARY_DIRS \
    dbus-run-session -- sh -c '
        mako &
        WAYLAND_DISPLAY=wayland-misty-0 notify-send "Hello" "from notify-send"
        sleep 5
    '
```

実際のデスクトップでは session launcher や systemd user unit から
`dbus-daemon --session` と mako を起動し、その環境で compositor と
アプリケーションを動かす。mako の設定 (`~/.config/mako/config`) は
利用者側で用意する。既定の配置は右上 (anchor top-right) の overlay layer。

既に D-Bus セッションバスがある環境では `dbus-run-session` は不要:

```sh
WAYLAND_DISPLAY=wayland-misty-0 mako &
WAYLAND_DISPLAY=wayland-misty-0 notify-send "Hello"
```

### 3. クリックで消えることを確認する

mako は通知の領域内クリックで通知を dismiss する。headless 環境でも
`/api/input` の合成入力で検証できる:

```sh
# 通知の位置は /api/layers で確認する (例: 右上 400x100 で x=400,y=0)
curl -s -H "X-Misty-Token: $MISTY_BRIDGE_TOKEN" \
    http://127.0.0.1:3940/api/layers

# pointer motion + left button を client へ配送する (forward:true)
curl -s -X POST -H "X-Misty-Token: $MISTY_BRIDGE_TOKEN" \
    -d '{"type":"pointer-motion","x":500,"y":50,"forward":true}' \
    http://127.0.0.1:3940/api/input
curl -s -X POST -H "X-Misty-Token: $MISTY_BRIDGE_TOKEN" \
    -d '{"type":"pointer-button","button":272,"pressed":true,"forward":true,"x":500,"y":50}' \
    http://127.0.0.1:3940/api/input
```

`forward:true` の `pointer-motion` は surface 座標へ変換された motion を、
`pointer-button` は focus を確定したうえで press/release を配送する。
`/api/input` の合成入力は session-lock 中は従来どおり drop される。

## 回帰テスト

コア Repository には mako 本体を含めず、同じプロトコル経路を検証する
最小クライアント `examples/fake-layer-shell.rs` を同梱している。

- 実行: `tests/e2e.sh` の `== wlr-layer-shell client (headless) ==`
- 検証内容:
  - headless backend で layer surface を作成し、初期 configure が要求した
    anchor / size (`400x100`) と一致すること
  - 初回 buffer commit に対して `wl_surface.frame` callback が返ること
    (headless は描画しないが commit 契機で frame callback を配送する)
  - `/api/layers` に anchored geometry が反映されること
  - `forward:true` の pointer-motion / pointer-button が layer surface の
    local 座標へ届くこと
  - 左ボタン押下で surface を破棄するクライアント (mako の click dismiss 相当) の
    破棄がサーバー側へ反映され、`/api/layers` から消えること

## 実機確認結果 (2026-12-18, 2画面 DRM)

実機 (`luke@192.168.3.3`, eDP + HDMI) で release DRM build + 既存 session bus 上で
`mako` を起動し、`dbus-send` で `org.freedesktop.Notifications.Notify` を送った。

- mako は **eDP 出力** (`misty-drm-EmbeddedDisplayPort-1`) に
  `namespace: "notifications"`, `layer: "top"`, `anchor: top+right`,
  `320x64` の layer surface を作成した。
- `/api/layers` で layer の存在を確認後、通知中心へ `/api/input` の
  `forward:true` pointer-motion + pointer-button (左ボタン press/release) を送ると
  `/api/layers` が `[]` になり、クリック dismiss が完了した。
- `dbus-send` を使う場合、引数の辞書型は `dict:string:variant:` (`a{sv}`) が必要。
  `dict:string:string:` は `InvalidArgs` になる。
- 詳細な実行手順は [device-testing.md](device-testing.md) を参照。

mako 実機での確認手順は [two-screen-check.md](two-screen-check.md) と
[input-verification.md](input-verification.md) を参照。
