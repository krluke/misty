# 実機テスト手順 (git bundle)

変更はローカルだけで済ませず、**git bundle を実機へ送って実機上でビルド・テスト**する。
対象実機は `luke@192.168.3.3` (`~/Compositor`、2画面 DRM / eDP + HDMI) を想定する。
実機の未追跡ファイル (`docs/atlas/`, `samples/`, `scripts/dpms-test.sh`,
`scripts/partial-test.sh`) は削除しない。

## 1. bundle を作成して送る

```sh
# ローカル (検証対象のブランチが main の場合)
git bundle create /tmp/Compositor-main.bundle main
scp /tmp/Compositor-main.bundle luke@192.168.3.3:/tmp/Compositor-main.bundle
```

## 2. 実機で同期してビルドする

実機は fish が既定 shell のため、複雑な処理は `bash -lc` またはスクリプトファイルで実行する。

```sh
ssh luke@192.168.3.3 '
  set -e
  cd ~/Compositor
  git bundle verify /tmp/Compositor-main.bundle
  git fetch /tmp/Compositor-main.bundle main
  git checkout deployed
  git merge --ff-only FETCH_HEAD
  git log --oneline -3
  git status --short
  nix develop --command cargo build --locked --release --features drm
'
```

`deployed` ブランチを fast-forward する。未追跡ファイルはそのまま残る。
`git status --short` で意図しない追跡ファイルの変更が無いことを確認する。

NixOS の rebuild では crane の `misty-compositor-deps` が依存クレートをキャッシュする。
crane 移行後の初回と `Cargo.lock` / `nix/package.nix` 変更時は全依存クレートをビルドし、
それ以外の `src/` 変更は Misty 本体とローカル patch の `smithay` のみ再ビルドする。

## 3. 実機でテストする

### 3.1 実機 DRM スモーク (2画面ハードウェア)

`MISTY_DRM_NO_SEAT=1` は SSH セッションから `/dev/dri/card1` を直接使うため。
`/dev/dri/card1` は環境に合わせて読み替える。

```sh
ssh luke@192.168.3.3 'cd ~/Compositor && nix develop .#runtime --command bash -c \
  "MISTY_DRM_SMOKE_BIN=$PWD/target/release/misty-compositor \
   MISTY_DRM_DEVICE=/dev/dri/card1 MISTY_DRM_NO_SEAT=1 MISTY_NO_XWAYLAND=1 \
   ./scripts/drm-smoke.sh"'
```

期待: boot / outputs (eDP + HDMI) / spawn foot / hit-test / synthetic pointer /
`/api/stats/frame` の全項目 PASS。

### 3.2 headless スモーク (新 release バイナリ)

```sh
ssh luke@192.168.3.3 'cd ~/Compositor && nix develop .#runtime --command bash -c \
  "MISTY_BIN=$PWD/target/release/misty-compositor ./scripts/headless-smoke.sh"'
```

### 3.3 コア E2E (weston headless を使用)

実機上で weston headless を起動して `tests/e2e.sh` を実行する。CI と同じ構成。

```sh
cat >/tmp/run-e2e-device.sh <<'EOF'
#!/usr/bin/env bash
set -u
cd /home/luke/Compositor
export LIBGL_ALWAYS_SOFTWARE=1
SOCK_NAME="wayland-e2e-device"
rm -f "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/${SOCK_NAME}" \
      "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/${SOCK_NAME}.lock"
weston --backend=headless-backend.so --socket="$SOCK_NAME" \
       --width=1920 --height=1080 --idle-time=0 \
       >/tmp/weston-device-e2e.log 2>&1 &
WESTON_PID=$!
cleanup() {
  kill "$WESTON_PID" 2>/dev/null || true
  wait "$WESTON_PID" 2>/dev/null || true
  pkill -x Xwayland 2>/dev/null || true
  pkill -x misty-compositor 2>/dev/null || true
  pkill -x swaybg 2>/dev/null || true
  pkill -x foot 2>/dev/null || true
  true
}
trap cleanup EXIT
for _ in $(seq 1 100); do
  [ -S "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/${SOCK_NAME}" ] && break
  sleep 0.2
done
export WAYLAND_DISPLAY="$SOCK_NAME"
./tests/e2e.sh
EOF
scp /tmp/run-e2e-device.sh luke@192.168.3.3:/tmp/run-e2e-device.sh
ssh luke@192.168.3.3 'cd ~/Compositor && nix develop --command bash /tmp/run-e2e-device.sh'
```

E2E 実行中に実機上で並行 `cargo build` を走らせない (session-lock 系が flaky になる)。

### 3.4 外部 notifier (mako) の実機確認

実機には `mako` / `makoctl` / `dbus-send` / `grim` が導入済み。
SSH から DRM compositor を起動し、既存ユーザー session bus
(`/run/user/1000/bus`) で mako を動かす。

