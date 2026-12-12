#!/usr/bin/env bash
# nexus-device-xwayland-hidpi-check — 実機で XWayland HiDPI scaling (D-5) を客観検証する
#
#   bash scripts/device-verify/xwayland-hidpi-check.sh
#
#   # runtime の scale 変更も検証する (既定: 検証する)
#   NEXUS_HIDPI_RUNTIME=0 bash scripts/device-verify/xwayland-hidpi-check.sh
#
# 前提:
#   - compositor が DRM backend で起動済み (Xwayland が起動している)
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - `python3` が使える (JSON の判定用)
#   - `Xwayland` が PATH にある
#   - `fake-output-mgmt` の client binary が実機にある
#     (`cargo build --release --features drm --example fake-output-mgmt`)
#     環境変数 NEXUS_OUTPUT_MGMT_BIN で上書きできる
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. `/api/xwayland` が HiDPI の実効値 (hidpi / clientScale / dpi) を公開する
#   2. X11 screen の pixel サイズが logical size × clientScale に一致する
#   3. X11 screen の DPI (mm から算出) が 96 × clientScale に一致する
#   4. XSettings の `Xft/DPI` が 96 × clientScale に一致する (1024分単位)
#   5. XSettings の `Gdk/UnscaledDPI` が 96 のまま (GTK3 の二重スケール防止)
#   6. XSettings の `Gdk/WindowScalingFactor` が clientScale に一致する
#   7. runtime の scale 変更 (wlr-output-management-v1) で DPI / XSettings が
#      追随し、元の scale へ戻せる (revert可能。恒久的な状態変更を残さない)
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PROBE="$ROOT/scripts/x11-hidpi-probe.py"
# runtime の scale 変更を検証するか。
RUNTIME="${NEXUS_HIDPI_RUNTIME:-1}"
# 対象のhead (active head の並びでの添字)。既定は先頭 (eDP)。
HEAD_INDEX="${NEXUS_HIDPI_HEAD_INDEX:-0}"
# 適用後・復元前の保持秒数 (この間だけ変更された scale で X11 を観測する)。
HOLD_SECS="${NEXUS_HIDPI_HOLD_SECS:-4}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}
skip() { echo "SKIP: $1"; }

