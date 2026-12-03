#!/usr/bin/env bash
# nexus-device-notification-zone-check — 実機で通知ゾーン表示を客観検証する
#
#   bash scripts/device-verify/notification-zone-check.sh
#
# 前提:
#   - compositor が scripts/device-verify/config.js で DRM 起動済み
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - `grim` と `python3` が使える
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. 通知ゾーンの矩形が API で公開される (出力ごと)
#   2. 通知が無い出力でも **控えめな枠** が常設する (右下 360x64)
#   3. 枠は 1px の **角丸の輪郭** であって塗りつぶしではない
#   4. 枠の色はテーマの **アクセント色** (既定 #5b6cff) に一致する
#   5. `Nexus.configure({notifications:{zoneHint:false}})` で枠が消える
#   6. `true` に戻すと枠が戻る
#
# 判定は「枠を消したフレーム」と「枠を出したフレーム」の **実ピクセル差分**
# で行う (背景色には依存しない)。
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
OUT="${OUT:-/tmp/opencode/notification-zone-check}"
EDP="${NEXUS_EDP_OUTPUT:-nexus-drm-EmbeddedDisplayPort-1}"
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

post() {  # post <path> <json>
    curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
        --data-binary "$2" "$BASE$1" >/dev/null
}

shot() {  # shot <tag> <output>
    sleep 1
    grim -o "$2" -t ppm "$OUT/$1.ppm" 2>/dev/null && echo "  captured $1 ($2)"
}

# 出力サイズ (物理px)。
output_size() {  # output_size <name> → "w h"
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/outputs" \
      | python3 -c '
import json,sys
name = sys.argv[1]
for o in json.load(sys.stdin):
    if o.get("name") == name:
        scale = float(o.get("scale") or 1.0)
        print(int(round(o["w"] * scale)), int(round(o["h"] * scale)))
        break
' "$1" 2>/dev/null
}

zone_json() {
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/notification-zone" 2>/dev/null
}

zone_hint() {  # zone_hint → true/false
    zone_json | python3 -c 'import json,sys; print(json.load(sys.stdin).get("hint"))' 2>/dev/null
}

