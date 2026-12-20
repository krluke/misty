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
#   MISTY_BIN                   compositor binary for isolated fractional-scale check
#                               (e.g. /run/current-system/sw/bin/misty-compositor)
#   MISTY_COMPAT_IME=1          enable real-app fcitx5 text-input checks
#                               (run in an isolated session with MISTY_IME_CLIENTS)
#   MISTY_ZENITY                GTK entry helper binary (default: zenity on PATH)
#   MISTY_COMPAT_SWAYLOCK_MANUAL=1  run interactive real swaylock on a DRM session
#                               (requires MISTY_SESSION_LOCK_CLIENTS and password entry)
#   MISTY_COMPAT_SWAYLOCK_TIMEOUT  unlock wait seconds for manual swaylock (default 180)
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

wait_file() {
    local path="$1" tries="${2:-40}"
    for _ in $(seq 1 "$tries"); do
        [ -e "$path" ] && return 0
        sleep 0.1
    done
    return 1
}

send_key_tap() {
    local code="$1"
    post "{\"type\":\"key\",\"code\":$code,\"pressed\":true,\"forward\":true}" "$BASE/api/input" >/dev/null
    sleep 0.06
    post "{\"type\":\"key\",\"code\":$code,\"pressed\":false,\"forward\":true}" "$BASE/api/input" >/dev/null
    sleep 0.10
}

click_xy() {
    local x="$1" y="$2"
    post "{\"type\":\"pointer-motion\",\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
    sleep 0.05
    post "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
    post "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false,\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
}

# Print "<absolute_x> <absolute_y> <w> <h>" for the first layer in namespace.
layer_abs_geom() {
    local ns="$1" layers outs
    layers="$(api "$BASE/api/layers")"
    outs="$(api "$BASE/api/outputs")"
    LAYERS="$layers" OUTS="$outs" NS="$ns" python3 -c '
import json, os, sys
try:
    layers = json.loads(os.environ["LAYERS"])
    outs = {o.get("name"): o for o in json.loads(os.environ["OUTS"])}
except Exception:
    sys.exit(1)
for l in layers:
    if l.get("namespace") == os.environ["NS"]:
        o = outs.get(l.get("output"), {})
        print(int(o.get("x", 0)) + int(l.get("x", 0)),
              int(o.get("y", 0)) + int(l.get("y", 0)),
              int(l.get("w", 0)), int(l.get("h", 0)))
        sys.exit(0)
sys.exit(1)
' 2>/dev/null
}