```sh
ssh luke@192.168.3.3 'cd ~/Compositor && nix develop .#runtime --command bash -c "
  export XDG_RUNTIME_DIR=/run/user/1000
  SOCK=wayland-misty-mako-\$\$
  MISTY_BACKEND=drm MISTY_DRM_NO_SEAT=1 MISTY_DRM_DEVICE=/dev/dri/card1 \
  MISTY_CONFIG=\$PWD/examples/grid.js MISTY_DPMS_TIMEOUT=0 MISTY_NO_XWAYLAND=1 \
  MISTY_SOCKET=\$SOCK MISTY_BRIDGE_PORT=3941 MISTY_BRIDGE_TOKEN=mako-test \
  \$PWD/target/release/misty-compositor >/tmp/misty-mako-compositor.log 2>&1 &
  COMP=\$!
  sleep 2
  export DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus
  WAYLAND_DISPLAY=\$SOCK mako >/tmp/misty-mako.log 2>&1 &
  sleep 1
  dbus-send --session --print-reply --dest=org.freedesktop.Notifications \
    --type=method_call /org/freedesktop/Notifications \
    org.freedesktop.Notifications.Notify \
    string:misty-test uint32:0 string: string:Hello string:\"Misty device\" \
    array:string: dict:string:variant: int32:5000
  sleep 1
  curl -sf -H \"X-Misty-Token: mako-test\" http://127.0.0.1:3941/api/layers
  kill \$COMP
"'
```

確認結果 (2026-12-18, 実機):
- `mako` は eDP (`misty-drm-EmbeddedDisplayPort-1`) に
  `namespace: "notifications"`, `layer: "top"`, `320x64`, anchor top+right の
  layer surface を作成した。
- `/api/input` で通知中心へ `forward:true` の pointer motion + button click を
  送ると `/api/layers` が `[]` になり、クリック dismiss が完了した。
- 注意: `dbus-send` の mako への引数は `dict:string:variant:` (`a{sv}`) を使う。
  `dict:string:string:` は `InvalidArgs` になる。
- 表示の客観確認は layer surface の登録とクリック dismiss で行った。DRM の
  `grim -o <出力名>` (PNG / `-t ppm`) は 2026-12-19 の再検証で 1920x1080 の画像を
  取得できた。

### 3.5 実機入力検証スクリプト (uinput)

- 前提: `/dev/uinput` が書き込み可能であること。参照実機では既定で
  `root:root 0600` のため、検証前に一時的に
  `sudo chgrp input /dev/uinput && sudo chmod 0660 /dev/uinput` を実行する
  (`luke` は `input` グループ所属)。恒久的には udev rule
  `KERNEL=="uinput", GROUP="input", MODE="0660"` を NixOS 設定へ追加して再ログインする。
  権限が無い場合、スクリプトは SKIP 理由を表示して rc=0 で終了する。
- `scripts/device-verify/uinput-absolute-check.sh`: virtual absolute touch device を
  2 台と absolute pointer を 1 台作り、実機 compositor の `inputDevices` に
  `absolute: true` + connector 付きで現れること、および pointer の正規化座標
  `(0.75, 0.5)` が出力 logical 座標へ写像されることを確認する (IV-1/IV-2)。
  実行には DRM compositor 起動中の `MISTY_TOKEN` / `MISTY_BASE` が必要。
- `scripts/device-verify/uinput-constraint-check.sh`: `examples/fake-pointer-constraints.rs`
  と absolute pointer を組み合わせ、locked / confined 制約中に absolute motion が
  抑止されること、relative motion が維持されること、解除後は absolute motion が
  再び効くことを確認する (IV-3)。`WAYLAND_DISPLAY` も compositor の socket を指すこと。
- `scripts/device-verify/uinput_emit.py`: `--mode touch|pointer` と `--points` で
  uinput device を生成する。`--wait-api-url` を指定すると compositor の
  `inputDevices` に登録されたことを確認してからイベントを送る。
- `ydotool` の virtual device は `absolute=false` として登録され、`ydotool mousemove -a`
  でもカーソルが移動しないことを実機で確認した (uinput の代替にはならない)。
- 実機 DRM の `scripts/drm-smoke.sh` / `scripts/headless-smoke.sh` / `tests/e2e.sh` は
  3.1〜3.3 の手順で実行し、結果は [roadmap.md](roadmap.md) に記録する。

## 4. 実機検証結果 (最新: 2026-12-20, `9ff237a`)

### 2026-12-20: ext-workspace-v1 実装と性能基準 (`performance-check.sh`)

