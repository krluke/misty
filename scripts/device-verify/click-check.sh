#!/usr/bin/env bash
# nexus-device-click-check — 実機で「クリック」「hover」の入力到達を客観検証する
#
#   bash scripts/device-verify/click-check.sh
#
# 前提:
#   - compositor が scripts/device-verify/config.js で DRM 起動済み
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - 窓が 1つ以上開いている (foot 等)
#
# 判定する項目 (すべて合成入力 `POST /api/input` を使う):
#   1. 装飾の BTN をクリック → `deco clicks` が増える (input:true)
#   2. 装飾の input を off にするとクリックしても増えない
#   3. BAR BTN をクリック → アクセント色が切り替わる (layer scene のクリック)
#   4. 窓へ hover → ring が緑 (#4ad07a) になる
#   5. 装飾の BTN をクリックしても窓が blur されない (activeWindow が変わらない)
#   6. 装飾の input が off のとき、同じ位置のクリックは background click として
#      扱われ activeWindow が消える
#
# 合成入力について:
#   `forward` は「protocol client へも流すか」だけを制御する。
#   compositor 内部の hover 状態 (装飾色・hovered フラグ) は forward 無しでも
#   実入力と同じ条件で更新される。
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
OUT="${OUT:-/tmp/opencode/click-check}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export PYTHONPATH="$HERE${PYTHONPATH:+:$PYTHONPATH}"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}"

rm -rf "$OUT"
mkdir -p "$OUT"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}

ev() {
    python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' "$1" \
      | curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
            --data-binary @- "$BASE/api/eval"
}

ev_num() {
    ev "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("result"))' 2>/dev/null
}

inp() {
    curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: application/json' \
        -d "$1" "$BASE/api/input" >/dev/null
}

# ポインタを (x,y) へ移し、クリックする。
click_at() {
    inp "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2}"
    sleep 0.4
    inp "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true}"
    sleep 0.4
    inp "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false}"
    sleep 0.4
}

move_to() {
    inp "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2}"
    sleep 0.5
}

# 現在 focus されている窓の id (無ければ 0)。
active_window() {
    curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" \
      | python3 -c 'import json,sys; print(json.load(sys.stdin).get("activeWindow") or 0)' 2>/dev/null
}

# --- 窓と出力の取得 ---
curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" \
    >"$OUT/windows.json" || true
read -r WID WX WY WW WH WOUT <<<"$(python3 - "$OUT/windows.json" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as fh:
    wins = json.load(fh)
if not wins:
    print("0 0 0 0 0 nexus-drm-EmbeddedDisplayPort-1")
else:
    w = min(wins, key=lambda x: x["x"])
    print(w["id"], w["x"], w["y"], w["w"], w["h"],
          w.get("output") or "nexus-drm-EmbeddedDisplayPort-1")
PY
)"
if [ "${WID:-0}" = "0" ]; then
    echo "ERROR: 窓が無い (client を起動してください)"
    exit 1
fi
echo "window id=$WID rect=($WX,$WY)-($((WX + WW)),$((WY + WH))) output=$WOUT"

# 装飾 viewport = 窓 + inset*2。装飾 BTN は viewport 内の right:8 top:4
# (幅48 高さ18) に置かれるので、その中心を算出する。
INSET="${NEXUS_DECO_INSET:-32}"
VPX=$((WX - INSET))
VPY=$((WY - INSET))
VPW=$((WW + INSET * 2))
BTN_W=48
BTN_H=18
BTN_X=$((VPX + VPW - 8 - BTN_W + BTN_W / 2))
BTN_Y=$((VPY + 4 + BTN_H / 2))
echo "deco btn center=($BTN_X,$BTN_Y)"

# --- 1) 装飾 BTN クリック → deco clicks が増える ---
ev "__v.decoInput(true)" >/dev/null
sleep 1
before="$(ev_num 'globalThis.__decoClicks')"
click_at "$BTN_X" "$BTN_Y"
after="$(ev_num 'globalThis.__decoClicks')"
if [ "${after:-0}" -gt "${before:-0}" ] 2>/dev/null; then
    ok "decoration BTN click increments the counter ($before -> $after)"
else
    ng "decoration BTN click increments the counter ($before -> $after)"