make_test_desktop_entry() {
    local data_dir="$1" filename="$2" name="$3" marker="$4" touch_bin="$5"
    mkdir -p "$data_dir/applications"
    cat >"$data_dir/applications/$filename" <<DESK
[Desktop Entry]
Type=Application
Name=$name
Exec=$touch_bin $marker
Terminal=false
DESK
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
    local menu_armed="$TMP/waybar-right-clicked" menu_clicked="$TMP/waybar-menu-clicked"
    local menu="$TMP/waybar-menu.xml"
    local config="$TMP/waybar.json" style="$TMP/waybar.css" log="$TMP/waybar.log"
    cat >"$menu" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<interface>
  <object class="GtkMenu" id="menu">
    <property name="visible">True</property>
    <child>
      <object class="GtkMenuItem" id="item1">
        <property name="visible">True</property>
        <property name="label">Misty Menu Item</property>
      </object>
    </child>
  </object>
</interface>
EOF
    cat >"$config" <<EOF
{
  "layer": "top",
  "position": "top",
  "height": 32,
  "modules-left": ["custom/hello", "clock"],
  "custom/hello": {
    "format": "WAYBAR OK",
    "tooltip": true,
    "tooltip-format": "MISTY WAYBAR TOOLTIP",
    "on-click": "touch $marker",
    "on-click-right": "touch $menu_armed",
    "menu": "on-click-right",
    "menu-file": "$menu",
    "menu-actions": {"item1": "touch $menu_clicked"}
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
    rm -f "$marker" "$menu_armed" "$menu_clicked"
    start_bg "$log" env WAYLAND_DEBUG=1 waybar -c "$config" -s "$style"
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

    if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "waybar" and x.get("keyboard") == "none" for x in d) else 1)
' 2>/dev/null; then
        pass "Waybar: layer requests keyboard_interactivity=none (pointer-driven bar)"
    else
        fail "Waybar: layer keyboard_interactivity is none"
    fi

    local click_xy away_xy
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
    away_xy="$(OUTS="$outs" python3 -c '
import json, os
o = (json.loads(os.environ["OUTS"]) or [{}])[0]
print(int(o.get("x", 0) + o.get("w", 0) // 2), int(o.get("y", 0) + o.get("h", 0) // 2))
' 2>/dev/null)"

    if [ -n "$click_xy" ]; then
        set -- $click_xy
        local x="$1" y="$2"
        local tooltip_ok=0
        post "{\"type\":\"pointer-motion\",\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-motion\",\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
        for _ in $(seq 1 25); do
            if grep -Eq 'xdg_popup#[0-9]+\.configure' "$log" 2>/dev/null; then
                tooltip_ok=1
                break
            fi
            sleep 0.1
        done
        if [ "$tooltip_ok" -eq 1 ] && kill -0 "$wp" 2>/dev/null; then
            pass "Waybar: tooltip xdg_popup is configured on hover"
        else
            fail "Waybar: tooltip xdg_popup on hover (log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
        fi
        if [ -n "$away_xy" ]; then
            set -- $away_xy
            post "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2,\"forward\":true}" "$BASE/api/input" >/dev/null
        fi
        sleep 0.4

        local popup_before popup_after
        popup_before="$(grep -Ec 'xdg_popup#[0-9]+\.configure' "$log" 2>/dev/null || true)"
        post "{\"type\":\"pointer-motion\",\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-button\",\"button\":273,\"pressed\":true,\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-button\",\"button\":273,\"pressed\":false,\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
        popup_after="${popup_before:-0}"
        for _ in $(seq 1 25); do
            popup_after="$(grep -Ec 'xdg_popup#[0-9]+\.configure' "$log" 2>/dev/null || true)"
            if [ "${popup_after:-0}" -gt "${popup_before:-0}" ] 2>/dev/null; then
                break
            fi
            sleep 0.1
        done
        if [ "${popup_after:-0}" -gt "${popup_before:-0}" ] 2>/dev/null && kill -0 "$wp" 2>/dev/null; then
            pass "Waybar: context menu xdg_popup is configured on right-click"
        else
            fail "Waybar: context menu xdg_popup on right-click (configured ${popup_before:-0}->${popup_after:-0})"
        fi
        click_xy "$((x + 19))" "$((y + 29))"
        if wait_file "$menu_clicked" 35; then
            pass "Waybar: context menu item click runs menu-actions command"
        else
            fail "Waybar: context menu item click runs menu-actions command"
        fi
        # Move back and left-click the custom module (on-click).
        post "{\"type\":\"pointer-motion\",\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-motion\",\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
        post "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false,\"x\":$x,\"y\":$y,\"forward\":true}" "$BASE/api/input" >/dev/null
    fi
    if wait_file "$marker" 40; then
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

check_waybar_output_config() {
    if ! command -v waybar >/dev/null 2>&1; then
        return
    fi
    if has_layer_ns waybar; then
        skip "Waybar: per-output config skipped (existing waybar layer active)"
        return
    fi
    local outs out0 out1
    outs="$(api "$BASE/api/outputs")"
    out0=""
    out1=""
    out0="$(echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[0]["name"] if len(d)>0 else "")' 2>/dev/null)"
    out1="$(echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[1]["name"] if len(d)>1 else "")' 2>/dev/null)"
    if [ -z "$out0" ] || [ -z "$out1" ]; then
        skip "Waybar: per-output config requires two outputs"
        return
    fi
    local config="$TMP/waybar-multi.json" style="$TMP/waybar-multi.css" log="$TMP/waybar-multi.log"
    python3 - "$config" "$out0" "$out1" <<'PY'
import json, sys
cfg = [
    {"output": sys.argv[2], "layer": "top", "position": "top", "height": 32,
     "margin-top": 4, "modules-left": ["custom/a"], "custom/a": {"format": "LEFT-32"}},
    {"output": sys.argv[3], "layer": "top", "position": "top", "height": 40,
     "margin-top": 8, "modules-left": ["custom/b"], "custom/b": {"format": "RIGHT-40"}},
]
with open(sys.argv[1], "w") as f:
    json.dump(cfg, f, indent=2)
PY
    cat >"$style" <<'EOF'
* { font-family: sans-serif; font-size: 14px; }
window#waybar { background: rgba(20,30,45,0.92); color: #eaf2fb; }
EOF
    local wp layers outs2 ok_layers=0 ok_usable=0
    start_bg "$log" waybar -c "$config" -s "$style"
    wp="$BG_PID"
    layers=""
    for _ in $(seq 1 100); do
        layers="$(api "$BASE/api/layers" || true)"
        if LAYERS="$layers" python3 -c '
import json, os, sys
try:
    d = json.loads(os.environ["LAYERS"])
except Exception:
    d = []
sys.exit(0 if len([x for x in d if x.get("namespace") == "waybar"]) >= 2 else 1)
' 2>/dev/null; then
            break
        fi
        kill -0 "$wp" 2>/dev/null || break
        sleep 0.1
    done
    if LAYERS="$layers" OUTS="$outs" OUT0="$out0" OUT1="$out1" python3 -c '
import json, os, sys
try:
    layers = json.loads(os.environ["LAYERS"])
    outs = {o.get("name"): o for o in json.loads(os.environ["OUTS"])}
except Exception:
    sys.exit(1)
bars = [x for x in layers if x.get("namespace") == "waybar"]
exp = {os.environ["OUT0"]: (32, 4), os.environ["OUT1"]: (40, 8)}
if len(bars) != 2:
    sys.exit(1)
seen = {}
for bar in bars:
    name = bar.get("output")
    if name in seen or name not in exp:
        sys.exit(1)
    seen[name] = bar
for name, (height, margin) in exp.items():
    bar = seen[name]
    o = outs.get(name)
    if not o or bar.get("h") != height or bar.get("exclusive_zone") != height:
        sys.exit(1)
    if (bar.get("margin") or {}).get("top") != margin or bar.get("y") != margin:
        sys.exit(1)
sys.exit(0)
' 2>/dev/null; then
        ok_layers=1
    fi
    outs2="$(api "$BASE/api/outputs")"
    if OUTS="$outs2" OUT0="$out0" OUT1="$out1" python3 -c '
import json, os, sys
try:
    outs = {o.get("name"): o for o in json.loads(os.environ["OUTS"])}
except Exception:
    sys.exit(1)
exp = {os.environ["OUT0"]: 36, os.environ["OUT1"]: 48}
for name, usable_y in exp.items():
    o = outs.get(name)
    if not o:
        sys.exit(1)
    if not (o.get("usableX") == 0 and o.get("usableY") == usable_y
            and o.get("usableW") == o.get("w")
            and o.get("usableH") == o.get("h") - usable_y):
        sys.exit(1)
sys.exit(0)
' 2>/dev/null; then
        ok_usable=1
    fi
    if [ "$ok_layers" -eq 1 ]; then
        pass "Waybar: per-output multi-bar config applies distinct height and margin per output"
    else
        fail "Waybar: per-output multi-bar config (layers=$layers log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi
    if [ "$ok_usable" -eq 1 ]; then
        pass "Waybar: per-output margins update each output usableY independently"
    else
        fail "Waybar: per-output margins and usableY (outputs=$outs2 layers=$layers)"
    fi
    stop_pid "$wp"
    wait_layer_absent waybar || true
}

check_waybar_fractional_scale() {
    if ! command -v waybar >/dev/null 2>&1; then
        return
    fi
    if [ -z "${MISTY_BIN:-}" ] || [ ! -x "$MISTY_BIN" ]; then
        skip "Waybar: fractional scale check skipped (set MISTY_BIN for isolated headless session)"
        return
    fi
    local port sock token bridge_sock log wlog cfg style wp=""
    port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
    sock="wayland-misty-compat-scale-$$-$RANDOM"
    token="compat-scale-$$-$RANDOM"
    bridge_sock="$RUNTIME_DIR/misty-bridge-$$-scale-$RANDOM.sock"
    log="$TMP/misty-waybar-scale.log"
    wlog="$TMP/waybar-scale.log"
    cfg="$TMP/waybar-scale.json"
    style="$TMP/waybar-scale.css"
    rm -f "$RUNTIME_DIR/$sock" "$RUNTIME_DIR/$sock.lock" "$bridge_sock"
    printf '// fractional scale compatibility check\n' >"$TMP/scale-empty.js"
    setsid env XDG_RUNTIME_DIR="$RUNTIME_DIR" MISTY_BACKEND=headless \
        MISTY_HEADLESS_SIZE=1920x1080 MISTY_HEADLESS_OUTPUTS=1 MISTY_SCALE=1.5 \
        MISTY_CONFIG="$TMP/scale-empty.js" MISTY_NO_XWAYLAND=1 \
        MISTY_SOCKET="$sock" MISTY_BRIDGE_PORT="$port" MISTY_BRIDGE_TOKEN="$token" \
        MISTY_BRIDGE_SOCK="$bridge_sock" "$MISTY_BIN" >"$log" 2>&1 &
    local cp=$!
    PIDS="$PIDS $cp"
    local base="http://127.0.0.1:$port"
    local up=0
    for _ in $(seq 1 100); do
        if curl -sf --max-time 1 -H "X-Misty-Token: $token" "$base/api/outputs" >/dev/null 2>&1; then
            up=1
            break
        fi
        kill -0 "$cp" 2>/dev/null || break
        sleep 0.1
    done
    if [ "$up" -ne 1 ]; then
        fail "Waybar: fractional scale isolated compositor boot"
        stop_pid "$cp"
        rm -f "$RUNTIME_DIR/$sock" "$RUNTIME_DIR/$sock.lock" "$bridge_sock"
        return
    fi
    cat >"$cfg" <<'EOF'
{
  "layer": "top",
  "position": "top",
  "height": 32,
  "modules-left": ["custom/probe"],
  "custom/probe": {"format": "SCALE 1.5 PROBE"}
}
EOF
    cat >"$style" <<'EOF'
* { font-family: sans-serif; font-size: 14px; }
window#waybar { background: rgba(20,30,45,0.92); color: #eaf2fb; }
EOF
    setsid env XDG_RUNTIME_DIR="$RUNTIME_DIR" WAYLAND_DISPLAY="$sock" \
        GDK_BACKEND=wayland WAYLAND_DEBUG=1 waybar -c "$cfg" -s "$style" >"$wlog" 2>&1 &
    wp=$!
    PIDS="$PIDS $wp"
    local layers=""
    for _ in $(seq 1 100); do
        layers="$(curl -sf --max-time 3 -H "X-Misty-Token: $token" "$base/api/layers" 2>/dev/null || true)"
        if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "waybar" for x in d) else 1)
' 2>/dev/null; then
            break
        fi
        kill -0 "$wp" 2>/dev/null || break
        sleep 0.1
    done
    sleep 0.3
    local outs
    outs="$(curl -sf --max-time 3 -H "X-Misty-Token: $token" "$base/api/outputs" 2>/dev/null || true)"
    layers="$(curl -sf --max-time 3 -H "X-Misty-Token: $token" "$base/api/layers" 2>/dev/null || true)"
    local ok=1
    echo "$outs" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
    o = d[0] if d else {}
except Exception:
    sys.exit(1)
ok = abs(float(o.get("scale", 0)) - 1.5) < 1e-6 and o.get("w") == 1280 and o.get("h") == 720
sys.exit(0 if ok else 1)
' 2>/dev/null || ok=0
    echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
ok = any(x.get("namespace") == "waybar" and x.get("w") == 1280 and x.get("h") == 32 and x.get("keyboard") == "none" for x in d)
sys.exit(0 if ok else 1)
' 2>/dev/null || ok=0
    grep -Eq 'wl_output#[0-9]+\.scale\(2\)' "$wlog" 2>/dev/null || ok=0
    grep -Eq 'set_buffer_scale\(2\)' "$wlog" 2>/dev/null || ok=0
    grep -Eq 'create_buffer\(.*, 0, 2560, 64, [0-9]+, 0\)' "$wlog" 2>/dev/null || ok=0
    if [ "$ok" -eq 1 ] && kill -0 "$wp" 2>/dev/null; then
        pass "Waybar: fractional scale 1.5 renders a 1280x32 layer with a 2x 2560x64 buffer"
    else
        fail "Waybar: fractional scale 1.5 (outputs=$outs layers=$layers log=$(tail -5 "$wlog" 2>/dev/null | tr '\n' ' '))"
    fi
    stop_pid "$wp"
    stop_pid "$cp"
    rm -f "$RUNTIME_DIR/$sock" "$RUNTIME_DIR/$sock.lock" "$bridge_sock"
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

check_wofi_launch() {
    if ! command -v wofi >/dev/null 2>&1; then
        return
    fi
    if has_layer_ns wofi; then
        skip "wofi: launch checks skipped (existing wofi layer active)"
        return
    fi
    local touch_bin
    touch_bin="$(command -v touch 2>/dev/null || true)"
    if [ -z "$touch_bin" ]; then
        skip "wofi: touch binary unavailable"
        return
    fi
    local home="$TMP/wofi-launch-home" data="$TMP/wofi-launch-data"
    local cfg="$TMP/wofi-launch-cfg" cache="$TMP/wofi-launch-cache"
    mkdir -p "$home" "$cfg" "$cache"
    local marker="$TMP/wofi-key-marker" log="$TMP/wofi-launch-key.log" wp layers
    make_test_desktop_entry "$data" misty-key.desktop "Misty Key App" "$marker" "$touch_bin"
    rm -f "$marker"
    start_bg "$log" env XDG_DATA_HOME="$home" XDG_DATA_DIRS="$data" \
        XDG_CONFIG_HOME="$cfg" XDG_CACHE_HOME="$cache" wofi --show drun
    wp="$BG_PID"
    for _ in $(seq 1 80); do
        layers="$(api "$BASE/api/layers" || true)"
        if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "wofi" and x.get("w", 0) > 100 and x.get("h", 50) > 0 for x in d) else 1)
' 2>/dev/null; then
            break
        fi
        kill -0 "$wp" 2>/dev/null || break
        sleep 0.1
    done
    sleep 0.3
    send_key_tap 36
    if wait_file "$marker" 40; then
        pass "wofi: keyboard Enter launches the selected desktop application"
    else
        fail "wofi: keyboard launch (log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
    fi
    stop_pid "$wp"
    wait_layer_absent wofi || true

    local home2="$TMP/wofi-click-home" data2="$TMP/wofi-click-data"
    local cfg2="$TMP/wofi-click-cfg" cache2="$TMP/wofi-click-cache"
    mkdir -p "$home2" "$cfg2" "$cache2"
    local marker2="$TMP/wofi-click-marker" log2="$TMP/wofi-launch-click.log"
    make_test_desktop_entry "$data2" misty-click.desktop "Misty Click App" "$marker2" "$touch_bin"
    rm -f "$marker2"
    start_bg "$log2" env XDG_DATA_HOME="$home2" XDG_DATA_DIRS="$data2" \
        XDG_CONFIG_HOME="$cfg2" XDG_CACHE_HOME="$cache2" wofi --show drun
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
sys.exit(0 if any(x.get("namespace") == "wofi" and x.get("w", 0) > 100 and x.get("h", 50) > 0 for x in d) else 1)
' 2>/dev/null; then
            break
        fi
        kill -0 "$wp" 2>/dev/null || break
        sleep 0.1
    done
    sleep 0.3
    local geom
    geom="$(layer_abs_geom wofi || true)"
    if [ -n "$geom" ]; then
        set -- $geom
        local cx=$(( $1 + $3 / 2 )) cy=$(( $2 + 45 ))
        # Wofi defaults to single_click=false; a double click activates the row.
        click_xy "$cx" "$cy"
        sleep 0.08
        click_xy "$cx" "$cy"
    fi
    if wait_file "$marker2" 40; then
        pass "wofi: clicking a candidate (default double-click) launches the application"
    else
        fail "wofi: click launch at $geom (log=$(tail -3 "$log2" 2>/dev/null | tr '\n' ' '))"
    fi
    stop_pid "$wp"
    wait_layer_absent wofi || true
}