- **ext-workspace-v1 (staging)** を追加 (`src/ext_workspace.rs`)。
  - 固定 workspace index 0..9 + WM で使用中の index + active index を
    `ext_workspace_manager_v1` / `ext_workspace_group_handle_v1` /
    `ext_workspace_handle_v1` で公開する。workspace の `id` は `workspace-<n>`、
    `name` は `<n>`、座標は 1 次元 (`[n]`)、`Activate` capability を広告する。
  - クライアントの `wl_output` bind を `OutputHandler::output_bound` で受け、
    workspace group へ `output_enter` を送る。workspace handle の `activate` 要求で
    `state.wm.set_workspace()` + `restore_wm_visible()` + relayout を実行し、
    active state を bound client へ通知する。
  - 回帰: `examples/fake-ext-workspace.rs` を追加し、headless E2E に
    manager/group/workspaces 広告 (output 紐付け・0..9・active=0)、activate 要求 →
    `/api/state.workspace` 更新、HTTP workspace 変更の state 通知、stop の
    `finished` の 4 項目を追加した。E2E の `capabilities` に `ext-workspace` を追加。
  - 実機の隔離 headless session で実 Waybar 0.15.0 の `ext/workspaces` モジュールを
    確認した: Waybar が `ext_workspace_manager_v1` を bind し、group の
    `output_enter`、workspace 0..9 (`id="workspace-N"`, `name="N"`, 座標 `[N]`,
    active state) を受信。workspace ボタン click で Waybar が
    `ext_workspace_handle_v1.activate()` + `manager.commit()` を送り、
    `/api/state.workspace` が 0→1 へ切り替わり、server からの active state 更新と
    bar の damage 再描画を確認した (`/api/errors` 0)。
- **性能基準と計測** ([performance.md](performance.md)): `scripts/device-verify/performance-check.sh`
  を追加。公開 bridge のみで対象出力へ一時的な per-output 全画面 CSS animation
  overlay を設定し、idle 2s / daily pointer-motion 3s / animation 5s を計測する
  (`/api/eval` 不使用、既存 per-output overlay があれば SKIP)。
  - 実機 DRM eDP 1920x1080 (Waybar layer のみ、window 0、gate):
    idle `frames_total_delta=2` / `frames_skipped_delta=116`、daily `frames=172` /
    `last_frame_ms` p95=0.62ms、animation 5s `frames=176` / `overlay_renders=176` /
    `last_frame_ms` p95=17.95ms max=19.46ms / `overlay_ms` p95=3.51ms max=3.61ms、
    effective fps=35.20 (diagnostic)。**PASS=6 / FAIL=0**。
  - 実機 DRM eDP 1920x1080 (Waybar + foot + Firefox、window 2、stress):
    idle `frames_total_delta=17` / `frames_skipped_delta=41`、daily `frames=172` /
    `last_frame_ms` p95=1.58ms max=13.23ms、animation 5s `frames=259` /
    `overlay_renders=259` / `last_frame_ms` p95=17.86ms max=18.29ms /
    `overlay_ms` p95=3.99ms max=4.64ms、effective fps=51.79 (diagnostic)。
    **PASS=6 / FAIL=0**。
  - 連続フルスクリーンアニメーションの effective fps は反復実行で 35〜58fps と
    ばらつき、60fps を安定維持できなかった (2画面同時 soak は平均約 25.5ms /
    最大 28.37ms で約 38fps)。Core 1.0 は daily interactive workload の
    `last_frame_ms` p95 <= 8ms を 60fps frame budget の判定基準とし、R-2 GPU
    migration は v1.0.0 blocker にせず P1 再評価項目として保留した。

### 2026-12-20: 外部クライアント追加互換性検証 (Waybar popup / launcher / 実アプリ IME / swaylock 調査)

- 稼働中の Ly DRM セッションは停止・ロックせず、実機の system profile release binary
  (`/run/current-system/sw/bin/misty-compositor`) を 2 出力 1920x1080 の隔離 headless
  セッションで起動し、実クライアントを接続して検証した。IME 検証は private
  `dbus-run-session` と隔離 `XDG_CONFIG_HOME` を使い、ユーザーの fcitx5 profile を変更
  しないようにした。`MISTY_IME_CLIENTS` には実 ELF
  `/nix/store/iwsqpszillk2zaaw4458gvs35kj0gxkp-fcitx5-5.1.23/bin/fcitx5` を指定し、
  実体 wrapper `/run/current-system/sw/bin/fcitx5` を起動した。
- 更新後の `scripts/device-verify/client-compat-check.sh` の最終結果:
  **PASS=36 / FAIL=0 / SKIP=4**。SKIP は grim/swaybg (headless は描画出力なし)、
  swaylock (実 DRM 手動確認待ち)、slurp (対話操作)。`/api/errors` 0 件、終了後
  windows/layers 0。Waybar 12 項目・launcher 新規 4 項目・実アプリ IME 3 項目を含む。
