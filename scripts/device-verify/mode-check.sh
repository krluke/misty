#!/usr/bin/env bash
# nexus-device-mode-check — 実機で DRM hardware mode set (D-1) を客観検証する
#
#   bash scripts/device-verify/mode-check.sh
#
# 前提:
#   - compositor が `NEXUS_DRM_HARDWARE_MODESET=1` 付きで DRM 起動済み
#     (opt-in なしだと mode 変更は `failed` になる = software fallback)
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - `python3` が使える (JSON の判定用)
#   - `fake-output-mgmt` の client binary が実機にある
#     (`cargo build --release --features drm --example fake-output-mgmt`)
#     環境変数 NEXUS_OUTPUT_MGMT_BIN で上書きできる
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. compositor が hardware mode set を有効にしている (opt-in 済み)
#   2. `wlr-output-management-v1` の Test が `succeeded` になる
#      (connector が持つmodeへの変更が受理される)
#   3. Apply が `succeeded` になり、current mode が新しいmodeへ更新される
#      (kernel の atomic commit が通る = 実mode切替)
#   4. 変更後の出力サイズが実際に変わる (`GET /api/outputs`)
#   5. 元のmodeへ戻せる (revert可能。恒久的な状態変更を残さない)
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
LOG="${NEXUS_COMPOSITOR_LOG:-/tmp/nexus-device-compositor.log}"
STATE="$(mktemp /tmp/nexus-device-mode-XXXXXX.state)"
CLIENT_LOG="$(mktemp /tmp/nexus-device-mode-XXXXXX.log)"
# 目標modeのサイズ (connector が持つmodeに存在すること)。
# 空なら「現在以外の最初の広告mode」を使う。
TARGET_MODE="${NEXUS_MODE_TARGET:-}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}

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

# 出力サイズ (先頭出力) を "WxH" で返す。
output_size() {
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null \
        | python3 -c 'import json,sys; o=(json.load(sys.stdin) or [{}])[0]; print("%sx%s" % (o.get("w",0), o.get("h",0)))' 2>/dev/null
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
    ng "the compositor enables NEXUS_DRM_HARDWARE_MODESET (log=$LOG)"
fi

SIZE_BEFORE="$(output_size)"
echo "output size before: ${SIZE_BEFORE:-unknown}"

echo "--- 2/3/4/5) test/apply/restore the mode ---"
rm -f "$STATE"
if [ -n "$TARGET_MODE" ]; then
    export FAKE_OUTPUT_MGMT_MODE_TARGET="$TARGET_MODE"
fi
if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}" \
    FAKE_OUTPUT_MGMT_STATE="$STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=mode-change \
    FAKE_OUTPUT_MGMT_MODE_EXPECT=succeeded \
    FAKE_OUTPUT_MGMT_MODE_RESTORE=1 \
    "$CLIENT" >"$CLIENT_LOG" 2>&1; then
    ok "the mode change client completed (succeeded)"
else
    ng "the mode change client failed"
    cat "$STATE" 2>/dev/null || true
    cat "$CLIENT_LOG" 2>/dev/null || true
fi
cat "$STATE" 2>/dev/null || true
cat "$CLIENT_LOG" 2>/dev/null || true

if grep -q '^expected=succeeded$' "$STATE" 2>/dev/null; then
    ok "Test and Apply returned succeeded"
else
    ng "Test and Apply returned succeeded"
fi

ALTERNATE_SIZE="$(grep '^alternate_size=' "$STATE" 2>/dev/null | head -n1 | cut -d= -f2)"
CURRENT_SIZE="$(grep '^current_size=' "$STATE" 2>/dev/null | head -n1 | cut -d= -f2)"
if [ -n "$ALTERNATE_SIZE" ] && [ "$ALTERNATE_SIZE" != "$CURRENT_SIZE" ]; then
    ok "the applied mode has a different size ($CURRENT_SIZE -> $ALTERNATE_SIZE)"
else
    ng "the applied mode has a different size (current=$CURRENT_SIZE alternate=$ALTERNATE_SIZE)"
fi

if grep -q '^restored=true$' "$STATE" 2>/dev/null; then
    ok "the previous mode can be restored"
else
    ng "the previous mode can be restored"
fi

SIZE_AFTER="$(output_size)"
if [ -n "$SIZE_BEFORE" ] && [ "$SIZE_BEFORE" = "$SIZE_AFTER" ]; then
    ok "the output size is back to the original ($SIZE_AFTER)"
else
    ng "the output size is back to the original ($SIZE_BEFORE -> $SIZE_AFTER)"
fi

if [ -f "$LOG" ] && grep -aq 'hardware mode set succeeded' "$LOG"; then
    ok "the compositor logs the successful hardware mode set"
else
    ng "the compositor logs the successful hardware mode set (log=$LOG)"
fi

rm -f "$STATE" "$CLIENT_LOG"

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
