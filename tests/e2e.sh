#!/usr/bin/env bash
# Nexus headless E2E harness — `nix develop` の中で実行すること。
#
#   ./tests/e2e.sh
#
# compositorを起動し、HTTPブリッジ経由で駆動・検証する。
# 追加依存なし (cargo/curl/foot/python3のみ。pythonはJSON判定用)。
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/debug/nexus-compositor"
LOG="$(mktemp /tmp/nexus-e2e.XXXXXX.log)"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
SOCK="wayland-nexus-0"
BASE="http://127.0.0.1:3939"
PASS=0
FAIL=0

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }
need() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "missing required tool: $1 (run inside \`nix develop\`)"
        exit 2
    }
}

cleanup() {
    if [ -n "${NEXUS_PID:-}" ]; then
        kill "$NEXUS_PID" 2>/dev/null || true
        wait "$NEXUS_PID" 2>/dev/null || true
    fi
    rm -f "$LOG"
}
trap cleanup EXIT

need cargo
need curl
need foot
need python3

echo "== build =="
cargo build --bin nexus-compositor --quiet || exit 2

echo "== boot =="
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"
"$BIN" >"$LOG" 2>&1 &
NEXUS_PID=$!
booted=0
for _ in $(seq 1 50); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then
        booted=1
        break
    fi
    sleep 0.2
done
if [ "$booted" -eq 1 ]; then pass "boot (bridge up)"; else fail "boot (bridge up)"; fi

echo "== globals =="
if command -v wayland-info >/dev/null 2>&1; then
    n=$(WAYLAND_DISPLAY="$SOCK" wayland-info 2>/dev/null | grep -cE '^interface:')
    if [ "$n" -ge 20 ]; then pass "globals ($n advertised)"; else fail "globals (only $n)"; fi
else
    echo "SKIP: wayland-info not installed"
fi

echo "== spawn round-trip =="
curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
    -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
count=""
for _ in $(seq 1 75); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    if [ "$count" = "1" ]; then break; fi
    sleep 0.2
done
if [ "$count" = "1" ]; then pass "spawn foot (1 window)"; else fail "spawn foot (count=$count)"; fi

echo "== metadata =="
meta=$(curl -sf --max-time 5 "$BASE/api/windows" 2>/dev/null)
appid=$(echo "$meta" | python3 -c 'import json,sys; print(json.load(sys.stdin)[0].get("appId",""))' 2>/dev/null)
cmd=$(echo "$meta" | python3 -c 'import json,sys; print(json.load(sys.stdin)[0].get("cmd",""))' 2>/dev/null)
if [ "$appid" = "foot" ]; then pass "appId ($appid)"; else fail "appId ($appid)"; fi
if [ "$cmd" = "foot" ]; then pass "cmd ($cmd)"; else fail "cmd ($cmd)"; fi

echo "== close round-trip =="
sleep 0.5
curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' -d '{}' "$BASE/api/close" >/dev/null 2>&1
count="?"
for _ in $(seq 1 50); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    if [ "$count" = "0" ]; then break; fi
    sleep 0.2
done
if [ "$count" = "0" ]; then pass "close (0 windows)"; else fail "close (count=$count)"; fi

echo "== log hygiene =="
if grep -aE 'panicked|BAD_ALLOC|BAD_SURFACE' "$LOG" >/dev/null 2>&1; then
    fail "log hygiene (panic/EGL errors found)"
    grep -aE 'panicked|BAD_ALLOC|BAD_SURFACE' "$LOG" | head -n 5
else
    pass "log hygiene (no panic/EGL errors)"
fi

echo "== result: $PASS passed, $FAIL failed =="
exit "$([ "$FAIL" -eq 0 ] && echo 0 || echo 1)"
