#!/usr/bin/env bash
# nexus-device-tile-check — 実機でカスタムタイル (E-1c) を客観検証する
#
#   bash scripts/device-verify/tile-check.sh
#
# 前提:
#   - compositor が scripts/device-verify/config.js で DRM 起動済み
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - eval が有効 (NEXUS_ALLOW_EVAL=1) — overlay の差し替えは eval 経由
#
# 判定する項目:
#   1. global タイルは **各出力** の指定矩形に出る (位置も bbox で照合)
#   2. per-output タイルは **その出力だけ** に出る (2画面接続時)
#   3. タイルは **窓より背面** (窓の下の領域にはタイル色が出ない)
#   4. タイル scene の DOM 変更は **タイルだけ** に効く (overlay は不変)
#   5. 既定 input:false のタイルは **クリックを奪わない**
#   6. タイルを削除すると **scene も消える**
#   7. タイルは **overlay より背面**
#
# 座標系:
#   - タイルの矩形は出力local logical px (`/api/tiles` の `rect`)。
#   - 実機ピクセルは物理pxなので、出力scaleを掛けて比較する。
#
# 出力は1台でも動く (2画面なら cross-output の判定も行う)。
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
OUT="${OUT:-/tmp/opencode/tile-check}"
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
skip() { echo "SKIP: $1"; }

ev() {
    python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' "$1" \
      | curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
            --data-binary @- "$BASE/api/eval"
}

shot() {  # shot <tag> <output>
    sleep 1
    grim -o "$2" -t ppm "$OUT/$1.ppm" 2>/dev/null && echo "  captured $1 ($2)"
}

# --- タイル定義の投げるヘルパ -------------------------------------------

# tile_spec_json <color> <x> <y> <w> <h> [label]
tile_spec_json() {
    python3 - "$@" <<'PY'
import json
import sys

color = sys.argv[1]
x, y, w, h = (int(v) for v in sys.argv[2:6])
label = sys.argv[6] if len(sys.argv) > 6 else "TILE"
html = (
    "<style>html,body{margin:0;width:100%;height:100%;background:transparent}"
    f".box{{position:absolute;inset:0;background:{color}}}"
    "#tile-label{position:absolute;left:6px;top:6px;color:#ffffff;font:12px sans-serif}"
    "</style>"
    f'<div class="box"></div><span id="tile-label">{label}</span>'
)
print(json.dumps({
    "html": html,
    "rect": {"x": x, "y": y, "w": w, "h": h},
    "input": False,
    "z": 0,
}))
PY
}

post_tile() {  # post_tile <id> <spec-json>
    python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[1],"spec":json.loads(sys.argv[2])}))' "$1" "$2" \
      | curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: application/json' \
            --data-binary @- "$BASE/api/tile" >/dev/null
}

post_tile_for() {  # post_tile_for <output> <id> <spec-json>
    python3 -c 'import json,sys; print(json.dumps({"output":sys.argv[1],"id":sys.argv[2],"spec":json.loads(sys.argv[3])}))' "$1" "$2" "$3" \
      | curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: application/json' \
            --data-binary @- "$BASE/api/tile-for" >/dev/null
}

del_tile() { post_tile "$1" null; }
del_tile_for() { post_tile_for "$1" "$2" null; }

# --- 計測ヘルパ ---------------------------------------------------------

count_in() {  # count_in <file> <x0> <y0> <x1> <y1> <r,g,b> [tol]
    python3 "$HERE/tile-check.py" count "$1" "$2" "$3" "$4" "$5" "$6" "${7:-18}" 2>/dev/null
}

count_val() { echo "$1" | sed -n 's/^COUNT=//p'; }
bbox_val() { echo "$1" | sed -n 's/^BBOX=//p'; }

bbox_matches() {  # bbox_matches <bbox> <expected x,y,w,h> [tol]
    python3 -c '
import sys
b = [int(v) for v in sys.argv[1].split(",")]
e = [int(v) for v in sys.argv[2].split(",")]
tol = int(sys.argv[3]) if len(sys.argv) > 3 else 3
sys.exit(0 if len(b) == 4 and all(abs(x - y) <= tol for x, y in zip(b, e)) else 1)
' "$1" "$2" "${3:-3}"
}

out_scale() {  # out_scale <name> → scale (整数部)
    python3 -c '
import json,sys
for o in json.load(open(sys.argv[1])):
    if o.get("name") == sys.argv[2]:
        print(int(float(o.get("scale") or 1.0)))
        break
' "$OUT/outputs.json" "$1" 2>/dev/null
}