# 通知を全部消す (枠だけを見たいので)。
clear_notifications() {
    for id in $(curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/notifications" 2>/dev/null \
        | python3 -c 'import json,sys; print(" ".join(str(i.get("id")) for i in (json.load(sys.stdin).get("items") or [])))' 2>/dev/null); do
        post /api/notify/dismiss "{\"id\":\"$id\"}"
    done
    sleep 0.5
}

SIZE=$(output_size "$EDP")
OUT_W="${SIZE%% *}"
OUT_H="${SIZE##* }"
if [ -z "$OUT_W" ] || [ -z "$OUT_H" ]; then
    ng "the compositor exposes its outputs"
    echo "SOME FAILED"
    exit 1
fi
echo "=== notification zone (output=$EDP ${OUT_W}x${OUT_H}) ==="

echo "--- 1) the zone rectangle is published ---"
ZONE=$(zone_json)
echo "  $ZONE"
if printf '%s' "$ZONE" | python3 -c '
import json,sys
z = json.load(sys.stdin)
if z.get("width") != 360 or z.get("height") != 64 or z.get("margin") != 16:
    sys.exit(1)
outs = z.get("outputs") or []
if not outs:
    sys.exit(1)
name = sys.argv[1]
for o in outs:
    if o.get("output") != name:
        continue
    sys.exit(0 if (o.get("w"), o.get("h")) == (360, 64) else 1)
sys.exit(1)
' "$EDP" 2>/dev/null; then
    ok "the notification zone is published per output"
else
    ng "the notification zone is published per output ($ZONE)"
fi

echo "--- 2) the hint frame is always present (no notification) ---"
clear_notifications
post /api/configure '{"notifications":{"zoneHint":false}}'
for _ in $(seq 1 40); do
    [ "$(zone_hint)" = "False" ] && break
    sleep 0.1
done
shot zone-off "$EDP"
post /api/configure '{"notifications":{"zoneHint":true}}'
for _ in $(seq 1 40); do
    [ "$(zone_hint)" = "True" ] && break
    sleep 0.1
done
shot zone-on "$EDP"

ZONE_FRAME=$(python3 "$HERE/zone-frame.py" "$OUT/zone-off.ppm" "$OUT/zone-on.ppm" \
    "$OUT_W" "$OUT_H" 2>/dev/null)
echo "$ZONE_FRAME" | sed -n 's/^/  /p'

DIFF_COUNT=$(echo "$ZONE_FRAME" | sed -n 's/^DIFF_COUNT=//p')
INTERIOR=$(echo "$ZONE_FRAME" | sed -n 's/^INTERIOR_DIFF=//p')
OUTSIDE=$(echo "$ZONE_FRAME" | sed -n 's/^OUTSIDE_DIFF=//p')
SCREEN=$(echo "$ZONE_FRAME" | sed -n 's/^SCREEN_DIFF=//p')
TOP=$(echo "$ZONE_FRAME" | sed -n 's/^TOP_DIFF=//p')
BOTTOM=$(echo "$ZONE_FRAME" | sed -n 's/^BOTTOM_DIFF=//p')
LEFT=$(echo "$ZONE_FRAME" | sed -n 's/^LEFT_DIFF=//p')
RIGHT=$(echo "$ZONE_FRAME" | sed -n 's/^RIGHT_DIFF=//p')
REC_OK=$(echo "$ZONE_FRAME" | sed -n 's/^RECOVERED_OK=//p')
BBOX=$(echo "$ZONE_FRAME" | sed -n 's/^DIFF_BBOX=//p')
ZRECT=$(echo "$ZONE_FRAME" | sed -n 's/^ZONE_RECT=//p')

if [ "${DIFF_COUNT:-0}" -gt 100 ] 2>/dev/null && [ "${DIFF_COUNT:-99999}" -lt 4000 ] 2>/dev/null; then
    ok "the notification zone frame is drawn even without a notification (pixels=$DIFF_COUNT)"
else
    ng "the notification zone frame is drawn even without a notification (pixels=${DIFF_COUNT:-0})"
fi

echo "--- 3) the frame is a thin outline at the expected rectangle ---"
# 実測 (2026-12-03, 2画面 DRM / eDP 1920x1080): 差分 868px、輪郭の長さ
# (2*(360+64) = 848) 程度。塗りつぶしなら矩形面積 23040px になる。
# 内側 (3px inset) の差分は角の anti-aliasing 4px だけ。
# 差分は通知ゾーン近傍だけを見る (窓の repaint などの無関係な差分で
# 判定がぶれないように)。
if [ "${INTERIOR:-999}" -le 40 ] 2>/dev/null && [ "${OUTSIDE:-999}" = "0" ] && \
   [ "${DIFF_COUNT:-99999}" -lt 4000 ] 2>/dev/null && \
   [ "${TOP:-0}" -gt 300 ] 2>/dev/null && [ "${BOTTOM:-0}" -gt 300 ] 2>/dev/null && \
   [ "${LEFT:-0}" -gt 30 ] 2>/dev/null && [ "${RIGHT:-0}" -gt 30 ] 2>/dev/null; then
    ok "the frame is a thin outline (top=$TOP bottom=$BOTTOM left=$LEFT right=$RIGHT interior=$INTERIOR outside=$OUTSIDE total=$DIFF_COUNT)"
else
    ng "the frame is a thin outline (top=$TOP bottom=$BOTTOM left=$LEFT right=$RIGHT interior=$INTERIOR outside=$OUTSIDE total=$DIFF_COUNT)"
fi
# 差分の bbox が通知ゾーン矩形と一致するか (枠は矩形の最外周をなぞる)。
# 近傍之外的差分 (窓の repaint 等) は集計に含めない。
if [ -n "$BBOX" ] && [ -n "$ZRECT" ]; then
    if [ "$BBOX" = "$ZRECT" ]; then
        ok "the frame sits exactly on the published zone rectangle ($BBOX)"
    else
        ng "the frame sits exactly on the published zone rectangle (bbox=$BBOX zone=$ZRECT)"
    fi
else
    ng "the frame sits exactly on the published zone rectangle (no bbox)"
fi

echo "--- 4) the frame color follows the theme accent ---"
if [ "${REC_OK:-0}" = "1" ]; then
    ok "the frame color is the theme accent (#5b6cff)"
else
    ng "the frame color is the theme accent (recovered=$(echo "$ZONE_FRAME" | sed -n 's/^RECOVERED_RGB=//p'))"
fi

echo "--- 5) the hint can be turned off and on again ---"
post /api/configure '{"notifications":{"zoneHint":false}}'
for _ in $(seq 1 40); do
    [ "$(zone_hint)" = "False" ] && break
    sleep 0.1
done
shot zone-off2 "$EDP"
post /api/configure '{"notifications":{"zoneHint":true}}'
for _ in $(seq 1 40); do
    [ "$(zone_hint)" = "True" ] && break
    sleep 0.1
done
shot zone-on2 "$EDP"
OFF2=$(python3 "$HERE/zone-frame.py" "$OUT/zone-off2.ppm" "$OUT/zone-on2.ppm" \
    "$OUT_W" "$OUT_H" 2>/dev/null | sed -n 's/^DIFF_COUNT=//p')
if [ "${OFF2:-0}" -gt 100 ] 2>/dev/null && [ "${OFF2:-99999}" -lt 4000 ] 2>/dev/null; then
    ok "the hint frame comes back after being turned off (pixels=$OFF2)"
else
    ng "the hint frame comes back after being turned off (pixels=${OFF2:-0})"
fi

# 恒久的な状態変更を残さない (通知 zone は既定=表示に戻す)。
post /api/configure '{"notifications":{"zoneHint":true}}'
clear_notifications

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
