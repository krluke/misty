#!/usr/bin/env bash
# nexus-device-transform-check — 実機で monitor transform 変更 (D-3) を客観検証する
#
#   bash scripts/device-verify/transform-check.sh
#
#   # 2枚目の出力 (HDMI) を対象にする
#   NEXUS_TRANSFORM_HEAD_INDEX=1 bash scripts/device-verify/transform-check.sh
#
#   # 回転角度を指定する (90 / 180 / 270)
#   NEXUS_TRANSFORM_HEAD_INDEX=1 NEXUS_TRANSFORM_TARGET=90 \
#     bash scripts/device-verify/transform-check.sh
#
# 前提:
#   - compositor が `NEXUS_DRM_HARDWARE_TRANSFORM=1` 付きで DRM 起動済み
#     (opt-in なしだと transform 変更は `failed` になる = software fallback)
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - `python3` が使える (JSON の判定用)
#   - `fake-output-mgmt` の client binary が実機にある
#     (`cargo build --release --features drm --example fake-output-mgmt`)
#     環境変数 NEXUS_OUTPUT_MGMT_BIN で上書きできる
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. compositor が hardware transform を有効にしている (opt-in 済み)
#   2. `wlr-output-management-v1` の Test が `succeeded` になる
#   3. Apply が `succeeded` になり、head の transform が新しい値へ更新される
#   4. 出力の logical size が post-transform へ変わる
#      (90/270度では幅高が入れ替わる。`GET /api/outputs`)
#   5. 元の transform へ戻せる (revert可能。恒久的な状態変更を残さない)
#   6. 復元後に出力サイズが元へ戻る
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
LOG="${NEXUS_COMPOSITOR_LOG:-/tmp/nexus-device-compositor.log}"
STATE="$(mktemp /tmp/nexus-device-transform-XXXXXX.state)"
CLIENT_LOG="$(mktemp /tmp/nexus-device-transform-XXXXXX.log)"
READBACK_LOG="$(mktemp /tmp/nexus-device-transform-XXXXXX.readback)"
READBACK_STATE="$(mktemp /tmp/nexus-device-transform-XXXXXX.readback.state)"
OBSERVED="$(mktemp /tmp/nexus-device-transform-XXXXXX.observed)"
STOP_FILE="$(mktemp /tmp/nexus-device-transform-XXXXXX.stop)"
# 目標transform (90 / 180 / 270)。既定は90度。
TARGET_TRANSFORM="${NEXUS_TRANSFORM_TARGET:-90}"
# 対象のhead (active head の並びでの添字)。既定は先頭 (eDP)。
HEAD_INDEX="${NEXUS_TRANSFORM_HEAD_INDEX:-0}"
# 適用後・復元前の保持秒数 (この間だけ回転した状態で出力される)。
HOLD_SECS="${NEXUS_TRANSFORM_HOLD_SECS:-4}"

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

# 出力サイズを "WxH" で返す。引数に名前を渡すとその出力だけを見る。
# 見つからない場合は空文字。
output_size() {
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

# 目標transformの期待値 (post-transform の logical size)。
#   90 / 270 → 幅高が入れ替わる
#   180      → 幅高は不変
# 判定は「現在のサイズから期待サイズを計算」するので、source size が
# 縦横どちらでも対応できる。
expected_size() {
    local size="$1"
    local w="${size%x*}"
    local h="${size#*x}"
    case "$TARGET_TRANSFORM" in
        90 | 270) echo "${h}x${w}" ;;
        180) echo "$size" ;;
        *) echo "" ;;
    esac
}

echo "=== monitor transform change (D-3) ==="

CLIENT="$(find_client)" || {
    ng "fake-output-mgmt client binary is missing (build: cargo build --release --features drm --example fake-output-mgmt)"
    echo "SOME FAILED"
    exit 1
}

echo "--- 1) the compositor enables the hardware transform opt-in ---"
if [ -f "$LOG" ] && grep -aq 'hardware output transform enabled' "$LOG"; then
    ok "the compositor logs the hardware transform opt-in"
else
    ng "the compositor enables NEXUS_DRM_HARDWARE_TRANSFORM (log=$LOG)"
fi

# 対象のhead名を先に読む。
echo "--- read the advertised heads ---"
if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}" \
    FAKE_OUTPUT_MGMT_STATE="$READBACK_STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=readback \
    "$CLIENT" >"$READBACK_LOG" 2>&1; then
    ok "the compositor advertises the output heads"
else
    ng "the head readback client failed"
    cat "$READBACK_LOG" 2>/dev/null || true