# client binary の探索 (release → debug)。
find_client() {
    if [ -n "${NEXUS_OUTPUT_MGMT_BIN:-}" ] && [ -x "$NEXUS_OUTPUT_MGMT_BIN" ]; then
        echo "$NEXUS_OUTPUT_MGMT_BIN"
        return 0
    fi
    for candidate in \
        "$ROOT/target/release/examples/fake-output-mgmt" \
        "$ROOT/target/debug/examples/fake-output-mgmt"; do
        if [ -x "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

# `/api/xwayland` から display / xauthority を取得する。
xwayland_api() {
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/xwayland" 2>/dev/null
}

# X11 screen / XSettings をプローブする。display は引数で受ける。
probe_x11() {
    local display="$1" xauth="$2"
    [ -n "$display" ] || return 1
    [ "$display" != "0" ] || return 1
    python3 "$PROBE" "$display" "$xauth" 2>/dev/null
}

# `/api/outputs` から指定headの logical size と scale を読む。
# 出力: "<w> <h> <scale>" (空白区切り)
output_size_scale() {
    local name="${1:-}"
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null \
        | python3 -c '
import json, sys
name = sys.argv[1]
try:
    outs = json.load(sys.stdin) or []
except Exception:
    outs = []
if name:
    outs = [o for o in outs if o.get("name") == name]
if not outs:
    print("")
else:
    o = outs[0]
    print("%s %s %s" % (o.get("w", 0), o.get("h", 0), o.get("scale", 1.0)))
' "$name" 2>/dev/null
}

echo "=== xwayland hidpi scaling (D-5) ==="

if [ ! -f "$PROBE" ]; then
    ng "the X11 probe script is missing ($PROBE)"
    echo "SOME FAILED"
    exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
    ng "python3 is missing"
    echo "SOME FAILED"
    exit 1
fi

echo "--- 1) the api exposes the effective hidpi values ---"
API="$(xwayland_api)"
if [ -z "$API" ]; then
    ng "GET /api/xwayland failed"
    echo "SOME FAILED"
    exit 1
fi
echo "$API"
read -r DISPLAY_NUM XAUTHORITY HIDPI_MODE CLIENT_SCALE API_DPI <<EOF
$(printf '%s' "$API" | python3 -c '
import json, sys
d = json.load(sys.stdin)
print(d.get("display") or 0, d.get("xauthority") or "", d.get("hidpi") or "",
      d.get("clientScale") or 1.0, d.get("dpi") or 0)
' 2>/dev/null)
EOF
if [ -n "$DISPLAY_NUM" ] && [ "$DISPLAY_NUM" != "0" ] && \
    [ -n "$HIDPI_MODE" ] && [ -n "$CLIENT_SCALE" ] && [ "$API_DPI" != "0" ]; then
    ok "the api exposes display / hidpi / clientScale / dpi"
else
    ng "the api exposes display / hidpi / clientScale / dpi ($API)"
    echo "SOME FAILED"
    exit 1
fi

# 期待される client scale (mutter と同じ ceil)。
EXPECTED_SCALE="$(python3 -c 'import math,sys; print(max(1.0, math.ceil(float(sys.argv[1]))))' "$CLIENT_SCALE" 2>/dev/null)"
EXPECTED_DPI="$(python3 -c 'import sys; print(int(round(96 * float(sys.argv[1]))))' "$EXPECTED_SCALE" 2>/dev/null)"
echo "display=$DISPLAY_NUM hidpi=$HIDPI_MODE clientScale=$CLIENT_SCALE dpi=$API_DPI"

if [ "$API_DPI" = "$EXPECTED_DPI" ]; then
    ok "the api dpi is $API_DPI (96 x clientScale)"
else
    ng "the api dpi is $API_DPI (expected $EXPECTED_DPI)"
fi

echo "--- 2/3/4/5) the X11 screen and XSettings follow the client scale ---"
PROBE_JSON="$(probe_x11 "$DISPLAY_NUM" "$XAUTHORITY")"
if [ -z "$PROBE_JSON" ]; then
    ng "the X11 probe failed (display=$DISPLAY_NUM)"
    echo "SOME FAILED"
    exit 1
fi
echo "$PROBE_JSON"

# 出力の logical size (先頭の出力) を基準に screen px を判定する。
OUT_SIG="$(output_size_scale "")"
read -r OUT_W OUT_H OUT_SCALE <<EOF
$OUT_SIG
EOF
echo "output logical size=${OUT_W:-?} x ${OUT_H:-?} scale=${OUT_SCALE:-?}"

if python3 - "$PROBE_JSON" "$OUT_W" "$OUT_H" "$EXPECTED_SCALE" "$EXPECTED_DPI" <<'PY'
import json, sys
d = json.loads(sys.argv[1])
w, h = int(sys.argv[2]), int(sys.argv[3])
scale = float(sys.argv[4])
dpi = int(sys.argv[5])
px = d.get("screenPx") or []
expect = [int(round(w * scale)), int(round(h * scale))]
if px != expect:
    print("screen px mismatch: %s (expected %s)" % (px, expect))
    sys.exit(1)
dpi_x = (d.get("dpi") or [0])[0]
if abs(dpi_x - dpi) > 1.0:
    print("screen dpi mismatch: %s (expected %s)" % (dpi_x, dpi))
    sys.exit(1)
if d.get("xftDpi") != dpi:
    print("Xft/DPI mismatch: %s (expected %s)" % (d.get("xftDpi"), dpi))
    sys.exit(1)
# GTK3 は Gdk/UnscaledDPI と Gdk/WindowScalingFactor を掛け合わせるため、
# 基準DPIは 96 のまま (スケール済みの値を入れると二重スケールになる)。
if d.get("gdkUnscaledDpi") != 96:
    print("Gdk/UnscaledDPI mismatch: %s (expected 96)"
          % (d.get("gdkUnscaledDpi"),))
    sys.exit(1)
if d.get("gdkWindowScalingFactor") != int(scale):
    print("Gdk/WindowScalingFactor mismatch: %s (expected %s)"
          % (d.get("gdkWindowScalingFactor"), int(scale)))
    sys.exit(1)
PY
then
    ok "the X11 screen px / DPI / XSettings follow the client scale"
else
    ng "the X11 screen px / DPI / XSettings follow the client scale ($PROBE_JSON)"
fi

if [ "$RUNTIME" = "0" ]; then
    skip "the runtime scale change check is disabled (NEXUS_HIDPI_RUNTIME=0)"
elif ! CLIENT="$(find_client)"; then
    skip "fake-output-mgmt client binary is missing (runtime scale change skipped)"
else
    echo "--- 6) the runtime scale change updates the DPI and can be reverted ---"
    STATE="$(mktemp /tmp/nexus-device-hidpi-XXXXXX.state)"
    CLIENT_LOG="$(mktemp /tmp/nexus-device-hidpi-XXXXXX.log)"
    OBSERVED="$(mktemp /tmp/nexus-device-hidpi-XXXXXX.observed)"
    STOP_FILE="$(mktemp /tmp/nexus-device-hidpi-XXXXXX.stop)"

    # 現在の scale とは別为目标にする (1 と 2 を往復する)。
    CURRENT_SCALE="$(python3 -c 'import sys; print(float(sys.argv[1]))' "${OUT_SCALE:-1}" 2>/dev/null)"
    if [ -z "$CURRENT_SCALE" ]; then
        CURRENT_SCALE=1.0
    fi
    TARGET_SCALE=2
    if [ "$(python3 -c 'import sys; print(int(float(sys.argv[1]) * 100))' "$CURRENT_SCALE" 2>/dev/null)" = "200" ]; then
        TARGET_SCALE=1
    fi
    TARGET_DPI="$(python3 -c 'import sys; print(int(round(96 * float(sys.argv[1]))))' "$TARGET_SCALE" 2>/dev/null)"
    echo "current scale=$CURRENT_SCALE target scale=$TARGET_SCALE target dpi=$TARGET_DPI"

    rm -f "$STOP_FILE"
    : >"$OBSERVED"
    # 変更中・復元前のX11状態を連続採取する (DPI の Live 更新を捕捉する)。
    (
        while [ ! -f "$STOP_FILE" ]; do
            probe_x11 "$DISPLAY_NUM" "$XAUTHORITY" >>"$OBSERVED" 2>/dev/null
            sleep 0.2
        done
    ) >/dev/null 2>&1 &
    POLLER=$!

    if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}" \
        FAKE_OUTPUT_MGMT_STATE="$STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=scale-change \
        FAKE_OUTPUT_MGMT_SCALE_EXPECT=succeeded \
        FAKE_OUTPUT_MGMT_SCALE_TARGET="$TARGET_SCALE" \
        FAKE_OUTPUT_MGMT_SCALE_RESTORE=1 \
        FAKE_OUTPUT_MGMT_SCALE_HEAD_INDEX="$HEAD_INDEX" \
        FAKE_OUTPUT_MGMT_SCALE_HOLD_SECS="$HOLD_SECS" \
        "$CLIENT" >"$CLIENT_LOG" 2>&1; then
        ok "the runtime scale change client completed (succeeded)"
    else
        ng "the runtime scale change client failed"
    fi
    touch "$STOP_FILE"
    wait "$POLLER" 2>/dev/null || true
    cat "$STATE" 2>/dev/null || true
    cat "$CLIENT_LOG" 2>/dev/null || true

    if grep -q '^expected=succeeded$' "$STATE" 2>/dev/null; then
        ok "Test and Apply returned succeeded"
    else
        ng "Test and Apply returned succeeded"
    fi

    if python3 - "$OBSERVED" "$TARGET_DPI" <<'PY'
import json, sys
target = int(sys.argv[2])
seen = False
for line in open(sys.argv[1]):
    line = line.strip()
    if not line:
        continue
    try:
        d = json.loads(line)
    except Exception:
        continue
    if d.get("xftDpi") == target:
        seen = True
        break
sys.exit(0 if seen else 1)
PY
    then
        ok "Xft/DPI reached $TARGET_DPI while the new scale was active"
    else
        ng "Xft/DPI reached $TARGET_DPI while the new scale was active (observed: $(sort -u "$OBSERVED" 2>/dev/null | head -n3 | tr '\n' ' '))"
    fi

    if grep -q '^restored=true$' "$STATE" 2>/dev/null; then
        ok "the previous scale can be restored"
    else
        ng "the previous scale can be restored"
    fi

    AFTER_JSON="$(probe_x11 "$DISPLAY_NUM" "$XAUTHORITY")"
    AFTER_DPI="$(printf '%s' "$AFTER_JSON" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("xftDpi") or 0)' 2>/dev/null)"
    if python3 -c 'import sys; sys.exit(0 if abs(float(sys.argv[1]) - float(sys.argv[2])) < 0.5 else 1)' \
        "$AFTER_DPI" "$API_DPI" 2>/dev/null; then
        ok "the DPI is back to the original ($AFTER_DPI)"
    else
        ng "the DPI is back to the original ($AFTER_DPI, expected $API_DPI)"
    fi

    rm -f "$STATE" "$CLIENT_LOG" "$OBSERVED" "$STOP_FILE"
fi

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
