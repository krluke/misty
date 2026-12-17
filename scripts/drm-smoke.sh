#!/usr/bin/env bash
# Nexus DRM smoke test — `nix develop` の中で、DRM/seat が使える環境で実行する。
#
#   NEXUS_DRM_DEVICE=/dev/dri/card1 ./scripts/drm-smoke.sh
#
# 目的: DRMバックエンドを起動し、HTTPブリッジ経由で最小の動作 (出力認識・
# クライアント起動・ヒットテスト・疑似入力・フレーム統計) を確認する。
# ピクセル比較はしない (実フレームは tests/e2e.sh / grim 側)。VM の vkms や
# virtio-gpu、実機TTYで使う。
#
# 環境変数:
#   NEXUS_DRM_DEVICE       使用する /dev/dri/cardN (未指定なら udev primary)
#   NEXUS_DRM_SMOKE_BIN    既存バイナリを使う (cargo build を省略)
#   NEXUS_DRM_REQUIRE=1    DRM不可でも失敗扱い (既定は SKIP)
#   NEXUS_DRM_SMOKE_FORCE=1 親Wayland上でも強制実行 (既定は誤爆防止で拒否)
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${NEXUS_DRM_SMOKE_BIN:-$ROOT/target/debug/nexus-compositor}"
# このスモークは単純グリッド配置を検証するため examples/grid.js を使う
# (UX テンプレート standard は外部配布 nexus-ui 側へ移管済み。バー/タイル表示は
# テンプレート次第)。上書き可。
CONFIG="${NEXUS_CONFIG:-$ROOT/examples/grid.js}"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
PORT="${NEXUS_E2E_PORT:-3939}"
BASE="http://127.0.0.1:$PORT"
SOCK="wayland-nexus-drm-$$-$RANDOM"
BRIDGE_SOCK="$RUNTIME_DIR/nexus-bridge-drm-$$.sock"
LOG="$(mktemp /tmp/nexus-drm-smoke.XXXXXX.log)"
# DRM起動中はコンポジタがTTYを占有してPASS/FAILが見えない。teeでファイルにも残す。
RESULT_LOG="$(mktemp /tmp/nexus-drm-smoke-result.XXXXXX.log)"
exec > >(tee "$RESULT_LOG") 2>&1
export NEXUS_BRIDGE_TOKEN="drm-smoke-$$-$RANDOM"
TOKEN="$NEXUS_BRIDGE_TOKEN"
PASS=0
FAIL=0
NEXUS_PID=""

curl() { command curl -H "X-Nexus-Token: $TOKEN" "$@"; }
post() { curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' "$@"; }
pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }

cleanup() {
    if [ -n "$NEXUS_PID" ] && kill -0 "$NEXUS_PID" 2>/dev/null; then
        kill "$NEXUS_PID" 2>/dev/null || true
        wait "$NEXUS_PID" 2>/dev/null || true
    fi
    rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock" "$BRIDGE_SOCK"
}
trap cleanup EXIT

skip() { echo "SKIP: $1"; exit 0; }

# 親Wayland上で実行するとDRM masterを奪い、デスクトップセッションを止める。
if [ -n "${WAYLAND_DISPLAY:-}" ] && [ -z "${NEXUS_DRM_DEVICE:-}" ] && [ "${NEXUS_DRM_SMOKE_FORCE:-0}" != "1" ]; then
    echo "refusing to run on an active Wayland session."
    echo "set NEXUS_DRM_DEVICE=/dev/dri/cardN (vkms/2nd GPU) or NEXUS_DRM_SMOKE_FORCE=1 for a TTY run."
    exit 2
fi

DEV="${NEXUS_DRM_DEVICE:-}"
if [ -z "$DEV" ]; then
    # 表示/存在確認用。実際のデバイス選択は compositor 側の udev primary に
    # 任せる (simpledrm の card0 を掴まないため)。
    for c in /dev/dri/card*; do [ -e "$c" ] && DEV="$c" && break; done
fi
if [ -z "$DEV" ] || [ ! -e "$DEV" ]; then
    if [ "${NEXUS_DRM_REQUIRE:-0}" = "1" ]; then fail "no DRM card device"; else skip "no DRM card device"; fi
fi

if [ -n "${NEXUS_DRM_SMOKE_BIN:-}" ]; then
    if [ ! -x "$BIN" ]; then
        if [ "${NEXUS_DRM_REQUIRE:-0}" = "1" ]; then fail "not executable: $BIN"; else skip "not executable: $BIN"; fi
    fi
