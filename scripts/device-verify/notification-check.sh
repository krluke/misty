#!/usr/bin/env bash
# nexus-device-notification-check — 実機で通知 / OSD (E-5) を客観検証する
#
#   bash scripts/device-verify/notification-check.sh
#
# 前提:
#   - compositor が scripts/device-verify/config.js で DRM 起動済み
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - eval が有効 (NEXUS_ALLOW_EVAL=1) — 通知の追加は eval 経由
#
# 判定する項目:
#   1. 通知を追加すると出力の **右下** に現れる (アクセントバーの位置)
#   2. `output` 指定は **その出力だけ** に出る
#   3. 出力未指定の通知は **アクティブ出力** へ固定される
#   4. 出力あたり3件まで表示し、4件目は queue で待つ (3件目しか出ない)
#   5. 前面の通知を消すと queue の通知が昇格する
#   6. TTL切れで通知が state から消える
#   7. 通知は **overlay より前面** に描画される (通知がある位置が赤になる)
#   8. テーマのアクセント色が変わると通知のアクセントバーも変わる
#
# 通知の位置は「出力右下 - margin 16 - 360x64」なので、アクセントバー
# (border 1px + padding 14px) の中心をサンプルする。
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
OUT="${OUT:-/tmp/opencode/notification-check}"
EDP="${NEXUS_EDP_OUTPUT:-nexus-drm-EmbeddedDisplayPort-1}"
HDMI="${NEXUS_HDMI_OUTPUT:-nexus-drm-HDMIA-1}"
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

post() {  # post <path> <json>
    curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
        --data-binary "$2" "$BASE$1" >/dev/null
}

shot() {  # shot <tag> <output>
    sleep 1
    grim -o "$2" -t ppm "$OUT/$1.ppm" 2>/dev/null && echo "  captured $1 ($2)"
}

# 出力サイズ (通知の位置計算に使う)。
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

# 通知のアクセントバーの色・位置を読む。
chip() {  # chip <file> <output-name> → "r,g,b count bbox ..."
    local size w h
    size=$(output_size "$2")
    w="${size%% *}"
    h="${size##* }"
    [ -n "$w" ] || return 1
    python3 "$HERE/notification-chip.py" "$1" "$w" "$h" 2>/dev/null
}

# API から通知の要約を読む。
notif_json() {
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/notifications" 2>/dev/null
}

notif_count() {
    notif_json | python3 -c 'import json,sys; print(int(json.load(sys.stdin).get("count") or 0))' 2>/dev/null || echo 0
}

# 指定出力の通知 scene 数。
notif_scenes() {
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" \
      | python3 -c '
import json,os,sys
name = sys.argv[1]
scenes = json.load(sys.stdin).get("uiScenes") or []
print(sum(1 for s in scenes if s.get("notification") and s.get("output") == name))
' "$1" 2>/dev/null || echo 0
}

# 通知の出力 (追加した時点に固定されたもの)。
notif_output() {  # notif_output <id>
    notif_json | python3 -c '
import json,sys
nid = sys.argv[1]
for i in json.load(sys.stdin).get("items") or []:
    if i.get("id") == nid:
        print(i.get("output") or "")
        break
' "$1" 2>/dev/null
}

near() {  # near <actual "r,g,b"> <target "r,g,b"> [tol]
    python3 -c '
import sys
a = [int(x) for x in sys.argv[1].split(",")]
b = [int(x) for x in sys.argv[2].split(",")]
tol = int(sys.argv[3]) if len(sys.argv) > 3 else 12
sys.exit(0 if all(abs(x - y) <= tol for x, y in zip(a, b)) else 1)
' "$1" "$2" "${3:-12}" 2>/dev/null
}

# 通知の全-clear ヘルパー。
clear_notifications() {
    for id in $(notif_json | python3 -c 'import json,sys; print(" ".join(str(i.get("id")) for i in (json.load(sys.stdin).get("items") or [])))' 2>/dev/null); do
        post /api/notify/dismiss "{\"id\":\"$id\"}"
    done
    sleep 0.5
}

# 既定のアクセント色 (テーマ既定 #5b6cff)。
DEFAULT_ACCENT="91,108,255"

echo "=== baseline (no notification) ==="
clear_notifications
shot base-edp "$EDP"
BASE_EDP=$(chip "$OUT/base-edp.ppm" "$EDP" | sed -n 's/^ACCENT_COUNT=//p')
echo "  eDP accent-colored pixels = ${BASE_EDP:-0}"

