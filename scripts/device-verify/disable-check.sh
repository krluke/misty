#!/usr/bin/env bash
# misty-device-disable-check — 実機で physical output disable (D-2) を客観検証する
#
#   bash scripts/device-verify/disable-check.sh
#
# 前提:
#   - compositor が `MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1` 付きで DRM 起動済み
#     (opt-in なしだと disable の Apply は `failed` になる = software fallback)
#   - bridge token が有効 (MISTY_TOKEN / MISTY_BASE で上書きできる)
#   - `python3` が使える (JSON の判定用)
#   - `fake-output-mgmt` の client binary が実機にある
#     (`cargo build --release --features drm --example fake-output-mgmt`)
#     環境変数 MISTY_OUTPUT_MGMT_BIN で上書きできる
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. compositor が physical output disable を有効にしている (opt-in 済み)
#   2. disable の Apply が `succeeded` になり、対象headの enabled が 0 になる
#   3. 対象出力の `wl_output` global が Wayland から消える
#   4. `GET /api/outputs` に対象出力が含まれない
#   5. 再 enable の Apply が `succeeded` になり、headの enabled が 1 へ戻る
#   6. `wl_output` global と `GET /api/outputs` の出力が復活する
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
LOG="${MISTY_COMPOSITOR_LOG:-/tmp/misty-device-compositor.log}"
STATE="$(mktemp /tmp/misty-device-disable-XXXXXX.state)"
ENABLE_STATE="$(mktemp /tmp/misty-device-disable-XXXXXX.enable.state)"
CLIENT_LOG="$(mktemp /tmp/misty-device-disable-XXXXXX.log)"
ENABLE_LOG="$(mktemp /tmp/misty-device-disable-XXXXXX.enable.log)"
READBACK_LOG="$(mktemp /tmp/misty-device-disable-XXXXXX.readback)"
READBACK_STATE="$(mktemp /tmp/misty-device-disable-XXXXXX.readback.state)"
# 対象のhead (active head の並びでの添字)。既定は先頭 (eDP)。
HEAD_INDEX="${MISTY_DISABLE_HEAD_INDEX:-0}"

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

echo "=== physical output disable (D-2) ==="

CLIENT="$(find_client)" || {
    ng "fake-output-mgmt client binary is missing (build: cargo build --release --features drm --example fake-output-mgmt)"
    echo "SOME FAILED"
    exit 1
}

echo "--- 1) the compositor enables the physical output disable opt-in ---"
if [ -f "$LOG" ] && grep -aq 'physical output disable enabled' "$LOG"; then
    ok "the compositor logs the physical output disable opt-in"
else
    ng "the compositor enables MISTY_DRM_PHYSICAL_OUTPUT_DISABLE (log=$LOG)"
fi

# 対象のhead名を先に読む。
echo "--- read the advertised heads ---"
if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}" \
    FAKE_OUTPUT_MGMT_STATE="$READBACK_STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=readback \
    "$CLIENT" >"$READBACK_LOG" 2>&1; then
    ok "the compositor advertises the output heads"
else
    ng "the head readback client failed"
    cat "$READBACK_LOG" 2>/dev/null || true
fi
HEAD_NAME="$(readback_head_name "$READBACK_LOG")"
echo "head index=$HEAD_INDEX name=$HEAD_NAME"

NAMES_BEFORE="$(output_names)"
echo "outputs before: ${NAMES_BEFORE:-unknown}"

if [ -z "$HEAD_NAME" ]; then
    ng "the target head name could not be resolved"
    rm -f "$STATE" "$CLIENT_LOG" "$READBACK_LOG" "$READBACK_STATE"
    echo "SOME FAILED"
    exit 1
fi

