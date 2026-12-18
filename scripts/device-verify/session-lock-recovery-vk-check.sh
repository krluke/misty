#!/usr/bin/env bash
# misty-device-session-lock-recovery-vk-check — session-lock secure recovery (D-4) の
# **token 入力** を、virtual-keyboard 経路で **人手なし** に検証する。
#
#   bash scripts/device-verify/session-lock-recovery-vk-check.sh
#
# # 別の compositor / socket を使う場合
#   MISTY_BASE=http://127.0.0.1:3940 WAYLAND_DISPLAY=wayland-misty-0 \
#     bash scripts/device-verify/session-lock-recovery-vk-check.sh
#
# 【このスクリプトが行うこと】
#
#   1. `fake-ime` の virtual keyboard (`zwp_virtual_keyboard_v1`) を起動する。
#   2. primary owner (`fake-session-lock`) で session を lock させる。この
#      client は lock 確定後にプロセス終了するので **owner 死亡** になる。
#   3. recovery client (`fake-session-lock-recovery`) を **対話モード** で
#      起動し、Compositor に owner を引き継がせる。
#   4. virtual keyboard で **token + 余分な1文字** を入力する。
#   5. Backspace で余分な1文字を削除する → 文字数が **減る** ことを確認。
#   6. Enter で認証する → 文字数が **増えない** ことを確認 ＋ unlock。
#
# 【なぜ virtual keyboard を使うのか】
#
# 実キーボードは自動注入できない (実機の `/dev/uinput` は root 専用)。
# `zwp_virtual_keyboard_v1` なら **実 key event と同じ evdev keycode** を
# 送れるので、keymap 解決 (evdev→xkb の +8、Shift の保持) まで含めて
# **本物の key event** として検証できる。
#
# 【前提】
#
#   - compositor が **DRM backend** で起動済み (--features drm の release build)。
#   - allowlist が設定済み:
#       MISTY_SESSION_LOCK_CLIENTS=<fake-session-lock>,<fake-session-lock-recovery>
#       MISTY_SESSION_LOCK_RECOVERY_CLIENTS=<fake-session-lock-recovery>
#   - **virtual keyboard を使うため**、compositor の起動時に
#       MISTY_IME_CLIENTS=<fake-ime>
#     が必要 (未設定だと `zwp_virtual_keyboard_manager_v1` が広告されない)。
#   - client binary が実機にある:
#       cargo build --release --features drm --example fake-session-lock \
#         --example fake-session-lock-recovery --example fake-ime
#
# 【注意】
#
#   - allowlist は **canonical path + device/inode** で解決されるため、
#     client binary を **rebuild したら compositor を起動し直す** こと
#     (古い inode のままだと global が広告されない)。
#   - 最後に session は unlocked へ戻る (恒久的な状態変更を残さない)。
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}"
export WAYLAND_DISPLAY
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
# 大文字を含む token (Shift の保持も検証する)。
RECOVERY_TOKEN="${MISTY_RECOVERY_TOKEN:-Device-Vk-Token-2026}"

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
IME_CONTROL="$(mktemp /tmp/misty-vk-ime-XXXXXX.control)"
IME_STATE="$(mktemp /tmp/misty-vk-ime-XXXXXX.state)"
IME_LOG="$(mktemp /tmp/misty-vk-ime-XXXXXX.log)"
RECOVERY_STATE="$(mktemp /tmp/misty-vk-recovery-XXXXXX.state)"
RECOVERY_LOG="$(mktemp /tmp/misty-vk-recovery-XXXXXX.log)"
PRIMARY_LOG="$(mktemp /tmp/misty-vk-primary-XXXXXX.log)"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}

