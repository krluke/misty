#!/usr/bin/env bash
# 実機 (2画面 DRM) で Misty と外部IME (fcitx5) を正しい設定で起動する。
#
#   ./scripts/run-misty-release.sh [config]
#
# 日本語入力が dead になる既知の2原因をこのスクリプトで防ぐ:
#
#   1) MISTY_IME_CLIENTS に **実行される実体binary** を指定する。
#      Nix の `fcitx5-with-addons` の bin/fcitx5 は makeCWrapper で作られた
#      C ラッパーで、実行時に別packageの実体binaryを exec する。ラッパー側の
#      path を許可すると device/inode が一致せず `ime global denied` になり、
#      キーがそのまま client へ届くだけ (日本語入力が一度も発火しない)。
#      -> MISTY_IME_CLIENTS には「実際に Wayland へ接続する process の
#         /proc/<pid>/exe」と一致するpathを書く。
#
#   2) compositor が global を広告し終えてから IME を接続させる。
#      同時起動すると identity 判定が exec 途中の process を参照して誤 deny
#      される。bridge が応答してから IME を起動し、denied が残れば IME だけを
#      再起動する。
#
# どちらの許可リストも省略しない:
#   - MISTY_IME_CLIENTS を空にすると IME global が全面無効化される。
#   - MISTY_SESSION_LOCK_CLIENTS を省略すると session-lock global が
#     fail-closed で全面無効化される (IME とは別の許可リスト)。
#   - MISTY_SESSION_LOCK_RECOVERY_CLIENTS を省略すると、死亡したlock ownerを
#     引き継ぐrecovery client が一 nobody も許されない (fail-closed)。
#     session-lock recovery (D-4) の目視確認にはこれが必須。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

CONFIG="${1:-${MISTY_CONFIG:-/tmp/misty-ime-two-screen-test.js}}"
BIN="${MISTY_BIN:-$ROOT/target/release/misty-compositor}"
BRIDGE_PORT="${MISTY_BRIDGE_PORT:-3940}"
BRIDGE_TOKEN="${MISTY_BRIDGE_TOKEN:-misty-ime-test-87efd17}"
BRIDGE="http://127.0.0.1:$BRIDGE_PORT"
WAYLAND_SOCKET="${MISTY_SOCKET:-wayland-misty-0}"
DRM_DEVICE="${MISTY_DRM_DEVICE:-/dev/dri/card1}"
LOG="${MISTY_COMPOSITOR_LOG:-/tmp/misty-device-compositor.log}"
IME_LOG="${MISTY_IME_LOG:-/tmp/misty-device-fcitx.log}"

# IME の起動に使うbinary (ラッパー可) と、その実体 (allowlist に書く)。
IME_BIN="${MISTY_IME_BIN:-$(command -v fcitx5 || true)}"
IME_REAL="${MISTY_IME_CLIENTS:-}"
if [ -z "$IME_REAL" ] && [ -n "$IME_BIN" ]; then
    # Nix の C ラッパーは `.<name>-wrapped` の実体を exec する。
    # 先に実体pathへ解決してから sibling を探す (PATH 上の symlink を
    # そのまま使うと sibling が解決できない)。
    resolved_bin="$(readlink -f "$IME_BIN" 2>/dev/null || true)"
    for candidate in "$(dirname "$resolved_bin")/.fcitx5-wrapped" "$resolved_bin"; do
        resolved="$(readlink -f "$candidate" 2>/dev/null || true)"
        if [ -n "$resolved" ] && [ -x "$resolved" ]; then
            IME_REAL="$resolved"
            break
        fi
    done
fi
if [ -z "$IME_REAL" ]; then
    echo "run-misty-release: IME executable not found (set MISTY_IME_BIN)" >&2
    exit 1
fi
# session-lock を許すclient。primary (lockする側) と recovery (引き継ぐ側) は
# 別の allowlist になる (`MISTY_SESSION_LOCK_RECOVERY_CLIENTS`)。
# recovery を許さないと takeover が一切成立しない (fail-closed)。
LOCK_EXAMPLE_DIR="$ROOT/target/debug/examples"
SESSION_LOCK_CLIENTS="${MISTY_SESSION_LOCK_CLIENTS:-$LOCK_EXAMPLE_DIR/fake-session-lock,$LOCK_EXAMPLE_DIR/fake-session-lock-recovery}"
SESSION_LOCK_RECOVERY_CLIENTS="${MISTY_SESSION_LOCK_RECOVERY_CLIENTS:-$LOCK_EXAMPLE_DIR/fake-session-lock-recovery}"
# compositor は nix closure 内の libEGL が必要なので runtime shell 内で起動する。
NIX_BIN="${NIX_BIN:-$(command -v nix || echo /run/current-system/sw/bin/nix)}"

# `MISTY_ALLOW_EVAL=1` は「任意JSを実行できる」ので既定では無効。
# 実機計測 (scripts/device-verify/*) は eval 経由の操作を使うため、
# 呼び出し側が明示したときだけ compositor へ引き継ぐ。
EVAL_ENV=()
if [ -n "${MISTY_ALLOW_EVAL:-}" ]; then
    EVAL_ENV=(MISTY_ALLOW_EVAL="$MISTY_ALLOW_EVAL")
    echo "run-misty-release: eval is ENABLED (MISTY_ALLOW_EVAL=$MISTY_ALLOW_EVAL)"
