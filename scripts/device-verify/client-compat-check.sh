#!/usr/bin/env bash
# Live-session compatibility check for externally installed Wayland clients.
#
#   bash scripts/device-verify/client-compat-check.sh
#
# Misty does not bundle or vendor clients. This script checks binaries already
# installed by the user on a running Misty session and exits non-zero on FAIL.
# Missing binaries or prerequisites are reported as SKIP (never as PASS).
# Checks are non-destructive: temporary configs/files are created under a
# private temp dir, short-lived client processes are terminated, and the
# active clipboard is restored when wl-clipboard is tested.
#
# Environment overrides:
#   MISTY_BASE                  bridge URL (default http://127.0.0.1:3939)
#   MISTY_TOKEN                 bridge token (default token file in runtime dir)
#   XDG_RUNTIME_DIR             Wayland/runtime dir (default /run/user/$(id -u))
#   WAYLAND_DISPLAY             Misty socket (default wayland-misty-0)
#   DBUS_SESSION_BUS_ADDRESS    session bus for the mako check
set -u

BASE="${MISTY_BASE:-http://127.0.0.1:3939}"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
TOKEN="${MISTY_TOKEN:-${MISTY_BRIDGE_TOKEN:-}}"
if [ -z "$TOKEN" ] && [ -r "$RUNTIME_DIR/misty-bridge-token" ]; then
    TOKEN="$(cat "$RUNTIME_DIR/misty-bridge-token")"
fi
export XDG_RUNTIME_DIR="$RUNTIME_DIR"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}"
export GDK_BACKEND="${GDK_BACKEND:-wayland}"
export DBUS_SESSION_BUS_ADDRESS="${DBUS_SESSION_BUS_ADDRESS:-unix:path=$RUNTIME_DIR/bus}"
export QT_QPA_PLATFORM="${QT_QPA_PLATFORM:-wayland}"

if [ -z "$TOKEN" ]; then
    echo "FAIL: no bridge token (set MISTY_TOKEN or run with the session runtime dir)" >&2
    exit 2
fi

TMP="$(mktemp -d /tmp/misty-client-compat.XXXXXX)"
PIDS=""
BG_PID=""
PASS=0
FAIL=0
SKIP=0

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }
skip() { SKIP=$((SKIP + 1)); echo "SKIP: $1"; }

api() {
    curl -sf --max-time 4 -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}

post() {
    curl -sf --max-time 6 -X POST -H 'Content-Type: application/json' \
        -H "X-Misty-Token: $TOKEN" --data-binary "$1" "$2" 2>/dev/null
}

start_bg() {
    local log="$1"
    shift
    setsid "$@" >"$log" 2>&1 &
    BG_PID=$!
    PIDS="$PIDS $BG_PID"
}

stop_pid() {
    local pid="${1:-}"
    [ -n "$pid" ] || return 0
    kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
    for _ in $(seq 1 50); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.1
    done
    if kill -0 "$pid" 2>/dev/null; then
        kill -KILL -- "-$pid" 2>/dev/null || kill -KILL "$pid" 2>/dev/null || true
    fi
    wait "$pid" 2>/dev/null || true
}

cleanup() {
    local pid
    for pid in $PIDS; do
        stop_pid "$pid"
    done
    rm -rf "$TMP"
}
trap cleanup EXIT

if ! api "$BASE/api/version" >/dev/null; then
    echo "FAIL: Misty bridge is not reachable at $BASE (with token)" >&2
    exit 2
fi

has_layer_ns() {
    local ns="$1"
    api "$BASE/api/layers" | NS="$ns" python3 -c '
import json, os, sys
try:
    layers = json.load(sys.stdin)
except Exception:
    layers = []
sys.exit(0 if any(l.get("namespace") == os.environ["NS"] for l in layers) else 1)
'
}

wait_layer_absent() {
    local ns="$1"
    for _ in $(seq 1 60); do
        has_layer_ns "$ns" || return 0
        sleep 0.1
    done
    return 1
}