- Waybar 0.15.0: tooltip の hover で `get_popup` → `xdg_popup.configure` (例 `137x46`)
  が発生し leave で破棄、右クリックで context menu の `xdg_popup.configure` (例
  `191x38`) が発生して項目クリックが `menu-actions` のコマンドを実行し Waybar は生存。
  出力別 JSON 配列で出力ごとに異なる height/margin を設定でき、例: top
  `height=32,margin-top=4` → layer y=4/h=32/exclusive=32/usableY=36、bottom
  `height=40,margin-bottom=10` → y=1030/h=40/exclusive=40/usableH=1030。隔離
  `MISTY_SCALE=1.5` compositor で出力 logical `1280x720/scale=1.5`、Waybar layer
  `1280x32`、`wl_output.scale(2)` / `set_buffer_scale(2)` / buffer `2560x64` を確認し
  errors 0。Waybar 自身は `keyboard_interactivity=none` を要求しバー/メニューは
  ポインタ駆動 (キーボード入力はバーに届かない; キーボード操作は wofi/fuzzel の
  exclusive layer 側で確認)。
- ランチャー: wofi 1.5.3 は隔離 `XDG_DATA_*` に置いた一時 `.desktop` に対し `Enter`
  (keycode 36) で起動、候補のダブルクリック (既定 `single_click=false` のため単クリックは
  選択のみ、layer local y=45 付近) で起動し layer が消滅。fuzzel 1.15.0 は `.desktop`
  2 件で `Down` (116) + `Enter` が 2 件目のみ起動し、候補クリックでも起動して layer が
  消滅した。
- 実アプリ IME (fcitx5 5.1.23 + mozc): kitty 0.49.2 の通常 text-input-v3 は `a` の後
  mozc `あ` + Enter で子プロセス stdin に `b'\xe3\x81\x82\n'` (Enter 2 回: preedit
  commit と改行)。GTK entry (zenity 4.2.2、`GTK_IM_MODULE` / `QT_IM_MODULE` /
  `XMODIFIERS` を unset) は `あ\n` 出力。Firefox 157.0.1 は `WAYLAND_DEBUG=1` ログで
  `commit_string("あ")` と `set_surrounding_text("aあ", 4, 4)` を確認した
  (document.title は入力値を反映しなかったため DOM title ではなく protocol ログで判定)。
  実行時は `MISTY_COMPAT_IME=1` と
  `MISTY_ZENITY=/nix/store/j8j81lch43wxm82h2nskcy0hxfmrf042-zenity-4.2.2/bin/zenity`
  を使用した。
- swaylock-effects 1.7.0.0 (`/nix/store/1kkjijzp05zfm2kiqd5k7vai0rds2sw8-swaylock-effects-1.7.0.0/bin/swaylock`)
  の調査結果: 隔離 winit + `MISTY_SESSION_LOCK_CLIENTS` + 検証専用 PAM mock
  (`LD_PRELOAD`) では `session_lock pending` → `get_lock_surface` →
  `configure(1280,800)` → ack/attach/commit まで進んだが、Misty の winit locked render は
  意図的に物理 present evidence を追加しない設計のため 2 秒で
  `locked frame deadline expired` となり `finished` が送られ、`session_locked=true` は
  確定しなかった。隔離 headless は描画・present がなく、swaylock-effects が lock 前に
  `zwlr_screencopy_manager_v1.capture_output` を待つため lock 要求まで到達しない。
- 実機の現行 Ly DRM session は `/etc/nixos/configuration.nix` に
  `MISTY_SESSION_LOCK_CLIENTS` が無く session-lock global が fail-closed で無効であり、
  稼働中セッションを守るためロックしなかった。実クライアントの手動ロック・解除確認は
  次の root 作業をユーザーが行ったうえで DRM session 上で実施する必要がある:
  1. `/etc/nixos/configuration.nix` の `MISTY_SESSION_LOCK_CLIENTS` に実 swaylock 実行
     ファイル (例: 上記 store path の `.../bin/swaylock`、実運用では Nix package の
     該当バイナリ) を追加する。
  2. `sudo nix flake update` と `sudo nixos-rebuild boot` (または `switch`) の後、
     再起動して DRM Misty session へログインする。
  3. その session の端末で `MISTY_COMPAT_SWAYLOCK_MANUAL=1` を付けて
     `client-compat-check.sh` を実行する (または `swaylock` を直接起動する)。ロック中に
     実パスワードを入力して解除し、`/api/stats/frame` の `session_locked` /
     `session_lock_confirmed` が false→true、解除後 false / `session_lock_owner=none`
     へ戻ることを確認する。script は `MISTY_COMPAT_SWAYLOCK_TIMEOUT` (既定 180 秒) で
     解除待ち時間を変更できる。
- 検証終了後、隔離 headless compositor と一時 socket / bridge socket を停止・削除した。

### 2026-12-20: Ly セッション Exec 修正と一時 wrapper 撤去 (`9ff237a`)

