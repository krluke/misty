#!/usr/bin/env bash
# nexus-device-flicker-check — 部分damageフレームでの背景色パッチ (点滅) を客観計測する
#
#   bash scripts/device-verify/flicker-check.sh [出力dir] [フレーム数]
#
# 前提:
#   - compositor が DRM backend で起動済み (bridge token 有効)
#   - `appId=nexus-busy` の client が乗っている (時刻表示で連続更新する)
#
# 判定:
#   - clear ピクセルが 0 なら点滅なし (修正後の期待値)
#   - clear ピクセルが出れば、damage 座標の dest-relative 変換が壊れている
#
# 注意:
#   `grim` 等の screencopy は compositor に「全画面damageで描画せよ」と
#   強制するため、スクリーンショットだけで pre-fix/post-fix の点滅差分は
#   原理的に出ない。実机的には部分damageフレーム中の目視が正であり、
#   このスクリプトは「背景色が透けていない」ことの補助になる。
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
OUT="${1:-/tmp/opencode/flicker-run}"
N="${2:-24}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}"

rm -rf "$OUT"
mkdir -p "$OUT"

# busy client (appId=nexus-busy) の窓矩形と出力名を取得
curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" \
    >"$OUT/windows.json" || true
python3 - "$OUT/windows.json" >"$OUT/region.txt" <<'PY'
import json
import sys

try:
    with open(sys.argv[1], encoding="utf-8") as fh:
        wins = json.load(fh)
except Exception:
    wins = []
target = next((w for w in wins if w.get("appId") == "nexus-busy"), None)
if target is None:
    print("0 0 100 100 nexus-drm-EmbeddedDisplayPort-1")
else:
    x, y = target.get("x", 0), target.get("y", 0)
    out = target.get("output") or "nexus-drm-EmbeddedDisplayPort-1"
    print(x, y, x + target.get("w", 0), y + target.get("h", 0), out)
PY
read -r RX0 RY0 RX1 RY1 ROUT <"$OUT/region.txt"
echo "region=($RX0,$RY0)-($RX1,$RY1) output=$ROUT"

for i in $(seq 1 "$N"); do
    grim -o "$ROUT" -t ppm "$OUT/frame-$i.ppm" 2>>"$OUT/grim.log" \
        || echo "grim failed $i" >>"$OUT/grim.log"
    sleep 0.2
done
echo "captured: $(ls "$OUT"/frame-*.ppm 2>/dev/null | wc -l) frames"

# 背景色パッチ検出
python3 "$HERE/clear-patch.py" "$OUT" "$RX0" "$RY0" "$RX1" "$RY1" | tee "$OUT/analysis.txt"

# フレーム間差分 (busy timestamp 領域が更新されている = partial damage が起きている)
python3 "$HERE/ppm-seq-diff.py" "$OUT" "$RX0" "$RY0" "$RX1" "$RY1" | tee -a "$OUT/analysis.txt"
