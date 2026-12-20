#!/usr/bin/env bash
# Verify that the DRM compositor discovers absolute input devices (IV-1/IV-2).
#
# Requires write access to /dev/uinput. On the reference device /dev/uinput is
# root-only; add a udev rule (for example:
#   KERNEL=="uinput", GROUP="input", MODE="0660"
# ) and re-login, or run this script as root. Without access it exits 0 with
# SKIP so automated callers can record the environment limitation.
set -u

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
HELPER="$ROOT/scripts/device-verify/uinput_emit.py"

if [ ! -e /dev/uinput ] || [ ! -w /dev/uinput ]; then
    echo "SKIP: /dev/uinput is not writable; grant access via udev rule (KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\") or run as root"
    exit 0
fi

get_state() {
    curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$BASE/api/state" 2>/dev/null
}

state="$(get_state)" || {
    echo "FAIL: /api/state unavailable at $BASE" >&2
    exit 1
}
if ! echo "$state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if isinstance(d.get("inputDevices"), list) else 1)' 2>/dev/null; then
    echo "FAIL: /api/state has no inputDevices (DRM build required)" >&2
    exit 1
fi

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }
PASS=0
FAIL=0

NAME1="misty-uinput-abs-1-$$"
NAME2="misty-uinput-abs-2-$$"
python3 "$HELPER" --name "$NAME1" --x 0.25 --y 0.25 --hold 8 \
    --wait-api-url "$BASE" --wait-api-token "$TOKEN" &
PID1=$!
python3 "$HELPER" --name "$NAME2" --x 0.75 --y 0.5 --hold 8 \
    --wait-api-url "$BASE" --wait-api-token "$TOKEN" &
PID2=$!
PID3=""
cleanup() {
    local pid
    for pid in "$PID1" "$PID2" "$PID3"; do
        [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
    done
    wait "$PID1" "$PID2" 2>/dev/null || true
    [ -n "$PID3" ] && wait "$PID3" 2>/dev/null || true
}
trap cleanup EXIT

found=0
for _ in $(seq 1 80); do
    state="$(get_state || true)"
    if echo "$state" | NAME1="$NAME1" NAME2="$NAME2" python3 -c 'import json,os,sys; d=json.load(sys.stdin); names={x.get("name") for x in d.get("inputDevices") or []}; absdevs={x.get("name") for x in d.get("inputDevices") or [] if x.get("absolute") is True and x.get("connector")}; ok=(os.environ["NAME1"] in names and os.environ["NAME2"] in names and os.environ["NAME1"] in absdevs and os.environ["NAME2"] in absdevs); sys.exit(0 if ok else 1)' 2>/dev/null; then
        found=1
        break
    fi
    sleep 0.1
done
if [ "$found" = 1 ]; then
    pass "uinput: two absolute devices discovered with connector mapping"
else
    fail "uinput absolute devices not discovered (state=$state)"
fi

# IV-1 coordinate mapping: a virtual absolute pointer at (0.75, 0.5) must move
# the logical cursor to the same normalized point on the first mapped output.
if [ "$found" = 1 ]; then
    outputs="$(curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null)"
    out_info="$(printf '%s' "$outputs" | python3 -c 'import json,sys
o=(json.load(sys.stdin) or [{}])[0]
print("%s %s %s %s" % (int(o.get("w",0)), int(o.get("h",0)), float(o.get("x",0)), float(o.get("y",0))))' 2>/dev/null || true)"
    read -r OUT_W OUT_H OUT_X OUT_Y <<<"${out_info:-0 0 0 0}"
    PNAME="misty-uinput-ptr-$$"
    python3 "$HELPER" --mode pointer --name "$PNAME" --points "0.75,0.5" --hold 0.2 \
        --wait-api-url "$BASE" --wait-api-token "$TOKEN" &
    PID3=$!
    pointer_ok=0
    for _ in $(seq 1 120); do
        state="$(get_state || true)"
        if echo "$state" | PNAME="$PNAME" OUT_W="$OUT_W" OUT_H="$OUT_H" OUT_X="$OUT_X" OUT_Y="$OUT_Y" python3 -c 'import json,os,sys
d=json.load(sys.stdin)
p=d.get("pointer") or {}
x=float(p.get("x",0)); y=float(p.get("y",0))
w=float(os.environ["OUT_W"]); h=float(os.environ["OUT_H"])
ox=float(os.environ["OUT_X"]); oy=float(os.environ["OUT_Y"])
ex=ox+w*0.75; ey=oy+h*0.5
tol=max(5.0, w*0.01)
pname=os.environ["PNAME"]
absdevs={x.get("name") for x in d.get("inputDevices") or [] if x.get("absolute") is True and x.get("connector")}
ok=(w>0 and h>0 and pname in absdevs and abs(x-ex)<tol and abs(y-ey)<tol)
sys.exit(0 if ok else 1)' 2>/dev/null; then
            pointer_ok=1
            break
        fi
        sleep 0.05
    done
    wait "$PID3" 2>/dev/null || true
    PID3=""
    if [ "$pointer_ok" = 1 ]; then
        pass "uinput: absolute pointer maps to output logical coordinates"
    else
        fail "uinput absolute pointer coordinate mapping (out=${OUT_W}x${OUT_H}+${OUT_X}+${OUT_Y} state=$state)"
    fi
fi

if [ "$FAIL" -gt 0 ]; then
    echo "uinput-absolute-check: PASS=$PASS FAIL=$FAIL"
    exit 1
fi
echo "uinput-absolute-check: PASS=$PASS FAIL=$FAIL"