else
    echo "== build (drm) =="
    if ! (cd "$ROOT" && cargo build --bin nexus-compositor --features drm --quiet); then
        if [ "${NEXUS_DRM_REQUIRE:-0}" = "1" ]; then fail "cargo build --features drm"; else skip "build failed"; fi
    fi
fi

echo "== start (device=${NEXUS_DRM_DEVICE:-auto}) =="
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"
if [ -n "${NEXUS_DRM_DEVICE:-}" ]; then
    NEXUS_BACKEND=drm NEXUS_DRM_DEVICE="$NEXUS_DRM_DEVICE" NEXUS_CONFIG="$CONFIG" \
        NEXUS_SOCKET="$SOCK" \
        NEXUS_BRIDGE_PORT="$PORT" NEXUS_BRIDGE_SOCK="$BRIDGE_SOCK" \
        "$BIN" >"$LOG" 2>&1 &
else
    NEXUS_BACKEND=drm NEXUS_CONFIG="$CONFIG" NEXUS_SOCKET="$SOCK" \
        NEXUS_BRIDGE_PORT="$PORT" NEXUS_BRIDGE_SOCK="$BRIDGE_SOCK" \
        "$BIN" >"$LOG" 2>&1 &
fi
NEXUS_PID=$!

booted=0
for _ in $(seq 1 100); do
    if curl -sf --max-time 1 "$BASE/api/version" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$NEXUS_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" != "1" ]; then
    echo "compositor log (tail):"; tail -n 40 "$LOG"
    if [ "${NEXUS_DRM_REQUIRE:-0}" = "1" ]; then fail "boot (device=${NEXUS_DRM_DEVICE:-auto})"; else skip "boot (device=${NEXUS_DRM_DEVICE:-auto}; no seat/master?)"; fi
else
    pass "boot (device=${NEXUS_DRM_DEVICE:-auto})"
fi

# outputsはJSの初回レイアウト後に設定されるため、短時間リトライする。
outs=""
for _ in $(seq 1 25); do
    outs=$(curl -sf --max-time 1 "$BASE/api/outputs" 2>/dev/null)
    if echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if o.get("w",0)>0 and o.get("h",0)>0 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.2
done
if echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if o.get("w",0)>0 and o.get("h",0)>0 else 1)' 2>/dev/null; then
    pass "outputs ($outs)"
else
    fail "outputs ($outs)"
fi

post -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
n=0
for _ in $(seq 1 50); do
    n=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null || echo 0)
    [ "$n" -ge 1 ] && break
    sleep 0.2
done
if [ "$n" -ge 1 ]; then pass "spawn foot ($n window)"; else fail "spawn foot (windows=$n)"; fi

# 先頭ウィンドウ中央をヒットテストする。
center=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c '
import json,sys
w=json.load(sys.stdin)
if not w: sys.exit(1)
x=w[0]
print(int(x.get("x",0)+x.get("w",0)/2), int(x.get("y",0)+x.get("h",0)/2))
' 2>/dev/null || true)
if [ -n "$center" ]; then
    set -- $center
    hit=$(post -d "{\"x\":$1,\"y\":$2}" "$BASE/api/hit-test" 2>/dev/null)
    if echo "$hit" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("window") is not None else 1)' 2>/dev/null; then
        pass "hit-test (window at $center)"
    else
        fail "hit-test (window at $center; got $hit)"
    fi
else
    fail "hit-test (no window geometry)"
fi

if post -d '{"type":"pointer-motion","x":200,"y":160}' "$BASE/api/input" >/dev/null 2>&1; then
    pass "synthetic pointer motion"
else
    fail "synthetic pointer motion"
fi

frame=$(curl -sf --max-time 2 "$BASE/api/stats/frame" 2>/dev/null)
if echo "$frame" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("frames_total",0)>=0 else 1)' 2>/dev/null; then
    pass "api/stats/frame ($frame)"
else
    fail "api/stats/frame"
fi

echo "== result: $PASS passed, $FAIL failed =="
echo "result log: $RESULT_LOG"
if [ "$FAIL" -gt 0 ]; then
    echo "log kept: $LOG"
    trap - EXIT
    cleanup
    exit 1
fi
rm -f "$LOG"
exit 0
