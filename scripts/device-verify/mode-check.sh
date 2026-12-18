#!/usr/bin/env bash
# misty-device-mode-check — 実機で DRM hardware mode set (D-1) を客観検証する
#
#   bash scripts/device-verify/mode-check.sh
#
# 前提:
#   - compositor が `MISTY_DRM_HARDWARE_MODESET=1` 付きで DRM 起動済み
#     (opt-in なしだと mode 変更は `failed` になる = software fallback)
#   - bridge token が有効 (MISTY_TOKEN / MISTY_BASE で上書きできる)
#   - `python3` が使える (JSON の判定用)
#   - `fake-output-mgmt` の client binary が実機にある
#     (`cargo build --release --features drm --example fake-output-mgmt`)
#     環境変数 MISTY_OUTPUT_MGMT_BIN で上書きできる
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. compositor が hardware mode set を有効にしている (opt-in 済み)
#   2. `wlr-output-management-v1` の Test が `succeeded` になる
#      (connector が持つmodeへの変更が受理される)
#   3. Apply が `succeeded` になり、current mode が別のmodeへ更新される
#      (mode identity の変化。解像度が同じでもrefreshが違うmodeは別)
#   4. 適用されたmodeのサイズが広告したalternate modeと一致する
#   5. 出力サイズが実際に変わる (`GET /api/outputs`) — 解像度が変わる
#      alternate mode がある時だけ判定する
#   6. 元のmodeへ戻せる (revert可能。恒久的な状態変更を残さない)
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
LOG="${MISTY_COMPOSITOR_LOG:-/tmp/misty-device-compositor.log}"
STATE="$(mktemp /tmp/misty-device-mode-XXXXXX.state)"
CLIENT_LOG="$(mktemp /tmp/misty-device-mode-XXXXXX.log)"
READBACK_LOG="$(mktemp /tmp/misty-device-mode-XXXXXX.readback)"
READBACK_STATE="$(mktemp /tmp/misty-device-mode-XXXXXX.readback.state)"
OBSERVED="$(mktemp /tmp/misty-device-mode-XXXXXX.observed)"
STOP_FILE="$(mktemp /tmp/misty-device-mode-XXXXXX.stop)"
# 目標modeのサイズ (connector が持つmodeに存在すること)。
# 空なら「現在以外の最初の広告mode」を使う。
TARGET_MODE="${MISTY_MODE_TARGET:-}"
# 対象のhead (active head の並びでの添字)。既定は先頭 (eDP)。
HEAD_INDEX="${MISTY_MODE_HEAD_INDEX:-0}"
# 適用後・復元前の保持秒数 (この間だけ新しいmodeで出力される)。
HOLD_SECS="${MISTY_MODE_HOLD_SECS:-4}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}
skip() { echo "SKIP: $1"; }

# client binary の探索 (release → debug)。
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

# 出力サイズを "WxH" で返す。引数に名前を渡すとその出力だけを見る。
# 見つからない場合は空文字。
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

# readback出力から「N番目のactive headの名前」「現在のmodeサイズ」「最初の
# alternate modeサイズ」を取り出す。finished headは数えない。
readback_modes() {
    awk -v want="$HEAD_INDEX" '
    /^fake-output-mgmt: head=/ {
        finished = ($0 ~ / \(finished\)$/)
        if (!finished) {
            active++
            if (active == want + 1) {
                name = $0; sub(/^.*head=/, "", name); sub(/ \(finished\)$/, "", name)
                head = name
                target = 1
            }
        }
        next
    }
    /^fake-output-mgmt:   mode=/ {
        if (!target) next
        line = $0
        size = line; sub(/^.*mode=/, "", size)
        if (line ~ / current$/) {
            sub(/ current$/, "", size)
            if (current == "") current = size
        } else if (alternate == "") {
            alternate = size
        }
    }
    END { print head "\n" current "\n" alternate }
    ' "$1"
}

echo "=== DRM hardware mode set (D-1) ==="

CLIENT="$(find_client)" || {
    ng "fake-output-mgmt client binary is missing (build: cargo build --release --features drm --example fake-output-mgmt)"
    echo "SOME FAILED"
    exit 1
}

echo "--- 1) the compositor enables the hardware mode set opt-in ---"
if [ -f "$LOG" ] && grep -aq 'hardware mode set enabled' "$LOG"; then
    ok "the compositor logs the hardware mode set opt-in"
else
    ng "the compositor enables MISTY_DRM_HARDWARE_MODESET (log=$LOG)"
fi

