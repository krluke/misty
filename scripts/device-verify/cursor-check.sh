#!/usr/bin/env bash
# misty-device-cursor-check — 実機でカーソルの画面外防止を客観検証する
#
#   bash scripts/device-verify/cursor-check.sh
#
# 前提:
#   - compositor が scripts/device-verify/config.js で DRM 起動済み
#   - bridge token が有効 (MISTY_TOKEN / MISTY_BASE で上書きできる)
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. 出力矩形の内側ならポインタはそのまま
#   2. 上端の外側へ出ると上端 (y=0) で止まる
#   3. 下端の外側へ出ると下端 (y=h-1) で止まる
#   4. 左端の外側へ出ると左端 (x=0) で止まる
#   5. 右端の外側へ出ると右端 (x=w-1) で止まる
#   6. 隣接する出力の **境界** は横断できる (引っかからない)
#   7. 出力2枚目の中は自由に移動できる
#
# 観測は `GET /api/state` の `pointer` (`{x,y}` = global logical px)。
# 移動は合成入力 (`POST /api/input` の pointer-motion) で行う。
# 期待値は `src/outputs.rs` の `confine_to_layout()` と同じ算法で
# Python側で計算する (出力矩形 union + 最も近い縁への丸め)。
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}

# 出力一覧 (global logical px)。
outputs_json() {
    curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null
}

# ポインタ位置 (global logical px)。
pointer_json() {
    curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/state" 2>/dev/null
}

# 合成入力でポインタを移動する。
move() {  # move <x> <y>
    curl -sf --max-time 5 -X POST -H "X-Misty-Token: $TOKEN" \
        -H 'Content-Type: application/json' \
        -d "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2}" \
        "$BASE/api/input" >/dev/null 2>&1
}

# ポインタが指定位置で止まったか (スナップショット更新は最大250ms間隔)。
pointer_at() {  # pointer_at <x> <y> → 0 when settled
    local want_x="$1" want_y="$2" i
    for i in $(seq 1 40); do
        if pointer_json | python3 -c '
import json,sys
try:
    d = json.load(sys.stdin).get("pointer") or {}
    ok = (abs(float(d.get("x", -1)) - float(sys.argv[1])) < 0.5
          and abs(float(d.get("y", -1)) - float(sys.argv[2])) < 0.5)
except Exception:
    ok = False
print("ok" if ok else "no")
' "$want_x" "$want_y" 2>/dev/null | grep -q '^ok$'; then
            return 0
        fi
        sleep 0.05
    done
    return 1
}

# 判定ケースを組み立てる (期待値は Rust 側と同じ算法で計算する)。
# cases には "name|x|y|expect_x|expect_y" を1行ずつ入れる。
cases() {
    outputs_json | python3 -c '
import json,sys
try:
    outs = json.load(sys.stdin)
except Exception:
    sys.exit(1)
rects = [(float(o["x"]), float(o["y"]), float(o["w"]), float(o["h"])) for o in outs]
if not rects:
    sys.exit(1)

def confine(px, py):
    # src/outputs.rs の confine_to_layout と同じ。
    if any(rx <= px <= rx + rw and ry <= py <= ry + rh for rx, ry, rw, rh in rects):
        return (px, py)
    best = None
    for rx, ry, rw, rh in rects:
        max_x = max(rx + rw - 1.0, rx)
        max_y = max(ry + rh - 1.0, ry)
        x = min(max(px, rx), max_x)
        y = min(max(py, ry), max_y)
        d = (x - px) ** 2 + (y - py) ** 2
        if best is None or d < best[0]:
            best = (d, (x, y))
    return best[1]

# 出力の集合 (隣接しているものを左→右に並べる)。
left = min(rects, key=lambda r: r[0])
right = max(rects, key=lambda r: r[0] + r[2])
top = min(rects, key=lambda r: r[1])
bottom = max(rects, key=lambda r: r[1] + r[3])

cases = []
def add(name, px, py):
    ex, ey = confine(px, py)
    cases.append((name, px, py, ex, ey))

# 1. 出力内 (そのまま)
add("inside an output", left[0] + left[2] / 2, left[1] + left[3] / 2)
# 2. 上端の外側
add("above the top edge", left[0] + left[2] / 2, top[1] - 100)
# 3. 下端の外側
add("below the bottom edge", left[0] + left[2] / 2, bottom[1] + bottom[3] + 100)
# 4. 左端の外側
add("left of the left edge", left[0] - 100, left[1] + left[3] / 2)
# 5. 右端の外側
add("right of the right edge", right[0] + right[2] + 100, right[1] + right[3] / 2)
# 6. 隣接出力の境界 (右端出力の左端 = 左側出力の右端)
if right is not left:
    bx = right[0]
    add("across the border between two outputs", bx, right[1] + right[3] / 2)
# 7. 2枚目の中
if right is not left:
    add("inside the second output", right[0] + right[2] / 2, right[1] + right[3] / 2)

for name, px, py, ex, ey in cases:
    print(f"{name}|{px:g}|{py:g}|{ex:g}|{ey:g}")
' 2>/dev/null
}

echo "=== cursor confinement ==="
OUTS=$(outputs_json)
if [ -z "$OUTS" ]; then
    ng "the compositor exposes its outputs"
    echo "SOME FAILED"
    exit 1
fi
N_OUT=$(printf '%s' "$OUTS" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null || echo 0)
echo "  outputs=$N_OUT"

CASES=$(cases)
if [ -z "$CASES" ]; then
    ng "the expected pointer positions could be computed"
    echo "SOME FAILED"
    exit 1
fi

while IFS='|' read -r name sx sy ex ey; do
    [ -n "$name" ] || continue
    move "$sx" "$sy"
    if pointer_at "$ex" "$ey"; then
        ok "$name (asked $sx,$sy -> $ex,$ey)"
    else
        GOT=$(pointer_json | python3 -c '
import json,sys
try:
    d = json.load(sys.stdin).get("pointer") or {}
    x = float(d.get("x", -1))
    y = float(d.get("y", -1))
    print("%g,%g" % (x, y))
except Exception:
    print("none")
' 2>/dev/null)
        ng "$name (asked $sx,$sy expected $ex,$ey got ${GOT:-none})"
    fi
done <<EOF
$CASES
EOF

# カーソルを最初の出力の左上へ戻す (恒久的な状態変更を残さない)。
FIRST=$(printf '%s' "$OUTS" | python3 -c '
import json,sys
outs = json.load(sys.stdin)
o = min(outs, key=lambda o: (o["x"], o["y"]))
print("%d %d" % (o["x"] + 1, o["y"] + 1))
' 2>/dev/null)
if [ -n "$FIRST" ]; then
    move ${FIRST}
fi

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
