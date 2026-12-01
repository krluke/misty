#!/usr/bin/env bash
# nexus-device-deco-dom-check — 装飾 scene (window) への DOM 反映を客観検証する
#
#   bash scripts/device-verify/deco-dom-check.sh
#
# #tag は装飾 viewport (窓 + inset*2) 内の left:16 top:6 に置かれる。
# テキストを差し替えるとその領域のピクセルが変わる = 反映された。
# 同時に別の窓の装飾を差し替えても他窓は不変であること (document が
# scene ごとに独立であること) も確認する。
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
OUT="${OUT:-/tmp/opencode/deco-dom}"
EDP="${NEXUS_EDP_OUTPUT:-nexus-drm-EmbeddedDisplayPort-1}"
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

# 窓1 / 窓2 の位置 (state.windows は id を保持しないので /api/windows を使う)
curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" \
    >"$OUT/windows.json" || true
read -r W1X W1Y W2X W2Y <<<"$(python3 - "$OUT/windows.json" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as fh:
    wins = json.load(fh)


def pos(win_id):
    w = next((w for w in wins if w.get("id") == win_id), None)
    return (w or {}).get("x", 0), (w or {}).get("y", 0)


x1, y1 = pos(1)
x2, y2 = pos(2)
print(x1, y1, x2, y2)
PY
)"

# 装飾 viewport = 窓 + inset*2。#tag は viewport 内の left:16 top:6。
INSET="${NEXUS_DECO_INSET:-32}"
# 各窓の tag 領域は「その窓自身の位置」から導く (他窓の位置から相対計算
# すると、窓の並び替えや Spur な配置で別の窓の領域を誤って測る)。
T1X0=$((W1X - INSET + 16))
T1Y0=$((W1Y - INSET + 6))
T2X0=$((W2X - INSET + 16))
T2Y0=$((W2Y - INSET + 6))
echo "window1=($W1X,$W1Y) tag region=($T1X0,$T1Y0)-($((T1X0 + 120)),$((T1Y0 + 20)))"
echo "window2=($W2X,$W2Y) tag region=($T2X0,$T2Y0)-($((T2X0 + 120)),$((T2Y0 + 20)))"

# ring の focus 色には遷移アニメーションがあるため、基準キャプチャは
# 「2枚連続が一致するまで」撮る。不安定なまま測ると、色の遷移を
# DOM 反映の差分と誤判定する (実測で発生)。
shot_stable() {  # shot_stable <tag>
    local tag="$1" prev="" cur
    for _ in $(seq 1 10); do
        sleep 1
        cur="$OUT/$tag.ppm"
        grim -o "$EDP" -t ppm "$cur" 2>/dev/null || return 1
        if [ -n "$prev" ] && cmp -s "$prev" "$cur"; then
            echo "  captured $tag (stable)"
            return 0
        fi
        prev="$cur"
    done
    echo "  captured $tag (NOT stable)"
    return 0
}

echo "=== before ==="
shot_stable before
echo "=== set decoration DOM (window 2) ==="
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#tag",text:"DOM-OK",decoration:2}))()' >/dev/null
shot_stable after
echo "=== set decoration DOM (window 1) ==="
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#tag",text:"DOM-OK-1",decoration:1}))()' >/dev/null
shot_stable after-w1
echo "=== restore ==="
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#tag",text:"kitty",decoration:2}))()' >/dev/null
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#tag",text:"foot",decoration:1}))()' >/dev/null
shot_stable restored

echo "=== tag region diffs ==="
echo "--- window2 tag (window2 のみ差し替え) ---"
python3 "$HERE/ppm-diff.py" "$OUT/before.ppm" "$OUT/after.ppm" \
    "$T2X0" "$T2Y0" "$((T2X0 + 120))" "$((T2Y0 + 20))"
echo "--- window1 tag (window2 差し替えでも不変であること) ---"
python3 "$HERE/ppm-diff.py" "$OUT/before.ppm" "$OUT/after.ppm" \
    "$T1X0" "$T1Y0" "$((T1X0 + 120))" "$((T1Y0 + 20))"
echo "--- window1 tag (window1 差し替えで変化すること) ---"
python3 "$HERE/ppm-diff.py" "$OUT/after.ppm" "$OUT/after-w1.ppm" \
    "$T1X0" "$T1Y0" "$((T1X0 + 120))" "$((T1Y0 + 20))"
echo "--- window2 tag (window1 差し替えでも不変であること) ---"
python3 "$HERE/ppm-diff.py" "$OUT/after.ppm" "$OUT/after-w1.ppm" \
    "$T2X0" "$T2Y0" "$((T2X0 + 120))" "$((T2Y0 + 20))"
echo "--- restored vs before (window2 tag) ---"
python3 "$HERE/ppm-diff.py" "$OUT/before.ppm" "$OUT/restored.ppm" \
    "$T2X0" "$T2Y0" "$((T2X0 + 120))" "$((T2Y0 + 20))"