tile_scenes() {  # tile_scenes [tile-id] → scene数
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" \
      | python3 -c '
import json,sys
tid = sys.argv[1] if len(sys.argv) > 1 else ""
scenes = json.load(sys.stdin).get("uiScenes") or []
print(sum(1 for s in scenes if s.get("tile") and (not tid or s.get("tile") == tid)))
' "$1" 2>/dev/null || echo 0
}

tile_focused() {  # tile_focused → フォーカスされている tile scene 数
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" \
      | python3 -c '
import json,sys
scenes = json.load(sys.stdin).get("uiScenes") or []
print(sum(1 for s in scenes if s.get("tile") and s.get("focused")))
' 2>/dev/null || echo 0
}

# --- 事前準備 -----------------------------------------------------------

echo "=== setup ==="
curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/outputs" >"$OUT/outputs.json" 2>/dev/null
curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" >"$OUT/windows.json" 2>/dev/null
if [ ! -s "$OUT/outputs.json" ]; then
    ng "the compositor bridge is reachable ($BASE)"
    echo "SOME FAILED"
    exit 1
fi
# 接続中の出力 (名前と数)。2画面なら cross-output の判定も行う。
OUTPUTS=$(python3 -c '
import json,sys
print(",".join(str(o.get("name")) for o in json.load(open(sys.argv[1])) if o.get("name")))
' "$OUT/outputs.json" 2>/dev/null)
PRIMARY="${OUTPUTS%%,*}"
SECONDARY=""
case "$OUTPUTS" in
    *,*) SECONDARY="${OUTPUTS#*,}"; SECONDARY="${SECONDARY%%,*}" ;;
esac
echo "  outputs=$OUTPUTS"
echo "  primary=$PRIMARY secondary=${SECONDARY:-none}"
PRIMARY_SCALE=$(out_scale "$PRIMARY")
echo "  primary scale=$PRIMARY_SCALE"

# 判定に使う色 (端末の背景色と混同しない色)。
# CSS 用の hex と、ピクセル照合用の RGB 三つ組を分ける。
GLOBAL_CSS="#204080"
GLOBAL_RGB="32,64,128"
PEROUT_CSS="#208040"
PEROUT_RGB="32,128,64"
WINDOW_CSS="#ff00ff"
WINDOW_RGB="255,0,255"

# 窓に隠れない空き位置 (接続中の全出力で共通)。
# 窓が多いと空きが狭いので、大きさを順に小さくして試す。
TILE_W=0
TILE_H=0
RX=""
RY=""
for size in "120 60" "100 60" "80 50" "60 40" "40 30"; do
    set -- $size
    RECT=$(python3 "$HERE/tile-check.py" free-rect "$OUT/outputs.json" "$OUT/windows.json" "$OUTPUTS" "$1" "$2" 2>/dev/null)
    RX=$(echo "$RECT" | awk '{print $1}')
    RY=$(echo "$RECT" | awk '{print $2}')
    if [ -n "${RX:-}" ] && [ -n "${RY:-}" ]; then
        TILE_W="$1"
        TILE_H="$2"
        break
    fi
done
if [ -z "${RX:-}" ] || [ -z "${RY:-}" ] || [ "$TILE_W" -eq 0 ]; then
    ng "a free spot for the tile was found"
    echo "SOME FAILED"
    exit 1
fi
echo "  free tile spot (output-local logical px) = ($RX,$RY) ${TILE_W}x${TILE_H}"

# 矩形 (出力local logical) → 物理px の領域。
phys_rect() {  # phys_rect <scale> <x> <y> <w> <h> → "x0 y0 x1 y1"
    python3 -c '
import sys
s = int(sys.argv[1])
x, y, w, h = (int(v) for v in sys.argv[2:6])
print(x * s, y * s, (x + w) * s, (y + h) * s)
' "$@"
}

echo "=== 1) a global tile appears on every output ==="
post_tile "tile:check-global" "$(tile_spec_json "$GLOBAL_CSS" "$RX" "$RY" "$TILE_W" "$TILE_H" GLOBAL)"
sleep 1
shot global-0 "$PRIMARY"
if [ -n "$SECONDARY" ]; then
    shot global-1 "$SECONDARY"