# client binary の探索 (release → debug)。
find_client() {
    local name="$1"
    local root="$ROOT"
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

stats() {
    curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$BASE/api/stats/frame" 2>/dev/null
}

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

echo "==========================================================="
echo " session-lock recovery の token 入力を virtual keyboard で検証"
echo "==========================================================="
echo "Compositor    : $BASE (socket=$WAYLAND_DISPLAY)"
echo "Recovery token: $RECOVERY_TOKEN"
echo

# --- 前提チェック -------------------------------------------------------
if ! stats >/dev/null 2>&1; then
    ng "compositor が応答しません ($BASE/api/stats/frame)"
    echo "  まず DRM backend で compositor を起動してください。"
    echo "SOME FAILED"
    exit 1
fi
ok "compositor が応答している"

IME_BIN="$(find_client fake-ime)" || {
    ng "fake-ime client binary がありません"
    echo "  cargo build --release --features drm --example fake-ime"
    echo "SOME FAILED"
    exit 1
}
LOCK_BIN="$(find_client fake-session-lock)" || {
    ng "fake-session-lock client binary がありません"
    echo "  cargo build --release --features drm --example fake-session-lock"
    echo "SOME FAILED"
    exit 1
}
RECOVERY_BIN="$(find_client fake-session-lock-recovery)" || {
    ng "fake-session-lock-recovery client binary がありません"
    echo "  cargo build --release --features drm --example fake-session-lock-recovery"
    echo "SOME FAILED"
    exit 1
}
ok "client binary がある"

# --- 1) virtual keyboard クライアントを起動 ---------------------------
FAKE_IME_VIRTUAL_KEYBOARD=1 FAKE_IME_CONTROL="$IME_CONTROL" FAKE_IME_STATE="$IME_STATE" \
    "$IME_BIN" >"$IME_LOG" 2>&1 &
IME_PID=$!
vk_ready=0
for _ in $(seq 1 100); do
    if grep -aq 'virtual-keyboard-created' "$IME_STATE" 2>/dev/null; then
        vk_ready=1
        break
    fi
    sleep 0.1
done
if [ "$vk_ready" -eq 1 ]; then
    ok "virtual keyboard クライアントが起動した"
else
    ng "virtual keyboard クライアントが起動しません"
    echo "  compositor の起動時に MISTY_IME_CLIENTS=<fake-ime の絶対path> が"
    echo "  必要です (未設定だと zwp_virtual_keyboard_manager_v1 が"
    echo "  広告されない)。client を rebuild した後は compositor の"
    echo "  起動し直しも必要です (allowlist は path+inode で解決される)。"
    cat "$IME_LOG" 2>/dev/null || true
    kill "$IME_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# --- 2) primary owner で lock して owner を死亡させる ------------------
"$LOCK_BIN" >"$PRIMARY_LOG" 2>&1
SNAPSHOT="$(wait_for_snapshot \
    'd.get("session_locked") is True and d.get("session_lock_owner") == "primary"' 10)"
if snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is True'; then
    ok "primary owner で session を lock した (owner=primary)"
else
    ng "primary owner で lock できません ($SNAPSHOT)"
    cat "$PRIMARY_LOG" 2>/dev/null || true
    kill "$IME_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi
SNAPSHOT="$(wait_for_snapshot 'd.get("session_lock_recovery_available") is True' 10)"
if snapshot_matches "$SNAPSHOT" 'd.get("session_lock_recovery_available") is True'; then
    ok "owner 死亡を検知し、引き継ぎを募集し始めた"
else
    ng "引き継ぎが募集されませんでした ($SNAPSHOT)"
    kill "$IME_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# --- 3) recovery client を対話モードで起動 ---------------------------
MISTY_RECOVERY_STATE="$RECOVERY_STATE" MISTY_RECOVERY_TOKEN="$RECOVERY_TOKEN" \
MISTY_RECOVERY_TIMEOUT_SECONDS=60 \
    "$RECOVERY_BIN" >"$RECOVERY_LOG" 2>&1 &
RECOVERY_PID=$!
owner=0
keymap=0
for _ in $(seq 1 200); do
    SNAPSHOT="$(stats)"
    if snapshot_matches "$SNAPSHOT" 'd.get("session_lock_owner") == "recovery"'; then
        owner=1
    fi
    if grep -q '^keymap=true$' "$RECOVERY_STATE" 2>/dev/null; then
        keymap=1
    fi
    if [ "$owner" -eq 1 ] && [ "$keymap" -eq 1 ]; then
        break
    fi
    sleep 0.1
done
if [ "$owner" -eq 1 ]; then
    ok "recovery client が owner を引き継いだ (owner=recovery)"
else
    ng "recovery client が owner を引き継げませんでした ($SNAPSHOT)"
    cat "$RECOVERY_LOG" 2>/dev/null || true
    kill "$RECOVERY_PID" "$IME_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi
if [ "$keymap" -eq 1 ]; then
    ok "recovery client が keyboard keymap を受け取った"
else
    ng "recovery client が keymap を受け取れませんでした"
    cat "$RECOVERY_STATE" "$RECOVERY_LOG" 2>/dev/null || true
    kill "$RECOVERY_PID" "$IME_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# --- 4) virtual keyboard で token を入力 ------------------------------
EXPECTED_LEN=${#RECOVERY_TOKEN}
printf '{"id":1,"command":"virtual-type","text":"%sX"}\n' "$RECOVERY_TOKEN" \
    >"$IME_CONTROL"
typed=0
for _ in $(seq 1 200); do
    typed="$(sed -n 's/^typed=//p' "$RECOVERY_STATE" 2>/dev/null | tail -1)"
    if [ "${typed:-0}" -ge "$((EXPECTED_LEN + 1))" ] 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if [ "${typed:-0}" -eq "$((EXPECTED_LEN + 1))" ] 2>/dev/null; then
    ok "token + 余分な1文字を入力できた (typed=$typed)"
else
    ng "token が入力できません (typed=$typed, expected=$((EXPECTED_LEN + 1)))"
    cat "$RECOVERY_STATE" "$RECOVERY_LOG" 2>/dev/null || true
    kill "$RECOVERY_PID" "$IME_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# Backspace (evdev 14) → 余分な1文字を削除 (文字数は増えない)。
printf '%s\n' '{"id":2,"command":"virtual-keys","keys":[14]}' >"$IME_CONTROL"
after=""
for _ in $(seq 1 100); do
    after="$(sed -n 's/^typed=//p' "$RECOVERY_STATE" 2>/dev/null | tail -1)"
    if [ "${after:-0}" -eq "$EXPECTED_LEN" ] 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if [ "${after:-0}" -eq "$EXPECTED_LEN" ] 2>/dev/null; then
    ok "Backspace が直前の1文字を削除した (typed=$after)"
else
    ng "Backspace が文字として数えられています (typed=$after, expected=$EXPECTED_LEN)"
    cat "$RECOVERY_STATE" "$RECOVERY_LOG" 2>/dev/null || true
    kill "$RECOVERY_PID" "$IME_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# Enter (evdev 28) → 文字数は変わらず、token が一致して unlock。
printf '%s\n' '{"id":3,"command":"virtual-keys","keys":[28]}' >"$IME_CONTROL"
rc=1
for _ in $(seq 1 200); do
    if ! kill -0 "$RECOVERY_PID" 2>/dev/null; then
        wait "$RECOVERY_PID" 2>/dev/null
        rc=$?
        break
    fi
    sleep 0.1
done
SNAPSHOT="$(wait_for_snapshot 'd.get("session_locked") is False' 10)"
if [ "$rc" -eq 0 ] && \
    grep -q '^status=unlocked$' "$RECOVERY_STATE" 2>/dev/null && \
    snapshot_matches "$SNAPSHOT" \
    'd.get("session_locked") is False and d.get("session_lock_owner") == "none"'; then
    ok "token 入力で unlock され、session が通常状態へ戻った"
else
    ng "token 入力で unlock されませんでした (rc=$rc, $SNAPSHOT)"
    cat "$RECOVERY_STATE" "$RECOVERY_LOG" 2>/dev/null || true
fi

echo
echo "--- recovery.state ---"
cat "$RECOVERY_STATE" 2>/dev/null || true
echo "--- recovery key trace (最後の12件) ---"
grep -a "recovery: key code=" "$RECOVERY_LOG" 2>/dev/null | tail -12 | cut -c1-120

kill "$RECOVERY_PID" "$IME_PID" 2>/dev/null || true
wait "$RECOVERY_PID" 2>/dev/null || true
wait "$IME_PID" 2>/dev/null || true
rm -f "$IME_CONTROL" "$IME_STATE" "$RECOVERY_STATE"

echo
if [ "$FAILED" -eq 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
