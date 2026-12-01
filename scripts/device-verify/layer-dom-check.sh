#!/usr/bin/env bash
# nexus-device-layer-dom-check — layer scene (global bar) への DOM 反映を両出力で客観検証する
#
#   bash scripts/device-verify/layer-dom-check.sh
#
# 手順:
#   1) #deco-state に distinctive な文字列を global layer へ設定する
#   2) eDP / HDMI を capture し、BAR 右端の #deco-state 色ピクセルを数える
#   3) 出力指定版 (eDP only) でも同じ計測を行う
#
# 期待:
#   - global layer なら両出力で同じ bbox / ピクセル数になる
#   - output 指定なら対象出力だけが変化し、他出力は不変
#   - 復元後は元通り
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
OUT="${OUT:-/tmp/opencode/layer-dom}"
EDP="${NEXUS_EDP_OUTPUT:-nexus-drm-EmbeddedDisplayPort-1}"
HDMI="${NEXUS_HDMI_OUTPUT:-nexus-drm-HDMIA-1}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}"

rm -rf "$OUT"
mkdir -p "$OUT"

ev() {
    python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' "$1" \
      | curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
            --data-binary @- "$BASE/api/eval"
}

shot() {  # shot <tag> <output>
    sleep 1
    grim -o "$2" -t ppm "$OUT/$1.ppm" 2>/dev/null && echo "  captured $1 ($2)"
}

echo "=== global layer: setText on both outputs ==="
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#deco-state",text:"LAYER-DOM-OK",layer:"bar"}))()' >/dev/null
shot global-edp "$EDP"
shot global-hdmi "$HDMI"
python3 "$HERE/bar-state.py" "$OUT/global-edp.ppm"
python3 "$HERE/bar-state.py" "$OUT/global-hdmi.ppm"

echo "=== output-specific layer: eDP only ==="
ev "(async()=>await Nexus.dom.request({op:\"setText\",selector:\"#deco-state\",text:\"EDP-ONLY\",layer:\"bar\",output:\"$EDP\"}))()" >/dev/null
shot edp-only-edp "$EDP"
shot edp-only-hdmi "$HDMI"
python3 "$HERE/bar-state.py" "$OUT/edp-only-edp.ppm"
python3 "$HERE/bar-state.py" "$OUT/edp-only-hdmi.ppm"

echo "=== restore ==="
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#deco-state",text:"deco clicks: 0",layer:"bar"}))()' >/dev/null
shot restored-edp "$EDP"
shot restored-hdmi "$HDMI"
python3 "$HERE/bar-state.py" "$OUT/restored-edp.ppm"
python3 "$HERE/bar-state.py" "$OUT/restored-hdmi.ppm"