fi

# --- 2) input:false では増えない ---
ev "__v.decoInput(false)" >/dev/null
sleep 1
before="$(ev_num 'globalThis.__decoClicks')"
click_at "$BTN_X" "$BTN_Y"
after="$(ev_num 'globalThis.__decoClicks')"
if [ "${after:-0}" = "${before:-0}" ] 2>/dev/null; then
    ok "decoration with input:false does not receive the click ($before -> $after)"
else
    ng "decoration with input:false does not receive the click ($before -> $after)"
fi
ev "__v.decoInput(true)" >/dev/null
sleep 1

# --- 5) 装飾 BTN をクリックしても窓が blur されない ---
# アクティブ窓の装飾 BTN をクリックする。input:true なら装飾が入力を受け、
# background click にならないので activeWindow は変わらない。
#
# 判定前に必ず窓を focus する (activeWindow が 0 のままだと
# 「変わらない」判定が成立 statewide してしまうため)。
read -r ACT_ID ACT_X ACT_Y ACT_W ACT_H <<<"$(python3 - "$OUT/windows.json" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as fh:
    wins = json.load(fh)
active = [w for w in wins if w.get("active")]
target = (active or wins)[0]
print(target["id"], target["x"], target["y"], target["w"], target["h"])
PY
)"
if [ "${ACT_ID:-0}" = "0" ]; then
    ng "decoration BTN keeps the window focused (no window found)"
else
    ev "Nexus.focus($ACT_ID)" >/dev/null
    sleep 1
    focused="$(active_window)"
    if [ "$focused" != "$ACT_ID" ]; then
        ng "decoration BTN keeps the window focused (could not focus window $ACT_ID)"
    else
        A_VPX=$((ACT_X - INSET))
        A_VPY=$((ACT_Y - INSET))
        A_VPW=$((ACT_W + INSET * 2))
        A_BTN_X=$((A_VPX + A_VPW - 8 - BTN_W + BTN_W / 2))
        A_BTN_Y=$((A_VPY + 4 + BTN_H / 2))
        click_at "$A_BTN_X" "$A_BTN_Y"
        after_active="$(active_window)"
        if [ "$after_active" = "$ACT_ID" ]; then
            ok "decoration BTN click keeps the window focused ($after_active)"
        else
            ng "decoration BTN click keeps the window focused ($ACT_ID -> $after_active)"
        fi

        # --- 6) input:false なら background click として active window が消える ---
        # 装飾 BTN は窓の外 (inset 内側) にあるので、装飾が入力を受けない場合は
        # 背景のクリックになり、active window が消える。
        ev "__v.decoInput(false)" >/dev/null
        sleep 1
        click_at "$A_BTN_X" "$A_BTN_Y"
        blurred_active="$(active_window)"
        ev "__v.decoInput(true)" >/dev/null
        sleep 1
        if [ "${blurred_active:-x}" = "0" ]; then
            ok "decoration with input:false passes the click to the background (window blurred)"
        else
            ng "decoration with input:false passes the click to the background (active=$blurred_active)"
        fi
    fi
fi

# --- 3) BAR BTN クリック → アクセント色が切り替わる ---
# BAR BTN は上端帯 (y<40) にある。ボタン背景色 (#23384f) の連続区間から
# 位置を推定する。
#
# ボタンのテキスト行では背景が文字で途切れるので、帯の中の複数行を走査し
# 「最も長く連続している行」を採用する (ボタン上端/下端は連続している)。
grim -o "$WOUT" -t ppm "$OUT/bar.ppm" 2>/dev/null
read -r BAR_X <<<"$(python3 - "$OUT/bar.ppm" <<'PY'
import sys

from ppm import read_ppm

try:
    w, h, d = read_ppm(sys.argv[1])
except Exception:
    print(0)
    raise SystemExit(0)


def px(x, y):
    i = (y * w + x) * 3
    return (d[i], d[i + 1], d[i + 2])


# BAR BTN の background #23384f = (35,56,79)
def is_btn(c):
    return abs(c[0] - 35) < 12 and abs(c[1] - 56) < 12 and abs(c[2] - 79) < 16


