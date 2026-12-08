#!/usr/bin/env bash
# nexus-device-session-lock-recovery-manual — session-lock secure recovery (D-4) を
# **目視** で確認する (recovery UI の描画 / token入力 / unlock復帰)。
#
#   bash scripts/device-verify/session-lock-recovery-manual.sh
#
#   # token ファイルの位置が違う場合
#   NEXUS_RECOVERY_TOKEN_FILE=/path/to/token \
#     bash scripts/device-verify/session-lock-recovery-manual.sh
#
#   # 入力待ちの猶予を長くする (既定120秒)
#   NEXUS_RECOVERY_TIMEOUT_SECONDS=300 \
#     bash scripts/device-verify/session-lock-recovery-manual.sh
#
#   # locked のまま残す (自分で解除する場合)
#   NEXUS_SESSION_LOCK_MANUAL_KEEP_LOCKED=1 \
#     bash scripts/device-verify/session-lock-recovery-manual.sh
#
# 【このスクリプトが行うこと】 (3ステップ全部自動。ユーザーの操作は「token を打つ」だけ)
#
#   1. primary owner (`fake-session-lock`) で session を lock させる。
#      この client は lock が確定した直後に **プロセス終了** する = これが
#      「lock owner の死亡」。Compositor は protocol どおり session を
#      **locked のまま** 維持し、引き継ぎ (takeover) を募集し始める。
#   2. recovery client (`fake-session-lock-recovery`) を **対話モード**
#      (スクリプト無し = キーボード入力待ち) で起動する。
#      Compositor が owner を引き継ぎ (owner=recovery)、recovery client が
#      lock surface へ recovery UI を描画する。
#   3. ユーザーが **実キーボード** で recovery token を打ち、Enter を押す。
#      recovery client は token を定数時間比較して `unlock_and_destroy` を
#      送り、Compositor が session を通常状態へ戻す。
#
# 【画面で見るべきこと】 (どれか1つでも違ったら bug として報告)
#
#   A) 手順2の後、**両出力** に recovery UI が出る。
#      (暗い背景 + 中央のパネル + 見出し "NEXUS SESSION LOCKED" +
#       入力欄 + 下部の "Enter: unlock    Esc: cancel")
#      → 片出力だけ出る場合は要報告 (bug)
#   B) 手順3で token を打つと、入力欄に **● (masked dot)** が1文字ずつ増える。
#      → 増えない場合は要報告 (keyboard が lock surface へ届いていない)
#   C) Enter の後、**通常画面 (BAR/DOCK/窓) へ戻る**。
#      → 戻らない場合は要報告 (bug)
#   D) 手順1の時点では画面が **真っ黒** (primary の lock surface は不透明黒。
#      primary が死んだ後の fallback も黒なので黒は正常)。
#
# 前提:
#   - compositor が **DRM backend** で起動済み (--features drm の release build)。
#     `locked` event は physical present を要するため、DRM (vblank) でないと
#     deadline で `finished` になる。
#   - allowlist が設定済み:
#       NEXUS_SESSION_LOCK_CLIENTS=<fake-session-lock>,<fake-session-lock-recovery>
#       NEXUS_SESSION_LOCK_RECOVERY_CLIENTS=<fake-session-lock-recovery>
#     (未設定なら fail-closed で recovery client は一切引き継げない)
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - client binary が実機にある
#     (`cargo build --release --features drm --example fake-session-lock
#       --example fake-session-lock-recovery`)
#
# 注意:
#   - **合成入力 (`POST /api/input`) は lock 中に意図的に drop される** ので、
#     token は実キーボードで打つ必要があります (自動検証は不可)。
#   - 実キーボードの入力は compositor の seat 経由で lock surface の client へ
#     配送されます。terminal には入力が echoed されないので、入力できたかは
#     **画面の ● の個数** で確認してください。
#   - 最後に session を unlocked へ戻します (恒久的な状態変更を残さない)。
#     locked のまま残したいときは NEXUS_SESSION_LOCK_MANUAL_KEEP_LOCKED=1。
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
LOG="${NEXUS_COMPOSITOR_LOG:-/tmp/nexus-device-compositor.log}"
WAYLAND_SOCKET="${WAYLAND_DISPLAY:-wayland-nexus-0}"
# recovery client が token を読むのに使うファイル (既定
# `~/.config/nexus/recovery.token`)。表示する token もここから読む。
TOKEN_FILE="${NEXUS_RECOVERY_TOKEN_FILE:-$HOME/.config/nexus/recovery.token}"
# 入力待ちの上限 (秒)。実キーボードで打つ時間を見込む。
INPUT_TIMEOUT="${NEXUS_RECOVERY_TIMEOUT_SECONDS:-120}"