fi

export WAYLAND_DISPLAY="$WAYLAND_SOCKET"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
export XMODIFIERS=@im=fcitx
export GTK_IM_MODULE=fcitx
export QT_IM_MODULE=fcitx
export DISPLAY=
export DBUS_SESSION_BUS_ADDRESS="${DBUS_SESSION_BUS_ADDRESS:-unix:path=$XDG_RUNTIME_DIR/bus}"

stop_ime() {
    pkill -f "\.fcitx5-wrapped" 2>/dev/null || true
    pkill -x fcitx5 2>/dev/null || true
    sleep 2
}

start_ime() {
    rm -f "$IME_LOG"
    nohup "$IME_BIN" -D --replace --verbose key_trace=5,default=4 >>"$IME_LOG" 2>&1 &
    echo $!
}

stop_ime
# 既存の compositor を確実に停止してから起動する。
#
# 終了を待たずに新しい compositor を起動すると、DRM device を旧 process が
# 握ったままになり、新規起動が
#   Error: drm device: Access(... Failed to disable connectors ... Permission denied)
# で失敗する。compositor は SIGTERM を受けると猶予10秒の watchdog で必ず
# 終了するが、固定 sleep ではなく「実際に終了するまで」を待つ。
#
# 判定は `pgrep` ではなく /proc の state で行う。`pgrep` は終了済み
# (zombie) にも一致するので、init が回収するまでの間だけ待ってしまう。
compositor_running() {
    local pid state
    for pid in $(pgrep -f "target/release/misty-compositor" 2>/dev/null); do
        [ -r "/proc/$pid/stat" ] || continue
        # comm は "(" ")" を含むので、最後の ") " 以降の state を見る。
        state="$(sed -e 's/^.*) //' "/proc/$pid/stat" 2>/dev/null | cut -d' ' -f1)"
        # 'Z' = 終了済み (親が wait していないので zombie になっているだけ)
        [ "$state" = "Z" ] && continue
        return 0
    done
    return 1
}
pkill -f "target/release/misty-compositor" 2>/dev/null || true
for _ in $(seq 1 60); do
    compositor_running || break
    sleep 0.25
done
pkill -9 -f "target/release/misty-compositor" 2>/dev/null || true
sleep 1

rm -f "$LOG"
nohup "$NIX_BIN" develop .#runtime -c env \
    MISTY_BACKEND=drm \
    MISTY_DRM_NO_SEAT=1 \
    MISTY_DRM_DEVICE="$DRM_DEVICE" \
    MISTY_CONFIG="$CONFIG" \
    MISTY_DPMS_TIMEOUT="${MISTY_DPMS_TIMEOUT:-0}" \
    MISTY_IME_CLIENTS="$IME_REAL" \
    MISTY_SESSION_LOCK_CLIENTS="$SESSION_LOCK_CLIENTS" \
    MISTY_SESSION_LOCK_RECOVERY_CLIENTS="$SESSION_LOCK_RECOVERY_CLIENTS" \
    MISTY_SOCKET="$WAYLAND_SOCKET" \
    MISTY_BRIDGE_PORT="$BRIDGE_PORT" \
    MISTY_BRIDGE_TOKEN="$BRIDGE_TOKEN" \
    ${EVAL_ENV[@]+"${EVAL_ENV[@]}"} \
    RUST_LOG="${RUST_LOG:-misty_compositor=debug,smithay=debug}" \
    "$BIN" >>"$LOG" 2>&1 &
echo "compositor pid=$! config=$CONFIG"
echo "ime allowlist (real binary): $IME_REAL"
echo "session-lock allowlist: $SESSION_LOCK_CLIENTS"
echo "session-lock recovery allowlist: $SESSION_LOCK_RECOVERY_CLIENTS"

for _ in $(seq 1 120); do
    if curl -sf --max-time 2 -H "X-Misty-Token: $BRIDGE_TOKEN" "$BRIDGE/api/outputs" >/dev/null 2>&1; then
        echo "compositor ready"
        break
    fi
    sleep 0.25
done
sleep 3

for attempt in 1 2 3; do
    ime_pid="$(start_ime)"
    echo "ime pid=$ime_pid (attempt $attempt)"
    sleep 8
    if ! grep -q "ime global denied for client pid=$ime_pid" "$LOG"; then
        echo "IME global granted"
        break
    fi
    echo "IME global denied for the IME; restarting the daemon"
    stop_ime
done

echo "--- processes ---"
pgrep -af "misty-compositor" || echo "compositor NOT RUNNING"
pgrep -af "fcitx5" || echo "fcitx5 NOT RUNNING"
echo "--- allowlist log ---"
grep -iE "MISTY_IME_CLIENTS|MISTY_SESSION_LOCK_CLIENTS|MISTY_SESSION_LOCK_RECOVERY_CLIENTS|ime global denied" "$LOG" | tail -8
