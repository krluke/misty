#!/usr/bin/env bash
# misty-device-theme-check — 実機でテーマ (E-3 / CSS custom property) を客観検証する
#
#   bash scripts/device-verify/theme-check.sh
#
# 前提:
#   - compositor が scripts/device-verify/config.js で DRM 起動済み
#     (BAR 左端の `#theme-chip` が `var(--misty-accent)` を使う)
#   - bridge token が有効 (MISTY_TOKEN / MISTY_BASE で上書きできる)
#
# 判定する項目:
#   1. global テーマの変更 → 両出力の chip が新しいアクセント色になる
#   2. per-output テーマの変更 → 対象出力の chip だけが変わる
#   3. global を変えると per-output の chip は上書きされない (相対差分)
#   4. 不正な色 (CSS injection attempt) は拒否され、テーマが壊れない
#      (ピクセル・API・compositor ログの3点で確認する)
#   5. 空 patch で per-output を解除 → global へ戻る
#   6. 既定のアクセント色へ戻せる
#
# チップの位置は BAR の左端 (x=14..30, y=12..28) なので、中心 (20,20) を
# 読む。ログには観測した RGB を出力する。
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
OUT="${OUT:-/tmp/opencode/theme-check}"
EDP="${MISTY_EDP_OUTPUT:-misty-drm-EmbeddedDisplayPort-1}"
HDMI="${MISTY_HDMI_OUTPUT:-misty-drm-HDMIA-1}"
LOG="${MISTY_COMPOSITOR_LOG:-/tmp/misty-device-compositor.log}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export PYTHONPATH="$HERE${PYTHONPATH:+:$PYTHONPATH}"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}"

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
      | curl -sf -X POST -H "X-Misty-Token: $TOKEN" -H 'Content-Type: text/plain' \
            --data-binary @- "$BASE/api/eval"
}

post() {  # post <path> <json>
    curl -sf -X POST -H "X-Misty-Token: $TOKEN" -H 'Content-Type: text/plain' \
        --data-binary "$2" "$BASE$1" >/dev/null
}

shot() {  # shot <tag> <output>
    sleep 1
    grim -o "$2" -t ppm "$OUT/$1.ppm" 2>/dev/null && echo "  captured $1 ($2)"
}