# 広告されているmodeを先に読む (対象のalternate modeを確定する)。
echo "--- read the advertised modes ---"
if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}" \
    FAKE_OUTPUT_MGMT_STATE="$READBACK_STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=readback \
    "$CLIENT" >"$READBACK_LOG" 2>&1; then
    ok "the compositor advertises the output modes"
else
    ng "the mode readback client failed"
    cat "$READBACK_LOG" 2>/dev/null || true
fi
mapfile -t META < <(readback_modes "$READBACK_LOG")
HEAD_NAME="${META[0]:-}"
CURRENT_SIZE="${META[1]:-}"
ALTERNATE_SIZE="${META[2]:-}"
# 目標modeを明示した場合は、そのサイズを期待値にする (readbackの最初の
# alternate mode ではなく、clientが実際に適用するmode)。
if [ -n "$TARGET_MODE" ]; then
    ALTERNATE_SIZE="$TARGET_MODE"
fi
echo "head index=$HEAD_INDEX name=$HEAD_NAME current=$CURRENT_SIZE alternate=$ALTERNATE_SIZE"

SIZE_BEFORE="$(output_size "$HEAD_NAME")"
echo "output size before: ${SIZE_BEFORE:-unknown}"

echo "--- 2/3/4/5/6) test/apply/restore the mode ---"
rm -f "$STATE" "$OBSERVED"
: >"$OBSERVED"
rm -f "$STOP_FILE"
if [ -n "$TARGET_MODE" ]; then
    export FAKE_OUTPUT_MGMT_MODE_TARGET="$TARGET_MODE"
fi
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

if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}" \
    FAKE_OUTPUT_MGMT_STATE="$STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=mode-change \
    FAKE_OUTPUT_MGMT_MODE_EXPECT=succeeded \
    FAKE_OUTPUT_MGMT_MODE_RESTORE=1 \
    FAKE_OUTPUT_MGMT_MODE_HEAD_INDEX="$HEAD_INDEX" \
    FAKE_OUTPUT_MGMT_MODE_HOLD_SECS="$HOLD_SECS" \
    "$CLIENT" >"$CLIENT_LOG" 2>&1; then
    ok "the mode change client completed (succeeded)"
else
    ng "the mode change client failed"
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

if grep -q '^current_mode_changed=true$' "$STATE" 2>/dev/null; then
    ok "the current mode changed to another advertised mode"
else
    ng "the current mode changed to another advertised mode"
fi

APPLIED_SIZE="$(grep '^applied_size=' "$STATE" 2>/dev/null | head -n1 | cut -d= -f2)"
if [ -n "$ALTERNATE_SIZE" ] && [ "$APPLIED_SIZE" = "$ALTERNATE_SIZE" ]; then
    ok "the applied mode has the advertised alternate size ($APPLIED_SIZE)"
else
    ng "the applied mode has the advertised alternate size (alternate=$ALTERNATE_SIZE applied=$APPLIED_SIZE)"
fi

if [ -n "$ALTERNATE_SIZE" ] && [ "$ALTERNATE_SIZE" != "$CURRENT_SIZE" ]; then
    if grep -qx "$ALTERNATE_SIZE" "$OBSERVED"; then
        ok "the output size changed to $ALTERNATE_SIZE while the new mode was active"
    else
        ng "the output size changed to $ALTERNATE_SIZE while the new mode was active (observed: $(sort -u "$OBSERVED" | tr '\n' ' '))"
    fi
else
    skip "the alternate mode has the same size ($ALTERNATE_SIZE); the output size check does not apply"
fi

if grep -q '^restored=true$' "$STATE" 2>/dev/null; then
    ok "the previous mode can be restored"
else
    ng "the previous mode can be restored"
fi

SIZE_AFTER="$(output_size "$HEAD_NAME")"
if [ -n "$SIZE_BEFORE" ] && [ "$SIZE_BEFORE" = "$SIZE_AFTER" ]; then
    ok "the output size is back to the original ($SIZE_AFTER)"
else
    ng "the output size is back to the original ($SIZE_BEFORE -> $SIZE_AFTER)"
fi

if [ -f "$LOG" ] && grep -aq 'hardware mode set succeeded' "$LOG"; then
    ok "the compositor logs the successful hardware mode set"
    grep -a 'hardware mode set succeeded' "$LOG" | tail -n1
else
    ng "the compositor logs the successful hardware mode set (log=$LOG)"
fi

rm -f "$STATE" "$CLIENT_LOG" "$READBACK_LOG" "$READBACK_STATE" "$OBSERVED" "$STOP_FILE"

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