fi
idx=0
for name in $(echo "$OUTPUTS" | tr ',' ' '); do
    scale=$(out_scale "$name")
    region=$(phys_rect "$scale" "$RX" "$RY" "$TILE_W" "$TILE_H")
    set -- $region
    exp="$1,$2,$(( $3 - $1 )),$(( $4 - $2 ))"
    res=$(count_in "$OUT/global-$idx.ppm" "$1" "$2" "$3" "$4" "$GLOBAL_RGB")
    cnt=$(count_val "$res")
    bbox=$(bbox_val "$res")
    echo "  $name: count=${cnt:-0} bbox=${bbox:-none} expected=($exp)"
    if [ "${cnt:-0}" -gt 0 ] 2>/dev/null && bbox_matches "${bbox:-}" "$exp" 3; then
        ok "the global tile is drawn at the requested rectangle on $name"
    else
        ng "the global tile is drawn at the requested rectangle on $name (count=${cnt:-0} bbox=${bbox:-none})"
    fi
    idx=$((idx + 1))
done

echo "=== 2) a per-output tile appears on that output only ==="
del_tile "tile:check-global"
sleep 0.5
post_tile_for "$PRIMARY" "tile:check-perout" "$(tile_spec_json "$PEROUT_CSS" "$RX" "$RY" "$TILE_W" "$TILE_H" PEROUT)"
sleep 1
shot perout-0 "$PRIMARY"
if [ -n "$SECONDARY" ]; then
    shot perout-1 "$SECONDARY"
fi
region=$(phys_rect "$PRIMARY_SCALE" "$RX" "$RY" "$TILE_W" "$TILE_H")
set -- $region
exp="$1,$2,$(( $3 - $1 )),$(( $4 - $2 ))"
res=$(count_in "$OUT/perout-0.ppm" "$1" "$2" "$3" "$4" "$PEROUT_RGB")
cnt=$(count_val "$res")
bbox=$(bbox_val "$res")
echo "  $PRIMARY: count=${cnt:-0} bbox=${bbox:-none} expected=($exp)"
if [ "${cnt:-0}" -gt 0 ] 2>/dev/null && bbox_matches "${bbox:-}" "$exp" 3; then
    ok "the per-output tile is drawn on the specified output"
else
    ng "the per-output tile is drawn on the specified output (count=${cnt:-0} bbox=${bbox:-none})"
fi
if [ -n "$SECONDARY" ]; then
    region=$(phys_rect "$(out_scale "$SECONDARY")" "$RX" "$RY" "$TILE_W" "$TILE_H")
    set -- $region
    res=$(count_in "$OUT/perout-1.ppm" "$1" "$2" "$3" "$4" "$PEROUT_RGB")
    cnt=$(count_val "$res")
    if [ "${cnt:-0}" -eq 0 ] 2>/dev/null; then
        ok "the per-output tile does not appear on the other output"
    else
        ng "the per-output tile does not appear on the other output (count=${cnt:-0})"
    fi
else
    skip "the per-output tile does not appear on the other output (only one output is connected)"
fi
del_tile_for "$PRIMARY" "tile:check-perout"

