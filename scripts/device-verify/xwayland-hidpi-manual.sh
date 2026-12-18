#!/usr/bin/env bash
# misty-device-xwayland-hidpi-manual — 実機での XWayland HiDPI 目視確認 (D-5)
#
#   cd ~/Compositor
#   nix develop --command bash scripts/device-verify/xwayland-hidpi-manual.sh
#
# 1コマンドで手順を自動進行する。ユーザーが行う操作は
# 「画面を見て Enter」の2回だけ。
#
# 手順:
#   [1] scale=1 (既定) で X11クライアント (xterm) を起動する。
#       → 文字の大きさを確認する (小さい = 96dpi 前提)
#   [2] 出力の scale を 2 にして xterm を起動し直す。
#       → 文字が **2倍** になっていることを確認する。
#         (HiDPI で X11 アプリが小さくならないことの目視確認)
#         同じままなら「X11 アプリが HiDPI を無視している」bug、
#         4倍なら「二重スケール」bug。
#   [3] xterm を終了し、scale を 1 へ戻す (恒久的な変更を残さない)。
#
# 前提:
#   - compositor が DRM backend で起動済み (Xwayland が起動している)
#   - bridge token が有効 (MISTY_TOKEN / MISTY_BASE で上書きできる)
#   - `python3` / `curl` が使える
#   - `fake-output-mgmt` の client binary が実機にある
#     (`cargo build --release --features drm --example fake-output-mgmt`)
#   - X11クライアント (xterm) がある (PATH or /nix/store)
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PROBE="$ROOT/scripts/x11-hidpi-probe.py"
# 対象のhead (active head の並びでの添字)。既定は先頭 (eDP)。
HEAD_INDEX="${MISTY_HIDPI_HEAD_INDEX:-0}"
# X11クライアントの binary。空なら PATH → /nix/store の順に探す。
XTERM_BIN="${MISTY_XTERM_BIN:-}"
# xterm のフォント指定 (fontconfig の generic alias)。
XTERM_FONT="${MISTY_XTERM_FONT:-monospace}"
# xterm のフォントサイズ (pt)。DPI に従って物理サイズが決まる。
XTERM_FONT_SIZE="${MISTY_XTERM_FONT_SIZE:-10}"

XTERM_PID=""
LOG="$(mktemp /tmp/misty-hidpi-manual-XXXXXX.log)"
FAILED=0

say() { echo "$*"; }
fail() {
    echo "FAIL: $*"
    FAILED=1
}

# compositor の Wayland socket (client binary の接続先)。
# `nix develop` の開発シェルは WAYLAND_DISPLAY=wayland-2 之类を预设している
# ので、既存環境には依存せず明示的に指定する。
WAYLAND_SOCKET_NAME="${MISTY_WAYLAND_DISPLAY:-wayland-misty-0}"

# `fake-output-mgmt` は wayland-client を dlopen するため、
# libwayland-client.so.0 が探索できないと起動できない ("The wayland library
# could not be loaded")。nix の開発シェルの LD_LIBRARY_PATH には Wayland の
# 共有ライブラリが入るので、一度だけ取得して export する。
# (MISTY_CLIENT_LD_LIBRARY_PATH で明示指定もできる)
wayland_client_found() {
    local dir
    for dir in $(printf '%s' "${LD_LIBRARY_PATH:-}" | tr ':' ' '); do
        if [ -e "$dir/libwayland-client.so.0" ] || [ -e "$dir/libwayland-client.so" ]; then
            return 0
        fi
    done
    return 1
}

prepare_client_env() {
    if [ -n "${MISTY_CLIENT_LD_LIBRARY_PATH:-}" ]; then
        export LD_LIBRARY_PATH="${MISTY_CLIENT_LD_LIBRARY_PATH}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
        return 0
    fi
    # 既に探索可能なら何もしない (nix develop の中で実行した場合など)。
    if wayland_client_found; then
        return 0
    fi
    if command -v nix >/dev/null 2>&1; then
        local nix_ld
        nix_ld="$(cd "$ROOT" && nix develop --command printenv 2>/dev/null \
            | grep -E '^LD_LIBRARY_PATH=' | tail -n1 | sed 's/^LD_LIBRARY_PATH=//')"
        # 前後のコロンを除去する (開発シェルの値は ":" で始まることがある)。
        nix_ld="${nix_ld#:}"
        nix_ld="${nix_ld%:}"
        if [ -n "$nix_ld" ]; then
            export LD_LIBRARY_PATH="$nix_ld${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            return 0
        fi
    fi
    echo "WARNING: libwayland-client.so.0 not found; the client binary may fail" >&2
    return 0
}