def longest_run(y):
    best = (0, 0, 0)
    start = None
    prev = None
    for x in range(0, min(w, 1200)):
        if is_btn(px(x, y)):
            if start is None:
                start = prev = x
                continue
            if x == prev + 1:
                prev = x
                continue
            if prev - start > best[0]:
                best = (prev - start, start, prev)
            start = prev = x
        else:
            if start is not None:
                if prev - start > best[0]:
                    best = (prev - start, start, prev)
                start = None
    if start is not None and prev - start > best[0]:
        best = (prev - start, start, prev)
    return best


best = (0, 0, 0)
for y in range(4, min(h, 36)):
    run = longest_run(y)
    if run[0] > best[0]:
        best = run
# ボタン幅は 40px 以上のはず。それ未満なら「検出できず」。
print((best[1] + best[2]) // 2 if best[0] >= 40 else 0)
PY
)"
BAR_TOGGLED=no
if [ "${BAR_X:-0}" -gt 0 ] 2>/dev/null; then
    before="$(ev_num 'globalThis.__barAccent')"
    click_at "$BAR_X" 20
    after="$(ev_num 'globalThis.__barAccent')"
    if [ "${before:-x}" != "${after:-x}" ]; then
        ok "BAR BTN click toggles the accent ($before -> $after, x=$BAR_X)"
        BAR_TOGGLED=yes
    else
        echo "INFO: pixel detection at x=$BAR_X did not toggle; falling back to a coarse scan"
    fi
fi
if [ "$BAR_TOGGLED" = no ]; then
    # フォールバック: BAR 上端を粗探索して buttun を探す。
    # 位置検出に失敗しても、入力到達そのものは検証できる。
    for x in $(seq 20 20 900); do
        before="$(ev_num 'globalThis.__barAccent')"
        click_at "$x" 20
        after="$(ev_num 'globalThis.__barAccent')"
        if [ "${before:-x}" != "${after:-x}" ]; then
            ok "BAR BTN click toggles the accent ($before -> $after, x=$x, coarse scan)"
            BAR_TOGGLED=yes
            break
        fi
    done
fi
if [ "$BAR_TOGGLED" = no ]; then
    ng "BAR BTN click toggles the accent (button not found)"
fi

# --- 4) hover → ring が緑になる ---
# 非アクティブな窓へ hover する (アクティブな窓は ring が橙色になる)。
# 上の判定で active window が消えている可能性があるので、snapshot を取直す。
curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" \
    >"$OUT/windows-hover.json" || true
read -r HID HX HY HW HH <<<"$(python3 - "$OUT/windows-hover.json" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as fh:
    wins = json.load(fh)
idle = [w for w in wins if not w.get("active")]
target = (idle or wins)[0]
print(target["id"], target["x"], target["y"], target["w"], target["h"])
PY
)"
HCX=$((HX + HW / 2))
HCY=$((HY + HH / 2))
move_to "$HCX" "$HCY"
grim -o "$WOUT" -t ppm "$OUT/hover.ppm" 2>/dev/null
ring="$(python3 - "$OUT/hover.ppm" "$HX" "$HY" <<'PY'
import sys

from ppm import read_ppm

try:
    w, h, d = read_ppm(sys.argv[1])
except Exception:
    print("unknown")
    raise SystemExit(0)

hx, hy = int(sys.argv[2]), int(sys.argv[3])


def px(x, y):
    i = (y * w + x) * 3
    return (d[i], d[i + 1], d[i + 2])


# ring の左端は「窓左縁 - inset + border 内側」= 窓左縁 - 8。
# 緑 (#4ad07a) なら hover 追従している。
for dx in range(4, 24):
    c = px(hx - dx, hy + 40)
    if abs(c[0] - 74) < 10 and abs(c[1] - 208) < 12 and abs(c[2] - 122) < 12:
        print("hover-green")
        raise SystemExit(0)
    if c == (58, 90, 138):
        print("inactive-blue")
        raise SystemExit(0)
print("other")
PY
)"
if [ "$ring" = "hover-green" ]; then
    ok "hover turns the decoration ring green"
else
    ng "hover turns the decoration ring green (got=$ring)"
fi

echo
if [ "$FAILED" = 0 ]; then
    echo "RESULT: all checks passed"
else
    echo "RESULT: some checks failed"
fi
exit "$FAILED"