PRIMARY_STATE="$(mktemp /tmp/nexus-device-session-primary-XXXXXX.state)"
RECOVERY_STATE="$(mktemp /tmp/nexus-device-session-recovery-XXXXXX.state)"
PRIMARY_LOG="$(mktemp /tmp/nexus-device-session-primary-XXXXXX.log)"
RECOVERY_LOG="$(mktemp /tmp/nexus-device-session-recovery-XXXXXX.log)"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}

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

# /api/stats/frame のスナップショット。
stats() {
    curl -sf --max-time 3 -H "X-Nexus-Token: $TOKEN" "$BASE/api/stats/frame" 2>/dev/null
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

echo "==========================================================="
echo " session-lock secure recovery (D-4) の目視確認"
echo "==========================================================="
echo "Compositor    : $BASE (socket=$WAYLAND_SOCKET)"
echo "Token file    : $TOKEN_FILE"
echo "入力待ち上限  : ${INPUT_TIMEOUT} 秒"
echo
echo "この後、画面を見ながら次の3ステップが自動進行します。"
echo "  [1] primary owner で lock する (owner はプロセス終了で死亡)"
echo "  [2] recovery client が owner を引き継いで recovery UI を描く"
echo "  [3] あなたが実キーボードで token を打って Enter を押す"
echo

# --- 前提チェック -------------------------------------------------------
if ! stats >/dev/null 2>&1; then
    ng "compositor が応答しません ($BASE/api/stats/frame)"
    echo "  まず DRM backend で compositor を起動してください:"
    echo "    bash scripts/run-nexus-release.sh scripts/device-verify/config.js"
    echo "  (recovery の allowlist が必要なら:"
    echo "     NEXUS_SESSION_LOCK_CLIENTS=<fake-session-lock>,<fake-session-lock-recovery> \\"
    echo "     NEXUS_SESSION_LOCK_RECOVERY_CLIENTS=<fake-session-lock-recovery> \\"
    echo "     bash scripts/run-nexus-release.sh scripts/device-verify/config.js)"
    echo "SOME FAILED"
    exit 1
fi
ok "compositor が応答している"

LOCK_CLIENT="$(find_client fake-session-lock "${NEXUS_SESSION_LOCK_BIN:-}")" || {
    ng "fake-session-lock client binary がありません"
    echo "  build してください:"
    echo "    cargo build --release --features drm --example fake-session-lock"
    echo "SOME FAILED"
    exit 1
}
RECOVERY_CLIENT="$(find_client fake-session-lock-recovery "${NEXUS_SESSION_LOCK_RECOVERY_BIN:-}")" || {
    ng "fake-session-lock-recovery client binary がありません"
    echo "  build してください:"
    echo "    cargo build --release --features drm --example fake-session-lock-recovery"
    echo "SOME FAILED"
    exit 1
}
ok "client binary がある"

if [ ! -r "$TOKEN_FILE" ] && [ -z "${NEXUS_RECOVERY_TOKEN:-}" ]; then
    ng "token ファイルが読めません ($TOKEN_FILE)"
    echo "  作ってください (例):"
    echo "    mkdir -p ~/.config/nexus && chmod 700 ~/.config/nexus"
    echo "    printf '%s\\n' 'あなたのtoken' > $TOKEN_FILE"
    echo "    chmod 600 $TOKEN_FILE"
    echo "SOME FAILED"
    exit 1
fi

SNAPSHOT="$(stats)"
if ! snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is False'; then
    # 前回の中断などで locked のまま残った状態なら、token を使って解除して
    # から続ける (スクリプト自身が责任を持つので、恒久的な状態変更を残さない)。
    echo "session が locked なので、先に解除してから続けます ..."
    rm -f "$RECOVERY_STATE"
    WAYLAND_DISPLAY="$WAYLAND_SOCKET" NEXUS_RECOVERY_STATE="$RECOVERY_STATE" \
    NEXUS_RECOVERY_SCRIPT=unlock \
        "$RECOVERY_CLIENT" >"$RECOVERY_LOG" 2>&1
    wait_for_snapshot 'd.get("session_locked") is False' 10 >/dev/null
    SNAPSHOT="$(stats)"
    if snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is False'; then
        ok "session を unlocked へ戻した"
    else
        ng "session が locked のまま解除できません (引き継ぎ可能なownerがいない可能性があります) ($SNAPSHOT)"
        cat "$RECOVERY_LOG" 2>/dev/null || true
        echo "  手動で試すなら:"
        echo "    NEXUS_RECOVERY_SCRIPT=unlock $RECOVERY_CLIENT"
        echo "SOME FAILED"
        exit 1
    fi
fi
ok "session は unlocked 状態"

# --- [1] primary owner で lock して owner を死亡させる ------------------
echo
echo "--- [1] primary owner で session を lock する ---"
echo "    (lock が確定すると primary client は自動で終了し、owner 死亡になる)"
rm -f "$PRIMARY_STATE"
WAYLAND_DISPLAY="$WAYLAND_SOCKET" FAKE_SESSION_LOCK_STATE="$PRIMARY_STATE" \
    "$LOCK_CLIENT" >"$PRIMARY_LOG" 2>&1
PRIMARY_RC=$?
SNAPSHOT="$(wait_for_snapshot \
    'd.get("session_locked") is True and d.get("session_lock_confirmed") is True' 10)"
if [ "$PRIMARY_RC" -eq 0 ] && \
    snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is True'; then
    ok "session が locked になった (画面は真っ黒が正常)"
else
    ng "primary owner で lock できませんでした (rc=$PRIMARY_RC, $SNAPSHOT)"
    cat "$PRIMARY_STATE" 2>/dev/null || true
    cat "$PRIMARY_LOG" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# primary が死んだので引き継ぎが募集される。
SNAPSHOT="$(wait_for_snapshot 'd.get("session_lock_recovery_available") is True' 10)"
if snapshot_matches "$SNAPSHOT" 'd.get("session_lock_recovery_available") is True'; then
    ok "owner 死亡を検知し、引き継ぎ (takeover) を募集し始めた"
else
    ng "引き継ぎが募集されませんでした (allowlist を確認してください) ($SNAPSHOT)"
    cat "$PRIMARY_LOG" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# --- [2] recovery client を対話モードで起動 ---------------------------
echo
echo "--- [2] recovery client を対話モードで起動する ---"
rm -f "$RECOVERY_STATE"
WAYLAND_DISPLAY="$WAYLAND_SOCKET" NEXUS_RECOVERY_STATE="$RECOVERY_STATE" \
NEXUS_RECOVERY_TIMEOUT_SECONDS="$INPUT_TIMEOUT" \
    "$RECOVERY_CLIENT" >"$RECOVERY_LOG" 2>&1 &
RECOVERY_PID=$!

# takeover 完了 (owner=recovery) と keymap 受信を待つ。
TAKEN_OVER=0
KEYMAP_READY=0
deadline=$((SECONDS + 20))
while [ "$SECONDS" -lt "$deadline" ]; do
    SNAPSHOT="$(stats)"
    if snapshot_matches "$SNAPSHOT" \
        'd.get("session_lock_owner") == "recovery" and d.get("session_lock_recovery_available") is False'; then
        TAKEN_OVER=1
    fi
    if grep -q '^keymap=true$' "$RECOVERY_STATE" 2>/dev/null; then
        KEYMAP_READY=1
    fi
    if [ "$TAKEN_OVER" -eq 1 ] && [ "$KEYMAP_READY" -eq 1 ]; then
        break
    fi
    sleep 0.1
done
if [ "$TAKEN_OVER" -eq 1 ]; then
    ok "recovery client が owner を引き継いだ (owner=recovery)"
else
    ng "recovery client が owner を引き継げませんでした (allowlist を確認してください) ($SNAPSHOT)"
    cat "$RECOVERY_STATE" 2>/dev/null || true
    cat "$RECOVERY_LOG" 2>/dev/null || true
    kill "$RECOVERY_PID" 2>/dev/null || true
    wait "$RECOVERY_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi
if [ "$KEYMAP_READY" -eq 1 ]; then
    ok "recovery client が keyboard keymap を受け取って解釈できた (token入力可)"
else
    ng "recovery client が keymap を受け取れませんでした (token入力を解釈できない)"
    cat "$RECOVERY_STATE" 2>/dev/null || true
    cat "$RECOVERY_LOG" 2>/dev/null || true
    kill "$RECOVERY_PID" 2>/dev/null || true
    wait "$RECOVERY_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# 入力モデルの識別子。Enter / Backspace / Esc を文字として数えない実装
# (action ベース) だけが `input_model=action` を書く。無い ＝ **古い
# binary が動いている** ので、そのままだと「文字数が合わない」現象が
# 再現する。ここで FAIL にして原因を確定させる。
if grep -q '^input_model=action$' "$RECOVERY_STATE" 2>/dev/null; then
    ok "recovery client は action ベースの入力モデル (Enter/Backspace を文字に数えない)"
else
    ng "recovery client が古いビルドです (input_model=action が無い) — 再ビルドが必要です"
    echo "  実機での再ビルド:"
    echo "    cd ~/Compositor && nix develop --command bash -c \\"
    echo "      'cargo build --release --locked --features drm --example fake-session-lock-recovery'"
    cat "$RECOVERY_STATE" 2>/dev/null || true
    kill "$RECOVERY_PID" 2>/dev/null || true
    wait "$RECOVERY_PID" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi

# --- [3] ユーザー入力待ち ---------------------------------------------
# token の文字数を求める (何文字打てば完了なのかが分かるようにするため)。
if [ -n "${NEXUS_RECOVERY_TOKEN:-}" ]; then
    EXPECTED_TOKEN="$NEXUS_RECOVERY_TOKEN"
else
    EXPECTED_TOKEN="$(cat "$TOKEN_FILE" 2>/dev/null | head -1)"
fi
EXPECTED_LEN="${#EXPECTED_TOKEN}"
echo
echo "############################################################"
echo "# ★ 実キーボードで recovery token を打ってください ★"
echo "#"
echo "#   token: $EXPECTED_TOKEN  (${EXPECTED_LEN} 文字)"
echo "#"
echo "#   * 入力した文字は入力欄に ● (masked dot) で表示されます。"
echo "#     増えない = keyboard が届いていません (報告してください)。"
echo "#   * **Backspace** は直前の1文字を消します (文字数に反映されます)。"
echo "#   * 打ち終えたら **Enter** を押してください (→ unlock)。"
echo "#     ※ Enter は文字数に **数えません** (typed= は実文字数)。"
echo "#   *  やめる場合は **Esc** (画面に 'Cancelled' と出ます)。"
echo "#   * token が違うと赤い 'Authentication failed' が出て入力欄は空に"
echo "#     なるので、そのまま打ち直せます。"
echo "#"
echo "#   ※ terminal には入力が echo されません。入力できたかは"
echo "#     画面の ● の個数 (と下の進捗表示) で確認してください。"
echo "#   ※ 猶予は ${INPUT_TIMEOUT} 秒です。"
echo "############################################################"
echo
last_typed=-1
while kill -0 "$RECOVERY_PID" 2>/dev/null; do
    typed="$(sed -n 's/^typed=//p' "$RECOVERY_STATE" 2>/dev/null | tail -1)"
    if [ -n "$typed" ] && [ "$typed" != "$last_typed" ]; then
        printf "\r  入力済み: %s / %s 文字   " "$typed" "$EXPECTED_LEN"
        last_typed="$typed"
    fi
    sleep 0.2
done
printf "\r\n\n"
wait "$RECOVERY_PID" 2>/dev/null
RECOVERY_RC=$?

# --- 結果判定 ----------------------------------------------------------
echo "--- [3] unlock の結果 ---"
cat "$RECOVERY_STATE" 2>/dev/null || true
# key event が1件も届いていなかったのか (keyboard が lock surface へ
# 届いていないのか) と、「届いたが文字数が合わない」のかを区別する。
KEY_EVENTS="$(sed -n 's/^key_events=//p' "$RECOVERY_STATE" 2>/dev/null | tail -1)"
if [ "${KEY_EVENTS:-0}" = "0" ]; then
    ng "recovery client は key event を 1件も受け取っていません (keyboard が届いていません)"
else
    ok "recovery client が key event を ${KEY_EVENTS} 件解釈した (Enter/Backspace の扱いも key trace で確認できます)"
fi
SNAPSHOT="$(wait_for_snapshot 'd.get("session_locked") is False' 10)"
if [ "$RECOVERY_RC" -eq 0 ] && \
    grep -q '^status=unlocked$' "$RECOVERY_STATE" 2>/dev/null && \
    snapshot_matches "$SNAPSHOT" \
    'd.get("session_locked") is False and d.get("session_lock_owner") == "none"'; then
    ok "token 入力で unlock され、session が通常状態へ戻った"
else
    ng "token 入力で unlock されませんでした (rc=$RECOVERY_RC, $SNAPSHOT)"
    cat "$RECOVERY_LOG" 2>/dev/null || true
    grep -a -E "session lock" "$LOG" 2>/dev/null | tail -8 | cut -c1-160
fi

echo
echo "------------------------------------------------------------"
echo " 目視確認の残り (スクリプトでは判定できないもの):"
echo "   * [2] の直後、**両出力** に recovery UI が出たか"
echo "   * token を打ったとき入力欄に ● が増えたか"
echo "   * Enter 後、通常画面 (BAR/DOCK/窓) へ戻ったか"
echo "------------------------------------------------------------"
echo " recovery client が解釈した key (最後の12件):"
grep -a "recovery: key action=" "$RECOVERY_LOG" 2>/dev/null | tail -12 | cut -c1-120
echo " compositor ログ (session lock の行):"
grep -a -E "session lock" "$LOG" 2>/dev/null | tail -8 | cut -c1-160

# --- 診断情報を残す (事後解析用) ---------------------------------------
# 入力の解釈履歴と状態を固定pathへ保存する。「Enter/Backspace が文字として
# カウントされる」等の症状が出たときに、どの key がどう解釈されたかを
# 後から追えるようにする。
DIAG_DIR="${NEXUS_SESSION_LOCK_MANUAL_DIAG_DIR:-/tmp/nexus-session-recovery-manual}"
mkdir -p "$DIAG_DIR" 2>/dev/null || true
cp "$RECOVERY_STATE" "$DIAG_DIR/recovery.state" 2>/dev/null || true
cp "$RECOVERY_LOG" "$DIAG_DIR/recovery.log" 2>/dev/null || true
echo " 診断情報を保存しました: $DIAG_DIR/recovery.state / recovery.log"

# --- 後始末: session を unlocked へ戻す (恒久的な状態変更を残さない) -----
if [ "${NEXUS_SESSION_LOCK_MANUAL_KEEP_LOCKED:-0}" = "1" ]; then
    echo
    echo "NEXUS_SESSION_LOCK_MANUAL_KEEP_LOCKED=1 なので locked のまま残します。"
    echo " 手動で戻すには:"
    echo "   NEXUS_RECOVERY_SCRIPT=unlock $RECOVERY_CLIENT"
else
    SNAPSHOT="$(stats)"
    if ! snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is False'; then
        echo
        echo "--- 後始末: session を unlocked へ戻す ---"
        rm -f "$RECOVERY_STATE"
        WAYLAND_DISPLAY="$WAYLAND_SOCKET" NEXUS_RECOVERY_STATE="$RECOVERY_STATE" \
        NEXUS_RECOVERY_SCRIPT=unlock \
            "$RECOVERY_CLIENT" >"$RECOVERY_LOG" 2>&1
        wait_for_snapshot 'd.get("session_locked") is False' 10 >/dev/null
        SNAPSHOT="$(stats)"
        if snapshot_matches "$SNAPSHOT" 'd.get("session_locked") is False'; then
            ok "session を unlocked へ戻した"
        else
            ng "session を unlocked へ戻せませんでした ($SNAPSHOT)"
        fi
    fi
fi

rm -f "$PRIMARY_STATE" "$RECOVERY_STATE" "$PRIMARY_LOG" "$RECOVERY_LOG"

if [ "$FAILED" = 0 ]; then
    echo
    echo "ALL PASS (機械判定的部分)"
else
    echo
    echo "SOME FAILED"
fi
exit "$FAILED"