check_fuzzel_launch() {
    if ! command -v fuzzel >/dev/null 2>&1; then
        return
    fi
    if has_layer_ns launcher; then
        skip "fuzzel: launch checks skipped (existing launcher layer active)"
        return
    fi
    local touch_bin
    touch_bin="$(command -v touch 2>/dev/null || true)"
    if [ -z "$touch_bin" ]; then
        skip "fuzzel: touch binary unavailable"
        return
    fi
    local home="$TMP/fuzzel-key-home" data="$TMP/fuzzel-key-data"
    local cfg="$TMP/fuzzel-key-cfg" cache="$TMP/fuzzel-key-cache"
    mkdir -p "$home" "$cfg" "$cache"
    local marker1="$TMP/fuzzel-first-marker" marker2="$TMP/fuzzel-second-marker"
    local log="$TMP/fuzzel-launch-key.log" wp layers
    make_test_desktop_entry "$data" first.desktop "Aaa First App" "$marker1" "$touch_bin"
    make_test_desktop_entry "$data" second.desktop "Bbb Second App" "$marker2" "$touch_bin"
    rm -f "$marker1" "$marker2"
    start_bg "$log" env XDG_DATA_HOME="$home" XDG_DATA_DIRS="$data" \
        XDG_CONFIG_HOME="$cfg" XDG_CACHE_HOME="$cache" fuzzel --lines=2
    wp="$BG_PID"
    for _ in $(seq 1 80); do
        layers="$(api "$BASE/api/layers" || true)"
        if echo "$layers" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    d = []
sys.exit(0 if any(x.get("namespace") == "launcher" and x.get("w", 0) > 0 and x.get("h", 0) > 0 for x in d) else 1)
' 2>/dev/null; then
            break
        fi
        kill -0 "$wp" 2>/dev/null || break
        sleep 0.1
    done
    sleep 0.25
    send_key_tap 116
    send_key_tap 36
    if wait_file "$marker2" 40 && [ ! -e "$marker1" ]; then
        pass "fuzzel: keyboard Down+Enter launches the selected application"
    else
        fail "fuzzel: keyboard selection launch (first=$([ -e "$marker1" ] && echo yes || echo no) second=$([ -e "$marker2" ] && echo yes || echo no))"
    fi
    stop_pid "$wp"
    wait_layer_absent launcher || true

    local home2="$TMP/fuzzel-click-home" data2="$TMP/fuzzel-click-data"
    local cfg2="$TMP/fuzzel-click-cfg" cache2="$TMP/fuzzel-click-cache"
    mkdir -p "$home2" "$cfg2" "$cache2"
    local marker3="$TMP/fuzzel-click-marker" log2="$TMP/fuzzel-launch-click.log"
    make_test_desktop_entry "$data2" click.desktop "Fuzzel Click App" "$marker3" "$touch_bin"
    rm -f "$marker3"
    start_bg "$log2" env XDG_DATA_HOME="$home2" XDG_DATA_DIRS="$data2" \
        XDG_CONFIG_HOME="$cfg2" XDG_CACHE_HOME="$cache2" \
        fuzzel --anchor=top-left --x-margin=80 --y-margin=80 --lines=1 --hide-prompt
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
sys.exit(0 if any(x.get("namespace") == "launcher" and x.get("w", 0) > 0 and x.get("h", 0) > 0 for x in d) else 1)
' 2>/dev/null; then
            break
        fi
        kill -0 "$wp" 2>/dev/null || break
        sleep 0.1
    done
    sleep 0.25
    local geom
    geom="$(layer_abs_geom launcher || true)"
    if [ -n "$geom" ]; then
        set -- $geom
        click_xy "$(( $1 + $3 / 2 ))" "$(( $2 + $4 / 2 ))"
    fi
    if wait_file "$marker3" 40; then
        pass "fuzzel: clicking a candidate launches the application"
    else
        fail "fuzzel: click launch at $geom (log=$(tail -3 "$log2" 2>/dev/null | tr '\n' ' '))"
    fi
    stop_pid "$wp"
    wait_layer_absent launcher || true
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

check_ime_apps() {
    if ! command -v fcitx5 >/dev/null 2>&1; then
        skip "fcitx5: not installed"
        return
    fi
    if [ "${MISTY_COMPAT_IME:-0}" != 1 ]; then
        skip "fcitx5: real-app text-input checks skipped (set MISTY_COMPAT_IME=1 in an isolated session with MISTY_IME_CLIENTS)"
        return
    fi
    if ! command -v fcitx5-remote >/dev/null 2>&1; then
        fail "fcitx5: fcitx5-remote not installed"
        return
    fi
    local src_cfg="${XDG_CONFIG_HOME:-$HOME/.config}/fcitx5"
    local ime_cfg="$TMP/ime-config"
    mkdir -p "$ime_cfg"
    if [ -d "$src_cfg" ]; then
        cp -a "$src_cfg" "$ime_cfg/fcitx5"
    else
        mkdir -p "$ime_cfg/fcitx5"
    fi
    cat >"$ime_cfg/fcitx5/profile" <<'EOF'
[Groups/0]
# Group Name
Name=Default
# Layout
Default Layout=us
# Default Input Method
DefaultIM=mozc

[Groups/0/Items/0]
# Name
Name=keyboard-us
# Layout
# Layout=

[Groups/0/Items/1]
# Name
Name=mozc
# Layout
# Layout=

[GroupOrder]
0=Default
EOF
    local fcitx_log="$TMP/ime-fcitx5.log"
    start_bg "$fcitx_log" env XDG_CONFIG_HOME="$ime_cfg" fcitx5 --replace
    local fcitx_pid="$BG_PID"
    sleep 1.5
    fcitx5-remote -s mozc >/dev/null 2>&1 || true
    sleep 0.4
    if ! kill -0 "$fcitx_pid" 2>/dev/null; then
        fail "fcitx5: process exited early (log=$(tail -5 "$fcitx_log" 2>/dev/null | tr '\n' ' '))"
        return
    fi
    local python_bin
    python_bin="$(command -v python3)"

    # --- kitty: normal Wayland text-input-v3 ---
    if command -v kitty >/dev/null 2>&1; then
        local kout="$TMP/ime-kitty.out" ktitle="misty-ime-kitty-$$-$RANDOM"
        local klog="$TMP/ime-kitty.log" kp
        cat >"$TMP/kitty_reader.py" <<'PY'
import sys
line = sys.stdin.buffer.readline()
with open(sys.argv[1], "wb") as f:
    f.write(line)
PY
        rm -f "$kout"
        start_bg "$klog" env -u GTK_IM_MODULE -u QT_IM_MODULE -u XMODIFIERS \
            kitty --title "$ktitle" "$python_bin" "$TMP/kitty_reader.py" "$kout"
        kp="$BG_PID"
        if wait_window_id "$ktitle"; then
            sleep 0.7
            fcitx5-remote -s mozc >/dev/null 2>&1 || true
            sleep 0.4
            send_key_tap 38
            sleep 0.35
            send_key_tap 36
            sleep 0.35
            send_key_tap 36
            if wait_file "$kout" 40 && python3 - "$kout" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
data = p.read_bytes() if p.exists() else b""
sys.exit(0 if data.startswith("あ".encode()) else 1)
PY
            then
                pass "fcitx5 + mozc: kitty normal text-input-v3 commits Japanese text"
            else
                fail "fcitx5 + mozc: kitty text-input (out=$(python3 -c 'import pathlib,sys; p=pathlib.Path(sys.argv[1]); print(repr(p.read_bytes()) if p.exists() else "missing")' "$kout" 2>/dev/null))"
            fi
        else
            fail "fcitx5 + mozc: kitty window maps (log=$(tail -3 "$klog" 2>/dev/null | tr '\n' ' '))"
        fi
        stop_pid "$kp"
    else
        skip "fcitx5 + mozc: kitty not installed (kitty text-input check)"
    fi

    # --- GTK entry (zenity): normal Wayland text-input-v3 ---
    local zenity_bin="${MISTY_ZENITY:-$(command -v zenity 2>/dev/null || true)}"
    if [ -n "$zenity_bin" ] && [ -x "$zenity_bin" ]; then
        local gout="$TMP/ime-zenity.out" glog="$TMP/ime-zenity.log"
        local gtitle="misty-ime-gtk-$$-$RANDOM" gp
        : >"$gout"
        : >"$glog"
        setsid env -u GTK_IM_MODULE -u QT_IM_MODULE -u XMODIFIERS \
            "$zenity_bin" --entry --title "$gtitle" --text "input" \
            >"$gout" 2>"$glog" &
        gp=$!
        PIDS="$PIDS $gp"
        if wait_window_id "$gtitle"; then
            sleep 0.7
            fcitx5-remote -s mozc >/dev/null 2>&1 || true
            sleep 0.4
            send_key_tap 38
            sleep 0.35
            send_key_tap 36
            for _ in $(seq 1 50); do
                [ -s "$gout" ] && break
                kill -0 "$gp" 2>/dev/null || break
                sleep 0.1
            done
            if [ ! -s "$gout" ] && kill -0 "$gp" 2>/dev/null; then
                send_key_tap 36
                sleep 0.5
            fi
            if python3 - "$gout" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
data = p.read_bytes() if p.exists() else b""
sys.exit(0 if data.startswith("あ".encode()) else 1)
PY
            then
                pass "fcitx5 + mozc: GTK (zenity) normal text-input-v3 commits Japanese text"
            else
                fail "fcitx5 + mozc: GTK text-input (out=$(python3 -c 'import pathlib,sys; p=pathlib.Path(sys.argv[1]); print(repr(p.read_bytes()) if p.exists() else "missing")' "$gout" 2>/dev/null) log=$(tail -3 "$glog" 2>/dev/null | tr '\n' ' '))"
            fi
        else
            fail "fcitx5 + mozc: GTK (zenity) window maps (log=$(tail -3 "$glog" 2>/dev/null | tr '\n' ' '))"
        fi
        stop_pid "$gp"
    else
        skip "fcitx5 + mozc: GTK entry client (zenity) not installed (set MISTY_ZENITY)"
    fi

    # --- Firefox: normal Wayland text-input-v3 ---
    if command -v firefox >/dev/null 2>&1; then
        local prof="$TMP/ime-firefox-profile" fflog="$TMP/ime-firefox.log"
        local html="$TMP/ime-firefox.html" fp
        mkdir -p "$prof"
        cat >"$prof/user.js" <<'JS'
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("startup.homepage_welcome_url", "about:blank");
user_pref("startup.homepage_welcome_url.additional", "about:blank");
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("browser.aboutwelcome.enabled", false);
JS
        cat >"$html" <<'HTML'
<!doctype html>
<html><head><meta charset="utf-8"><title>Misty IME Firefox</title>
<style>html,body{margin:0;height:100%;background:#fff}#i{position:fixed;inset:0;width:100%;height:100%;font-size:48px;box-sizing:border-box;border:0;outline:0}</style></head>
<body><input id="i" autofocus></body></html>
HTML
        setsid env -u GTK_IM_MODULE -u QT_IM_MODULE -u XMODIFIERS \
            MOZ_ENABLE_WAYLAND=1 WAYLAND_DEBUG=1 \
            firefox --no-remote --new-instance --profile "$prof" "file://$html" \
            >"$fflog" 2>&1 &
        fp=$!
        PIDS="$PIDS $fp"
        if wait_window_id "Firefox"; then
            sleep 1.5
            local fgeom
            fgeom="$(api "$BASE/api/windows" | WID="$WINDOW_ID" python3 -c '
import json, os, sys
wins = [w for w in json.load(sys.stdin) if str(w.get("id")) == str(os.environ["WID"])]
w = wins[0] if wins else {}
print(int(w.get("x", 0)) + int(w.get("w", 0)) // 2,
      int(w.get("y", 0)) + int(w.get("h", 0)) // 2)
' 2>/dev/null)"
            if [ -n "$fgeom" ]; then
                set -- $fgeom
                click_xy "$1" "$2"
            fi
            sleep 0.8
            fcitx5-remote -s keyboard-us >/dev/null 2>&1 || true
            sleep 0.4
            send_key_tap 38
            sleep 0.4
            send_key_tap 36
            fcitx5-remote -s mozc >/dev/null 2>&1 || true
            sleep 0.4
            send_key_tap 38
            sleep 0.5
            send_key_tap 36
            sleep 1.0
            if python3 - "$fflog" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
if not p.exists():
    sys.exit(1)
data = p.read_bytes()
target = ("あ".encode())
ok = (b'commit_string("' + target + b'")') in data and (b'set_surrounding_text("a' + target in data)
sys.exit(0 if ok else 1)
PY
            then
                pass "fcitx5 + mozc: Firefox normal text-input-v3 receives committed Japanese text"
            else
                fail "fcitx5 + mozc: Firefox text-input (log=$(grep -E 'text_input|text-input' "$fflog" 2>/dev/null | tail -5 | tr '\n' ' '))"
            fi
        else
            fail "fcitx5 + mozc: Firefox window maps (log=$(tail -3 "$fflog" 2>/dev/null | tr '\n' ' '))"
        fi
        stop_pid "$fp"
    else
        skip "fcitx5 + mozc: Firefox not installed (Firefox text-input check)"
    fi

    stop_pid "$fcitx_pid"
    return 0
}

check_swaylock_manual() {
    if ! command -v swaylock >/dev/null 2>&1; then
        skip "swaylock: not installed"
        return
    fi
    if [ "${MISTY_COMPAT_SWAYLOCK_MANUAL:-0}" != 1 ]; then
        skip "swaylock: real DRM lock/unlock needs MISTY_SESSION_LOCK_CLIENTS and manual password unlock (set MISTY_COMPAT_SWAYLOCK_MANUAL=1 on a DRM session)"
        return
    fi
    local log="$TMP/swaylock.log"
    local stats
    stats="$(api "$BASE/api/stats/frame")"
    if ! echo "$stats" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    sys.exit(1)
sys.exit(0 if d.get("session_locked") is False else 1)
' 2>/dev/null; then
        skip "swaylock: session is already locked; unlock it before running this check"
        return
    fi
    echo "swaylock: locking the current DRM session; enter your password to unlock (timeout ${MISTY_COMPAT_SWAYLOCK_TIMEOUT:-180}s)"
    setsid swaylock >"$log" 2>&1 &
    local sp=$!
    local locked=0 confirmed=0
    for _ in $(seq 1 150); do
        stats="$(api "$BASE/api/stats/frame" || true)"
        if echo "$stats" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    sys.exit(1)
sys.exit(0 if d.get("session_locked") is True and d.get("session_lock_confirmed") is True else 1)
' 2>/dev/null; then
            locked=1
            confirmed=1
            break
        fi
        if ! kill -0 "$sp" 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if [ "$locked" -ne 1 ]; then
        fail "swaylock: lock was not confirmed (alive=$(kill -0 "$sp" 2>/dev/null && echo yes || echo no) log=$(tail -3 "$log" 2>/dev/null | tr '\n' ' '))"
        stop_pid "$sp"
        return
    fi
    pass "swaylock: real client locks the DRM session (session_lock_confirmed=true)"
    local waited=0 limit="${MISTY_COMPAT_SWAYLOCK_TIMEOUT:-180}"
    local unlocked=0
    while [ "$waited" -lt $((limit * 10)) ]; do
        stats="$(api "$BASE/api/stats/frame" || true)"
        if echo "$stats" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    sys.exit(1)
sys.exit(0 if d.get("session_locked") is False and d.get("session_lock_owner") == "none" else 1)
' 2>/dev/null; then
            unlocked=1
            break
        fi
        sleep 0.1
        waited=$((waited + 1))
    done
    if [ "$unlocked" -eq 1 ]; then
        pass "swaylock: password unlock clears session_locked and releases ext-session-lock"
        for _ in $(seq 1 50); do
            kill -0 "$sp" 2>/dev/null || break
            sleep 0.1
        done
        stop_pid "$sp"
    else
        fail "swaylock: session did not unlock within ${limit}s (swaylock left running; unlock manually)"
        # Do not kill a locked swaylock owner here; the user must unlock safely.
    fi
}

# --- checks -------------------------------------------------------------------

echo "== Misty external client compatibility (live session) =="
echo "bridge=$BASE wayland=$WAYLAND_DISPLAY"

check_waybar
check_waybar_output_config
check_waybar_fractional_scale
check_mako
check_terminal foot foot
check_terminal kitty kitty
check_wofi
check_wofi_launch
check_fuzzel
check_fuzzel_launch
check_swaybg
check_swayidle
check_grim
check_clipboard
check_xwayland

check_swaylock_manual
if command -v slurp >/dev/null 2>&1; then
    skip "slurp: interactive region selection is not run automatically"
else
    skip "slurp: not installed"
fi
if [ "${MISTY_COMPAT_IME:-0}" = 1 ]; then
    check_ime_apps
else
    if command -v firefox >/dev/null 2>&1; then
        skip "Firefox: launch/profile is not run automatically (set MISTY_COMPAT_IME=1 for isolated text-input check)"
    else
        skip "Firefox: not installed"
    fi
    if command -v fcitx5 >/dev/null 2>&1; then
        skip "fcitx5: real-app text-input checks skipped (set MISTY_COMPAT_IME=1 in an isolated session)"
    else
        skip "fcitx5: not installed"
    fi
fi

echo "result: PASS=$PASS FAIL=$FAIL SKIP=$SKIP"
[ "$FAIL" -eq 0 ]
