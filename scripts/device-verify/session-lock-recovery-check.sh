#!/usr/bin/env bash
# misty-device-session-lock-recovery-check — 実機で session-lock secure recovery
# (D-4 / takeover) を客観検証する
#
#   bash scripts/device-verify/session-lock-recovery-check.sh
#
# 前提:
#   - compositor が DRM backend で起動済み (--features drm の release build)。
#     `locked` event は physical present を要するため、DRM (vblank) でないと
#     deadline で `finished` になる。
#   - allowlist が設定済み:
#       MISTY_SESSION_LOCK_CLIENTS=<fake-session-lock>,<fake-session-lock-recovery>
#       MISTY_SESSION_LOCK_RECOVERY_CLIENTS=<fake-session-lock-recovery>
#     (未設定なら fail-closed で recovery client は引き継げない)
#   - bridge token が有効 (MISTY_TOKEN / MISTY_BASE で上書きできる)
#   - `python3` が使える (JSON の判定用)
#   - client binary が実機にある
#     (`cargo build --release --features drm --example fake-session-lock
#       --example fake-session-lock-recovery`)
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. primary owner で lock できる (owner=primary / locked=true)
#   2. primary owner の死亡後も session は locked のまま維持され、引き継ぎが
#      募集される (recovery_available=true)
#   3. recovery client が owner を引き継げる (owner=recovery / generation>=1 /
#      recovery_available=false)
#   4. recovery client の切断でも session は unlock されない (locked=true /
#      recovery_available=true へ戻る)
#   5. 正しい token で recovery client が unlock できる
#      (locked=false / owner=none)
#   6. 誤った token では unlock されない (locked=true)
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}"
LOG="${MISTY_COMPOSITOR_LOG:-/tmp/misty-device-compositor.log}"
STATE="$(mktemp /tmp/misty-device-session-recovery-XXXXXX.state)"
WRONG_STATE="$(mktemp /tmp/misty-device-session-recovery-wrong-XXXXXX.state)"
LOCK_LOG="$(mktemp /tmp/misty-device-session-lock-XXXXXX.log)"
RECOVERY_LOG="$(mktemp /tmp/misty-device-session-recovery-XXXXXX.log)"
# 正しいtoken。既定は client 側の token file
# (`~/.config/misty/recovery.token`) に委譲する。
RECOVERY_TOKEN="${MISTY_RECOVERY_TOKEN:-}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}
skip() { echo "SKIP: $1"; }