window_id_for_title() {
    local needle="$1"
    api "$BASE/api/windows" | NEEDLE="$needle" python3 -c '
import json, os, sys
try:
    wins = json.load(sys.stdin)
except Exception:
    wins = []
for w in wins:
    if os.environ["NEEDLE"] in str(w.get("title", "")):
        print(w.get("id"))
        sys.exit(0)
sys.exit(1)
' 2>/dev/null
}

wait_window_id() {
    local needle="$1"
    WINDOW_ID=""
    for _ in $(seq 1 100); do
        WINDOW_ID="$(window_id_for_title "$needle" || true)"
        [ -n "$WINDOW_ID" ] && return 0
        sleep 0.1
    done
    return 1
}

wait_window_absent_id() {
    local id="$1"
    for _ in $(seq 1 80); do
        local wins
        wins="$(api "$BASE/api/windows")"
        if echo "$wins" | WID="$id" python3 -c '
import json, os, sys
try:
    wins = json.load(sys.stdin)
except Exception:
    wins = []
sys.exit(0 if not any(str(w.get("id")) == str(os.environ["WID"]) for w in wins) else 1)
'; then
            return 0
        fi
        sleep 0.1
    done
    return 1
}

# --- black-box clipboard / screenshot / protocol capabilities -----------------

check_grim() {
    if ! command -v grim >/dev/null 2>&1; then
        skip "grim: not installed"
        return
    fi
    local outs
    outs="$(api "$BASE/api/outputs")"
    if echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d and all(str(o.get("name","")).startswith("misty-headless-") for o in d) else 1)' 2>/dev/null; then
        skip "grim: headless backend has no rendered output to capture"
        return
    fi
    local names
    names="$(echo "$outs" | python3 -c '
import json, sys
for o in json.load(sys.stdin):
    print("%s %d %d %.6f" % (o.get("name",""), o.get("w",0), o.get("h",0), o.get("scale",1.0)))
' 2>/dev/null)"
    if [ -z "$names" ]; then
        fail "grim: /api/outputs unavailable"
        return
    fi
    local name w h scale file dims ok=1
    while read -r name w h scale; do
        [ -n "$name" ] || continue
        file="$TMP/grim-${name//\//_}.ppm"
        rm -f "$file"
        if ! timeout 15 grim -o "$name" -t ppm "$file" >/dev/null 2>&1 || [ ! -s "$file" ]; then
            echo "  grim failed on output=$name"
            ok=0
            break
        fi
        dims="$(python3 - "$file" <<'PY'
import sys
with open(sys.argv[1], "rb") as f:
    magic = f.readline().strip()
    dims = []
    while len(dims) < 2:
        line = f.readline()
        if not line:
            break
        line = line.split(b"#", 1)[0].strip()
        dims.extend(line.split())
    print(dims[0].decode() + " " + dims[1].decode() if magic == b"P6" and len(dims) >= 2 else "")
PY
)"
        if [ "$dims" != "$w $h" ]; then
            echo "  grim size mismatch output=$name got='$dims' want='$w $h'"
            ok=0
            break
        fi
        rm -f "$file"
    done <<<"$names"
    if [ "$ok" = 1 ]; then
        pass "grim: wlr-screencopy captures every output at logical size"
    else
        fail "grim: wlr-screencopy output capture"
    fi
}

check_clipboard() {
    if ! command -v wl-copy >/dev/null 2>&1 || ! command -v wl-paste >/dev/null 2>&1; then
        skip "wl-clipboard (wl-copy/wl-paste): not installed"
        return
    fi
    local old="$TMP/clip-old" had_old=0 token got token_file cp log
    if timeout 1 wl-paste --no-newline >"$old" 2>/dev/null; then
        had_old=1
    fi
    token="misty-compat-clip-$$-$RANDOM"
    token_file="$TMP/clip-token"
    log="$TMP/wl-copy.log"
    printf '%s' "$token" >"$token_file"
    # Background commands in a non-interactive shell get /dev/null as stdin
    # unless the background command itself has the redirection.
    setsid wl-copy --foreground <"$token_file" >"$log" 2>&1 &
    cp=$!
    PIDS="$PIDS $cp"
    got=""
    # wl-clipboard 2.3 may briefly map a helper toplevel to acquire focus and
    # only publish the selection after it is configured; poll instead of a
    # fixed short sleep.
    for _ in $(seq 1 30); do
        sleep 0.1
        got="$(timeout 5 wl-paste --no-newline 2>/dev/null || true)"
        [ "$got" = "$token" ] && break
        kill -0 "$cp" 2>/dev/null || break
    done
    if [ "$got" = "$token" ]; then
        pass "wl-clipboard: wl-copy/wl-paste round-trip"
    else
        fail "wl-clipboard: round-trip (got '$got' log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi
    stop_pid "$cp"
    if [ "$had_old" = 1 ]; then
        wl-copy <"$old" >/dev/null 2>&1 || true
    else
        wl-copy --clear >/dev/null 2>&1 || true
    fi
}