chip() {  # chip <file> → "r,g,b"
    python3 "$HERE/theme-chip.py" "$1" 2>/dev/null \
        | sed -n 's/^RGB=//p' | head -1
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

# 既定のアクセント色 (テーマ既定 #5b6cff)。
DEFAULT_ACCENT="91,108,255"

echo "=== baseline ==="
shot base-edp "$EDP"
shot base-hdmi "$HDMI"
BASE_EDP=$(chip "$OUT/base-edp.ppm")
BASE_HDMI=$(chip "$OUT/base-hdmi.ppm")
echo "  eDP chip=$BASE_EDP / HDMI chip=$BASE_HDMI"

echo "=== 1) global theme: accent -> #ff8a3d ==="
post /api/theme '{"accent":"#ff8a3d"}'
shot global-edp "$EDP"
shot global-hdmi "$HDMI"
G_EDP=$(chip "$OUT/global-edp.ppm")
G_HDMI=$(chip "$OUT/global-hdmi.ppm")
echo "  eDP chip=$G_EDP / HDMI chip=$G_HDMI"
if near "$G_EDP" "255,138,61" && near "$G_HDMI" "255,138,61"; then
    ok "global theme changes the chip on both outputs"
else
    ng "global theme changes the chip on both outputs (edp=$G_EDP hdmi=$G_HDMI)"
fi

echo "=== 2) per-output theme: eDP accent -> #00ff88 ==="
post /api/theme-for "{\"output\":\"$EDP\",\"theme\":{\"accent\":\"#00ff88\"}}"
shot perout-edp "$EDP"
shot perout-hdmi "$HDMI"
P_EDP=$(chip "$OUT/perout-edp.ppm")
P_HDMI=$(chip "$OUT/perout-hdmi.ppm")
echo "  eDP chip=$P_EDP / HDMI chip=$P_HDMI"
if near "$P_EDP" "0,255,136" && near "$P_HDMI" "255,138,61"; then
    ok "per-output theme applies to that output only"
else
    ng "per-output theme applies to that output only (edp=$P_EDP hdmi=$P_HDMI)"
fi

echo "=== 3) global accent -> #0000ff (per-output は保持) ==="
post /api/theme '{"accent":"#0000ff"}'
shot rel-edp "$EDP"
shot rel-hdmi "$HDMI"
R_EDP=$(chip "$OUT/rel-edp.ppm")
R_HDMI=$(chip "$OUT/rel-hdmi.ppm")
echo "  eDP chip=$R_EDP / HDMI chip=$R_HDMI"
if near "$R_EDP" "0,255,136" && near "$R_HDMI" "0,0,255"; then
    ok "per-output patch stays relative to the global theme"
else
    ng "per-output patch stays relative to the global theme (edp=$R_EDP hdmi=$R_HDMI)"
fi

echo "=== 4) invalid color is rejected ==="
# この時点の有効テーマは「global=#0000ff / eDP=#00ff88」。
# 不正な patch は全体として拒否され、どちらも変わらないはず。
# grep -c は 0件でも "0" を出して exit 1 になるので head で1行だけ取る
# (`|| echo 0` を足すと "0\n0" になって整数比較に失敗する)。
REJECT_BEFORE=$(grep -c "theme rejected" "$LOG" 2>/dev/null | head -1)
REJECT_BEFORE=${REJECT_BEFORE:-0}
post /api/theme '{"accent":"red;} body{display:none}"}'
sleep 1
shot invalid-edp "$EDP"
shot invalid-hdmi "$HDMI"
I_EDP=$(chip "$OUT/invalid-edp.ppm")
I_HDMI=$(chip "$OUT/invalid-hdmi.ppm")
echo "  eDP chip=$I_EDP / HDMI chip=$I_HDMI"
if near "$I_EDP" "0,255,136" && near "$I_HDMI" "0,0,255"; then
    ok "invalid colors are rejected without corrupting the theme"
else
    ng "invalid colors are rejected without corrupting the theme (edp=$I_EDP hdmi=$I_HDMI)"
fi
API_ACCENT=$(curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/theme" \
    | python3 -c 'import json,sys; print((json.load(sys.stdin).get("global") or {}).get("accent",""))' \
    2>/dev/null)
if [ "$API_ACCENT" = "#0000ff" ]; then
    ok "the API keeps the previous theme after an invalid patch"
else
    ng "the API keeps the previous theme after an invalid patch (accent=$API_ACCENT)"
fi
REJECT_AFTER=$(grep -c "theme rejected" "$LOG" 2>/dev/null | head -1)
REJECT_AFTER=${REJECT_AFTER:-0}
if [ "${REJECT_AFTER:-0}" -gt "${REJECT_BEFORE:-0}" ]; then
    ok "the compositor logs the rejection"
else
    ng "the compositor logs the rejection ($REJECT_BEFORE -> $REJECT_AFTER, log=$LOG)"
fi

echo "=== 5) clear the per-output patch ==="
post /api/theme-for "{\"output\":\"$EDP\",\"theme\":{}}"
shot clear-edp "$EDP"
C_EDP=$(chip "$OUT/clear-edp.ppm")
echo "  eDP chip=$C_EDP"
if near "$C_EDP" "0,0,255"; then
    ok "an empty per-output patch returns to the global theme"
else
    ng "an empty per-output patch returns to the global theme (edp=$C_EDP)"
fi

echo "=== restore the default accent ==="
post /api/theme "{\"accent\":\"#5b6cff\"}"
shot restore-edp "$EDP"
R2_EDP=$(chip "$OUT/restore-edp.ppm")
echo "  eDP chip=$R2_EDP"
if near "$R2_EDP" "$DEFAULT_ACCENT"; then
    ok "the default accent is restored"
else
    ng "the default accent is restored (edp=$R2_EDP)"
fi

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
