#!/usr/bin/env bash
# misty-device-transform-manual — monitor transform 変更 (D-3) を **目視** 確認する
#
#   bash scripts/device-verify/transform-manual.sh
#
#   # 2枚目の出力 (HDMI) を対象にする / 保持時間を変える
#   MISTY_TRANSFORM_HEAD_INDEX=1 MISTY_TRANSFORM_HOLD_SECS=30 \
#     bash scripts/device-verify/transform-manual.sh
#
#   # 180度にする
#   MISTY_TRANSFORM_TARGET=180 bash scripts/device-verify/transform-manual.sh
#
#   # 回転したまま止める (自分で戻す場合)
#   MISTY_TRANSFORM_KEEP_ROTATED=1 bash scripts/device-verify/transform-manual.sh
#
# なぜ専用スクリプトがあるか:
#   自動計測 (`transform-check.sh`) は transform変更→復元を短時間で往復する
#   ため、肉眼では回転前后を区別しにくい。このスクリプトは回転状態を一定
#   時間保持してから復元するので、pointer routing / logical size / IME caret
#   を目視できる。
#
# 前提:
#   - compositor が `MISTY_DRM_HARDWARE_TRANSFORM=1` 付きで DRM 起動済み
#   - `fake-output-mgmt` の client binary が実機にある
#     (`cargo build --release --features drm --example fake-output-mgmt`)
#   - bridge token が有効 (MISTY_TOKEN / MISTY_BASE で上書きできる)
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
LOG="${MISTY_COMPOSITOR_LOG:-/tmp/misty-device-compositor.log}"
STATE="$(mktemp /tmp/misty-device-transform-manual-XXXXXX.state)"
CLIENT_LOG="$(mktemp /tmp/misty-device-transform-manual-XXXXXX.log)"
READBACK_LOG="$(mktemp /tmp/misty-device-transform-manual-XXXXXX.readback)"
READBACK_STATE="$(mktemp /tmp/misty-device-transform-manual-XXXXXX.readback.state)"
# 対象のhead (active head の並びでの添字)。既定は先頭 (eDP)。
HEAD_INDEX="${MISTY_TRANSFORM_HEAD_INDEX:-0}"
# 回転状態を保持する秒数。
HOLD_SECS="${MISTY_TRANSFORM_HOLD_SECS:-20}"
# 目標transform (90 / 180 / 270)。
TARGET_TRANSFORM="${MISTY_TRANSFORM_TARGET:-90}"
# 1のとき最後に復元しない (回転状態のまま残す)。
KEEP_ROTATED="${MISTY_TRANSFORM_KEEP_ROTATED:-0}"
WAYLAND_SOCKET="${WAYLAND_DISPLAY:-wayland-misty-0}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}