- 一時回避策 (`MISTY_LAUNCHER` を store-path wrapper にする設定) を撤去して
  通常値へ戻したところ、Ly から `Misty (standard)` を選んでも即座にログイン画面へ
  戻った。xsession ログに `env: '--show': No such file or directory` が記録されていた。
- 原因は Ly が `.desktop` の `Exec=` 内で二重引用符付きの
  `"MISTY_LAUNCHER=/run/current-system/sw/bin/wofi --show drun"` を空白で分割して
  しまうことだった。`Settings` / `configFile` / `extraArgs` を Exec に直接書く方式を
  やめ、`9ff237a` で NixOS module が空白を含まない store-path の
  `misty-session-<template>` ランチャースクリプトを生成し、`.desktop` の `Exec=` は
  そのパスだけを指すように修正した。
- 実機を `9ff237a` へ更新し、一時 wrapper を撤去した
  `MISTY_LAUNCHER = "/run/current-system/sw/bin/wofi --show drun";` の設定で Ly から
  `Misty (standard)` が起動することを確認した。生成された
  `misty-standard.desktop` の `Exec=` は
  `/nix/store/...-misty-session-standard` を指し、ランチャー内では
  `env 'MISTY_LAUNCHER=/run/current-system/sw/bin/wofi --show drun' ... \
  misty-compositor --template standard` として1引数にクォートされていた。
- 起動後のプロセス環境変数は
  `MISTY_LAUNCHER=/run/current-system/sw/bin/wofi --show drun` を1つの値として保持し、
  `GET /api/templates` は `active:"standard"`、`GET /api/errors` は `count:0`、
  `GET /api/version` は `apiVersion:"1.0.0"` を返した。
- 不要になった実機上の一時スクリプト (`fix-ly-standard-start.sh` /
  `remove-ly-launcher-workaround.sh` / `recover-ly-session.sh`) を削除した。

### 2026-12-20: 再起動後の Ly Standard / CSD 修正・crane 反映確認 (`876894c`)

- 実機 `/etc/nixos/flake.lock` は `misty` を `876894c` (crane による依存キャッシュ
  分割を含む) に更新済み。Ly から `Misty (standard)` を起動し、新 store の
  `/nix/store/3plywnlnjc65xnnxlqhfiy6awq1siq01-misty-compositor-0.1.0/bin/misty-compositor --template standard`
  が動作していることを確認した。
- 実機 DRM セッションで `GET /api/version` は `compositor:"0.1.0"` /
  `apiVersion:"1.0.0"`、`GET /api/templates` は `active:"standard"`、
  `GET /api/outputs` は eDP 1920x1080 (`scale:1.0`)、`GET /api/errors` は
  `count:0`、`/api/windows` の foot 窓は `x:8,y:8,w:1904,h:1064` を返した。
- ユーザーが再起動後に目視確認し、Terminal / Firefox の縦横比と Firefox の右・下の
  黒余白が解消していることを確認した。
- この時点では Ly 起動の一時回避策 (`MISTY_LAUNCHER` を `misty-launcher` の
  store path にする設定) が `/etc/nixos/configuration.nix` に残っていた。

### 2026-12-20: CSD 影マージンによる Firefox の非一様スケール修正 (`88b3696`)

- 実機で Standard セッションの Firefox を確認すると、内容が縦横別に縮小されて
  右・下に黒い余白が出ていた。原因は `window_geometry_for_display` が Firefox の
  ルート surface 全体 (`1952x1112`、CSD 影マージン込み) を基準に
  `display_size` (`1904x1064`) へスケールしていたこと。XDG window geometry
  (`24,21,1904x1064`) の内容サイズを基準にし、通常窓は等倍描画、光学ズーム時だけ
  表示サイズへスケールするよう修正した。
- 実機の隔離した weston headless + 新 release winit セッションで Firefox を起動し、
  CSD 影マージン込みでも内容が 1904x1064 で等倍描画され、右・下の余白が解消する
  ことを確認した。unit test (`pointer_tests`) は **19 passed**、E2E は通常窓 1:1
  描画に合わせて P0 XDG subsurface leaf の click 座標を更新し
  **458 passed / 0 failed** を確認した。

### 2026-12-20: GitHub flake input 検証 (`2133887`)

- 検証当時 Repository は private (旧名 `krluke/Compositor`) だったため、実機から
  `github:` の HTTPS fetcher は 404 になった。実機には GitHub SSH 認証があるので
  `git+ssh://git@github.com/krluke/Compositor?ref=main` を使用した。
  (その後 Repository は public `github:krluke/misty` へ変更された。)
- `/etc/nixos` をコピーした検証用 flake (`/home/luke/misty-github-flake-test`) で
  `misty.url` を GitHub SSH URL に変更し、`nix flake update misty` が
  `2133887becc2d49ddb222d4d31d3d771884025b2` を取得すること、および
  `nixosConfigurations.nixos-btw` が `misty.nixosModules.default` 経由で
  `programs.misty.package = "misty-compositor-0.1.0"`、
  `misty-tty1.service` の ExecStart を生成することを確認した。
