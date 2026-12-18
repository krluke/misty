#!/usr/bin/env bash
# Real-DRM regression: a screencopy request made while session-lock is active
# must return the lock frame immediately, not wait for unlock and return the
# normal scene.
#
# Run against a DRM compositor started with this exact client in the
# MISTY_SESSION_LOCK_CLIENTS allowlist:
#
#   MISTY_SESSION_LOCK_CLIENTS="$PWD/target/debug/examples/fake-session-lock" \
#     MISTY_BACKEND=drm MISTY_DRM_NO_SEAT=1 \
#     MISTY_DRM_DEVICE=/dev/dri/card1 \
#     MISTY_CONFIG=examples/multi-output-example.js \
#     nix develop .#runtime --command ./target/debug/misty-compositor
#
# Then:
#   nix develop .#runtime --command bash tests/drm-session-lock-screencopy.sh
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
export XDG_RUNTIME_DIR="$RUNTIME_DIR"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}"
BRIDGE_PORT="${MISTY_BRIDGE_PORT:-3939}"
EXPECTED_OUTPUTS="${MISTY_EXPECTED_OUTPUTS:-2}"
CLIENT_BIN="${FAKE_SESSION_LOCK_BIN:-$ROOT/target/debug/examples/fake-session-lock}"
TOKEN_FILE="${MISTY_BRIDGE_TOKEN_FILE:-$RUNTIME_DIR/misty-bridge-token}"
STATE="/tmp/misty-drm-session-lock-screencopy-$$-$RANDOM.state"
CLIENT_LOG="/tmp/misty-drm-session-lock-screencopy-$$-$RANDOM.log"
HOLD_SECONDS="${MISTY_SESSION_LOCK_HOLD_SECONDS:-12}"
CAPTURE_TIMEOUT_SECONDS="${MISTY_SESSION_LOCK_CAPTURE_TIMEOUT_SECONDS:-3}"
UNLOCK_TIMEOUT_SECONDS="${MISTY_SESSION_LOCK_UNLOCK_TIMEOUT_SECONDS:-5}"

fail() {
    echo "FAIL: $1" >&2
    exit 1
}

for cmd in curl python3 grim timeout; do
    command -v "$cmd" >/dev/null 2>&1 || fail "$cmd is required"
done
[ -x "$CLIENT_BIN" ] || fail "session-lock client is missing: $CLIENT_BIN"

if [ -n "${MISTY_BRIDGE_TOKEN:-}" ]; then
    TOKEN="$MISTY_BRIDGE_TOKEN"
elif [ -s "$TOKEN_FILE" ]; then
    TOKEN="$(cat "$TOKEN_FILE")"
else
    fail "bridge token is missing: $TOKEN_FILE"
fi

OUTPUTS_JSON="$(curl -sf --max-time 5 \
    -H "X-Misty-Token: $TOKEN" \
    "http://127.0.0.1:$BRIDGE_PORT/api/outputs")" || fail "cannot query compositor outputs"
