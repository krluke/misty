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
#   2. API の DPI が 96 × clientScale に一致する
#   3. X11 screen の pixel サイズが「全出力の logical bbox × clientScale」に一致する
#   4. X11 screen の DPI (mm から算出) が 96 × clientScale に一致する
#   5. XSettings の `Xft/DPI` が 96 × clientScale に一致する (1024分単位)
#   6. XSettings の `Gdk/UnscaledDPI` が 96 のまま (GTK3 の二重スケール防止)
#   7. XSettings の `Gdk/WindowScalingFactor` が clientScale に一致する
#   8. runtime の scale 変更 (wlr-output-management-v1) で X11 screen / XSettings
#      が追随する
#   9. 元の scale へ戻せる (revert可能。恒久的な状態変更を残さない)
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
# compositor の Wayland socket (client binary の接続先)。
WAYLAND_SOCKET_NAME="${NEXUS_WAYLAND_DISPLAY:-wayland-nexus-0}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}
skip() { echo "SKIP: $1"; }
note() { echo "NOTE: $1"; }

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

# `fake-output-mgmt` は wayland-client を dlopen するため、
# libwayland-client.so.0 が探索できないと起動できない ("The wayland library
# could not be loaded")。nix の開発シェルの LD_LIBRARY_PATH には Wayland の
# 共有ライブラリが入るので、一度だけ取得して export する。
# (NEXUS_CLIENT_LD_LIBRARY_PATH で明示指定もできる)
wayland_client_found() {
    local dir
    for dir in $(printf '%s' "${LD_LIBRARY_PATH:-}" | tr ':' ' '); do
        if [ -e "$dir/libwayland-client.so.0" ] || [ -e "$dir/libwayland-client.so" ]; then
            return 0
        fi
    done
    return 1
}

prepare_client_env() {
    if [ -n "${NEXUS_CLIENT_LD_LIBRARY_PATH:-}" ]; then
        export LD_LIBRARY_PATH="${NEXUS_CLIENT_LD_LIBRARY_PATH}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
        return 0
    fi
    # 既に探索可能なら何もしない (nix develop の中で実行した場合など)。
    if wayland_client_found; then
        return 0
    fi
    if command -v nix >/dev/null 2>&1; then
        local nix_ld
        nix_ld="$(cd "$ROOT" && nix develop --command printenv 2>/dev/null \
            | grep -E '^LD_LIBRARY_PATH=' | tail -n1 | sed 's/^LD_LIBRARY_PATH=//')"
        # 前後のコロンを除去する (開発シェルの値は ":" で始まることがある)。
        nix_ld="${nix_ld#:}"
        nix_ld="${nix_ld%:}"
        if [ -n "$nix_ld" ]; then
            export LD_LIBRARY_PATH="$nix_ld${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            return 0
        fi
    fi
    echo "WARNING: libwayland-client.so.0 not found; the client binary may fail" >&2
    return 0
}