find_client() {
    if [ -n "${MISTY_OUTPUT_MGMT_BIN:-}" ] && [ -x "$MISTY_OUTPUT_MGMT_BIN" ]; then
        echo "$MISTY_OUTPUT_MGMT_BIN"
        return 0
    fi
    local root
    root="$(cd "$(dirname "$0")/../.." && pwd)"
    for candidate in \
        "$root/target/release/examples/fake-output-mgmt" \
        "$root/target/debug/examples/fake-output-mgmt"; do
        if [ -x "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

# /api/outputs にある出力名の一覧 (カンマ区切り)。
output_names() {
    curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null \
        | python3 -c '
import json, sys
try:
    outs = json.load(sys.stdin) or []
except Exception:
    outs = []
print(",".join(str(o.get("name", "")) for o in outs))
' 2>/dev/null
}

# 指定出力の logical size ("WxH")。
output_size() {
    local name="${1:-}"
    curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null \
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
    print("%sx%s" % (o.get("w", 0), o.get("h", 0)))
' "$name" 2>/dev/null
}

# readback出力から「N番目のactive headの名前」を取り出す。finished headは数えない。
readback_head_name() {
    awk -v want="$HEAD_INDEX" '
    /^fake-output-mgmt: head=/ {
        finished = ($0 ~ / \(finished\)$/)
        if (!finished) {
            active++
            if (active == want + 1) {
                name = $0; sub(/^.*head=/, "", name); sub(/ \(finished\)$/, "", name)
                print name
                exit
            }
        }
    }
    ' "$1"
}

CLIENT="$(find_client)" || {
    echo "fake-output-mgmt client binary がありません (build: cargo build --release --features drm --example fake-output-mgmt)"
    exit 1
}

echo "==========================================================="
echo " monitor transform 変更 (D-3) の目視確認"
echo "==========================================================="
echo "対象のhead index : $HEAD_INDEX"
echo "目標transform    : $TARGET_TRANSFORM 度"
echo "回転保持時間     : ${HOLD_SECS} 秒"
echo
echo "【見方】"
echo "  * 対象出力の画面全体が回転する (90度なら横向きになる)。"
echo "    出力の logical size も post-transform になるので、"
echo "    90/270度では幅高が入れ替わる。"
echo "  * 回転していても **BAR (上端の帯) / DOCK (下端の帯) / 窓** が"
echo "    出力からはみ出さず、配置が保たれるかを見る。"
echo "    → scene (窓・layer・cursor) は display space なので回転する。"
echo "  * **OVERLAY の HTML は source space (mode.size) のまま**焼かれる。"
echo "    そのため HTML 内の固定px配置は回転前サイズを基準に組まれる。"
echo "    赤い 'OVERLAY' の四角が回転後のどこに来るかを見て、"
echo "    出力からはみ出していないか確認する。"
echo "  * ポインタMoved をこの出力の端まで持っていき、"
echo "    座標が反転していないか (左右・上下がただしいか) 見る。"
echo "  * テキスト入力 (IME) fielder でキャレット (カーソル) が"
echo "    入力位置と同じ向き・位置にあるかを見る。"
echo "  * 内蔵 eDP と外付け HDMI を見分ける目印:"
echo "      - BAR (上端の帯) は両画面共通"
echo "      - DOCK (下端の帯) は HDMI 専用"
echo "      - 赤い 'OVERLAY' の四角が両画面の左上と右下にある"
echo "==========================================================="
echo

# 対象のhead名を先に読む。
if ! WAYLAND_DISPLAY="$WAYLAND_SOCKET" \
    FAKE_OUTPUT_MGMT_STATE="$READBACK_STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=readback \
    "$CLIENT" >"$READBACK_LOG" 2>&1; then
    echo "FAIL: head の readback に失敗しました"
    cat "$READBACK_LOG" 2>/dev/null || true
    exit 1
fi
HEAD_NAME="$(readback_head_name "$READBACK_LOG")"
if [ -z "$HEAD_NAME" ]; then
    echo "FAIL: 対象のhead名を解決できませんでした (index=$HEAD_INDEX)"
    cat "$READBACK_LOG" 2>/dev/null || true
    exit 1
fi
NAMES_BEFORE="$(output_names)"
SIZE_BEFORE="$(output_size "$HEAD_NAME")"
echo "対象出力       : $HEAD_NAME"
echo "回転前の出力   : ${NAMES_BEFORE:-unknown}"
echo "回転前のsize   : ${SIZE_BEFORE:-unknown}"
echo

echo "--- 回転する ---"
rm -f "$STATE"
if WAYLAND_DISPLAY="$WAYLAND_SOCKET" \
    FAKE_OUTPUT_MGMT_STATE="$STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=transform \
    FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded \
    FAKE_OUTPUT_MGMT_TRANSFORM_TARGET="$TARGET_TRANSFORM" \
    FAKE_OUTPUT_MGMT_TRANSFORM_HEAD_INDEX="$HEAD_INDEX" \
    "$CLIENT" >"$CLIENT_LOG" 2>&1; then
    ok "transform 変更の Apply が succeeded"
else
    ng "transform 変更の Apply が failed"
    cat "$STATE" 2>/dev/null || true
    cat "$CLIENT_LOG" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi
cat "$STATE" 2>/dev/null || true
SIZE_ROTATED="$(output_size "$HEAD_NAME")"
echo "回転中のsize   : ${SIZE_ROTATED:-unknown}"
echo
echo "############################################################"
echo "# ここが目視確認の猶予時間です (${HOLD_SECS} 秒)。"
echo "# 画面を見て、次を選んでください:"
echo "#   A) 画面が回転し、レイアウトも回転している → 正常"
echo "#   B) 画面は回転するが BAR/DOCK/窓が画面外へ出る → 要報告 (bug)"
echo "#   C) 画面が回転しない / 真っ黒になる → 要報告 (bug)"
echo "#   D) ポインタの向きが反転 / IME キャレットがずれる → 要報告 (bug)"
echo "############################################################"
for _ in $(seq 1 "$HOLD_SECS"); do
    printf "."
    sleep 1
done
printf "\n\n"

if [ "$KEEP_ROTATED" = "1" ]; then
    echo "MISTY_TRANSFORM_KEEP_ROTATED=1 なので復元しません。"
    echo " 手動で戻すには:"
    echo "   WAYLAND_DISPLAY=$WAYLAND_SOCKET \\"
    echo "     FAKE_OUTPUT_MGMT_SCENARIO=transform FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded \\"
    echo "     FAKE_OUTPUT_MGMT_TRANSFORM_TARGET=normal \\"
    echo "     $CLIENT"
    rm -f "$STATE" "$CLIENT_LOG" "$READBACK_LOG" "$READBACK_STATE"
    echo "ALL PASS (回転状態のまま残した)"
    exit 0
fi

echo "--- 元の transform へ戻す ---"
rm -f "$STATE"
if WAYLAND_DISPLAY="$WAYLAND_SOCKET" \
    FAKE_OUTPUT_MGMT_STATE="$STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=transform \
    FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded \
    FAKE_OUTPUT_MGMT_TRANSFORM_TARGET=normal \
    FAKE_OUTPUT_MGMT_TRANSFORM_HEAD_INDEX="$HEAD_INDEX" \
    "$CLIENT" >"$CLIENT_LOG" 2>&1; then
    ok "transform 復元の Apply が succeeded"
else
    ng "transform 復元の Apply が failed"
    cat "$STATE" 2>/dev/null || true
    cat "$CLIENT_LOG" 2>/dev/null || true
fi
cat "$STATE" 2>/dev/null || true
NAMES_AFTER="$(output_names)"
SIZE_AFTER="$(output_size "$HEAD_NAME")"
echo "復元後の出力   : ${NAMES_AFTER:-unknown}"
echo "復元後のsize   : ${SIZE_AFTER:-unknown}"
if [ -n "$NAMES_BEFORE" ] && [ "$NAMES_BEFORE" = "$NAMES_AFTER" ]; then
    ok "出力の集合と並びが元へ戻った"
else
    ng "出力の集合と並びが元へ戻らなかった ($NAMES_BEFORE -> $NAMES_AFTER)"
fi
if [ -n "$SIZE_BEFORE" ] && [ "$SIZE_BEFORE" = "$SIZE_AFTER" ]; then
    ok "出力サイズが元へ戻った"
else
    ng "出力サイズが元へ戻らなかった ($SIZE_BEFORE -> $SIZE_AFTER)"
fi
echo
echo "------------------------------------------------------------"
echo " 目視確認の残り:"
echo "   * 画面が元の向きへ戻ったか"
echo "   * 復帰後に BAR / DOCK が正しい画面にあるか (DOCK は HDMI 専用)"
echo "   * 窓の位置・色が元通りか (回転前の状態と同じか)"
echo "   * もう一方の画面は最後まで通常描画を続けたか"
echo "------------------------------------------------------------"
echo " compositor ログ (transform の行):"
grep -a -E "output transform|panel orientation" "$LOG" 2>/dev/null | tail -6 | cut -c1-160

rm -f "$STATE" "$CLIENT_LOG" "$READBACK_LOG" "$READBACK_STATE"

if [ "$FAILED" = 0 ]; then
    echo
    echo "ALL PASS (機械判定的部分)"
else
    echo
    echo "SOME FAILED"
fi
exit "$FAILED"