- `nix build --no-link ...config.system.build.toplevel` が成功 (12m12s、19 derivations)。
  生成された `/nix/store/prlmhm3d9f2cnf6jh2piwpl95hwrqf97-misty-compositor-0.1.0/bin/misty-compositor`
  を実際に起動し、`--version` / headless compositor / `/api/version` /
  `/api/outputs` / `/api/errors` (0件) を確認した。
- 注意: 実機の `/etc/nixos/flake.nix` 変更・`nixos-rebuild switch|boot`・再起動は
  root 権限が必要なため、この検証では未適用。適用後に
  `misty-tty1.service` の MainPID/exe が GitHub input 由来の package を指し、
  `--template atlas` で 2 出力が起動することを確認する。
  private Repository のまま root の rebuild で GitHub から取得する場合は、
  Nix の `access-tokens` 設定または public 化/root 側の SSH 認証が必要。

### 2026-12-20: 外部クライアント互換性チェック (`client-compat-check.sh`)

- `scripts/device-verify/client-compat-check.sh` を追加。インストール済みバイナリだけを
  検査し、未導入・対話操作は SKIP する非破壊チェック。
- 実機の新 release DRM build (`795ac34`) を 2 出力 1920x1080 の headless セッションで
  起動し、system profile / system の実クライアントを接続して実行:
  **PASS=22 / FAIL=0 / SKIP=6** (grim / swaybg は headless 描画なしのため SKIP、
  swaylock/slurp/Firefox/fcitx5 は自動化対象外で SKIP)。Waybar 5 項目 (exclusive zone・
  local usable・`Misty.output()` 一致・click・停止復帰)、mako 4 項目 (通知受理・layer・
  2 通知のスタック `h 76 -> 152`・stacked click dismiss)、foot / kitty の起動・終了、
  wofi / fuzzel の layer 起動・Esc 終了、swayidle 常駐、wl-clipboard round-trip、
  Xwayland capability を確認。
- この検証で wofi/fuzzel の `keyboard_interactivity=exclusive` layer が map 時に
  自動でキーボードフォーカスを取得しない互換性バグを発見し、`795ac34` で修正・
  回帰テスト化した (headless E2E 458 passed / 0 failed)。
- 稼働中の実機 DRM セッション (旧 Nix service binary) でも実行し、Waybar の旧 binary に
  よる既知 2 失敗を除き、grim 2 出力 screencopy・swaybg wallpaper layer・
  fuzzel/wofi layer・foot/kitty・mako・Xwayland capability が PASS することを確認した。

### 2026-12-20: Waybar exclusive zone P0 修正 (`81f3a19`)

- `git bundle` 同期後の `cargo build --locked --release --features drm` は成功。
  実機の稼働中 DRM サービス (`misty-tty1.service`) は停止権限なしで維持したまま、
  同じ release バイナリを `MISTY_BACKEND=headless` / 2 出力 (1920x1080) で独立起動し、
  system profile の実 **Waybar v0.15.0** と foot を接続して検証した
  (Waybar の layer-shell / exclusive zone 経路は backend 非依存)。
- 結果: **PASS=9 / FAIL=0**。
  - 1920x1080 2 出力で Waybar が `top` / `1920x32` / `exclusive_zone=32` の
    layer surface を両出力に登録。
  - commit 直後に `/api/outputs` が両出力とも `usableX=0, usableY=32, usableW=1920,
    usableH=1048` へ更新 (明示 relayout なし)。`/api/output` の
    `Misty.output().usable` も一致。
  - `__misty_on_layout` の `output.usable*` を使う設定で foot が bar 起動前
    `(8,8,1904,1064)` → 起動後 `(8,40,1904,1032)` へ自動再配置され、Waybar 停止で
    `(8,8,1904,1064)` へ復帰。
  - `forward:true` pointer click で custom module の `on-click` が発火。
    `/api/errors` は 0 件。
- 回帰: ローカル headless E2E **457 passed / 0 failed**。Waybar の
  popup/tooltip/context menu、出力別設定、`ext-workspace-v1` は未検証項目として
  [client-compatibility.md](client-compatibility.md) に残る。

### 2026-12-20: uinput IV-1/2/3

- 実機 `/dev/uinput` に `input` グループ書き込み権限を付与して実行。
- `scripts/device-verify/uinput-absolute-check.sh`:
  **PASS=2 / FAIL=0**。2 台の virtual absolute device が `absolute: true` +
  `connector: "eDP-1"` で検出され、absolute pointer `(0.75, 0.5)` は
  1920x1080 出力で `(1438.56, 539.46)` (期待 `(1440, 540)`) へ移動した。
