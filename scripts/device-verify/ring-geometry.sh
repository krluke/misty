#!/usr/bin/env bash
# misty-device-ring-geometry — 装飾 ring の幾何 (隙間・重なり) を客観計測する
#
#   bash scripts/device-verify/ring-geometry.sh [出力dir]
#
# 判定:
#   - ring の内端が窓の縁に接している (隙間 0)
#   - 2窓の ring 外端どうしに背景帯がある (重なりなし)
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
OUT="${1:-/tmp/opencode/ring-geo}"
EDP="${MISTY_EDP_OUTPUT:-misty-drm-EmbeddedDisplayPort-1}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}"

mkdir -p "$OUT"
curl -sf --max-time 5 -H "X-Misty-Token: $TOKEN" "$BASE/api/windows" \
    >"$OUT/windows.json" || true
grim -o "$EDP" -t ppm "$OUT/frame.ppm" 2>/dev/null && echo "captured frame.ppm"
python3 "$HERE/ring-geometry.py" "$OUT/frame.ppm" "$OUT/windows.json"