mapfile -t OUTPUTS < <(printf '%s' "$OUTPUTS_JSON" | python3 -c '
import json, sys
for output in json.load(sys.stdin):
    name = output.get("name")
    if name:
        print(name)
')
[ "${#OUTPUTS[@]}" -eq "$EXPECTED_OUTPUTS" ] || \
    fail "expected $EXPECTED_OUTPUTS outputs, got ${#OUTPUTS[@]}"

rm -f "$STATE" "$CLIENT_LOG"
FAKE_SESSION_LOCK_STATE="$STATE" \
FAKE_SESSION_LOCK_HOLD_SECONDS="$HOLD_SECONDS" \
FAKE_SESSION_LOCK_UNLOCK=1 \
FAKE_SESSION_LOCK_EXPECT_FRAME_CALLBACK=1 \
    "$CLIENT_BIN" >"$CLIENT_LOG" 2>&1 &
CLIENT_PID=$!

locked=0
for _ in $(seq 1 200); do
    if [ -f "$STATE" ] && grep -q '^status=locked$' "$STATE"; then
        locked=1
        break
    fi
    kill -0 "$CLIENT_PID" 2>/dev/null || break
    sleep 0.05
done
[ "$locked" -eq 1 ] || {
    cat "$CLIENT_LOG" >&2 || true
    cat "$STATE" >&2 || true
    wait "$CLIENT_PID" 2>/dev/null || true
    fail "session-lock client did not reach locked"
}

capture_failed=0
for output in "${OUTPUTS[@]}"; do
    capture="/tmp/misty-drm-session-lock-${output}-$$.ppm"
    rm -f "$capture"
    if ! timeout "$CAPTURE_TIMEOUT_SECONDS" grim -o "$output" -t ppm "$capture" \
        >/dev/null 2>&1; then
        echo "FAIL: screencopy did not complete while lock was active: $output" >&2
        capture_failed=1
        rm -f "$capture"
        continue
    fi
    if ! GOT="$capture" python3 - <<'PYEOF' >/dev/null 2>&1
import os

data = open(os.environ['GOT'], 'rb').read()
if not data.startswith(b'P6'):
    raise SystemExit(1)
pos = 2
values = []
while len(values) < 3:
    while pos < len(data) and data[pos:pos+1].isspace():
        pos += 1
    if data[pos:pos+1] == b'#':
        while pos < len(data) and data[pos:pos+1] != b'\n':
            pos += 1
        continue
    start = pos
    while pos < len(data) and not data[pos:pos+1].isspace():
        pos += 1
    values.append(int(data[start:pos]))
pos += 1
width, height, max_value = values
if max_value != 255:
    raise SystemExit(1)
pixels = data[pos:pos + width * height * 3]
if len(pixels) != width * height * 3 or any(pixels):
    raise SystemExit(1)
PYEOF
    then
        echo "FAIL: lock screencopy did not contain the opaque black lock frame: $output" >&2
        capture_failed=1
    fi
    rm -f "$capture"
done

# Do not kill a locked client on failure: a locked client disconnect keeps the
# session locked by protocol. Let it perform its normal unlock instead.
wait "$CLIENT_PID" || true
if ! grep -q '^status=locked$' "$STATE" || ! grep -q '^locked=false$' "$STATE"; then
    cat "$CLIENT_LOG" >&2 || true
    cat "$STATE" >&2 || true
    fail "session-lock client did not unlock cleanly"
fi

# The client can exit immediately after sending unlock_and_destroy, before the
# compositor has processed that request. Poll the compositor state instead of
# treating the client-side marker as proof that the server-side lock ended.
unlock_timeout_ticks=$((UNLOCK_TIMEOUT_SECONDS * 20))
unlocked=0
for _ in $(seq 1 "$unlock_timeout_ticks"); do
    frame_stats="$(curl -sf --max-time 2 \
        -H "X-Misty-Token: $TOKEN" \
        "http://127.0.0.1:$BRIDGE_PORT/api/stats/frame" 2>/dev/null || true)"
    if printf '%s' "$frame_stats" | python3 -c '
import json, sys
data = json.load(sys.stdin)
ok = (
    data.get("session_locked") is False
    and data.get("session_lock_confirmed") is False
    and data.get("session_lock_fallback_outputs") == 0
)
sys.exit(0 if ok else 1)
' 2>/dev/null; then
        unlocked=1
        break
    fi
    sleep 0.05
done
[ "$unlocked" -eq 1 ] || {
    cat "$CLIENT_LOG" >&2 || true
    cat "$STATE" >&2 || true
    fail "compositor did not leave session lock after client unlock"
}
[ "$capture_failed" -eq 0 ] || fail "one or more lock screencopy captures failed"

echo "PASS: DRM session-lock screencopy returns lock content before unlock and the compositor unlocks (outputs=${#OUTPUTS[@]})"