- `scripts/device-verify/uinput-constraint-check.sh`:
  **PASS=4 / FAIL=0**。locked / confined の各ケースで absolute motion 抑止・
  relative delta 維持・unmap/終了後の release 復帰を確認。confined は
  `FAKE_POINTER_CONSTRAINTS_REGION=0,0,960,540` の領域外移動で検証した。
- 既存バグ修正: `uinput_emit.py` の `ctypes.byref` ioctl 引数エラーを修正し、
  pointer mode / `--points` / device 登録待ちを追加。`nix/package.nix` の
  check phase に runtime library path を追加 (Nix sandbox の unit test で
  `NoWaylandLib` になっていた問題)。

### 2026-12-20: NixOS module 実ログイン起動 / physical hotplug / 2画面 30 分 soak

- NixOS module 検証用ドラフト (`programs.misty`: `user="luke"`, `autoStart=true`,
  `template="standard"`, `templateDir="/home/luke/Misty-Ecosystem/misty-ui/templates"`,
  `MISTY_DRM_DEVICE=/dev/dri/card1`, `/dev/uinput` udev rule) を実機で
  `nixos-rebuild boot` 後再起動して確認。`misty-tty1.service` が tty1 / logind
  `seat0` セッション (`c1`) で active、`--template standard` を読み込み、bridge は
  既定 port `3939`、2 出力 (eDP/HDMI 1920x1080) を認識、`/api/errors` 0 件。
- 自動再起動: `MainPID` を `kill -9` すると systemd が約 2 秒後に新しい PID で
  再起動 (`965 -> 1467`, `NRestarts=1`)、bridge・2 出力とも復帰した。
- physical connector hotplug (HDMI ケーブルを手動で抜き差し):
  - UNPLUG 21:41:59: 出力数 1 (eDP のみ、HDMI 消失)
  - REPLUG 21:42:01: 出力数 2 へ復帰
  - eDP は sceneId `1` のまま document を維持。HDMI は旧 sceneId `2` から新しい
    正の sceneId へ再作成され (リンク再確立中の再接続で複数回再作成後、最終的に
    soak 開始時点で `5` に安定)、専用 per-output overlay source も保持・復元。
  - 両出力 1920x1080、`grim -o` キャプチャ成功 (画素色でも左右の専用オーバーレイ
    `#102a43` / `#4a1f2b` を確認)。`/api/errors` 0 件、service active、
    `NRestarts=1` 不変、journal に panic/render エラーなし。
- 2画面 30 分 soak (`/tmp/misty-soak-run`, 1801.54s, **PASS**):
  - 358 samples で出力数・解像度・sceneId (`eDP=1`, `HDMI=5`)・service・
    `/api/errors` 0 件を継続確認。failures 0。
  - 2 ウィンドウを生成し 2 分ごとに 1 つ閉じて再生成 (計 16 spawn / 14 rotate
    close、終了後は全ウィンドウ 0)。1.5 秒ごとに eDP/HDMI 境界を跨ぐ absolute
    pointer 移動を 1120 回送信。
  - 両出力に一時 CSS アニメーションオーバーレイを表示して連続描画:
    `frames_total` 712→69864、`overlay_renders` 1229→138389。
    `last_frame_ms` は最大 28.37ms (2 画面同時フルアニメーション負荷、平均約
    25.5ms)、`last_frame_ms` の静止/単画面基準とは別枠の計測値。
  - 5 分ごとに eDP/HDMI を `grim -o` キャプチャして各 5 回とも 1920x1080 を
    確認。service の MainPID/`NRestarts` 不変、FD 数 83〜93 で推移、
    `MemoryCurrent` 一定、エラーなし。
  - 終了後は一時オーバーレイ解除 (`overlaySources` 空)、ウィンドウ 0、
    最終キャプチャ両出力 1920x1080、`/api/errors` 0 件を確認。

### 2026-12-20: Misty-Ecosystem flagship シナリオ (Atlas / misty-web / mako / fcitx5)

- 外部テンプレート/クライアントを現行 core 契約へ同期:
  - `misty-web`: dashboard の bridge 既定 port を 3939 (`?base=` 上書き可) に変更し、
    削除済み `/api/notify` ボタン/呼び出しを除去。host の既定 base も 3939。
    `misty-web-host-check.sh` は既存 systemd セッション向けに
    `MISTY_SKIP_COMPOSITOR_RESTART=1`、token file 自動読取、`?base=` 渡しに対応。
  - `misty-ui`: 端末/ランチャーを外部クライアント実体へ差し替えられる
    `MISTY_TERMINAL` / `MISTY_TILE_TERM` / `MISTY_LAUNCHER` を追加。