check_xwayland() {
    if ! command -v Xwayland >/dev/null 2>&1; then
        skip "Xwayland: not installed"
        return
    fi
    if api "$BASE/api/capabilities" | grep -q '"xwayland"'; then
        pass "Xwayland: binary present and xwayland capability advertised"
    else
        fail "Xwayland: binary present but capability missing"
    fi
}

# --- Waybar -------------------------------------------------------------------

check_waybar() {
    if ! command -v waybar >/dev/null 2>&1; then
        skip "Waybar: not installed"
        return
    fi
    if has_layer_ns waybar; then
        skip "Waybar: an existing waybar layer is active (not disrupted)"
        return
    fi
    local marker="$TMP/waybar-clicked"
    local config="$TMP/waybar.json" style="$TMP/waybar.css" log="$TMP/waybar.log"
    cat >"$config" <<EOF
{
  "layer": "top",
  "position": "top",
  "height": 32,
  "modules-left": ["custom/hello", "clock"],
  "custom/hello": {
    "format": "WAYBAR OK",
    "on-click": "touch $marker"
  },
  "clock": {"format": "{:%H:%M}"}
}
EOF
    cat >"$style" <<'EOF'
* { font-family: sans-serif; font-size: 14px; }
window#waybar { background: rgba(20,30,45,0.92); color: #eaf2fb; }
#custom-hello, #clock { padding: 0 10px; }
EOF
    local base_outs layers outs wp ok
    base_outs="$(api "$BASE/api/outputs")"
    rm -f "$marker"
    start_bg "$log" waybar -c "$config" -s "$style"
    wp="$BG_PID"
    layers=""
    for _ in $(seq 1 100); do
        layers="$(api "$BASE/api/layers" || true)"
        if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
bars = [x for x in d if x.get("namespace") == "waybar"]
sys.exit(0 if bars and all(x.get("layer") == "top" and (x.get("exclusive_zone") or 0) > 0 and (x.get("anchor") or {}).get("top") for x in bars) else 1)
' 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
bars = [x for x in d if x.get("namespace") == "waybar"]
sys.exit(0 if bars and all(x.get("layer") == "top" and (x.get("exclusive_zone") or 0) > 0 and (x.get("anchor") or {}).get("top") for x in bars) else 1)
' 2>/dev/null; then
        pass "Waybar: top layer-shell bar(s) with exclusive_zone registered"
    else
        fail "Waybar: top layer-shell bar registration (layers=$layers log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi

    outs="$(api "$BASE/api/outputs")"
    if LAYERS="$layers" OUTS="$outs" python3 -c '
import json, os, sys
try:
    layers = json.loads(os.environ["LAYERS"])
    outs = {o.get("name"): o for o in json.loads(os.environ["OUTS"])}
except Exception:
    sys.exit(1)
bars = [x for x in layers if x.get("namespace") == "waybar"]
if not bars:
    sys.exit(1)
for bar in bars:
    o = outs.get(bar.get("output"))
    if not o:
        sys.exit(1)
    ez = bar.get("exclusive_zone", 0)
    # Layout contract: usable* is output-local and arithmetically coherent.
    if not (o.get("usableX") == 0 and o.get("usableW") == o.get("w")
            and o.get("usableY") == ez and o.get("usableH") == o.get("h") - ez):
        sys.exit(1)
sys.exit(0)
' 2>/dev/null; then
        pass "Waybar: /api/outputs usable* updates immediately in output-local coordinates"
    else
        fail "Waybar: /api/outputs usable* update (outputs=$outs layers=$layers)"
    fi

    local active_out api_out
    active_out="$(api "$BASE/api/output")"
    if OUTS="$outs" OUT="$active_out" python3 -c '
import json, os, sys
try:
    outs = json.loads(os.environ["OUTS"])
    out = json.loads(os.environ["OUT"])
except Exception:
    sys.exit(1)
active = next((o for o in outs if o.get("active")), None)
u = out.get("usable") or {}
if active is None:
    sys.exit(1)
if not (out.get("w") == active.get("w") and out.get("h") == active.get("h")
        and u.get("x") == active.get("usableX") and u.get("y") == active.get("usableY")
        and u.get("w") == active.get("usableW") and u.get("h") == active.get("usableH")):
    sys.exit(1)
sys.exit(0)
' 2>/dev/null; then
        pass "Waybar: Misty.output().usable matches active output usable*"
    else
        fail "Waybar: output snapshot usable parity (output=$active_out outputs=$outs)"
    fi

    local click_xy
    click_xy="$(LAYERS="$layers" OUTS="$outs" python3 -c '
import json, os, sys
layers = [x for x in json.loads(os.environ["LAYERS"]) if x.get("namespace") == "waybar"]
outs = {o.get("name"): o for o in json.loads(os.environ["OUTS"])}
for bar in layers:
    o = outs.get(bar.get("output"))
    if o:
        print(int(o.get("x", 0) + 60), int(o.get("y", 0) + 16))
        break
' 2>/dev/null)"
    if [ -n "$click_xy" ]; then
        set -- $click_xy
        post "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false,\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
    fi
    for _ in $(seq 1 40); do
        [ -f "$marker" ] && break
        sleep 0.1
    done
    if [ -f "$marker" ]; then
        pass "Waybar: forwarded pointer click runs custom module on-click"
    else
        fail "Waybar: forwarded pointer click runs custom module on-click"
    fi

    stop_pid "$wp"
    ok=1
    wait_layer_absent waybar || ok=0
    for _ in $(seq 1 40); do
        outs="$(api "$BASE/api/outputs" || true)"
        if BASE_OUTS="$base_outs" OUTS="$outs" python3 -c '
import json, os, sys
try:
    base = {o.get("name"): o for o in json.loads(os.environ["BASE_OUTS"])}
    cur = {o.get("name"): o for o in json.loads(os.environ["OUTS"])}
except Exception:
    sys.exit(1)
if set(base) != set(cur):
    sys.exit(1)
keys = ("usableX", "usableY", "usableW", "usableH")
sys.exit(0 if all(base[n].get(k) == cur[n].get(k) for n in base for k in keys) else 1)
' 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if BASE_OUTS="$base_outs" OUTS="$outs" python3 -c '
import json, os, sys
try:
    base = {o.get("name"): o for o in json.loads(os.environ["BASE_OUTS"])}
    cur = {o.get("name"): o for o in json.loads(os.environ["OUTS"])}
except Exception:
    sys.exit(1)
keys = ("usableX", "usableY", "usableW", "usableH")
sys.exit(0 if set(base) == set(cur) and all(base[n].get(k) == cur[n].get(k) for n in base for k in keys) else 1)
' 2>/dev/null && [ "$ok" = 1 ]; then
        pass "Waybar: stopping the bar clears the exclusive zone and restores usable*"
    else
        fail "Waybar: stopping the bar clears exclusive zone (layers=$layers outputs=$outs)"
    fi
}

