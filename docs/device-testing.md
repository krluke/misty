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

### 3.5 実機入力検証スクリプト

- `scripts/device-verify/uinput-absolute-check.sh`: `/dev/uinput` が書き込み可能なら
  virtual absolute touch device を 2 台作り、実機 compositor の `inputDevices` に
  `absolute: true` + connector 付きで現れることを確認する (IV-1/IV-2)。
  実機では `/dev/uinput` が `root:root 0600` で `sudo` にパスワードが必要なため、
  現状は環境制約で SKIP になる。恒久的に有効化する場合は udev rule
  `KERNEL=="uinput", GROUP="input", MODE="0660"` を追加して再ログインする。
- `ydotool` の virtual device は `absolute=false` として登録され、`ydotool mousemove -a`
  でもカーソルが移動しないことを実機で確認した (uinput の代替にはならない)。
- 実機 DRM の `scripts/drm-smoke.sh` / `scripts/headless-smoke.sh` / `tests/e2e.sh` は
  3.1〜3.3 の手順で実行し、結果は [roadmap.md](roadmap.md) に記録する。

## 4. 実機検証結果 (最新: 2026-12-19, `5aa7c6d` / release DRM build)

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