echo "=== 1) a notification appears at the bottom-right ==="
ev 'Nexus.notify({id:"e5-1", title:"NEXUS", body:"notification test", output:"'"$EDP"'"})' >/dev/null
shot notif-edp "$EDP"
N_EDP=$(chip "$OUT/notif-edp.ppm" "$EDP")
echo "$N_EDP" | sed -n 's/^  /  /p'
ACCENT=$(echo "$N_EDP" | sed -n 's/^ACCENT_RGB=//p')
COUNT=$(echo "$N_EDP" | sed -n 's/^ACCENT_COUNT=//p')
BBOX=$(echo "$N_EDP" | sed -n 's/^ACCENT_BBOX=//p')
EDGE=$(echo "$N_EDP" | sed -n 's/^BOTTOM_EDGE=//p')
if [ "${COUNT:-0}" -gt 0 ] 2>/dev/null && near "${ACCENT:-0,0,0}" "$DEFAULT_ACCENT" 24; then
    ok "the notification is drawn with the themed accent color"
else
    ng "the notification is drawn with the themed accent color (count=${COUNT:-0} rgb=${ACCENT:-none})"
fi
# bbox の左端が「出力幅 - 16 - 360」の前後なら右下。
if [ -n "$BBOX" ]; then
    BBOX_X=$(echo "$BBOX" | cut -d, -f1)
    BBOX_Y=$(echo "$BBOX" | cut -d, -f2)
    SIZE=$(output_size "$EDP")
    OUT_W="${SIZE%% *}"
    OUT_H="${SIZE##* }"
    EXPECT_X=$((OUT_W - 16 - 360 + 14))
    EXPECT_Y=$((OUT_H - 16 - 64 + 18))
    if [ "$BBOX_X" -ge $((EXPECT_X - 4)) ] && [ "$BBOX_X" -le $((EXPECT_X + 4)) ] && \
       [ "$BBOX_Y" -ge $((EXPECT_Y - 4)) ] && [ "$BBOX_Y" -le $((EXPECT_Y + 4)) ]; then
        ok "the notification is at the bottom-right of the output (bbox=$BBOX)"
    else
        ng "the notification is at the bottom-right of the output (bbox=$BBOX, expected ~$EXPECT_X,$EXPECT_Y)"
    fi
else
    ng "the notification is at the bottom-right of the output (no accent pixels found)"
fi

echo "=== 2) output targeting: only the specified output shows it ==="
ev 'Nexus.notify({id:"e5-2", title:"HDMI ONLY", output:"'"$HDMI"'"})' >/dev/null
shot notif-hdmi "$HDMI"
shot notif2-edp "$EDP"
HDMI_ACCENT=$(chip "$OUT/notif-hdmi.ppm" "$HDMI" | sed -n 's/^ACCENT_COUNT=//p')
EDP_ACCENT=$(chip "$OUT/notif2-edp.ppm" "$EDP" | sed -n 's/^ACCENT_COUNT=//p')
if [ "${HDMI_ACCENT:-0}" -gt 0 ] 2>/dev/null; then
    ok "the notification appears on the specified output"
else
    ng "the notification appears on the specified output (accent pixels=${HDMI_ACCENT:-0})"
fi
# eDP には1件しかない (e5-1 のみ) ので、差分を engaged 看不到。
# 通知 scene 数で出力ごとの分離を判定する。
EDP_SCENES=$(notif_scenes "$EDP")
HDMI_SCENES=$(notif_scenes "$HDMI")
if [ "${EDP_SCENES:-0}" = "1" ] && [ "${HDMI_SCENES:-0}" = "1" ]; then
    ok "notifications are isolated per output (edp=$EDP_SCENES hdmi=$HDMI_SCENES)"
else
    ng "notifications are isolated per output (edp=$EDP_SCENES hdmi=$HDMI_SCENES)"
fi