# --- mako ---------------------------------------------------------------------

check_mako() {
    if ! command -v mako >/dev/null 2>&1; then
        skip "mako: not installed"
        return
    fi
    if ! command -v dbus-send >/dev/null 2>&1; then
        skip "mako: dbus-send not installed"
        return
    fi
    if ! dbus-send --session --dest=org.freedesktop.DBus --type=method_call --print-reply \
        /org/freedesktop/DBus org.freedesktop.DBus.ListNames >/dev/null 2>&1; then
        skip "mako: session D-Bus is unavailable"
        return
    fi
    if has_layer_ns notifications; then
        skip "mako: an existing notifications layer is active (not disrupted)"
        return
    fi
    local conf="$TMP/mako.conf" log="$TMP/mako.log" wp layers outs ok
    cat >"$conf" <<'EOF'
layer=top
anchor=top-right
width=400
height=100
margin=10
default-timeout=0
border-size=2
border-color=#ff0000
background-color=#223344
text-color=#ffffff
font=monospace 14
EOF
    start_bg "$log" mako -c "$conf"
    wp="$BG_PID"
    sleep 0.8
    if dbus-send --session --print-reply --dest=org.freedesktop.Notifications \
        --type=method_call /org/freedesktop/Notifications \
        org.freedesktop.Notifications.Notify \
        string:misty-compat uint32:0 string: string:"Misty compat" \
        string:"$WAYLAND_DISPLAY" array:string: dict:string:variant: int32:0 \
        >/dev/null 2>&1; then
        pass "mako: D-Bus notification accepted"
    else
        fail "mako: D-Bus notification accepted"
    fi
    layers=""
    for _ in $(seq 1 80); do
        layers="$(api "$BASE/api/layers" || true)"
        if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
ok = any(x.get("namespace") == "notifications" and x.get("layer") == "top" and x.get("w", 0) > 0 and x.get("h", 0) > 0 for x in d)
sys.exit(0 if ok else 1)
' 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
ok = any(x.get("namespace") == "notifications" and x.get("layer") == "top" and x.get("w", 0) > 0 and x.get("h", 0) > 0 for x in d)
sys.exit(0 if ok else 1)
' 2>/dev/null; then
        pass "mako: notifications layer surface visible"
    else
        fail "mako: notifications layer surface visible ($layers)"
    fi
    local first_height second_height
    first_height="$(LAYERS="$layers" python3 -c '
import json, os, sys
ls = [x for x in json.loads(os.environ["LAYERS"]) if x.get("namespace") == "notifications"]
print(ls[0].get("h", 0) if ls else 0)
' 2>/dev/null)"
    dbus-send --session --print-reply --dest=org.freedesktop.Notifications \
        --type=method_call /org/freedesktop/Notifications \
        org.freedesktop.Notifications.Notify \
        string:misty-compat uint32:0 string: string:"Misty compat 2" \
        string:"second notification" array:string: dict:string:variant: int32:0 \
        >/dev/null 2>&1 || true
    layers=""
    for _ in $(seq 1 50); do
        layers="$(api "$BASE/api/layers" || true)"
        second_height="$(LAYERS="$layers" python3 -c '
import json, os, sys
ls = [x for x in json.loads(os.environ["LAYERS"]) if x.get("namespace") == "notifications"]
print(ls[0].get("h", 0) if ls else 0)
' 2>/dev/null)"
        if [ "${second_height:-0}" -gt "${first_height:-0}" ] 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if [ "${second_height:-0}" -gt "${first_height:-0}" ] 2>/dev/null; then
        pass "mako: second notification stacks in the notifications surface (h $first_height -> $second_height)"
    else
        fail "mako: second notification stacking (h $first_height -> ${second_height:-?})"
    fi
    # Dismiss each stacked notification with forwarded clicks.
    dismissed=0
    for _ in $(seq 1 4); do
        if ! has_layer_ns notifications; then
            dismissed=1
            break
        fi
        layers="$(api "$BASE/api/layers" || true)"
        outs="$(api "$BASE/api/outputs")"
        click_xy="$(LAYERS="$layers" OUTS="$outs" python3 -c '
import json, os
layers = [x for x in json.loads(os.environ["LAYERS"]) if x.get("namespace") == "notifications"]
outs = {o.get("name"): o for o in json.loads(os.environ["OUTS"])}
for l in layers:
    o = outs.get(l.get("output"))
    if o:
        print(int(o.get("x", 0) + l.get("x", 0) + l.get("w", 0) // 2),
              int(o.get("y", 0) + l.get("y", 0) + l.get("h", 0) // 4))
        break
' 2>/dev/null)"
        [ -n "$click_xy" ] || break
        set -- $click_xy
        post "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false,\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
        sleep 0.6
    done
    if wait_layer_absent notifications; then
        dismissed=1
    fi
    if [ "$dismissed" = 1 ]; then
        pass "mako: forwarded clicks dismiss stacked notifications"
    else
        fail "mako: forwarded clicks dismiss stacked notifications"
    fi
    stop_pid "$wp"
}

# --- terminals / launchers / wallpaper / idle ---------------------------------

check_terminal() {
    local bin="$1" label="$2"
    shift 2
    if ! command -v "$bin" >/dev/null 2>&1; then
        skip "$label: not installed"
        return
    fi
    local marker="misty-compat-${label}-$$-$RANDOM"
    local log="$TMP/${label}.log" wp win=""
    start_bg "$log" "$bin" "$@" --title "$marker"
    wp="$BG_PID"
    if wait_window_id "$marker"; then
        win="$(api "$BASE/api/windows" | WID="$WINDOW_ID" python3 -c '
import json, os, sys
wins = [w for w in json.load(sys.stdin) if str(w.get("id")) == str(os.environ["WID"])]
w = wins[0] if wins else {}
print("%s %sx%s output=%s" % (w.get("appId", ""), w.get("w", 0), w.get("h", 0), w.get("output", "")))
' 2>/dev/null)"
        pass "$label: xdg-shell window maps ($win)"
    else
        fail "$label: xdg-shell window does not map (log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi
    stop_pid "$wp"
    if [ -n "$WINDOW_ID" ] && wait_window_absent_id "$WINDOW_ID"; then
        pass "$label: window disappears when the client exits"
    elif [ -z "$WINDOW_ID" ]; then
        skip "$label: window lifecycle cleanup (window never mapped)"
    else
        fail "$label: window remains after client exit"
    fi
}

check_wofi() {
    if ! command -v wofi >/dev/null 2>&1; then
        skip "wofi: not installed"
        return
    fi
    if has_layer_ns wofi; then
        skip "wofi: an existing wofi layer is active (not disrupted)"
        return
    fi
    local log="$TMP/wofi.log" wp layers
    start_bg "$log" wofi --show drun
    wp="$BG_PID"
    layers=""
    for _ in $(seq 1 80); do
        layers="$(api "$BASE/api/layers" || true)"
        if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "wofi" and x.get("layer") == "top" and x.get("w", 0) > 0 and x.get("h", 0) > 0 and x.get("keyboard") == "exclusive" for x in d) else 1)
' 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "wofi" and x.get("layer") == "top" and x.get("w", 0) > 0 and x.get("h", 0) > 0 and x.get("keyboard") == "exclusive" for x in d) else 1)
' 2>/dev/null; then
        pass "wofi: layer-shell launcher maps with keyboard=exclusive"
    else
        fail "wofi: layer-shell launcher maps ($layers log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi
    post '{"type":"key","code":9,"pressed":true,"forward":true}' "$BASE/api/input" >/dev/null
    post '{"type":"key","code":9,"pressed":false,"forward":true}' "$BASE/api/input" >/dev/null
    if wait_layer_absent wofi; then
        pass "wofi: Escape key closes launcher without a pointer click"
    else
        fail "wofi: Escape key closes launcher"
    fi
    stop_pid "$wp"
    if wait_layer_absent wofi; then
        pass "wofi: layer disappears when the launcher exits"
    else
        fail "wofi: layer remains after launcher exit"
    fi
}

check_fuzzel() {
    if ! command -v fuzzel >/dev/null 2>&1; then
        skip "fuzzel: not installed"
        return
    fi
    if has_layer_ns launcher; then
        skip "fuzzel: an existing launcher layer is active (not disrupted)"
        return
    fi
    local log="$TMP/fuzzel.log" wp layers
    start_bg "$log" bash -c 'sleep 60 | fuzzel --dmenu'
    wp="$BG_PID"
    layers=""
    for _ in $(seq 1 80); do
        layers="$(api "$BASE/api/layers" || true)"
        if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "launcher" and x.get("layer") == "overlay" and x.get("w", 0) > 0 and x.get("h", 0) > 0 for x in d) else 1)