echo "--- 2/3/4) disable the output ---"
rm -f "$STATE"
if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}" \
    FAKE_OUTPUT_MGMT_STATE="$STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=disable \
    FAKE_OUTPUT_MGMT_DISABLE_PHASE=disable \
    FAKE_OUTPUT_MGMT_DISABLE_HEAD_INDEX="$HEAD_INDEX" \
    "$CLIENT" >"$CLIENT_LOG" 2>&1; then
    ok "the disable client completed (succeeded)"
else
    ng "the disable client failed"
fi
cat "$STATE" 2>/dev/null || true
cat "$CLIENT_LOG" 2>/dev/null || true

if grep -q '^outcomes=succeeded$' "$STATE" 2>/dev/null; then
    ok "the disable Apply returned succeeded"
else
    ng "the disable Apply returned succeeded"
fi

if grep -q '^disabled_enabled=false$' "$STATE" 2>/dev/null; then
    ok "the disabled head reports enabled=0"
else
    ng "the disabled head reports enabled=0"
fi

if grep -q '^wl_output_removed=true$' "$STATE" 2>/dev/null; then
    ok "the wl_output global disappeared from Wayland"
else
    ng "the wl_output global disappeared from Wayland"
fi

NAMES_DISABLED="$(output_names)"
echo "outputs while disabled: ${NAMES_DISABLED:-unknown}"
case ",$NAMES_DISABLED," in
    *",$HEAD_NAME,"*)
        ng "the disabled output disappeared from /api/outputs"
        ;;
    *)
        ok "the disabled output disappeared from /api/outputs"
        ;;
esac

echo "--- 5/6) re-enable the output ---"
rm -f "$ENABLE_STATE"
if WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}" \
    FAKE_OUTPUT_MGMT_STATE="$ENABLE_STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=disable \
    FAKE_OUTPUT_MGMT_DISABLE_PHASE=enable \
    FAKE_OUTPUT_MGMT_DISABLE_HEAD_INDEX="$HEAD_INDEX" \
    "$CLIENT" >"$ENABLE_LOG" 2>&1; then
    ok "the re-enable client completed (succeeded)"
else
    ng "the re-enable client failed"
fi
cat "$ENABLE_STATE" 2>/dev/null || true
cat "$ENABLE_LOG" 2>/dev/null || true

if grep -q '^outcomes=succeeded$' "$ENABLE_STATE" 2>/dev/null; then
    ok "the re-enable Apply returned succeeded"
else
    ng "the re-enable Apply returned succeeded"
fi

if grep -q '^reenabled_enabled=true$' "$ENABLE_STATE" 2>/dev/null; then
    ok "the re-enabled head reports enabled=1"
else
    ng "the re-enabled head reports enabled=1"
fi

if grep -q '^wl_output_restored=true$' "$ENABLE_STATE" 2>/dev/null; then
    ok "the wl_output global came back to Wayland"
else
    ng "the wl_output global came back to Wayland"
fi

NAMES_AFTER="$(output_names)"
echo "outputs after: ${NAMES_AFTER:-unknown}"
case ",$NAMES_AFTER," in
    *",$HEAD_NAME,"*)
        ok "the re-enabled output returned to /api/outputs"
        ;;
    *)
        ng "the re-enabled output returned to /api/outputs"
        ;;
esac

if [ -n "$NAMES_BEFORE" ] && [ "$NAMES_BEFORE" = "$NAMES_AFTER" ]; then
    ok "the output set is back to the original ($NAMES_AFTER)"
else
    ng "the output set is back to the original ($NAMES_BEFORE -> $NAMES_AFTER)"
fi

if [ -f "$LOG" ] && grep -aq 'output .* disabled (connector stopped)' "$LOG"; then
    ok "the compositor logs the physical connector stop"
    grep -a 'disabled (connector stopped)' "$LOG" | tail -n1
else
    ng "the compositor logs the physical connector stop (log=$LOG)"
fi

rm -f "$STATE" "$ENABLE_STATE" "$CLIENT_LOG" "$ENABLE_LOG" "$READBACK_LOG" "$READBACK_STATE"

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