echo "=== 3) the tile is behind the window ==="
# 窓の左邻の帯 (decoration の外側) だけがタイル色になり、窓の本体には
# 出ないことを確かめる。
WIN=$(python3 -c '
import json,sys
outs = json.load(open(sys.argv[1]))
wins = json.load(open(sys.argv[2]))
name = sys.argv[3]
ox = next((int(o.get("x") or 0) for o in outs if o.get("name") == name), 0)
oy = next((int(o.get("y") or 0) for o in outs if o.get("name") == name), 0)
for w in wins:
    if w.get("output") != name or w.get("hidden") or w.get("minimized"):
        continue
    x = int(w.get("x") or 0) - ox
    y = int(w.get("y") or 0) - oy
    ww = int(w.get("w") or 0)
    wh = int(w.get("h") or 0)
    if ww > 40 and wh > 40:
        print(x, y, ww, wh)
        break
' "$OUT/outputs.json" "$OUT/windows.json" "$PRIMARY" 2>/dev/null)
WX=$(echo "$WIN" | awk '{print $1}')
WY=$(echo "$WIN" | awk '{print $2}')
WW=$(echo "$WIN" | awk '{print $3}')
WH=$(echo "$WIN" | awk '{print $4}')
if [ -z "${WX:-}" ]; then
    skip "no window on $PRIMARY (the tile-vs-window check needs one)"
else
    echo "  window (output-local logical px) = ($WX,$WY) ${WW}x${WH}"
    # 窓の左に 72px 広げてタイルを置く (decoration inset 32 + 40px の可視帯)。
    TX=$((WX - 72))
    TW=$((WW + 72))
    post_tile_for "$PRIMARY" "tile:check-window" "$(tile_spec_json "$WINDOW_CSS" "$TX" "$WY" "$TW" "$WH" BACK)"
    sleep 1
    shot behind-0 "$PRIMARY"
    # 可視帯: 窓の左端 - 8px (ring の内側) まで。
    strip_x0=$((TX * PRIMARY_SCALE))
    strip_x1=$(((WX - 8) * PRIMARY_SCALE))
    strip_y0=$((WY * PRIMARY_SCALE))
    strip_y1=$(((WY + 40) * PRIMARY_SCALE))
    if [ "$strip_x0" -lt 0 ]; then strip_x0=0; fi
    res=$(count_in "$OUT/behind-0.ppm" "$strip_x0" "$strip_y0" "$strip_x1" "$strip_y1" "$WINDOW_RGB")
    cnt=$(count_val "$res")
    echo "  visible strip count=${cnt:-0} region=($strip_x0,$strip_y0)-($strip_x1,$strip_y1)"
    if [ "${cnt:-0}" -gt 0 ] 2>/dev/null; then
        ok "the tile is visible next to the window"
    else
        ng "the tile is visible next to the window (count=${cnt:-0})"
    fi
    win_x0=$((WX * PRIMARY_SCALE))
    win_y0=$((WY * PRIMARY_SCALE))
    win_x1=$(((WX + WW) * PRIMARY_SCALE))
    win_y1=$(((WY + WH) * PRIMARY_SCALE))
    res=$(count_in "$OUT/behind-0.ppm" "$win_x0" "$win_y0" "$win_x1" "$win_y1" "$WINDOW_RGB")
    cnt=$(count_val "$res")
    echo "  window region count=${cnt:-0} region=($win_x0,$win_y0)-($win_x1,$win_y1)"
    if [ "${cnt:-0}" -eq 0 ] 2>/dev/null; then
        ok "the tile is hidden behind the window"
    else
        ng "the tile is hidden behind the window (count=${cnt:-0})"
    fi
    del_tile_for "$PRIMARY" "tile:check-window"
fi

echo "=== 4) a DOM change on the tile scene only affects the tile ==="
# overlay に同じセレクタの要素を置いて「document が独立」であることを見る。
post_tile_for "$PRIMARY" "tile:check-dom" "$(tile_spec_json "$GLOBAL_CSS" "$RX" "$RY" "$TILE_W" "$TILE_H" DOM)"
ev 'Nexus.setOverlay("<style>html,body{margin:0;width:100%;height:100%;background:transparent}</style><span id=\"tile-label\" style=\"position:absolute;left:600px;top:300px;color:#ff00ff;font:14px sans-serif\">OVERLAY</span>")' >/dev/null
sleep 1
shot dom-before "$PRIMARY"
ev '(async()=>{globalThis.__tileDom="pending";const ok=await Nexus.dom.request({op:"setText",selector:"#tile-label",text:"TILE-DOM-OK",tile:"tile:check-dom"});globalThis.__tileDom=ok?"applied":"not-applied";return globalThis.__tileDom;})()' >/dev/null
sleep 1
shot dom-after "$PRIMARY"
DOM_RESULT=$(ev 'globalThis.__tileDom' | python3 -c 'import json,sys; print(json.load(sys.stdin).get("result") or "")' 2>/dev/null)
echo "  dom request result=$DOM_RESULT"
if [ "$DOM_RESULT" = "applied" ]; then
    ok "the DOM request targeted the tile scene"
else
    ng "the DOM request targeted the tile scene ($DOM_RESULT)"
fi
region=$(phys_rect "$PRIMARY_SCALE" "$RX" "$RY" "$TILE_W" "$TILE_H")
set -- $region
DIFF=$(python3 "$HERE/ppm-diff.py" "$OUT/dom-before.ppm" "$OUT/dom-after.ppm" "$1" "$2" "$3" "$4" 2>/dev/null | head -1)
echo "  $DIFF"
DIFF_PX=$(echo "$DIFF" | sed -n 's/.*diff_px=\([0-9]*\).*/\1/p')
if [ "${DIFF_PX:-0}" -gt 0 ] 2>/dev/null; then
    ok "the tile scene pixels changed"
else
    ng "the tile scene pixels changed ($DIFF)"
fi
# overlay 側の同名要素は変化しない (document が独立)。
OV_X=$((600 * PRIMARY_SCALE)); OV_Y=$((300 * PRIMARY_SCALE))
DIFF=$(python3 "$HERE/ppm-diff.py" "$OUT/dom-before.ppm" "$OUT/dom-after.ppm" $((OV_X - 20)) $((OV_Y - 20)) $((OV_X + 120)) $((OV_Y + 40)) 2>/dev/null | head -1)
echo "  overlay region: $DIFF"
DIFF_PX=$(echo "$DIFF" | sed -n 's/.*diff_px=\([0-9]*\).*/\1/p')
if [ "${DIFF_PX:-0}" -eq 0 ] 2>/dev/null; then
    ok "the overlay scene is unaffected by the tile DOM change"
else
    ng "the overlay scene is unaffected by the tile DOM change ($DIFF)"
fi

echo "=== 5) a tile without input does not steal the pointer ==="
CLICK_X=$((RX + 20))
CLICK_Y=$((RY + 20))
curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: application/json' \
    --data-binary "{\"type\":\"pointer-motion\",\"x\":$CLICK_X,\"y\":$CLICK_Y}" "$BASE/api/input" >/dev/null
curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: application/json' \
    --data-binary "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"x\":$CLICK_X,\"y\":$CLICK_Y}" "$BASE/api/input" >/dev/null
sleep 1
FOCUSED=$(tile_focused)
echo "  focused tile scenes=${FOCUSED:-0}"
if [ "${FOCUSED:-0}" -eq 0 ] 2>/dev/null; then
    ok "the tile does not take the pointer focus"
else
    ng "the tile does not take the pointer focus (focused=$FOCUSED)"
fi

echo "=== 6) removing the tile destroys its scene ==="
SCENES=$(tile_scenes "tile:check-dom")
echo "  tile scenes before removal=${SCENES:-0}"
del_tile_for "$PRIMARY" "tile:check-dom"
sleep 1
SCENES=$(tile_scenes "tile:check-dom")
API_IDS=$(curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/tiles" \
  | python3 -c 'import json,sys; print(",".join(str(i.get("id")) for i in (json.load(sys.stdin).get("items") or [])))' 2>/dev/null)
echo "  tile scenes after removal=${SCENES:-0} /api/tiles=$API_IDS"
if [ "${SCENES:-0}" -eq 0 ] 2>/dev/null && ! echo "$API_IDS" | grep -q "tile:check-dom"; then
    ok "removing the tile destroys its scenes"
else
    ng "removing the tile destroys its scenes (scenes=$SCENES api=$API_IDS)"
fi

echo "=== 7) the tile is behind the overlay ==="
post_tile_for "$PRIMARY" "tile:check-overlay" "$(tile_spec_json "$GLOBAL_CSS" "$RX" "$RY" "$TILE_W" "$TILE_H" OVER)"
sleep 1
shot overlay-0 "$PRIMARY"
region=$(phys_rect "$PRIMARY_SCALE" "$RX" "$RY" "$TILE_W" "$TILE_H")
set -- $region
res=$(count_in "$OUT/overlay-0.ppm" "$1" "$2" "$3" "$4" "$GLOBAL_RGB")
cnt=$(count_val "$res")
echo "  tile color count under the overlay=${cnt:-0}"
if [ "${cnt:-0}" -gt 0 ] 2>/dev/null; then
    ok "the tile is drawn under a transparent overlay"
else
    ng "the tile is drawn under a transparent overlay (count=${cnt:-0})"
fi
# overlay を全面不透明にして、タイル色が出なくなることを確認する。
ev 'Nexus.setOverlay("<style>html,body{margin:0;width:100%;height:100%;background:#101010}</style><div style=\"position:absolute;inset:0;background:#101010\"></div>")' >/dev/null
sleep 1
shot overlay-solid-0 "$PRIMARY"
res=$(count_in "$OUT/overlay-solid-0.ppm" "$1" "$2" "$3" "$4" "$GLOBAL_RGB")
cnt=$(count_val "$res")
echo "  tile color count under an opaque overlay=${cnt:-0}"
if [ "${cnt:-0}" -eq 0 ] 2>/dev/null; then
    ok "the overlay covers the tile"
else
    ng "the overlay covers the tile (count=${cnt:-0})"
fi
del_tile_for "$PRIMARY" "tile:check-overlay"

# overlay を元へ戻す (検証用 config の clear モード)。
ev 'globalThis.__v && globalThis.__v.mode ? globalThis.__v.mode("clear") : Nexus.setOverlay("<style>html,body{margin:0;width:100%;height:100%;background:transparent}</style>")' >/dev/null
sleep 0.5

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