' 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "launcher" and x.get("layer") == "overlay" and x.get("w", 0) > 0 and x.get("h", 0) > 0 for x in d) else 1)
' 2>/dev/null; then
        pass "fuzzel: layer-shell launcher maps (namespace=launcher)"
    else
        fail "fuzzel: layer-shell launcher maps ($layers log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi
    post '{"type":"key","code":9,"pressed":true,"forward":true}' "$BASE/api/input" >/dev/null
    post '{"type":"key","code":9,"pressed":false,"forward":true}' "$BASE/api/input" >/dev/null
    if wait_layer_absent launcher; then
        pass "fuzzel: Escape key closes launcher without a pointer click"
    else
        fail "fuzzel: Escape key closes launcher"
    fi
    stop_pid "$wp"
    if wait_layer_absent launcher; then
        pass "fuzzel: layer disappears when the launcher exits"
    else
        fail "fuzzel: layer remains after launcher exit"
    fi
}

check_swaybg() {
    if ! command -v swaybg >/dev/null 2>&1; then
        skip "swaybg: not installed"
        return
    fi
    if ! command -v grim >/dev/null 2>&1; then
        skip "swaybg: grim is required to create a temporary wallpaper"
        return
    fi
    if has_layer_ns wallpaper; then
        skip "swaybg: an existing wallpaper layer is active (not disrupted)"
        return
    fi
    local out img log wp layers
    out="$(api "$BASE/api/outputs" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[0]["name"] if d else "")' 2>/dev/null)"
    case "$out" in
        misty-headless-*)
            skip "swaybg: headless backend cannot create a rendered temporary wallpaper with grim"
            return
            ;;
    esac
    img="$TMP/wallpaper.png"
    if [ -z "$out" ] || ! timeout 15 grim -o "$out" "$img" >/dev/null 2>&1 || [ ! -s "$img" ]; then
        skip "swaybg: could not create a temporary wallpaper with grim"
        return
    fi
    log="$TMP/swaybg.log"
    start_bg "$log" swaybg -i "$img" -m fill
    wp="$BG_PID"
    layers=""
    for _ in $(seq 1 80); do
        layers="$(api "$BASE/api/layers" || true)"
        if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "wallpaper" and x.get("layer") == "background" for x in d) else 1)
