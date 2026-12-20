#!/usr/bin/env bash
# Verify IV-3: absolute uinput pointer x wp_pointer_constraints_v1 on a real
# DRM compositor.
#
# Requires write access to /dev/uinput and a running Misty DRM compositor with
# the bridge token/base in MISTY_TOKEN / MISTY_BASE. Requires the debug
# fake-pointer-constraints client (cargo build --example fake-pointer-constraints).
set -u

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
HELPER="$ROOT/scripts/device-verify/uinput_emit.py"
FAKE="${MISTY_FAKE_POINTER_CONSTRAINTS_BIN:-$ROOT/target/debug/examples/fake-pointer-constraints}"

if [ ! -e /dev/uinput ] || [ ! -w /dev/uinput ]; then
    echo "SKIP: /dev/uinput is not writable; grant access via udev rule (KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\") or run as root"
    exit 0
fi
if [ ! -x "$FAKE" ]; then
    echo "FAIL: missing $FAKE (build with: cargo build --example fake-pointer-constraints)" >&2
    exit 1
fi

api() { curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null; }
get_state() { api "$BASE/api/state"; }
PASS=0
FAIL=0
pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }

outputs="$(api "$BASE/api/outputs")" || {
    echo "FAIL: /api/outputs unavailable at $BASE" >&2
    exit 1
}
out_info="$(printf '%s' "$outputs" | python3 -c 'import json,sys
d=json.load(sys.stdin)
if not d: raise SystemExit(1)
o=d[0]
print("%s %s %s %s %s" % (o.get("name",""), int(o.get("w",0)), int(o.get("h",0)), float(o.get("x",0)), float(o.get("y",0))))' 2>/dev/null)" || {
    echo "FAIL: /api/outputs has no usable output" >&2
    exit 1
}
read -r OUT_NAME OUT_W OUT_H OUT_X OUT_Y <<<"$out_info"
if [ "${OUT_W:-0}" -le 0 ] || [ "${OUT_H:-0}" -le 0 ]; then
    echo "FAIL: invalid first output size: $out_info" >&2
    exit 1
fi
echo "using output=$OUT_NAME logical=${OUT_W}x${OUT_H} origin=(${OUT_X},${OUT_Y})"