# client binary の探索 (release → debug)。
find_client() {
    if [ -n "${MISTY_OUTPUT_MGMT_BIN:-}" ] && [ -x "$MISTY_OUTPUT_MGMT_BIN" ]; then
        echo "$MISTY_OUTPUT_MGMT_BIN"
        return 0
    fi
    for candidate in \
        "$ROOT/target/release/examples/fake-output-mgmt" \
        "$ROOT/target/debug/examples/fake-output-mgmt"; do
        if [ -x "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

# X11クライアント (xterm) の探索。
find_xterm() {
    if [ -n "$XTERM_BIN" ] && [ -x "$XTERM_BIN" ]; then
        echo "$XTERM_BIN"
        return 0
    fi
    if command -v xterm >/dev/null 2>&1; then
        command -v xterm
        return 0
    fi
    for candidate in /nix/store/*-xterm-*/bin/xterm; do
        if [ -x "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

api_xwayland() {
    curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/xwayland" 2>/dev/null
}

# X11 screen / XSettings をプローブして JSON で表示する。
show_probe() {
    local disp="$1" xauth="$2"
    [ -n "$disp" ] || return 0
    [ "$disp" != "0" ] || return 0
    if [ -f "$PROBE" ]; then
        python3 "$PROBE" "$disp" "$xauth" 2>/dev/null | head -c 600
        echo ""
    fi
}

# 出力の scale を変更する (wlr-output-management-v1)。
apply_scale() {
    local target="$1"
    WAYLAND_DISPLAY="$WAYLAND_SOCKET_NAME" \
        FAKE_OUTPUT_MGMT_SCENARIO=scale-change \
        FAKE_OUTPUT_MGMT_SCALE_TARGET="$target" \
        FAKE_OUTPUT_MGMT_SCALE_EXPECT=succeeded \
        FAKE_OUTPUT_MGMT_SCALE_RESTORE=0 \
        FAKE_OUTPUT_MGMT_SCALE_HEAD_INDEX="$HEAD_INDEX" \
        "$CLIENT" >>"$LOG" 2>&1
}

launch_xterm() {
    DISPLAY="$DISPLAY_STR" XAUTHORITY="$XAUTHORITY" \
        "$XTERM" -fa "$XTERM_FONT" -fs "$XTERM_FONT_SIZE" -geometry 80x24 \
        >>"$LOG" 2>&1 &
    XTERM_PID=$!
    sleep 1
}

stop_xterm() {
    if [ -n "$XTERM_PID" ] && kill -0 "$XTERM_PID" 2>/dev/null; then
        kill "$XTERM_PID" 2>/dev/null
        sleep 0.3
        kill -9 "$XTERM_PID" 2>/dev/null
    fi
    XTERM_PID=""
}

# 途中で中断されても scale を戻す。
cleanup() {
    stop_xterm
    if [ -n "${CLIENT:-}" ] && [ -n "${DISPLAY_STR:-}" ]; then
        apply_scale 1 >/dev/null 2>&1
    fi
}
trap cleanup EXIT INT TERM

say "=== XWayland HiDPI 目視確認 (D-5) ==="

if ! command -v python3 >/dev/null 2>&1; then
    fail "python3 is missing"
    exit 1
fi
if ! CLIENT="$(find_client)"; then
    fail "fake-output-mgmt client binary is missing (build it with --features drm)"
    exit 1
fi
prepare_client_env
if ! XTERM="$(find_xterm)"; then
    fail "xterm is missing (set MISTY_XTERM_BIN)"
    exit 1
fi

API="$(api_xwayland)"
if [ -z "$API" ]; then
    fail "GET /api/xwayland failed"
    exit 1
fi
read -r DISPLAY_STR XAUTHORITY <<EOF
$(printf '%s' "$API" | python3 -c '
import json, sys
d = json.load(sys.stdin)
print(d.get("displayString") or "", d.get("xauthority") or "")
' 2>/dev/null)
EOF
if [ -z "$DISPLAY_STR" ]; then
    fail "the X11 display is not available ($API)"
    exit 1
fi

say "display=$DISPLAY_STR xterm=$XTERM"
say ""
say "--- [1] scale=1 で xterm を起動します ---"
show_probe "${DISPLAY_STR#:}" "$XAUTHORITY"
launch_xterm
say ""
say "画面を見てください (文字は小さい = 96dpi 前提)。"
say "比較の基準: -terminal や BAR などの他の文字と並べたとき、"
say "            同じくらいの大きさであることに注意してください。"
say ""
read -r -p "Ready? (Enter で次へ) " _
stop_xterm

say ""
say "--- [2] 出力の scale を 2 にして xterm を起動し直します ---"
if ! apply_scale 2; then
    fail "failed to apply scale=2 (see $LOG)"
    tail -20 "$LOG"
    exit 1
fi
say "scale=2 を適用しました。X11 screen と XSettings:"
show_probe "${DISPLAY_STR#:}" "$XAUTHORITY"
launch_xterm
say ""
say "画面を見てください。文字が [1] の2倍になっているはずです。"
say "  - 同じ大きさのまま  → X11 アプリが HiDPI を無視している (bug)"
say "  - 4倍くらい大きい  → 二重スケール (bug)"
say "  - ちょうど2倍      → 正しい"
say ""
read -r -p "結果はどうですか? (Enter で終了) " _

say ""
say "--- [3] xterm を終了し、scale を 1 へ戻します ---"
stop_xterm
if ! apply_scale 1; then
    fail "failed to restore scale=1 (see $LOG)"
fi
say "scale を 1 へ戻しました。"
rm -f "$LOG"

if [ "$FAILED" = 0 ]; then
    say "手順は最後まで完了しました (目視の判定はユーザー実施)。"
else
    say "SOME FAILED"
fi
exit "$FAILED"