# client binary の探索 (release → debug)。
find_client() {
    local name="$1"
    if [ -n "${2:-}" ] && [ -x "${2}" ]; then
        echo "${2}"
        return 0
    fi
    local root
    root="$(cd "$(dirname "$0")/../.." && pwd)"
    local candidate
    for candidate in \
        "$root/target/release/examples/$name" \
        "$root/target/debug/examples/$name"; do
        if [ -x "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

# /api/stats/frame のスナップショット。token 無しでも読めるが、認証経路を
# そのまま使うため token を付ける。
stats() {
    curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$BASE/api/stats/frame" 2>/dev/null
}

# snapshot を python で評価する。条件は引数の python 式。
snapshot_matches() {
    echo "$1" | python3 -c "
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    sys.exit(1)
sys.exit(0 if ($2) else 1)
" 2>/dev/null
}

# snapshot が条件を満たすまで待つ (既定10秒)。
wait_for_snapshot() {
    local expr="$1"
    local timeout="${2:-10}"
    local deadline=$((SECONDS + timeout))
    local snapshot=""
    while [ "$SECONDS" -lt "$deadline" ]; do
        snapshot="$(stats)"
        if snapshot_matches "$snapshot" "$expr"; then
            echo "$snapshot"
            return 0
        fi
        sleep 0.1
    done
    echo "$snapshot"
    return 1
}

echo "=== session-lock secure recovery / takeover (D-4) ==="

# 前置確認: このスクリプトは「session が unlocked の状態」から始める。
# 既にlockedだと primary owner が `finished` を受けて判定できない。
SNAPSHOT="$(stats)"
if ! snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is False'; then
    ng "the session must be unlocked before running this check ($SNAPSHOT)"
    echo "  (別clientがlockしたままか、引き継ぎ可能なownerがいない状態)"
    echo "SOME FAILED"
    exit 1
fi

LOCK_CLIENT="$(find_client fake-session-lock "${MISTY_SESSION_LOCK_BIN:-}")" || {
    ng "fake-session-lock client binary is missing (build: cargo build --release --features drm --example fake-session-lock)"
    echo "SOME FAILED"
    exit 1
}
RECOVERY_CLIENT="$(find_client fake-session-lock-recovery "${MISTY_SESSION_LOCK_RECOVERY_BIN:-}")" || {
    ng "fake-session-lock-recovery client binary is missing (build: cargo build --release --features drm --example fake-session-lock-recovery)"
    echo "SOME FAILED"
    exit 1
}

# primary owner の token 設定は不要 (recovery client だけが認証する)。
echo "--- 1) primary owner locks the session ---"
WAYLAND_DISPLAY="$WAYLAND_DISPLAY" FAKE_SESSION_LOCK_STATE="$STATE" \
    "$LOCK_CLIENT" >"$LOCK_LOG" 2>&1 &
LOCK_PID=$!
SNAPSHOT="$(wait_for_snapshot \
    'd.get("session_locked") is True and d.get("session_lock_confirmed") is True and d.get("session_lock_owner") == "primary"')"
if snapshot_matches "$SNAPSHOT" \
    'd.get("session_locked") is True and d.get("session_lock_owner") == "primary"'; then
    ok "the primary owner locked the session (owner=primary)"
else
    ng "the primary owner could not lock the session ($SNAPSHOT)"
    cat "$STATE" 2>/dev/null || true
    cat "$LOCK_LOG" 2>/dev/null || true
    kill "$LOCK_PID" 2>/dev/null || true
    rm -f "$STATE" "$WRONG_STATE" "$LOCK_LOG" "$RECOVERY_LOG"
    echo "SOME FAILED"
    exit 1
fi

echo "--- 2) the dead owner keeps the session locked and exposes the takeover ---"
kill -9 "$LOCK_PID" 2>/dev/null || true
wait "$LOCK_PID" 2>/dev/null || true
SNAPSHOT="$(wait_for_snapshot \
    'd.get("session_locked") is True and d.get("session_lock_confirmed") is True and d.get("session_lock_recovery_available") is True')"
if snapshot_matches "$SNAPSHOT" \
    'd.get("session_locked") is True and d.get("session_lock_recovery_available") is True'; then
    ok "the session stays locked and the takeover becomes available"
else
    ng "the takeover is not available after the owner died ($SNAPSHOT)"
    tail -n 30 "$LOG" 2>/dev/null || true
fi

echo "--- 3) the recovery client takes over the dead owner ---"
rm -f "$STATE"
WAYLAND_DISPLAY="$WAYLAND_DISPLAY" MISTY_RECOVERY_STATE="$STATE" \
MISTY_RECOVERY_SCRIPT=hold MISTY_RECOVERY_TIMEOUT_SECONDS=25 \
    "$RECOVERY_CLIENT" >"$RECOVERY_LOG" 2>&1 &
RECOVERY_PID=$!
SNAPSHOT=""
DEADLINE=$((SECONDS + 20))
while [ "$SECONDS" -lt "$DEADLINE" ]; do
    SNAPSHOT="$(stats)"
    if grep -q '^status=locked$' "$STATE" 2>/dev/null && \
        snapshot_matches "$SNAPSHOT" \
        'd.get("session_lock_owner") == "recovery" and d.get("session_lock_recovery_available") is False and d.get("session_lock_owner_generation") >= 1'; then
        break
    fi
    sleep 0.1
done
if snapshot_matches "$SNAPSHOT" \
    'd.get("session_lock_owner") == "recovery" and d.get("session_lock_recovery_available") is False and d.get("session_lock_owner_generation") >= 1'; then
    ok "the recovery client took over the dead owner (owner=recovery)"
else
    ng "the recovery client could not take over the dead owner ($SNAPSHOT)"
    cat "$STATE" 2>/dev/null || true
    cat "$RECOVERY_LOG" 2>/dev/null || true
fi

echo "--- 4) a recovery client disconnect does not unlock the session ---"
kill "$RECOVERY_PID" 2>/dev/null || true
wait "$RECOVERY_PID" 2>/dev/null || true
SNAPSHOT="$(wait_for_snapshot \
    'd.get("session_locked") is True and d.get("session_lock_recovery_available") is True')"
if snapshot_matches "$SNAPSHOT" \
    'd.get("session_locked") is True and d.get("session_lock_recovery_available") is True'; then
    ok "the session stays locked after the recovery client disconnected"
else
    ng "the session was unlocked after the recovery client disconnected ($SNAPSHOT)"
fi

echo "--- 5) the correct token unlocks the session through the takeover ---"
rm -f "$STATE"
if [ -n "$RECOVERY_TOKEN" ]; then
    MISTY_RECOVERY_TOKEN="$RECOVERY_TOKEN" \
        WAYLAND_DISPLAY="$WAYLAND_DISPLAY" MISTY_RECOVERY_STATE="$STATE" \
        MISTY_RECOVERY_SCRIPT=unlock \
        "$RECOVERY_CLIENT" >"$RECOVERY_LOG" 2>&1
else
    WAYLAND_DISPLAY="$WAYLAND_DISPLAY" MISTY_RECOVERY_STATE="$STATE" \
    MISTY_RECOVERY_SCRIPT=unlock \
        "$RECOVERY_CLIENT" >"$RECOVERY_LOG" 2>&1
fi
RECOVERY_RC=$?
SNAPSHOT="$(wait_for_snapshot \
    'd.get("session_locked") is False and d.get("session_lock_confirmed") is False and d.get("session_lock_owner") == "none"')"
if [ "$RECOVERY_RC" -eq 0 ] && \
    snapshot_matches "$SNAPSHOT" \
    'd.get("session_locked") is False and d.get("session_lock_owner") == "none"'; then
    ok "the takeover unlocked the session"
else
    ng "the takeover could not unlock the session (rc=$RECOVERY_RC, $SNAPSHOT)"
    cat "$STATE" 2>/dev/null || true
    cat "$RECOVERY_LOG" 2>/dev/null || true
fi

echo "--- 6) a wrong token does not unlock the session ---"
# 誤token判定のために、もう一度 primary で lock する。
WAYLAND_DISPLAY="$WAYLAND_DISPLAY" FAKE_SESSION_LOCK_STATE="$STATE" \
    "$LOCK_CLIENT" >"$LOCK_LOG" 2>&1 &
LOCK_PID=$!
wait_for_snapshot 'd.get("session_locked") is True' >/dev/null
kill -9 "$LOCK_PID" 2>/dev/null || true
wait "$LOCK_PID" 2>/dev/null || true
wait_for_snapshot 'd.get("session_lock_recovery_available") is True' >/dev/null
rm -f "$WRONG_STATE"
MISTY_RECOVERY_TOKEN="wrong-token-for-device-check" \
WAYLAND_DISPLAY="$WAYLAND_DISPLAY" MISTY_RECOVERY_STATE="$WRONG_STATE" \
MISTY_RECOVERY_SCRIPT=wrong \
    "$RECOVERY_CLIENT" >"$RECOVERY_LOG" 2>&1
WRONG_RC=$?
SNAPSHOT="$(wait_for_snapshot 'd.get("session_locked") is True')"
if [ "$WRONG_RC" -eq 0 ] && \
    grep -q '^status=rejected$' "$WRONG_STATE" 2>/dev/null && \
    snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is True'; then
    ok "the wrong token was rejected and the session stayed locked"
else
    ng "the wrong token was not rejected (rc=$WRONG_RC, $SNAPSHOT)"
    cat "$WRONG_STATE" 2>/dev/null || true
    cat "$RECOVERY_LOG" 2>/dev/null || true
fi

# 最後に session を通常状態へ戻す (恒久的な状態変更を残さない)。
echo "--- cleanup: restore the unlocked state ---"
if ! snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is False'; then
    rm -f "$STATE"
    WAYLAND_DISPLAY="$WAYLAND_DISPLAY" MISTY_RECOVERY_STATE="$STATE" \
    MISTY_RECOVERY_SCRIPT=unlock \
        "$RECOVERY_CLIENT" >"$RECOVERY_LOG" 2>&1
    wait_for_snapshot 'd.get("session_locked") is False' >/dev/null
fi

rm -f "$STATE" "$WRONG_STATE" "$LOCK_LOG" "$RECOVERY_LOG"

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