# client binary の実行ラッパ (Wayland socket を明示して接続する)。
run_client() {
    WAYLAND_DISPLAY="$WAYLAND_SOCKET_NAME" "$@"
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

# 出力一覧から logical bbox (全出力の union) と対象 head の情報を読む。
# 出力: "<bbox_w> <bbox_h> <head_scale> <head_w> <head_h>"
# X11 screen は logical bbox × clientScale になる (mutter と同じ Model B)。
outputs_bbox_scale() {
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null \
        | python3 -c '
import json, sys
index = int(sys.argv[1]) if len(sys.argv) > 1 else 0
try:
    outs = json.load(sys.stdin) or []
except Exception:
    outs = []
if not outs:
    print("0 0 1 0 0")
    sys.exit(0)
x0 = min(o.get("x", 0) for o in outs)
y0 = min(o.get("y", 0) for o in outs)
x1 = max(o.get("x", 0) + o.get("w", 0) for o in outs)
y1 = max(o.get("y", 0) + o.get("h", 0) for o in outs)
head = outs[index] if 0 <= index < len(outs) else outs[0]
print("%d %d %s %d %d" % (x1 - x0, y1 - y0, head.get("scale", 1.0),
                         head.get("w", 0), head.get("h", 0)))
' "$HEAD_INDEX" 2>/dev/null
}

# 出力一覧と X11 プローブの組を 1 サンプルとして JSON 行で出す。
poll_sample() {
    local outputs probe
    outputs="$(curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null)"
    probe="$(probe_x11 "$DISPLAY_NUM" "$XAUTHORITY")"
    python3 - "$outputs" "$probe" <<'PY'
import json, sys
try:
    outs = json.loads(sys.argv[1]) or []
except Exception:
    outs = []
try:
    pr = json.loads(sys.argv[2]) if sys.argv[2].strip() else {}
except Exception:
    pr = {}
print(json.dumps({"outputs": outs, "probe": pr}))
PY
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

# 全出力の logical bbox を基準に screen px を判定する。
# (X11 client space = logical × clientScale なので、bbox 全体を
#  clientScale 倍したものが X11 screen の pixel サイズになる)
OUT_SIG="$(outputs_bbox_scale)"
read -r BBOX_W BBOX_H HEAD_SCALE HEAD_W HEAD_H <<EOF
$OUT_SIG
EOF
echo "outputs logical bbox=${BBOX_W:-?} x ${BBOX_H:-?} (head scale=${HEAD_SCALE:-?})"

if python3 - "$PROBE_JSON" "$BBOX_W" "$BBOX_H" "$EXPECTED_SCALE" "$EXPECTED_DPI" <<'PY'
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
    prepare_client_env
    STATE="$(mktemp /tmp/nexus-device-hidpi-XXXXXX.state)"
    CLIENT_LOG="$(mktemp /tmp/nexus-device-hidpi-XXXXXX.log)"
    OBSERVED="$(mktemp /tmp/nexus-device-hidpi-XXXXXX.observed)"
    STOP_FILE="$(mktemp /tmp/nexus-device-hidpi-XXXXXX.stop)"

    # 現在の scale とは別を目標にする (1 と 2 を往復する)。
    CURRENT_SCALE="$(python3 -c 'import sys; print(float(sys.argv[1]))' "${HEAD_SCALE:-1}" 2>/dev/null)"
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
            poll_sample >>"$OBSERVED" 2>/dev/null
            sleep 0.2
        done
    ) >/dev/null 2>&1 &
    POLLER=$!

    if FAKE_OUTPUT_MGMT_STATE="$STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=scale-change \
        FAKE_OUTPUT_MGMT_SCALE_EXPECT=succeeded \
        FAKE_OUTPUT_MGMT_SCALE_TARGET="$TARGET_SCALE" \
        FAKE_OUTPUT_MGMT_SCALE_RESTORE=1 \
        FAKE_OUTPUT_MGMT_SCALE_HEAD_INDEX="$HEAD_INDEX" \
        FAKE_OUTPUT_MGMT_SCALE_HOLD_SECS="$HOLD_SECS" \
        run_client "$CLIENT" >"$CLIENT_LOG" 2>&1; then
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

    # 変更中のサンプルで「XSettings が目標 DPI に到達し、X11 screen の pixel
    # サイズも logical bbox × clientScale に追従している」ことを確認する。
    if python3 - "$OBSERVED" "$TARGET_DPI" <<'PY'
import json, math, sys
target_dpi = int(sys.argv[2])
seen_dpi = False
seen_px = False
seen_gdk = False
for line in open(sys.argv[1]):
    line = line.strip()
    if not line:
        continue
    try:
        s = json.loads(line)
    except Exception:
        continue
    pr = s.get("probe") or {}
    outs = s.get("outputs") or []
    if not pr or not outs:
        continue
    if pr.get("xftDpi") == target_dpi:
        seen_dpi = True
        if pr.get("gdkUnscaledDpi") == 96 and \
                pr.get("gdkWindowScalingFactor") == int(target_dpi // 96):
            seen_gdk = True
        x0 = min(o.get("x", 0) for o in outs)
        y0 = min(o.get("y", 0) for o in outs)
        x1 = max(o.get("x", 0) + o.get("w", 0) for o in outs)
        y1 = max(o.get("y", 0) + o.get("h", 0) for o in outs)
        cs = max(1.0, math.ceil(max(float(o.get("scale", 1.0)) for o in outs)))
        expect = [int(round((x1 - x0) * cs)), int(round((y1 - y0) * cs))]
        if (pr.get("screenPx") or []) == expect:
            seen_px = True
if not (seen_dpi and seen_px and seen_gdk):
    print("dpi=%s px=%s gdk=%s" % (seen_dpi, seen_px, seen_gdk))
    sys.exit(1)
PY
    then
        ok "Xft/DPI reached $TARGET_DPI and the X11 screen px followed the client scale"
    else
        ng "Xft/DPI reached $TARGET_DPI and the X11 screen px followed the client scale (observed: $(sort -u "$OBSERVED" 2>/dev/null | head -n3 | tr '\n' ' '))"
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

    note "Xwayland の server DPI (-dpi) は spawn 時固定のため、runtime の scale 変更では"
    note "X11 screen の mm 由来DPIは追従しない (XSettings 経由のDPIは追従する)"

    rm -f "$STATE" "$CLIENT_LOG" "$OBSERVED" "$STOP_FILE"
fi

echo "--- 10) X11 窓の描画内容が論理窓いっぱいに広がる (clientScale 倍) ---"
# client_scale>1 のときのみ現れる描画縮小をピクセルで検出する。
# scale=2 で白で塗った X11 窓を作り、窓の右下/中心がクリアカラーではなく白であることを確認する。
# 二重スケールが発生すると窓内容は左上のみに縮小され、右下はクリアカラー (13,15,31) になる。
if ! CLIENT_PIXEL="$(find_client)"; then
    skip "fake-output-mgmt client binary is missing (pixel fill check skipped)"
elif ! command -v grim >/dev/null 2>&1; then
    skip "grim is missing (pixel fill check skipped)"
else
    prepare_client_env
    apply_wait_scale() {
        # background で実行: run_client は HOLD_SECS 間 scale を保持し、
        # 終了後に自動復元する。ピクセル検証はその保持中に行う。
        local target="$1"
        local log
        log="$(mktemp /tmp/nexus-device-hidpi-apply-XXXXXX.log)"
        FAKE_OUTPUT_MGMT_SCENARIO=scale-change \
            FAKE_OUTPUT_MGMT_SCALE_EXPECT=succeeded \
            FAKE_OUTPUT_MGMT_SCALE_TARGET="$target" \
            FAKE_OUTPUT_MGMT_SCALE_RESTORE=1 \
            FAKE_OUTPUT_MGMT_SCALE_HEAD_INDEX="$HEAD_INDEX" \
            FAKE_OUTPUT_MGMT_SCALE_HOLD_SECS=30 \
            run_client "$CLIENT_PIXEL" >"$log" 2>&1 &
        local APPLY_PID=$!
        # clientScale が target になるまで待つ（保持開始後）。
        local ok=0
        for _ in $(seq 1 50); do
            local cs
            cs="$(xwayland_api | python3 -c 'import json,sys; print(json.load(sys.stdin).get("clientScale") or 1.0)' 2>/dev/null || echo 1.0)"
            if [ "$(python3 -c 'import sys; print("yes" if abs(float(sys.argv[1])-float(sys.argv[2]))<0.01 else "no")' "$cs" "$target" 2>/dev/null || echo no)" = "yes" ]; then
                ok=1
                break
            fi
            sleep 0.2
        done
        if [ "$ok" != "1" ]; then
            kill "$APPLY_PID" 2>/dev/null || true
            wait "$APPLY_PID" 2>/dev/null || true
            ng "pixel fill: scale=$target が反映されない (log: $(tail -n 3 "$log" 2>/dev/null | tr '\n' ' '))"
            rm -f "$log"
            return 1
        fi
        rm -f "$log"
        echo "$APPLY_PID"
    }

    CURRENT_API="$(xwayland_api)"
    CURRENT_SCALE="$(printf '%s' "$CURRENT_API" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("clientScale") or 1.0)' 2>/dev/null || echo 1.0)"
    CHANGED=0
    if [ "$(python3 -c 'import sys; print("yes" if abs(float(sys.argv[1])-2.0)>=0.01 else "no")' "$CURRENT_SCALE" 2>/dev/null || echo yes)" = "yes" ]; then
        if APPLY_PID="$(apply_wait_scale 2)"; then
            CHANGED=1
        fi
    fi

    if [ "$CHANGED" = "1" ] || [ "$(python3 -c 'import sys; print("yes" if abs(float(sys.argv[1])-2.0)<0.01 else "no")' "$CURRENT_SCALE" 2>/dev/null || echo no)" = "yes" ]; then
        SOLID_LOG="$(mktemp /tmp/nexus-device-hidpi-solid-XXXXXX.log)"
        python3 "$ROOT/scripts/x11-solid-window.py" "$DISPLAY_NUM" "$XAUTHORITY" 300 300 300 200 "nexus-solid-window" >"$SOLID_LOG" 2>&1 &
        SOLID_PID=$!
        WIN_JSON=""
        for _ in $(seq 1 50); do
            WIN_JSON="$(curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null || true)"
            case "$WIN_JSON" in
                *'nexus-solid-window'*) break ;;
            esac
            sleep 0.2
        done
        if printf '%s' "$WIN_JSON" | grep -q 'nexus-solid-window'; then
            read -r WIN_X WIN_Y WIN_W WIN_H WIN_OUT <<EOF
$(printf '%s' "$WIN_JSON" | python3 -c '
import json,sys
d=json.load(sys.stdin)
for w in d:
    if "nexus-solid-window" in (w.get("title") or ""):
        print("%d %d %d %d %s" % (w.get("x",0),w.get("y",0),w.get("w",0),w.get("h",0),w.get("output","")))
        break
' 2>/dev/null)
EOF
            if [ -n "$WIN_OUT" ]; then
                read -r OUT_X OUT_Y OUT_W OUT_H OUT_SCALE <<EOF
$(curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null | python3 -c '
import json,sys
d=json.load(sys.stdin)
name=sys.argv[1]
for o in d:
    if o.get("name")==name:
        print("%d %d %d %d %s" % (o.get("x",0),o.get("y",0),o.get("w",0),o.get("h",0),o.get("scale",1.0)))
        break
' "$WIN_OUT" 2>/dev/null)
EOF
                echo "solid window: x=$WIN_X y=$WIN_Y w=$WIN_W h=$WIN_H output=$WIN_OUT out_scale=$OUT_SCALE"
                PPM="$(mktemp /tmp/nexus-device-hidpi-pixel-XXXXXX.ppm)"
                if grim -t ppm -o "$WIN_OUT" "$PPM" 2>/dev/null && [ -s "$PPM" ]; then
                    if python3 - "$PPM" "$WIN_X" "$WIN_Y" "$WIN_W" "$WIN_H" "$OUT_X" "$OUT_Y" "$OUT_SCALE" <<'PY'
import sys
path, wx, wy, ww, wh, ox, oy, osc = sys.argv[1:9]
wx=float(wx); wy=float(wy); ww=float(ww); wh=float(wh)
ox=float(ox); oy=float(oy); osc=float(osc)
with open(path,"rb") as fh:
    data=fh.read()
if not data.startswith(b"P6"):
    print("not ppm"); sys.exit(1)
fields=[]; idx=2
while len(fields)<3:
    while data[idx:idx+1].isspace(): idx+=1
    if data[idx:idx+1]==b"#":
        while data[idx:idx+1]!=b"\n": idx+=1
        continue
    s=idx
    while not data[idx:idx+1].isspace(): idx+=1
    fields.append(int(data[s:idx]))
idx+=1
W,H,_=fields; px=data[idx:]
def at(x,y):
    x=min(max(int(round(x)),0),W-1); y=min(max(int(round(y)),0),H-1)
    off=(y*W+x)*3
    return tuple(px[off:off+3])
# grim は物理px = logical * out_scale、output origin 基準。
cx=(wx-ox)*osc + ww*osc/2
cy=(wy-oy)*osc + wh*osc/2
rx=(wx-ox)*osc + ww*osc-1
ry=(wy-oy)*osc + wh*osc-1
center=at(cx,cy); bottomright=at(rx,ry)
def whiteish(p): return all(c>200 for c in p)
print("center", center, "bottomright", bottomright)
sys.exit(0 if (whiteish(center) and whiteish(bottomright)) else 1)
PY
                    then
                        ok "X11 窓の描画内容が論理窓いっぱいに広がる (clientScale=2)"
                    else
                        ng "X11 窓の描画内容が論理窓いっぱいに広がる (中心/右下が非白: 2重スケールの可能性)"
                    fi
                else
                    ng "grim capture for pixel fill check"
                fi
                rm -f "$PPM"
            fi
        fi
        kill "$SOLID_PID" 2>/dev/null || true
        rm -f "$SOLID_LOG"
    fi

    if [ -n "${APPLY_PID:-}" ]; then
        wait "$APPLY_PID" 2>/dev/null || true
    fi
fi

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
