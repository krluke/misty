#!/usr/bin/env bash
# Nexus headless バックエンドのスモークテスト。表示環境 (weston等) 不要。
#   ./scripts/headless-smoke.sh
# `nix develop` の中で実行し、事前に `cargo build` 済みであること。
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${NEXUS_BIN:-$ROOT/target/debug/nexus-compositor}"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
PORT="${NEXUS_HEADLESS_PORT:-3949}"
export NEXUS_BACKEND=headless
export NEXUS_SOCKET="wayland-nexus-headless-$$"
export NEXUS_BRIDGE_PORT="$PORT"
export NEXUS_BRIDGE_TOKEN="headless-smoke-$$"
export NEXUS_NO_XWAYLAND=1
LOG="$(mktemp /tmp/nexus-headless.XXXXXX.log)"
BASE="http://127.0.0.1:$PORT"
PASS=0
FAIL=0

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }
# /api/output の寸法が確定しているか判定する。
output_ready() {
    echo "$1" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("w",0)>0 and d.get("h",0)>0 else 1)' 2>/dev/null
}
# /api/* はトークン必須。スモークの全curlへ付与する。
curl() { command curl -H "X-Nexus-Token: $NEXUS_BRIDGE_TOKEN" "$@"; }
cleanup() {
    if [ -n "${PID:-}" ]; then
        kill "$PID" 2>/dev/null || true
        wait "$PID" 2>/dev/null || true
    fi
    rm -f "$LOG" "$RUNTIME_DIR/$NEXUS_SOCKET" 2>/dev/null || true
}
trap cleanup EXIT

[ -x "$BIN" ] || {
    echo "missing $BIN (run cargo build first)"
    exit 2
}

"$BIN" >"$LOG" 2>&1 &
PID=$!

# ブリッジが応答するまで待つ。途中終了したらログを出して失敗。
up=0
for _ in $(seq 1 50); do
    if curl -sf --max-time 1 "$BASE/api/version" >/dev/null 2>&1; then
        up=1
        break
    fi
    if ! kill -0 "$PID" 2>/dev/null; then
        echo "compositor exited early; log:"
        cat "$LOG"
        exit 1
    fi
    sleep 0.1
done
if [ "$up" = "1" ]; then pass "bridge up"; else fail "bridge up"; fi

# 仮想outputはバックエンド初期化時に作られる。bridgeの応答とoutputの生成は
# 別のタイミングなので、寸法が確定するまでポーリングする (即時取得だと
# 起動順に依存して {"w":0,"h":0} を取りこぼす)。
out=""
for _ in $(seq 1 50); do
    out=$(curl -sf --max-time 2 "$BASE/api/output" 2>/dev/null)
    if output_ready "$out"; then
        break
    fi
    sleep 0.1
done
if output_ready "$out"; then
    pass "virtual output ($out)"
else
    fail "virtual output ($out)"
fi

st=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null)
if echo "$st" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("js") is True and "keyboard" in d else 1)' 2>/dev/null; then
    pass "state (js + keyboard)"
else
    fail "state ($st)"
fi

# configureがコア経由で適用されること (CoreLoop共有の確認)。
curl -sf --max-time 2 -X POST -H 'Content-Type: text/plain' \
    -d '{"keyboard":{"layout":"us"}}' "$BASE/api/configure" >/dev/null 2>&1
kb=""
for _ in $(seq 1 20); do
    kb=$(curl -sf --max-time 1 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("keyboard",{}).get("layout",""))' 2>/dev/null)
    [ "$kb" = "us" ] && break
    sleep 0.1
done
if [ "$kb" = "us" ]; then pass "configure keyboard applied"; else fail "configure keyboard applied (got '$kb')"; fi

if grep -aqE 'panicked|BAD_ALLOC|BAD_SURFACE' "$LOG"; then
    fail "log hygiene"
    grep -aE 'panicked|BAD_ALLOC|BAD_SURFACE' "$LOG" | head -3
else
    pass "log hygiene"
fi

echo "headless smoke: PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