TMP_DIR="$(mktemp -d /tmp/misty-uinput-constraint-XXXXXX)"
CLIENT_PID=""
EMITTER_PID=""
cleanup() {
    [ -n "${CLIENT_PID:-}" ] && kill "$CLIENT_PID" 2>/dev/null || true
    [ -n "${EMITTER_PID:-}" ] && kill "$EMITTER_PID" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

wait_ready() {
    local state_file="$1"
    for _ in $(seq 1 200); do
        if [ -f "$state_file" ] && grep -q '"ready": true' "$state_file"; then
            return 0
        fi
        kill -0 "$CLIENT_PID" 2>/dev/null || return 1
        sleep 0.05
    done
    return 1
}

pointer_xy() {
    get_state | python3 -c 'import json,sys
d=json.load(sys.stdin)
p=d.get("pointer") or {}
print(p.get("x", 0.0), p.get("y", 0.0))' 2>/dev/null
}

emit_release_move() {
    local name="$1"
    local before_x="$2"
    local before_y="$3"
    python3 "$HELPER" --mode pointer --name "$name" \
        --points "0.75,0.75" --hold 0.5 \
        --wait-api-url "$BASE" --wait-api-token "$TOKEN" >/dev/null 2>&1 &
    EMITTER_PID=$!
    local moved=0
    for _ in $(seq 1 100); do
        local state
        state="$(get_state || true)"
        if printf '%s' "$state" | python3 -c 'import json,sys
d=json.load(sys.stdin)
p=d.get("pointer") or {}
x=float(p.get("x",0)); y=float(p.get("y",0))
before_x=float(sys.argv[1]); before_y=float(sys.argv[2])
w=float(sys.argv[3]); h=float(sys.argv[4])
ox=float(sys.argv[5]); oy=float(sys.argv[6])
ok=(x > before_x + w*0.2 and y > before_y + h*0.2 and x <= ox+w+1 and y <= oy+h+1)
sys.exit(0 if ok else 1)' "$before_x" "$before_y" "$OUT_W" "$OUT_H" "$OUT_X" "$OUT_Y" 2>/dev/null; then
            moved=1
            break
        fi
        sleep 0.05
    done
    wait "$EMITTER_PID" 2>/dev/null || true
    EMITTER_PID=""
    if [ "$moved" = 1 ]; then
        pass "$name: absolute motion works after constraint release"
    else
        fail "$name: absolute motion works after constraint release (pointer=$(pointer_xy))"
    fi
}

run_constraint_case() {
    local mode="$1"
    local state_file="$TMP_DIR/$mode.state"
    local log_file="$TMP_DIR/$mode.log"
    local points
    local region_env=""
    local before_motion=""
    if [ "$mode" = "locked" ]; then
        points="0.25,0.25;0.5,0.5"
    else
        points="0.2,0.2;0.75,0.75"
        # Region covers the upper-left quarter; the second absolute sample is
        # outside it while still inside the full-screen layer surface.
        region_env="0,0,$((OUT_W / 2)),$((OUT_H / 2))"
    fi
    echo "== IV-3 $mode =="
    rm -f "$state_file" "$log_file"
    local env_args=(
        WAYLAND_DISPLAY="${WAYLAND_DISPLAY:?WAYLAND_DISPLAY must point at the Misty compositor}"
        FAKE_POINTER_CONSTRAINTS_STATE="$state_file"
        FAKE_POINTER_CONSTRAINTS_TIMEOUT_SECONDS=20
        FAKE_POINTER_CONSTRAINTS_HOLD_SECONDS=1
    )
    if [ "$mode" = "locked" ]; then
        env_args+=(FAKE_POINTER_CONSTRAINTS_UNMAP=1)
    else
        env_args+=(
            FAKE_POINTER_CONSTRAINTS_MODE=confined
            FAKE_POINTER_CONSTRAINTS_REGION="$region_env"
        )
    fi
    env "${env_args[@]}" "$FAKE" >"$log_file" 2>&1 &
    CLIENT_PID=$!
    if ! wait_ready "$state_file"; then
        fail "IV-3 $mode: fake-pointer-constraints became ready"
        cat "$state_file" 2>/dev/null || true
        cat "$log_file" 2>/dev/null || true
        stop_client
        return 1
    fi
    python3 "$HELPER" --mode pointer --name "misty-uinput-${mode}-$$" \
        --points "$points" --interval 2.5 --hold 0.5 \
        --wait-api-url "$BASE" --wait-api-token "$TOKEN" >/dev/null 2>&1 &
    EMITTER_PID=$!
    local active_key
    if [ "$mode" = "locked" ]; then active_key='"locked": true'; else active_key='"confined": true'; fi
    local activated=0
    for _ in $(seq 1 200); do
        if [ -f "$state_file" ] && grep -q "$active_key" "$state_file"; then
            activated=1
            break
        fi
        sleep 0.05
    done
    if [ "$activated" != 1 ]; then
        fail "IV-3 $mode: constraint activated from absolute motion"
        cat "$state_file" 2>/dev/null || true
        stop_case_procs
        return 1
    fi
    # Wait for the activation-time motion delivery to settle before sampling
    # the baseline for confined mode.
    local prev=""
    local stable=0
    for _ in $(seq 1 30); do
        local now_motion
        now_motion=$(python3 -c 'import json,sys
d=json.load(open(sys.argv[1]))
key="motion_after_lock" if sys.argv[2]=="locked" else "motion_after_confined"
print(d.get(key,0))' "$state_file" "$mode" 2>/dev/null || true)
        if [ -n "$now_motion" ] && [ "$now_motion" = "$prev" ]; then
            stable=$((stable + 1))
        else
            stable=0
        fi
        prev="$now_motion"
        if [ "$stable" -ge 3 ]; then
            before_motion="${now_motion:-0}"
            break
        fi
        sleep 0.05
    done
    local before_state
    before_state="$(get_state || true)"
    local before_xy
    before_xy="$(printf '%s' "$before_state" | python3 -c 'import json,sys; p=json.load(sys.stdin).get("pointer") or {}; print(float(p.get("x",0)), float(p.get("y",0)))' 2>/dev/null || echo "0 0")"
    local before_x="${before_xy%% *}"
    local before_y="${before_xy##* }"
    wait "$CLIENT_PID"
    local client_rc=$?
    CLIENT_PID=""
    wait "$EMITTER_PID" 2>/dev/null || true
    EMITTER_PID=""
    local after_state
    after_state="$(get_state || true)"
    local after_xy
    after_xy="$(printf '%s' "$after_state" | python3 -c 'import json,sys; p=json.load(sys.stdin).get("pointer") or {}; print(float(p.get("x",0)), float(p.get("y",0)))' 2>/dev/null || echo "0 0")"
    local after_x="${after_xy%% *}"
    local after_y="${after_xy##* }"
    local key_motion
    if [ "$mode" = "locked" ]; then key_motion="motion_after_lock"; else key_motion="motion_after_confined"; fi
    if [ "$client_rc" -eq 0 ] && \
        python3 - "$state_file" "$mode" "$before_x" "$after_x" "$before_y" "$after_y" "$OUT_W" "$OUT_H" "${before_motion:-0}" <<'PY'
import json, sys
path, mode, bx, ax, by, ay, out_w, out_h, before_motion = sys.argv[1:]
d = json.load(open(path))
bx, ax, by, ay, out_w, out_h = map(float, (bx, ax, by, ay, out_w, out_h))
before_motion = int(before_motion)
assert d.get("error") is None, d
if mode == "locked":
    assert d.get("unmapped") is True, d
    assert d.get("locked") is False and d.get("unlocked_count") == 1, d
    assert d.get("motion_after_lock") == 0, d
    assert d.get("motion_after_unmap") == 0, d
    deltas = d.get("locked_relative_deltas") or []
else:
    assert d.get("confined") is True, d
    assert d.get("unconfined_count") == 0, d
    assert d.get("motion_after_confined", 0) == before_motion, d
    deltas = d.get("confined_relative_deltas") or []
assert deltas, d
assert any(dx > 1.0 and dy > 1.0 for dx, dy in deltas), d
# The two normalized samples differ by the same fraction in X and Y, so the
# relative delta ratio must match the output aspect ratio.
dx, dy = max(deltas, key=lambda v: abs(v[0]) + abs(v[1]))
assert abs((dx / out_w) - (dy / out_h)) < 0.02, (dx, dy, out_w, out_h)
# Absolute motion while constrained must not move the logical pointer.
assert abs(ax - bx) < 0.01 and abs(ay - by) < 0.01, (bx, by, ax, ay)
PY
    then
        pass "IV-3 $mode: absolute motion blocked, relative motion preserved, unmap/release lifecycle"
        emit_release_move "IV-3 $mode release" "$after_x" "$after_y"
    else
        fail "IV-3 $mode (rc=$client_rc pointer=$before_xy->$after_xy)"
        cat "$state_file" 2>/dev/null || true
        cat "$log_file" 2>/dev/null || true
    fi
}

stop_client() {
    [ -n "${CLIENT_PID:-}" ] && kill "$CLIENT_PID" 2>/dev/null || true
    wait "$CLIENT_PID" 2>/dev/null || true
    CLIENT_PID=""
}

stop_case_procs() {
    stop_client
    [ -n "${EMITTER_PID:-}" ] && kill "$EMITTER_PID" 2>/dev/null || true
    wait "$EMITTER_PID" 2>/dev/null || true
    EMITTER_PID=""
}

run_constraint_case locked
run_constraint_case confined

echo "uinput-constraint-check: PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