fi
HEAD_NAME="$(readback_head_name "$READBACK_LOG")"
if [ -z "$HEAD_NAME" ]; then
    ng "the target head name could not be resolved (index=$HEAD_INDEX)"
    HEAD_NAME=""
fi

SIZE_BEFORE="$(output_size "$HEAD_NAME")"
echo "head index=$HEAD_INDEX name=$HEAD_NAME target=$TARGET_TRANSFORM"
echo "output size before: ${SIZE_BEFORE:-unknown}"
EXPECTED_SIZE="$(expected_size "$SIZE_BEFORE")"

echo "--- 2/3/4/5/6) test/apply/restore the transform ---"
rm -f "$STATE" "$OBSERVED"
: >"$OBSERVED"
rm -f "$STOP_FILE"
# 適用中・復元前の出力をAPIで観測するため、並行してサイズを採取する。
(
    while [ ! -f "$STOP_FILE" ]; do
        size="$(output_size "$HEAD_NAME")"
        if [ -n "$size" ]; then
            echo "$size" >>"$OBSERVED"
        fi
        sleep 0.2
    done
) >/dev/null 2>&1 &
POLLER=$!

if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}" \
    FAKE_OUTPUT_MGMT_STATE="$STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=transform \
    FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded \
    FAKE_OUTPUT_MGMT_TRANSFORM_TARGET="$TARGET_TRANSFORM" \
    FAKE_OUTPUT_MGMT_TRANSFORM_RESTORE=1 \
    FAKE_OUTPUT_MGMT_TRANSFORM_HEAD_INDEX="$HEAD_INDEX" \
    FAKE_OUTPUT_MGMT_TRANSFORM_HOLD_SECS="$HOLD_SECS" \
    "$CLIENT" >"$CLIENT_LOG" 2>&1; then
    ok "the transform change client completed (succeeded)"
else
    ng "the transform change client failed"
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

if grep -q '^transform_changed=true$' "$STATE" 2>/dev/null; then
    ok "the head transform changed to the requested value"
else
    ng "the head transform changed to the requested value"
fi

# 適用されたtransform値が目標と一致するか (wl_output.transform のenum値:
# normal=0, 90=1, 180=2, 270=3)。
APPLIED_TRANSFORM="$(grep '^applied_transform=' "$STATE" 2>/dev/null | head -n1 | cut -d= -f2)"
case "$TARGET_TRANSFORM" in
    normal) EXPECTED_TRANSFORM=0 ;;
    90) EXPECTED_TRANSFORM=1 ;;
    180) EXPECTED_TRANSFORM=2 ;;
    270) EXPECTED_TRANSFORM=3 ;;
    *) EXPECTED_TRANSFORM="" ;;
esac
if [ -n "$EXPECTED_TRANSFORM" ] && [ "$APPLIED_TRANSFORM" = "$EXPECTED_TRANSFORM" ]; then
    ok "the head transform is $APPLIED_TRANSFORM (expected $EXPECTED_TRANSFORM)"
else
    ng "the head transform is $APPLIED_TRANSFORM (expected $EXPECTED_TRANSFORM)"
fi

if [ -n "$EXPECTED_SIZE" ] && [ -n "$SIZE_BEFORE" ]; then
    if grep -qx "$EXPECTED_SIZE" "$OBSERVED"; then
        ok "the output logical size changed to $EXPECTED_SIZE while the transform was active"
    else
        ng "the output logical size changed to $EXPECTED_SIZE while the transform was active (observed: $(sort -u "$OBSERVED" | tr '\n' ' '))"
    fi
else
    skip "the expected post-transform size could not be computed (before=$SIZE_BEFORE target=$TARGET_TRANSFORM)"
fi

if grep -q '^restored=true$' "$STATE" 2>/dev/null; then
    ok "the previous transform can be restored"
else
    ng "the previous transform can be restored"
fi

SIZE_AFTER="$(output_size "$HEAD_NAME")"
if [ -n "$SIZE_BEFORE" ] && [ "$SIZE_BEFORE" = "$SIZE_AFTER" ]; then
    ok "the output size is back to the original ($SIZE_AFTER)"
else
    ng "the output size is back to the original ($SIZE_BEFORE -> $SIZE_AFTER)"
fi

if [ -f "$LOG" ] && grep -aq 'output transform succeeded' "$LOG"; then
    ok "the compositor logs the successful output transform"
    grep -a 'output transform succeeded' "$LOG" | tail -n1
else
    ng "the compositor logs the successful output transform (log=$LOG)"
fi

rm -f "$STATE" "$CLIENT_LOG" "$READBACK_LOG" "$READBACK_STATE" "$OBSERVED" "$STOP_FILE"

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