- `misty-web` host + Firefox dashboard (実機 Atlas セッション上, HDMI 出力):
  **PASS=10 / FAIL=0** — dashboard 配信、Firefox 窓の出現、出力固定 (`misty-drm-HDMIA-1`)、
  fullscreen、Ctrl+W 消費、窓クローズ後の自動再起動、host 生存、SIGTERM 終了、
  host 終了後の Firefox 停止、`DELETE /api/rules` 解除を確認。
- 標準 notifier `mako`: **PASS=3 / FAIL=0** — D-Bus 通知受理、eDP の
  `notifications` layer surface (`top`, `320x64`, anchor top+right)、
  forwarded click による dismiss (`/api/layers=[]`) を確認。
- Atlas / 外部クライアント flagship セッション (NixOS systemd `--template atlas`,
  `MISTY_SUPER=1`, `foot` / `wofi` を system profile へ導入):
  - service active (MainPID 1133, `NRestarts=0`)、eDP/HDMI 1920x1080 (sceneId 1/2)、
    `/api/templates.active=atlas`、Atlas menu Marks (`menu:ws:0`, `menu:new`)、
    `/api/errors` 0 件、両出力 `grim -o` キャプチャ成功。
  - `Super+Enter`: menu → workspace 入室。workspace で `Super+Enter` により
    `foot` terminal tile を起動 (window id 1, 1904x1064, appId foot, eDP) し、
    `tile:0` Mark (白枠) を確認。`Super+Q` で tile/window を削除。
  - `Super+A`: 外部 `wofi --show drun` を起動し、`/api/layers` に
    `namespace=wofi`, `layer=top`, `960x432`, `keyboard=exclusive` の layer surface を確認。
  - `Super+grave`: workspace → menu 復帰と menu Marks の再描画を確認。
  - fcitx5 IME: allowlist に実体 binary
    `...-fcitx5-5.1.23/bin/fcitx5` を指定。eDP 専用 overlay の `<input>` を focus し、
    `/api/state.overlayIme` が `active=true`, `server.activeTextInput=overlay`,
    `/api/ime.keyboard_grabbed=true` になることを確認。English tap `0 -> 1` 文字、
    mozc Japanese tap `1 -> 4` UTF-8 bytes (+3, 「あ」) を確認 (**PASS=6 / FAIL=0**)。
  - 終了後クリーンアップ: 一時 per-output overlay 解除 (`perOutput=[]`)、
    windows/layers 0、Atlas menu 復帰、`/api/errors` 0、service active 維持。
- この検証で使ったテンプレート/クライアント (ローカルの `Misty-Ecosystem` 等) は
  ユーザーが借用した外部の検証素材であり、コアの成果物・公開条件ではない。
  残るコア側の実務は Waybar exclusive zone の P0 修正と互換性マトリクス検証、
  `v1.0.0` タグ付け ([roadmap.md](roadmap.md) §0.7)。

### 2026-12-19: コア検証 (`4c9a663` / release DRM build)

- `git bundle` 同期: `deployed` を fast-forward。実機の未追跡
  (`docs/atlas/`, `samples/`, `scripts/dpms-test.sh`, `scripts/partial-test.sh`) は保持。
- `cargo build --locked --release --features drm`: 成功。
- `scripts/drm-smoke.sh` (`MISTY_DRM_DEVICE=/dev/dri/card1`, `MISTY_DRM_NO_SEAT=1`):
  **6 passed / 0 failed**。eDP + HDMI の 2 出力を確認。2026-12-19 の再実行では
  `/api/stats/frame` は `last_frame_ms=1.66`, `overlay_renders=2`,
  `occluded_elements=0`, `overlay_animating=false`。
- `scripts/headless-smoke.sh`: **5 passed / 0 failed**。
- `tests/e2e.sh` (weston headless, `/tmp/run-e2e-device.sh`):
  **449 passed / 0 failed** (2026-12-19, `5aa7c6d`)。新規セクション
  `IME popup position tracking (headless)` / `client drag-and-drop (IV-4)` /
  `accessibility` / `high-contrast` / config reload 連続性 / Stage 1 契約
  (`/api/state` 監視フィールド, `requires.api` 拒否) を含む。
- DRM `grim -o <出力名>` は PNG / `-t ppm` とも 1920x1080 の画像取得に成功
  (2026-12-19 再検証)。
- `scripts/device-verify/uinput-absolute-check.sh`:
  `/dev/uinput` が書き込み不可のため SKIP (rc=0)。udev rule 追加後に再実行する。
- ローカル: `cargo test --locked` 521 passed、`cargo test --locked --features drm`
  540 passed、fmt/clippy(default+drm) clean。

### 2026-12-18 の記録 (`2168242`)

- 実機 `tests/e2e.sh`: 446 passed / 0 failed。
- ローカル: `cargo test --locked` 517 passed、`--features drm` 536 passed。
- `drm-smoke.sh`: 6 passed / 0 failed (`last_frame_ms=1.54`)。