' 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "wallpaper" and x.get("layer") == "background" for x in d) else 1)
' 2>/dev/null; then
        pass "swaybg: background layer-shell surface maps (namespace=wallpaper)"
    else
        fail "swaybg: background layer-shell surface ($layers log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi
    stop_pid "$wp"
    if wait_layer_absent wallpaper; then
        pass "swaybg: background layer removed on exit"
    else
        fail "swaybg: background layer removed on exit"
    fi
}

check_swayidle() {
    if ! command -v swayidle >/dev/null 2>&1; then
        skip "swayidle: not installed"
        return
    fi
    local log="$TMP/swayidle.log" wp
    start_bg "$log" swayidle -w timeout 3600 true
    wp="$BG_PID"
    sleep 0.7
    if kill -0 "$wp" 2>/dev/null; then
        pass "swayidle: stays resident against ext-idle-notify protocol"
    else
        fail "swayidle: exited early (log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi
    stop_pid "$wp"
}

# --- checks -------------------------------------------------------------------

echo "== Misty external client compatibility (live session) =="
echo "bridge=$BASE wayland=$WAYLAND_DISPLAY"

check_waybar
check_mako
check_terminal foot foot
check_terminal kitty kitty
check_wofi
check_fuzzel
check_swaybg
check_swayidle
check_grim
check_clipboard
check_xwayland

if command -v swaylock >/dev/null 2>&1; then
    skip "swaylock: not run automatically (locks the active session)"
else
    skip "swaylock: not installed"
fi
if command -v slurp >/dev/null 2>&1; then
    skip "slurp: interactive region selection is not run automatically"
else
    skip "slurp: not installed"
fi
if command -v firefox >/dev/null 2>&1; then
    skip "Firefox: launch/profile is not run automatically (covered by host scenario)"
else
    skip "Firefox: not installed"
fi
if command -v fcitx5 >/dev/null 2>&1; then
    skip "fcitx5: needs allowlist + focused text input (use IME verification scripts)"
else
    skip "fcitx5: not installed"
fi

echo "result: PASS=$PASS FAIL=$FAIL SKIP=$SKIP"
[ "$FAIL" -eq 0 ]