echo "=== 3) an unspecified output is pinned to the active output ==="
clear_notifications
ACTIVE=$(curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/outputs" \
  | python3 -c 'import json,sys; print(next((o.get("name") for o in json.load(sys.stdin) if o.get("active")), ""))' 2>/dev/null)
ev 'Nexus.notify({id:"e5-auto", title:"AUTO"})' >/dev/null
sleep 0.5
PINNED=$(notif_output "e5-auto")
if [ -n "$ACTIVE" ] && [ "$PINNED" = "$ACTIVE" ]; then
    ok "a notification without an output is pinned to the active output ($ACTIVE)"
else
    ng "a notification without an output is pinned to the active output (active=$ACTIVE pinned=$PINNED)"
fi

echo "=== 4) at most three notifications per output ==="
clear_notifications
for i in 1 2 3 4; do
    ev 'Nexus.notify({id:"e5-q'"$i"'", title:"Q'"$i"'", output:"'"$EDP"'"})' >/dev/null
done
sleep 0.5
COUNT=$(notif_count)
EDP_SCENES=$(notif_scenes "$EDP")
if [ "${COUNT:-0}" = "4" ] && [ "${EDP_SCENES:-0}" = "3" ]; then
    ok "the fourth notification waits in the queue (state=$COUNT scenes=$EDP_SCENES)"
else
    ng "the fourth notification waits in the queue (state=$COUNT scenes=$EDP_SCENES)"
fi

echo "=== 5) dismissing a visible notification promotes the queued one ==="
ev 'Nexus.dismissNotification("e5-q1")' >/dev/null
sleep 0.5
COUNT=$(notif_count)
EDP_SCENES=$(notif_scenes "$EDP")
PROMOTED=$(curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" \
  | python3 -c '
import json,sys
scenes = json.load(sys.stdin).get("uiScenes") or []
print(",".join(sorted(str(s.get("notification")) for s in scenes if s.get("notification"))))
' 2>/dev/null)
if [ "${COUNT:-0}" = "3" ] && [ "${EDP_SCENES:-0}" = "3" ] && \
   echo "$PROMOTED" | grep -q "e5-q4"; then
    ok "the queued notification is promoted after a dismiss (scenes=$PROMOTED)"
else
    ng "the queued notification is promoted after a dismiss (state=$COUNT scenes=$EDP_SCENES promoted=$PROMOTED)"
fi

echo "=== 6) a ttl expires ==="
clear_notifications
ev 'Nexus.notify({id:"e5-ttl", title:"TTL", ttlMs:1500})' >/dev/null
sleep 0.5
BEFORE=$(notif_count)
sleep 2.5
AFTER=$(notif_count)
if [ "${BEFORE:-0}" = "1" ] && [ "${AFTER:-0}" = "0" ]; then
    ok "the notification disappears when its ttl expires"
else
    ng "the notification disappears when its ttl expires (before=$BEFORE after=$AFTER)"
fi

echo "=== 7) the notification is in front of the overlay ==="
clear_notifications
# overlay を全面赤にして、通知の位置が赤 (=overlay) ではなく通知の色になる
# ことで「通知が前面」であることを確認する。
ev 'Nexus.setOverlay("<style>html,body{margin:0;background:#ff0000}</style><div style=\"position:absolute;left:0;top:0;width:100%;height:100%;background:#ff0000\"></div>")' >/dev/null
sleep 0.5
ev 'Nexus.notify({id:"e5-front", title:"FRONT", output:"'"$EDP"'"})' >/dev/null
shot front-edp "$EDP"
FRONT=$(chip "$OUT/front-edp.ppm" "$EDP")
FRONT_ACCENT=$(echo "$FRONT" | sed -n 's/^ACCENT_RGB=//p')
FRONT_COUNT=$(echo "$FRONT" | sed -n 's/^ACCENT_COUNT=//p')
# 通知の外の領域 (画面中央) が赤 (=overlay) なら overlay は描画されている。
OUTSIDE=$(python3 -c '
import sys
sys.path.insert(0, sys.argv[1])
from ppm import pixel, read_ppm
w, h, px = read_ppm(sys.argv[2])
c = pixel(w, px, w // 2, h // 2)
print(f"{c[0]},{c[1]},{c[2]}")
' "$HERE" "$OUT/front-edp.ppm" 2>/dev/null)
echo "  accent=$FRONT_ACCENT count=$FRONT_COUNT outside=$OUTSIDE"
if [ "${FRONT_COUNT:-0}" -gt 0 ] 2>/dev/null && near "${OUTSIDE:-0,0,0}" "255,0,0" 12; then
    ok "the notification is drawn in front of the overlay"
else
    ng "the notification is drawn in front of the overlay (count=$FRONT_COUNT outside=$OUTSIDE)"
fi
# overlay を透明へ戻す。
ev 'Nexus.setOverlay("<style>html,body{margin:0;background:transparent}</style>")' >/dev/null

echo "=== 8) the notification follows the theme ==="
clear_notifications
ev 'Nexus.notify({id:"e5-theme", title:"THEME", output:"'"$EDP"'"})' >/dev/null
shot theme-before "$EDP"
THEME_BEFORE=$(chip "$OUT/theme-before.ppm" "$EDP" | sed -n 's/^ACCENT_RGB=//p')
post /api/theme '{"accent":"#ff8a3d"}'
sleep 1
shot theme-after "$EDP"
THEME_AFTER=$(chip "$OUT/theme-after.ppm" "$EDP" | sed -n 's/^ACCENT_RGB=//p')
echo "  accent before=$THEME_BEFORE after=$THEME_AFTER"
if near "${THEME_BEFORE:-0,0,0}" "$DEFAULT_ACCENT" 24 && \
   near "${THEME_AFTER:-0,0,0}" "255,138,61" 24; then
    ok "the notification accent follows the theme"
else
    ng "the notification accent follows the theme (before=$THEME_BEFORE after=$THEME_AFTER)"
fi
# テーマを既定へ戻す。
post /api/theme '{"accent":"#5b6cff"}'

clear_notifications
if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
