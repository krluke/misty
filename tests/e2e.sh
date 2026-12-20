#!/usr/bin/env bash
# Misty headless E2E harness — `nix develop` の中で実行すること。
#
#   ./tests/e2e.sh
#
# compositorを起動し、HTTPブリッジ経由で駆動・検証する。
# 追加依存なし (cargo/curl/foot/python3のみ。pythonはJSON判定用)。
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/debug/misty-compositor"
LOG="$(mktemp /tmp/misty-e2e.XXXXXX.log)"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
SOCK="wayland-misty-0"
BASE="http://127.0.0.1:3939"
# ブリッジの状態変更系APIはトークン必須 (P0-2)。e2eは明示トークンを渡す。
export MISTY_BRIDGE_TOKEN="e2e-token-$$-$RANDOM"
TOKEN="$MISTY_BRIDGE_TOKEN"
# 開発環境のセッション設定がe2e起動へ漏れないようにする
unset MISTY_SESSION_RESTORE MISTY_SESSION_FILE
# /api/eval は既定で無効。e2eは明示的に有効化する。
export MISTY_ALLOW_EVAL=1
PASS=0
FAIL=0
INVALID_XDG_ROLE_STATE="/tmp/misty-invalid-xdg-role-$$-$RANDOM.state"
INVALID_XDG_ROLE_LOG="/tmp/misty-invalid-xdg-role-$$-$RANDOM.log"

# /api/* と /events は読み取りも含めてトークン必須。e2eの全curlへトークンを付与し、
# 認証無しの挙動を検証する箇所だけ `command curl` を直接使う。
curl() { command curl -H "X-Misty-Token: $TOKEN" "$@"; }

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }
# $LOG にパターンが現れるまで最大 ~3 秒待つ (CI のタイミング揺れ対策)。
# 引数: grep -E パターン。
wait_log() {
    for _ in $(seq 1 30); do
        grep -aqE "$1" "$LOG" && return 0
        sleep 0.1
    done
    return 1
}
# 出力の識別情報 (名前/論理幅/論理高さ)。
# オーバーレイのハッシュは「HTML + 出力サイズ」のハッシュなので、比較対象が
# 途中で変わらないよう、サイズを固定した状態で比較する。
output_sig() {
    curl -sf --max-time 2 "$BASE/api/outputs" 2>/dev/null | python3 -c 'import json,sys; o=(json.load(sys.stdin) or [{}])[0]; print("%s %s %s" % (o.get("name",""), o.get("w",0), o.get("h",0)))' 2>/dev/null
}
# 出力の識別情報 (名前/物理幅/物理高さ)。
# 物理px = 論理px * scale (screencopy がクライアントへ告知するサイズ)。
output_phys_sig() {
    curl -sf --max-time 2 "$BASE/api/outputs" 2>/dev/null | python3 -c 'import json,sys; o=(json.load(sys.stdin) or [{}])[0]; s=o.get("scale",1.0) or 1.0; print("%s %d %d" % (o.get("name",""), round(o.get("w",0)*s), round(o.get("h",0)*s)))' 2>/dev/null
}
# 親Waylandの出力サイズ (winitウィンドウがfullscreen化した後の物理サイズ)。
# 取得できない環境 (wayland-info無し) では空のまま。
PARENT_OUT_W=""
PARENT_OUT_H=""
parent_out_size() {
    if [ -z "$PARENT_OUT_W" ] || [ -z "$PARENT_OUT_H" ]; then
        d=$(timeout 20 wayland-info 2>/dev/null | sed -n 's/^[[:space:]]*width: \([0-9]\+\) px, height: \([0-9]\+\) px.*/\1 \2/p' | head -n1)
        read -r PARENT_OUT_W PARENT_OUT_H <<< "$d"
    fi
    [ -n "$PARENT_OUT_W" ] && [ -n "$PARENT_OUT_H" ]
}
# 出力が fullscreen 化 (＝親出力サイズ) に到達するまで待つ。
#
# winitバックエンドは起動直後に borderless fullscreen を要求し、親の出力
# サイズ (CIのwestonは1920x1080) に窗口が追従する。この resize イベントが
# 届くまでのあいだ、出力は初期ウィンドウサイズ (1280x800) のままで、
# 比較対象の値が違うため flaky になる。親出力サイズを取得できない環境では
# 何もしない (連続一致待ちに任せる)。
wait_output_fullscreen() {
    parent_out_size || return 0
    local cur=""
    for _ in $(seq 1 60); do
        cur=$(output_phys_sig)
        case "$cur" in
            *" $PARENT_OUT_W $PARENT_OUT_H") return 0 ;;
        esac
        sleep 0.15
    done
    return 1
}
# 出力が安定するまで待つ。
#
# 比較前に以下を満たすまで待つ:
#   1) 最初のフレームが描画された (イベントループが動いている)
#   2) 出力が fullscreen 化 (親出力サイズ) に到達した
#   3) 出力の名前/幅/高さが連続3回 (0.3秒間隔) 同じ
wait_output_stable() {
    local frames="" same=0 prev="" cur=""
    for _ in $(seq 1 100); do
        frames=$(curl -sf --max-time 2 "$BASE/api/stats/frame" 2>/dev/null | python3 -c 'import json,sys; print(int(json.load(sys.stdin).get("frames_total") or 0))' 2>/dev/null)
        [ -n "$frames" ] || frames=0
        if [ "$frames" -ge 1 ] 2>/dev/null; then break; fi
        sleep 0.2
    done
    wait_output_fullscreen || true
    for _ in $(seq 1 60); do
        cur=$(output_sig)
        if [ -n "$cur" ] && [ "$cur" = "$prev" ]; then
            same=$((same + 1))
            if [ "$same" -ge 2 ]; then return 0; fi
        else
            same=0
        fi
        prev="$cur"
        sleep 0.3
    done
    return 1
}
# 認証付きPOST (状態変更系)
post() { curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
    -H "X-Misty-Token: $TOKEN" "$@"; }
# 認証なしPOST (拒否されることを検証する用)
post_anon() { command curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST \
    -H 'Content-Type: text/plain' "$@" 2>/dev/null; }
need() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "missing required tool: $1 (run inside \`nix develop\`)"
        exit 2
    }
}

# プロセスが「まだ生きている」かどうか。
#
# `kill -0` は終了済み (zombie) にも成功するので /proc の state を見る。
# $1: PID変数 (空文字列なら「死んでいる」扱い)
pid_alive() {
    local pid="${1:-}"
    [ -n "$pid" ] || return 1
    [ -r "/proc/$pid/stat" ] || return 1
    local stat rest state
    stat=$(< "/proc/$pid/stat")
    # comm フィールドは "(" ")" を含むので、最後の ") " 以降を見る。
    rest="${stat##*) }"
    state="${rest%% *}"
    [ "$state" != "Z" ]
}

# 子プロセスの終了を待ち、その終了コードを返す (上限つき)。
#
# 応答しないクライアントでハングしないよう、期限が来たらSIGKILLして
# 128+SIGKILL (137) を返す。停止は `stop_pid` と違いSIGTERMを送らない
# (自发終了を待つケース用)。
wait_pid() {
    local pid="${1:-}"
    [ -n "$pid" ] || return 0
    local i
    for i in $(seq 1 300); do
        pid_alive "$pid" || break
        sleep 0.1
    done
    if pid_alive "$pid"; then
        echo "WARN: pid $pid did not exit in 30s; sending SIGKILL" >&2
        kill -9 "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        return 137
    fi
    wait "$pid"
}

# 子プロセスを有限時間内に停止する。
#
# 親westonがDPMS offになると子compositorは frame待ちでblockし、SIGTERMを
# 処理できないまま `wait` が永久に返らない (CIのe2eが20分タイムアウト)。
# compositor側は猶予zeit.afterのwatchdogで強制終了するが、テスト側の
# 待機にも上限を設け、止まらないプロセスへSIGKILLを送って必ず回収する。
#
# $1: PID変数 (空文字列なら何もしない)
stop_pid() {
    local pid="${1:-}"
    [ -n "$pid" ] || return 0
    kill "$pid" 2>/dev/null || true
    local i
    for i in $(seq 1 150); do
        pid_alive "$pid" || break
        sleep 0.1
    done
    if pid_alive "$pid"; then
        echo "WARN: pid $pid did not stop in 15s; sending SIGKILL" >&2
        kill -9 "$pid" 2>/dev/null || true
    fi
    wait "$pid" 2>/dev/null || true
}

cleanup() {
    if [ -n "${HOT_CONFIG:-}" ]; then
        rm -f "$HOT_CONFIG"
    fi
    if [ -n "${IME_CONFIG:-}" ]; then
        rm -f "$IME_CONFIG"
    fi
    if [ -n "${DOM_CONFIG:-}" ]; then
        rm -f "$DOM_CONFIG"
    fi
    if [ -n "${DOM_PROBE:-}" ]; then
        rm -f "$DOM_PROBE"
    fi
    if [ -n "${ORDER_CONFIG:-}" ]; then
        rm -f "$ORDER_CONFIG"
    fi
    if [ -n "${CLOSE_CONFIG:-}" ]; then
        rm -f "$CLOSE_CONFIG"
    fi
    if [ -n "${IME_PID:-}" ]; then
        stop_pid "$IME_PID"
    fi
    if [ -n "${ORDER_CLIENT_PID:-}" ]; then
        stop_pid "$ORDER_CLIENT_PID"
    fi
    if [ -n "${CLOSE_CLIENT_PID:-}" ]; then
        stop_pid "$CLOSE_CLIENT_PID"
    fi
    if [ -n "${MISTY_BRIDGE_SOCK:-}" ]; then
        rm -f "$MISTY_BRIDGE_SOCK"
    fi
    if [ -n "${XDG_STATE_HOME:-}" ]; then
        rm -rf "$XDG_STATE_HOME"
    fi
    if [ -n "${SESSION_FILE:-}" ]; then
        rm -f "$SESSION_FILE"
    fi
    if [ -n "${SWAYBG_PID:-}" ]; then
        stop_pid "$SWAYBG_PID"
    fi
    if [ -n "${P0_CLIENT_PID:-}" ]; then
        stop_pid "$P0_CLIENT_PID"
    fi
    if [ -n "${P0_PID:-}" ]; then
        stop_pid "$P0_PID"
    fi
    if [ -n "${P0_DEADLINE_PID:-}" ]; then
        stop_pid "$P0_DEADLINE_PID"
    fi
    for f in \
        "${P0_POINTER_STATE:-}" "${P0_POINTER_CONFINED_STATE:-}" \
        "${P0_POINTER_UNMAP_STATE:-}" "${P0_POINTER_LEAF_STATE:-}" \
        "${P0_SESSION_STATE:-}" "${P0_SESSION_RETRY_STATE:-}" \
        "${P0_SESSION_DENIED_STATE:-}" "${P0_SESSION_DENIED_CLIENT_STATE:-}" \
        "${P0_SESSION_COMMIT_STATE:-}" "${P0_SESSION_VIEWPORT_STATE:-}" \
        "${P0_SESSION_CONSTRUCTED_STATE:-}" \
        "${P0_SESSION_RECOVERY_STATE:-}" "${P0_SESSION_RECOVERY_WRONG_STATE:-}" \
        "${P0_SESSION_RECOVERY_HOLD_STATE:-}" \
        "${P0_SESSION_RECOVERY_KBD_STATE:-}" \
        "${P0_XDG_ROLE_STATE:-}" "${P0_XDG_ROLE_LOG:-}" \
        "${INVALID_XDG_ROLE_STATE:-}" "${INVALID_XDG_ROLE_LOG:-}" \
        "${P0_DEADLINE_STATE:-}" "${P0_OUTPUT_STATE:-}" \
        "${P0_POINTER_LOG:-}" "${P0_POINTER_CONFINED_LOG:-}" \
        "${P0_POINTER_UNMAP_LOG:-}" "${P0_POINTER_LEAF_LOG:-}" \
        "${P0_SESSION_LOG:-}" "${P0_SESSION_RETRY_LOG:-}" "${P0_SESSION_DENIED_LOG:-}" \
        "${P0_SESSION_DENIED_CLIENT_LOG:-}" "${P0_SESSION_COMMIT_LOG:-}" \
        "${P0_SESSION_VIEWPORT_LOG:-}" "${P0_SESSION_CONSTRUCTED_LOG:-}" \
        "${P0_SESSION_RECOVERY_LOG:-}" "${P0_SESSION_RECOVERY_WRONG_LOG:-}" \
        "${P0_SESSION_RECOVERY_HOLD_LOG:-}" \
        "${P0_SESSION_RECOVERY_KBD_LOG:-}" \
        "${P0_DEADLINE_LOG:-}" "${P0_OUTPUT_LOG:-}" \
        "${P0_OUTPUT_HOTPLUG_CONTROL:-}" "${P0_OUTPUT_RESIZE_CONTROL:-}" \
        "${P0_BRIDGE_SOCK:-}" "${P0_DEADLINE_BRIDGE_SOCK:-}" "${P0_LOG:-}" \
        "${P0_CONFIG:-}" "${WLOCK_STATE:-}" "${WLOCK_LOG:-}" \
        "${ORDER_STATE:-}" "${ORDER_LOG:-}" "${ORDER_PPM:-}" \
        "${CLOSE_STATE:-}" "${CLOSE_LOG:-}" \
        "${CLOSE_PPM_BASELINE:-}" "${CLOSE_PPM_EARLY:-}" \
        "${CLOSE_PPM_LATE:-}" "${CLOSE_PPM_FINAL:-}" \
        "${CLOSE_PPM_CANDIDATE:-}" "${CLOSE_PPM_ACTIVE:-}" \
        "${CLOSE_WINDOWS_JSON:-}" "${CLOSE_STATE_JSON:-}"; do
        [ -n "$f" ] && rm -f "$f"
    done
    if [ -n "${P0_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$P0_SOCK" "$RUNTIME_DIR/$P0_SOCK.lock"
    fi
    if [ -n "${P0_DEADLINE_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$P0_DEADLINE_SOCK" "$RUNTIME_DIR/$P0_DEADLINE_SOCK.lock"
    fi
    if [ -n "${MISTY_PID:-}" ]; then
        stop_pid "$MISTY_PID"
    fi
    if [ -n "${SIG_PID:-}" ]; then
        stop_pid "$SIG_PID"
    fi
    if [ -n "${MO_PID:-}" ]; then
        stop_pid "$MO_PID"
    fi
    if [ -n "${MO_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$MO_SOCK" "$RUNTIME_DIR/$MO_SOCK.lock"
    fi
    if [ -n "${SCENE_IME_PID:-}" ]; then
        stop_pid "$SCENE_IME_PID"
    fi
    if [ -n "${SCENE_PID:-}" ]; then
        stop_pid "$SCENE_PID"
    fi
    if [ -n "${SCENE_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$SCENE_SOCK" "$RUNTIME_DIR/$SCENE_SOCK.lock"
    fi
    for f in "${SCENE_CONFIG:-}" "${SCENE_PROBE:-}" "${SCENE_CONTROL:-}" \
        "${SCENE_BRIDGE_SOCK:-}" "${ASSET_CONFIG:-}" "${ASSET_PROBE:-}" \
        "${ASSET_LOG:-}" "${ASSET_BRIDGE_SOCK:-}" \
        "${RUSTFB_BRIDGE_SOCK:-}" "${RUSTFB_CONFIG:-}" "${RUSTFB_LOG:-}"; do
        [ -n "$f" ] && rm -f "$f"
    done
    if [ -n "${RUSTFB_PID:-}" ]; then
        stop_pid "$RUSTFB_PID"
    fi
    if [ -n "${RUSTFB_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$RUSTFB_SOCK" "$RUNTIME_DIR/$RUSTFB_SOCK.lock"
    fi
    if [ -n "${ASSET_ROOT:-}" ]; then
        rm -rf "$ASSET_ROOT"
    fi
    if [ -n "${E2E_TEMPLATE_ROOT:-}" ]; then
        rm -rf "$E2E_TEMPLATE_ROOT"
    fi
    if [ -n "${ASSET_PID:-}" ]; then
        stop_pid "$ASSET_PID"
    fi
    if [ -n "${ASSET_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$ASSET_SOCK" "$RUNTIME_DIR/$ASSET_SOCK.lock"
    fi
    if [ -n "${GRAB_ACTIVE_PID:-}" ]; then
        stop_pid "$GRAB_ACTIVE_PID"
    fi
    if [ -n "${GRAB_SECOND_PID:-}" ]; then
        stop_pid "$GRAB_SECOND_PID"
    fi
    if [ -n "${GRAB_PID:-}" ]; then
        stop_pid "$GRAB_PID"
    fi
    if [ -n "${GRAB_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$GRAB_SOCK" "$RUNTIME_DIR/$GRAB_SOCK.lock"
    fi
    for f in "${GRAB_ACTIVE_STATE:-}" "${GRAB_SECOND_STATE:-}" \
        "${GRAB_ACTIVE_LOG:-}" "${GRAB_SECOND_LOG:-}" "${GRAB_LOG:-}"; do
        [ -n "$f" ] && rm -f "$f"
    done
    if [ -n "${LIFECYCLE_CLIENT_PID:-}" ]; then
        stop_pid "$LIFECYCLE_CLIENT_PID"
    fi
    if [ -n "${LIFECYCLE_IME_PID:-}" ]; then
        stop_pid "$LIFECYCLE_IME_PID"
    fi
    if [ -n "${LIFECYCLE_PID:-}" ]; then
        stop_pid "$LIFECYCLE_PID"
    fi
    if [ -n "${LIFECYCLE_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$LIFECYCLE_SOCK" "$RUNTIME_DIR/$LIFECYCLE_SOCK.lock"
    fi
    for f in "${LIFECYCLE_CONFIG:-}" "${LIFECYCLE_TEXT_CONTROL:-}" \
        "${LIFECYCLE_BRIDGE_SOCK:-}"; do
        [ -n "$f" ] && rm -f "$f"
    done
    if [ -n "${VK_APP_PID:-}" ]; then
        stop_pid "$VK_APP_PID"
    fi
    if [ -n "${VK_IME_PID:-}" ]; then
        stop_pid "$VK_IME_PID"
    fi
    if [ -n "${VK_PID:-}" ]; then
        stop_pid "$VK_PID"
    fi
    if [ -n "${VK_SOCK:-}" ]; then
        rm -f "$RUNTIME_DIR/$VK_SOCK" "$RUNTIME_DIR/$VK_SOCK.lock"
    fi
    for f in "${VK_CONFIG:-}" "${VK_IME_STATE:-}" "${VK_APP_STATE:-}" \
        "${VK_CONTROL:-}" "${VK_BRIDGE_SOCK:-}" "${VK_LOG:-}" \
        "${VK_IME_LOG:-}" "${VK_APP_LOG:-}"; do
        [ -n "$f" ] && rm -f "$f"
    done
    # 失敗時はコンポジタのログを残す (CIの原因究明用)
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "$LOG" ]; then
        cp -f "$LOG" /tmp/misty-e2e-last.log 2>/dev/null || true
        echo "===== compositor log (tail, also at /tmp/misty-e2e-last.log) ====="
        tail -n 60 "$LOG" 2>/dev/null || true
        echo "===== end compositor log ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${SCENE_LOG:-}" ]; then
        cp -f "$SCENE_LOG" /tmp/misty-e2e-scene-last.log 2>/dev/null || true
        echo "===== UiScene compositor log (tail) ====="
        tail -n 60 "$SCENE_LOG" 2>/dev/null || true
        echo "===== end UiScene compositor log ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${SCENE_IME_LOG:-}" ]; then
        echo "===== UiScene IME log (tail) ====="
        tail -n 30 "$SCENE_IME_LOG" 2>/dev/null || true
        echo "===== end UiScene IME log ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${LIFECYCLE_LOG:-}" ]; then
        cp -f "$LIFECYCLE_LOG" "/tmp/misty-e2e-lifecycle-last-$$-$RANDOM.log" 2>/dev/null || true
        echo "===== text-input lifecycle compositor log (tail) ====="
        tail -n 60 "$LIFECYCLE_LOG" 2>/dev/null || true
        echo "===== end text-input lifecycle compositor log ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${LIFECYCLE_STATE:-}" ]; then
        echo "===== text-input lifecycle client state ====="
        cat "$LIFECYCLE_STATE" 2>/dev/null || true
        echo "===== end text-input lifecycle client state ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${LIFECYCLE_IME_STATE:-}" ]; then
        echo "===== text-input lifecycle IME state ====="
        cat "$LIFECYCLE_IME_STATE" 2>/dev/null || true
        echo "===== end text-input lifecycle IME state ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${LIFECYCLE_CLIENT_LOG:-}" ]; then
        echo "===== text-input lifecycle client log (tail) ====="
        tail -n 30 "$LIFECYCLE_CLIENT_LOG" 2>/dev/null || true
        echo "===== end text-input lifecycle client log ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${LIFECYCLE_IME_LOG:-}" ]; then
        echo "===== text-input lifecycle IME log (tail) ====="
        tail -n 30 "$LIFECYCLE_IME_LOG" 2>/dev/null || true
        echo "===== end text-input lifecycle IME log ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${VK_LOG:-}" ]; then
        cp -f "$VK_LOG" "/tmp/misty-e2e-vk-last-$$-$RANDOM.log" 2>/dev/null || true
        echo "===== virtual-keyboard compositor log (tail) ====="
        tail -n 60 "$VK_LOG" 2>/dev/null || true
        echo "===== end virtual-keyboard compositor log ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${VK_IME_STATE:-}" ]; then
        echo "===== virtual-keyboard IME state ====="
        cat "$VK_IME_STATE" 2>/dev/null || true
        echo "===== end virtual-keyboard IME state ====="
    fi
    if [ "${FAIL:-0}" -gt 0 ] && [ -f "${VK_APP_STATE:-}" ]; then
        echo "===== virtual-keyboard application state ====="
        cat "$VK_APP_STATE" 2>/dev/null || true
        echo "===== end virtual-keyboard application state ====="
    fi
    rm -f "$LOG" "${SCENE_LOG:-}" "${SCENE_IME_LOG:-}" "${LIFECYCLE_LOG:-}" \
        "${LIFECYCLE_CLIENT_LOG:-}" "${LIFECYCLE_IME_LOG:-}" \
        "${LIFECYCLE_STATE:-}" "${LIFECYCLE_IME_STATE:-}" \
        "${VK_LOG:-}" "${VK_IME_LOG:-}" "${VK_APP_LOG:-}" \
        "${VK_IME_STATE:-}" "${VK_APP_STATE:-}"
}
trap cleanup EXIT

need cargo
need curl
need foot
need python3

# 並列実行できるよう、Waylandソケット/HTTPポート/bridge unix socketを分離する。
# 明示指定 (MISTY_E2E_*) があればそれを使う。
if [ -n "${MISTY_E2E_PORT:-}" ]; then
    E2E_PORT="$MISTY_E2E_PORT"
else
    E2E_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
fi
SOCK="${MISTY_E2E_SOCKET:-wayland-misty-$$-$RANDOM}"
BASE="http://127.0.0.1:$E2E_PORT"
export MISTY_SOCKET="$SOCK"
export MISTY_BRIDGE_PORT="$E2E_PORT"
export MISTY_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-$$-e2e.sock"
# テンプレート状態の永続化テストがホームを汚さないよう分離する。
export XDG_STATE_HOME="$RUNTIME_DIR/misty-e2e-state-$$"

# テンプレート機構の検証用フィクスチャ。UX テンプレート (standard / atlas /
# _shared) は外部配布 (Misty-Ecosystem/misty-ui) へ移管したため、コアの
# e2e は探索・検証・一覧の機構だけをここで作ったフィクスチャで確かめる。
E2E_TEMPLATE_ROOT="$(mktemp -d /tmp/misty-e2e-templates.XXXXXX)"
mkdir -p "$E2E_TEMPLATE_ROOT/alpha" "$E2E_TEMPLATE_ROOT/beta" "$E2E_TEMPLATE_ROOT/_shared"
printf 'Misty.log("info", "[alpha] ready");\n' > "$E2E_TEMPLATE_ROOT/alpha/config.js"
printf '{"name":"alpha","displayName":"Alpha Fixture"}\n' > "$E2E_TEMPLATE_ROOT/alpha/template.json"
printf 'Misty.log("info", "[beta] ready");\n' > "$E2E_TEMPLATE_ROOT/beta/config.js"
export MISTY_TEMPLATE_DIR="$E2E_TEMPLATE_ROOT"
# privileged globalsの許可リストは、起動時にcanonical path + device/inode
# へ解決する。e2eで使うwayland-info (広告確認) とfake-ime (overlay IME検証)
# は、build後に絶対パスで指定する。
echo "e2e: socket=$SOCK port=$E2E_PORT"

echo "== build =="
cargo build --bin misty-compositor --quiet || exit 2
# オーバーレイIME検証用の最小IMEクライアント (zwp_input_method_v2)。
cargo build --example fake-ime --quiet || exit 2
# text-input-v3 focus lifecycle検証用クライアント。
cargo build --example fake-text-input-lifecycle --quiet || exit 2
# virtual-keyboardのapplication fallback検証用クライアント。
cargo build --example fake-keyboard-listener --quiet || exit 2
# output-management 検証用クライアント (zwlr_output_manager_v1)。
cargo build --example fake-output-mgmt --quiet || exit 2
# ext-workspace-v1 検証用クライアント。
cargo build --example fake-ext-workspace --quiet || exit 2
# pointer-constraints / session-lock のprotocol lifecycle検証用クライアント。
cargo build --example fake-pointer-constraints --quiet || exit 2
# wlr-layer-shell クライアントの frame callback / 合成 click forward 検証用。
cargo build --example fake-layer-shell --quiet || exit 2
# XDG popup 親子 (menu + submenu) の configure / z-order / 入力 / 破棄検証用。
cargo build --example fake-xdg-popup --quiet || exit 2
# IME input popup position tracking verification client.
cargo build --example fake-ime-popup --quiet || exit 2
# Client drag-and-drop protocol regression client.
cargo build --example fake-dnd --quiet || exit 2
cargo build --example fake-pointer-leaf --quiet || exit 2
cargo build --example fake-close-stack --quiet || exit 2
cargo build --example fake-session-lock --quiet || exit 2
# session-lock recovery (owner引き継ぎ) 検証用クライアント (D-4)。
cargo build --example fake-session-lock-recovery --quiet || exit 2
cargo build --example fake-invalid-xdg-role --quiet || exit 2

# privileged globalの許可対象を、build済みの絶対パスで固定する。
WAYLAND_INFO_BIN="$(command -v wayland-info 2>/dev/null || true)"
# wayland-info は compositor が応答しなくなると (接続はできるが global が
# 返らない) 永久に待ってハングする。timeout を挟んで失敗として即座に
# 検出できるようにする (CIのジョブtimeout待ちにならないため)。
FAKE_IME_BIN="$ROOT/target/debug/examples/fake-ime"
FAKE_TEXT_INPUT_LIFECYCLE_BIN="$ROOT/target/debug/examples/fake-text-input-lifecycle"
FAKE_KEYBOARD_LISTENER_BIN="$ROOT/target/debug/examples/fake-keyboard-listener"
FAKE_OUTPUT_MGMT_BIN="$ROOT/target/debug/examples/fake-output-mgmt"
FAKE_EXT_WORKSPACE_BIN="$ROOT/target/debug/examples/fake-ext-workspace"
FAKE_POINTER_CONSTRAINTS_BIN="$ROOT/target/debug/examples/fake-pointer-constraints"
FAKE_LAYER_CLIENT_BIN="$ROOT/target/debug/examples/fake-layer-shell"
FAKE_XDG_POPUP_BIN="$ROOT/target/debug/examples/fake-xdg-popup"
FAKE_IME_POPUP_BIN="$ROOT/target/debug/examples/fake-ime-popup"
FAKE_DND_BIN="$ROOT/target/debug/examples/fake-dnd"
FAKE_POINTER_LEAF_BIN="$ROOT/target/debug/examples/fake-pointer-leaf"
FAKE_CLOSE_STACK_BIN="$ROOT/target/debug/examples/fake-close-stack"
FAKE_INVALID_XDG_ROLE_BIN="$ROOT/target/debug/examples/fake-invalid-xdg-role"
FAKE_SESSION_LOCK_BIN="$ROOT/target/debug/examples/fake-session-lock"
FAKE_SESSION_LOCK_RECOVERY_BIN="$ROOT/target/debug/examples/fake-session-lock-recovery"
WLOCK_STATE="/tmp/misty-winit-session-lock-$$-$RANDOM.state"
WLOCK_LOG="/tmp/misty-winit-session-lock-$$-$RANDOM.log"
export MISTY_IME_CLIENTS="$FAKE_IME_BIN,$WAYLAND_INFO_BIN"
export MISTY_DATA_CONTROL_CLIENTS="$WAYLAND_INFO_BIN"
export MISTY_SESSION_LOCK_CLIENTS="$FAKE_SESSION_LOCK_BIN,$WAYLAND_INFO_BIN"

echo "== boot =="
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
# 第一段は内蔵グリッド検証のためgrid設定で起動 (UX テンプレートは標準で非同梱)
MISTY_CONFIG="$ROOT/examples/grid.js" "$BIN" >"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 125); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then
        booted=1
        break
    fi
    # コンポジタが即死していれば早期に打ち切ってログを出す
    if [ -n "${MISTY_PID:-}" ] && ! kill -0 "$MISTY_PID" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
if [ "$booted" -eq 1 ]; then
    pass "boot (bridge up)"
else
    fail "boot (bridge up)"
    if [ -n "${MISTY_PID:-}" ] && ! kill -0 "$MISTY_PID" 2>/dev/null; then
        echo "compositor exited early; log follows:"
    fi
    tail -n 60 "$LOG" 2>/dev/null || true
fi

echo "== invalid XDG role protocol =="
# roleを持つwl_surfaceへの2つ目のxdg_surfaceと、live roleへの2つ目の
# xdg_toplevelは各protocol errorでconnectionを終了させる。旧role objectを
# 破棄した後の同一role再生成だけは合法である。
rm -f "$INVALID_XDG_ROLE_STATE" "$INVALID_XDG_ROLE_LOG"
if [ "$booted" -eq 1 ] && [ -x "$FAKE_INVALID_XDG_ROLE_BIN" ]; then
    WAYLAND_DISPLAY="$SOCK" FAKE_INVALID_XDG_ROLE_STATE="$INVALID_XDG_ROLE_STATE" \
        timeout 20 "$FAKE_INVALID_XDG_ROLE_BIN" >"$INVALID_XDG_ROLE_LOG" 2>&1
    invalid_role_rc=$?
    if [ "$invalid_role_rc" -eq 0 ] && python3 - "$INVALID_XDG_ROLE_STATE" <<'PYEOF' >/dev/null 2>&1
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    report = json.load(handle)
for name, interface, code in (
    ("duplicate_xdg_surface", "xdg_wm_base", 0),
    ("duplicate_toplevel", "xdg_surface", 2),
):
    scenario = report.get(name, {})
    if not (
        scenario.get("observed") is True
        and scenario.get("disconnected") is True
        and scenario.get("expected_error") is True
        and scenario.get("error_interface") == interface
        and scenario.get("error_code") == code
        and scenario.get("failure") is None
    ):
        raise SystemExit(1)
PYEOF
    then
        pass "invalid XDG role requests rejected with exact protocol errors"
    else
        fail "invalid XDG role requests rejected with exact protocol errors (rc=$invalid_role_rc)"
        cat "$INVALID_XDG_ROLE_STATE" 2>/dev/null || true
        cat "$INVALID_XDG_ROLE_LOG" 2>/dev/null || true
    fi
    if [ "$invalid_role_rc" -eq 0 ] && python3 - "$INVALID_XDG_ROLE_STATE" <<'PYEOF' >/dev/null 2>&1
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    report = json.load(handle)
scenario = report.get("legal_role_recreation", {})
if not (
    scenario.get("observed") is True
    and scenario.get("recreated") is True
    and scenario.get("failure") is None
):
    raise SystemExit(1)
PYEOF
    then
        pass "destroyed XDG role can be recreated legally"
    else
        fail "destroyed XDG role can be recreated legally (rc=$invalid_role_rc)"
        cat "$INVALID_XDG_ROLE_STATE" 2>/dev/null || true
        cat "$INVALID_XDG_ROLE_LOG" 2>/dev/null || true
    fi
else
    fail "invalid XDG role protocol client (compositor/client unavailable)"
fi

echo "== bridge auth =="
# 状態変更系(POST /api/*)はトークン必須 (P0-2)
code=$(post_anon -d '{}' "$BASE/api/close")
if [ "$code" = "403" ]; then pass "mutation without token rejected (403)"; else fail "mutation without token rejected (got $code)"; fi
# 読み取り系(GET /api/*)もトークン必須 (loopbackは他ユーザからも到達できるため)
code=$(command curl -s -o /dev/null -w '%{http_code}' --max-time 2 "$BASE/api/version" 2>/dev/null)
if [ "$code" = "403" ]; then pass "read without token rejected (403)"; else fail "read without token rejected (got $code)"; fi
# トークン付きGETは許可
if curl -sf --max-time 2 "$BASE/api/version" >/dev/null 2>&1; then pass "read with token allowed"; else fail "read with token allowed"; fi
# 読み取り系GETはCookie (misty_token) も許容 (EventSource用)
code=$(command curl -s -o /dev/null -w '%{http_code}' --max-time 2 \
    -H "Cookie: misty_token=$TOKEN" "$BASE/api/version" 2>/dev/null)
if [ "$code" = "200" ]; then pass "read via cookie allowed"; else fail "read via cookie allowed (got $code)"; fi
# トークンはヘッダのみ。クエリ (?token=) は受け付けない (ログ漏えい対策)
code=$(command curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST \
    "$BASE/api/close?token=$TOKEN" 2>/dev/null)
if [ "$code" = "403" ]; then pass "query token rejected (403)"; else fail "query token rejected (got $code)"; fi
# unix socketは0600で作られる (既定のローカル経路)
SOCKPATH="$MISTY_BRIDGE_SOCK"
if [ -S "$SOCKPATH" ]; then
    perm=$(stat -c '%a' "$SOCKPATH" 2>/dev/null)
    if [ "$perm" = "600" ]; then pass "unix bridge socket 0600"; else fail "unix bridge socket 0600 (perm=$perm)"; fi
else
    fail "unix bridge socket exists"
fi

# Winitのswap_buffers成功はscan-out完了を保証しない。Winit固有のpresent通知が
# ないため、session-lock requestは`locked`をtrusted surfaceへ送らず、deadlineで
# `finished`へ終端しなければならない。
if [ "$booted" -eq 1 ] && [ -x "$FAKE_SESSION_LOCK_BIN" ]; then
    rm -f "$WLOCK_STATE"
    WAYLAND_DISPLAY="$SOCK" FAKE_SESSION_LOCK_STATE="$WLOCK_STATE" \
    FAKE_SESSION_LOCK_EXPECT_FINISHED=1 \
        timeout 20 "$FAKE_SESSION_LOCK_BIN" >"$WLOCK_LOG" 2>&1 &
    wlock_pid=$!

    # pending中は通常描画を隠したopaque black frameだけを返す。screencopy
    # requestをlock解除まで保留すると、解除後の通常画面を返してしまうため、
    # pending中に短時間でblack frameを取得できることを確認する。
    wlock_pending=0
    for _ in $(seq 1 50); do
        wlock_stats=$(curl -sf --max-time 1 "$BASE/api/stats/frame" 2>/dev/null || true)
        if echo "$wlock_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("session_locked") is True and d.get("session_lock_confirmed") is False else 1)' 2>/dev/null; then
            wlock_pending=1
            break
        fi
        kill -0 "$wlock_pid" 2>/dev/null || break
        sleep 0.05
    done
    if command -v grim >/dev/null 2>&1; then
        wlock_shot="/tmp/misty-winit-session-lock-$$-$RANDOM.ppm"
        rm -f "$wlock_shot"
        if [ "$wlock_pending" -eq 1 ] && \
            WAYLAND_DISPLAY="$SOCK" timeout 1 grim -o misty-winit-0 -t ppm "$wlock_shot" >/dev/null 2>&1 && \
            [ -s "$wlock_shot" ] && \
            GOT="$wlock_shot" python3 - <<'PYEOF' >/dev/null 2>&1
import os

data = open(os.environ['GOT'], 'rb').read()
if not data.startswith(b'P6'):
    raise SystemExit(1)
pos = 2
values = []
while len(values) < 3:
    while pos < len(data) and data[pos:pos+1].isspace():
        pos += 1
    if data[pos:pos+1] == b'#':
        while pos < len(data) and data[pos:pos+1] != b'\n':
            pos += 1
        continue
    start = pos
    while pos < len(data) and not data[pos:pos+1].isspace():
        pos += 1
    values.append(int(data[start:pos]))
pos += 1
width, height, max_value = values
if max_value != 255:
    raise SystemExit(1)
pixels = data[pos:pos + width * height * 3]
if len(pixels) != width * height * 3 or any(pixels):
    raise SystemExit(1)
PYEOF
        then
            pass "P0 session-lock (winit): pending screencopy returns an opaque black frame"
        else
            fail "P0 session-lock (winit): pending screencopy black frame (pending=$wlock_pending)"
        fi
        rm -f "$wlock_shot"
    else
        echo "SKIP: grim not installed (winit pending session-lock screencopy)"
    fi

    wait_pid "$wlock_pid"
    wlock_rc=$?
    if [ "$wlock_rc" -eq 0 ] && \
        grep -q '^status=finished$' "$WLOCK_STATE" && \
        grep -q '^locked=false$' "$WLOCK_STATE" && \
        grep -q '^finished=true$' "$WLOCK_STATE"; then
        pass "P0 session-lock (winit): no scan-out evidence terminates with finished"
    else
        fail "P0 session-lock (winit): premature present rejected (rc=$wlock_rc)"
        cat "$WLOCK_STATE" 2>/dev/null || true
        cat "$WLOCK_LOG" 2>/dev/null || true
    fi
fi

echo "== state / config / errors / eval =="
seq0=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("appliedSeq",-1))' 2>/dev/null)
if [ "$seq0" -ge 0 ] 2>/dev/null; then pass "api/state appliedSeq ($seq0)"; else fail "api/state appliedSeq ($seq0)"; fi
# 入力device観測 (実機absolute入力検証の前提)。DRMビルドでは接続deviceが列挙され、
# headless/winitでは空配列になる。
devs=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin).get("inputDevices"); print("missing" if d is None else ("ok" if isinstance(d,list) else "bad"))' 2>/dev/null)
if [ "$devs" = "ok" ]; then pass "api/state inputDevices is a list"; else fail "api/state inputDevices ($devs)"; fi
devs_shape=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin).get("inputDevices") or []; ok=all(isinstance(x.get("name"),str) and isinstance(x.get("sysname"),str) and isinstance(x.get("absolute"),bool) and isinstance(x.get("capabilities"),list) for x in d); print("ok" if ok else "bad")' 2>/dev/null)
if [ "$devs_shape" = "ok" ]; then pass "api/state inputDevices entry shape"; else fail "api/state inputDevices entry shape ($devs_shape)"; fi
cfg=$(curl -sf --max-time 2 "$BASE/api/config" 2>/dev/null)
if echo "$cfg" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if isinstance(d.get("layout",{}).get("gap"),int) and "grid" in d and "input" in d else 1)' 2>/dev/null; then
    pass "api/config snapshot"
else
    fail "api/config snapshot ($cfg)"
fi
before=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("appliedSeq",-1))' 2>/dev/null)
post -d '{"index":1}' "$BASE/api/workspace" >/dev/null 2>&1
after=-1
for _ in $(seq 1 40); do
    after=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("appliedSeq",-1))' 2>/dev/null)
    [ "$after" -gt "$before" ] 2>/dev/null && break
    sleep 0.1
done
if [ "$after" -gt "$before" ] 2>/dev/null; then pass "appliedSeq advances after mutation ($before -> $after)"; else fail "appliedSeq advances ($before -> $after)"; fi
post -d '{"index":0}' "$BASE/api/workspace" >/dev/null 2>&1
v=$(post -d '{"configure":{"layout":{"gap":11}}}' "$BASE/api/config/validate" 2>/dev/null)
if echo "$v" | python3 -c 'import json,sys; sys.exit(0 if json.load(sys.stdin).get("ok") is True else 1)' 2>/dev/null; then pass "api/config/validate valid"; else fail "api/config/validate valid ($v)"; fi
v=$(post -d '{"configure":{"grid":{"show":"yes","shw":1}},"typo":1}' "$BASE/api/config/validate" 2>/dev/null)
if echo "$v" | python3 -c 'import json,sys; d=json.load(sys.stdin); errs=d.get("errors",[]); sys.exit(0 if d.get("ok") is False and len(errs) >= 3 and any("configure.grid.shw" in e for e in errs) else 1)' 2>/dev/null; then pass "api/config/validate reports errors (incl. nested)"; else fail "api/config/validate errors ($v)"; fi
# キーボード/libinput設定: validate → configure適用 → api/state/api/configに公開
v=$(post -d '{"configure":{"keyboard":{"layout":"us","repeatDelay":250},"input":{"tapToClick":true,"accelProfile":"flat"}}}' "$BASE/api/config/validate" 2>/dev/null)
if echo "$v" | python3 -c 'import json,sys; sys.exit(0 if json.load(sys.stdin).get("ok") is True else 1)' 2>/dev/null; then pass "api/config/validate keyboard/input"; else fail "api/config/validate keyboard/input ($v)"; fi
post -d '{"keyboard":{"layout":"us","repeatDelay":250},"input":{"tapToClick":true,"accelProfile":"flat"}}' "$BASE/api/configure" >/dev/null 2>&1
kb=""
for _ in $(seq 1 40); do
    kb=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("keyboard",{}).get("layout",""))' 2>/dev/null)
    [ "$kb" = "us" ] && break
    sleep 0.1
done
if [ "$kb" = "us" ]; then pass "keyboard layout applied (us)"; else fail "keyboard layout applied (got '$kb')"; fi
cfg=$(curl -sf --max-time 2 "$BASE/api/config" 2>/dev/null)
if echo "$cfg" | python3 -c 'import json,sys; d=json.load(sys.stdin); k=d.get("keyboard",{}); i=d.get("inputDevices",{}); sys.exit(0 if k.get("layout")=="us" and k.get("repeatDelay")==250 and i.get("tapToClick") is True and i.get("accelProfile")=="flat" else 1)' 2>/dev/null; then pass "api/config keyboard/input snapshot"; else fail "api/config keyboard/input snapshot ($cfg)"; fi
# --- Q-6: JS/HTTP API の parity (入力契約の単一正本) ---
# 実装が受理するキーは HTTP の検証でも受理されること。
# `layout.preset` は実装済みだったが HTTP では 400 になっていた drift の回帰。
code=$(post -o /dev/null -w '%{http_code}' -d '{"layout":{"preset":"columns","gap":12}}' "$BASE/api/configure" 2>/dev/null)
if [ "$code" = "200" ]; then pass "api/configure accepts layout.preset"; else fail "api/configure accepts layout.preset (got $code)"; fi
layout_preset() {
    curl -sf --max-time 2 "$BASE/api/config" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("layout",{}).get("preset",""))' 2>/dev/null
}
preset=""
for _ in $(seq 1 40); do
    preset=$(layout_preset)
    [ "$preset" = "columns" ] && break
    sleep 0.1
done
if [ "$preset" = "columns" ]; then pass "layout.preset applied (columns)"; else fail "layout.preset applied (got '$preset')"; fi
# 同じキーを JS 経路 (`Misty.configure`) でも指定できる (parity)。
post -d '{"code":"Misty.configure({layout:{preset:\"rows\"}}); \"ok\""}' "$BASE/api/eval" >/dev/null 2>&1
preset=""
for _ in $(seq 1 40); do
    preset=$(layout_preset)
    [ "$preset" = "rows" ] && break
    sleep 0.1
done
if [ "$preset" = "rows" ]; then pass "JS configure applies layout.preset too"; else fail "JS configure applies layout.preset (got '$preset')"; fi
# keybinds の発火条件 (`when`) も HTTP で受け付けられる (JS のみ可だった drift)。
code=$(post -o /dev/null -w '%{http_code}' -d '[{"code":24,"action":"close","when":{"appId":"foot"}}]' "$BASE/api/keybinds" 2>/dev/null)
if [ "$code" = "200" ]; then pass "api/keybinds accepts when"; else fail "api/keybinds accepts when (got $code)"; fi
# 未知キーは HTTP では 400 (タイポ検出)。
code=$(post -o /dev/null -w '%{http_code}' -d '{"layout":{"presett":"columns"}}' "$BASE/api/configure" 2>/dev/null)
if [ "$code" = "400" ]; then pass "api/configure rejects an unknown key (400)"; else fail "api/configure rejects an unknown key (got $code)"; fi
# JS 経路は前方互換のため未知キーは無視するが、警告ログに出す (タイポ検出)。
post -d '{"code":"Misty.configure({layout:{presett:\"rows\"}}); \"ok\""}' "$BASE/api/eval" >/dev/null 2>&1
if wait_log 'configure\.layout\.presett: unknown key'; then
    pass "JS configure warns about an unknown key"
else
    fail "JS configure warns about an unknown key"
fi
# 検証 (状態を変えない) でも同じ受理キーになる。
v=$(post -d '{"configure":{"layout":{"preset":"columns","gap":12}}}' "$BASE/api/config/validate" 2>/dev/null)
if echo "$v" | python3 -c 'import json,sys; sys.exit(0 if json.load(sys.stdin).get("ok") is True else 1)' 2>/dev/null; then
    pass "api/config/validate accepts layout.preset"
else
    fail "api/config/validate accepts layout.preset ($v)"
fi
# テスト後の状態を戻す (以降のgroupの前提を壊さない)。
post -d '{"layout":{"gap":8,"margin":0,"preset":"grid"}}' "$BASE/api/configure" >/dev/null 2>&1
# 不正なidはCloseActiveへフォールバックせず400
code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST \
    -H "X-Misty-Token: $TOKEN" -d '{"id":"not-a-number"}' "$BASE/api/close" 2>/dev/null)
if [ "$code" = "400" ]; then pass "api/close invalid id (400)"; else fail "api/close invalid id (got $code)"; fi
# apply系APIも保存前に入力を検証して400を返す
code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST \
    -H "X-Misty-Token: $TOKEN" -d '{"grid":{"stepX":"bad"}}' "$BASE/api/configure" 2>/dev/null)
if [ "$code" = "400" ]; then pass "api/configure invalid payload (400)"; else fail "api/configure invalid payload (got $code)"; fi
code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST \
    -H "X-Misty-Token: $TOKEN" -d '{"id":4294967296}' "$BASE/api/window/flags" 2>/dev/null)
if [ "$code" = "400" ]; then pass "api/window/flags out-of-range id (400)"; else fail "api/window/flags out-of-range id (got $code)"; fi
e=$(post -d '{"code":"({sum: 1+2, ok: true})"}' "$BASE/api/eval" 2>/dev/null)
if echo "$e" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("ok") is True and d.get("result",{}).get("sum") == 3 else 1)' 2>/dev/null; then pass "api/eval result"; else fail "api/eval result ($e)"; fi
code=$(post -o /dev/null -w '%{http_code}' -d '{"code":"throw new Error(\"boom\")"}' "$BASE/api/eval" 2>/dev/null)
if [ "$code" = "400" ]; then pass "api/eval exception (400)"; else fail "api/eval exception (got $code)"; fi
tpl=$(curl -sf --max-time 2 "$BASE/api/templates" 2>/dev/null)
if echo "$tpl" | python3 -c 'import json,sys; d=json.load(sys.stdin); t=d.get("templates",[]); items=d.get("items",[]); dn={i.get("name"):i.get("displayName") for i in items}; sys.exit(0 if "alpha" in t and "beta" in t and dn.get("alpha")=="Alpha Fixture" and dn.get("beta")=="Beta" and "_shared" not in t else 1)' 2>/dev/null; then pass "api/templates lists fixture templates (+displayName)"; else fail "api/templates ($tpl)"; fi
# Misty.onFrame: 毎フレーム配送され、解除できる
# CI はソフトウェアGL (llvmpipe) で描画が遅く、フレームレートが数fps 程度
# しか出ない。「0.5秒で5回以上」という固定条件は環境依存で flaky になる。
# 「複数回 (3回以上) 呼ばれる」ことだけを、タイムアウト付きポーリングで確認する。
post -d '{"code":"globalThis.__f=0; globalThis.__off=Misty.onFrame(()=>{globalThis.__f++;}); 1"}' "$BASE/api/eval" >/dev/null 2>&1
fr=""
ticks=0
for _ in $(seq 1 60); do
    sleep 0.25
    fr=$(post -d '{"code":"globalThis.__f"}' "$BASE/api/eval" 2>/dev/null)
    ticks=$(echo "$fr" | python3 -c 'import json,sys; print(int(json.load(sys.stdin).get("result") or 0))' 2>/dev/null)
    [ -n "$ticks" ] || ticks=0
    if [ "$ticks" -ge 3 ] 2>/dev/null; then break; fi
done
post -d '{"code":"if(globalThis.__off){globalThis.__off();} 1"}' "$BASE/api/eval" >/dev/null 2>&1
if [ "$ticks" -ge 3 ] 2>/dev/null; then
    pass "Misty.onFrame ticks ($ticks)"
else
    fail "Misty.onFrame ticks ($ticks, $fr)"
fi
# ease/tween API (同期で確認できる範囲)
ea=$(post -d '{"code":"[typeof Misty.tween, Misty.ease(\"linear\")(0.25), Misty.ease(\"cubicOut\")(1)]"}' "$BASE/api/eval" 2>/dev/null)
if echo "$ea" | python3 -c 'import json,sys; d=json.load(sys.stdin); r=d.get("result"); sys.exit(0 if d.get("ok") and r and r[0]=="function" and abs(r[1]-0.25)<1e-6 and abs(r[2]-1)<1e-6 else 1)' 2>/dev/null; then pass "Misty.ease/tween API"; else fail "Misty.ease/tween API ($ea)"; fi
# コアはテンプレート配布物側の UX (`Misty.ui`) と通知 API を同梱しない。
ux=$(post -d '{"code":"[typeof Misty.ui, typeof Misty.notify, typeof Misty.dismissNotification, typeof Misty.notifications, typeof Misty.notificationZone]"}' "$BASE/api/eval" 2>/dev/null)
if echo "$ux" | python3 -c 'import json,sys; d=json.load(sys.stdin); r=d.get("result"); sys.exit(0 if d.get("ok") and r==["undefined","undefined","undefined","undefined","undefined"] else 1)' 2>/dev/null; then pass "Misty.ui and notification APIs are not bundled"; else fail "Misty.ui and notification APIs are not bundled ($ux)"; fi
post -d '{"code":"Misty.saveState({probe:42})"}' "$BASE/api/eval" >/dev/null 2>&1
sleep 0.2
st=$(post -d '{"code":"Misty.loadState()"}' "$BASE/api/eval" 2>/dev/null)
if echo "$st" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("result",{}).get("probe")==42 else 1)' 2>/dev/null; then pass "state persistence (save/load)"; else fail "state persistence ($st)"; fi
errs=$(curl -sf --max-time 2 "$BASE/api/errors" 2>/dev/null)
if echo "$errs" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("count",0) >= 1 and "boom" in str(d.get("errors")) else 1)' 2>/dev/null; then pass "api/errors captured"; else fail "api/errors captured ($errs)"; fi
post -d '{}' "$BASE/api/errors/clear" >/dev/null 2>&1
errs=$(curl -sf --max-time 2 "$BASE/api/errors" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("count",-1))' 2>/dev/null)
if [ "$errs" = "0" ]; then pass "api/errors clear"; else fail "api/errors clear (count=$errs)"; fi

echo "== globals =="
if command -v wayland-info >/dev/null 2>&1; then
    n=$(WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -cE '^interface:')
    if [ "$n" -ge 20 ]; then pass "globals ($n advertised)"; else fail "globals (only $n)"; fi
else
    echo "SKIP: wayland-info not installed"
fi

echo "== winit output transform =="
if command -v wayland-info >/dev/null 2>&1; then
    # Winit/EGLのY反転補正はrenderer-only。wl_outputへ広告する値には混ぜない。
    if WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -q 'output_transform: normal'; then
        pass "winit advertises normal output transform"
    else
        fail "winit advertises normal output transform"
    fi
else
    echo "SKIP: wayland-info not installed"
fi

echo "== idle-notify global =="
if command -v wayland-info >/dev/null 2>&1; then
    if WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -q 'ext_idle_notifier_v1'; then
        pass "ext_idle_notifier_v1 advertised"
    else
        fail "ext_idle_notifier_v1 advertised"
    fi
else
    echo "SKIP: wayland-info not installed"
fi

echo "== IME globals =="
if command -v wayland-info >/dev/null 2>&1; then
    ti=$(WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -c 'zwp_text_input_manager_v3')
    im=$(WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -c 'zwp_input_method_manager_v2')
    if [ "$ti" -ge 1 ]; then pass "zwp_text_input_manager_v3 advertised"; else fail "zwp_text_input_manager_v3 advertised"; fi
    if [ "$im" -ge 1 ]; then pass "zwp_input_method_manager_v2 advertised"; else fail "zwp_input_method_manager_v2 advertised"; fi
else
    echo "SKIP: wayland-info not installed"
fi
ime=$(curl -sf --max-time 2 "$BASE/api/ime" 2>/dev/null)
if echo "$ime" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("available") is True else 1)' 2>/dev/null; then
    pass "api/ime available"
else
    fail "api/ime available ($ime)"
fi

echo "== toplevel-tag global =="
if command -v wayland-info >/dev/null 2>&1; then
    if WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -q 'xdg_toplevel_tag_manager_v1'; then
        pass "xdg_toplevel_tag_manager_v1 advertised"
    else
        fail "xdg_toplevel_tag_manager_v1 advertised"
    fi
fi

echo "== output-management global =="
if command -v wayland-info >/dev/null 2>&1; then
    if WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -q 'zwlr_output_manager_v1'; then
        pass "zwlr_output_manager_v1 advertised"
    else
        fail "zwlr_output_manager_v1 advertised"
    fi
fi
if [ -x "$ROOT/target/debug/examples/fake-output-mgmt" ]; then
    out=$(WAYLAND_DISPLAY="$SOCK" "$ROOT/target/debug/examples/fake-output-mgmt" 2>/dev/null)
    if echo "$out" | grep -q 'head='; then
        pass "output-management head readback"
    else
        fail "output-management head readback ($out)"
    fi
fi

echo "== layer-shell global =="
if command -v wayland-info >/dev/null 2>&1; then
    if WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -q 'zwlr_layer_shell_v1'; then
        pass "zwlr_layer_shell_v1 advertised"
    else
        fail "zwlr_layer_shell_v1 advertised"
    fi
else
    echo "SKIP: wayland-info not installed"
fi

echo "== protocol globals =="
if command -v wayland-info >/dev/null 2>&1; then
    info=$(WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null)
    for g in zwp_pointer_constraints_v1 zwp_keyboard_shortcuts_inhibit_manager_v1 zwlr_data_control_manager_v1 ext_data_control_manager_v1 wp_tearing_control_manager_v1 ext_session_lock_manager_v1 zwlr_screencopy_manager_v1 zwp_pointer_gestures_v1 zxdg_exporter_v2 zxdg_importer_v2 wp_security_context_manager_v1; do
        if echo "$info" | grep -q "$g"; then pass "$g advertised"; else fail "$g advertised"; fi
    done
else
    echo "SKIP: wayland-info not installed"
fi

echo "== layer-shell surface =="
if command -v swaybg >/dev/null 2>&1; then
    WAYLAND_DISPLAY="$SOCK" swaybg -c 223344 -o '*' >/dev/null 2>&1 &
    SWAYBG_PID=$!
    n=""
    for _ in $(seq 1 40); do
        n=$(curl -sf --max-time 2 "$BASE/api/layers" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
        [ "$n" = "1" ] && break
        sleep 0.25
    done
    if [ "$n" = "1" ]; then pass "swaybg layer mapped (1)"; else fail "swaybg layer mapped ($n)"; fi
    layer=$(curl -sf --max-time 2 "$BASE/api/layers" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[0].get("layer") if d else "")' 2>/dev/null)
    if [ "$layer" = "background" ]; then pass "swaybg layer = background"; else fail "swaybg layer = background ($layer)"; fi
    ws=$(curl -sf --max-time 2 "$BASE/api/layers" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); v=d[0] if d else {}; print(1 if v.get("w",0) > 0 and v.get("h",0) > 0 else 0)' 2>/dev/null)
    if [ "$ws" = "1" ]; then pass "swaybg layer geometry"; else fail "swaybg layer geometry"; fi
    lm=$(curl -sf --max-time 2 "$BASE/api/layers" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); v=d[0] if d else {}; print(1 if isinstance(v.get("margin"),dict) and isinstance(v.get("anchor"),dict) and "exclusive_zone" in v else 0)' 2>/dev/null)
    if [ "$lm" = "1" ]; then pass "swaybg layer anchor/margin"; else fail "swaybg layer anchor/margin"; fi
    stop_pid "$SWAYBG_PID"
    SWAYBG_PID=""
    n=""
    for _ in $(seq 1 40); do
        n=$(curl -sf --max-time 2 "$BASE/api/layers" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
        [ "$n" = "0" ] && break
        sleep 0.25
    done
    if [ "$n" = "0" ]; then pass "swaybg layer destroyed (0)"; else fail "swaybg layer destroyed ($n)"; fi
else
    echo "SKIP: swaybg not installed"
fi

echo "== wlr-layer-shell client (headless) =="
# 外部の layer-shell クライアント (通知デーモン等) が headless でも描画完了と
# 入力処理を進められることを検証する。headless は描画しないが、client commit に
# 対して frame callback を返し、forward:true の合成 pointer 入力が layer 面へ
# 届く必要がある (mako の通知表示・クリック dismiss の回帰)。
WLC_SOCK="wayland-misty-wlc-$$-$RANDOM"
WLC_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
WLC_BASE="http://127.0.0.1:$WLC_PORT"
WLC_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-wlc-$$-$RANDOM.sock"
WLC_LOG=$(mktemp /tmp/misty-wlc-XXXXXX.log)
WLC_STATE=$(mktemp /tmp/misty-wlc-state-XXXXXX.json)
WLC_STATE2=$(mktemp /tmp/misty-wlc-state2-XXXXXX.json)
WLC_STATE3=$(mktemp /tmp/misty-wlc-state3-XXXXXX.json)
WLC_STATE4=$(mktemp /tmp/misty-wlc-state4-XXXXXX.json)
rm -f "$WLC_STATE" "$WLC_STATE2" "$WLC_STATE3" "$WLC_STATE4" \
    "$RUNTIME_DIR/$WLC_SOCK" "$RUNTIME_DIR/$WLC_SOCK.lock" "$WLC_BRIDGE_SOCK"
wlclient_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
wlclient_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$ROOT/examples/grid.js" \
    MISTY_SOCKET="$WLC_SOCK" MISTY_BRIDGE_PORT="$WLC_PORT" \
    MISTY_BRIDGE_SOCK="$WLC_BRIDGE_SOCK" \
    "$BIN" >"$WLC_LOG" 2>&1 &
WLC_PID=$!
WLC_CLIENT_PID=""
wlc_booted=0
for _ in $(seq 1 100); do
    if wlclient_get "$WLC_BASE/api/output" >/dev/null 2>&1; then
        wlc_booted=1
        break
    fi
    if ! kill -0 "$WLC_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$wlc_booted" = 1 ]; then pass "layer-shell client: headless boot"; else fail "layer-shell client: headless boot"; fi

WAYLAND_DISPLAY="$WLC_SOCK" \
    FAKE_LAYER_STATE="$WLC_STATE" \
    FAKE_LAYER_ANCHOR="top,right" FAKE_LAYER_WIDTH=400 FAKE_LAYER_HEIGHT=100 \
    "$FAKE_LAYER_CLIENT_BIN" >"$WLC_LOG.client1" 2>&1 &
WLC_CLIENT_PID=$!
wlc_state=""
for _ in $(seq 1 80); do
    wlc_state=$(cat "$WLC_STATE" 2>/dev/null || true)
    if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("configured") else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("configured") is True and d.get("configured_width")==400 and d.get("configured_height")==100); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell client: configure and buffer commit"
else
    fail "layer-shell client: configure and buffer commit ($wlc_state)"
fi
# headless は描画しないが commit に対して frame callback を返す。
for _ in $(seq 1 50); do
    wlc_state=$(cat "$WLC_STATE" 2>/dev/null || true)
    if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("frame_callbacks_done",0)>=1 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("frame_callbacks_done",0)>=1 and not d.get("error")); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell client: headless delivers frame callbacks"
else
    fail "layer-shell client: headless delivers frame callbacks ($wlc_state)"
fi

wlc_layers=""
for _ in $(seq 1 50); do
    wlc_layers=$(wlclient_get "$WLC_BASE/api/layers")
    if echo "$wlc_layers" | python3 -c 'import json,sys; d=json.load(sys.stdin); x=d[0] if d else {}; g=x.get("anchor") or {}; ok=(len(d)==1 and x.get("namespace")=="fake-layer-shell" and x.get("layer")=="overlay" and x.get("x")==400 and x.get("y")==0 and x.get("w")==400 and x.get("h")==100 and g.get("top") is True and g.get("right") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_layers" | python3 -c 'import json,sys; d=json.load(sys.stdin); x=d[0] if d else {}; g=x.get("anchor") or {}; ok=(len(d)==1 and x.get("namespace")=="fake-layer-shell" and x.get("layer")=="overlay" and x.get("x")==400 and x.get("y")==0 and x.get("w")==400 and x.get("h")==100 and g.get("top") is True and g.get("right") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell client: anchored geometry in /api/layers"
else
    fail "layer-shell client: anchored geometry in /api/layers ($wlc_layers)"
fi

# 合成 pointer-motion (forward:true) が client の layer surface に届く。
# 最初の motion は focus 遷移なので wl_pointer.enter だけが届き、2 回目で motion
# が届く (どちらも surface local 座標は 100,50)。
wlclient_post -d '{"type":"pointer-motion","x":500,"y":50,"forward":true}' "$WLC_BASE/api/input" >/dev/null
wlclient_post -d '{"type":"pointer-motion","x":500,"y":50,"forward":true}' "$WLC_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    wlc_state=$(cat "$WLC_STATE" 2>/dev/null || true)
    if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=d.get("last_pointer") or [0,0]; ok=(d.get("enter_count",0)>=1 and d.get("motion_count",0)>=1 and abs(p[0]-100)<1.5 and abs(p[1]-50)<1.5); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=d.get("last_pointer") or [0,0]; ok=(d.get("enter_count",0)>=1 and d.get("motion_count",0)>=1 and abs(p[0]-100)<1.5 and abs(p[1]-50)<1.5); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell client: forwarded pointer motion reaches layer surface"
else
    fail "layer-shell client: forwarded pointer motion reaches layer surface ($wlc_state)"
fi
# 合成 pointer-button (forward:true) の press/release が届く。
wlclient_post -d '{"type":"pointer-button","button":272,"pressed":true,"forward":true,"x":500,"y":50}' "$WLC_BASE/api/input" >/dev/null
wlclient_post -d '{"type":"pointer-button","button":272,"pressed":false,"forward":true,"x":500,"y":50}' "$WLC_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    wlc_state=$(cat "$WLC_STATE" 2>/dev/null || true)
    if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("last_button")==272 and d.get("button_press_count",0)>=1 and d.get("button_release_count",0)>=1); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("last_button")==272 and d.get("button_press_count",0)>=1 and d.get("button_release_count",0)>=1); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell client: forwarded pointer button reaches layer surface"
else
    fail "layer-shell client: forwarded pointer button reaches layer surface ($wlc_state)"
fi
stop_pid "$WLC_CLIENT_PID"
WLC_CLIENT_PID=""
for _ in $(seq 1 60); do
    wlc_layers=$(wlclient_get "$WLC_BASE/api/layers")
    if echo "$wlc_layers" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==0 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done

# 左クリックで layer surface を破棄するクライアント (mako と同じ dismiss 経路)。
WAYLAND_DISPLAY="$WLC_SOCK" \
    FAKE_LAYER_STATE="$WLC_STATE2" \
    FAKE_LAYER_ANCHOR="top,right" FAKE_LAYER_WIDTH=400 FAKE_LAYER_HEIGHT=100 \
    FAKE_LAYER_DISMISS_ON_CLICK=1 \
    "$FAKE_LAYER_CLIENT_BIN" >"$WLC_LOG.client2" 2>&1 &
WLC_CLIENT_PID=$!
for _ in $(seq 1 80); do
    wlc_state=$(cat "$WLC_STATE2" 2>/dev/null || true)
    if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("ready") else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
for _ in $(seq 1 50); do
    wlc_layers=$(wlclient_get "$WLC_BASE/api/layers")
    if echo "$wlc_layers" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==1 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
wlclient_post -d '{"type":"pointer-motion","x":500,"y":50,"forward":true}' "$WLC_BASE/api/input" >/dev/null
wlclient_post -d '{"type":"pointer-button","button":272,"pressed":true,"forward":true,"x":500,"y":50}' "$WLC_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    wlc_state=$(cat "$WLC_STATE2" 2>/dev/null || true)
    if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("unmap_synced") else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
for _ in $(seq 1 60); do
    wlc_layers=$(wlclient_get "$WLC_BASE/api/layers")
    if echo "$wlc_layers" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==0 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("button_press_count",0)>=1 and d.get("unmapped") is True and d.get("unmap_synced") is True and not d.get("error")); sys.exit(0 if ok else 1)' 2>/dev/null && \
   echo "$wlc_layers" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==0 else 1)' 2>/dev/null; then
    pass "layer-shell client: click dismiss removes the layer surface"
else
    fail "layer-shell client: click dismiss removes the layer surface (state=$wlc_state layers=$wlc_layers)"
fi
stop_pid "$WLC_CLIENT_PID"
WLC_CLIENT_PID=""

# Waybar-style top bar with an exclusive zone. A layer surface commit/destroy
# must refresh usable area and re-layout windows without an explicit relayout,
# and the focused output argument must expose usableX/Y/W/H.
WLC_CLIENT_PID=""
wlclient_post -d '{"code":"globalThis.__exclusiveProbe=null; globalThis.__misty_on_layout=(windows,output)=>{const ux=Number.isFinite(output.usableX)?output.usableX:0;const uy=Number.isFinite(output.usableY)?output.usableY:0;const uw=Number.isFinite(output.usableW)?output.usableW:output.w;const uh=Number.isFinite(output.usableH)?output.usableH:output.h;globalThis.__exclusiveProbe={w:output.w,h:output.h,usableX:output.usableX,usableY:output.usableY,usableW:output.usableW,usableH:output.usableH};return windows.map(w=>({id:w.id,x:ux+7,y:uy+11,w:Math.max(1,uw-14),h:Math.max(1,uh-22)}));}; Misty.relayout(); 1"}' "$WLC_BASE/api/eval" >/dev/null
wlclient_post -d '{"cmd":"foot"}' "$WLC_BASE/api/spawn" >/dev/null
wlc_win=""
for _ in $(seq 1 80); do
    wlc_win=$(wlclient_get "$WLC_BASE/api/windows" | python3 -c 'import json,sys; d=json.load(sys.stdin); print("%s %s %s %s" % (d[0].get("x"),d[0].get("y"),d[0].get("w"),d[0].get("h"))) if len(d)==1 else sys.exit(1)' 2>/dev/null || true)
    [ "$wlc_win" = "7 11 786 578" ] && break
    sleep 0.1
done
if [ "$wlc_win" = "7 11 786 578" ]; then
    pass "layer-shell exclusive zone: window starts in the full output before the bar"
else
    fail "layer-shell exclusive zone: baseline window geometry ($wlc_win)"
fi
WAYLAND_DISPLAY="$WLC_SOCK" \
    FAKE_LAYER_STATE="$WLC_STATE3" \
    FAKE_LAYER_ANCHOR="top,left,right" FAKE_LAYER_WIDTH=800 FAKE_LAYER_HEIGHT=32 \
    FAKE_LAYER_LAYER=top FAKE_LAYER_NAMESPACE="exclusive-bar" \
    FAKE_LAYER_EXCLUSIVE_ZONE=32 FAKE_LAYER_TIMEOUT_SECONDS=30 \
    "$FAKE_LAYER_CLIENT_BIN" >"$WLC_LOG.client3" 2>&1 &
WLC_CLIENT_PID=$!
wlc_outputs=""
for _ in $(seq 1 80); do
    wlc_outputs=$(wlclient_get "$WLC_BASE/api/outputs")
    if echo "$wlc_outputs" | python3 -c 'import json,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if o.get("usableX")==0 and o.get("usableY")==32 and o.get("usableW")==800 and o.get("usableH")==568 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_outputs" | python3 -c 'import json,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if o.get("usableX")==0 and o.get("usableY")==32 and o.get("usableW")==800 and o.get("usableH")==568 else 1)' 2>/dev/null; then
    pass "layer-shell exclusive zone: /api/outputs usable area updates on commit without relayout"
else
    fail "layer-shell exclusive zone: /api/outputs usable area on commit ($wlc_outputs)"
fi
wlc_out=""
for _ in $(seq 1 40); do
    wlc_out=$(wlclient_get "$WLC_BASE/api/output")
    if echo "$wlc_out" | python3 -c 'import json,sys; d=json.load(sys.stdin); u=d.get("usable") or {}; sys.exit(0 if u.get("x")==0 and u.get("y")==32 and u.get("w")==800 and u.get("h")==568 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_out" | python3 -c 'import json,sys; d=json.load(sys.stdin); u=d.get("usable") or {}; sys.exit(0 if u.get("x")==0 and u.get("y")==32 and u.get("w")==800 and u.get("h")==568 else 1)' 2>/dev/null; then
    pass "layer-shell exclusive zone: Misty.output().usable snapshot updates on commit"
else
    fail "layer-shell exclusive zone: output snapshot usable ($wlc_out)"
fi
wlc_win=""
for _ in $(seq 1 80); do
    wlc_win=$(wlclient_get "$WLC_BASE/api/windows" | python3 -c 'import json,sys; d=json.load(sys.stdin); print("%s %s %s %s" % (d[0].get("x"),d[0].get("y"),d[0].get("w"),d[0].get("h"))) if len(d)==1 else sys.exit(1)' 2>/dev/null || true)
    [ "$wlc_win" = "7 43 786 546" ] && break
    sleep 0.1
done
if [ "$wlc_win" = "7 43 786 546" ]; then
    pass "layer-shell exclusive zone: layout hook usable fields re-layout windows below the bar"
else
    fail "layer-shell exclusive zone: window re-layout below bar ($wlc_win)"
fi
exclusive_probe=$(wlclient_post -d '{"code":"globalThis.__exclusiveProbe"}' "$WLC_BASE/api/eval")
if echo "$exclusive_probe" | python3 -c 'import json,sys; r=(json.load(sys.stdin).get("result") or {}); sys.exit(0 if r.get("w")==800 and r.get("h")==600 and r.get("usableX")==0 and r.get("usableY")==32 and r.get("usableW")==800 and r.get("usableH")==568 else 1)' 2>/dev/null; then
    pass "layout: focused output argument includes usable* fields"
else
    fail "layout: focused output argument usable* fields ($exclusive_probe)"
fi
stop_pid "$WLC_CLIENT_PID"
WLC_CLIENT_PID=""
for _ in $(seq 1 80); do
    wlc_outputs=$(wlclient_get "$WLC_BASE/api/outputs")
    wlc_win=$(wlclient_get "$WLC_BASE/api/windows" | python3 -c 'import json,sys; d=json.load(sys.stdin); print("%s %s %s %s" % (d[0].get("x"),d[0].get("y"),d[0].get("w"),d[0].get("h"))) if len(d)==1 else sys.exit(1)' 2>/dev/null || true)
    if echo "$wlc_outputs" | python3 -c 'import json,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if o.get("usableY")==0 and o.get("usableH")==600 else 1)' 2>/dev/null && \
       [ "$wlc_win" = "7 11 786 578" ]; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_outputs" | python3 -c 'import json,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if o.get("usableY")==0 and o.get("usableH")==600 else 1)' 2>/dev/null && \
   [ "$wlc_win" = "7 11 786 578" ]; then
    pass "layer-shell exclusive zone: destroy clears usable area and restores window layout"
else
    fail "layer-shell exclusive zone: destroy restores usable/layout (outputs=$wlc_outputs window=$wlc_win)"
fi

# Launcher-style layer surface with keyboard_interactivity=exclusive must get
# keyboard focus as soon as it is mapped, without a pointer click.
WAYLAND_DISPLAY="$WLC_SOCK" \
    FAKE_LAYER_STATE="$WLC_STATE4" \
    FAKE_LAYER_ANCHOR="top,right" FAKE_LAYER_WIDTH=400 FAKE_LAYER_HEIGHT=100 \
    FAKE_LAYER_LAYER=overlay FAKE_LAYER_NAMESPACE="keyboard-exclusive" \
    FAKE_LAYER_KEYBOARD_EXCLUSIVE=1 FAKE_LAYER_TIMEOUT_SECONDS=30 \
    "$FAKE_LAYER_CLIENT_BIN" >"$WLC_LOG.client4" 2>&1 &
WLC_CLIENT_PID=$!
for _ in $(seq 1 80); do
    wlc_state=$(cat "$WLC_STATE4" 2>/dev/null || true)
    if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("ready") else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
wlclient_post -d '{"type":"key","code":9,"pressed":true,"forward":true}' "$WLC_BASE/api/input" >/dev/null
wlclient_post -d '{"type":"key","code":9,"pressed":false,"forward":true}' "$WLC_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    wlc_state=$(cat "$WLC_STATE4" 2>/dev/null || true)
    if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("key_press_count",0)>=1 and d.get("key_release_count",0)>=1 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$wlc_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("key_press_count",0)>=1 and d.get("key_release_count",0)>=1 and not d.get("error")); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell keyboard exclusive: mapped surface receives keys without a pointer click"
else
    fail "layer-shell keyboard exclusive: key delivery without click ($wlc_state)"
fi
stop_pid "$WLC_CLIENT_PID"
WLC_CLIENT_PID=""
for _ in $(seq 1 60); do
    wlc_layers=$(wlclient_get "$WLC_BASE/api/layers")
    if echo "$wlc_layers" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if not any(x.get("namespace")=="keyboard-exclusive" for x in d) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done

stop_pid "$WLC_PID"
WLC_PID=""
if [ -s "$WLC_LOG" ]; then
    cp "$WLC_LOG" /tmp/misty-wlc-last.log
fi
rm -f "$RUNTIME_DIR/$WLC_SOCK" "$RUNTIME_DIR/$WLC_SOCK.lock" "$WLC_BRIDGE_SOCK" \
    "$WLC_LOG" "$WLC_STATE" "$WLC_STATE2" "$WLC_STATE3" "$WLC_STATE4" \
    "$WLC_LOG.client1" "$WLC_LOG.client2" "$WLC_LOG.client3" "$WLC_LOG.client4"
sleep 1

echo "== XDG popup parent/child menu (headless) =="
# IV-5: parent popup (menu) の上に child popup (submenu) を重ねたとき、
# 子が親より前面で入力を受け、親だけの領域は親が受けること。root toplevel の
# close で child → parent → toplevel の順に破棄されることを protocol 経由で検証する。
XDP_SOCK="wayland-misty-xdp-$$-$RANDOM"
XDP_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
XDP_BASE="http://127.0.0.1:$XDP_PORT"
XDP_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-xdp-$$-$RANDOM.sock"
XDP_LOG=$(mktemp /tmp/misty-xdp-XXXXXX.log)
XDP_STATE=$(mktemp /tmp/misty-xdp-state-XXXXXX.json)
rm -f "$XDP_STATE" "$RUNTIME_DIR/$XDP_SOCK" "$RUNTIME_DIR/$XDP_SOCK.lock" "$XDP_BRIDGE_SOCK"
popup_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
popup_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$ROOT/examples/grid.js" \
    MISTY_SOCKET="$XDP_SOCK" MISTY_BRIDGE_PORT="$XDP_PORT" \
    MISTY_BRIDGE_SOCK="$XDP_BRIDGE_SOCK" \
    "$BIN" >"$XDP_LOG" 2>&1 &
XDP_PID=$!
XDP_CLIENT_PID=""
xdp_booted=0
for _ in $(seq 1 100); do
    if popup_get "$XDP_BASE/api/output" >/dev/null 2>&1; then
        xdp_booted=1
        break
    fi
    if ! kill -0 "$XDP_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$xdp_booted" = 1 ]; then pass "XDG popup: headless boot"; else fail "XDG popup: headless boot"; fi

WAYLAND_DISPLAY="$XDP_SOCK" FAKE_XDG_POPUP_STATE="$XDP_STATE" \
    FAKE_XDG_POPUP_TIMEOUT_SECONDS=30 \
    "$FAKE_XDG_POPUP_BIN" >"$XDP_LOG.client" 2>&1 &
XDP_CLIENT_PID=$!
xdp_state=""
for _ in $(seq 1 100); do
    xdp_state=$(cat "$XDP_STATE" 2>/dev/null || true)
    if echo "$xdp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("ready") is True and d.get("parent_buffer_committed") and d.get("child_buffer_committed") and (d.get("parent_configure") or [0,0,0,0])[2] > 0 and (d.get("child_configure") or [0,0,0,0])[2] > 0); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    kill -0 "$XDP_CLIENT_PID" 2>/dev/null || break
    sleep 0.1
done
if echo "$xdp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("ready") is True and d.get("parent_buffer_committed") is True and d.get("child_buffer_committed") is True and (d.get("parent_configure") or [0,0,0,0])[2] > 0 and (d.get("child_configure") or [0,0,0,0])[2] > 0 and not d.get("error")); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "XDG popup: parent and child popups configured and committed"
else
    fail "XDG popup: parent and child popups configured and committed ($xdp_state)"
fi
xdp_win=""
for _ in $(seq 1 80); do
    xdp_win=$(popup_get "$XDP_BASE/api/windows")
    xdp_state=$(cat "$XDP_STATE" 2>/dev/null || true)
    if XDP_WIN="$xdp_win" XDP_STATE="$xdp_state" python3 -c 'import json,sys,os; ws=json.loads(os.environ["XDP_WIN"]); s=json.loads(os.environ["XDP_STATE"]); w=ws[0] if ws else {}; sys.exit(0 if len(ws)==1 and w.get("w")==s.get("root_width") and w.get("h")==s.get("root_height") and w.get("w",0)>0 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
xdp_coords=$(XDP_WIN="$xdp_win" XDP_STATE="$xdp_state" python3 -c 'import json,sys,os; ws=json.loads(os.environ["XDP_WIN"]); s=json.loads(os.environ["XDP_STATE"]); w=ws[0]; pc=s["parent_configure"]; cc=s["child_configure"]; print(w["x"]+pc[0]+cc[0]+cc[2]//2, w["y"]+pc[1]+cc[1]+cc[3]//2, w["x"]+pc[0]+pc[2]-10, w["y"]+pc[1]+pc[3]-10)' 2>/dev/null || true)
if [ -n "$xdp_coords" ]; then
    set -- $xdp_coords
    XDP_CHILD_X=$1; XDP_CHILD_Y=$2; XDP_PARENT_X=$3; XDP_PARENT_Y=$4
    # child 領域 (child が parent と重なっている中心) をクリックする。
    popup_post -d "{\"type\":\"pointer-motion\",\"x\":$XDP_CHILD_X,\"y\":$XDP_CHILD_Y,\"forward\":true}" "$XDP_BASE/api/input" >/dev/null
    popup_post -d "{\"type\":\"pointer-motion\",\"x\":$XDP_CHILD_X,\"y\":$XDP_CHILD_Y,\"forward\":true}" "$XDP_BASE/api/input" >/dev/null
    popup_post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"forward\":true,\"x\":$XDP_CHILD_X,\"y\":$XDP_CHILD_Y}" "$XDP_BASE/api/input" >/dev/null
    popup_post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false,\"forward\":true,\"x\":$XDP_CHILD_X,\"y\":$XDP_CHILD_Y}" "$XDP_BASE/api/input" >/dev/null
    xdp_state=""
    XDP_STATE="$XDP_STATE" python3 - <<'PYEOF' >/dev/null 2>&1 || true
import json, os, time
path = os.environ['XDP_STATE']
deadline = time.time() + 5
while time.time() < deadline:
    try:
        d = json.load(open(path))
    except Exception:
        time.sleep(0.05); continue
    if d.get('presses', [0,0,0])[2] >= 1 and d.get('releases', [0,0,0])[2] >= 1:
        break
    time.sleep(0.05)
PYEOF
    xdp_state=$(cat "$XDP_STATE" 2>/dev/null || true)
    if echo "$xdp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); cc=d.get("child_configure") or [0,0,0,0]; lp=(d.get("last_local") or [None,None,None])[2] or [0,0]; ok=(d.get("enters",[0,0,0])[2]>=1 and d.get("presses",[0,0,0])[2]==1 and d.get("releases",[0,0,0])[2]==1 and d.get("presses",[0,0,0])[1]==0 and abs(lp[0]-cc[2]/2)<1.5 and abs(lp[1]-cc[3]/2)<1.5 and lp[1]>=1); sys.exit(0 if ok else 1)' 2>/dev/null; then
        pass "XDG popup: child popup is above parent and receives pointer input"
    else
        fail "XDG popup: child popup is above parent and receives pointer input ($xdp_state)"
    fi
    # parent 領域のみの点をクリックする (child の外)。
    popup_post -d "{\"type\":\"pointer-motion\",\"x\":$XDP_PARENT_X,\"y\":$XDP_PARENT_Y,\"forward\":true}" "$XDP_BASE/api/input" >/dev/null
    popup_post -d "{\"type\":\"pointer-motion\",\"x\":$XDP_PARENT_X,\"y\":$XDP_PARENT_Y,\"forward\":true}" "$XDP_BASE/api/input" >/dev/null
    popup_post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"forward\":true,\"x\":$XDP_PARENT_X,\"y\":$XDP_PARENT_Y}" "$XDP_BASE/api/input" >/dev/null
    popup_post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false,\"forward\":true,\"x\":$XDP_PARENT_X,\"y\":$XDP_PARENT_Y}" "$XDP_BASE/api/input" >/dev/null
    XDP_STATE="$XDP_STATE" python3 - <<'PYEOF' >/dev/null 2>&1 || true
import json, os, time
path = os.environ['XDP_STATE']
deadline = time.time() + 5
while time.time() < deadline:
    try:
        d = json.load(open(path))
    except Exception:
        time.sleep(0.05); continue
    if d.get('presses', [0,0,0])[1] >= 1 and d.get('releases', [0,0,0])[1] >= 1:
        break
    time.sleep(0.05)
PYEOF
    xdp_state=$(cat "$XDP_STATE" 2>/dev/null || true)
    if echo "$xdp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); pc=d.get("parent_configure") or [0,0,0,0]; lp=(d.get("last_local") or [None,None,None])[1] or [0,0]; ok=(d.get("enters",[0,0,0])[1]==1 and d.get("presses",[0,0,0])[1]==1 and d.get("releases",[0,0,0])[1]==1 and d.get("presses",[0,0,0])[2]==1 and abs(lp[0]-(pc[2]-10))<1.5 and abs(lp[1]-(pc[3]-10))<1.5 and d.get("error") is None); sys.exit(0 if ok else 1)' 2>/dev/null; then
        pass "XDG popup: parent popup receives pointer input outside the child"
    else
        fail "XDG popup: parent popup receives pointer input outside the child ($xdp_state)"
    fi

    # root toplevel を close し、child → parent → toplevel の順に破棄されること。
    xdp_id=$(echo "$xdp_win" | python3 -c 'import json,sys; ws=json.load(sys.stdin); print(ws[0].get("id",1) if ws else 1)' 2>/dev/null || echo 1)
    popup_post -d "{\"id\":$xdp_id}" "$XDP_BASE/api/close" >/dev/null
    XDP_STATE="$XDP_STATE" python3 - <<'PYEOF' >/dev/null 2>&1 || true
import json, os, time
path = os.environ['XDP_STATE']
deadline = time.time() + 5
while time.time() < deadline:
    try:
        d = json.load(open(path))
    except Exception:
        time.sleep(0.05); continue
    if d.get('close_synced') is True:
        break
    time.sleep(0.05)
PYEOF
    xdp_state=$(cat "$XDP_STATE" 2>/dev/null || true)
    xdp_windows_after=""
    for _ in $(seq 1 60); do
        xdp_windows_after=$(popup_get "$XDP_BASE/api/windows")
        if echo "$xdp_windows_after" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==0 else 1)' 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if echo "$xdp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("close_received") is True and d.get("closed") is True and d.get("close_synced") is True and d.get("child_destroyed") is True and d.get("parent_destroyed") is True and d.get("error") is None); sys.exit(0 if ok else 1)' 2>/dev/null && \
       echo "$xdp_windows_after" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==0 else 1)' 2>/dev/null; then
        pass "XDG popup: close destroys child then parent then toplevel"
    else
        fail "XDG popup: close destroys child then parent then toplevel (state=$xdp_state windows=$xdp_windows_after)"
    fi
else
    fail "XDG popup: window geometry ready ($xdp_win / $xdp_state)"
fi
stop_pid "$XDP_CLIENT_PID"
XDP_CLIENT_PID=""
stop_pid "$XDP_PID"
XDP_PID=""
if [ -s "$XDP_LOG" ]; then
    cp "$XDP_LOG" /tmp/misty-xdp-last.log
fi
rm -f "$RUNTIME_DIR/$XDP_SOCK" "$RUNTIME_DIR/$XDP_SOCK.lock" "$XDP_BRIDGE_SOCK" \
    "$XDP_LOG" "$XDP_STATE" "$XDP_LOG.client"
sleep 1

echo "== wlr-layer-shell multi-output / transform (headless) =="
# IV-6: 2出力 headless で、2番目の出力を指定した layer surface が anchor 通りに
# 配置され、出力1の transform (90度) に追随して再配置され、入力座標も一致する
# ことを検証する。headless の層は出力ローカル座標を /api/layers に返す。
MLS_SOCK="wayland-misty-mls-$$-$RANDOM"
MLS_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
MLS_BASE="http://127.0.0.1:$MLS_PORT"
MLS_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-mls-$$-$RANDOM.sock"
MLS_LOG=$(mktemp /tmp/misty-mls-XXXXXX.log)
MLS_STATE=$(mktemp /tmp/misty-mls-state-XXXXXX.json)
MLS_OMSTATE=$(mktemp /tmp/misty-mls-om-XXXXXX.state)
MLS_OMLOG=$(mktemp /tmp/misty-mls-om-XXXXXX.log)
rm -f "$MLS_STATE" "$MLS_OMSTATE" "$MLS_OMLOG" \
    "$RUNTIME_DIR/$MLS_SOCK" "$RUNTIME_DIR/$MLS_SOCK.lock" "$MLS_BRIDGE_SOCK"
mls_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
mls_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=2 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$ROOT/examples/grid.js" \
    MISTY_SOCKET="$MLS_SOCK" MISTY_BRIDGE_PORT="$MLS_PORT" \
    MISTY_BRIDGE_SOCK="$MLS_BRIDGE_SOCK" \
    "$BIN" >"$MLS_LOG" 2>&1 &
MLS_PID=$!
MLS_CLIENT_PID=""
mls_booted=0
for _ in $(seq 1 100); do
    if mls_get "$MLS_BASE/api/outputs" >/dev/null 2>&1; then
        mls_booted=1
        break
    fi
    if ! kill -0 "$MLS_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$mls_booted" = 1 ]; then pass "layer-shell multi-output: headless boot"; else fail "layer-shell multi-output: headless boot"; fi

WAYLAND_DISPLAY="$MLS_SOCK" FAKE_LAYER_STATE="$MLS_STATE" \
    FAKE_LAYER_OUTPUT_INDEX=1 FAKE_LAYER_ANCHOR="top,right" \
    FAKE_LAYER_WIDTH=400 FAKE_LAYER_HEIGHT=100 \
    FAKE_LAYER_NAMESPACE="multi-output-layer" FAKE_LAYER_TIMEOUT_SECONDS=30 \
    "$FAKE_LAYER_CLIENT_BIN" >"$MLS_LOG.client" 2>&1 &
MLS_CLIENT_PID=$!
mls_state=""
for _ in $(seq 1 100); do
    mls_state=$(cat "$MLS_STATE" 2>/dev/null || true)
    if echo "$mls_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("configured") is True and d.get("configured_width")==400 and d.get("configured_height")==100 and not d.get("error") else 1)' 2>/dev/null; then
        break
    fi
    kill -0 "$MLS_CLIENT_PID" 2>/dev/null || break
    sleep 0.1
done
if echo "$mls_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("configured") is True and d.get("configured_width")==400 and d.get("configured_height")==100 and d.get("output_index")==1 and d.get("error") is None); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell multi-output: configure on the second output"
else
    fail "layer-shell multi-output: configure on the second output ($mls_state)"
fi
mls_layers=""
for _ in $(seq 1 60); do
    mls_layers=$(mls_get "$MLS_BASE/api/layers")
    if echo "$mls_layers" | python3 -c 'import json,sys; d=json.load(sys.stdin); x=d[0] if d else {}; a=x.get("anchor") or {}; ok=(len(d)==1 and x.get("output")=="misty-headless-1" and x.get("namespace")=="multi-output-layer" and x.get("x")==400 and x.get("y")==0 and x.get("w")==400 and x.get("h")==100 and a.get("top") is True and a.get("right") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$mls_layers" | python3 -c 'import json,sys; d=json.load(sys.stdin); x=d[0] if d else {}; a=x.get("anchor") or {}; ok=(len(d)==1 and x.get("output")=="misty-headless-1" and x.get("namespace")=="multi-output-layer" and x.get("x")==400 and x.get("y")==0 and x.get("w")==400 and x.get("h")==100 and a.get("top") is True and a.get("right") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell multi-output: layer is anchored on the second output"
else
    fail "layer-shell multi-output: layer is anchored on the second output ($mls_layers)"
fi
mls_outputs=$(mls_get "$MLS_BASE/api/outputs")
if echo "$mls_outputs" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(len(d)==2 and all(o.get("usableX")==0 and o.get("usableY")==0 and o.get("usableW")==o.get("w") and o.get("usableH")==o.get("h") for o in d)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "multi-output: usable area coordinates are output-local"
else
    fail "multi-output: usable area coordinates are output-local ($mls_outputs)"
fi

# 2番目の出力 (origin x=800) の layer (local x=400, w=400) 上の点を送る。
# global (1250,50) は layer-local (50,50) になる。
mls_post -d '{"type":"pointer-motion","x":1250,"y":50,"forward":true}' "$MLS_BASE/api/input" >/dev/null
mls_post -d '{"type":"pointer-motion","x":1250,"y":50,"forward":true}' "$MLS_BASE/api/input" >/dev/null
mls_state=""
for _ in $(seq 1 60); do
    mls_state=$(cat "$MLS_STATE" 2>/dev/null || true)
    if echo "$mls_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=d.get("last_pointer") or [0,0]; ok=(d.get("enter_count",0)>=1 and d.get("motion_count",0)>=1 and abs(p[0]-50)<1.5 and abs(p[1]-50)<1.5); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$mls_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=d.get("last_pointer") or [0,0]; ok=(d.get("enter_count",0)>=1 and d.get("motion_count",0)>=1 and abs(p[0]-50)<1.5 and abs(p[1]-50)<1.5 and not d.get("error")); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell multi-output: pointer on the second output reaches the layer"
else
    fail "layer-shell multi-output: pointer on the second output reaches the layer ($mls_state)"
fi

# 出力1 (2番目, head index 1) を90度・270度に回転する。どちらも logical size が
# 800x600 → 600x800 になり、右寄せ layer が x=200 (local) に再配置される。
mls_layers_at_x() {
    local want="$1"
    for _ in $(seq 1 80); do
        mls_layers=$(mls_get "$MLS_BASE/api/layers")
        if echo "$mls_layers" | python3 -c 'import json,sys; want=int(sys.argv[1]); d=json.load(sys.stdin); x=d[0] if d else {}; ok=(len(d)==1 and x.get("output")=="misty-headless-1" and x.get("x")==want and x.get("y")==0 and x.get("w")==400 and x.get("h")==100); sys.exit(0 if ok else 1)' "$want" 2>/dev/null; then
            return 0
        fi
        sleep 0.1
    done
    return 1
}
for mls_tf in 90 270; do
    case "$mls_tf" in
        90) mls_tf_value=1 ;;
        270) mls_tf_value=3 ;;
    esac
    rm -f "$MLS_OMSTATE"
    if WAYLAND_DISPLAY="$MLS_SOCK" FAKE_OUTPUT_MGMT_STATE="$MLS_OMSTATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=transform \
        FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded \
        FAKE_OUTPUT_MGMT_TRANSFORM_TARGET="$mls_tf" \
        FAKE_OUTPUT_MGMT_TRANSFORM_HEAD_INDEX=1 \
        "$FAKE_OUTPUT_MGMT_BIN" >"$MLS_OMLOG" 2>&1 && \
        grep -q '^status=ok$' "$MLS_OMSTATE" && \
        grep -q "^applied_transform=$mls_tf_value\$" "$MLS_OMSTATE" && \
        grep -q '^transform_changed=true$' "$MLS_OMSTATE"; then
        pass "layer-shell multi-output: output 1 transform applies ($mls_tf)"
    else
        fail "layer-shell multi-output: output 1 transform applies ($mls_tf)"
        cat "$MLS_OMSTATE" 2>/dev/null || true
        cat "$MLS_OMLOG" 2>/dev/null || true
    fi
    if mls_layers_at_x 200; then
        pass "layer-shell multi-output: transform $mls_tf re-arranges the anchored layer"
    else
        fail "layer-shell multi-output: transform $mls_tf re-arranges the anchored layer ($mls_layers)"
    fi
    # 回転後 logical width 600 の出力1で、右寄せ layer (local x=200, w=400) 上の
    # global (1050,50) を送ると layer-local (50,50) になる。
    mls_motion_before=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("motion_count",0))' "$MLS_STATE" 2>/dev/null || echo 0)
    mls_post -d '{"type":"pointer-motion","x":1050,"y":50,"forward":true}' "$MLS_BASE/api/input" >/dev/null
    mls_post -d '{"type":"pointer-motion","x":1050,"y":50,"forward":true}' "$MLS_BASE/api/input" >/dev/null
    mls_state=""
    for _ in $(seq 1 60); do
        mls_state=$(cat "$MLS_STATE" 2>/dev/null || true)
        if echo "$mls_state" | python3 -c 'import json,sys; before=int(sys.argv[1]); d=json.load(sys.stdin); p=d.get("last_pointer") or [0,0]; ok=(abs(p[0]-50)<1.5 and abs(p[1]-50)<1.5 and d.get("motion_count",0)>before); sys.exit(0 if ok else 1)' "$mls_motion_before" 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if echo "$mls_state" | python3 -c 'import json,sys; before=int(sys.argv[1]); d=json.load(sys.stdin); p=d.get("last_pointer") or [0,0]; ok=(abs(p[0]-50)<1.5 and abs(p[1]-50)<1.5 and d.get("motion_count",0)>before and not d.get("error")); sys.exit(0 if ok else 1)' "$mls_motion_before" 2>/dev/null; then
        pass "layer-shell multi-output: pointer matches transformed layer geometry ($mls_tf)"
    else
        fail "layer-shell multi-output: pointer matches transformed layer geometry ($mls_tf; $mls_state)"
    fi
done

# 元の transform (normal) へ戻し、配置が x=400 に戻ることを確認する。
rm -f "$MLS_OMSTATE"
if WAYLAND_DISPLAY="$MLS_SOCK" FAKE_OUTPUT_MGMT_STATE="$MLS_OMSTATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=transform \
    FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded \
    FAKE_OUTPUT_MGMT_TRANSFORM_TARGET=normal \
    FAKE_OUTPUT_MGMT_TRANSFORM_HEAD_INDEX=1 \
    "$FAKE_OUTPUT_MGMT_BIN" >"$MLS_OMLOG" 2>&1 && \
    grep -q '^status=ok$' "$MLS_OMSTATE" && \
    grep -q '^applied_transform=0$' "$MLS_OMSTATE"; then
    pass "layer-shell multi-output: output 1 transform restores"
else
    fail "layer-shell multi-output: output 1 transform restores"
    cat "$MLS_OMSTATE" 2>/dev/null || true
    cat "$MLS_OMLOG" 2>/dev/null || true
fi
for _ in $(seq 1 80); do
    mls_layers=$(mls_get "$MLS_BASE/api/layers")
    if echo "$mls_layers" | python3 -c 'import json,sys; d=json.load(sys.stdin); x=d[0] if d else {}; ok=(len(d)==1 and x.get("output")=="misty-headless-1" and x.get("x")==400 and x.get("y")==0 and x.get("w")==400 and x.get("h")==100); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$mls_layers" | python3 -c 'import json,sys; d=json.load(sys.stdin); x=d[0] if d else {}; ok=(len(d)==1 and x.get("output")=="misty-headless-1" and x.get("x")==400 and x.get("y")==0 and x.get("w")==400 and x.get("h")==100); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer-shell multi-output: transform restore re-arranges the layer"
else
    fail "layer-shell multi-output: transform restore re-arranges the layer ($mls_layers)"
fi
stop_pid "$MLS_CLIENT_PID"
MLS_CLIENT_PID=""
stop_pid "$MLS_PID"
MLS_PID=""
if [ -s "$MLS_LOG" ]; then
    cp "$MLS_LOG" /tmp/misty-mls-last.log
fi
rm -f "$RUNTIME_DIR/$MLS_SOCK" "$RUNTIME_DIR/$MLS_SOCK.lock" "$MLS_BRIDGE_SOCK" \
    "$MLS_LOG" "$MLS_STATE" "$MLS_OMSTATE" "$MLS_OMLOG" "$MLS_LOG.client"
sleep 1

echo "== keyboard activation of scene controls (E-8) =="
# キーボードだけで UI を操作できること: text input へ focus した状態から
# Tab で data-misty コントロールへ移り、Enter/Space で click イベントが
# __misty_on_element へ届く。修飾キー付き Space は活性化しない。
KA_CONFIG=$(mktemp /tmp/misty-ka-config-XXXXXX.js)
KA_SOCK="wayland-misty-ka-$$-$RANDOM"
KA_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
KA_BASE="http://127.0.0.1:$KA_PORT"
KA_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-ka-$$-$RANDOM.sock"
KA_LOG=$(mktemp /tmp/misty-ka-XXXXXX.log)
cat >"$KA_CONFIG" <<'KA_JS'
globalThis.__kaEvents = [];
globalThis.__misty_on_element = (ev) => {
  // 初回クリックで input 自身にも click が届くため、button の活性化だけ数える。
  if (ev.kind === "click" && ev.id === "ka-btn") {
    globalThis.__kaEvents.push({id: ev.id, tag: ev.tag});
  }
  return { handled: true };
};
Misty.setOverlay('<style>html,body{margin:0;width:100%;height:100%}#ka-input{position:absolute;left:10px;top:10px;width:180px;height:30px;font-size:16px}#ka-btn{position:absolute;left:10px;top:60px;width:120px;height:40px;font-size:16px}</style><input id="ka-input" data-misty="ka-input" aria-label="Name field"><button id="ka-btn" data-misty="ka-btn" aria-label="Action button">ACT</button>');
KA_JS
rm -f "$RUNTIME_DIR/$KA_SOCK" "$RUNTIME_DIR/$KA_SOCK.lock" "$KA_BRIDGE_SOCK"
ka_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
ka_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
ka_key() {
    local code="$1"
    ka_post -d "{\"type\":\"key\",\"code\":$code,\"pressed\":true,\"forward\":true}" "$KA_BASE/api/input" >/dev/null
    ka_post -d "{\"type\":\"key\",\"code\":$code,\"pressed\":false,\"forward\":true}" "$KA_BASE/api/input" >/dev/null
}
MISTY_ALLOW_EVAL=1 MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$KA_CONFIG" \
    MISTY_SOCKET="$KA_SOCK" MISTY_BRIDGE_PORT="$KA_PORT" \
    MISTY_BRIDGE_SOCK="$KA_BRIDGE_SOCK" \
    "$BIN" >"$KA_LOG" 2>&1 &
KA_PID=$!
ka_booted=0
for _ in $(seq 1 100); do
    if ka_get "$KA_BASE/api/state" >/dev/null 2>&1; then
        ka_booted=1
        break
    fi
    if ! kill -0 "$KA_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$ka_booted" = 1 ]; then pass "keyboard activation: headless boot"; else fail "keyboard activation: headless boot"; fi
# scene document が生成され、input が click で focus されるまで待つ。
ka_state=""
for _ in $(seq 1 80); do
    ka_state=$(ka_get "$KA_BASE/api/state")
    if echo "$ka_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or [{}])[0]; sys.exit(0 if s.get("hasDocument") is True else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
ka_post -d '{"type":"pointer-motion","x":50,"y":25}' "$KA_BASE/api/input" >/dev/null
ka_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":50,"y":25}' "$KA_BASE/api/input" >/dev/null
ka_post -d '{"type":"pointer-button","button":272,"pressed":false,"x":50,"y":25}' "$KA_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    ka_state=$(ka_get "$KA_BASE/api/state")
    if echo "$ka_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or [{}])[0]; sys.exit(0 if s.get("focused") is True and s.get("wantsKeyboard") is True else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$ka_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or [{}])[0]; sys.exit(0 if s.get("focused") is True and s.get("wantsKeyboard") is True else 1)' 2>/dev/null; then
    pass "keyboard activation: clicking the text input focuses it"
else
    fail "keyboard activation: clicking the text input focuses it ($ka_state)"
fi
if echo "$ka_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or [{}])[0]; sem=s.get("focusedSemantics") or {}; ok=(sem.get("role")=="TextInput" and sem.get("label")=="Name field" and sem.get("disabled") is False); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "keyboard activation: focused input exposes AccessKit role and label"
else
    fail "keyboard activation: focused input exposes AccessKit role and label ($ka_state)"
fi
ka_a11y=$(ka_get "$KA_BASE/api/accessibility")
for _ in $(seq 1 40); do
    ka_a11y=$(ka_get "$KA_BASE/api/accessibility")
    if echo "$ka_a11y" | python3 -c 'import json,sys; d=json.load(sys.stdin); scenes=d.get("scenes") or []; ok=False
for scene in scenes:
    if not scene.get("focused"): continue
    tree=scene.get("tree") or {}; focus=tree.get("focus"); nodes=tree.get("nodes") or []
    for node in nodes:
        if node.get("id")==focus and node.get("role")=="TextInput" and node.get("label")=="Name field":
            ok=True
sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$ka_a11y" | python3 -c 'import json,sys; d=json.load(sys.stdin); scenes=d.get("scenes") or []; ok=False
for scene in scenes:
    if not scene.get("focused"): continue
    tree=scene.get("tree") or {}; focus=tree.get("focus"); nodes=tree.get("nodes") or []
    for node in nodes:
        if node.get("id")==focus and node.get("role")=="TextInput" and node.get("label")=="Name field":
            ok=True
sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "accessibility: /api/accessibility exposes the focused text input tree"
else
    fail "accessibility: /api/accessibility exposes the focused text input tree ($ka_a11y)"
fi
# Tab (XKB 23) で data-misty button へ focus が移る。
ka_key 23
ka_tabbed=0
for _ in $(seq 1 60); do
    ka_state=$(ka_get "$KA_BASE/api/state")
    if echo "$ka_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or [{}])[0]; sys.exit(0 if s.get("focused") is True and s.get("wantsKeyboard") is False else 1)' 2>/dev/null; then
        ka_tabbed=1
        break
    fi
    sleep 0.1
done
if [ "$ka_tabbed" = 1 ]; then
    pass "keyboard activation: Tab moves focus from input to the button"
else
    fail "keyboard activation: Tab moves focus from input to the button ($ka_state)"
fi
if echo "$ka_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or [{}])[0]; sem=s.get("focusedSemantics") or {}; ok=(sem.get("role")=="Button" and sem.get("label")=="Action button" and sem.get("disabled") is False); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "keyboard activation: focused button exposes AccessKit role and label"
else
    fail "keyboard activation: focused button exposes AccessKit role and label ($ka_state)"
fi
for _ in $(seq 1 40); do
    ka_a11y=$(ka_get "$KA_BASE/api/accessibility")
    if echo "$ka_a11y" | python3 -c 'import json,sys; d=json.load(sys.stdin); scenes=d.get("scenes") or []; ok=False
for scene in scenes:
    if not scene.get("focused"): continue
    tree=scene.get("tree") or {}; focus=tree.get("focus"); nodes=tree.get("nodes") or []
    for node in nodes:
        if node.get("id")==focus and node.get("role")=="Button" and node.get("label")=="Action button":
            ok=True
sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$ka_a11y" | python3 -c 'import json,sys; d=json.load(sys.stdin); scenes=d.get("scenes") or []; ok=False
for scene in scenes:
    if not scene.get("focused"): continue
    tree=scene.get("tree") or {}; focus=tree.get("focus"); nodes=tree.get("nodes") or []
    for node in nodes:
        if node.get("id")==focus and node.get("role")=="Button" and node.get("label")=="Action button":
            ok=True
sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "accessibility: /api/accessibility follows focus to the button"
else
    fail "accessibility: /api/accessibility follows focus to the button ($ka_a11y)"
fi
# Enter (XKB 36) で button の click イベントが JS へ届く。
ka_key 36
ka_clicks=""
for _ in $(seq 1 60); do
    ka_clicks=$(ka_post -d '{"code":"globalThis.__kaEvents ?? []"}' "$KA_BASE/api/eval")
    if echo "$ka_clicks" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; sys.exit(0 if len(e)>=1 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$ka_clicks" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; ok=(len(e)==1 and e[0].get("id")=="ka-btn" and e[0].get("tag")=="button"); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "keyboard activation: Enter activates the focused button"
else
    fail "keyboard activation: Enter activates the focused button ($ka_clicks)"
fi
# Space (XKB 65) でも活性化する。
ka_key 65
ka_clicks=""
for _ in $(seq 1 60); do
    ka_clicks=$(ka_post -d '{"code":"globalThis.__kaEvents ?? []"}' "$KA_BASE/api/eval")
    if echo "$ka_clicks" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; sys.exit(0 if len(e)>=2 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$ka_clicks" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; ok=(len(e)==2 and all(x.get("id")=="ka-btn" and x.get("tag")=="button" for x in e)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "keyboard activation: Space activates the focused button"
else
    fail "keyboard activation: Space activates the focused button ($ka_clicks)"
fi
# 修飾付き Space (Ctrl+Space) は click を増やさない。
ka_post -d '{"type":"key","code":37,"pressed":true,"forward":true}' "$KA_BASE/api/input" >/dev/null
ka_key 65
ka_post -d '{"type":"key","code":37,"pressed":false,"forward":true}' "$KA_BASE/api/input" >/dev/null
sleep 0.2
ka_clicks=$(ka_post -d '{"code":"globalThis.__kaEvents ?? []"}' "$KA_BASE/api/eval")
if echo "$ka_clicks" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; sys.exit(0 if len(e)==2 else 1)' 2>/dev/null; then
    pass "keyboard activation: modified Space does not activate the button"
else
    fail "keyboard activation: modified Space does not activate the button ($ka_clicks)"
fi
# Tab で input へ戻ると text input が再びキーを受け付ける。
ka_key 23
ka_reinput=0
for _ in $(seq 1 60); do
    ka_state=$(ka_get "$KA_BASE/api/state")
    if echo "$ka_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or [{}])[0]; sys.exit(0 if s.get("focused") is True and s.get("wantsKeyboard") is True else 1)' 2>/dev/null; then
        ka_reinput=1
        break
    fi
    sleep 0.1
done
ka_key 38
ka_textlen=0
for _ in $(seq 1 60); do
    ka_state=$(ka_get "$KA_BASE/api/state")
    ka_textlen=$(echo "$ka_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or [{}])[0]; print(s.get("focusedTextLen") or 0)' 2>/dev/null)
    [ "${ka_textlen:-0}" -ge 1 ] 2>/dev/null && break
    sleep 0.1
done
if [ "$ka_reinput" = 1 ] && [ "${ka_textlen:-0}" -ge 1 ] 2>/dev/null; then
    pass "keyboard activation: Tab returns to the text input and typing still works"
else
    fail "keyboard activation: Tab returns to the text input and typing still works (reinput=$ka_reinput len=$ka_textlen $ka_state)"
fi
# High-contrast preference is exposed via configure and /api/state. Theme CSS
# changes rebuild the scene document; focus, text value and IME target must be
# restored by element identity across that rebuild.
ka_post -d '{"accessibility":{"highContrast":true}}' "$KA_BASE/api/configure"
ka_hc=""
for _ in $(seq 1 60); do
    ka_state=$(ka_get "$KA_BASE/api/state")
    if echo "$ka_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=(d.get("uiScenes") or [{}])[0]; ok=((d.get("accessibility") or {}).get("highContrast") is True and s.get("focused") is True and s.get("wantsKeyboard") is True and (s.get("focusedTextLen") or 0)>=1); sys.exit(0 if ok else 1)' 2>/dev/null; then
        ka_hc=1
        break
    fi
    sleep 0.1
done
if [ "$ka_hc" = 1 ]; then
    pass "accessibility: configure highContrast updates state and preserves focus/input"
else
    fail "accessibility: configure highContrast updates state and preserves focus/input ($ka_state)"
fi
# Config hot reload re-applies the same overlay; same element identity must keep
# focus and typed text across the reload.
ka_seq_before=$(ka_get "$KA_BASE/api/state" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("appliedSeq",-1))' 2>/dev/null)
printf '\n// e2e: config reload continuity\n' >>"$KA_CONFIG"
ka_reload_seq=""
ka_reloaded=0
for _ in $(seq 1 80); do
    # The reload reset iteration applies the default overlay first; the new
    # config's overlay request is applied on the following pump. Wait for both
    # the appliedSeq bump and the restored text-input focus/value.
    ka_state=$(ka_get "$KA_BASE/api/state")
    ka_reload_seq=$(echo "$ka_state" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("appliedSeq",-1))' 2>/dev/null)
    if [ -n "$ka_reload_seq" ] && [ "$ka_reload_seq" -gt "${ka_seq_before:--1}" ] 2>/dev/null && \
        echo "$ka_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=(d.get("uiScenes") or [{}])[0]; ok=(s.get("focused") is True and s.get("wantsKeyboard") is True and (s.get("focusedTextLen") or 0)>=1); sys.exit(0 if ok else 1)' 2>/dev/null; then
        ka_reloaded=1
        break
    fi
    sleep 0.1
done
if [ "$ka_reloaded" = 1 ]; then
    pass "config reload: preserves focused text input and value"
else
    fail "config reload: preserves focused text input and value (seq=$ka_seq_before->$ka_reload_seq $ka_state)"
fi
stop_pid "$KA_PID"
KA_PID=""
if [ -s "$KA_LOG" ]; then
    cp "$KA_LOG" /tmp/misty-ka-last.log
fi
rm -f "$RUNTIME_DIR/$KA_SOCK" "$RUNTIME_DIR/$KA_SOCK.lock" "$KA_BRIDGE_SOCK" \
    "$KA_LOG" "$KA_CONFIG"
sleep 1

echo "== fuzz corpus regression (bridge/config/scene) =="
# Q-3: repo に置いた fuzz corpus (tests/fuzz-corpus) を、実際の bridge 経由で
# config 検証/適用・疑似入力・scene HTML/CSS へ流し、panic せず compositor が
# 生存し続けることを確認する。回帰 corpus は unit test でも同じファイルを読む。
FUZZ_SOCK="wayland-misty-fuzz-$$-$RANDOM"
FUZZ_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
FUZZ_BASE="http://127.0.0.1:$FUZZ_PORT"
FUZZ_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-fuzz-$$-$RANDOM.sock"
FUZZ_LOG=$(mktemp /tmp/misty-fuzz-XXXXXX.log)
FUZZ_RESP=$(mktemp /tmp/misty-fuzz-resp-XXXXXX.json)
FUZZ_PAYLOAD=$(mktemp /tmp/misty-fuzz-payload-XXXXXX.json)
FUZZ_CORPUS="$ROOT/tests/fuzz-corpus"
rm -f "$RUNTIME_DIR/$FUZZ_SOCK" "$RUNTIME_DIR/$FUZZ_SOCK.lock" "$FUZZ_BRIDGE_SOCK"
fuzz_post_file() {
    local file="$1" url="$2"
    command curl -s --max-time 5 -o "$FUZZ_RESP" -w '%{http_code}' -X POST \
        -H 'Content-Type: text/plain' -H "X-Misty-Token: $TOKEN" \
        --data-binary @"$file" "$url" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$ROOT/examples/grid.js" \
    MISTY_SOCKET="$FUZZ_SOCK" MISTY_BRIDGE_PORT="$FUZZ_PORT" \
    MISTY_BRIDGE_SOCK="$FUZZ_BRIDGE_SOCK" \
    "$BIN" >"$FUZZ_LOG" 2>&1 &
FUZZ_PID=$!
fuzz_booted=0
for _ in $(seq 1 100); do
    if command curl -sf --max-time 1 -H "X-Misty-Token: $TOKEN" \
        "$FUZZ_BASE/api/version" >/dev/null 2>&1; then
        fuzz_booted=1
        break
    fi
    if ! kill -0 "$FUZZ_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$fuzz_booted" = 1 ]; then pass "fuzz corpus: headless boot"; else fail "fuzz corpus: headless boot"; fi

fuzz_ok=1
fuzz_config_count=0
for f in "$FUZZ_CORPUS"/config_*.json; do
    fuzz_config_count=$((fuzz_config_count + 1))
    code=$(fuzz_post_file "$f" "$FUZZ_BASE/api/config/validate")
    if [ "$code" != "200" ] || ! grep -q '"ok"' "$FUZZ_RESP" || ! grep -q '"errors"' "$FUZZ_RESP"; then
        fuzz_ok=0
        echo "  config validate ${f##*/}: code=$code body=$(cat "$FUZZ_RESP" 2>/dev/null)"
    fi
    code=$(fuzz_post_file "$f" "$FUZZ_BASE/api/configure")
    case "$code" in
        200|400) ;;
        *) fuzz_ok=0; echo "  configure ${f##*/}: code=$code" ;;
    esac
done
if [ "$fuzz_ok" = 1 ] && [ "$fuzz_config_count" -ge 5 ] 2>/dev/null; then
    pass "fuzz corpus: config validate/configure survive malformed corpus ($fuzz_config_count files)"
else
    fail "fuzz corpus: config validate/configure survive malformed corpus ($fuzz_config_count files)"
fi

fuzz_ok=1
fuzz_input_count=0
for f in "$FUZZ_CORPUS"/input_*.json; do
    fuzz_input_count=$((fuzz_input_count + 1))
    code=$(fuzz_post_file "$f" "$FUZZ_BASE/api/input")
    case "$code" in
        200|400) ;;
        *) fuzz_ok=0; echo "  input ${f##*/}: code=$code" ;;
    esac
done
sleep 0.2
if [ "$fuzz_ok" = 1 ] && [ "$fuzz_input_count" -ge 4 ] 2>/dev/null && \
   kill -0 "$FUZZ_PID" 2>/dev/null; then
    pass "fuzz corpus: synthetic input parser survives malformed corpus ($fuzz_input_count files)"
else
    fail "fuzz corpus: synthetic input parser survives malformed corpus ($fuzz_input_count files)"
fi

fuzz_ok=1
fuzz_scene_count=0
for f in "$FUZZ_CORPUS"/scene_*.html; do
    fuzz_scene_count=$((fuzz_scene_count + 1))
    if ! python3 -c 'import json,sys; print(json.dumps({"html": open(sys.argv[1], encoding="utf-8").read()}))' "$f" >"$FUZZ_PAYLOAD" 2>/dev/null; then
        fuzz_ok=0
        echo "  scene payload ${f##*/}: json encode failed"
        continue
    fi
    code=$(fuzz_post_file "$FUZZ_PAYLOAD" "$FUZZ_BASE/api/overlay")
    if [ "$code" != "200" ]; then
        fuzz_ok=0
        echo "  overlay ${f##*/}: code=$code"
    fi
done
sleep 0.4
if [ "$fuzz_ok" = 1 ] && [ "$fuzz_scene_count" -ge 3 ] 2>/dev/null && \
   kill -0 "$FUZZ_PID" 2>/dev/null; then
    pass "fuzz corpus: scene HTML/CSS parser survives malformed corpus ($fuzz_scene_count files)"
else
    fail "fuzz corpus: scene HTML/CSS parser survives malformed corpus ($fuzz_scene_count files)"
fi

fuzz_healthy=0
if kill -0 "$FUZZ_PID" 2>/dev/null && \
   command curl -sf --max-time 2 -H "X-Misty-Token: $TOKEN" "$FUZZ_BASE/api/version" >/dev/null 2>&1 && \
   command curl -sf --max-time 2 -H "X-Misty-Token: $TOKEN" "$FUZZ_BASE/api/state" >/dev/null 2>&1 && \
   ! grep -aqE 'panicked|BAD_ALLOC|fatal' "$FUZZ_LOG" 2>/dev/null; then
    fuzz_healthy=1
fi
if [ "$fuzz_healthy" = 1 ]; then
    pass "fuzz corpus: compositor stays healthy after corpus"
else
    fail "fuzz corpus: compositor stays healthy after corpus"
    tail -n 20 "$FUZZ_LOG" 2>/dev/null || true
fi
stop_pid "$FUZZ_PID"
FUZZ_PID=""
rm -f "$RUNTIME_DIR/$FUZZ_SOCK" "$RUNTIME_DIR/$FUZZ_SOCK.lock" "$FUZZ_BRIDGE_SOCK" \
    "$FUZZ_LOG" "$FUZZ_RESP" "$FUZZ_PAYLOAD"
sleep 1

echo "== IME popup position tracking (headless) =="
# IV-7: text-input-v3 cursor rectangle changes are forwarded to the IME's
# zwp_input_popup_surface_v2 popup surface and the compositor places the popup
# at the focused window origin + cursor rectangle. Destroying the popup removes
# it from /api/ime; disabling text input deactivates the IME and also removes it.
IMP_SOCK="wayland-misty-imp-$$-$RANDOM"
IMP_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
IMP_BASE="http://127.0.0.1:$IMP_PORT"
IMP_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-imp-$$-$RANDOM.sock"
IMP_LOG=$(mktemp /tmp/misty-imp-XXXXXX.log)
IMP_STATE=$(mktemp /tmp/misty-imp-state-XXXXXX.json)
IMP_APP_CONTROL=$(mktemp /tmp/misty-imp-app-control-XXXXXX.json)
IMP_IME_CONTROL=$(mktemp /tmp/misty-imp-ime-control-XXXXXX.json)
rm -f "$IMP_STATE" "$IMP_APP_CONTROL" "$IMP_IME_CONTROL" \
    "$RUNTIME_DIR/$IMP_SOCK" "$RUNTIME_DIR/$IMP_SOCK.lock" "$IMP_BRIDGE_SOCK"
imp_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
imp_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_IME_CLIENTS="$FAKE_IME_POPUP_BIN" MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 \
    MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$ROOT/examples/grid.js" \
    MISTY_SOCKET="$IMP_SOCK" MISTY_BRIDGE_PORT="$IMP_PORT" \
    MISTY_BRIDGE_SOCK="$IMP_BRIDGE_SOCK" \
    "$BIN" >"$IMP_LOG" 2>&1 &
IMP_PID=$!
IMP_CLIENT_PID=""
imp_booted=0
for _ in $(seq 1 100); do
    if imp_get "$IMP_BASE/api/outputs" >/dev/null 2>&1; then
        imp_booted=1
        break
    fi
    if ! kill -0 "$IMP_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$imp_booted" = 1 ]; then pass "IME popup: headless boot"; else fail "IME popup: headless boot"; fi
WAYLAND_DISPLAY="$IMP_SOCK" FAKE_IME_POPUP_STATE="$IMP_STATE" \
    FAKE_IME_POPUP_APP_CONTROL="$IMP_APP_CONTROL" \
    FAKE_IME_POPUP_IME_CONTROL="$IMP_IME_CONTROL" \
    "$FAKE_IME_POPUP_BIN" >"$IMP_LOG.client" 2>&1 &
IMP_CLIENT_PID=$!
imp_state=""
for _ in $(seq 1 120); do
    imp_state=$(cat "$IMP_STATE" 2>/dev/null || true)
    if echo "$imp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("ready") is True and d.get("cursorRect")==[24,14,2,18] and [24,14,2,18] in (d.get("popupRectEvents") or []) and d.get("imeActive") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    kill -0 "$IMP_CLIENT_PID" 2>/dev/null || break
    sleep 0.1
done
if echo "$imp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("ready") is True and d.get("popupCreated") is True and d.get("cursorRect")==[24,14,2,18] and [24,14,2,18] in (d.get("popupRectEvents") or []) and d.get("imeActive") is True and d.get("activateCount")==1 and not d.get("appError") and not d.get("imeError")); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "IME popup: cursor rectangle reaches the popup surface and IME activates"
else
    fail "IME popup: cursor rectangle reaches the popup surface and IME activates ($imp_state)"
fi
imp_windows=$(imp_get "$IMP_BASE/api/windows")
imp_ime=$(imp_get "$IMP_BASE/api/ime")
for _ in $(seq 1 60); do
    imp_windows=$(imp_get "$IMP_BASE/api/windows")
    imp_ime=$(imp_get "$IMP_BASE/api/ime")
    if echo "$imp_ime" | IMP_WIN="$imp_windows" python3 -c 'import json,os,sys; ime=json.load(sys.stdin); ws=json.loads(os.environ["IMP_WIN"]); w=ws[0] if ws else {}; pl=ime.get("popup_list") or []; ok=(ime.get("popups")==1 and len(pl)==1 and pl[0].get("has_parent") is True and pl[0].get("x")==int(w.get("x",0))+24 and pl[0].get("y")==int(w.get("y",0))+14 and (pl[0].get("text_input_rectangle") or {}).get("x")==24 and (pl[0].get("text_input_rectangle") or {}).get("y")==14 and (pl[0].get("text_input_rectangle") or {}).get("width")==2 and (pl[0].get("text_input_rectangle") or {}).get("height")==18); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$imp_ime" | IMP_WIN="$imp_windows" python3 -c 'import json,os,sys; ime=json.load(sys.stdin); ws=json.loads(os.environ["IMP_WIN"]); w=ws[0] if ws else {}; pl=ime.get("popup_list") or []; ok=(ime.get("popups")==1 and len(pl)==1 and pl[0].get("has_parent") is True and pl[0].get("x")==int(w.get("x",0))+24 and pl[0].get("y")==int(w.get("y",0))+14 and (pl[0].get("text_input_rectangle") or {}).get("x")==24 and (pl[0].get("text_input_rectangle") or {}).get("y")==14 and (pl[0].get("text_input_rectangle") or {}).get("width")==2 and (pl[0].get("text_input_rectangle") or {}).get("height")==18); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "IME popup: /api/ime exposes popup at window origin plus caret rectangle"
else
    fail "IME popup: /api/ime exposes popup at window origin plus caret rectangle ($imp_ime / $imp_windows)"
fi
printf '{"id":1,"command":"move","x":80,"y":40,"width":2,"height":20}\n' >"$IMP_APP_CONTROL"
imp_state=""
for _ in $(seq 1 80); do
    imp_state=$(cat "$IMP_STATE" 2>/dev/null || true)
    if echo "$imp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("cursorRect")==[80,40,2,20] and [80,40,2,20] in (d.get("popupRectEvents") or [])); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
imp_ime=""
for _ in $(seq 1 60); do
    imp_ime=$(imp_get "$IMP_BASE/api/ime")
    if echo "$imp_ime" | IMP_WIN="$imp_windows" python3 -c 'import json,os,sys; ime=json.load(sys.stdin); ws=json.loads(os.environ["IMP_WIN"]); w=ws[0] if ws else {}; pl=ime.get("popup_list") or []; ok=(ime.get("popups")==1 and len(pl)==1 and pl[0].get("x")==int(w.get("x",0))+80 and pl[0].get("y")==int(w.get("y",0))+40 and (pl[0].get("text_input_rectangle") or {}).get("x")==80 and (pl[0].get("text_input_rectangle") or {}).get("y")==40 and (pl[0].get("text_input_rectangle") or {}).get("height")==20); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$imp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("cursorRect")==[80,40,2,20] and [80,40,2,20] in (d.get("popupRectEvents") or [])); sys.exit(0 if ok else 1)' 2>/dev/null && \
   echo "$imp_ime" | IMP_WIN="$imp_windows" python3 -c 'import json,os,sys; ime=json.load(sys.stdin); ws=json.loads(os.environ["IMP_WIN"]); w=ws[0] if ws else {}; pl=ime.get("popup_list") or []; ok=(ime.get("popups")==1 and len(pl)==1 and pl[0].get("x")==int(w.get("x",0))+80 and pl[0].get("y")==int(w.get("y",0))+40 and (pl[0].get("text_input_rectangle") or {}).get("x")==80 and (pl[0].get("text_input_rectangle") or {}).get("y")==40 and (pl[0].get("text_input_rectangle") or {}).get("height")==20); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "IME popup: moving the caret updates the popup geometry"
else
    fail "IME popup: moving the caret updates the popup geometry ($imp_state / $imp_ime)"
fi
printf '{"id":1,"command":"destroy-popup"}\n' >"$IMP_IME_CONTROL"
imp_state=""
for _ in $(seq 1 80); do
    imp_state=$(cat "$IMP_STATE" 2>/dev/null || true)
    if echo "$imp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("popupDestroyed") is True else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
imp_ime=""
for _ in $(seq 1 60); do
    imp_ime=$(imp_get "$IMP_BASE/api/ime")
    if echo "$imp_ime" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("popups")==0 and (d.get("popup_list") or [])==[]); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$imp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("popupDestroyed") is True and not d.get("imeError")); sys.exit(0 if ok else 1)' 2>/dev/null && \
   echo "$imp_ime" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("popups")==0 and (d.get("popup_list") or [])==[]); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "IME popup: destroying the popup removes it from /api/ime"
else
    fail "IME popup: destroying the popup removes it from /api/ime ($imp_state / $imp_ime)"
fi
printf '{"id":2,"command":"disable"}\n' >"$IMP_APP_CONTROL"
imp_state=""
for _ in $(seq 1 80); do
    imp_state=$(cat "$IMP_STATE" 2>/dev/null || true)
    if echo "$imp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("disabled") is True and d.get("imeActive") is False and d.get("deactivateCount",0)>=1); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
imp_ime=$(imp_get "$IMP_BASE/api/ime")
if echo "$imp_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("disabled") is True and d.get("imeActive") is False and d.get("deactivateCount",0)>=1 and not d.get("appError") and not d.get("imeError")); sys.exit(0 if ok else 1)' 2>/dev/null && \
   echo "$imp_ime" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("popups")==0 and (d.get("popup_list") or [])==[]); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "IME popup: disabling text input deactivates the IME and clears popups"
else
    fail "IME popup: disabling text input deactivates the IME and clears popups ($imp_state / $imp_ime)"
fi
stop_pid "$IMP_CLIENT_PID"
IMP_CLIENT_PID=""
stop_pid "$IMP_PID"
IMP_PID=""
if [ -s "$IMP_LOG" ]; then cp "$IMP_LOG" /tmp/misty-imp-last.log; fi
rm -f "$RUNTIME_DIR/$IMP_SOCK" "$RUNTIME_DIR/$IMP_SOCK.lock" "$IMP_BRIDGE_SOCK" \
    "$IMP_LOG" "$IMP_STATE" "$IMP_APP_CONTROL" "$IMP_IME_CONTROL" "$IMP_LOG.client"
sleep 1

echo "== client drag-and-drop (IV-4) =="
# IV-4: a client starts a DnD with the pointer button serial while the implicit
# click grab is active. Pointer motion to another client's window offers the
# drag, the target accepts and negotiates a Copy action, and button release
# delivers drop + finish (source dnd_finished) without deadlocking.
DND_SOCK="wayland-misty-dnd-$$-$RANDOM"
DND_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
DND_BASE="http://127.0.0.1:$DND_PORT"
DND_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-dnd-$$-$RANDOM.sock"
DND_LOG=$(mktemp /tmp/misty-dnd-XXXXXX.log)
DND_STATE=$(mktemp /tmp/misty-dnd-state-XXXXXX.json)
rm -f "$DND_STATE" "$RUNTIME_DIR/$DND_SOCK" "$RUNTIME_DIR/$DND_SOCK.lock" "$DND_BRIDGE_SOCK"
dnd_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
dnd_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$ROOT/examples/grid.js" \
    MISTY_SOCKET="$DND_SOCK" MISTY_BRIDGE_PORT="$DND_PORT" \
    MISTY_BRIDGE_SOCK="$DND_BRIDGE_SOCK" \
    "$BIN" >"$DND_LOG" 2>&1 &
DND_PID=$!
DND_CLIENT_PID=""
dnd_booted=0
for _ in $(seq 1 100); do
    if dnd_get "$DND_BASE/api/outputs" >/dev/null 2>&1; then
        dnd_booted=1
        break
    fi
    if ! kill -0 "$DND_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$dnd_booted" = 1 ]; then pass "client DnD: headless boot"; else fail "client DnD: headless boot"; fi
WAYLAND_DISPLAY="$DND_SOCK" FAKE_DND_STATE="$DND_STATE" "$FAKE_DND_BIN" >"$DND_LOG.client" 2>&1 &
DND_CLIENT_PID=$!
dnd_state=""
for _ in $(seq 1 120); do
    dnd_state=$(cat "$DND_STATE" 2>/dev/null || true)
    if echo "$dnd_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("sourceConfigured") is True and d.get("targetConfigured") is True else 1)' 2>/dev/null; then
        break
    fi
    kill -0 "$DND_CLIENT_PID" 2>/dev/null || break
    sleep 0.1
done
dnd_win=$(dnd_get "$DND_BASE/api/windows")
dnd_coords=$(W="$dnd_win" python3 -c 'import json,os,sys; ws=json.loads(os.environ["W"]); by={w.get("appId"):w for w in ws}; s=by.get("misty.fake.dnd.source"); t=by.get("misty.fake.dnd.target"); sys.exit(1) if s is None or t is None else print(s["x"]+s["w"]//2, s["y"]+s["h"]//2, t["x"]+t["w"]//2, t["y"]+t["h"]//2)' 2>/dev/null || true)
if [ -n "$dnd_coords" ]; then
    set -- $dnd_coords
    DND_SX=$1; DND_SY=$2; DND_TX=$3; DND_TY=$4
    dnd_post -d "{\"type\":\"pointer-motion\",\"x\":$DND_SX,\"y\":$DND_SY,\"forward\":true}" "$DND_BASE/api/input"
    dnd_post -d "{\"type\":\"pointer-motion\",\"x\":$DND_SX,\"y\":$DND_SY,\"forward\":true}" "$DND_BASE/api/input"
    dnd_post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"forward\":true,\"x\":$DND_SX,\"y\":$DND_SY}" "$DND_BASE/api/input"
    dnd_state=""
    for _ in $(seq 1 80); do
        dnd_state=$(cat "$DND_STATE" 2>/dev/null || true)
        if echo "$dnd_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("dragStarted") is True else 1)' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if echo "$dnd_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("buttonPressCount",0)>=1 and d.get("dragStarted") is True and not d.get("sourceError") and not d.get("targetError")); sys.exit(0 if ok else 1)' 2>/dev/null; then
        pass "client DnD: start_drag accepts the pointer button serial"
    else
        fail "client DnD: start_drag accepts the pointer button serial ($dnd_state)"
    fi
    dnd_post -d "{\"type\":\"pointer-motion\",\"x\":$DND_TX,\"y\":$DND_TY,\"forward\":true}" "$DND_BASE/api/input"
    dnd_post -d "{\"type\":\"pointer-motion\",\"x\":$DND_TX,\"y\":$DND_TY,\"forward\":true}" "$DND_BASE/api/input"
    dnd_state=""
    for _ in $(seq 1 80); do
        dnd_state=$(cat "$DND_STATE" 2>/dev/null || true)
        if echo "$dnd_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("targetEnterCount",0)>=1 and d.get("targetAcceptedMime")=="text/plain;charset=utf-8" and d.get("targetAction")=="dndaction(copy)"); sys.exit(0 if ok else 1)' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if echo "$dnd_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("targetEnterCount",0)>=1 and d.get("targetMotionCount",0)>=1 and d.get("targetAcceptedMime")=="text/plain;charset=utf-8" and d.get("targetAction")=="dndaction(copy)" and d.get("sourceAction")=="dndaction(copy)" and not d.get("sourceError") and not d.get("targetError")); sys.exit(0 if ok else 1)' 2>/dev/null; then
        pass "client DnD: target receives offer, accepts mime and negotiates Copy"
    else
        fail "client DnD: target receives offer, accepts mime and negotiates Copy ($dnd_state)"
    fi
    dnd_post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false,\"forward\":true,\"x\":$DND_TX,\"y\":$DND_TY}" "$DND_BASE/api/input"
    dnd_state=""
    for _ in $(seq 1 80); do
        dnd_state=$(cat "$DND_STATE" 2>/dev/null || true)
        if echo "$dnd_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("targetDropCount",0)==1 and d.get("targetFinished") is True and d.get("sourceDropPerformedCount",0)==1 and d.get("sourceFinishedCount",0)==1); sys.exit(0 if ok else 1)' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if echo "$dnd_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("targetDropCount",0)==1 and d.get("targetFinished") is True and d.get("sourceDropPerformedCount",0)==1 and d.get("sourceFinishedCount",0)==1 and d.get("sourceCancelledCount",0)==0 and not d.get("sourceError") and not d.get("targetError")); sys.exit(0 if ok else 1)' 2>/dev/null; then
        pass "client DnD: release drops and finishes the drag session"
    else
        fail "client DnD: release drops and finishes the drag session ($dnd_state)"
    fi
else
    fail "client DnD: source and target windows are mapped ($dnd_win / $dnd_state)"
fi
stop_pid "$DND_CLIENT_PID"
DND_CLIENT_PID=""
stop_pid "$DND_PID"
DND_PID=""
if [ -s "$DND_LOG" ]; then cp "$DND_LOG" /tmp/misty-dnd-last.log; fi
rm -f "$RUNTIME_DIR/$DND_SOCK" "$RUNTIME_DIR/$DND_SOCK.lock" "$DND_BRIDGE_SOCK" \
    "$DND_LOG" "$DND_STATE" "$DND_LOG.client"
sleep 1

echo "== screencopy =="
if command -v grim >/dev/null 2>&1; then
    shot=$(mktemp /tmp/misty-shot-XXXXXX.png)
    if WAYLAND_DISPLAY="$SOCK" timeout 20 grim -o misty-winit-0 "$shot" >/dev/null 2>&1 && [ -s "$shot" ]; then
        pass "screencopy (grim) $(wc -c < "$shot") bytes"
    else
        fail "screencopy (grim)"
    fi
    rm -f "$shot"
else
    echo "SKIP: grim not installed"
fi

echo "== spawn round-trip =="
post \
    -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
count=""
for _ in $(seq 1 75); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    if [ "$count" = "1" ]; then break; fi
    sleep 0.2
done
if [ "$count" = "1" ]; then pass "spawn foot (1 window)"; else fail "spawn foot (count=$count)"; fi

echo "== server-side decorations =="
# xdg-decoration が無いとクライアントが自前タイトルバー (白いバー) を描く
if command -v wayland-info >/dev/null 2>&1; then
    if WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null | grep -q 'xdg_decoration_manager_v1'; then
        pass "xdg_decoration_manager_v1 advertised"
    else
        fail "xdg_decoration_manager_v1 advertised"
    fi
else
    echo "SKIP: wayland-info not installed"
fi
if wait_log 'decoration: server-side advertised'; then
    pass "server-side decoration negotiated"
else
    fail "server-side decoration negotiated"
fi

echo "== metadata =="
meta=$(curl -sf --max-time 5 "$BASE/api/windows" 2>/dev/null)
appid=$(echo "$meta" | python3 -c 'import json,sys; print(json.load(sys.stdin)[0].get("appId",""))' 2>/dev/null)
cmd=$(echo "$meta" | python3 -c 'import json,sys; print(json.load(sys.stdin)[0].get("cmd",""))' 2>/dev/null)
if [ "$appid" = "foot" ]; then pass "appId ($appid)"; else fail "appId ($appid)"; fi
if [ "$cmd" = "foot" ]; then pass "cmd ($cmd)"; else fail "cmd ($cmd)"; fi

echo "== close round-trip =="
# 先頭要素ではなくappIdで対象を選ぶ (列挙順に依存しない)
wid=-1
for _ in $(seq 1 40); do
    wid=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); print(next((w.get("id",-1) for w in d if w.get("appId")=="foot"), -1))' 2>/dev/null)
    [ "$wid" != "-1" ] && break
    sleep 0.1
done
post -d "{\"id\":$wid}" "$BASE/api/close" >/dev/null 2>&1
count="?"
for _ in $(seq 1 50); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    if [ "$count" = "0" ]; then break; fi
    sleep 0.2
done
if [ "$count" = "0" ]; then pass "close (0 windows)"; else fail "close (count=$count)"; fi

echo "== stage1 api =="
ver=$(curl -sf --max-time 5 "$BASE/api/version" 2>/dev/null)
api=$(echo "$ver" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("api",""))' 2>/dev/null)
if [ "$api" = "1" ]; then pass "version (api=1)"; else fail "version ($ver)"; fi
# A-1: 外部プロジェクトが依存できる契約 (docs/bridge-api.md)。
# api はメジャーのみ、apiVersion は semver でメジャーが一致、deprecated は常に配列。
if echo "$ver" | python3 -c 'import json,re,sys
d=json.load(sys.stdin)
m=re.fullmatch(r"(\d+)\.(\d+)\.(\d+)", str(d.get("apiVersion","")))
ok=bool(m) and m.group(1)==str(d.get("api")) and isinstance(d.get("deprecated"),list) and bool(d.get("compositor"))
sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "version (apiVersion/deprecated contract)"
else
    fail "version (apiVersion/deprecated contract: $ver)"
fi
caps=$(curl -sf --max-time 5 "$BASE/api/capabilities" 2>/dev/null)
missing=""
for c in windows spawn apps theme stats animations effects keybinds keyboard drag style input-policy window-flags workspaces window-close state errors eval config input hit-test ime layer-shell screencopy pointer-gestures pointer-constraints keyboard-shortcuts-inhibit data-control ext-data-control tearing-control ext-workspace session-lock xdg-foreign security-context touch multi-output output-focus output-management keybind-conditions; do
    echo "$caps" | grep -q "\"$c\"" || missing="$missing $c"
done
if [ -z "$missing" ]; then pass "capabilities (all present)"; else fail "capabilities (missing:$missing)"; fi
# docs/bridge-api.md §3.2: monitoring fields external clients may rely on.
state_api=$(curl -sf --max-time 5 "$BASE/api/state" 2>/dev/null)
if echo "$state_api" | python3 -c 'import json,sys; d=json.load(sys.stdin); keys=("appliedSeq","js","workspace","windows","hiddenWindows","uiScenes","activeWindow","theme","accessibility","overlaySources","layerSources","tileSources","overlayIme"); sys.exit(0 if all(k in d for k in keys) else 1)' 2>/dev/null; then
    pass "api/state contract fields"
else
    fail "api/state contract fields ($state_api)"
fi
fr=$(curl -sf --max-time 5 "$BASE/api/stats/frame" 2>/dev/null)
if echo "$fr" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if all(k in d for k in ("frames_total","textures","damage_full","damage_rects","damage_area")) else 1)' 2>/dev/null; then
    pass "api/stats/frame"
else
    fail "api/stats/frame ($fr)"
fi
outs=$(curl -sf --max-time 5 "$BASE/api/outputs" 2>/dev/null)
nw=$(echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(len(d))' 2>/dev/null)
ww=$(echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[0].get("w",0) if d else 0)' 2>/dev/null)
if [ -n "$nw" ] && [ "$nw" -ge 1 ] 2>/dev/null && [ -n "$ww" ] && [ "$ww" -gt 0 ] 2>/dev/null; then pass "outputs ($nw output(s), w=$ww)"; else fail "outputs ($outs)"; fi
# マルチ出力足場: active フラグと scale を公開している
oa=$(echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[0].get("active") if d else None)' 2>/dev/null)
osc=$(echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[0].get("scale") if d else 0)' 2>/dev/null)
if [ "$oa" = "True" ] && [ -n "$osc" ] && python3 -c "import sys; sys.exit(0 if $osc > 0 else 1)" 2>/dev/null; then
    pass "outputs active/scale ($oa/$osc)"
else
    fail "outputs active/scale ($outs)"
fi
apps=$(curl -sf --max-time 5 "$BASE/api/apps" 2>/dev/null)
napps=$(echo "$apps" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
# headless CI には .desktop が無いこともあるため、空配列でも API 自体が正常なら通す
if [ -n "$napps" ]; then pass "apps.list ($napps apps)"; else fail "apps.list ($napps)"; fi
theme=$(curl -sf --max-time 5 "$BASE/api/theme" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("global",d).get("dark",""))' 2>/dev/null)
if [ "$theme" = "True" ]; then pass "theme (dark)"; else fail "theme ($theme)"; fi
cpu=$(curl -sf --max-time 5 "$BASE/api/stats/cpu" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); print("usage" in d)' 2>/dev/null)
if [ "$cpu" = "True" ]; then pass "stats.cpu"; else fail "stats.cpu"; fi
mem=$(curl -sf --max-time 5 "$BASE/api/stats/memory" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("totalKb",0) > 0)' 2>/dev/null)
if [ "$mem" = "True" ]; then pass "stats.memory"; else fail "stats.memory"; fi

echo "== scene cache =="
# ポインタ移動だけのフレームはシーン要素を再構築せず再利用する
h0=$(curl -sf --max-time 2 "$BASE/api/stats/frame" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("scene_cache_hits",-1))' 2>/dev/null)
h1=$h0
cache_ok=0
# 遅いランナーでも安定するよう、統計が増えるまで移動を繰り返す。
for _ in $(seq 1 20); do
    post -d '{"type":"pointer-motion","x":120,"y":120}' "$BASE/api/input" >/dev/null 2>&1
    post -d '{"type":"pointer-motion","x":180,"y":140}' "$BASE/api/input" >/dev/null 2>&1
    sleep 0.15
    h1=$(curl -sf --max-time 2 "$BASE/api/stats/frame" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("scene_cache_hits",-1))' 2>/dev/null)
    if [ "$h0" -ge 0 ] 2>/dev/null && [ "$h1" -gt "$h0" ] 2>/dev/null; then
        cache_ok=1
        break
    fi
done
if [ "$cache_ok" = 1 ]; then
    pass "scene cache (pointer-only reuse: $h0 -> $h1)"
else
    fail "scene cache (hits $h0 -> $h1)"
fi

echo "== launch via app id =="
if echo "$apps" | grep -q '"id": *"Alacritty"'; then
    post \
        -d '{"id":"Alacritty"}' "$BASE/api/launch" >/dev/null 2>&1
    count=""
    for _ in $(seq 1 75); do
        count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
        if [ "$count" = "1" ]; then break; fi
        sleep 0.2
    done
    if [ "$count" = "1" ]; then pass "launch Alacritty via app id"; else fail "launch Alacritty (count=$count)"; fi
    post -d '{}' "$BASE/api/close" >/dev/null 2>&1
    sleep 1
else
    echo "SKIP: no Alacritty desktop entry"
fi

echo "== per-window style + input policy =="
stop_pid "$MISTY_PID"
sleep 1
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$ROOT/examples/style-input-example.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 50); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then
        booted=1
        break
    fi
    sleep 0.2
done
if [ "$booted" -eq 1 ]; then pass "style boot (bridge up)"; else fail "style boot (bridge up)"; fi
style_ready=0
for _ in $(seq 1 80); do
    if grep -a '\[style-input-example\] ready' "$LOG" >/dev/null 2>&1; then
        style_ready=1
        break
    fi
    sleep 0.1
done
if [ "$style_ready" = 1 ]; then
    pass "style config (ready log)"
else
    fail "style config (no ready log)"
fi
if wait_log 'input policy applied: clickToFocus=false .*focusNew=false .*dragButton=0x111'; then
    pass "input policy applied (clickToFocus=false, right-drag+logo)"
else
    fail "input policy applied"
fi
post -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
count=""
for _ in $(seq 1 75); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    if [ "$count" = "1" ]; then break; fi
    sleep 0.2
done
if [ "$count" = "1" ]; then pass "style window spawned"; else fail "style window spawned (count=$count)"; fi
# __misty_on_style が窓に対して呼ばれた (レイアウト後にキャッシュ解決)
styled=0
for _ in $(seq 1 25); do
    if grep -a '\[style-example\] id=' "$LOG" >/dev/null 2>&1; then styled=1; break; fi
    sleep 0.2
done
if [ "$styled" -eq 1 ]; then pass "style hook invoked per window"; else fail "style hook invoked per window"; fi
if grep -a 'style hook error' "$LOG" >/dev/null 2>&1; then fail "style hook (no error)"; else pass "style hook (no error)"; fi
# focusNewWindows=false: 新規窓はアクティブにならない
act=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[0].get("active") if d else "none")' 2>/dev/null)
if [ "$act" = "False" ]; then pass "focusNewWindows=false (window inactive)"; else fail "focusNewWindows=false (active=$act)"; fi
sleep 1

echo "== raw input + hit-test =="
stop_pid "$MISTY_PID"
sleep 1
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$ROOT/examples/input-example.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 50); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then
        booted=1
        break
    fi
    sleep 0.2
done
if [ "$booted" -eq 1 ]; then pass "input boot (bridge up)"; else fail "input boot (bridge up)"; fi
if wait_log '\[input-example\] ready'; then
    pass "input config (ready log)"
else
    fail "input config (no ready log)"
fi
post -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
count=""
for _ in $(seq 1 75); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    if [ "$count" = "1" ]; then break; fi
    sleep 0.2
done
if [ "$count" = "1" ]; then pass "input window spawned"; else fail "input window spawned (count=$count)"; fi
# レイアウト (窓 크ーの確定) を待ってからヒットテストする。
geo=""
for _ in $(seq 1 50); do
    geo=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); w=d[0]; print(w["id"],w["x"],w["y"],w["w"],w["h"])' 2>/dev/null)
    set -- $geo
    if [ "${4:-0}" -gt 0 ] 2>/dev/null && [ "${5:-0}" -gt 0 ] 2>/dev/null; then break; fi
    sleep 0.2
done
set -- $geo
wid=${1:-0}
wx=${2:-0}
wy=${3:-0}
ww=${4:-0}
wh=${5:-0}
cx=$((wx + ww / 2))
cy=$((wy + wh / 2))
hit=$(post -d "{\"x\":$cx,\"y\":$cy}" "$BASE/api/hit-test" 2>/dev/null)
hid=$(echo "$hit" | python3 -c 'import json,sys; d=json.load(sys.stdin); w=d.get("window") or {}; print(w.get("id",""))' 2>/dev/null)
if [ "$hid" = "$wid" ]; then pass "hit-test: window at center ($wid)"; else fail "hit-test: window at center (got $hid want $wid)"; fi
ohit=$(post -d '{"x":-100,"y":-100}' "$BASE/api/hit-test" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("window") is None and d.get("mark") is None)' 2>/dev/null)
if [ "$ohit" = "True" ]; then pass "hit-test: empty outside"; else fail "hit-test: empty outside ($ohit)"; fi
raw_motion=0
for _ in $(seq 1 20); do
    post -d "{\"type\":\"pointer-motion\",\"x\":$cx,\"y\":$cy}" "$BASE/api/input" >/dev/null 2>&1
    sleep 0.15
    if grep -a "\[input-example\] pointer-motion x=$cx y=$cy window=$wid" "$LOG" >/dev/null 2>&1; then
        raw_motion=1
        break
    fi
done
if [ "$raw_motion" = 1 ]; then
    pass "raw pointer-motion (with hit)"
else
    fail "raw pointer-motion (with hit)"
fi
post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"x\":$cx,\"y\":$cy}" "$BASE/api/input" >/dev/null 2>&1
if wait_log "\[input-example\] pointer-button b=272 pressed=true window=$wid"; then
    pass "raw pointer-button (with hit)"
else
    fail "raw pointer-button (with hit)"
fi
post -d "{\"type\":\"pointer-axis\",\"dx\":0,\"dy\":-15,\"x\":$cx,\"y\":$cy}" "$BASE/api/input" >/dev/null 2>&1
if wait_log '\[input-example\] pointer-axis dx=0 dy=-15'; then
    pass "raw pointer-axis"
else
    fail "raw pointer-axis"
fi
post -d '{"type":"key","code":38,"pressed":true}' "$BASE/api/input" >/dev/null 2>&1
if wait_log '\[input-example\] key code=38 pressed=true'; then
    pass "raw key event"
else
    fail "raw key event"
fi
post -d '{"type":"gesture-swipe-begin","fingers":3}' "$BASE/api/input" >/dev/null 2>&1
post -d '{"type":"gesture-swipe-update","dx":12,"dy":-4}' "$BASE/api/input" >/dev/null 2>&1
post -d '{"type":"gesture-swipe-end","cancelled":false}' "$BASE/api/input" >/dev/null 2>&1
post -d '{"type":"gesture-pinch-begin","fingers":2}' "$BASE/api/input" >/dev/null 2>&1
post -d '{"type":"gesture-pinch-update","scale":1.05,"rotation":0}' "$BASE/api/input" >/dev/null 2>&1
post -d '{"type":"gesture-pinch-end","cancelled":false}' "$BASE/api/input" >/dev/null 2>&1
if wait_log '\[input-example\] gesture-swipe-begin fingers=3'; then
    if wait_log '\[input-example\] gesture-pinch-update .*scale=1.05'; then
        pass "synthetic gestures (swipe/pinch)"
    else
        fail "synthetic gestures (swipe/pinch)"
    fi
else
    fail "synthetic gestures (swipe/pinch)"
fi
sleep 1

echo "== window flags =="
stop_pid "$MISTY_PID"
sleep 1
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$ROOT/examples/grid.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "wm: compositor boot"; else fail "wm: compositor boot"; fi
caps=$(curl -sf --max-time 2 "$BASE/api/capabilities" 2>/dev/null)
has=$(echo "$caps" | python3 -c 'import json,sys; c=json.load(sys.stdin); print(all(x in c for x in ("window-flags","workspaces")))' 2>/dev/null)
if [ "$has" = "True" ]; then pass "wm: capabilities"; else fail "wm: capabilities ($caps)"; fi
post -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
count=""
for _ in $(seq 1 75); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    [ "$count" = "1" ] && break
    sleep 0.2
done
if [ "$count" = "1" ]; then pass "wm: spawn (1 window)"; else fail "wm: spawn (count=$count)"; fi
id=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["id"])' 2>/dev/null)
wmget() { curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | WID="$id" python3 -c "import json,os,sys; d=json.load(sys.stdin); w=[x for x in d if x['id']==int(os.environ['WID'])][0]; print($1)" 2>/dev/null; }
# フロート: タイル配置より優先され、位置/サイズが一致する
post -d "{\"id\":$id,\"floating\":{\"x\":120,\"y\":80,\"w\":640,\"h\":400}}" "$BASE/api/window/flags" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(wmget 'w["x"]==120 and w["y"]==80 and w["w"]==640 and w["h"]==400 and (w.get("floating") or {}).get("w")==640')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "wm: floating geometry"; else fail "wm: floating geometry ($(wmget 'w'))"; fi
# 再レイアウトしてもフロート位置は保持される
post -d '{}' "$BASE/api/relayout" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(wmget 'w["x"]==120 and w["w"]==640')
    if [ "$ok" = "True" ]; then break; fi
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "wm: floating survives relayout"; else fail "wm: floating survives relayout ($(wmget 'w'))"; fi
# 常に前面: 2枚を重ね、フォーカスを移してもAOT側がヒットする
post -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
count=""
for _ in $(seq 1 75); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    [ "$count" = "2" ] && break
    sleep 0.2
done
id2=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | ID="$id" python3 -c 'import json,os,sys; print([x["id"] for x in json.load(sys.stdin) if x["id"]!=int(os.environ["ID"])][0])' 2>/dev/null)
post -d "{\"id\":$id2,\"floating\":{\"x\":140,\"y\":100,\"w\":640,\"h\":400}}" "$BASE/api/window/flags" >/dev/null 2>&1
post -d "{\"id\":$id,\"alwaysOnTop\":true}" "$BASE/api/window/flags" >/dev/null 2>&1
post -d "{\"id\":$id2}" "$BASE/api/focus" >/dev/null 2>&1
hit=""
for _ in $(seq 1 20); do
    hit=$(post -d '{"x":400,"y":300}' "$BASE/api/hit-test" 2>/dev/null | python3 -c 'import json,sys; w=json.load(sys.stdin).get("window") or {}; print(w.get("id",-1))' 2>/dev/null)
    [ "$hit" = "$id" ] && break
    sleep 0.1
done
if [ "$hit" = "$id" ]; then pass "wm: alwaysOnTop above focused"; else fail "wm: alwaysOnTop above focused (hit=$hit want=$id)"; fi
post -d "{\"id\":$id,\"alwaysOnTop\":false}" "$BASE/api/window/flags" >/dev/null 2>&1
post -d "{\"id\":$id2}" "$BASE/api/focus" >/dev/null 2>&1
hit=""
for _ in $(seq 1 20); do
    hit=$(post -d '{"x":400,"y":300}' "$BASE/api/hit-test" 2>/dev/null | python3 -c 'import json,sys; w=json.load(sys.stdin).get("window") or {}; print(w.get("id",-1))' 2>/dev/null)
    [ "$hit" = "$id2" ] && break
    sleep 0.1
done
if [ "$hit" = "$id2" ]; then pass "wm: focus above after AOT cleared"; else fail "wm: focus above after AOT cleared (hit=$hit want=$id2)"; fi
# 常に前面フラグが公開される
post -d "{\"id\":$id,\"alwaysOnTop\":true}" "$BASE/api/window/flags" >/dev/null 2>&1
ok=""
for _ in $(seq 1 20); do
    ok=$(wmget 'w.get("alwaysOnTop")==True')
    [ "$ok" = "True" ] && break
    sleep 0.1
done
if [ "$ok" = "True" ]; then pass "wm: alwaysOnTop"; else fail "wm: alwaysOnTop"; fi
# 最小化 → 非表示、focusで復帰 (最小化解除)
post -d "{\"id\":$id,\"minimized\":true}" "$BASE/api/window/flags" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(wmget 'w.get("hidden") and w.get("minimized")')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "wm: minimized hides"; else fail "wm: minimized hides ($(wmget 'w'))"; fi
if [ "$(wmget 'w.get("hiddenBy")')" = "wm" ]; then pass "wm: hiddenBy=wm"; else fail "wm: hiddenBy ($(wmget 'w.get("hiddenBy")'))"; fi
post -d "{\"id\":$id}" "$BASE/api/focus" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(wmget '(not w.get("hidden")) and (not w.get("minimized"))')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "wm: focus restores minimized"; else fail "wm: focus restores minimized ($(wmget 'w'))"; fi
if [ "$(wmget 'w.get("hiddenBy")')" = "None" ]; then pass "wm: hiddenBy cleared"; else fail "wm: hiddenBy cleared ($(wmget 'w.get("hiddenBy")'))"; fi
# ワークスペース: 別WSの間は非表示、切替で表示、戻すと再び非表示
post -d "{\"id\":$id,\"workspace\":1}" "$BASE/api/window/flags" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(wmget 'w.get("hidden") and w.get("workspace")==1')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "wm: workspace hides"; else fail "wm: workspace hides ($(wmget 'w'))"; fi
post -d '{"index":1}' "$BASE/api/workspace" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(wmget 'not w.get("hidden")')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "wm: workspace switch shows"; else fail "wm: workspace switch shows ($(wmget 'w'))"; fi
post -d '{"index":0}' "$BASE/api/workspace" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(wmget 'w.get("hidden")')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "wm: workspace switch hides"; else fail "wm: workspace switch hides ($(wmget 'w'))"; fi
# 全WSへ戻す + フロート解除でタイル配置へ復帰
post -d "{\"id\":$id,\"workspace\":null}" "$BASE/api/window/flags" >/dev/null 2>&1
post -d "{\"id\":$id,\"floating\":null}" "$BASE/api/window/flags" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(wmget '(not w.get("hidden")) and w.get("w")!=640')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "wm: clear floating returns to tile"; else fail "wm: clear floating returns to tile ($(wmget 'w'))"; fi

echo "== ext-workspace-v1 =="
EXTWS_STATE="/tmp/misty-ext-workspace-$$-$RANDOM.state"
EXTWS_CONTROL="/tmp/misty-ext-workspace-$$-$RANDOM.control"
EXTWS_LOG="/tmp/misty-ext-workspace-$$-$RANDOM.log"
rm -f "$EXTWS_STATE" "$EXTWS_CONTROL"
post -d '{"index":0}' "$BASE/api/workspace" >/dev/null 2>&1
WAYLAND_DISPLAY="$SOCK" \
    FAKE_EXT_WORKSPACE_STATE="$EXTWS_STATE" \
    FAKE_EXT_WORKSPACE_CONTROL="$EXTWS_CONTROL" \
    FAKE_EXT_WORKSPACE_TIMEOUT_SECONDS=30 \
    "$FAKE_EXT_WORKSPACE_BIN" >"$EXTWS_LOG" 2>&1 &
EXTWS_PID=$!
EXTWS_READY=""
for _ in $(seq 1 100); do
    if [ -s "$EXTWS_STATE" ] && python3 - "$EXTWS_STATE" <<'PY' >/dev/null 2>&1
import json, sys
d = json.load(open(sys.argv[1]))
workspaces = d.get("workspaces", [])
names = {w.get("name") for w in workspaces}
active = [w.get("name") for w in workspaces if w.get("active")]
assigned = set(d.get("assigned_workspaces", []))
ok = (d.get("manager_bound") and d.get("group_created")
      and len(d.get("outputs", [])) >= 1
      and len(assigned) >= 10
      and {"0", "1", "2", "3", "4", "5", "6", "7", "8", "9"}.issubset(names)
      and active == ["0"])
sys.exit(0 if ok else 1)
PY
    then
        EXTWS_READY=1
        break
    fi
    sleep 0.1
done
if [ "$EXTWS_READY" = "1" ]; then
    pass "ext-workspace: manager/group advertises outputs and workspaces"
else
    fail "ext-workspace: initial advertisement ($(cat "$EXTWS_STATE" 2>/dev/null))"
fi
printf 'activate:2\n' > "$EXTWS_CONTROL"
EXTWS_ACTIVATED=""
for _ in $(seq 1 80); do
    if [ -s "$EXTWS_STATE" ] && python3 - "$EXTWS_STATE" <<'PY' >/dev/null 2>&1
import json, sys
d = json.load(open(sys.argv[1]))
active = [w.get("name") for w in d.get("workspaces", []) if w.get("active")]
sys.exit(0 if d.get("activated") == "2" and active == ["2"] else 1)
PY
    then
        EXTWS_ACTIVATED=1
        break
    fi
    sleep 0.1
done
ws_state=""
for _ in $(seq 1 30); do
    ws_state=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("workspace",-1))' 2>/dev/null)
    [ "$ws_state" = "2" ] && break
    sleep 0.1
done
if [ "$EXTWS_ACTIVATED" = "1" ] && [ "$ws_state" = "2" ]; then
    pass "ext-workspace: activate request switches workspace and updates state"
else
    fail "ext-workspace: activate request (activated=$EXTWS_ACTIVATED workspace=$ws_state state=$(cat "$EXTWS_STATE" 2>/dev/null))"
fi
post -d '{"index":4}' "$BASE/api/workspace" >/dev/null 2>&1
EXTWS_FOLLOW=""
for _ in $(seq 1 80); do
    if [ -s "$EXTWS_STATE" ] && python3 - "$EXTWS_STATE" <<'PY' >/dev/null 2>&1
import json, sys
d = json.load(open(sys.argv[1]))
active = [w.get("name") for w in d.get("workspaces", []) if w.get("active")]
sys.exit(0 if active == ["4"] else 1)
PY
    then
        EXTWS_FOLLOW=1
        break
    fi
    sleep 0.1
done
if [ "$EXTWS_FOLLOW" = "1" ]; then
    pass "ext-workspace: HTTP workspace change publishes active state"
else
    fail "ext-workspace: HTTP workspace publish ($(cat "$EXTWS_STATE" 2>/dev/null))"
fi
printf 'stop\n' > "$EXTWS_CONTROL"
EXTWS_STOPPED=""
for _ in $(seq 1 60); do
    if [ -s "$EXTWS_STATE" ] && python3 - "$EXTWS_STATE" <<'PY' >/dev/null 2>&1
import json, sys
d = json.load(open(sys.argv[1]))
sys.exit(0 if d.get("manager_finished") else 1)
PY
    then
        EXTWS_STOPPED=1
        break
    fi
    sleep 0.1
done
if [ "$EXTWS_STOPPED" = "1" ]; then
    pass "ext-workspace: stop emits manager finished"
else
    fail "ext-workspace: manager stop ($(cat "$EXTWS_STATE" 2>/dev/null))"
fi
post -d '{"index":0}' "$BASE/api/workspace" >/dev/null 2>&1
stop_pid "$EXTWS_PID"
rm -f "$EXTWS_STATE" "$EXTWS_CONTROL" "$EXTWS_LOG"

echo "== window rules / layout v2 =="
stop_pid "$MISTY_PID"
sleep 1
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$ROOT/examples/grid.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "rules: compositor boot"; else fail "rules: compositor boot"; fi
# 不正キーはHTTP 400で拒否される
code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST \
    -H 'Content-Type: text/plain' -H "X-Misty-Token: $TOKEN" \
    -d '[{"appId":"foot","bogus":1}]' "$BASE/api/window/rules" 2>/dev/null)
if [ "$code" = "400" ]; then pass "rules: unknown key rejected (400)"; else fail "rules: unknown key rejected (got $code)"; fi
# 有効なルールを登録して新規窓に適用される
post -d '[{"appId":"foot","floating":{"x":160,"y":120,"w":500,"h":320},"alwaysOnTop":true}]' "$BASE/api/window/rules" >/dev/null 2>&1
post -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
count=""
for _ in $(seq 1 75); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    [ "$count" = "1" ] && break
    sleep 0.2
done
rid=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[0]["id"] if d else -1)' 2>/dev/null)
rget() { curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | WID="$rid" python3 -c "import json,os,sys; d=json.load(sys.stdin); w=[x for x in d if x['id']==int(os.environ['WID'])][0]; print($1)" 2>/dev/null; }
ok=""
for _ in $(seq 1 50); do
    ok=$(rget 'w["x"]==160 and w["y"]==120 and w["w"]==500 and w["h"]==320 and w.get("alwaysOnTop")')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "rules: applies floating/alwaysOnTop"; else fail "rules: applies floating/alwaysOnTop ($(rget 'w'))"; fi
# レイアウト契約v2: オブジェクト返値 ({placements, remove}) と min/max制約
post -d '{"id":'"$rid"',"floating":null}' "$BASE/api/window/flags" >/dev/null 2>&1
post -d '{"code":"delete globalThis.__misty_on_layout; globalThis.__misty_on_layout=(windows,output)=>({placements:windows.map(w=>({id:w.id,x:0,y:0,w:500,h:320,minW:700,minH:450})),remove:[]}); Misty.relayout(); 1"}' "$BASE/api/eval" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(rget 'w["w"]>=700 and w["h"]>=450')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "layout v2: min constraints"; else fail "layout v2: min constraints ($(rget 'w'))"; fi
post -d '{"code":"globalThis.__misty_on_layout=(windows,output)=>({placements:windows.map(w=>({id:w.id,x:0,y:0,w:500,h:320,maxW:420,maxH:280})),remove:[]}); Misty.relayout(); 1"}' "$BASE/api/eval" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(rget 'w["w"]==420 and w["h"]==280')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "layout v2: max constraints"; else fail "layout v2: max constraints ($(rget 'w'))"; fi
post -d '{"code":"globalThis.__misty_on_layout=(windows,output)=>({placements:[],remove:windows.map(w=>w.id)}); Misty.relayout(); 1"}' "$BASE/api/eval" >/dev/null 2>&1
ok=""
for _ in $(seq 1 50); do
    ok=$(rget 'w.get("hidden") and w.get("hiddenBy")=="js"')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "layout v2: remove hides window"; else fail "layout v2: remove hides window ($(rget 'w'))"; fi

echo "== xwayland =="
if command -v Xwayland >/dev/null 2>&1 && command -v xeyes >/dev/null 2>&1; then
    stop_pid "$MISTY_PID"
    sleep 1
    rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
    MISTY_NO_FULLSCREEN=1 MISTY_CONFIG="$ROOT/examples/grid.js" "$BIN" >>"$LOG" 2>&1 &
    MISTY_PID=$!
    booted=0
    for _ in $(seq 1 60); do
        if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
        if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
        sleep 0.2
    done
    if [ "$booted" = "1" ]; then pass "xwayland: compositor boot"; else fail "xwayland: compositor boot"; fi
    if curl -sf --max-time 5 "$BASE/api/capabilities" 2>/dev/null | grep -q '"xwayland"'; then
        pass "xwayland: capability"
    else
        fail "xwayland: capability"
    fi
    # /api/xwayland が display/xauthority を公開する (外部ランチャー連携用)
    xw=$(curl -sf --max-time 5 "$BASE/api/xwayland" 2>/dev/null)
    if echo "$xw" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("running") is True and isinstance(d.get("display"),int) and d.get("display") > 0 and d.get("displayString")==":%d" % d["display"] else 1)' 2>/dev/null; then
        pass "xwayland: api status"
    else
        fail "xwayland: api status ($xw)"
    fi
    # XWaylandのReadyを待ってからX11クライアント/クリップボードを試す。
    sleep 2.5
    # Wayland→X クリップボード (wl-copyの選択をX11クライアントが読める)
    if command -v wl-copy >/dev/null 2>&1 && command -v xclip >/dev/null 2>&1; then
        xdisp=$(echo "$xw" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("displayString",""))' 2>/dev/null)
        xauth=$(echo "$xw" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("xauthority") or "")' 2>/dev/null)
        WAYLAND_DISPLAY="$SOCK" wl-copy -f "misty-clip-e2e" &
        WLPID=$!
        got=""
        for _ in $(seq 1 25); do
            sleep 0.2
            got=$(DISPLAY="$xdisp" XAUTHORITY="$xauth" xclip -o -selection clipboard -target TEXT 2>/dev/null)
            [ "$got" = "misty-clip-e2e" ] && break
        done
        stop_pid "$WLPID"
        if [ "$got" = "misty-clip-e2e" ]; then pass "xwayland: wayland->x clipboard"; else fail "xwayland: wayland->x clipboard (got='$got')"; fi
    else
        echo "SKIP: wl-copy/xclip not installed"
    fi
    # X→Wayland クリップボード (xclipの選択をwl-pasteが読める)
    if command -v xclip >/dev/null 2>&1 && command -v wl-paste >/dev/null 2>&1; then
        xdisp=$(echo "$xw" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("displayString",""))' 2>/dev/null)
        xauth=$(echo "$xw" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("xauthority") or "")' 2>/dev/null)
        printf 'x-to-way-clip' | DISPLAY="$xdisp" XAUTHORITY="$xauth" \
            xclip -selection clipboard -i -loops 4 >/dev/null 2>&1 &
        XPID=$!
        got=""
        for _ in $(seq 1 25); do
            sleep 0.2
            got=$(WAYLAND_DISPLAY="$SOCK" wl-paste --no-newline \
                --type 'text/plain;charset=utf-8' 2>/dev/null)
            [ "$got" = "x-to-way-clip" ] && break
        done
        stop_pid "$XPID"
        if [ "$got" = "x-to-way-clip" ]; then pass "xwayland: x->wayland clipboard"; else fail "xwayland: x->wayland clipboard (got='$got')"; fi
    else
        echo "SKIP: xclip/wl-paste not installed"
    fi
    post -d '{"cmd":"xeyes"}' "$BASE/api/spawn" >/dev/null 2>&1
    xcount() { curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(sum(1 for x in json.load(sys.stdin) if "eye" in (x.get("appId") or "").lower() or "eye" in (x.get("title") or "").lower()))' 2>/dev/null; }
    n=0
    for _ in $(seq 1 75); do
        n=$(xcount)
        [ "$n" = "1" ] && break
        sleep 0.2
    done
    if [ "$n" = "1" ]; then pass "xwayland: x11 window maps"; else fail "xwayland: x11 window maps (n=$n)"; fi
    if curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); w=[x for x in d if "eye" in (x.get("appId") or "").lower()]; sys.exit(0 if w and w[0].get("x11") is True else 1)' 2>/dev/null; then
        pass "xwayland: window flagged x11"
    else
        fail "xwayland: window flagged x11"
    fi
    xid=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); w=[x for x in d if "eye" in (x.get("appId") or "").lower()]; print(w[0]["id"] if w else "")' 2>/dev/null)
    if [ -n "$xid" ]; then
        post -d '{"id":'"$xid"'}' "$BASE/api/close" >/dev/null 2>&1
        n=1
        for _ in $(seq 1 50); do
            n=$(xcount)
            [ "$n" = "0" ] && break
            sleep 0.2
        done
        if [ "$n" = "0" ]; then pass "xwayland: close removes x11 window"; else fail "xwayland: close removes x11 window (n=$n)"; fi
    else
        fail "xwayland: close removes x11 window (no id)"
    fi
else
    echo "SKIP: Xwayland/xeyes not installed"
fi

echo "== xwayland hidpi scaling =="
# D-5: X11 client space = logical x scale (mutter と同じ Model B)。
#
# 出力scale=1 のとき X11 screen は logical px と同じ 1920x1080 / DPI 96、
# 出力scale=2 のとき 1920x1080 (physical px) / DPI 192 になる。
# XSettings (`Xft.dpi` / `Gdk/WindowScalingFactor`) も DPI に追随すること。
# さらに runtime の scale 変更 (wlr-output-management) でも DPI が
# Live 更新されることを確認する。
HIDPI_PROBE="$ROOT/scripts/x11-hidpi-probe.py"
HIDPI_PID=""
HIDPI_SOCK=""
HIDPI_PORT=""
HIDPI_LOG=""
HIDPI_BRIDGE_SOCK=""

hidpi_stop() {
    stop_pid "${HIDPI_PID:-}"
    HIDPI_PID=""
    if [ -n "$HIDPI_SOCK" ]; then
        rm -f "$RUNTIME_DIR/$HIDPI_SOCK" "$RUNTIME_DIR/$HIDPI_SOCK.lock"
    fi
    HIDPI_SOCK=""
}

# headless compositorを起動して X11 状態をプローブする準備をする。
# 引数: <出力scale> <MISTY_XWAYLAND_HIDPI値>
hidpi_boot() {
    local scale="$1" mode="$2"
    hidpi_stop
    HIDPI_SOCK="wayland-misty-hidpi-$$-$RANDOM"
    HIDPI_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
    HIDPI_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-hidpi-$$-$RANDOM.sock"
    HIDPI_LOG=$(mktemp /tmp/misty-hidpi-XXXXXX.log)
    MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=1920x1080 \
        MISTY_SCALE="$scale" MISTY_XWAYLAND_HIDPI="$mode" \
        MISTY_SOCKET="$HIDPI_SOCK" MISTY_BRIDGE_PORT="$HIDPI_PORT" \
        MISTY_BRIDGE_SOCK="$HIDPI_BRIDGE_SOCK" \
        "$BIN" >"$HIDPI_LOG" 2>&1 &
    HIDPI_PID=$!
    for _ in $(seq 1 120); do
        if command curl -sf --max-time 1 -H "X-Misty-Token: $TOKEN" \
            "http://127.0.0.1:$HIDPI_PORT/api/xwayland" >/dev/null 2>&1; then
            # Xwayland の Wayland 接続準備完了を待つ。
            local st=""
            for _ in $(seq 1 120); do
                st=$(command curl -sf --max-time 1 -H "X-Misty-Token: $TOKEN" \
                    "http://127.0.0.1:$HIDPI_PORT/api/xwayland" 2>/dev/null || true)
                case "$st" in
                    *'"running":true'*) return 0 ;;
                esac
                if ! kill -0 "$HIDPI_PID" 2>/dev/null; then return 1; fi
                sleep 0.1
            done
            return 1
        fi
        if ! kill -0 "$HIDPI_PID" 2>/dev/null; then return 1; fi
        sleep 0.1
    done
    return 1
}

# 現在起動中の compositor に対して X11 screen / XSettings をプローブする。
# XSettings は X11 WM 準備完了後に送られるため、Xft.dpi が現れるまで
# 少し待ってリトライする。
hidpi_probe() {
    local st disp xauth out=""
    for _ in $(seq 1 40); do
        st=$(command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" \
            "http://127.0.0.1:$HIDPI_PORT/api/xwayland" 2>/dev/null || true)
        disp=$(printf '%s' "$st" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("display") or 0)' 2>/dev/null)
        xauth=$(printf '%s' "$st" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("xauthority") or "")' 2>/dev/null)
        if [ -n "$disp" ] && [ "$disp" != "0" ]; then
            out=$(python3 "$HIDPI_PROBE" "$disp" "$xauth" 2>/dev/null)
            case "$out" in
                *'"xftDpi"'*) printf '%s' "$out"; return 0 ;;
            esac
        fi
        sleep 0.1
    done
    [ -n "$out" ] || return 1
    printf '%s' "$out"
    return 0
}

if command -v Xwayland >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1 && \
    [ -f "$HIDPI_PROBE" ]; then
    # --- 出力scale=1: 従来と同じ (screen 1920x1080 / DPI 96) ---
    if hidpi_boot 1 auto; then
        hidpi_px=$(hidpi_probe)
        if printf '%s' "$hidpi_px" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("screenPx") or []; ok=(s==[1920,1080] and d.get("xftDpi")==96 and d.get("gdkUnscaledDpi")==96 and d.get("gdkWindowScalingFactor")==1 and d.get("dpi",[0])[0]>95.0 and d.get("dpi",[0])[0]<97.0); sys.exit(0 if ok else 1)' 2>/dev/null; then
            pass "xwayland hidpi: scale=1 keeps 1920x1080 / DPI 96"
        else
            fail "xwayland hidpi: scale=1 keeps 1920x1080 / DPI 96 ($hidpi_px)"
        fi
        # /api/xwayland も clientScale / dpi を公開する。
        hidpi_api=$(command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" \
            "http://127.0.0.1:$HIDPI_PORT/api/xwayland" 2>/dev/null || true)
        if printf '%s' "$hidpi_api" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("hidpi")=="auto" and d.get("clientScale")==1.0 and d.get("dpi")==96); sys.exit(0 if ok else 1)' 2>/dev/null; then
            pass "xwayland hidpi: api exposes clientScale / dpi"
        else
            fail "xwayland hidpi: api exposes clientScale / dpi ($hidpi_api)"
        fi

        # --- runtime scale 変更 (wlr-output-management) でも DPI が追随する ---
        # scale 1 -> 2 に変更すると client space は logical x 2 になり、
        # X11 screen px は 1920x1080 のまま / DPI は 192 へ更新される。
        if [ -x "$FAKE_OUTPUT_MGMT_BIN" ]; then
            if WAYLAND_DISPLAY="$HIDPI_SOCK" FAKE_OUTPUT_MGMT_SCENARIO=scale-change \
                FAKE_OUTPUT_MGMT_SCALE_TARGET=2 FAKE_OUTPUT_MGMT_SCALE_EXPECT=succeeded \
                FAKE_OUTPUT_MGMT_SCALE_RESTORE=0 \
                "$FAKE_OUTPUT_MGMT_BIN" >/tmp/misty-hidpi-scalechange-$$.log 2>&1; then
                hidpi_after=""
                for _ in $(seq 1 40); do
                    sleep 0.1
                    hidpi_after=$(hidpi_probe)
                    case "$hidpi_after" in
                        *'"xftDpi":192'*) break ;;
                    esac
                done
                if printf '%s' "$hidpi_after" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("screenPx") or []; ok=(s==[1920,1080] and d.get("xftDpi")==192 and d.get("gdkUnscaledDpi")==96 and d.get("gdkWindowScalingFactor")==2); sys.exit(0 if ok else 1)' 2>/dev/null; then
                    pass "xwayland hidpi: runtime scale change updates XSettings DPI"
                else
                    fail "xwayland hidpi: runtime scale change updates XSettings DPI ($hidpi_after)"
                fi
            else
                fail "xwayland hidpi: runtime scale change request"
                tail -20 /tmp/misty-hidpi-scalechange-$$.log 2>/dev/null || true
            fi
        else
            echo "SKIP: fake-output-mgmt not built"
        fi
    else
        fail "xwayland hidpi: headless boot (scale=1)"
        tail -20 "$HIDPI_LOG" 2>/dev/null || true
    fi

    # --- 出力scale=2: client space = logical x 2 (screen px は据え置き) ---
    if hidpi_boot 2 auto; then
        hidpi_px=$(hidpi_probe)
        if printf '%s' "$hidpi_px" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("screenPx") or []; ok=(s==[1920,1080] and d.get("xftDpi")==192 and d.get("gdkUnscaledDpi")==96 and d.get("gdkWindowScalingFactor")==2 and d.get("dpi",[0])[0]>191.0 and d.get("dpi",[0])[0]<193.0); sys.exit(0 if ok else 1)' 2>/dev/null; then
            pass "xwayland hidpi: scale=2 keeps 1920x1080 / DPI 192"
        else
            fail "xwayland hidpi: scale=2 keeps 1920x1080 / DPI 192 ($hidpi_px)"
        fi
        # GTK3 の二重スケール防止: UnscaledDPI は 96 のまま、WindowScalingFactor=2。
        if printf '%s' "$hidpi_px" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("gdkUnscaledDpi")==96 and d.get("gdkWindowScalingFactor")==2 and d.get("xftDpi")==192); sys.exit(0 if ok else 1)' 2>/dev/null; then
            pass "xwayland hidpi: GTK3 unscaled DPI stays 96 (no double scaling)"
        else
            fail "xwayland hidpi: GTK3 unscaled DPI stays 96 (no double scaling) ($hidpi_px)"
        fi
    else
        fail "xwayland hidpi: headless boot (scale=2)"
        tail -20 "$HIDPI_LOG" 2>/dev/null || true
    fi

    # --- MISTY_XWAYLAND_HIDPI=off: scale=2 でも client scale は 1 のまま ---
    # off は「HiDPI scaling しない」= 従来の X11 client space (logical px) の
    # まま。出力scale=2 なら logical は 960x540 なので X screen も 960x540、
    # DPI は 96 のまま。
    if hidpi_boot 2 off; then
        hidpi_px=$(hidpi_probe)
        if printf '%s' "$hidpi_px" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("screenPx") or []; ok=(s==[960,540] and d.get("xftDpi")==96 and d.get("gdkUnscaledDpi")==96 and d.get("gdkWindowScalingFactor")==1); sys.exit(0 if ok else 1)' 2>/dev/null; then
            pass "xwayland hidpi: off keeps client scale 1"
        else
            fail "xwayland hidpi: off keeps client scale 1 ($hidpi_px)"
        fi
        hidpi_api=$(command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" \
            "http://127.0.0.1:$HIDPI_PORT/api/xwayland" 2>/dev/null || true)
        if printf '%s' "$hidpi_api" | python3 -c 'import json,sys; d=json.load(sys.stdin); ok=(d.get("hidpi")=="off" and d.get("clientScale")==1.0 and d.get("dpi")==96); sys.exit(0 if ok else 1)' 2>/dev/null; then
            pass "xwayland hidpi: api reports off / clientScale 1"
        else
            fail "xwayland hidpi: api reports off / clientScale 1 ($hidpi_api)"
        fi
    else
        fail "xwayland hidpi: headless boot (hidpi=off)"
        tail -20 "$HIDPI_LOG" 2>/dev/null || true
    fi
    hidpi_stop
    rm -f /tmp/misty-hidpi-scalechange-$$.log
else
    echo "SKIP: Xwayland/python3 or x11-hidpi-probe.py missing"
fi

echo "== session restore =="
stop_pid "$MISTY_PID"
sleep 1
SESSION_FILE="/tmp/misty-e2e-session-$$.json"
printf '%s\n' '{"activeWorkspace":2,"windows":[{"appId":"foot","title":"restored","cmd":"foot","argv":["foot","--title=misty-argv-restored"],"floating":{"x":210,"y":130,"w":460,"h":300},"minimized":false,"alwaysOnTop":false,"workspace":2}]}' > "$SESSION_FILE"
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_SESSION_RESTORE=1 MISTY_SESSION_FILE="$SESSION_FILE" \
    MISTY_CONFIG="$ROOT/examples/grid.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "session: compositor boot"; else fail "session: compositor boot"; fi
count=""
for _ in $(seq 1 75); do
    count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    [ "$count" = "1" ] && break
    sleep 0.2
done
sget() { curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c "import json,sys; d=json.load(sys.stdin); w=d[0] if d else {}; print($1)" 2>/dev/null; }
ok=""
for _ in $(seq 1 50); do
    ok=$(sget 'w.get("workspace")==2 and (w.get("floating") or {}).get("x")==210 and (w.get("floating") or {}).get("w")==460 and not w.get("hidden")')
    [ "$ok" = "True" ] && break
    sleep 0.2
done
if [ "$ok" = "True" ]; then pass "session: restores floating/workspace"; else fail "session: restores floating/workspace ($(sget 'w'))"; fi
# 起動argv (cmdだけでなく引数) が復元されていること。
# タイトルはシェルが上書きするため、復元窓のpidのcmdlineで確認する。
wpid=""
for _ in $(seq 1 50); do
    wpid=$(sget 'w.get("pid",0)')
    [ "$wpid" -gt 0 ] 2>/dev/null && break
    sleep 0.2
done
wcmdline=""
[ -r "/proc/$wpid/cmdline" ] && wcmdline=$(tr '\0' ' ' < "/proc/$wpid/cmdline")
case "$wcmdline" in
    *misty-argv-restored*) pass "session: restores argv" ;;
    *) fail "session: restores argv (pid=$wpid cmdline=$wcmdline)" ;;
esac
ws=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("workspace",-1))' 2>/dev/null)
if [ "$ws" = "2" ]; then pass "session: restores active workspace"; else fail "session: restores active workspace (ws=$ws)"; fi
rm -f "$SESSION_FILE"
unset MISTY_SESSION_RESTORE MISTY_SESSION_FILE

echo "== template check =="
cli_ver=$("$BIN" --version 2>/dev/null)
if echo "$cli_ver" | python3 -c 'import re,sys; sys.exit(0 if re.fullmatch(r"misty-compositor \d+\.\d+\.\d+", sys.stdin.read().strip()) else 1)' 2>/dev/null; then
    pass "cli: --version"
else
    fail "cli: --version ($cli_ver)"
fi
if "$BIN" --check-template alpha >/tmp/misty-check.log 2>&1; then
    pass "check-template fixture (search root)"
else
    fail "check-template fixture ($(cat /tmp/misty-check.log 2>/dev/null | head -n 2 | tr '\n' ' '))"
fi
# docs/templates.md contract: requires.api / requires.minVersion validation.
BAD_TPL_DIR=$(mktemp -d /tmp/misty-badtpl-XXXXXX)
printf 'Misty.log("info", "bad template");\n' >"$BAD_TPL_DIR/config.js"
printf '{"name":"badtpl","requires":{"api":2}}\n' >"$BAD_TPL_DIR/template.json"
if "$BIN" --check-template "$BAD_TPL_DIR/config.js" >/dev/null 2>&1; then
    fail "check-template rejects incompatible requires.api"
else
    pass "check-template rejects incompatible requires.api"
fi
rm -rf "$BAD_TPL_DIR"
badjs="$(mktemp /tmp/misty-bad-XXXXXX.js)"
printf 'Misty.nopeApi();\n' >"$badjs"
if "$BIN" --check-template "$badjs" >/dev/null 2>&1; then
    fail "check-template rejects unknown API"
else
    pass "check-template rejects unknown API"
fi
rm -f "$badjs"

echo "== ui pixel test =="
stop_pid "$MISTY_PID"
sleep 1
rm -f /tmp/misty-ui-test.png /tmp/misty-ui-test-custom.png
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_UI_TEST=1 MISTY_UI_TEST_HTML='<div style="width:64px;height:64px;background:#ff0000"></div>' "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
for _ in $(seq 1 60); do
    [ -s /tmp/misty-ui-test.png ] && [ -s /tmp/misty-ui-test-custom.png ] && break
    sleep 0.2
done
if [ -s /tmp/misty-ui-test.png ]; then pass "ui pixel test (png written)"; else fail "ui pixel test (png written)"; fi
pix=$(python3 - <<'PY' 2>/dev/null
import struct, sys
try:
    d = open('/tmp/misty-ui-test.png', 'rb').read()
except OSError:
    print('none'); sys.exit()
if d[:8] != b'\x89PNG\r\n\x1a\n':
    print('badsig'); sys.exit()
w, h = struct.unpack('>II', d[16:24])
print(f'{w}x{h}:{len(d)}')
PY
)
if echo "$pix" | grep -qE '^[0-9]+x[0-9]+:[0-9]{4,}$'; then pass "ui pixel test (png $pix)"; else fail "ui pixel test (png $pix)"; fi
if [ -s /tmp/misty-ui-test-custom.png ]; then pass "ui pixel test (custom png)"; else fail "ui pixel test (custom png)"; fi

echo "== overlay IME =="
# オーバーレイの <input> に外部IME (input-method-v2) の確定文字列が
# プロセス内 text-input-v3 クライアント経由で届くことを検証する。
stop_pid "$MISTY_PID"
sleep 1
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
IME_CONFIG="$(mktemp /tmp/misty-ime-XXXXXX.js)"
cat > "$IME_CONFIG" <<'JS'
Misty.setOverlay('<style>body{margin:0}#q{width:240px;height:40px;font-size:20px;background:#222;color:#fff}</style><input id="q" data-misty="q" placeholder="type here">');
globalThis.__misty_on_element = () => ({ handled: true });
JS
RUST_LOG=misty_compositor=debug MISTY_CONFIG="$IME_CONFIG" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
for _ in $(seq 1 50); do
    curl -sf --max-time 1 "$BASE/api/version" >/dev/null 2>&1 && break
    sleep 0.2
done
WAYLAND_DISPLAY="$SOCK" "$ROOT/target/debug/examples/fake-ime" >/tmp/misty-fake-ime.log 2>&1 &
IME_PID=$!
sleep 0.7
post -d '{"type":"pointer-motion","x":100,"y":20}' "$BASE/api/input" >/dev/null 2>&1
sleep 0.2
post -d '{"type":"pointer-button","button":272,"pressed":true,"x":100,"y":20}' "$BASE/api/input" >/dev/null 2>&1
for _ in $(seq 1 40); do
    grep -aq 'overlay IME apply: Commit' "$LOG" && break
    sleep 0.2
done
if grep -aq 'overlay IME apply: Commit' "$LOG"; then
    pass "overlay IME (external commit applied)"
else
    fail "overlay IME (external commit applied)"
fi
stop_pid "$IME_PID"
unset IME_PID
rm -f "$IME_CONFIG"
unset IME_CONFIG

echo "== unavailable IME keyboard grab isolation =="
# active IMEがkeyboard grabを保持した状態で、2つ目のIMEをunavailableにする。
# inertな2つ目もgrab resourceを作れるが、そのreleaseはactive IMEのgrabを
# 解除してはならない。release requestの後のroundtripをstateのbarrierにする。
GRAB_SOCK="wayland-misty-grab-$$-$RANDOM"
GRAB_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
GRAB_ACTIVE_STATE=$(mktemp /tmp/misty-grab-active-XXXXXX.json)
GRAB_SECOND_STATE=$(mktemp /tmp/misty-grab-second-XXXXXX.json)
GRAB_ACTIVE_LOG=$(mktemp /tmp/misty-grab-active-XXXXXX.log)
GRAB_SECOND_LOG=$(mktemp /tmp/misty-grab-second-XXXXXX.log)
GRAB_LOG=$(mktemp /tmp/misty-grab-compositor-XXXXXX.log)
rm -f "$GRAB_ACTIVE_STATE" "$GRAB_SECOND_STATE"
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_IME_CLIENTS="$FAKE_IME_BIN" MISTY_BRIDGE_INSECURE=1 \
    MISTY_SOCKET="$GRAB_SOCK" MISTY_BRIDGE_PORT="$GRAB_PORT" \
    "$BIN" >"$GRAB_LOG" 2>&1 &
GRAB_PID=$!
grab_booted=0
for _ in $(seq 1 100); do
    if curl -sf --max-time 1 "http://127.0.0.1:$GRAB_PORT/api/ime" >/dev/null 2>&1; then
        grab_booted=1
        break
    fi
    if ! kill -0 "$GRAB_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$grab_booted" -eq 1 ]; then
    pass "unavailable IME grab: headless boot"
else
    fail "unavailable IME grab: headless boot"
fi

if [ "$grab_booted" -eq 1 ]; then
    WAYLAND_DISPLAY="$GRAB_SOCK" FAKE_IME_GRAB_KEYBOARD=1 \
        FAKE_IME_STATE="$GRAB_ACTIVE_STATE" \
        "$FAKE_IME_BIN" >"$GRAB_ACTIVE_LOG" 2>&1 &
    GRAB_ACTIVE_PID=$!
    grab_active_ready=0
    for _ in $(seq 1 100); do
        grab_ime_status=$(curl -sf --max-time 1 "http://127.0.0.1:$GRAB_PORT/api/ime" 2>/dev/null || true)
        if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); s=json.loads(sys.argv[2]); ok=(d.get("grabRequested") is True and s.get("keyboard_grabbed") is True); sys.exit(0 if ok else 1)' "$GRAB_ACTIVE_STATE" "$grab_ime_status" 2>/dev/null; then
            grab_active_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$grab_active_ready" -eq 1 ]; then
        pass "unavailable IME grab: active IME owns keyboard grab"
    else
        fail "unavailable IME grab: active IME owns keyboard grab ($GRAB_ACTIVE_STATE / $grab_ime_status)"
    fi

    WAYLAND_DISPLAY="$GRAB_SOCK" FAKE_IME_GRAB_KEYBOARD=1 \
        FAKE_IME_RELEASE_GRAB_AFTER_UNAVAILABLE=1 \
        FAKE_IME_STATE="$GRAB_SECOND_STATE" \
        "$FAKE_IME_BIN" >"$GRAB_SECOND_LOG" 2>&1 &
    GRAB_SECOND_PID=$!
    grab_second_released=0
    for _ in $(seq 1 100); do
        if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); ok=(d.get("unavailable") is True and d.get("grabRequested") is True and d.get("grabReleased") is True); sys.exit(0 if ok else 1)' "$GRAB_SECOND_STATE" 2>/dev/null; then
            grab_second_released=1
            break
        fi
        sleep 0.05
    done
    grab_ime_status=$(curl -sf --max-time 1 "http://127.0.0.1:$GRAB_PORT/api/ime" 2>/dev/null || true)
    if [ "$grab_second_released" -eq 1 ] && \
        python3 -c 'import json,sys; s=json.loads(sys.argv[1]); ok=(s.get("keyboard_grabbed") is True); sys.exit(0 if ok else 1)' "$grab_ime_status" 2>/dev/null && \
        kill -0 "$GRAB_ACTIVE_PID" 2>/dev/null; then
        pass "unavailable IME grab: second IME release keeps active grab"
    else
        fail "unavailable IME grab: second IME release keeps active grab ($GRAB_SECOND_STATE / $grab_ime_status)"
        cat "$GRAB_SECOND_LOG" 2>/dev/null || true
    fi
else
    fail "unavailable IME grab: regression setup"
fi

stop_pid "${GRAB_ACTIVE_PID:-}"
GRAB_ACTIVE_PID=""
stop_pid "${GRAB_SECOND_PID:-}"
GRAB_SECOND_PID=""
stop_pid "${GRAB_PID:-}"
GRAB_PID=""
rm -f "$RUNTIME_DIR/$GRAB_SOCK" "$RUNTIME_DIR/$GRAB_SOCK.lock"

echo "== text-input focus lifecycle =="
# 同一connectionの2 text-input objectと2 XDG toplevelを実clientで作り、
# overlayへのtext-input route、application keyboard focus変更、overlay disable
# を通した.enter/.leaveの対称性とleave前pending stateの破棄を検証する。
LIFECYCLE_SOCK="wayland-misty-lifecycle-$$-$RANDOM"
LIFECYCLE_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
LIFECYCLE_BASE="http://127.0.0.1:$LIFECYCLE_PORT"
LIFECYCLE_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-lifecycle-$$-$RANDOM.sock"
LIFECYCLE_CONFIG=$(mktemp /tmp/misty-lifecycle-config-XXXXXX.js)
LIFECYCLE_STATE=$(mktemp /tmp/misty-lifecycle-state-XXXXXX.json)
LIFECYCLE_IME_STATE=$(mktemp /tmp/misty-lifecycle-ime-state-XXXXXX.json)
LIFECYCLE_TEXT_CONTROL=$(mktemp /tmp/misty-lifecycle-control-XXXXXX.txt)
LIFECYCLE_CLIENT_LOG=$(mktemp /tmp/misty-lifecycle-client-XXXXXX.log)
LIFECYCLE_IME_LOG=$(mktemp /tmp/misty-lifecycle-ime-XXXXXX.log)
LIFECYCLE_LOG=$(mktemp /tmp/misty-lifecycle-compositor-XXXXXX.log)
rm -f "$LIFECYCLE_STATE" "$LIFECYCLE_IME_STATE" "$LIFECYCLE_TEXT_CONTROL"
cat >"$LIFECYCLE_CONFIG" <<'JS'
Misty.setOverlay('<style>html,body{margin:0;width:100%;height:100%}#q{position:absolute;left:10px;top:10px;width:180px;height:30px}</style><input id="q" data-misty="q">');
JS
lifecycle_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
lifecycle_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$LIFECYCLE_CONFIG" MISTY_SOCKET="$LIFECYCLE_SOCK" \
    MISTY_BRIDGE_PORT="$LIFECYCLE_PORT" MISTY_BRIDGE_SOCK="$LIFECYCLE_BRIDGE_SOCK" \
    "$BIN" >"$LIFECYCLE_LOG" 2>&1 &
LIFECYCLE_PID=$!
lifecycle_booted=0
for _ in $(seq 1 100); do
    if lifecycle_get "$LIFECYCLE_BASE/api/outputs" >/dev/null 2>&1; then
        lifecycle_booted=1
        break
    fi
    if ! kill -0 "$LIFECYCLE_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$lifecycle_booted" -eq 1 ]; then
    pass "text-input lifecycle: headless boot"
else
    fail "text-input lifecycle: headless boot"
fi

if [ "$lifecycle_booted" -eq 1 ] && [ -x "$FAKE_TEXT_INPUT_LIFECYCLE_BIN" ]; then
    WAYLAND_DISPLAY="$LIFECYCLE_SOCK" FAKE_TEXT_INPUT_LIFECYCLE_STATE="$LIFECYCLE_STATE" \
        FAKE_TEXT_INPUT_LIFECYCLE_CONTROL="$LIFECYCLE_TEXT_CONTROL" \
        "$FAKE_TEXT_INPUT_LIFECYCLE_BIN" >"$LIFECYCLE_CLIENT_LOG" 2>&1 &
    LIFECYCLE_CLIENT_PID=$!
    lifecycle_ready=0
    for _ in $(seq 1 150); do
        if [ -f "$LIFECYCLE_STATE" ] && python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if d.get("ready") else 1)' "$LIFECYCLE_STATE" 2>/dev/null; then
            lifecycle_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$lifecycle_ready" -eq 1 ]; then
        # IME instance presence後、focused clientの全text-input objectへ
        # enterを送る必要がある。
        WAYLAND_DISPLAY="$LIFECYCLE_SOCK" FAKE_IME_STATE="$LIFECYCLE_IME_STATE" \
            "$FAKE_IME_BIN" >"$LIFECYCLE_IME_LOG" 2>&1 &
        LIFECYCLE_IME_PID=$!
        for _ in $(seq 1 150); do
            if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if d.get("enterCounts")==[1,1] else 1)' "$LIFECYCLE_STATE" 2>/dev/null; then
                break
            fi
            sleep 0.05
        done
    fi
    lifecycle_state=$(cat "$LIFECYCLE_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); ok=(d.get("enterCounts")==[1,1] and d.get("leaveCounts")==[0,0] and d.get("pendingSent") is True and d.get("committedAfterReenter") is False); sys.exit(0 if ok else 1)' "$lifecycle_state" 2>/dev/null; then
        pass "text-input lifecycle: every text-input object receives enter"
    else
        fail "text-input lifecycle: every text-input object receives enter ($lifecycle_state)"
    fi

    # overlay focusへrouteすると、旧clientの全text-input objectへleaveを送り、
    # internal clientだけ一个新的sessionを開始する。
    lifecycle_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' '(async () => { globalThis.__lifecycleFocus = await Misty.dom.focus("#q"); })()')
    lifecycle_post -d "$lifecycle_payload" "$LIFECYCLE_BASE/api/eval" >/dev/null
    for _ in $(seq 1 150); do
        lifecycle_state=$(cat "$LIFECYCLE_STATE" 2>/dev/null || true)
        if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); sys.exit(0 if d.get("leaveCounts")==[1,1] else 1)' "$lifecycle_state" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    # internal overlayのenable/commitがIMEへDoneへ到達したことも確認する。
    # このbaseline後のDoneを待つことで、re-enter後を確実に観測できる。
    for _ in $(seq 1 150); do
        lifecycle_ime_state=$(cat "$LIFECYCLE_IME_STATE" 2>/dev/null || true)
        if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); sys.exit(0 if d.get("doneCount",0)>=1 else 1)' "$lifecycle_ime_state" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); i=json.loads(sys.argv[2]); ok=(d.get("enterCounts")==[1,1] and d.get("leaveCounts")==[1,1] and i.get("doneCount",0)>=1); sys.exit(0 if ok else 1)' "$lifecycle_state" "$lifecycle_ime_state" 2>/dev/null; then
        pass "text-input lifecycle: overlay route leaves every old object"
    else
        fail "text-input lifecycle: overlay route leaves every old object ($lifecycle_state / $lifecycle_ime_state)"
    fi
    lifecycle_ime_done_baseline=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("doneCount",0))' "$LIFECYCLE_IME_STATE" 2>/dev/null || echo 0)

    # overlay active中はapplication keyboard focusを変更しても、route済み
    # text-input sessionはenter/leaveが増えない。focus requestが実際に別windowへ
    # 反映されたこともAPI状態から確認する。
    lifecycle_windows=$(lifecycle_get "$LIFECYCLE_BASE/api/windows")
    lifecycle_active_before=$(echo "$lifecycle_windows" | python3 -c 'import json,sys; w=json.load(sys.stdin); c=[x for x in w if str(x.get("appId","")).startswith("misty.fake.text-input-lifecycle.")]; a=[x.get("id") for x in c if x.get("active")]; print(a[0] if len(a)==1 else -1)' 2>/dev/null)
    lifecycle_window_id=$(echo "$lifecycle_windows" | python3 -c 'import json,sys; w=json.load(sys.stdin); c=[x for x in w if str(x.get("appId","")).startswith("misty.fake.text-input-lifecycle.")]; x=next((x for x in c if not x.get("active")), None); print(x.get("id",0) if x else 0)' 2>/dev/null)
    lifecycle_focus_changed=0
    if [ "${lifecycle_window_id:-0}" -gt 0 ] 2>/dev/null; then
        lifecycle_focus_payload=$(python3 -c 'import json,sys; print(json.dumps({"id":int(sys.argv[1])}))' "$lifecycle_window_id")
        lifecycle_post -d "$lifecycle_focus_payload" "$LIFECYCLE_BASE/api/focus" >/dev/null
        for _ in $(seq 1 100); do
            lifecycle_windows_after=$(lifecycle_get "$LIFECYCLE_BASE/api/windows")
            lifecycle_state_after=$(lifecycle_get "$LIFECYCLE_BASE/api/state")
            if python3 -c 'import json,sys; w=json.loads(sys.argv[1]); s=json.loads(sys.argv[2]); target=int(sys.argv[3]); ok=(any(int(x.get("id",-1))==target and x.get("active") is True for x in w) and s.get("activeWindow")==target); sys.exit(0 if ok else 1)' "$lifecycle_windows_after" "$lifecycle_state_after" "$lifecycle_window_id" 2>/dev/null; then
                lifecycle_focus_changed=1
                break
            fi
            sleep 0.05
        done
    fi
    lifecycle_state=$(cat "$LIFECYCLE_STATE" 2>/dev/null || true)
    if [ "$lifecycle_focus_changed" -eq 1 ] && python3 -c 'import json,sys; d=json.loads(sys.argv[1]); ok=(d.get("enterCounts")==[1,1] and d.get("leaveCounts")==[1,1]); sys.exit(0 if ok else 1)' "$lifecycle_state" 2>/dev/null; then
        pass "text-input lifecycle: app keyboard focus change keeps routed session"
    else
        fail "text-input lifecycle: app keyboard focus change keeps routed session (activeBefore=$lifecycle_active_before target=$lifecycle_window_id changed=$lifecycle_focus_changed / $lifecycle_state)"
    fi

    # overlay disableでapplication focusへ戻すと、全objectが再びenterへ
    # なる。leaveで破棄したpending surrounding textは新sessionへ継承しない。
    lifecycle_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' 'Misty.configure({overlay:false})')
    lifecycle_post -d "$lifecycle_payload" "$LIFECYCLE_BASE/api/eval" >/dev/null
    for _ in $(seq 1 150); do
        lifecycle_state=$(cat "$LIFECYCLE_STATE" 2>/dev/null || true)
        if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); sys.exit(0 if d.get("enterCounts")==[2,2] else 1)' "$lifecycle_state" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); ok=(d.get("enterCounts")==[2,2] and d.get("leaveCounts")==[1,1] and d.get("committedAfterReenter") is True); sys.exit(0 if ok else 1)' "$lifecycle_state" 2>/dev/null; then
        pass "text-input lifecycle: overlay disable re-enters every object"
    else
        fail "text-input lifecycle: overlay disable re-enters every object ($lifecycle_state)"
    fi
    # re-enter後のcommit固有のmarkerがIMEへ届き、その直後のDoneまで処理された
    # ことを必須にする。pending surroundingがclearされず再送されると、markerの
    # 前にstale markerが現れるためこのassertionも失敗する。
    for _ in $(seq 1 150); do
        lifecycle_ime_state=$(cat "$LIFECYCLE_IME_STATE" 2>/dev/null || true)
        if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); e=d.get("events") or []; m="surrounding:reenter-pending-surrounding"; ok=(m in e and e.index(m)+1<len(e) and str(e[e.index(m)+1]).startswith("done:") and d.get("doneCount",0)>int(sys.argv[2])); sys.exit(0 if ok else 1)' "$lifecycle_ime_state" "$lifecycle_ime_done_baseline" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); e=d.get("events") or []; texts=d.get("surroundingTexts") or []; m="surrounding:reenter-pending-surrounding"; ok=(m in e and e.index(m)+1<len(e) and str(e[e.index(m)+1]).startswith("done:") and d.get("doneCount",0)>int(sys.argv[2]) and "stale-pending-surrounding" not in texts); sys.exit(0 if ok else 1)' "$lifecycle_ime_state" "$lifecycle_ime_done_baseline" 2>/dev/null; then
        pass "text-input lifecycle: leave discards pending surrounding text"
    else
        fail "text-input lifecycle: leave discards pending surrounding text ($lifecycle_ime_state)"
        tail -n 30 "$LIFECYCLE_IME_LOG" 2>/dev/null || true
    fi

    # active text-input objectを破棄し、同じclientで代替objectを作る。
    # 破棄されたactive idが残ると、代替objectのenable/commitがdiscardされ、
    # IMEへDoneが届かなくなる。replacement固有のmarkerと直後のDoneを関連付ける
    # ことで、無関係な遅延Doneによるfalse positiveも防ぐ。
    lifecycle_ime_done_after_reenter=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("doneCount",0))' "$LIFECYCLE_IME_STATE" 2>/dev/null || echo 0)
    printf 'destroy-and-replace\n' >"$LIFECYCLE_TEXT_CONTROL"
    for _ in $(seq 1 150); do
        lifecycle_state=$(cat "$LIFECYCLE_STATE" 2>/dev/null || true)
        lifecycle_ime_state=$(cat "$LIFECYCLE_IME_STATE" 2>/dev/null || true)
        if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); i=json.loads(sys.argv[2]); e=i.get("events") or []; m="surrounding:replacement-pending-surrounding"; ok=(d.get("replacementCreated") is True and d.get("replacementCommitRequested") is True and d.get("replacementEnterCount",0)>=1 and m in e and e.index(m)+1<len(e) and str(e[e.index(m)+1]).startswith("done:") and i.get("doneCount",0)>int(sys.argv[3])); sys.exit(0 if ok else 1)' "$lifecycle_state" "$lifecycle_ime_state" "$lifecycle_ime_done_after_reenter" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); i=json.loads(sys.argv[2]); e=i.get("events") or []; m="surrounding:replacement-pending-surrounding"; ok=(d.get("replacementCreated") is True and d.get("replacementCommitRequested") is True and d.get("replacementEnterCount",0)>=1 and m in e and e.index(m)+1<len(e) and str(e[e.index(m)+1]).startswith("done:") and i.get("doneCount",0)>int(sys.argv[3])); sys.exit(0 if ok else 1)' "$lifecycle_state" "$lifecycle_ime_state" "$lifecycle_ime_done_after_reenter" 2>/dev/null; then
        pass "text-input lifecycle: replacement object can replace destroyed active input"
    else
        fail "text-input lifecycle: replacement object can replace destroyed active input ($lifecycle_state / $lifecycle_ime_state)"
    fi
else
    fail "text-input lifecycle: regression client became ready"
fi

stop_pid "${LIFECYCLE_CLIENT_PID:-}"
LIFECYCLE_CLIENT_PID=""
stop_pid "${LIFECYCLE_IME_PID:-}"
LIFECYCLE_IME_PID=""
stop_pid "${LIFECYCLE_PID:-}"
LIFECYCLE_PID=""
rm -f "$RUNTIME_DIR/$LIFECYCLE_SOCK" "$RUNTIME_DIR/$LIFECYCLE_SOCK.lock" "$LIFECYCLE_BRIDGE_SOCK"

echo "== virtual keyboard routing =="
# physical keyboardをexternal IMEのkeyboard grabが受け、Englishでは
# virtual-keyboardへ返す。focused sceneはvirtual keyを排他的に消費し、
# application wl_keyboardへは配送しない。scene focusが無ければ同じvirtual keyを
# application focusへfallbackさせ、press/releaseを各1回だけ配送する。
VK_SOCK="wayland-misty-vk-$$-$RANDOM"
VK_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
VK_BASE="http://127.0.0.1:$VK_PORT"
VK_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-vk-$$-$RANDOM.sock"
VK_CONFIG=$(mktemp /tmp/misty-vk-config-XXXXXX.js)
VK_IME_STATE=$(mktemp /tmp/misty-vk-ime-state-XXXXXX.json)
VK_APP_STATE=$(mktemp /tmp/misty-vk-app-state-XXXXXX.json)
VK_CONTROL=$(mktemp /tmp/misty-vk-control-XXXXXX.txt)
VK_LOG=$(mktemp /tmp/misty-vk-compositor-XXXXXX.log)
VK_IME_LOG=$(mktemp /tmp/misty-vk-ime-XXXXXX.log)
VK_APP_LOG=$(mktemp /tmp/misty-vk-app-XXXXXX.log)
rm -f "$VK_IME_STATE" "$VK_APP_STATE"
: >"$VK_CONTROL"
cat >"$VK_CONFIG" <<'JS'
(async () => {
  await Misty.configure({ overlay: true });
  // この節の検証窓は専用configで配置する (既定テンプレートの有無に依存しない)。
  globalThis.__misty_on_layout = (windows) => windows.map((w) => ({ id: w.id, x: 700, y: 500, w: 64, h: 64 }));
  Misty.on("window-opened", () => Misty.relayout());
  Misty.setOverlay('<style>html,body{margin:0;width:100%;height:100%}#q{position:absolute;left:10px;top:10px;width:300px;height:50px}</style><input id="q" data-misty="q">');
})();
JS
vk_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
vk_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$VK_CONFIG" MISTY_SOCKET="$VK_SOCK" MISTY_BRIDGE_PORT="$VK_PORT" \
    MISTY_BRIDGE_SOCK="$VK_BRIDGE_SOCK" MISTY_IME_CLIENTS="$FAKE_IME_BIN" \
    "$BIN" >"$VK_LOG" 2>&1 &
VK_PID=$!
vk_booted=0
for _ in $(seq 1 100); do
    if vk_get "$VK_BASE/api/outputs" >/dev/null 2>&1; then
        vk_booted=1
        break
    fi
    if ! kill -0 "$VK_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$vk_booted" -eq 1 ]; then
    pass "virtual keyboard routing: headless boot"
else
    fail "virtual keyboard routing: headless boot"
fi

if [ "$vk_booted" -eq 1 ] && [ -x "$FAKE_KEYBOARD_LISTENER_BIN" ]; then
    WAYLAND_DISPLAY="$VK_SOCK" FAKE_KEYBOARD_LISTENER_STATE="$VK_APP_STATE" \
        "$FAKE_KEYBOARD_LISTENER_BIN" >"$VK_APP_LOG" 2>&1 &
    VK_APP_PID=$!
    vk_app_ready=0
    for _ in $(seq 1 150); do
        if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if d.get("ready") is True and d.get("entered") is True else 1)' "$VK_APP_STATE" 2>/dev/null; then
            vk_app_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$vk_app_ready" -eq 1 ]; then
        pass "virtual keyboard routing: application listener has keyboard focus"
    else
        fail "virtual keyboard routing: application listener has keyboard focus"
    fi

    WAYLAND_DISPLAY="$VK_SOCK" FAKE_IME_VIRTUAL_KEYBOARD=1 FAKE_IME_GRAB_KEYBOARD=1 \
        FAKE_IME_AUTO_COMMIT=0 FAKE_IME_CONTROL="$VK_CONTROL" FAKE_IME_STATE="$VK_IME_STATE" \
        "$FAKE_IME_BIN" >"$VK_IME_LOG" 2>&1 &
    VK_IME_PID=$!
    vk_ime_ready=0
    for _ in $(seq 1 150); do
        if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); ok=(d.get("virtualKeyboardReady") is True and d.get("grabRequested") is True); sys.exit(0 if ok else 1)' "$VK_IME_STATE" 2>/dev/null; then
            vk_ime_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$vk_ime_ready" -eq 1 ]; then
        pass "virtual keyboard routing: external IME is active with keyboard grab"
    else
        fail "virtual keyboard routing: external IME is active with keyboard grab"
    fi

    # scene inputをfocusしても、application keyboard focusはlistener surfaceへ残す。
    vk_focus_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' '(async()=>{await Misty.dom.focus("#q")})()')
    vk_post -d "$vk_focus_payload" "$VK_BASE/api/eval" >/dev/null
    vk_scene_focused=0
    for _ in $(seq 1 150); do
        vk_state=$(vk_get "$VK_BASE/api/state")
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        if echo "$vk_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=(d.get("uiScenes") or [{}])[0]; i=d.get("overlayIme") or {}; sys.exit(0 if s.get("focused") is True and s.get("wantsKeyboard") is True and i.get("active") is True else 1)' 2>/dev/null && \
           python3 -c 'import json,sys; d=json.loads(sys.argv[1]); sys.exit(0 if d.get("active") is True and d.get("doneCount",0)>=1 else 1)' "$vk_ime_state" 2>/dev/null; then
            vk_scene_focused=1
            break
        fi
        sleep 0.05
    done
    if [ "$vk_scene_focused" -eq 1 ]; then
        pass "virtual keyboard routing: scene input receives global focus and activates IME"
    else
        fail "virtual keyboard routing: scene input receives global focus and activates IME ($vk_state / $vk_ime_state)"
    fi

    # English physical AはIME grab → virtual A → focused sceneへ一度だけ入る。
    vk_post -d '{"type":"key","code":38,"pressed":true,"forward":true}' "$VK_BASE/api/input" >/dev/null
    for _ in $(seq 1 150); do
        if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if d.get("virtualKeyPresses")==1 else 1)' "$VK_IME_STATE" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_post -d '{"type":"key","code":38,"pressed":false,"forward":true}' "$VK_BASE/api/input" >/dev/null
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_state=$(vk_get "$VK_BASE/api/state")
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); d=json.loads(sys.argv[2]); s=(d.get("uiScenes") or [{}])[0]; t=i.get("surroundingTexts") or []; sys.exit(0 if i.get("virtualKeyPresses")==1 and i.get("virtualKeyReleases")==1 and t[-1:]==["a"] and s.get("focusedTextLen")==1 else 1)' "$vk_ime_state" "$vk_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); s=(d.get("uiScenes") or [{}])[0]; t=i.get("surroundingTexts") or []; ok=(i.get("virtualKeyPresses")==1 and i.get("virtualKeyReleases")==1 and t[-1:]==["a"] and s.get("focusedTextLen")==1 and a.get("keyPresses")==0 and a.get("keyReleases")==0); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" "$vk_state" 2>/dev/null; then
        pass "virtual keyboard routing: focused scene consumes English virtual key once"
    else
        fail "virtual keyboard routing: focused scene consumes English virtual key once ($vk_ime_state / $vk_app_state / $vk_state)"
    fi

    # Shift modifierを含むvirtual keyもscene contentへ反映し、applicationへは漏らさない。
    printf '{"id":1,"command":"shift-a"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_state=$(vk_get "$VK_BASE/api/state")
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); d=json.loads(sys.argv[2]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; sys.exit(0 if i.get("virtualKeyPresses")==3 and i.get("virtualKeyReleases")==3 and t[-1:]==["aA"] and s.get("focusedTextLen")==2 else 1)' "$vk_ime_state" "$vk_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; ok=(i.get("virtualKeyPresses")==3 and i.get("virtualKeyReleases")==3 and t[-1:]==["aA"] and s.get("focusedTextLen")==2 and a.get("keyPresses")==0 and a.get("keyReleases")==0); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" "$vk_state" 2>/dev/null; then
        pass "virtual keyboard routing: Shift virtual key updates focused scene once"
    else
        fail "virtual keyboard routing: Shift virtual key updates focused scene once ($vk_ime_state / $vk_app_state / $vk_state)"
    fi

    # 同一timestampのrelease/press対はlogical inputの境界になる。Fcitx 5.1.23の
    # auto-repeat tickと同じ形なのでpressごとに1文字入り、releaseはsceneへ
    # 渡さずapplicationへも漏らさない。
    printf '{"id":2,"command":"virtual-a-burst"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_state=$(vk_get "$VK_BASE/api/state")
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); d=json.loads(sys.argv[2]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; sys.exit(0 if i.get("virtualKeyPresses")==5 and i.get("virtualKeyReleases")==6 and t[-1:]==["aAaa"] and s.get("focusedTextLen")==4 else 1)' "$vk_ime_state" "$vk_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; ok=(i.get("virtualKeyPresses")==5 and i.get("virtualKeyReleases")==6 and t[-1:]==["aAaa"] and s.get("focusedTextLen")==4 and a.get("keyPresses")==0 and a.get("keyReleases")==0); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" "$vk_state" 2>/dev/null; then
        pass "virtual keyboard routing: release/press pairs insert one character each and leak no release"
    else
        fail "virtual keyboard routing: release/press pairs insert one character each and leak no release ($vk_ime_state / $vk_app_state / $vk_state)"
    fi

    # Fcitx 5.1.23のauto-repeat実装 (press -> (release, press) x N -> 最終release) を
    # 再現する。repeat tickごとに1文字入るため、long pressが複数文字になる。
    printf '{"id":3,"command":"virtual-a-fcitx-repeat"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_state=$(vk_get "$VK_BASE/api/state")
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); d=json.loads(sys.argv[2]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; sys.exit(0 if i.get("virtualKeyPresses")==9 and i.get("virtualKeyReleases")==10 and t[-1:]==["aAaaaaaa"] and s.get("focusedTextLen")==8 else 1)' "$vk_ime_state" "$vk_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; ok=(i.get("virtualKeyPresses")==9 and i.get("virtualKeyReleases")==10 and t[-1:]==["aAaaaaaa"] and s.get("focusedTextLen")==8 and a.get("keyPresses")==0 and a.get("keyReleases")==0); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" "$vk_state" 2>/dev/null; then
        pass "virtual keyboard routing: fcitx auto-repeat inserts one character per repeat"
    else
        fail "virtual keyboard routing: fcitx auto-repeat inserts one character per repeat ($vk_ime_state / $vk_app_state / $vk_state)"
    fi

    # IMEがkeyを消費した経路 (日本語preedit中のrepeat) はpress無くreleaseだけ
    # を送る。そのreleaseはapplication listenerへ漏らさない。
    printf '{"id":4,"command":"virtual-a-ime-consumed"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_state=$(vk_get "$VK_BASE/api/state")
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); d=json.loads(sys.argv[2]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; sys.exit(0 if i.get("virtualKeyPresses")==9 and i.get("virtualKeyReleases")==13 and t[-1:]==["aAaaaaaa"] and s.get("focusedTextLen")==8 else 1)' "$vk_ime_state" "$vk_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; ok=(i.get("virtualKeyPresses")==9 and i.get("virtualKeyReleases")==13 and t[-1:]==["aAaaaaaa"] and s.get("focusedTextLen")==8 and a.get("keyPresses")==0 and a.get("keyReleases")==0); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" "$vk_state" 2>/dev/null; then
        pass "virtual keyboard routing: ime-consumed releases never leak to application"
    else
        fail "virtual keyboard routing: ime-consumed releases never leak to application ($vk_ime_state / $vk_app_state / $vk_state)"
    fi

    # timestampが異なるpressは別のlogical inputとして残す。keyboard repeat相当の
    # 複数文字入力を抑制しない。
    printf '{"id":5,"command":"virtual-a-repeat"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_state=$(vk_get "$VK_BASE/api/state")
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); d=json.loads(sys.argv[2]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; sys.exit(0 if i.get("virtualKeyPresses")==12 and i.get("virtualKeyReleases")==14 and t[-1:]==["aAaaaaaaaaa"] and s.get("focusedTextLen")==11 else 1)' "$vk_ime_state" "$vk_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; ok=(i.get("virtualKeyPresses")==12 and i.get("virtualKeyReleases")==14 and t[-1:]==["aAaaaaaaaaa"] and s.get("focusedTextLen")==11 and a.get("keyPresses")==0 and a.get("keyReleases")==0); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" "$vk_state" 2>/dev/null; then
        pass "virtual keyboard routing: distinct timestamp presses preserve key repeat"
    else
        fail "virtual keyboard routing: distinct timestamp presses preserve key repeat ($vk_ime_state / $vk_app_state / $vk_state)"
    fi

    # 1つのlogical input後に余分なreleaseが複数来ても、scene consumerの
    # releaseをapplication listenerへ漏らさない。
    printf '{"id":6,"command":"virtual-a-multiple-release"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_state=$(vk_get "$VK_BASE/api/state")
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); d=json.loads(sys.argv[2]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; sys.exit(0 if i.get("virtualKeyPresses")==13 and i.get("virtualKeyReleases")==17 and t[-1:]==["aAaaaaaaaaaa"] and s.get("focusedTextLen")==12 else 1)' "$vk_ime_state" "$vk_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; ok=(i.get("virtualKeyPresses")==13 and i.get("virtualKeyReleases")==17 and t[-1:]==["aAaaaaaaaaaa"] and s.get("focusedTextLen")==12 and a.get("keyPresses")==0 and a.get("keyReleases")==0); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" "$vk_state" 2>/dev/null; then
        pass "virtual keyboard routing: extra releases never leak from a scene-consumed key"
    else
        fail "virtual keyboard routing: extra releases never leak from a scene-consumed key ($vk_ime_state / $vk_app_state / $vk_state)"
    fi

    # Japanese physical Aはvirtual keyではなくcommitを1回生成する。releaseは
    # commit/surrounding/scene contentを増やさない。
    printf '{"id":7,"command":"mode","mode":"japanese"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if d.get("mode")=="japanese" else 1)' "$VK_IME_STATE" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_post -d '{"type":"key","code":38,"pressed":true,"forward":true}' "$VK_BASE/api/input" >/dev/null
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_state=$(vk_get "$VK_BASE/api/state")
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); d=json.loads(sys.argv[2]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; sys.exit(0 if i.get("commits")==["日"] and t[-1:]==["aAaaaaaaaaaa日"] and s.get("focusedTextLen")==15 else 1)' "$vk_ime_state" "$vk_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_japanese_len=$(echo "$vk_state" | python3 -c 'import json,sys; print((json.load(sys.stdin).get("uiScenes") or [{}])[0].get("focusedTextLen"))' 2>/dev/null || true)
    vk_post -d '{"type":"key","code":38,"pressed":false,"forward":true}' "$VK_BASE/api/input" >/dev/null
    sleep 0.3
    vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
    vk_state=$(vk_get "$VK_BASE/api/state")
    vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); before=int(sys.argv[4]); t=i.get("surroundingTexts") or []; s=(d.get("uiScenes") or [{}])[0]; ok=(i.get("commits")==["日"] and i.get("virtualKeyPresses")==13 and i.get("virtualKeyReleases")==17 and t[-1:]==["aAaaaaaaaaaa日"] and s.get("focusedTextLen")==before and a.get("keyPresses")==0 and a.get("keyReleases")==0); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" "$vk_state" "${vk_japanese_len:-0}" 2>/dev/null; then
        pass "virtual keyboard routing: Japanese commit is applied once and release adds no text"
    else
        fail "virtual keyboard routing: Japanese commit is applied once and release adds no text ($vk_ime_state / $vk_app_state / $vk_state / len=$vk_japanese_len)"
    fi

    # focused inputをsource差し替えで失うと、application keyboard focusは保持した
    # ままscene focusだけを解除する。この状態ではvirtual keyがapplicationへfallbackする。
    printf '{"id":8,"command":"mode","mode":"english"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if d.get("mode")=="english" else 1)' "$VK_IME_STATE" 2>/dev/null; then break; fi
        sleep 0.05
    done
    vk_replace_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' 'Misty.setOverlay("<div>fallback</div>")')
    vk_post -d "$vk_replace_payload" "$VK_BASE/api/eval" >/dev/null
    vk_unfocused=0
    for _ in $(seq 1 150); do
        vk_state=$(vk_get "$VK_BASE/api/state")
        vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
        if echo "$vk_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=(d.get("uiScenes") or [{}])[0]; i=d.get("overlayIme") or {}; sys.exit(0 if s.get("focused") is False and s.get("wantsKeyboard") is False and i.get("active") is False else 1)' 2>/dev/null && \
           python3 -c 'import json,sys; d=json.loads(sys.argv[1]); sys.exit(0 if d.get("entered") is True and d.get("keyPresses")==0 and d.get("keyReleases")==0 else 1)' "$vk_app_state" 2>/dev/null; then
            vk_unfocused=1
            break
        fi
        sleep 0.05
    done
    if [ "$vk_unfocused" -eq 1 ]; then
        pass "virtual keyboard routing: source replacement removes only scene focus"
    else
        fail "virtual keyboard routing: source replacement removes only scene focus ($vk_state / $vk_app_state)"
    fi

    # fallback側でも同じburstからapplication listenerへ届くのはlogical input
    # ごとのpress/release各1回だけ。logical inputの境界はpress/releaseの対
    # なので、burst内のrelease/press対は2つのlogical inputとして届く。
    # 余分なreleaseはlistenerへ出さない。
    printf '{"id":9,"command":"virtual-a-burst"}\n' >"$VK_CONTROL"
    for _ in $(seq 1 150); do
        vk_ime_state=$(cat "$VK_IME_STATE" 2>/dev/null || true)
        vk_app_state=$(cat "$VK_APP_STATE" 2>/dev/null || true)
        if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); keys=a.get("keys") or []; ok=(i.get("virtualKeyPresses")==15 and i.get("virtualKeyReleases")==20 and a.get("keyPresses")==2 and a.get("keyReleases")==2 and len(keys)==4 and all(keys[n].get("key")==30 for n in range(4)) and keys[0].get("pressed") is True and keys[1].get("pressed") is False and keys[2].get("pressed") is True and keys[3].get("pressed") is False); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" 2>/dev/null; then break; fi
        sleep 0.05
    done
    if python3 -c 'import json,sys; i=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); keys=a.get("keys") or []; ok=(i.get("virtualKeyPresses")==15 and i.get("virtualKeyReleases")==20 and a.get("keyPresses")==2 and a.get("keyReleases")==2 and len(keys)==4 and all(keys[n].get("key")==30 for n in range(4)) and keys[0].get("pressed") is True and keys[1].get("pressed") is False and keys[2].get("pressed") is True and keys[3].get("pressed") is False); sys.exit(0 if ok else 1)' "$vk_ime_state" "$vk_app_state" 2>/dev/null; then
        pass "virtual keyboard routing: unfocused burst falls back to application once per logical input"
    else
        fail "virtual keyboard routing: unfocused burst falls back to application once per logical input ($vk_ime_state / $vk_app_state)"
    fi

    # scene UIのinteractive要素をpointerでclickしても、application keyboard focusは
    # blurしない。実機の2画面構成では、windowのない出力のoverlay clickがこれに当たる。
    # 背景blurでfallback先を失うと、focus解除後のfallbackが成立しなくなる。
    vk_before_click_app=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    vk_restore_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' 'Misty.setOverlay("<style>html,body{margin:0;width:100%;height:100%}#q{position:absolute;left:10px;top:10px;width:300px;height:50px}</style><input id=\"q\" data-misty=\"q\">")')
    vk_post -d "$vk_restore_payload" "$VK_BASE/api/eval" >/dev/null
    # input documentの存在を確定させてからclickする (click対象がinteractive要素である保証)。
    vk_focus_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' '(async()=>{await Misty.dom.focus("#q")})()')
    vk_post -d "$vk_focus_payload" "$VK_BASE/api/eval" >/dev/null
    for _ in $(seq 1 150); do
        vk_state=$(vk_get "$VK_BASE/api/state")
        if echo "$vk_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=(d.get("uiScenes") or [{}])[0]; sys.exit(0 if s.get("focused") is True else 1)' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    # click点はinput内 (かつwindow外) を選ぶ。window上のclickはbackground blurの
    # 対象外なので、テスト条件を満たす点だけを自動選択する。
    vk_windows=$(vk_get "$VK_BASE/api/windows")
    vk_click_point=$(printf '%s' "$vk_windows" | python3 -c '
import json,sys
try:
    wins = json.loads(sys.stdin.read() or "[]")
except Exception:
    wins = []
for y in (25, 35, 45, 15):
    for x in (20, 40, 60, 80, 100, 120, 140, 160, 180, 200, 220, 240, 260, 280, 300):
        if not any(w.get("x", 0) <= x < w.get("x", 0) + w.get("w", 0) and w.get("y", 0) <= y < w.get("y", 0) + w.get("h", 0) for w in wins):
            print(f"{x} {y}")
            raise SystemExit(0)
raise SystemExit(1)
' 2>/dev/null || true)
    if [ -n "$vk_click_point" ]; then
        vk_click_x=${vk_click_point% *}
        vk_click_y=${vk_click_point#* }
        vk_post -d "{\"type\":\"pointer-motion\",\"x\":$vk_click_x,\"y\":$vk_click_y}" "$VK_BASE/api/input" >/dev/null
        vk_post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":true,\"x\":$vk_click_x,\"y\":$vk_click_y}" "$VK_BASE/api/input" >/dev/null
        vk_post -d "{\"type\":\"pointer-button\",\"button\":272,\"pressed\":false,\"x\":$vk_click_x,\"y\":$vk_click_y}" "$VK_BASE/api/input" >/dev/null
        sleep 0.3
    fi
    vk_click_state=$(vk_get "$VK_BASE/api/state")
    vk_click_app=$(cat "$VK_APP_STATE" 2>/dev/null || true)
    if python3 -c 'import json,sys; a=json.loads(sys.argv[1]); b=json.loads(sys.argv[2]); d=json.loads(sys.argv[3]); s=(d.get("uiScenes") or [{}])[0]; ok=(bool(sys.argv[4]) and a.get("entered") is True and b.get("entered") is True and a.get("keyPresses")==b.get("keyPresses") and a.get("keyReleases")==b.get("keyReleases") and s.get("focused") is True and s.get("wantsKeyboard") is True); sys.exit(0 if ok else 1)' "$vk_before_click_app" "$vk_click_app" "$vk_click_state" "${vk_click_point:-}" 2>/dev/null; then
        pass "virtual keyboard routing: scene UI click keeps application keyboard focus"
    else
        fail "virtual keyboard routing: scene UI click keeps application keyboard focus ($vk_before_click_app / $vk_click_app / $vk_click_state / point=$vk_click_point)"
    fi
else
    fail "virtual keyboard routing: regression clients became ready"
fi

stop_pid "${VK_APP_PID:-}"
VK_APP_PID=""
stop_pid "${VK_IME_PID:-}"
VK_IME_PID=""
stop_pid "${VK_PID:-}"
VK_PID=""
rm -f "$RUNTIME_DIR/$VK_SOCK" "$RUNTIME_DIR/$VK_SOCK.lock" "$VK_BRIDGE_SOCK"

echo "== Misty.dom / JS API =="
# `Misty.dom.*` は Promise<boolean> を返す:
#   true  = セレクタ一致 かつ 変化あり
#   false = セレクタ不一致 / 変化なし
# 適用はメインループで行うため、結果は次のフレームで確定する。
stop_pid "$MISTY_PID"
sleep 1
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
DOM_CONFIG="$(mktemp /tmp/misty-dom-XXXXXX.js)"
DOM_PROBE="$(mktemp /tmp/misty-dom-probe-XXXXXX.js)"
cat > "$DOM_CONFIG" <<'JS'
Misty.setOverlay('<style>body{margin:0}#e2e-dom-test{width:120px;height:40px;background:#222;color:#fff}</style><div id="e2e-dom-test">hello</div>');
JS
# 結果はグローバルへ保存し、別のevalで読み出す (evalはPromiseをawaitできないため)。
cat > "$DOM_PROBE" <<'JS'
(async () => {
  let matched = false;
  // オーバーレイの描画待ち (初回フレームで文書が作られる)。
  for (let i = 0; i < 50; i++) {
    matched = await Misty.dom.setText("#e2e-dom-test", "changed");
    if (matched) break;
    await Misty.sleep(100);
  }
  globalThis.__domprobe = {
    matched: matched,
    missing: await Misty.dom.setText("#e2e-missing", "x"),
    add: await Misty.dom.addClass("#e2e-dom-test", "c1"),
    addAgain: await Misty.dom.addClass("#e2e-dom-test", "c1"),
    remove: await Misty.dom.removeClass("#e2e-dom-test", "c1"),
    style: await Misty.dom.setStyle("#e2e-dom-test", "color", "#ff0000"),
  };
})()
JS
MISTY_CONFIG="$DOM_CONFIG" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
for _ in $(seq 1 50); do
    curl -sf --max-time 1 "$BASE/api/version" >/dev/null 2>&1 && break
    sleep 0.2
done
payload=$(python3 -c 'import json,sys; print(json.dumps({"code": sys.stdin.read()}))' < "$DOM_PROBE")
post -d "$payload" "$BASE/api/eval" >/dev/null 2>&1
probe=""
for _ in $(seq 1 40); do
    probe=$(post -d '{"code":"globalThis.__domprobe ?? null"}' "$BASE/api/eval" 2>/dev/null)
    case "$probe" in *'"matched"'*) break ;; esac
    sleep 0.2
done
if echo "$probe" | python3 -c 'import json,sys; d=json.load(sys.stdin); r=d.get("result") or {}; ok=(r.get("matched") is True and r.get("missing") is False and r.get("add") is True and r.get("addAgain") is False and r.get("remove") is True and r.get("style") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "Misty.dom API (Promise<boolean>: match/change)"
else
    fail "Misty.dom API (Promise<boolean>: match/change) ($probe)"
fi
# `Misty.env()` は未設定なら null (空文字ではない)。
envres=$(post -d '{"code":"[Misty.env(\"MISTY_E2E_UNSET_VAR_12345\"), Misty.env(\"MISTY_SOCKET\")]"}' "$BASE/api/eval" 2>/dev/null)
if echo "$envres" | python3 -c 'import json,sys; d=json.load(sys.stdin); r=d.get("result"); sys.exit(0 if isinstance(r,list) and len(r)==2 and r[0] is None and isinstance(r[1],str) and r[1] else 1)' 2>/dev/null; then
    pass "Misty.env (unset=null, set=value)"
else
    fail "Misty.env (unset=null, set=value) ($envres)"
fi
# `Misty.log(level, ...args)` はlevelを反映し、可変引数を連結する。
post -d '{"code":"Misty.log(\"warn\",\"e2e-log-level\",\"joined\")"}' "$BASE/api/eval" >/dev/null 2>&1
if wait_log 'WARN.*e2e-log-level joined'; then
    pass "Misty.log (level + variadic args)"
else
    fail "Misty.log (level + variadic args)"
fi
rm -f "$DOM_CONFIG" "$DOM_PROBE"
unset DOM_CONFIG DOM_PROBE

echo "== frame pixel regression =="
# 背景+方眼のみの決定的なシーンを grim で取得し golden と比較する。
# UIテストのオーバーレイ等が残らないよう、素の設定で起動し直す。
# golden 更新: UPDATE_GOLDEN=1 ./tests/e2e.sh
stop_pid "$MISTY_PID"
sleep 1
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
"$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
for _ in $(seq 1 50); do
    curl -sf --max-time 1 "$BASE/api/version" >/dev/null 2>&1 && break
    sleep 0.2
done
cfg=$(post -d '{"overlay":false,"cursor":false,"grid":{"show":true,"stepX":64,"stepY":64,"color":"#e6e6e6","alpha":0.5}}' "$BASE/api/configure" 2>/dev/null)
# 出力サイズ (グリッド描画領域) が確定してから比較する。
wait_output_stable
golden_frame="$ROOT/tests/golden/frame_grid_192x128.ppm"
# グリッド線が実際に写るまでキャプチャを再試行する (反映タイミング揺れ対策)。
# 描画途中のフレーム (partial render) を掴んでも flaky にならないよう、
# golden と一致するフレームを撮れるまで再試行する。
rm -f /tmp/misty-frame.ppm
frame_res=""
for _ in $(seq 1 20); do
    rm -f /tmp/misty-frame.ppm
    WAYLAND_DISPLAY="$SOCK" grim -g "128,128 192x128" -t ppm /tmp/misty-frame.ppm >/dev/null 2>&1 || true
    if [ -s /tmp/misty-frame.ppm ]; then
        frame_res=$(GOT=/tmp/misty-frame.ppm WANT="$golden_frame" python3 - <<'PYEOF' 2>/dev/null
import os, sys

def read_ppm(path):
    data = open(path, 'rb').read()
    if not data.startswith(b'P6'):
        raise ValueError('not p6')
    pos = 2
    vals = []
    while len(vals) < 3:
        while pos < len(data) and data[pos:pos+1].isspace():
            pos += 1
        if data[pos:pos+1] == b'#':
            while data[pos:pos+1] != b'\n':
                pos += 1
            continue
        start = pos
        while pos < len(data) and not data[pos:pos+1].isspace():
            pos += 1
        vals.append(int(data[start:pos]))
    pos += 1
    w, h, maxv = vals
    if maxv != 255:
        raise ValueError('maxv')
    px = data[pos:pos + w*h*3]
    if len(px) != w*h*3:
        raise ValueError('short')
    return w, h, px

try:
    gw, gh, got = read_ppm(os.environ['GOT'])
    ww, wh, want = read_ppm(os.environ['WANT'])
except Exception as e:
    print(f'error:{e}')
    sys.exit(0)
if (gw, gh) != (ww, wh):
    print(f'size:{gw}x{gh}!={ww}x{wh}')
    sys.exit(0)
n = len(got)
tot = sum(abs(a-b) for a, b in zip(got, want))
mean = tot / n
bad = sum(1 for i in range(0, n, 3) if max(abs(got[i+j]-want[i+j]) for j in range(3)) > 32)
ratio = bad / (gw*gh)
ok = mean <= 2.0 and ratio <= 0.005
print(f'{"ok" if ok else "ng"}:{gw}x{gh}:mean={mean:.2f}:bad={bad}({ratio*100:.2f}%)')
PYEOF
)
        # golden更新時は比較しない (1枚で上書きする)。
        [ "${UPDATE_GOLDEN:-0}" = "1" ] && break
        case "$frame_res" in
            ok:*) break ;;
        esac
    fi
    post -d '{"overlay":false,"cursor":false,"grid":{"show":true,"stepX":64,"stepY":64,"color":"#e6e6e6","alpha":0.5}}' "$BASE/api/configure" >/dev/null 2>&1
    sleep 0.25
done
if [ "${UPDATE_GOLDEN:-0}" = "1" ]; then
    if [ -s /tmp/misty-frame.ppm ]; then
        cp -f /tmp/misty-frame.ppm "$golden_frame"
        pass "frame pixel regression (golden updated)"
    else
        fail "frame pixel regression (ppm missing, configure=$cfg)"
    fi
else
    case "$frame_res" in
        ok:*) pass "frame pixel regression ($frame_res)" ;;
        *) fail "frame pixel regression (${frame_res:-no-result}, configure=$cfg)" ;;
    esac
fi

stop_pid "$MISTY_PID"
sleep 1

echo "== surface tree draw order =="
# XDG root + child subsurface + overlay subsurfaceを実ピクセルで描画し、
# surface tree group内のbottom-to-top順 (root < child < overlay) を確認する。
# 旧実装はrootを最後に描くため、child/overlayがrootへ隠される。
ORDER_CONFIG="$(mktemp /tmp/misty-surface-order.XXXXXX.js)"
ORDER_STATE="/tmp/misty-surface-order-$$-$RANDOM.state"
ORDER_LOG="/tmp/misty-surface-order-$$-$RANDOM.log"
ORDER_PPM="/tmp/misty-surface-order-$$-$RANDOM.ppm"
ORDER_CLIENT_PID=""
cat >"$ORDER_CONFIG" <<'ORDER_JS'
Misty.configure({overlay:false,cursor:false,effects:{enabled:false}});
globalThis.__misty_on_layout = (windows) => windows.map((w) => ({
  id: w.id, x: 0, y: 0, w: 800, h: 600, z: 0
}));
ORDER_JS
rm -f "$ORDER_STATE" "$ORDER_LOG" "$ORDER_PPM"
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"
MISTY_CONFIG="$ORDER_CONFIG" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
order_booted=0
for _ in $(seq 1 125); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then
        order_booted=1
        break
    fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
if [ "$order_booted" -eq 1 ] && [ -x "$FAKE_POINTER_LEAF_BIN" ]; then
    WAYLAND_DISPLAY="$SOCK" FAKE_POINTER_LEAF_STATE="$ORDER_STATE" \
    FAKE_POINTER_LEAF_TIMEOUT_SECONDS=30 FAKE_POINTER_LEAF_HOLD_SECONDS=20 \
        "$FAKE_POINTER_LEAF_BIN" >"$ORDER_LOG" 2>&1 &
    ORDER_CLIENT_PID=$!
    order_client_ready=0
    for _ in $(seq 1 200); do
        if [ -f "$ORDER_STATE" ] && grep -q '"configured": true' "$ORDER_STATE"; then
            order_client_ready=1
            break
        fi
        sleep 0.05
    done
    order_window_ready=0
    if [ "$order_client_ready" -eq 1 ]; then
        for _ in $(seq 1 100); do
            order_window=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | \
                python3 -c 'import json,sys; d=json.load(sys.stdin); print("1" if any((not w.get("hidden")) and int(w.get("w",0))==800 and int(w.get("h",0))==600 for w in d) else "0")' 2>/dev/null || true)
            if [ "$order_window" = "1" ]; then
                order_window_ready=1
                break
            fi
            sleep 0.05
        done
    fi
    if [ "$order_client_ready" -eq 1 ] && [ "$order_window_ready" -eq 1 ]; then
        sleep 0.3
        order_capture=0
        if timeout 10s env WAYLAND_DISPLAY="$SOCK" grim \
            -g "0,0 800x600" -t ppm "$ORDER_PPM" >/dev/null 2>&1 && [ -s "$ORDER_PPM" ]; then
            order_capture=1
        fi
        if [ "$order_capture" -eq 1 ]; then
            order_result=$(ORDER_PPM="$ORDER_PPM" ORDER_STATE="$ORDER_STATE" python3 - <<'PYEOF' 2>/dev/null
import json
import os
import sys

def read_ppm(path):
    data = open(path, 'rb').read()
    if not data.startswith(b'P6'):
        raise ValueError('not p6')
    pos = 2
    values = []
    while len(values) < 3:
        while pos < len(data) and data[pos:pos+1].isspace():
            pos += 1
        if data[pos:pos+1] == b'#':
            while data[pos:pos+1] != b'\n':
                pos += 1
            continue
        start = pos
        while pos < len(data) and not data[pos:pos+1].isspace():
            pos += 1
        values.append(int(data[start:pos]))
    pos += 1
    width, height, max_value = values
    if max_value != 255:
        raise ValueError('max value')
    pixels = data[pos:pos + width * height * 3]
    if len(pixels) != width * height * 3:
        raise ValueError('short pixels')
    return width, height, pixels

try:
    width, height, pixels = read_ppm(os.environ['ORDER_PPM'])
    state = json.load(open(os.environ['ORDER_STATE']))
    root = tuple(state['root_color'][:3])
    child = tuple(state['child_color'][:3])
    overlay = tuple(state['overlay_color'][:3])
    if (width, height) != (800, 600):
        raise ValueError(f'size {width}x{height}')
    samples = [(50, 50, root), (120, 120, child), (275, 275, overlay)]
    actual = []
    for x, y, expected in samples:
        offset = (y * width + x) * 3
        got = tuple(pixels[offset:offset+3])
        actual.append(got)
        if got != expected:
            raise ValueError(f'({x},{y}) {got} != {expected}')
except Exception as error:
    print(f'error:{error}')
    sys.exit(0)
print('ok:root<child<overlay')
PYEOF
)
            case "$order_result" in
                ok:*) pass "surface tree pixel order ($order_result)" ;;
                *) fail "surface tree pixel order (${order_result:-no-result})" ;;
            esac
        else
            fail "surface tree pixel order (grim capture failed)"
        fi
    else
        fail "surface tree pixel order (client/window not ready)"
        cat "$ORDER_STATE" 2>/dev/null || true
        cat "$ORDER_LOG" 2>/dev/null || true
    fi
    stop_pid "$ORDER_CLIENT_PID"
    ORDER_CLIENT_PID=""
else
    fail "surface tree pixel order (compositor/client unavailable)"
fi
stop_pid "$MISTY_PID"
MISTY_PID=""
sleep 1

echo "== XDG popup draw order =="
# parent popup (menu) の上に child popup (submenu) を重ね、実ピクセルで
# child が parent より前面に描かれること (root < parent < child) を確認する。
POPUP_ORDER_CONFIG="$(mktemp /tmp/misty-popup-order.XXXXXX.js)"
POPUP_ORDER_STATE="/tmp/misty-popup-order-$$-$RANDOM.state"
POPUP_ORDER_LOG="/tmp/misty-popup-order-$$-$RANDOM.log"
POPUP_ORDER_PPM="/tmp/misty-popup-order-$$-$RANDOM.ppm"
POPUP_ORDER_CLIENT_PID=""
cat >"$POPUP_ORDER_CONFIG" <<'POPUP_JS'
Misty.configure({overlay:false,cursor:false,effects:{enabled:false}});
globalThis.__misty_on_layout = (windows) => windows.map((w) => ({
  id: w.id, x: 0, y: 0, w: 800, h: 600, z: 0
}));
POPUP_JS
rm -f "$POPUP_ORDER_STATE" "$POPUP_ORDER_LOG" "$POPUP_ORDER_PPM"
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"
MISTY_CONFIG="$POPUP_ORDER_CONFIG" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
popup_order_booted=0
for _ in $(seq 1 125); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then
        popup_order_booted=1
        break
    fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
if [ "$popup_order_booted" -eq 1 ] && [ -x "$FAKE_XDG_POPUP_BIN" ]; then
    WAYLAND_DISPLAY="$SOCK" FAKE_XDG_POPUP_STATE="$POPUP_ORDER_STATE" \
        FAKE_XDG_POPUP_TIMEOUT_SECONDS=30 \
        "$FAKE_XDG_POPUP_BIN" >"$POPUP_ORDER_LOG" 2>&1 &
    POPUP_ORDER_CLIENT_PID=$!
    popup_order_ready=0
    for _ in $(seq 1 150); do
        if [ -f "$POPUP_ORDER_STATE" ] && grep -q '"ready": true' "$POPUP_ORDER_STATE"; then
            popup_order_ready=1
            break
        fi
        kill -0 "$POPUP_ORDER_CLIENT_PID" 2>/dev/null || break
        sleep 0.05
    done
    popup_order_window=0
    if [ "$popup_order_ready" -eq 1 ]; then
        for _ in $(seq 1 100); do
            popup_order_window=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | \
                python3 -c 'import json,sys; d=json.load(sys.stdin); print("1" if any((not w.get("hidden")) and int(w.get("w",0))==800 and int(w.get("h",0))==600 for w in d) else "0")' 2>/dev/null || true)
            if [ "$popup_order_window" = "1" ]; then
                break
            fi
            sleep 0.05
        done
    fi
    if [ "$popup_order_ready" -eq 1 ] && [ "$popup_order_window" = "1" ]; then
        sleep 0.3
        popup_order_capture=0
        if timeout 10s env WAYLAND_DISPLAY="$SOCK" grim \
            -g "0,0 800x600" -t ppm "$POPUP_ORDER_PPM" >/dev/null 2>&1 && [ -s "$POPUP_ORDER_PPM" ]; then
            popup_order_capture=1
        fi
        if [ "$popup_order_capture" -eq 1 ]; then
            popup_order_result=$(POPUP_ORDER_PPM="$POPUP_ORDER_PPM" POPUP_ORDER_STATE="$POPUP_ORDER_STATE" python3 - <<'PYEOF' 2>/dev/null
import json
import os
import sys

def read_ppm(path):
    data = open(path, 'rb').read()
    if not data.startswith(b'P6'):
        raise ValueError('not p6')
    pos = 2
    values = []
    while len(values) < 3:
        while pos < len(data) and data[pos:pos+1].isspace():
            pos += 1
        if data[pos:pos+1] == b'#':
            while pos < len(data) and data[pos:pos+1] != b'\n':
                pos += 1
            continue
        start = pos
        while pos < len(data) and not data[pos:pos+1].isspace():
            pos += 1
        values.append(int(data[start:pos]))
    pos += 1
    width, height, max_value = values
    if max_value != 255:
        raise ValueError('max value')
    pixels = data[pos:pos + width * height * 3]
    if len(pixels) != width * height * 3:
        raise ValueError('short pixels')
    return width, height, pixels

try:
    width, height, pixels = read_ppm(os.environ['POPUP_ORDER_PPM'])
    state = json.load(open(os.environ['POPUP_ORDER_STATE']))
    pc = state['parent_configure']
    cc = state['child_configure']
    samples = [
        ('root', (5, 5), tuple(state['root_color'][:3])),
        ('parent_only', (pc[0] + pc[2] - 10, pc[1] + pc[3] - 10), tuple(state['parent_color'][:3])),
        ('child', (pc[0] + cc[0] + cc[2] // 2, pc[1] + cc[1] + cc[3] // 2), tuple(state['child_color'][:3])),
    ]
    if (width, height) != (800, 600):
        raise ValueError(f'size {width}x{height}')
    for name, (x, y), expected in samples:
        offset = (y * width + x) * 3
        got = tuple(pixels[offset:offset + 3])
        if got != expected:
            raise ValueError(f'{name} ({x},{y}) {got} != {expected}')
except Exception as error:
    print(f'error:{error}')
    sys.exit(0)
print('ok:root<parent<child')
PYEOF
)
            case "$popup_order_result" in
                ok:*) pass "XDG popup pixel order ($popup_order_result)" ;;
                *) fail "XDG popup pixel order (${popup_order_result:-no-result})" ;;
            esac
        else
            fail "XDG popup pixel order (grim capture failed)"
        fi
    else
        fail "XDG popup pixel order (client/window not ready)"
        cat "$POPUP_ORDER_STATE" 2>/dev/null || true
        cat "$POPUP_ORDER_LOG" 2>/dev/null || true
    fi
    stop_pid "$POPUP_ORDER_CLIENT_PID"
    POPUP_ORDER_CLIENT_PID=""
else
    fail "XDG popup pixel order (compositor/client unavailable)"
fi
stop_pid "$MISTY_PID"
MISTY_PID=""
rm -f "$POPUP_ORDER_CONFIG" "$POPUP_ORDER_STATE" "$POPUP_ORDER_LOG" "$POPUP_ORDER_PPM"
sleep 1

echo "== closing window stack slot =="
# A(背面) → B(中央) → C(前面) の3窓を。Bのxdg roleだけを破棄して
# wl_surface/bufferは残し、closing中も元のstack slotを保つことを実ピクセルで
# 検証する。BがAより前、Cより後であることと、Cで隠れないことを見る。
# 出現アニメーション(2秒)が完了してからcloseし、closingが現在位置を継承する
# 仕様と干渉させない。
CLOSE_CONFIG="$(mktemp /tmp/misty-close-stack.XXXXXX.js)"
CLOSE_STATE="/tmp/misty-close-stack-$$-$RANDOM.state"
CLOSE_LOG="/tmp/misty-close-stack-$$-$RANDOM.log"
CLOSE_PPM_BASELINE="/tmp/misty-close-stack-$$-$RANDOM.baseline.ppm"
CLOSE_PPM_EARLY="/tmp/misty-close-stack-$$-$RANDOM.early.ppm"
CLOSE_PPM_LATE="/tmp/misty-close-stack-$$-$RANDOM.late.ppm"
CLOSE_PPM_FINAL="/tmp/misty-close-stack-$$-$RANDOM.final.ppm"
CLOSE_PPM_CANDIDATE="/tmp/misty-close-stack-$$-$RANDOM.candidate.ppm"
CLOSE_PPM_ACTIVE="/tmp/misty-close-stack-$$-$RANDOM.active.ppm"
CLOSE_WINDOWS_JSON="/tmp/misty-close-stack-$$-$RANDOM.windows.json"
CLOSE_STATE_JSON="/tmp/misty-close-stack-$$-$RANDOM.state.json"
CLOSE_CLIENT_PID=""
cat >"$CLOSE_CONFIG" <<'CLOSE_JS'
Misty.configure({overlay:false,cursor:false,effects:{enabled:false},animations:{duration:2000}});
globalThis.__misty_on_layout = (windows) => {
  const specs = {
    "misty.fake.close.a": {x:0,y:0,w:800,h:600},
    "misty.fake.close.b": {x:100,y:100,w:600,h:400},
    "misty.fake.close.c": {x:300,y:200,w:200,h:200},
  };
  const order = ["misty.fake.close.a","misty.fake.close.b","misty.fake.close.c"];
  const ordered = windows.filter((w) => specs[w.appId]).sort(
    (a,b) => order.indexOf(a.appId) - order.indexOf(b.appId));
  const hasMiddle = ordered.some((w) => w.appId === "misty.fake.close.b");
  return {placements: ordered.map((w) => {
    const spec = specs[w.appId];
    const placement = {id:w.id,x:spec.x,y:spec.y,w:spec.w,h:spec.h};
    // Bがclosingへ移った後は再raiseしない。A/B/Cの元のslotを保つ。
    if (hasMiddle) placement.z = order.indexOf(w.appId);
    return placement;
  }), remove:[]};
};
CLOSE_JS
rm -f "$CLOSE_STATE" "$CLOSE_STATE".*.tmp "$CLOSE_LOG" \
    "$CLOSE_PPM_BASELINE" "$CLOSE_PPM_EARLY" "$CLOSE_PPM_LATE" \
    "$CLOSE_PPM_FINAL" "$CLOSE_PPM_CANDIDATE" "$CLOSE_PPM_ACTIVE" \
    "$CLOSE_WINDOWS_JSON" "$CLOSE_STATE_JSON"
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"
MISTY_CONFIG="$CLOSE_CONFIG" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
close_booted=0
for _ in $(seq 1 125); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then
        close_booted=1
        break
    fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
if [ "$close_booted" -eq 1 ] && [ -x "$FAKE_CLOSE_STACK_BIN" ]; then
    WAYLAND_DISPLAY="$SOCK" FAKE_CLOSE_STACK_STATE="$CLOSE_STATE" \
    FAKE_CLOSE_STACK_TIMEOUT_SECONDS=25 FAKE_CLOSE_STACK_HOLD_SECONDS=10 \
    FAKE_CLOSE_STACK_DESTROY_DELAY_MS=5000 \
        "$FAKE_CLOSE_STACK_BIN" >"$CLOSE_LOG" 2>&1 &
    CLOSE_CLIENT_PID=$!

    # close前の基準フレームを取得する。出現アニメーション完了を待ち、
    # A/B/Cがliveの段階でBがAより前、Cより後であることを先に固定する。
    close_client_ready=0
    for _ in $(seq 1 240); do
        if [ -f "$CLOSE_STATE" ] && grep -q '"ready": true' "$CLOSE_STATE"; then
            close_client_ready=1
            break
        fi
        if ! kill -0 "$CLOSE_CLIENT_PID" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    close_baseline=0
    close_frame_before=0
    if [ "$close_client_ready" -eq 1 ]; then
        sleep 2.2
        if timeout 10s env WAYLAND_DISPLAY="$SOCK" grim \
            -g "0,0 800x600" -t ppm "$CLOSE_PPM_BASELINE" >/dev/null 2>&1 \
            && [ -s "$CLOSE_PPM_BASELINE" ]; then
            close_baseline=1
        fi
        close_frame_before=$(curl -sf --max-time 2 "$BASE/api/stats/frame" 2>/dev/null | \
            python3 -c 'import json,sys; print(json.load(sys.stdin).get("frames_total",0))' 2>/dev/null || echo 0)
    fi

    # clientのdestroy requestだけではcompositor処理の完了を保証できない。
    # B固有のclosing開始ログを待ってから、fade中にcaptureする。
    close_destroyed=0
    for _ in $(seq 1 200); do
        if [ -f "$CLOSE_STATE" ] && grep -q '"destroyed": true' "$CLOSE_STATE"; then
            close_destroyed=1
            break
        fi
        if ! kill -0 "$CLOSE_CLIENT_PID" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    close_fade_started=0
    if [ "$close_destroyed" -eq 1 ]; then
        for _ in $(seq 1 160); do
            if grep -q 'closing fade started (app_id=misty.fake.close.b)' "$LOG"; then
                close_fade_started=1
                break
            fi
            if ! kill -0 "$MISTY_PID" 2>/dev/null; then
                break
            fi
            sleep 0.025
        done
    fi

    close_capture=0
    if [ "$close_baseline" -eq 1 ] && [ "$close_fade_started" -eq 1 ]; then
        # closing開始後の新しいframeが提示されるまで待つ。API確認は
        # capture後へ移し、closing開始から遅れないfade evidenceを失わない。
        for _ in $(seq 1 80); do
            close_frame_now=$(curl -sf --max-time 2 "$BASE/api/stats/frame" 2>/dev/null | \
                python3 -c 'import json,sys; print(json.load(sys.stdin).get("frames_total",0))' 2>/dev/null || echo 0)
            if [ "$close_frame_now" -gt "$close_frame_before" ] 2>/dev/null; then
                break
            fi
            sleep 0.025
        done
        if timeout 10s env WAYLAND_DISPLAY="$SOCK" grim \
            -g "0,0 800x600" -t ppm "$CLOSE_PPM_EARLY" >/dev/null 2>&1 \
            && [ -s "$CLOSE_PPM_EARLY" ]; then
            # 同じ提示frameが2回返る環境でも、greenが減るpresented frameを
            # 見つけるまで短い間隔で再captureする。
            for _ in $(seq 1 10); do
                sleep 0.1
                rm -f "$CLOSE_PPM_CANDIDATE"
                if ! timeout 10s env WAYLAND_DISPLAY="$SOCK" grim \
                    -g "0,0 800x600" -t ppm "$CLOSE_PPM_CANDIDATE" >/dev/null 2>&1 \
                    || [ ! -s "$CLOSE_PPM_CANDIDATE" ]; then
                    continue
                fi
                if python3 - "$CLOSE_PPM_EARLY" "$CLOSE_PPM_CANDIDATE" <<'PYEOF' >/dev/null 2>&1
import sys

def green(path):
    data = open(path, 'rb').read()
    if not data.startswith(b'P6'):
        raise ValueError('not p6')
    pos = 2
    values = []
    while len(values) < 3:
        while pos < len(data) and data[pos:pos+1].isspace():
            pos += 1
        if data[pos:pos+1] == b'#':
            while data[pos:pos+1] != b'\n':
                pos += 1
            continue
        start = pos
        while pos < len(data) and not data[pos:pos+1].isspace():
            pos += 1
        values.append(int(data[start:pos]))
    pos += 1
    width, height, _ = values
    x = min(width - 1, (150 * width) // 800)
    y = min(height - 1, (150 * height) // 600)
    offset = (y * width + x) * 3
    return data[pos + offset + 1]

early = green(sys.argv[1])
late = green(sys.argv[2])
raise SystemExit(0 if 20 < late < early else 1)
PYEOF
                then
                    mv "$CLOSE_PPM_CANDIDATE" "$CLOSE_PPM_LATE"
                    close_capture=1
                    break
                fi
            done
        fi
    fi

    # dead roleはcallback内で即時unmapされる。pixel capture後に台帳とSpaceの
    # 実数を確認し、activationがlive Cへ戻らないことも検証する。
    close_window_ready=0
    if [ "$close_destroyed" -eq 1 ]; then
        for _ in $(seq 1 80); do
            close_count=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | \
                python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null || true)
            close_space_count=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | \
                python3 -c 'import json,sys; print(json.load(sys.stdin).get("windows",-1))' 2>/dev/null || true)
            if [ "$close_count" = "2" ] && [ "$close_space_count" = "2" ]; then
                close_window_ready=1
                break
            fi
            sleep 0.025
        done
    fi
    # Bのxdg role破棄とxdg_activationを同一flushで送っている。dead Bが
    # active/focusへ戻されず、live Cがactiveのままであることを確認する。
    dead_activation_ok=0
    if [ "$close_client_ready" -eq 1 ] && [ "$close_window_ready" -eq 1 ]; then
        for _ in $(seq 1 40); do
            curl -sf --max-time 2 "$BASE/api/windows" >"$CLOSE_WINDOWS_JSON" 2>/dev/null || true
            curl -sf --max-time 2 "$BASE/api/state" >"$CLOSE_STATE_JSON" 2>/dev/null || true
            if python3 - "$CLOSE_WINDOWS_JSON" "$CLOSE_STATE_JSON" <<'PYEOF' >/dev/null 2>&1
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    windows = json.load(handle)
with open(sys.argv[2], encoding="utf-8") as handle:
    state = json.load(handle)
by_app = {window.get("appId"): window.get("id") for window in windows}
if set(by_app) != {"misty.fake.close.a", "misty.fake.close.c"}:
    raise SystemExit(1)
if state.get("windows") != 2:
    raise SystemExit(1)
if state.get("activeWindow") != by_app.get("misty.fake.close.c"):
    raise SystemExit(1)
PYEOF
            then
                dead_activation_ok=1
                break
            fi
            sleep 0.025
        done
    fi
    if [ "$dead_activation_ok" -eq 1 ]; then
        pass "dead role activation ignored (focus remains live C)"
    else
        fail "dead role activation ignored (focus remains live C)"
        cat "$CLOSE_WINDOWS_JSON" 2>/dev/null || true
        cat "$CLOSE_STATE_JSON" 2>/dev/null || true
    fi

    # fade duration (2秒) を越えた最終frameを取得し、Bのcontentが完全に
    # 消えたことを確認する。expiry frameが提示されるまでbarrierで待つ。
    close_final=0
    if [ "$close_capture" -eq 1 ]; then
        close_frame_before_final=$(curl -sf --max-time 2 "$BASE/api/stats/frame" 2>/dev/null | \
            python3 -c 'import json,sys; print(json.load(sys.stdin).get("frames_total",0))' 2>/dev/null || echo 0)
        sleep 2.3
        for _ in $(seq 1 80); do
            close_frame_now=$(curl -sf --max-time 2 "$BASE/api/stats/frame" 2>/dev/null | \
                python3 -c 'import json,sys; print(json.load(sys.stdin).get("frames_total",0))' 2>/dev/null || echo 0)
            if [ "$close_frame_now" -gt "$close_frame_before_final" ] 2>/dev/null; then
                break
            fi
            sleep 0.025
        done
        if timeout 10s env WAYLAND_DISPLAY="$SOCK" grim \
            -g "0,0 800x600" -t ppm "$CLOSE_PPM_FINAL" >/dev/null 2>&1 \
            && [ -s "$CLOSE_PPM_FINAL" ]; then
            close_final=1
        fi
    fi
    if [ "$close_capture" -eq 1 ] && [ "$close_final" -eq 1 ]; then
        close_result=$(CLOSE_PPM_BASELINE="$CLOSE_PPM_BASELINE" \
            CLOSE_PPM_EARLY="$CLOSE_PPM_EARLY" CLOSE_PPM_LATE="$CLOSE_PPM_LATE" \
            CLOSE_PPM_FINAL="$CLOSE_PPM_FINAL" \
            python3 - <<'PYEOF' 2>/dev/null
import os
import sys

def read_ppm(path):
    data = open(path, 'rb').read()
    if not data.startswith(b'P6'):
        raise ValueError('not p6')
    pos = 2
    values = []
    while len(values) < 3:
        while pos < len(data) and data[pos:pos+1].isspace():
            pos += 1
        if data[pos:pos+1] == b'#':
            while data[pos:pos+1] != b'\n':
                pos += 1
            continue
        start = pos
        while pos < len(data) and not data[pos:pos+1].isspace():
            pos += 1
        values.append(int(data[start:pos]))
    pos += 1
    width, height, max_value = values
    if max_value != 255:
        raise ValueError('max value')
    pixels = data[pos:pos + width * height * 3]
    if len(pixels) != width * height * 3:
        raise ValueError('short pixels')
    return width, height, pixels

def frame(path):
    width, height, pixels = read_ppm(path)
    # grimのgeometriesはlogical座標指定だが、captureはoutput scaleの
    # physical pxになる。800x600のlogical領域をscale値でsampleする。
    if width * 600 != height * 800:
        raise ValueError(f'non-uniform or wrong aspect: {width}x{height}')
    def pixel(x, y):
        px = min(width - 1, (x * width) // 800)
        py = min(height - 1, (y * height) // 600)
        offset = (py * width + px) * 3
        return tuple(pixels[offset:offset+3])
    return pixel

try:
    baseline_pixel = frame(os.environ['CLOSE_PPM_BASELINE'])
    early_pixel = frame(os.environ['CLOSE_PPM_EARLY'])
    late_pixel = frame(os.environ['CLOSE_PPM_LATE'])
    final_pixel = frame(os.environ['CLOSE_PPM_FINAL'])

    # 基準frameでA < B < Cの初期順序を固定する。
    baseline_a = baseline_pixel(50, 50)
    baseline_b = baseline_pixel(150, 150)
    baseline_c = baseline_pixel(350, 250)
    if baseline_a[2] <= 200 or baseline_a[0] > 20 or baseline_a[1] > 20:
        raise ValueError(f'baseline A is not blue: {baseline_a}')
    if baseline_b[1] <= 200 or baseline_b[0] > 20 or baseline_b[2] > 20:
        raise ValueError(f'baseline B is not above A: {baseline_b}')
    if baseline_c[0] <= 200 or baseline_c[1] > 20 or baseline_c[2] > 20:
        raise ValueError(f'baseline C is not above B: {baseline_c}')

    # B(green) must remain above A(blue), while live C(red) stays above B.
    early_b_over_a = early_pixel(150, 150)
    late_b_over_a = late_pixel(150, 150)
    early_c_over_b = early_pixel(350, 250)
    late_c_over_b = late_pixel(350, 250)
    for name, b_over_a, c_over_b in (
        ('early', early_b_over_a, early_c_over_b),
        ('late', late_b_over_a, late_c_over_b),
    ):
        # fade中はgreen over blueのalpha合成になるためblueも0以上になる。
        if b_over_a[1] <= 20 or b_over_a[0] > 20:
            raise ValueError(f'{name} B is not above A: {b_over_a}')
        if c_over_b[0] <= 200 or c_over_b[1] > 20:
            raise ValueError(f'{name} C is not above closing B: {c_over_b}')
    # The second capture must be darker green, proving this is the closing
    # animation rather than an ordinary live B frame.
    if late_b_over_a[1] >= early_b_over_a[1]:
        raise ValueError(
            f'closing B did not fade: early={early_b_over_a} late={late_b_over_a}'
        )

    # expiry後はBのcontentが完全に消え、AとCだけがlive slotに残る。
    final_a = final_pixel(50, 50)
    final_b_over_a = final_pixel(150, 150)
    final_c_over_b = final_pixel(350, 250)
    if final_a[2] <= 200 or final_a[0] > 20 or final_a[1] > 20:
        raise ValueError(f'final A is not blue: {final_a}')
    if final_b_over_a[2] <= 200 or final_b_over_a[0] > 20 or final_b_over_a[1] > 20:
        raise ValueError(f'final B did not expire: {final_b_over_a}')
    if final_c_over_b[0] <= 200 or final_c_over_b[1] > 20:
        raise ValueError(f'final C is not above A/B: {final_c_over_b}')
except Exception as error:
    print(f'error:{error}')
    sys.exit(0)
print(
    f'ok:A<B<C(slot preserved), fade green {early_b_over_a[1]}->{late_b_over_a[1]}, '
    f'final={final_b_over_a}'
)
PYEOF
)
        case "$close_result" in
            ok:*) pass "closing window stack slot ($close_result)" ;;
            *) fail "closing window stack slot (${close_result:-no-result})" ;;
        esac
    else
        fail "closing window stack slot (closing acknowledgement/capture failed)"
        cat "$CLOSE_STATE" 2>/dev/null || true
        cat "$CLOSE_LOG" 2>/dev/null || true
        tail -n 40 "$LOG" 2>/dev/null || true
    fi
    stop_pid "$CLOSE_CLIENT_PID"
    CLOSE_CLIENT_PID=""
else
    fail "closing window stack slot (compositor/client unavailable)"
fi
stop_pid "$MISTY_PID"
MISTY_PID=""
sleep 1

echo "== activation configure + closing active/topmost =="
# 同じclientでAをactivation対象にして、configureでActivated stateが届き、
# Aが最前面へraisedされることを実ピクセルでも確認する。その後Aをcloseすると、
# dead role activationでAへ戻らず、remaining topmost Cがactiveのままになる。
rm -f "$CLOSE_STATE" "$CLOSE_STATE".*.tmp "$CLOSE_LOG" "$CLOSE_PPM_ACTIVE"
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"
MISTY_CONFIG="$CLOSE_CONFIG" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
active_booted=0
for _ in $(seq 1 125); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then
        active_booted=1
        break
    fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
if [ "$active_booted" -eq 1 ] && [ -x "$FAKE_CLOSE_STACK_BIN" ]; then
    WAYLAND_DISPLAY="$SOCK" FAKE_CLOSE_STACK_STATE="$CLOSE_STATE" \
    FAKE_CLOSE_STACK_TARGET=A FAKE_CLOSE_STACK_ACTIVATE_TARGET=A \
    FAKE_CLOSE_STACK_TIMEOUT_SECONDS=30 FAKE_CLOSE_STACK_HOLD_SECONDS=10 \
    FAKE_CLOSE_STACK_DESTROY_DELAY_MS=5000 \
        "$FAKE_CLOSE_STACK_BIN" >"$CLOSE_LOG" 2>&1 &
    CLOSE_CLIENT_PID=$!

    activation_configured=0
    for _ in $(seq 1 200); do
        if [ -f "$CLOSE_STATE" ] && python3 - "$CLOSE_STATE" <<'PYEOF' >/dev/null 2>&1
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    state = json.load(handle)
window = next((w for w in state.get("windows", []) if w.get("key") == "A"), None)
if not (
    state.get("live_activation_sent") is True
    and window is not None
    and window.get("last_activated") is True
    and window.get("configure_count", 0) >= 1
):
    raise SystemExit(1)
PYEOF
        then
            activation_configured=1
            break
        fi
        if ! kill -0 "$CLOSE_CLIENT_PID" 2>/dev/null; then
            break
        fi
        sleep 0.025
    done

    activation_active=0
    for _ in $(seq 1 80); do
        if curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c '
import json,sys
windows=json.load(sys.stdin)
active=[w for w in windows if w.get("appId")=="misty.fake.close.a" and w.get("active") is True]
raise SystemExit(0 if len(active)==1 else 1)
' >/dev/null 2>&1; then
            activation_active=1
            break
        fi
        sleep 0.025
    done

    activation_topmost=0
    # APIのactivation反映と次のpresent frameは非同期なので、imagemagick等
    # への依存を増やさず grim の実captureを短時間だけretryする。
    for _ in $(seq 1 40); do
        if timeout 10s env WAYLAND_DISPLAY="$SOCK" grim \
            -g "0,0 800x600" -t ppm "$CLOSE_PPM_ACTIVE" >/dev/null 2>&1 \
            && [ -s "$CLOSE_PPM_ACTIVE" ]; then
            if python3 - "$CLOSE_PPM_ACTIVE" <<'PYEOF' >/dev/null 2>&1
import sys

def read_ppm(path):
    data=open(path,"rb").read()
    if not data.startswith(b"P6"):
        raise ValueError("not p6")
    pos=2
    values=[]
    while len(values)<3:
        while pos<len(data) and data[pos:pos+1].isspace():
            pos+=1
        if data[pos:pos+1]==b"#":
            while data[pos:pos+1]!=b"\n":
                pos+=1
            continue
        start=pos
        while pos<len(data) and not data[pos:pos+1].isspace():
            pos+=1
        values.append(int(data[start:pos]))
    pos+=1
    width,height,_=values
    pixels=data[pos:pos+width*height*3]
    if len(pixels)!=width*height*3:
        raise ValueError("short pixels")
    return width,height,pixels

width,height,pixels=read_ppm(sys.argv[1])
x=min(width-1,(350*width)//800)
y=min(height-1,(250*height)//600)
offset=(y*width+x)*3
red,green,blue=pixels[offset:offset+3]
# A is an opaque blue full-screen surface. It can cover C only when the
# activation raised A to the topmost stack slot.
if not (blue>200 and red<=20 and green<=20):
    raise ValueError(f"expected topmost blue A, got {(red,green,blue)}")
PYEOF
            then
                activation_topmost=1
                break
            fi
        fi
        sleep 0.05
    done
    if [ "$activation_configured" -eq 1 ] && [ "$activation_active" -eq 1 ] \
        && [ "$activation_topmost" -eq 1 ]; then
        pass "activation sends Activated configure and raises target to topmost"
    else
        fail "activation configure/topmost (configured=$activation_configured active=$activation_active topmost=$activation_topmost)"
        cat "$CLOSE_STATE" 2>/dev/null || true
        cat "$CLOSE_LOG" 2>/dev/null || true
    fi

    active_destroyed=0
    for _ in $(seq 1 240); do
        if [ -f "$CLOSE_STATE" ] && grep -q '"destroyed": true' "$CLOSE_STATE"; then
            active_destroyed=1
            break
        fi
        if ! kill -0 "$CLOSE_CLIENT_PID" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    active_fade_started=0
    if [ "$active_destroyed" -eq 1 ]; then
        for _ in $(seq 1 120); do
            if grep -q 'closing fade started (app_id=misty.fake.close.a)' "$LOG"; then
                active_fade_started=1
                break
            fi
            sleep 0.025
        done
    fi
    active_fallback_ok=0
    if [ "$active_destroyed" -eq 1 ]; then
        for _ in $(seq 1 120); do
            curl -sf --max-time 2 "$BASE/api/windows" >"$CLOSE_WINDOWS_JSON" 2>/dev/null || true
            curl -sf --max-time 2 "$BASE/api/state" >"$CLOSE_STATE_JSON" 2>/dev/null || true
            if python3 - "$CLOSE_WINDOWS_JSON" "$CLOSE_STATE_JSON" <<'PYEOF' >/dev/null 2>&1
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    windows=json.load(handle)
with open(sys.argv[2], encoding="utf-8") as handle:
    state=json.load(handle)
if {w.get("appId") for w in windows} != {"misty.fake.close.b", "misty.fake.close.c"}:
    raise SystemExit(1)
active=[w for w in windows if w.get("active") is True]
if len(active)!=1 or active[0].get("appId")!="misty.fake.close.c":
    raise SystemExit(1)
if state.get("windows")!=2:
    raise SystemExit(1)
if state.get("activeWindow")!=active[0].get("id"):
    raise SystemExit(1)
PYEOF
            then
                active_fallback_ok=1
                break
            fi
            sleep 0.025
        done
    fi
    if [ "$active_fade_started" -eq 1 ] && [ "$active_fallback_ok" -eq 1 ]; then
        pass "closing active/topmost window keeps remaining live window active"
    else
        fail "closing active/topmost fallback (destroyed=$active_destroyed fade=$active_fade_started fallback=$active_fallback_ok)"
        cat "$CLOSE_WINDOWS_JSON" 2>/dev/null || true
        cat "$CLOSE_STATE_JSON" 2>/dev/null || true
    fi
    stop_pid "$CLOSE_CLIENT_PID"
    CLOSE_CLIENT_PID=""
else
    fail "activation configure + closing active/topmost (compositor/client unavailable)"
fi
stop_pid "$MISTY_PID"
MISTY_PID=""
sleep 1

echo "== config hot reload =="
HOT_CONFIG="$(mktemp /tmp/misty-hot.XXXXXX.js)"
printf 'Misty.configure({grid:{show:true,stepX:32,stepY:32}});\nconsole.log("[hotreload] v1");\n' > "$HOT_CONFIG"
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$HOT_CONFIG" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "hotreload: boot"; else fail "hotreload: boot"; fi
for _ in $(seq 1 40); do
    grep -aq '\[hotreload\] v1' "$LOG" && break
    sleep 0.1
done
if grep -aq '\[hotreload\] v1' "$LOG"; then pass "hotreload: initial config"; else fail "hotreload: initial config"; fi
seq_before=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("appliedSeq",-1))' 2>/dev/null)
# 内容ハッシュ監視なので、mtimeが同一秒でも即座に検出できる
printf 'Misty.configure({grid:{show:true,stepX:48,stepY:48}});\nconsole.log("[hotreload] v2");\n' > "$HOT_CONFIG"
reloaded=0
for _ in $(seq 1 60); do
    if grep -aq '\[hotreload\] v2' "$LOG"; then reloaded=1; break; fi
    sleep 0.2
done
if [ "$reloaded" = "1" ]; then pass "hotreload: config re-executed"; else fail "hotreload: config re-executed"; fi
step=""
for _ in $(seq 1 40); do
    step=$(curl -sf --max-time 2 "$BASE/api/config" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("grid",{}).get("stepX",-1))' 2>/dev/null)
    [ "$step" = "48" ] && break
    sleep 0.1
done
if [ "$step" = "48" ]; then pass "hotreload: applied (stepX=48)"; else fail "hotreload: applied (stepX=$step)"; fi
seq_after="$seq_before"
for _ in $(seq 1 40); do
    seq_after=$(curl -sf --max-time 2 "$BASE/api/state" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("appliedSeq",-1))' 2>/dev/null)
    [ "$seq_after" -gt "$seq_before" ] 2>/dev/null && break
    sleep 0.1
done
if [ "$seq_after" -gt "$seq_before" ] 2>/dev/null; then pass "hotreload: appliedSeq advances ($seq_before -> $seq_after)"; else fail "hotreload: appliedSeq advances ($seq_before -> $seq_after)"; fi

# 壊れた設定は「現在の設定エラー」として記録される。overlayの "config error"
# バナーはこの現在エラーだけを参照し、成功した再読込で解消される。失敗の
# 履歴 (`/api/errors`) は残る。
printf 'await 1;\nconsole.log("[hotreload] broken");\n' > "$HOT_CONFIG"
broken_current=0
for _ in $(seq 1 60); do
    errs=$(curl -sf --max-time 2 "$BASE/api/errors" 2>/dev/null)
    if echo "$errs" | python3 -c 'import json,sys; d=json.load(sys.stdin); c=d.get("current") or []; sys.exit(0 if len(c)>=1 else 1)' 2>/dev/null; then
        broken_current=1
        break
    fi
    sleep 0.2
done
if [ "$broken_current" = "1" ]; then
    pass "hotreload: broken config becomes a current config error"
else
    fail "hotreload: broken config becomes a current config error"
fi
# 設定を直すと現在エラーは解消し、履歴は失敗の記録として残る。
printf 'Misty.configure({grid:{show:true,stepX:56,stepY:56}});\nconsole.log("[hotreload] v3");\n' > "$HOT_CONFIG"
recovered=0
for _ in $(seq 1 60); do
    grep -aq '\[hotreload\] v3' "$LOG" && recovered=1 && break
    sleep 0.2
done
cleared_current=0
for _ in $(seq 1 40); do
    errs=$(curl -sf --max-time 2 "$BASE/api/errors" 2>/dev/null)
    if echo "$errs" | python3 -c 'import json,sys; d=json.load(sys.stdin); c=d.get("current") or []; n=d.get("count",0); sys.exit(0 if len(c)==0 and n>=1 else 1)' 2>/dev/null; then
        cleared_current=1
        break
    fi
    sleep 0.1
done
if [ "$recovered" = "1" ] && [ "$cleared_current" = "1" ]; then
    pass "hotreload: successful reload clears current error and keeps history"
else
    fail "hotreload: successful reload clears current error and keeps history (recovered=$recovered cleared=$cleared_current)"
fi
stop_pid "$MISTY_PID"
sleep 1

echo "== config hot reload (import) =="
# import されたライブラリだけを変更した場合もリロードされる。
HOT_DIR="$(mktemp -d /tmp/misty-hot-import.XXXXXX)"
printf 'console.log("[hotimport] lib v1");\n' > "$HOT_DIR/lib.js"
printf '//@misty-import "./lib.js"\nconsole.log("[hotimport] main");\n' > "$HOT_DIR/config.js"
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$HOT_DIR/config.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "hotimport: boot"; else fail "hotimport: boot"; fi
if wait_log '\[hotimport\] lib v1'; then pass "hotimport: initial lib loaded"; else fail "hotimport: initial lib loaded"; fi
# メインファイルは触らず、ライブラリだけ書き換える。
printf 'console.log("[hotimport] lib v2");\n' > "$HOT_DIR/lib.js"
if wait_log '\[hotimport\] lib v2'; then pass "hotimport: lib change reloaded"; else fail "hotimport: lib change reloaded"; fi
stop_pid "$MISTY_PID"
rm -rf "$HOT_DIR"
sleep 1

echo "== overlay state (per output) =="
# /api/debug に出力ごとのオーバーレイ状態 (name/hash/tex) が公開される。
# grid.js を使うのは「既定オーバーレイ (内蔵HTML)」が安定しているため
# (Atlas テンプレートは時計入りで1秒ごとにHTMLが差替わる)。
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$ROOT/examples/grid.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "overlay state: boot"; else fail "overlay state: boot"; fi
# 出力サイズ (オーバーレイのハッシュに含む) を固定してから比較する。
wait_output_stable
dbg=""
for _ in $(seq 1 100); do
    dbg=$(curl -sf --max-time 2 "$BASE/api/debug" 2>/dev/null)
    echo "$dbg" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("overlays") else 1)' 2>/dev/null && break
    sleep 0.15
done
if echo "$dbg" | python3 -c 'import json,sys; d=json.load(sys.stdin); o=d.get("overlays") or []; sys.exit(0 if o and o[0].get("tex") else 1)' 2>/dev/null; then
    pass "overlay state: per-output entry with texture"
else
    fail "overlay state: per-output entry with texture ($dbg)"
fi
# 出力1つなので overlays は1件のはず (出力を跨いで状態が混ざらないこと)。
if echo "$dbg" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if len(d.get("overlays") or [])==1 else 1)' 2>/dev/null; then
    pass "overlay state: exactly one output entry"
else
    fail "overlay state: exactly one output entry ($dbg)"
fi
# /api/overlay-for: 出力専用オーバーレイを差し替え → hash が変わる。
# 解除すると専用ハッシュから外れ、同じHTMLを再設定すると同じハッシュに戻る
# (専用オーバーレイが実際に適用/解除されていることの証明)。
# 比較の基準にするため、まずグローバルオーバーレイを固定HTMLにしておく
# (既定オーバーレイは時計入りで安定しないため)。
ov_hash() {
    echo "$1" | python3 -c 'import json,sys; o=(json.load(sys.stdin).get("overlays") or [{}])[0]; print(o.get("hash",0))' 2>/dev/null
}
# ログに新しい行としてパターンが出現するまで待つ (前のセクションのログと
# 混ざらないように行番号で区切る)。
wait_log_new() {
    local mark="$1" pat="$2"
    for _ in $(seq 1 60); do
        tail -n "+$((mark + 1))" "$LOG" 2>/dev/null | grep -aqE "$pat" && return 0
        sleep 0.1
    done
    return 1
}
# 「変更前のハッシュと異なる」かつ「2回連続で安定」したハッシュを返す。
# (既定オーバーレイは時計入りで1分ごとにハッシュが変わるため、
#  単に「前回と違えば待つ」だけでは取り違える)
wait_changed_stable_hash() {
    local before="$1" cur="" seen=""
    for _ in $(seq 1 60); do
        dbg=$(curl -sf --max-time 2 "$BASE/api/debug" 2>/dev/null)
        cur=$(ov_hash "$dbg")
        if [ -n "$cur" ] && [ "$cur" != "$before" ]; then
            if [ "$cur" = "$seen" ]; then
                echo "$cur"
                return 0
            fi
            seen="$cur"
        fi
        sleep 0.1
    done
    echo ""
    return 1
}
# 比較は「オーバーレイのハッシュ (HTML + 出力サイズ)」で行う。
# winitバックエンドは起動直後に fullscreen 化でリサイズするため、比較中に
# 出力サイズが変わると「解除しても元に戻らない」ように見える。
# そこで、比較前に出力を安定させ、比較中にサイズが変わった場合は
# やり直す (最大3回)。ハッシュは描画フレームの更新で変わるため、
# 待機のループはCIの低速環境でも十分長く取る。
out_name=$(curl -sf --max-time 2 "$BASE/api/outputs" 2>/dev/null | python3 -c 'import json,sys; o=json.load(sys.stdin); print(o[0].get("name","") if o else "")' 2>/dev/null)
POV='<div>PER-OUTPUT</div>'
of_code=""; of_h_g=""; of_h_pov=""; of_h_after=""; of_h_again=""; of_hash_before=""
of_prev_pov=""
for of_try in 1 2 3; do
    wait_output_stable
    of_sig_a=$(output_sig)
    dbg=$(curl -sf --max-time 2 "$BASE/api/debug" 2>/dev/null)
    of_hash_before=$(ov_hash "$dbg")
    # 前回の試行が残した出力別オーバーレイを解除する (ハッシュが変わるまで待つ)。
    if [ -n "$of_prev_pov" ]; then
        mark=$(wc -l < "$LOG")
        post -d "{\"output\":\"$out_name\",\"html\":\"\"}" "$BASE/api/overlay-for" >/dev/null 2>&1
        wait_log_new "$mark" "per-output overlay cleared" >/dev/null 2>&1
        for _ in $(seq 1 100); do
            dbg=$(curl -sf --max-time 2 "$BASE/api/debug" 2>/dev/null)
            h=$(ov_hash "$dbg")
            [ -n "$h" ] && [ "$h" != "$of_prev_pov" ] && break
            sleep 0.15
        done
    fi
    # グローバルオーバーレイを固定HTMLにする (以降の比較の基準)。
    # 試行ごとに内容を 바꾸すのは、同一HTMLだとハッシュが変化せず
    # 「変更を待てる」判定が成立しないため。
    GLOBAL_HTML="<div>GLOBAL-FIXED-$of_try</div>"
    # 適用完了をログで待ってからハッシュを採る (描画はリクエスト処理後)。
    mark=$(wc -l < "$LOG")
    post -d "{\"html\":\"$GLOBAL_HTML\"}" "$BASE/api/overlay" >/dev/null 2>&1
    wait_log_new "$mark" "overlay source: custom HTML" >/dev/null 2>&1
    of_h_g=$(wait_changed_stable_hash "$of_hash_before")
    of_code=$(post -o /dev/null -w '%{http_code}' -d "{\"output\":\"$out_name\",\"html\":\"$POV\"}" "$BASE/api/overlay-for" 2>/dev/null)
    of_h_pov=""
    for _ in $(seq 1 100); do
        dbg=$(curl -sf --max-time 2 "$BASE/api/debug" 2>/dev/null)
        of_h_pov=$(ov_hash "$dbg")
        [ -n "$of_h_pov" ] && [ "$of_h_pov" != "$of_h_g" ] && break
        sleep 0.15
    done
    mark=$(wc -l < "$LOG")
    post -d "{\"output\":\"$out_name\",\"html\":\"\"}" "$BASE/api/overlay-for" >/dev/null 2>&1
    wait_log_new "$mark" "per-output overlay cleared" >/dev/null 2>&1
    of_h_after=""
    for _ in $(seq 1 100); do
        dbg=$(curl -sf --max-time 2 "$BASE/api/debug" 2>/dev/null)
        of_h_after=$(ov_hash "$dbg")
        [ -n "$of_h_after" ] && [ "$of_h_after" = "$of_h_g" ] && break
        sleep 0.15
    done
    mark=$(wc -l < "$LOG")
    post -d "{\"output\":\"$out_name\",\"html\":\"$POV\"}" "$BASE/api/overlay-for" >/dev/null 2>&1
    wait_log_new "$mark" "per-output overlay: " >/dev/null 2>&1
    of_h_again=""
    for _ in $(seq 1 100); do
        dbg=$(curl -sf --max-time 2 "$BASE/api/debug" 2>/dev/null)
        of_h_again=$(ov_hash "$dbg")
        [ "$of_h_again" = "$of_h_pov" ] && break
        sleep 0.15
    done
    of_prev_pov="$of_h_pov"
    of_sig_b=$(output_sig)
    # 比較中にサイズが変わっていなければ採用 (変わっていればやり直す)。
    [ "$of_sig_a" = "$of_sig_b" ] && break
done
if [ -n "$of_h_g" ]; then pass "api/overlay sets global overlay"; else fail "api/overlay sets global overlay ($of_hash_before -> $of_h_g)"; fi
if [ "$of_code" = "200" ]; then pass "api/overlay-for accepted"; else fail "api/overlay-for accepted (got $of_code)"; fi
if [ -n "$of_h_pov" ] && [ "$of_h_pov" != "$of_h_g" ]; then
    pass "api/overlay-for changes overlay hash"
else
    fail "api/overlay-for changes overlay hash ($of_h_g -> $of_h_pov)"
fi
if [ "$of_h_after" = "$of_h_g" ]; then
    pass "api/overlay-for clear restores global overlay"
else
    fail "api/overlay-for clear restores global overlay ($of_h_pov -> $of_h_after, want $of_h_g)"
fi
if [ "$of_h_again" = "$of_h_pov" ]; then
    pass "api/overlay-for re-apply returns same hash"
else
    fail "api/overlay-for re-apply returns same hash ($of_h_pov -> $of_h_again)"
fi
code=$(post -o /dev/null -w '%{http_code}' -d '{"html":"x"}' "$BASE/api/overlay-for" 2>/dev/null)
if [ "$code" = "400" ]; then pass "api/overlay-for invalid payload (400)"; else fail "api/overlay-for invalid payload (got $code)"; fi
stop_pid "$MISTY_PID"
sleep 1

echo "== layout helpers =="
stop_pid "$MISTY_PID"
sleep 1
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$ROOT/examples/layout-example.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 50); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    sleep 0.2
done
if [ "$booted" -eq 1 ]; then pass "layout boot (bridge up)"; else fail "layout boot (bridge up)"; fi
post -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
post -d '{"cmd":"foot"}' "$BASE/api/spawn" >/dev/null 2>&1
lcount=""
for _ in $(seq 1 75); do
    lcount=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    [ "$lcount" = "2" ] && break
    sleep 0.2
done
if [ "$lcount" = "2" ]; then pass "layout: 2 windows"; else fail "layout: 2 windows (got $lcount)"; fi
# レイアウトアニメーションの完了を待ってから列配置を比べる。
vals=""
lok="False"
for _ in $(seq 1 50); do
    lgeom=$(curl -sf --max-time 2 "$BASE/api/windows" 2>/dev/null)
    vals=$(echo "$lgeom" | python3 -c 'import json,sys
w=sorted(json.load(sys.stdin), key=lambda a:a.get("x",0))
print(w[0]["x"], w[0]["w"], w[1]["x"], w[1]["w"])' 2>/dev/null)
    set -- $vals
    gx1=${1:-0}; gw1=${2:-0}; gx2=${3:-0}; gw2=${4:-0}
    lok=$(python3 -c "print(${gx2} > ${gx1} and abs(${gw1}-${gw2}) <= 4)" 2>/dev/null)
    if [ "$lok" = "True" ]; then break; fi
    sleep 0.2
done
if [ "$lok" = "True" ]; then pass "layout: columns side by side"; else fail "layout: columns side by side (x=$gx1/$gx2 w=$gw1/$gw2)"; fi
# 後続節が compositor を再起動できるよう停止しておく。
stop_pid "$MISTY_PID"
MISTY_PID=""

echo "== multi-output (headless) =="
# headless バックエンドで仮想出力を2つ作り、出力別 overlay/layout を検証する。
MO_SOCK="wayland-misty-mo-$$"
MO_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
rm -f "$RUNTIME_DIR/$MO_SOCK" "$RUNTIME_DIR/$MO_SOCK.lock"
MO_MARK=$(wc -l < "$LOG")
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=2 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_SOCKET="$MO_SOCK" MISTY_BRIDGE_PORT="$MO_PORT" MISTY_BRIDGE_INSECURE=1 \
    MISTY_CONFIG="$ROOT/examples/multi-output-example.js" "$BIN" >>"$LOG" 2>&1 &
MO_PID=$!
moboot=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "http://127.0.0.1:$MO_PORT/api/outputs" >/dev/null 2>&1; then moboot=1; break; fi
    if ! kill -0 "$MO_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$moboot" = 1 ]; then pass "multi-output: boot"; else fail "multi-output: boot"; fi
moouts=$(curl -sf --max-time 2 "http://127.0.0.1:$MO_PORT/api/outputs" 2>/dev/null)
mon=$(echo "$moouts" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
if [ "$mon" = "2" ]; then pass "multi-output: 2 outputs"; else fail "multi-output: 2 outputs (got $mon)"; fi
mox2=$(echo "$moouts" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d[1].get("x",-1) if len(d)>1 else -1)' 2>/dev/null)
if [ "$mox2" = "800" ]; then pass "multi-output: second at x=800"; else fail "multi-output: second x ($mox2)"; fi
if wait_log '\[multi-output-example\] ready'; then pass "multi-output: per-output overlay config"; else fail "multi-output: config"; fi
# JS設定の起動時に `Misty.outputs()` が空では無いこと。
# (JS設定読込前に出力一覧が投入されていないと空配列になり、
#  出力別オーバーレイが1つも設定されない。ログの
#  "per-output overlay: <出力名>" 行が2件出ることで確認する)
mo_ov0=0; mo_ov1=0
if wait_log_new "$MO_MARK" 'per-output overlay: misty-headless-0'; then mo_ov0=1; fi
if wait_log_new "$MO_MARK" 'per-output overlay: misty-headless-1'; then mo_ov1=1; fi
if [ "$mo_ov0" = "1" ] && [ "$mo_ov1" = "1" ]; then
    pass "multi-output: per-output overlay applied to both outputs"
else
    fail "multi-output: per-output overlay applied to both outputs"
fi
# ポインタが画面外へ出ないこと。
# 上下と外周はブロックし、隣接する出力の境界 (x=800) は横断できる。
mo_move() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: application/json' \
        -d "{\"type\":\"pointer-motion\",\"x\":$1,\"y\":$2}" \
        "http://127.0.0.1:$MO_PORT/api/input" >/dev/null 2>&1
}
# ポインタ位置を /api/state から読む (スナップショット更新は最大250ms間隔)。
mo_pointer_at() {
    for _ in $(seq 1 40); do
        if command curl -sf --max-time 2 "http://127.0.0.1:$MO_PORT/api/state" 2>/dev/null | python3 -c '
import json,sys
try:
    d = json.load(sys.stdin).get("pointer") or {}
    ok = (abs(float(d.get("x", -1)) - float(sys.argv[1])) < 0.01
          and abs(float(d.get("y", -1)) - float(sys.argv[2])) < 0.01)
except Exception:
    ok = False
print("ok" if ok else "no")
' "$1" "$2" 2>/dev/null | grep -q '^ok$'; then
            return 0
        fi
        sleep 0.05
    done
    return 1
}
mo_move 100 100
if mo_pointer_at 100 100; then
    pass "multi-output: pointer stays where it was moved"
else
    fail "multi-output: pointer stays where it was moved"
fi
mo_move 100 -40
if mo_pointer_at 100 0; then
    pass "multi-output: pointer is blocked above the outputs"
else
    fail "multi-output: pointer is blocked above the outputs"
fi
mo_move 100 700
if mo_pointer_at 100 599; then
    pass "multi-output: pointer is blocked below the outputs"
else
    fail "multi-output: pointer is blocked below the outputs"
fi
mo_move -30 100
if mo_pointer_at 0 100; then
    pass "multi-output: pointer is blocked at the left outer edge"
else
    fail "multi-output: pointer is blocked at the left outer edge"
fi
mo_move 1700 100
if mo_pointer_at 1599 100; then
    pass "multi-output: pointer is blocked at the right outer edge"
else
    fail "multi-output: pointer is blocked at the right outer edge"
fi
mo_move 800 100
if mo_pointer_at 800 100; then
    pass "multi-output: pointer crosses the border between two outputs"
else
    fail "multi-output: pointer crosses the border between two outputs"
fi
mo_move 1200 100
if mo_pointer_at 1200 100; then
    pass "multi-output: pointer moves freely on the second output"
else
    fail "multi-output: pointer moves freely on the second output"
fi
stop_pid "$MO_PID"
rm -f "$RUNTIME_DIR/$MO_SOCK" "$RUNTIME_DIR/$MO_SOCK.lock"

# 出力別UiSceneはheadlessでもdocument/input routingを用意する。ここでは
# 2出力でDOM isolation、global focus、IME target、source差し替え、
# hotplug destroy/recreateを一つのscene lifecycleとして検証する。
echo "== UiScene (headless, 2 outputs) =="
SCENE_SOCK="wayland-misty-scene-$$-$RANDOM"
SCENE_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
SCENE_BASE="http://127.0.0.1:$SCENE_PORT"
SCENE_CONTROL=$(mktemp /tmp/misty-scene-hotplug-XXXXXX.control)
SCENE_RESIZE_CONTROL=$(mktemp /tmp/misty-scene-resize-XXXXXX.control)
SCENE_CONFIG=$(mktemp /tmp/misty-scene-config-XXXXXX.js)
SCENE_PROBE=$(mktemp /tmp/misty-scene-probe-XXXXXX.js)
SCENE_LOG=$(mktemp /tmp/misty-scene-XXXXXX.log)
SCENE_IME_LOG=$(mktemp /tmp/misty-scene-ime-XXXXXX.log)
SCENE_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-scene-$$-$RANDOM.sock"
printf '2\n' >"$SCENE_CONTROL"
printf '800x600\n' >"$SCENE_RESIZE_CONTROL"
cat >"$SCENE_CONFIG" <<'JS'
globalThis.__sceneEvents = [];
// Config評価時点で既にscene IDが割り当てられていることを確認する。
globalThis.__sceneStartupOutputs = Misty.outputs();
globalThis.__misty_on_element = (ev) => {
  globalThis.__sceneEvents.push(ev);
  return { handled: false };
};
const sceneStyle = '<style>html,body{margin:0;width:100%;height:100%}#only-a,#only-b{position:absolute;left:10px;top:10px;width:180px;height:30px}#q{position:absolute;left:10px;top:60px;width:180px;height:30px}</style>';
Misty.setOverlayFor("misty-headless-0", sceneStyle + '<div id="only-a" data-misty="a">A</div><div id="literal-host"><span id="literal">old</span></div><div id="field-host"><input id="q" data-misty="q"></div>');
Misty.setOverlayFor("misty-headless-1", sceneStyle + '<div id="only-b" data-misty="b">B</div><div id="literal-host"><span id="literal">old</span></div><div id="field-host"><input id="q" data-misty="q"></div>');
// 未接続の出力名へ設定した専用overlayも、出力集合の変化で捨てない。
// replugで出力 misty-headless-2 が増えたとき、このsource reapplies される。
Misty.setOverlayFor("misty-headless-2", sceneStyle + '<div id="only-c" data-misty="c">C</div><div id="literal-host"><span id="literal">old</span></div><div id="field-host"><input id="q" data-misty="q"></div>');
JS
scene_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
scene_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=2 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_HEADLESS_HOTPLUG_CONTROL="$SCENE_CONTROL" MISTY_HEADLESS_RESIZE_CONTROL="$SCENE_RESIZE_CONTROL" \
    MISTY_CONFIG="$SCENE_CONFIG" \
    MISTY_SOCKET="$SCENE_SOCK" MISTY_BRIDGE_PORT="$SCENE_PORT" \
    MISTY_BRIDGE_SOCK="$SCENE_BRIDGE_SOCK" \
    "$BIN" >"$SCENE_LOG" 2>&1 &
SCENE_PID=$!
scene_booted=0
for _ in $(seq 1 100); do
    if scene_get "$SCENE_BASE/api/outputs" >/dev/null 2>&1; then
        scene_booted=1
        break
    fi
    if ! kill -0 "$SCENE_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$scene_booted" = 1 ]; then pass "UiScene: headless boot"; else fail "UiScene: headless boot"; fi

scene_outputs=$(scene_get "$SCENE_BASE/api/outputs")
if echo "$scene_outputs" | python3 -c 'import json,sys; o=json.load(sys.stdin); ids=[x.get("sceneId") for x in o]; sys.exit(0 if len(o)==2 and all(isinstance(i,int) and i>0 for i in ids) and len(set(ids))==2 else 1)' 2>/dev/null; then
    pass "UiScene: outputs expose distinct scene IDs"
else
    fail "UiScene: outputs expose distinct scene IDs ($scene_outputs)"
fi
SCENE_ID0=$(echo "$scene_outputs" | python3 -c 'import json,sys; o=json.load(sys.stdin); print(next((x.get("sceneId",0) for x in o if x.get("name")=="misty-headless-0"),0))' 2>/dev/null)
SCENE_ID1=$(echo "$scene_outputs" | python3 -c 'import json,sys; o=json.load(sys.stdin); print(next((x.get("sceneId",0) for x in o if x.get("name")=="misty-headless-1"),0))' 2>/dev/null)

scene_startup=$(scene_post -d '{"code":"globalThis.__sceneStartupOutputs ?? null"}' "$SCENE_BASE/api/eval")
if echo "$scene_startup" | python3 -c 'import json,sys; o=json.load(sys.stdin).get("result") or []; ids=[x.get("sceneId") for x in o]; sys.exit(0 if len(o)==2 and all(isinstance(i,int) and i>0 for i in ids) and len(set(ids))==2 else 1)' 2>/dev/null; then
    pass "UiScene: config-time outputs expose scene IDs"
else
    fail "UiScene: config-time outputs expose scene IDs ($scene_startup)"
fi

scene_state=""
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or []); sys.exit(0 if len(s)==2 and all(x.get("hasDocument") for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or []); sys.exit(0 if len(s)==2 and all(x.get("hasDocument") for x in s) else 1)' 2>/dev/null; then
    pass "UiScene: headless prepares one document per output"
else
    fail "UiScene: headless prepares one document per output ($scene_state)"
fi
if echo "$scene_state" | python3 -c 'import json,sys; s=(json.load(sys.stdin).get("uiScenes") or []); v=[x.get("viewport") or {} for x in s]; sys.exit(0 if len(v)==2 and all(x.get("width")==800 and x.get("height")==600 and abs((x.get("scale") or 0)-1.0)<1e-9 for x in v) else 1)' 2>/dev/null; then
    pass "UiScene: state exposes canonical viewport"
else
    fail "UiScene: state exposes canonical viewport ($scene_state)"
fi

# 同じセレクタを持つdocumentもsceneごとに独立している。
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  globalThis.__sceneDom = {
    a: await Misty.dom.setText("#only-a", "A2", "misty-headless-0"),
    aWrong: await Misty.dom.setText("#only-a", "wrong", "misty-headless-1"),
    b: await Misty.dom.setText("#only-b", "B2", "misty-headless-1"),
  };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
scene_probe=""
for _ in $(seq 1 60); do
    scene_probe=$(scene_post -d '{"code":"globalThis.__sceneDom ?? null"}' "$SCENE_BASE/api/eval")
    case "$scene_probe" in *'"aWrong"'*) break ;; esac
    sleep 0.1
done
if echo "$scene_probe" | python3 -c 'import json,sys; r=(json.load(sys.stdin).get("result") or {}); sys.exit(0 if r.get("a") is True and r.get("aWrong") is False and r.get("b") is True else 1)' 2>/dev/null; then
    pass "UiScene: Misty.dom output context is isolated"
else
    fail "UiScene: Misty.dom output context is isolated ($scene_probe)"
fi

# setTextはliteral text、setHtmlだけmarkupとして解釈する。生成されたinputの
# focus可否でAPI levelから差異を観測する。
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  const made = '<input id="made" data-misty="made">';
  globalThis.__sceneMarkup = {
    literal: await Misty.dom.setText("#literal-host", made, "misty-headless-1"),
    literalFocus: await Misty.dom.focus("#made", "misty-headless-1"),
    html: await Misty.dom.setHtml("#literal-host", made, "misty-headless-1"),
    htmlFocus: await Misty.dom.focus("#made", "misty-headless-1"),
    restore: await Misty.dom.setHtml("#literal-host", '<span id="literal">old</span>', "misty-headless-1"),
  };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
scene_probe=""
for _ in $(seq 1 60); do
    scene_probe=$(scene_post -d '{"code":"globalThis.__sceneMarkup ?? null"}' "$SCENE_BASE/api/eval")
    case "$scene_probe" in *'"restore"'*) break ;; esac
    sleep 0.1
done
if echo "$scene_probe" | python3 -c 'import json,sys; r=(json.load(sys.stdin).get("result") or {}); sys.exit(0 if r.get("literal") is True and r.get("literalFocus") is False and r.get("html") is True and r.get("htmlFocus") is True and r.get("restore") is True else 1)' 2>/dev/null; then
    pass "UiScene: setText is literal and setHtml accepts markup"
else
    fail "UiScene: setText is literal and setHtml accepts markup ($scene_probe)"
fi

# 外部IMEはregistry全体で一つだけfocused sceneへ配送する。
WAYLAND_DISPLAY="$SCENE_SOCK" "$FAKE_IME_BIN" >"$SCENE_IME_LOG" 2>&1 &
SCENE_IME_PID=$!
for _ in $(seq 1 40); do
    grep -aq 'fake-ime: ready' "$SCENE_IME_LOG" 2>/dev/null && break
    sleep 0.1
done

# pointer motionはglobal座標からoutput-local座標へ変換し、hover sceneだけを更新する。
scene_post -d '{"type":"pointer-motion","x":30,"y":70}' "$SCENE_BASE/api/input" >/dev/null
sleep 0.2
scene_state=$(scene_get "$SCENE_BASE/api/state")
if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; sys.exit(0 if s.get("misty-headless-0",{}).get("hovered") is True and s.get("misty-headless-1",{}).get("hovered") is False else 1)' 2>/dev/null; then
    pass "UiScene: pointer hover routes to output 0"
else
    fail "UiScene: pointer hover routes to output 0 ($scene_state)"
fi
scene_post -d '{"type":"pointer-motion","x":830,"y":70}' "$SCENE_BASE/api/input" >/dev/null
sleep 0.2
scene_state=$(scene_get "$SCENE_BASE/api/state")
if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; sys.exit(0 if s.get("misty-headless-0",{}).get("hovered") is False and s.get("misty-headless-1",{}).get("hovered") is True else 1)' 2>/dev/null; then
    pass "UiScene: pointer hover crosses output boundary"
else
    fail "UiScene: pointer hover crosses output boundary ($scene_state)"
fi
scene_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":830,"y":70}' "$SCENE_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("uiScenes") or []; s={x.get("output"):x for x in a}; f=[x for x in a if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("output")=="misty-headless-1" and s.get("misty-headless-1",{}).get("wantsKeyboard") is True and s.get("misty-headless-0",{}).get("focused") is False); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("uiScenes") or []; s={x.get("output"):x for x in a}; f=[x for x in a if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("output")=="misty-headless-1" and s.get("misty-headless-1",{}).get("wantsKeyboard") is True and s.get("misty-headless-0",{}).get("focused") is False); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "UiScene: pointer focus selects exactly one scene"
else
    fail "UiScene: pointer focus selects exactly one scene ($scene_state)"
fi
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); i=d.get("overlayIme") or {}; c=i.get("client") or {}; v=i.get("server") or {}; a=d.get("uiScenes") or []; f=[x for x in a if x.get("focused") is True]; t=i.get("target") or {}; ct=c.get("target") or {}; pt=c.get("pendingTarget"); ok=(i.get("active") is True and c.get("wantActive") is True and c.get("entered") is True and c.get("enabled") is True and v.get("focus")=="overlay" and v.get("activeTextInput")=="overlay" and len(f)==1 and t==ct and t.get("sceneId")==f[0].get("sceneId") and t.get("generation")==ct.get("generation") and (pt is None or pt==t)); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); i=d.get("overlayIme") or {}; c=i.get("client") or {}; v=i.get("server") or {}; a=d.get("uiScenes") or []; f=[x for x in a if x.get("focused") is True]; t=i.get("target") or {}; ct=c.get("target") or {}; pt=c.get("pendingTarget"); ok=(i.get("active") is True and c.get("wantActive") is True and c.get("entered") is True and c.get("enabled") is True and v.get("focus")=="overlay" and v.get("activeTextInput")=="overlay" and len(f)==1 and t==ct and t.get("sceneId")==f[0].get("sceneId") and t.get("generation")==ct.get("generation") and (pt is None or pt==t)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "UiScene: state exposes overlay IME client/server lifecycle"
else
    fail "UiScene: state exposes overlay IME client/server lifecycle ($scene_state)"
fi

# 要素eventは出力名とscene IDを常に持ち、focused sceneのDOM contextと一致する。
scene_events=""
for _ in $(seq 1 40); do
    scene_events=$(scene_post -d '{"code":"globalThis.__sceneEvents ?? []"}' "$SCENE_BASE/api/eval")
    if echo "$scene_events" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; sys.exit(0 if any(x.get("kind")=="click" and x.get("output")=="misty-headless-1" for x in e) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_events" | SCENE_ID1="$SCENE_ID1" python3 -c 'import json,os,sys; e=json.load(sys.stdin).get("result") or []; wanted=int(os.environ["SCENE_ID1"]); ok=any(x.get("kind")=="click" and x.get("output")=="misty-headless-1" and x.get("sceneId")==wanted for x in e) and any(x.get("kind")=="focus" and x.get("output")=="misty-headless-1" and x.get("sceneId")==wanted for x in e); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "UiScene: element events carry output and scene ID"
else
    fail "UiScene: element events carry output and scene ID ($scene_events)"
fi

# IME commitと直接キー入力は、global focused scene以外へ漏らさない。
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; sys.exit(0 if (s.get("misty-headless-1",{}).get("focusedTextLen") or 0)>0 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
scene_len1_before=$(echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; print(s.get("misty-headless-1",{}).get("focusedTextLen") or 0)' 2>/dev/null)
if [ "${scene_len1_before:-0}" -gt 0 ] 2>/dev/null; then
    pass "UiScene: IME commit reaches focused scene"
else
    fail "UiScene: IME commit reaches focused scene ($scene_state)"
fi
scene_post -d '{"type":"key","code":30,"pressed":true,"forward":true}' "$SCENE_BASE/api/input" >/dev/null
scene_post -d '{"type":"key","code":30,"pressed":false,"forward":true}' "$SCENE_BASE/api/input" >/dev/null
for _ in $(seq 1 40); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    scene_len1_after=$(echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; print(s.get("misty-headless-1",{}).get("focusedTextLen") or 0)' 2>/dev/null)
    [ "${scene_len1_after:-0}" -gt "${scene_len1_before:-0}" ] 2>/dev/null && break
    sleep 0.1
done
if [ "${scene_len1_after:-0}" -gt "${scene_len1_before:-0}" ] 2>/dev/null; then
    pass "UiScene: keyboard input reaches focused scene"
else
    fail "UiScene: keyboard input reaches focused scene ($scene_len1_before -> $scene_len1_after)"
fi

# focusをoutput 0へ移すとIME targetも切り替わり、output 1の値は変化しない。
scene_post -d '{"type":"pointer-motion","x":30,"y":70}' "$SCENE_BASE/api/input" >/dev/null
scene_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":30,"y":70}' "$SCENE_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; sys.exit(0 if s.get("misty-headless-0",{}).get("focused") is True and (s.get("misty-headless-0",{}).get("focusedTextLen") or 0)>0 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
scene_len0=$(echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; print(s.get("misty-headless-0",{}).get("focusedTextLen") or 0)' 2>/dev/null)
scene_len1=$(echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; print(s.get("misty-headless-1",{}).get("focusedTextLen") or 0)' 2>/dev/null)
if [ "${scene_len0:-0}" -gt 0 ] 2>/dev/null && [ "${scene_len1:-0}" -eq 0 ] 2>/dev/null; then
    pass "UiScene: IME target switches with global focus"
else
    fail "UiScene: IME target switches with global focus (out0=$scene_len0 out1=$scene_len1/$scene_len1_after)"
fi
scene_post -d '{"type":"key","code":48,"pressed":true,"forward":true}' "$SCENE_BASE/api/input" >/dev/null
scene_post -d '{"type":"key","code":48,"pressed":false,"forward":true}' "$SCENE_BASE/api/input" >/dev/null
for _ in $(seq 1 40); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    scene_len0_after=$(echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; print(s.get("misty-headless-0",{}).get("focusedTextLen") or 0)' 2>/dev/null)
    scene_len1_final=$(echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; print(s.get("misty-headless-1",{}).get("focusedTextLen") or 0)' 2>/dev/null)
    [ "${scene_len0_after:-0}" -gt "${scene_len0:-0}" ] 2>/dev/null && break
    sleep 0.1
done
if [ "${scene_len0_after:-0}" -gt "${scene_len0:-0}" ] 2>/dev/null && [ "${scene_len1_final:-0}" -eq 0 ] 2>/dev/null; then
    pass "UiScene: keyboard delivery stays on focused scene"
else
    fail "UiScene: keyboard delivery stays on focused scene (out0=$scene_len0->$scene_len0_after out1=$scene_len1_after->$scene_len1_final)"
fi

# Misty.dom.focusも出力contextで切り替えられる。未指定時はfocused sceneが対象。
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  globalThis.__sceneFocus = {
    bFirst: await Misty.dom.focus("#q", "misty-headless-1"),
    a: await Misty.dom.focus("#q", "misty-headless-0"),
    b: await Misty.dom.focus("#q", "misty-headless-1"),
    bDefault: await Misty.dom.setText("#only-b", "B3"),
  };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
scene_probe=""
for _ in $(seq 1 60); do
    scene_probe=$(scene_post -d '{"code":"globalThis.__sceneFocus ?? null"}' "$SCENE_BASE/api/eval")
    case "$scene_probe" in *'"bDefault"'*) break ;; esac
    sleep 0.1
done
if echo "$scene_probe" | python3 -c 'import json,sys; r=(json.load(sys.stdin).get("result") or {}); sys.exit(0 if r.get("bFirst") is True and r.get("a") is True and r.get("b") is True and r.get("bDefault") is True else 1)' 2>/dev/null; then
    pass "UiScene: Misty.dom focus/output context and default target"
else
    fail "UiScene: Misty.dom focus/output context and default target ($scene_probe)"
fi

# blurしてもscene-local text inputは保持され、再focus時に復元される。
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    scene_len1_restored=$(echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; print(s.get("misty-headless-1",{}).get("focusedTextLen") or 0)' 2>/dev/null)
    if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; sys.exit(0 if s.get("misty-headless-1",{}).get("focused") is True else 1)' 2>/dev/null && [ "${scene_len1_restored:-0}" -ge "${scene_len1_after:-0}" ] 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if [ "${scene_len1_restored:-0}" -ge "${scene_len1_after:-0}" ] 2>/dev/null; then
    pass "UiScene: text input state survives focus switch"
else
    fail "UiScene: text input state survives focus switch ($scene_len1_after -> $scene_len1_restored)"
fi

# focused inputをDOM mutationで削除すると、global focus/IME recipientを解除する。
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  globalThis.__sceneRemove = {
    removed: await Misty.dom.setHtml("#field-host", "", "misty-headless-1"),
  };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s={x.get("output"):x for x in (d.get("uiScenes") or [])}; i=d.get("overlayIme") or {}; c=i.get("client") or {}; v=i.get("server") or {}; sys.exit(0 if s.get("misty-headless-1",{}).get("focused") is False and s.get("misty-headless-1",{}).get("wantsKeyboard") is False and i.get("active") is False and c.get("wantActive") is False and c.get("enabled") is False and v.get("activeTextInput")=="none" else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s={x.get("output"):x for x in (d.get("uiScenes") or [])}; i=d.get("overlayIme") or {}; c=i.get("client") or {}; v=i.get("server") or {}; sys.exit(0 if s.get("misty-headless-1",{}).get("focused") is False and s.get("misty-headless-1",{}).get("wantsKeyboard") is False and i.get("active") is False and c.get("wantActive") is False and c.get("enabled") is False and v.get("activeTextInput")=="none" else 1)' 2>/dev/null; then
    pass "UiScene: removing focused input clears global focus and IME"
else
    fail "UiScene: removing focused input clears global focus and IME ($scene_state)"
fi

# inputを戻してfocusし直してからdisabled属性を追加する。
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  globalThis.__sceneRestore = {
    restored: await Misty.dom.setHtml("#field-host", '<input id="q" data-misty="q">', "misty-headless-1"),
    focused: await Misty.dom.focus("#q", "misty-headless-1"),
  };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("uiScenes") or []; s={x.get("output"):x for x in a}; f=[x for x in a if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("output")=="misty-headless-1" and s.get("misty-headless-1",{}).get("wantsKeyboard") is True and s.get("misty-headless-0",{}).get("focused") is False); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  globalThis.__sceneDisable = {
    disabled: await Misty.dom.setAttribute("#q", "disabled", "", "misty-headless-1"),
  };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s={x.get("output"):x for x in (d.get("uiScenes") or [])}; i=d.get("overlayIme") or {}; c=i.get("client") or {}; v=i.get("server") or {}; sys.exit(0 if s.get("misty-headless-1",{}).get("focused") is False and s.get("misty-headless-1",{}).get("wantsKeyboard") is False and i.get("active") is False and c.get("enabled") is False and v.get("activeTextInput")=="none" else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s={x.get("output"):x for x in (d.get("uiScenes") or [])}; i=d.get("overlayIme") or {}; c=i.get("client") or {}; v=i.get("server") or {}; sys.exit(0 if s.get("misty-headless-1",{}).get("focused") is False and s.get("misty-headless-1",{}).get("wantsKeyboard") is False and i.get("active") is False and c.get("enabled") is False and v.get("activeTextInput")=="none" else 1)' 2>/dev/null; then
    pass "UiScene: disabling focused input clears global focus and IME"
else
    fail "UiScene: disabling focused input clears global focus and IME ($scene_state)"
fi

# overlay disable境界では、DOM focus/IME/animationを明示的に解除する。
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  await Misty.dom.removeAttribute("#q", "disabled", "misty-headless-1");
  await Misty.dom.focus("#q", "misty-headless-1");
  globalThis.__sceneOverlayDisabled = { disabled: Misty.configure({ overlay: false }) };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    scene_config=$(scene_get "$SCENE_BASE/api/config")
    if echo "$scene_config" | python3 -c 'import json,sys; sys.exit(0 if (json.load(sys.stdin).get("render") or {}).get("overlay") is False else 1)' 2>/dev/null && \
       echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("uiScenes") or []; i=d.get("overlayIme") or {}; c=i.get("client") or {}; v=i.get("server") or {}; sys.exit(0 if all(x.get("focused") is False and x.get("wantsKeyboard") is False and x.get("animating") is False for x in s) and i.get("active") is False and c.get("enabled") is False and v.get("activeTextInput")=="none" else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_config" | python3 -c 'import json,sys; sys.exit(0 if (json.load(sys.stdin).get("render") or {}).get("overlay") is False else 1)' 2>/dev/null && \
   echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("uiScenes") or []; i=d.get("overlayIme") or {}; c=i.get("client") or {}; v=i.get("server") or {}; sys.exit(0 if all(x.get("focused") is False and x.get("wantsKeyboard") is False and x.get("animating") is False for x in s) and i.get("active") is False and c.get("enabled") is False and v.get("activeTextInput")=="none" else 1)' 2>/dev/null; then
    pass "UiScene: overlay disable clears focus, IME, and animation"
else
    fail "UiScene: overlay disable clears focus, IME, and animation ($scene_state / $scene_config)"
fi
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  Misty.configure({ overlay: true });
  await Misty.dom.focus("#q", "misty-headless-1");
  globalThis.__sceneOverlayRestored = true;
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s={x.get("output"):x for x in (d.get("uiScenes") or [])}; i=d.get("overlayIme") or {}; c=i.get("client") or {}; sys.exit(0 if s.get("misty-headless-1",{}).get("focused") is True and i.get("active") is True and c.get("enabled") is True else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done

# source差し替えでfocused documentを失うsceneは、global focusとIMEも解除する。
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  await Misty.dom.focus("#q", "misty-headless-0");
  globalThis.__sceneSourceFocus = true;
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
sleep 0.3
scene_replacement=$(python3 -c 'import json; h="<style>html,body{margin:0;width:100%;height:100%}#only-a{position:absolute;left:10px;top:10px;width:180px;height:30px}</style><div id=\"only-a\" data-misty=\"a\" data-version=\"2\">A2</div><div id=\"only-b\">B2</div>"; print(json.dumps({"output":"misty-headless-0","html":h}))')
scene_post -d "$scene_replacement" "$SCENE_BASE/api/overlay-for" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; sys.exit(0 if s.get("misty-headless-0",{}).get("focused") is False and s.get("misty-headless-0",{}).get("wantsKeyboard") is False else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; sys.exit(0 if s.get("misty-headless-0",{}).get("focused") is False and s.get("misty-headless-0",{}).get("wantsKeyboard") is False and s.get("misty-headless-0",{}).get("hasDocument") is True else 1)' 2>/dev/null; then
    pass "UiScene: source replacement clears focused scene and IME"
else
    fail "UiScene: source replacement clears focused scene and IME ($scene_state)"
fi

# focused outputをunplugするとscene/documentを破棄し、replugは新しいscene IDを持つ。
# 以前のfocus切替で記録済みのclickをbaseline扱いしないよう、setup click前の
# event数を取得し、その後に追加された古いsceneのclickを基準にする。
scene_events_before_setup=$(scene_post -d '{"code":"globalThis.__sceneEvents ?? []"}' "$SCENE_BASE/api/eval")
scene_event_before=$(echo "$scene_events_before_setup" | python3 -c 'import json,sys; print(len(json.load(sys.stdin).get("result") or []))' 2>/dev/null || echo 0)
scene_post -d '{"type":"pointer-motion","x":830,"y":70}' "$SCENE_BASE/api/input" >/dev/null
scene_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":830,"y":70}' "$SCENE_BASE/api/input" >/dev/null
# setup clickが実際に古いsceneへ届いたことを確認してからbaselineを撮る。
scene_event_baseline=0
for _ in $(seq 1 60); do
    scene_events_setup=$(scene_post -d '{"code":"globalThis.__sceneEvents ?? []"}' "$SCENE_BASE/api/eval")
    scene_event_baseline=$(echo "$scene_events_setup" | SCENE_ID1="$SCENE_ID1" SCENE_EVENT_BEFORE="$scene_event_before" python3 -c 'import json,os,sys; e=json.load(sys.stdin).get("result") or []; old=int(os.environ["SCENE_ID1"]); base=int(os.environ["SCENE_EVENT_BEFORE"]); tail=e[base:]; ok=any(x.get("sceneId")==old and x.get("kind")=="click" for x in tail); print(len(e) if ok else 0)' 2>/dev/null || echo 0)
    [ "${scene_event_baseline:-0}" -gt "${scene_event_before:-0}" ] 2>/dev/null && break
    sleep 0.05
done
printf '1\n' >"$SCENE_CONTROL"
# unplug通知とinputを同一周 vicinityへ投入する。backendはinput dispatch前に
# hotplugとscene registryを同期するため、removed outputへfocusを移すstale inputはrouteしない。
scene_post -d '{"type":"pointer-motion","x":830,"y":70}' "$SCENE_BASE/api/input" >/dev/null
scene_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":830,"y":70}' "$SCENE_BASE/api/input" >/dev/null
for _ in $(seq 1 80); do
    scene_outputs=$(scene_get "$SCENE_BASE/api/outputs")
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_outputs" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==1 else 1)' 2>/dev/null && \
       echo "$scene_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if len(s)==1 and not any(x.get("output")=="misty-headless-1" for x in s) and not any(x.get("focused") for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
scene_events_after_unplug=$(scene_post -d '{"code":"globalThis.__sceneEvents ?? []"}' "$SCENE_BASE/api/eval")
if echo "$scene_outputs" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==1 else 1)' 2>/dev/null && \
   echo "$scene_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if len(s)==1 and not any(x.get("output")=="misty-headless-1" for x in s) and not any(x.get("focused") for x in s) else 1)' 2>/dev/null && \
   echo "$scene_events_after_unplug" | SCENE_ID1="$SCENE_ID1" SCENE_EVENT_BASELINE="$scene_event_baseline" python3 -c 'import json,os,sys; e=json.load(sys.stdin).get("result") or []; base=int(os.environ["SCENE_EVENT_BASELINE"]); old=int(os.environ["SCENE_ID1"]); tail=e[base:]; kinds={"click","focus","enter","leave","blur"}; ok=(not any(x.get("sceneId")==old and x.get("kind") in kinds for x in tail)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "UiScene: unplug destroys output scene before stale input"
else
    fail "UiScene: unplug destroys output scene ($scene_outputs / $scene_state / $scene_events_after_unplug)"
fi
printf '2\n' >"$SCENE_CONTROL"
for _ in $(seq 1 80); do
    scene_outputs=$(scene_get "$SCENE_BASE/api/outputs")
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_outputs" | python3 -c 'import json,sys; o=json.load(sys.stdin); sys.exit(0 if len(o)==2 and any(x.get("name")=="misty-headless-2" and x.get("sceneId") for x in o) else 1)' 2>/dev/null && \
       echo "$scene_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if len(s)==2 and all(x.get("hasDocument") for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
SCENE_NEW_ID=$(echo "$scene_outputs" | python3 -c 'import json,sys; o=json.load(sys.stdin); print(next((x.get("sceneId",0) for x in o if x.get("name")=="misty-headless-2"),0))' 2>/dev/null)
if [ "${SCENE_NEW_ID:-0}" -gt 0 ] 2>/dev/null && [ "${SCENE_NEW_ID:-0}" != "${SCENE_ID1:-0}" ] 2>/dev/null; then
    pass "UiScene: replug creates a new scene ID"
else
    fail "UiScene: replug creates a new scene ID (old=$SCENE_ID1 new=$SCENE_NEW_ID)"
fi

# replugで増えた出力には、未接続時に設定した per-output source reapplies される。
# detachでsource policyを消さないため、専用overlayのdocumentが準備される。
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  globalThis.__sceneReplugSource = {
    c: await Misty.dom.setText("#only-c", "C2", "misty-headless-2"),
    other: await Misty.dom.setText("#only-c", "wrong", "misty-headless-0"),
  };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
scene_probe=""
for _ in $(seq 1 60); do
    scene_probe=$(scene_post -d '{"code":"globalThis.__sceneReplugSource ?? null"}' "$SCENE_BASE/api/eval")
    case "$scene_probe" in *'"other"'*) break ;; esac
    sleep 0.1
done
if echo "$scene_probe" | python3 -c 'import json,sys; r=(json.load(sys.stdin).get("result") or {}); sys.exit(0 if r.get("c") is True and r.get("other") is False else 1)' 2>/dev/null; then
    pass "UiScene: replug applies the retained per-output source"
else
    fail "UiScene: replug applies the retained per-output source ($scene_probe)"
fi

# focused sceneがない場合のMisty.dom既定先はactive output。
scene_post -d '{"type":"pointer-motion","x":30,"y":300}' "$SCENE_BASE/api/input" >/dev/null
sleep 0.2
cat >"$SCENE_PROBE" <<'JS'
(async () => {
  globalThis.__sceneDefault = {
    active: await Misty.dom.setText("#only-a", "active-output"),
  };
})()
JS
scene_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$SCENE_PROBE")
scene_post -d "$scene_payload" "$SCENE_BASE/api/eval" >/dev/null
scene_probe=""
for _ in $(seq 1 60); do
    scene_probe=$(scene_post -d '{"code":"globalThis.__sceneDefault ?? null"}' "$SCENE_BASE/api/eval")
    case "$scene_probe" in *'"active"'*) break ;; esac
    sleep 0.1
done
if echo "$scene_probe" | python3 -c 'import json,sys; r=(json.load(sys.stdin).get("result") or {}); sys.exit(0 if r.get("active") is True else 1)' 2>/dev/null; then
    pass "UiScene: Misty.dom default falls back to active output"
else
    fail "UiScene: Misty.dom default falls back to active output ($scene_probe)"
fi

# resizeはinput dispatch前にscene viewportへ反映する。旧viewport (800px)では
# x=830のinput要素へ到達できないが、new viewport (1200px)では到達できる。
# ここで保証するのは「resize変更の完了barrier後のinput」で、control file
# 書き込みとHTTP requestの同一瞬時をatomicに扱う契約ではない。
scene_far_html='<style>html,body{margin:0;width:100%;height:100%}#far{position:absolute;left:830px;top:10px;width:100px;height:30px}</style><div id="only-a" data-misty="a">A</div><input id="far" data-misty="far">'
scene_replacement=$(python3 -c 'import json,sys; print(json.dumps({"output":"misty-headless-0","html":sys.argv[1]}))' "$scene_far_html")
scene_post -d "$scene_replacement" "$SCENE_BASE/api/overlay-for" >/dev/null
printf '1200x600\n' >"$SCENE_RESIZE_CONTROL"
for _ in $(seq 1 80); do
    scene_outputs=$(scene_get "$SCENE_BASE/api/outputs")
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_outputs" | python3 -c 'import json,sys; o=json.load(sys.stdin); x=next((x for x in o if x.get("name")=="misty-headless-0"),{}); sys.exit(0 if x.get("w")==1200 else 1)' 2>/dev/null && \
       echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; v=(s.get("misty-headless-0",{}).get("viewport") or {}); sys.exit(0 if v.get("width")==1200 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
scene_post -d '{"type":"pointer-motion","x":830,"y":20}' "$SCENE_BASE/api/input" >/dev/null
scene_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":830,"y":20}' "$SCENE_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; v=(s.get("misty-headless-0",{}).get("viewport") or {}); sys.exit(0 if v.get("width")==1200 and s.get("misty-headless-0",{}).get("focused") is True and s.get("misty-headless-0",{}).get("wantsKeyboard") is True else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | python3 -c 'import json,sys; s={x.get("output"):x for x in (json.load(sys.stdin).get("uiScenes") or [])}; v=(s.get("misty-headless-0",{}).get("viewport") or {}); sys.exit(0 if v.get("width")==1200 and s.get("misty-headless-0",{}).get("focused") is True and s.get("misty-headless-0",{}).get("wantsKeyboard") is True else 1)' 2>/dev/null; then
    pass "UiScene: resize updates viewport before post-barrier input"
else
    fail "UiScene: resize updates viewport before post-barrier input ($scene_state)"
fi

# テーマ (E-3): 共有テーマと出力別テーマが scene 単位で反映される。
# 注意: テーマ変更はscene documentを作り直すためfocus/IMEも解除される。
# ここではUiSceneのfocus依存テストの**後**に置いて、互いを壊さないようにする。
echo "== theme (E-3) =="
# live出力名を実測する (hotplug試験で出力名が入れ替わっているため)。
# scene_out_main = per-output patch の対象、scene_out_other = global のみ chaseする出力。
scene_outputs=$(scene_get "$SCENE_BASE/api/outputs")
scene_out_main=$(echo "$scene_outputs" | python3 -c 'import json,sys; o=json.load(sys.stdin); print(next((x.get("name") for x in o if x.get("name")!="misty-headless-0"), "misty-headless-0"))' 2>/dev/null)
scene_out_other="misty-headless-0"
scene_theme=$(scene_get "$SCENE_BASE/api/theme")
if echo "$scene_theme" | python3 -c 'import json,sys; d=json.load(sys.stdin); g=d.get("global") or {}; sys.exit(0 if g.get("accent") and "perOutput" in d else 1)' 2>/dev/null; then
    pass "theme: API exposes the global theme and per-output patches"
else
    fail "theme: API exposes the global theme and per-output patches ($scene_theme)"
fi

# 共有テーマの変更は即座に公開へ反映される。
scene_post -d '{"code":"Misty.theme.set({accent: \"#ff0000\"})"}' "$SCENE_BASE/api/eval" >/dev/null
scene_theme=""
for _ in $(seq 1 60); do
    scene_theme=$(scene_get "$SCENE_BASE/api/theme")
    if echo "$scene_theme" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if (d.get("global") or {}).get("accent")=="#ff0000" else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_theme" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if (d.get("global") or {}).get("accent")=="#ff0000" else 1)' 2>/dev/null; then
    pass "theme: set() updates the global theme"
else
    fail "theme: set() updates the global theme ($scene_theme)"
fi

# 出力別テーマは global への相対差分として保存され、
# 出力ごとの「有効テーマ」にだけ反映される。
scene_post -d "{\"code\":\"Misty.theme.setFor(\\\"$scene_out_main\\\", {accent: \\\"#00ff00\\\"})\"}" "$SCENE_BASE/api/eval" >/dev/null
scene_state=""
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | SCENE_OUT_MAIN="$scene_out_main" SCENE_OUT_OTHER="$scene_out_other" python3 -c 'import json,os,sys; d=json.load(sys.stdin); e=(d.get("theme") or {}).get("effective") or {}; main=os.environ["SCENE_OUT_MAIN"]; other=os.environ["SCENE_OUT_OTHER"]; sys.exit(0 if (e.get(main) or {}).get("accent")=="#00ff00" and (e.get(other) or {}).get("accent")=="#ff0000" else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | SCENE_OUT_MAIN="$scene_out_main" SCENE_OUT_OTHER="$scene_out_other" python3 -c 'import json,os,sys; d=json.load(sys.stdin); e=(d.get("theme") or {}).get("effective") or {}; main=os.environ["SCENE_OUT_MAIN"]; other=os.environ["SCENE_OUT_OTHER"]; sys.exit(0 if (e.get(main) or {}).get("accent")=="#00ff00" and (e.get(other) or {}).get("accent")=="#ff0000" else 1)' 2>/dev/null; then
    pass "theme: per-output theme applies to that output only"
else
    fail "theme: per-output theme applies to that output only ($scene_state)"
fi

# global を変えても出力別 patch は相対のまま追従する。
scene_post -d '{"code":"Misty.theme.set({accent: \"#0000ff\"})"}' "$SCENE_BASE/api/eval" >/dev/null
scene_state=""
for _ in $(seq 1 60); do
    scene_state=$(scene_get "$SCENE_BASE/api/state")
    if echo "$scene_state" | SCENE_OUT_MAIN="$scene_out_main" SCENE_OUT_OTHER="$scene_out_other" python3 -c 'import json,os,sys; d=json.load(sys.stdin); e=(d.get("theme") or {}).get("effective") or {}; main=os.environ["SCENE_OUT_MAIN"]; other=os.environ["SCENE_OUT_OTHER"]; sys.exit(0 if (e.get(main) or {}).get("accent")=="#00ff00" and (e.get(other) or {}).get("accent")=="#0000ff" else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_state" | SCENE_OUT_MAIN="$scene_out_main" SCENE_OUT_OTHER="$scene_out_other" python3 -c 'import json,os,sys; d=json.load(sys.stdin); e=(d.get("theme") or {}).get("effective") or {}; main=os.environ["SCENE_OUT_MAIN"]; other=os.environ["SCENE_OUT_OTHER"]; sys.exit(0 if (e.get(main) or {}).get("accent")=="#00ff00" and (e.get(other) or {}).get("accent")=="#0000ff" else 1)' 2>/dev/null; then
    pass "theme: per-output patch stays relative to the global theme"
else
    fail "theme: per-output patch stays relative to the global theme ($scene_state)"
fi

# 不正な色 (CSS injection attempt) は拒否され、テーマが壊れない。
scene_post -d '{"code":"Misty.theme.set({accent: \"red;} body{display:none}\"})"}' "$SCENE_BASE/api/eval" >/dev/null
sleep 0.5
scene_theme=$(scene_get "$SCENE_BASE/api/theme")
if echo "$scene_theme" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if (d.get("global") or {}).get("accent")=="#0000ff" else 1)' 2>/dev/null; then
    pass "theme: invalid colors are rejected without corrupting the theme"
else
    fail "theme: invalid colors are rejected without corrupting the theme ($scene_theme)"
fi

# テーマ変更は theme-changed イベントで通知される。
scene_post -d '{"code":"globalThis.__themeEvents = []; Misty.on(\"theme-changed\", (e) => { globalThis.__themeEvents.push(e); }); Misty.theme.set({accent: \"#123456\"});"}' "$SCENE_BASE/api/eval" >/dev/null
scene_events=""
for _ in $(seq 1 60); do
    scene_events=$(scene_post -d '{"code":"globalThis.__themeEvents ?? []"}' "$SCENE_BASE/api/eval")
    if echo "$scene_events" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; sys.exit(0 if any(x.get("type")=="theme-changed" for x in e) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_events" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; sys.exit(0 if any(x.get("type")=="theme-changed" for x in e) else 1)' 2>/dev/null; then
    pass "theme: changes emit the theme-changed event"
else
    fail "theme: changes emit the theme-changed event ($scene_events)"
fi

# 空 patch で出力別テーマを解除すると global へ戻る。
scene_post -d "{\"code\":\"Misty.theme.setFor(\\\"$scene_out_main\\\", {})\"}" "$SCENE_BASE/api/eval" >/dev/null
scene_theme=""
for _ in $(seq 1 60); do
    scene_theme=$(scene_get "$SCENE_BASE/api/theme")
    if echo "$scene_theme" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if not (d.get("perOutput") or {}) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$scene_theme" | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if not (d.get("perOutput") or {}) else 1)' 2>/dev/null; then
    pass "theme: an empty per-output patch clears the override"
else
    fail "theme: an empty per-output patch clears the override ($scene_theme)"
fi

# 通知 API 削除の回帰 (E-5)。コアは通知 UI / キュー / API を同梱しない。
echo "== notification API removed (E-5) =="
notif_code() {  # notif_code <method> <path> [body]
    local method="$1" path="$2" body="${3:-}"
    if [ -n "$body" ]; then
        command curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X "$method" \
            -H 'Content-Type: text/plain' -H "X-Misty-Token: $TOKEN" \
            -d "$body" "$SCENE_BASE$path" 2>/dev/null
    else
        command curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X "$method" \
            -H "X-Misty-Token: $TOKEN" "$SCENE_BASE$path" 2>/dev/null
    fi
}
if [ "$(notif_code POST /api/notify '{"title":"x"}')" = "404" ]; then
    pass "notification: POST /api/notify is removed (404)"
else
    fail "notification: POST /api/notify is removed (got $(notif_code POST /api/notify '{"title":"x"}'))"
fi
if [ "$(notif_code POST /api/notify/dismiss '{"id":"x"}')" = "404" ]; then
    pass "notification: POST /api/notify/dismiss is removed (404)"
else
    fail "notification: POST /api/notify/dismiss is removed (got $(notif_code POST /api/notify/dismiss '{"id":"x"}'))"
fi
if [ "$(notif_code GET /api/notifications)" = "404" ]; then
    pass "notification: GET /api/notifications is removed (404)"
else
    fail "notification: GET /api/notifications is removed (got $(notif_code GET /api/notifications))"
fi
if [ "$(notif_code GET /api/notification-zone)" = "404" ]; then
    pass "notification: GET /api/notification-zone is removed (404)"
else
    fail "notification: GET /api/notification-zone is removed (got $(notif_code GET /api/notification-zone))"
fi

scene_notif_state=$(scene_get "$SCENE_BASE/api/state")
if echo "$scene_notif_state" | python3 -c '
import json,sys
d = json.load(sys.stdin)
scenes = d.get("uiScenes") or []
ok = ("notifications" not in d and "notificationZone" not in d
      and all("notification" not in x for x in scenes))
sys.exit(0 if ok else 1)
' 2>/dev/null; then
    pass "notification: /api/state has no notification fields or scenes"
else
    fail "notification: /api/state has no notification fields or scenes ($scene_notif_state)"
fi

notif_api=$(scene_post -d '{"code":"[typeof Misty.notify, typeof Misty.dismissNotification, typeof Misty.notifications, typeof Misty.notificationZone]"}' "$SCENE_BASE/api/eval" 2>/dev/null)
if echo "$notif_api" | python3 -c 'import json,sys; d=json.load(sys.stdin); r=d.get("result"); sys.exit(0 if d.get("ok") and r==["undefined","undefined","undefined","undefined"] else 1)' 2>/dev/null; then
    pass "notification: JS notification APIs are undefined"
else
    fail "notification: JS notification APIs are undefined ($notif_api)"
fi

notif_cfg_out=$(mktemp /tmp/misty-notif-cfg-XXXXXX.json)
notif_cfg_code=$(command curl -s -o "$notif_cfg_out" -w '%{http_code}' --max-time 5 -X POST \
    -H 'Content-Type: text/plain' -H "X-Misty-Token: $TOKEN" \
    -d '{"notifications":{"zoneHint":false}}' "$SCENE_BASE/api/configure" 2>/dev/null)
if [ "$notif_cfg_code" = "400" ] && python3 -c '
import json,sys
d = json.load(open(sys.argv[1]))
sys.exit(0 if d.get("ok") is False and "notifications" in str(d.get("errors") or d) else 1)
' "$notif_cfg_out" 2>/dev/null; then
    pass "notification: POST /api/configure rejects notifications (400)"
else
    fail "notification: POST /api/configure rejects notifications (code=$notif_cfg_code body=$(cat "$notif_cfg_out" 2>/dev/null))"
fi
rm -f "$notif_cfg_out"


stop_pid "$SCENE_IME_PID"
SCENE_IME_PID=""
stop_pid "$SCENE_PID"
SCENE_PID=""
if [ -s "$SCENE_LOG" ]; then
    cp "$SCENE_LOG" /tmp/misty-scene-last.log
fi
rm -f "$RUNTIME_DIR/$SCENE_SOCK" "$RUNTIME_DIR/$SCENE_SOCK.lock" "$SCENE_BRIDGE_SOCK"
rm -f "$SCENE_CONTROL" "$SCENE_RESIZE_CONTROL" "$SCENE_CONFIG" "$SCENE_PROBE" "$SCENE_LOG" "$SCENE_IME_LOG"

# 設定が無い場合の Rust フォールバック起動 (2026-12-16 分離の回帰)。
# 既定テンプレートはバイナリ同梱ではなく実行時読込。明示パスが無い場合は
# 別テンプレートへフォールバックせず、Rustグリッド+内蔵キーバインドで起動する。
echo "== missing JS config uses Rust fallback (headless) =="
RUSTFB_SOCK="wayland-misty-rustfb-$$-$RANDOM"
RUSTFB_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
RUSTFB_BASE="http://127.0.0.1:$RUSTFB_PORT"
RUSTFB_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-rustfb-$$-$RANDOM.sock"
RUSTFB_CONFIG="/tmp/misty-missing-config-$$-$RANDOM.js"
RUSTFB_LOG=$(mktemp /tmp/misty-rustfb-XXXXXX.log)
rm -f "$RUSTFB_CONFIG" "$RUNTIME_DIR/$RUSTFB_SOCK" "$RUNTIME_DIR/$RUSTFB_SOCK.lock" \
    "$RUSTFB_BRIDGE_SOCK"
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$RUSTFB_CONFIG" \
    MISTY_SOCKET="$RUSTFB_SOCK" MISTY_BRIDGE_PORT="$RUSTFB_PORT" \
    MISTY_BRIDGE_SOCK="$RUSTFB_BRIDGE_SOCK" \
    "$BIN" >"$RUSTFB_LOG" 2>&1 &
RUSTFB_PID=$!
rustfb_booted=0
for _ in $(seq 1 100); do
    if curl -sf --max-time 1 "$RUSTFB_BASE/api/output" >/dev/null 2>&1; then
        rustfb_booted=1
        break
    fi
    if ! kill -0 "$RUSTFB_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$rustfb_booted" = 1 ]; then
    pass "rust fallback: boots with missing JS config"
else
    fail "rust fallback: boots with missing JS config"
fi
if grep -aq 'no JS config file, using Rust fallback' "$RUSTFB_LOG"; then
    pass "rust fallback: logs the Rust fallback path"
else
    fail "rust fallback: logs the Rust fallback path"
fi
rustfb_state=$(curl -sf --max-time 2 "$RUSTFB_BASE/api/state" 2>/dev/null)
if echo "$rustfb_state" | python3 -c '
import json,sys
d = json.load(sys.stdin)
scenes = d.get("uiScenes") or []
ok = ("notifications" not in d and "notificationZone" not in d
      and all("notification" not in x for x in scenes))
sys.exit(0 if ok else 1)
' 2>/dev/null; then
    pass "rust fallback: bridge state has no notification fields"
else
    fail "rust fallback: bridge state has no notification fields ($rustfb_state)"
fi
rustfb_api=$(post -d '{"code":"({ui:typeof Misty.ui,notify:typeof Misty.notify,dismiss:typeof Misty.dismissNotification,notifications:typeof Misty.notifications,zone:typeof Misty.notificationZone})"}' "$RUSTFB_BASE/api/eval" 2>/dev/null)
if echo "$rustfb_api" | python3 -c '
import json,sys
d = json.load(sys.stdin)
r = d.get("result") or {}
want = {"ui":"undefined","notify":"undefined","dismiss":"undefined","notifications":"undefined","zone":"undefined"}
sys.exit(0 if d.get("ok") and all(r.get(k) == v for k, v in want.items()) else 1)
' 2>/dev/null; then
    pass "rust fallback: Misty.ui and notification APIs are not bundled"
else
    fail "rust fallback: Misty.ui and notification APIs are not bundled ($rustfb_api)"
fi
rustfb_cfg_out=$(mktemp /tmp/misty-rustfb-cfg-XXXXXX.json)
rustfb_cfg_code=$(command curl -s -o "$rustfb_cfg_out" -w '%{http_code}' --max-time 5 -X POST \
    -H 'Content-Type: text/plain' -H "X-Misty-Token: $TOKEN" \
    -d '{"notifications":{"zoneHint":false}}' "$RUSTFB_BASE/api/configure" 2>/dev/null)
if [ "$rustfb_cfg_code" = "400" ] && python3 -c '
import json,sys
d = json.load(open(sys.argv[1]))
sys.exit(0 if d.get("ok") is False and "notifications" in str(d.get("errors") or d) else 1)
' "$rustfb_cfg_out" 2>/dev/null; then
    pass "rust fallback: POST /api/configure rejects notifications (400)"
else
    fail "rust fallback: POST /api/configure rejects notifications (code=$rustfb_cfg_code body=$(cat "$rustfb_cfg_out" 2>/dev/null))"
fi
rm -f "$rustfb_cfg_out"

stop_pid "$RUSTFB_PID"
RUSTFB_PID=""
cat "$RUSTFB_LOG" >>"$LOG" 2>/dev/null || true
rm -f "$RUNTIME_DIR/$RUSTFB_SOCK" "$RUNTIME_DIR/$RUSTFB_SOCK.lock" \
    "$RUSTFB_BRIDGE_SOCK" "$RUSTFB_CONFIG" "$RUSTFB_LOG"
sleep 1

echo "== output layer scenes (headless) =="
# 出力別layer (バー/パネル) の source policy・scene生成・入力 routing・
# per-output分離・hotplug再適用を、headless 2出力で検証する。
LAYER_SOCK="wayland-misty-layer-$$-$RANDOM"
LAYER_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
LAYER_BASE="http://127.0.0.1:$LAYER_PORT"
LAYER_CONTROL=$(mktemp /tmp/misty-layer-hotplug-XXXXXX.control)
LAYER_CONFIG=$(mktemp /tmp/misty-layer-config-XXXXXX.js)
LAYER_PROBE=$(mktemp /tmp/misty-layer-probe-XXXXXX.js)
LAYER_LOG=$(mktemp /tmp/misty-layer-XXXXXX.log)
LAYER_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-layer-$$-$RANDOM.sock"
printf '2\n' >"$LAYER_CONTROL"
cat >"$LAYER_CONFIG" <<'JS'
globalThis.__layerEvents = [];
globalThis.__misty_on_element = (ev) => {
  globalThis.__layerEvents.push(ev);
  return { handled: false };
};
// 既定overlayのclock barがlayerと重ならないよう、透明なoverlayへ差し替える。
const blankOverlay = '<div style="width:100%;height:100%"></div>';
Misty.setOverlayFor("misty-headless-0", blankOverlay);
Misty.setOverlayFor("misty-headless-1", blankOverlay);
const layerStyle = '<style>html,body{margin:0;width:100%;height:100%}button{position:absolute;left:10px;top:5px;width:180px;height:24px}input{position:absolute;left:220px;top:5px;width:180px;height:24px}</style>';
// 全出力共通のlayer (上端バー)。
globalThis.__layerSet = {
  bar: Misty.setLayer("bar", {
    html: layerStyle + '<button id="bar-btn" data-misty="bar-btn">BAR</button><input id="bar-field" data-misty="bar-field">',
    anchor: "top",
    size: 40,
    input: true,
    z: 0,
  }),
  // 出力1専用のlayer (下端ドック)。
  dock: Misty.setLayerFor("misty-headless-1", "dock", {
    html: layerStyle + '<button id="dock-btn" data-misty="dock-btn">DOCK</button>',
    anchor: "bottom",
    size: 40,
    input: true,
    z: 5,
  }),
};
JS
layer_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
layer_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=2 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_HEADLESS_HOTPLUG_CONTROL="$LAYER_CONTROL" \
    MISTY_CONFIG="$LAYER_CONFIG" \
    MISTY_SOCKET="$LAYER_SOCK" MISTY_BRIDGE_PORT="$LAYER_PORT" \
    MISTY_BRIDGE_SOCK="$LAYER_BRIDGE_SOCK" \
    "$BIN" >"$LAYER_LOG" 2>&1 &
LAYER_PID=$!
layer_booted=0
for _ in $(seq 1 100); do
    if layer_get "$LAYER_BASE/api/outputs" >/dev/null 2>&1; then
        layer_booted=1
        break
    fi
    if ! kill -0 "$LAYER_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$layer_booted" = 1 ]; then pass "layer: headless boot"; else fail "layer: headless boot"; fi

layer_state=""
for _ in $(seq 1 80); do
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if any(x.get("layer")=="bar" for x in s) and any(x.get("layer")=="dock" for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
# layer scene は overlay scene とは別 scene として生成される。
if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; layers=[x for x in s if x.get("layer")]; overlays=[x for x in s if not x.get("layer")]; ok=(len(layers)==3 and len(overlays)==2 and all(x.get("hasDocument") for x in layers)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: per-output layer scenes are created next to overlay scenes"
else
    fail "layer: per-output layer scenes are created next to overlay scenes ($layer_state)"
fi
# global layer は全出力、per-output layer は専用出力だけ。
if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; by={}; [by.setdefault(x.get("output"),set()).add(x.get("layer")) for x in s]; ok=(by.get("misty-headless-0")=={"bar",None} and by.get("misty-headless-1")=={"bar","dock",None}); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: global and per-output layers are separated"
else
    fail "layer: global and per-output layers are separated ($layer_state)"
fi
# layer viewport は出力幅 x 厚み。
if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; bar=[x for x in s if x.get("layer")=="bar"]; v=[ (x.get("viewport") or {}) for x in bar]; ok=(len(v)==2 and all(x.get("width")==800 and x.get("height")==40 for x in v)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: layer viewport follows output width and thickness"
else
    fail "layer: layer viewport follows output width and thickness ($layer_state)"
fi
# source policy は /api/state から観測できる。
if echo "$layer_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=d.get("layerSources") or {}; g=p.get("global") or []; po=p.get("perOutput") or {}; outs={x.get("output"):[l.get("id") for l in (x.get("layers") or [])] for x in (p.get("outputs") or [])}; ok=(g==["bar"] and po.get("misty-headless-1")==["dock"] and outs.get("misty-headless-0")==["bar"] and outs.get("misty-headless-1")==["bar","dock"]); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: state exposes layer source policy"
else
    fail "layer: state exposes layer source policy ($layer_state)"
fi

# layer上のボタンへクリックするとlayer sceneがglobal focusを受ける。
layer_post -d '{"type":"pointer-motion","x":30,"y":20}' "$LAYER_BASE/api/input" >/dev/null
layer_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":30,"y":20}' "$LAYER_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("output")=="misty-headless-0" and f[0].get("layer")=="bar"); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("output")=="misty-headless-0" and f[0].get("layer")=="bar"); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: pointer focus moves into the layer scene"
else
    fail "layer: pointer focus moves into the layer scene ($layer_state)"
fi
layer_events=$(layer_post -d '{"code":"globalThis.__layerEvents ?? []"}' "$LAYER_BASE/api/eval")
if echo "$layer_events" | python3 -c 'import json,sys; e=json.load(sys.stdin).get("result") or []; ok=any(x.get("kind")=="click" and x.get("id")=="bar-btn" and x.get("output")=="misty-headless-0" for x in e); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: click events carry the layer element context"
else
    fail "layer: click events carry the layer element context ($layer_events)"
fi
# layer内のtext inputはoverlayと同じ契約でkeyboard/IMEを受け取る。
layer_post -d '{"type":"pointer-motion","x":230,"y":20}' "$LAYER_BASE/api/input" >/dev/null
layer_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":230,"y":20}' "$LAYER_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("layer")=="bar" and f[0].get("wantsKeyboard") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("layer")=="bar" and f[0].get("wantsKeyboard") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: text input inside a layer wants keyboard"
else
    fail "layer: text input inside a layer wants keyboard ($layer_state)"
fi
layer_post -d '{"type":"key","code":30,"pressed":true,"forward":true}' "$LAYER_BASE/api/input" >/dev/null
layer_post -d '{"type":"key","code":30,"pressed":false,"forward":true}' "$LAYER_BASE/api/input" >/dev/null
for _ in $(seq 1 40); do
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    layer_field_len=$(echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("layer")=="bar" and x.get("focused") is True]; print((f[0].get("focusedTextLen") or 0) if f else 0)' 2>/dev/null)
    [ "${layer_field_len:-0}" -gt 0 ] 2>/dev/null && break
    sleep 0.1
done
if [ "${layer_field_len:-0}" -gt 0 ] 2>/dev/null; then
    pass "layer: keyboard input reaches the focused layer scene"
else
    fail "layer: keyboard input reaches the focused layer scene ($layer_state)"
fi

# `Misty.dom.request` の layer 指定: layer scene の DOM を直接操作できる。
# layer 指定を無視すると overlay scene へ適用され、selector 不一致で
# 変更が反映されない (BAR のラベルが更新されない不具合)。
layer_post -d '{"code":"globalThis.__layerDom=`pending`; Misty.dom.request({op:`setText`, selector:`#bar-btn`, text:`LAYER-SETTEXT`, layer:`bar`}).then(v=>{globalThis.__layerDom=v?`applied`:`not-applied`;}).catch(()=>{globalThis.__layerDom=`error`;})"}' "$LAYER_BASE/api/eval" >/dev/null
layer_dom="pending"
for _ in $(seq 1 60); do
    layer_dom=$(layer_post -d '{"code":"globalThis.__layerDom"}' "$LAYER_BASE/api/eval" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("result") or "")' 2>/dev/null)
    [ "$layer_dom" = "applied" ] && break
    [ "$layer_dom" = "not-applied" ] && break
    [ "$layer_dom" = "error" ] && break
    sleep 0.1
done
if [ "$layer_dom" = "applied" ]; then
    pass "layer: Misty.dom request with layer targets the layer scene"
else
    fail "layer: Misty.dom request with layer targets the layer scene ($layer_dom)"
fi
# 存在しないlayer id は no-op (false) を返す。
layer_post -d '{"code":"globalThis.__layerDomMissing=`pending`; Misty.dom.request({op:`setText`, selector:`#bar-btn`, text:`X`, layer:`no-such-layer`}).then(v=>{globalThis.__layerDomMissing=v?`applied`:`not-applied`;}).catch(()=>{globalThis.__layerDomMissing=`error`;})"}' "$LAYER_BASE/api/eval" >/dev/null
layer_dom_missing="pending"
for _ in $(seq 1 60); do
    layer_dom_missing=$(layer_post -d '{"code":"globalThis.__layerDomMissing"}' "$LAYER_BASE/api/eval" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("result") or "")' 2>/dev/null)
    [ "$layer_dom_missing" = "applied" ] && break
    [ "$layer_dom_missing" = "not-applied" ] && break
    [ "$layer_dom_missing" = "error" ] && break
    sleep 0.1
done
if [ "$layer_dom_missing" = "not-applied" ]; then
    pass "layer: Misty.dom request with an unknown layer is a no-op"
else
    fail "layer: Misty.dom request with an unknown layer is a no-op ($layer_dom_missing)"
fi
# layer 指定の無い同一selectorは overlay scene 対象 (selector不一致で no-op)。
layer_post -d '{"code":"globalThis.__layerDomOverlay=`pending`; Misty.dom.request({op:`setText`, selector:`#bar-btn`, text:`OVERLAY-SETTEXT`}).then(v=>{globalThis.__layerDomOverlay=v?`applied`:`not-applied`;}).catch(()=>{globalThis.__layerDomOverlay=`error`;})"}' "$LAYER_BASE/api/eval" >/dev/null
layer_dom_overlay="pending"
for _ in $(seq 1 60); do
    layer_dom_overlay=$(layer_post -d '{"code":"globalThis.__layerDomOverlay"}' "$LAYER_BASE/api/eval" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("result") or "")' 2>/dev/null)
    [ "$layer_dom_overlay" = "applied" ] && break
    [ "$layer_dom_overlay" = "not-applied" ] && break
    [ "$layer_dom_overlay" = "error" ] && break
    sleep 0.1
done
if [ "$layer_dom_overlay" = "not-applied" ]; then
    pass "layer: a layer selector does not leak into the overlay scene"
else
    fail "layer: a layer selector does not leak into the overlay scene ($layer_dom_overlay)"
fi

# per-output layer は専用出力にだけ存在する。
layer_post -d '{"type":"pointer-motion","x":830,"y":580}' "$LAYER_BASE/api/input" >/dev/null
layer_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":830,"y":580}' "$LAYER_BASE/api/input" >/dev/null
for _ in $(seq 1 60); do
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("output")=="misty-headless-1" and f[0].get("layer")=="dock"); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("focused") is True]; ok=(len(f)==1 and f[0].get("output")=="misty-headless-1" and f[0].get("layer")=="dock"); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: per-output layer receives input only on its output"
else
    fail "layer: per-output layer receives input only on its output ($layer_state)"
fi
# layerが無い出力の同じ位置はfocusを受けない。
# (interactive要素でない場所へのクリックは global focus を解除する契約なので、
#  「output 1のlayerがfocusを奪わない」ことだけを確認する)
layer_post -d '{"type":"pointer-motion","x":30,"y":580}' "$LAYER_BASE/api/input" >/dev/null
layer_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":30,"y":580}' "$LAYER_BASE/api/input" >/dev/null
for _ in $(seq 1 40); do
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("focused") is True]; ok=(not any(x.get("output")=="misty-headless-0" for x in f)); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; f=[x for x in s if x.get("focused") is True]; ok=(not any(x.get("output")=="misty-headless-0" for x in f)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: output without the per-output layer does not steal focus"
else
    fail "layer: output without the per-output layer does not steal focus ($layer_state)"
fi

# hotplugで出力が減るとlayer sceneは破棄されるが、source policyは保持される。
printf '1\n' >"$LAYER_CONTROL"
for _ in $(seq 1 80); do
    layer_outputs=$(layer_get "$LAYER_BASE/api/outputs")
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    if echo "$layer_outputs" | python3 -c 'import json,sys; sys.exit(0 if len(json.load(sys.stdin))==1 else 1)' 2>/dev/null && \
       echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if not any(x.get("output")=="misty-headless-1" for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$layer_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("uiScenes") or []; p=d.get("layerSources") or {}; ok=(not any(x.get("output")=="misty-headless-1" for x in s) and (p.get("global") or [])==["bar"]); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: unplug destroys layer scenes but keeps the source policy"
else
    fail "layer: unplug destroys layer scenes but keeps the source policy ($layer_state)"
fi
# replugで増えた出力には、global layer policyが再適用される。
printf '2\n' >"$LAYER_CONTROL"
for _ in $(seq 1 80); do
    layer_outputs=$(layer_get "$LAYER_BASE/api/outputs")
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    if echo "$layer_outputs" | python3 -c 'import json,sys; o=json.load(sys.stdin); sys.exit(0 if len(o)==2 and any(x.get("name")=="misty-headless-2" for x in o) else 1)' 2>/dev/null && \
       echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; by={}; [by.setdefault(x.get("output"),set()).add(x.get("layer")) for x in s]; ok=(by.get("misty-headless-2")=={None,"bar"}); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; by={}; [by.setdefault(x.get("output"),set()).add(x.get("layer")) for x in s]; ok=(by.get("misty-headless-2")=={None,"bar"}); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: replug reapplies the retained global layer policy"
else
    fail "layer: replug reapplies the retained global layer policy ($layer_state)"
fi

# global layerを削除するとlayer sceneも消える。
cat >"$LAYER_PROBE" <<'JS'
(async () => {
  globalThis.__layerRemove = { removed: Misty.setLayer("bar", null) };
})()
JS
layer_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$LAYER_PROBE")
layer_post -d "$layer_payload" "$LAYER_BASE/api/eval" >/dev/null
for _ in $(seq 1 60); do
    layer_state=$(layer_get "$LAYER_BASE/api/state")
    if echo "$layer_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if not any(x.get("layer")=="bar" for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$layer_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("uiScenes") or []; p=d.get("layerSources") or {}; ok=(not any(x.get("layer")=="bar" for x in s) and (p.get("global") or [])==[]); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "layer: removing the global layer destroys its scenes"
else
    fail "layer: removing the global layer destroys its scenes ($layer_state)"
fi

stop_pid "$LAYER_PID"
LAYER_PID=""
if [ -s "$LAYER_LOG" ]; then
    cp "$LAYER_LOG" /tmp/misty-layer-last.log
fi
rm -f "$RUNTIME_DIR/$LAYER_SOCK" "$RUNTIME_DIR/$LAYER_SOCK.lock" "$LAYER_BRIDGE_SOCK"
rm -f "$LAYER_CONTROL" "$LAYER_CONFIG" "$LAYER_PROBE" "$LAYER_LOG"

echo "== custom tile scenes (E-1c, headless) =="
# カスタムタイル (E-1c) の source policy・scene生成・viewport・入力非奪取・
# per-output分離・DOM指定・削除を、headless 2出力で検証する。
TILE_SOCK="wayland-misty-tile-$$-$RANDOM"
TILE_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
TILE_BASE="http://127.0.0.1:$TILE_PORT"
TILE_CONTROL=$(mktemp /tmp/misty-tile-hotplug-XXXXXX.control)
TILE_CONFIG=$(mktemp /tmp/misty-tile-config-XXXXXX.js)
TILE_PROBE=$(mktemp /tmp/misty-tile-probe-XXXXXX.js)
TILE_LOG=$(mktemp /tmp/misty-tile-XXXXXX.log)
TILE_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-tile-$$-$RANDOM.sock"
printf '2\n' >"$TILE_CONTROL"
cat >"$TILE_CONFIG" <<'JS'
// 既定overlayのclock barがタイルと重ならないよう、透明なoverlayへ差し替える。
const blankOverlay = '<div style="width:100%;height:100%"></div>';
Misty.setOverlayFor("misty-headless-0", blankOverlay);
Misty.setOverlayFor("misty-headless-1", blankOverlay);
const tileStyle = '<style>html,body{margin:0;width:100%;height:100%;background:transparent}.box{position:absolute;inset:0;background:#204080}#tile-label{position:absolute;left:4px;top:4px;color:#ffffff;font:12px sans-serif}</style>';
// 全出力共通のタイル (100x60 の logical px)。
globalThis.__tileGlobal = Misty.setTile("tile:global", {
  html: tileStyle + '<div class="box"></div><span id="tile-label">TILE</span>',
  rect: { x: 40, y: 50, w: 100, h: 60 },
  input: false,
  z: 0,
});
// 出力1専用のタイル。
globalThis.__tileFor = Misty.setTileFor("misty-headless-1", "tile:dock", {
  html: tileStyle + '<div class="box"></div><span id="tile-label">DOCK</span>',
  rect: { x: 200, y: 100, w: 120, h: 80 },
  input: false,
  z: 3,
});
JS
tile_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
tile_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=2 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_HEADLESS_HOTPLUG_CONTROL="$TILE_CONTROL" \
    MISTY_CONFIG="$TILE_CONFIG" \
    MISTY_SOCKET="$TILE_SOCK" MISTY_BRIDGE_PORT="$TILE_PORT" \
    MISTY_BRIDGE_SOCK="$TILE_BRIDGE_SOCK" \
    "$BIN" >"$TILE_LOG" 2>&1 &
TILE_PID=$!
tile_booted=0
for _ in $(seq 1 100); do
    if tile_get "$TILE_BASE/api/outputs" >/dev/null 2>&1; then
        tile_booted=1
        break
    fi
    if ! kill -0 "$TILE_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$tile_booted" = 1 ]; then pass "tile: headless boot"; else fail "tile: headless boot"; fi

tile_state=""
for _ in $(seq 1 80); do
    tile_state=$(tile_get "$TILE_BASE/api/state")
    if echo "$tile_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if any(x.get("tile")=="tile:global" for x in s) and any(x.get("tile")=="tile:dock" for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
# global tile は全出力、per-output tile は専用出力だけに生成される。
if echo "$tile_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; by={}; [by.setdefault(x.get("output"),set()).add(x.get("tile")) for x in s]; ok=(by.get("misty-headless-0")=={"tile:global",None} and by.get("misty-headless-1")=={"tile:global","tile:dock",None}); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "tile: global and per-output tiles are separated per output"
else
    fail "tile: global and per-output tiles are separated per output ($tile_state)"
fi
# タイル viewport は指定矩形そのもの (出力local logical px = 物理px @ scale 1)。
if echo "$tile_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; g=[x for x in s if x.get("tile")=="tile:global"]; d=[x for x in s if x.get("tile")=="tile:dock"]; vg=[(x.get("viewport") or {}) for x in g]; vd=[(x.get("viewport") or {}) for x in d]; ok=(len(vg)==2 and all(v.get("width")==100 and v.get("height")==60 for v in vg) and len(vd)==1 and vd[0].get("width")==120 and vd[0].get("height")==80); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "tile: tile viewport follows the requested rectangle"
else
    fail "tile: tile viewport follows the requested rectangle ($tile_state)"
fi
# source policy は /api/state から観測できる。
if echo "$tile_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=d.get("tileSources") or {}; g=p.get("global") or []; po=p.get("perOutput") or {}; outs={x.get("output"):[t.get("id") for t in (x.get("tiles") or [])] for x in (p.get("outputs") or [])}; ok=(g==["tile:global"] and po.get("misty-headless-1")==["tile:dock"] and outs.get("misty-headless-0")==["tile:global"] and outs.get("misty-headless-1")==["tile:global","tile:dock"]); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "tile: state exposes the tile source policy"
else
    fail "tile: state exposes the tile source policy ($tile_state)"
fi
# /api/tiles にも定義が出る。
tile_api=$(tile_get "$TILE_BASE/api/tiles")
if echo "$tile_api" | python3 -c 'import json,sys; d=json.load(sys.stdin); items=d.get("items") or []; ids=sorted(x.get("id") or "" for x in items); ok=(ids==["tile:dock","tile:global"] and any(x.get("output")=="misty-headless-1" for x in items)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "tile: /api/tiles lists the tile definitions"
else
    fail "tile: /api/tiles lists the tile definitions ($tile_api)"
fi
# 既定 input=false のタイルはクリックを奪わない (窓のクリックを優先する)。
tile_post -d '{"type":"pointer-motion","x":60,"y":70}' "$TILE_BASE/api/input" >/dev/null
tile_post -d '{"type":"pointer-button","button":272,"pressed":true,"x":60,"y":70}' "$TILE_BASE/api/input" >/dev/null
for _ in $(seq 1 40); do
    tile_state=$(tile_get "$TILE_BASE/api/state")
    if echo "$tile_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if not any(x.get("focused") is True and x.get("tile") for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$tile_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if not any(x.get("focused") is True and x.get("tile") for x in s) else 1)' 2>/dev/null; then
    pass "tile: a tile without input does not steal pointer focus"
else
    fail "tile: a tile without input does not steal pointer focus ($tile_state)"
fi
# `Misty.dom.request` の tile 指定: tile scene の DOM を直接操作できる。
tile_post -d '{"code":"globalThis.__tileDom=`pending`; Misty.dom.request({op:`setText`, selector:`#tile-label`, text:`TILE-SETTEXT`, tile:`tile:global`}).then(v=>{globalThis.__tileDom=v?`applied`:`not-applied`;}).catch(()=>{globalThis.__tileDom=`error`;})"}' "$TILE_BASE/api/eval" >/dev/null
tile_dom="pending"
for _ in $(seq 1 60); do
    tile_dom=$(tile_post -d '{"code":"globalThis.__tileDom"}' "$TILE_BASE/api/eval" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("result") or "")' 2>/dev/null)
    [ "$tile_dom" = "applied" ] && break
    [ "$tile_dom" = "not-applied" ] && break
    [ "$tile_dom" = "error" ] && break
    sleep 0.1
done
if [ "$tile_dom" = "applied" ]; then
    pass "tile: Misty.dom request with tile targets the tile scene"
else
    fail "tile: Misty.dom request with tile targets the tile scene ($tile_dom)"
fi
# 存在しないタイル id は no-op (false) を返す。
tile_post -d '{"code":"globalThis.__tileDomMissing=`pending`; Misty.dom.request({op:`setText`, selector:`#tile-label`, text:`X`, tile:`no-such-tile`}).then(v=>{globalThis.__tileDomMissing=v?`applied`:`not-applied`;}).catch(()=>{globalThis.__tileDomMissing=`error`;})"}' "$TILE_BASE/api/eval" >/dev/null
tile_dom_missing="pending"
for _ in $(seq 1 60); do
    tile_dom_missing=$(tile_post -d '{"code":"globalThis.__tileDomMissing"}' "$TILE_BASE/api/eval" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("result") or "")' 2>/dev/null)
    [ "$tile_dom_missing" = "applied" ] && break
    [ "$tile_dom_missing" = "not-applied" ] && break
    [ "$tile_dom_missing" = "error" ] && break
    sleep 0.1
done
if [ "$tile_dom_missing" = "not-applied" ]; then
    pass "tile: Misty.dom request with an unknown tile is a no-op"
else
    fail "tile: Misty.dom request with an unknown tile is a no-op ($tile_dom_missing)"
fi
# タイルを削除すると scene も消える。
cat >"$TILE_PROBE" <<'JS'
(async () => {
  globalThis.__tileRemove = { removed: Misty.setTile("tile:global", null) };
})()
JS
tile_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$TILE_PROBE")
tile_post -d "$tile_payload" "$TILE_BASE/api/eval" >/dev/null
for _ in $(seq 1 60); do
    tile_state=$(tile_get "$TILE_BASE/api/state")
    if echo "$tile_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if not any(x.get("tile")=="tile:global" for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$tile_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("uiScenes") or []; p=d.get("tileSources") or {}; ok=(not any(x.get("tile")=="tile:global" for x in s) and (p.get("global") or [])==[]); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "tile: removing a tile destroys its scenes"
else
    fail "tile: removing a tile destroys its scenes ($tile_state)"
fi

stop_pid "$TILE_PID"
TILE_PID=""
if [ -s "$TILE_LOG" ]; then
    cp "$TILE_LOG" /tmp/misty-tile-last.log
fi
rm -f "$RUNTIME_DIR/$TILE_SOCK" "$RUNTIME_DIR/$TILE_SOCK.lock" "$TILE_BRIDGE_SOCK"
rm -f "$TILE_CONTROL" "$TILE_CONFIG" "$TILE_PROBE" "$TILE_LOG"

echo "== window decoration scenes (headless) =="
# 窓ごとの decoration HTML (`__misty_on_decoration`) の解決、scene生成、
# focus/hover 連動、closure 時破棄を headless で検証する。
DECOR_SOCK="wayland-misty-decor-$$-$RANDOM"
DECOR_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
DECOR_BASE="http://127.0.0.1:$DECOR_PORT"
DECOR_CONFIG=$(mktemp /tmp/misty-decor-config-XXXXXX.js)
DECOR_LOG=$(mktemp /tmp/misty-decor-XXXXXX.log)
DECOR_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-decor-$$-$RANDOM.sock"
cat >"$DECOR_CONFIG" <<'JS'
globalThis.__decorCalls = [];
globalThis.__decorTl = "pending";
globalThis.__misty_on_decoration = (win) => {
  globalThis.__decorCalls.push(win);
  const color = win.active ? "#ff8800" : "#4488ff";
  return {
    html: `<style>html,body{margin:0;background:transparent}
      .frame{position:absolute;inset:0;border:6px solid ${color};border-radius:8px}
      input{position:absolute;left:0;top:0;width:60px;height:16px}</style>
      <div class="frame"></div>
      <input id="decor-input" data-misty="decor-input">`,
    inset: 6,
    input: true,
  };
};
JS
decor_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
decor_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$DECOR_CONFIG" \
    MISTY_SOCKET="$DECOR_SOCK" MISTY_BRIDGE_PORT="$DECOR_PORT" \
    MISTY_BRIDGE_SOCK="$DECOR_BRIDGE_SOCK" \
    "$BIN" >"$DECOR_LOG" 2>&1 &
DECOR_PID=$!
decor_booted=0
for _ in $(seq 1 100); do
    if decor_get "$DECOR_BASE/api/outputs" >/dev/null 2>&1; then
        decor_booted=1
        break
    fi
    if ! kill -0 "$DECOR_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$decor_booted" = 1 ]; then pass "decoration: headless boot"; else fail "decoration: headless boot"; fi

decor_post -d '{"cmd":"foot"}' "$DECOR_BASE/api/spawn" >/dev/null
decor_count=""
for _ in $(seq 1 100); do
    decor_count=$(decor_get "$DECOR_BASE/api/windows" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))' 2>/dev/null)
    if [ "$decor_count" = "1" ]; then break; fi
    sleep 0.2
done
if [ "$decor_count" = "1" ]; then pass "decoration: window spawned"; else fail "decoration: window spawned (count=$decor_count)"; fi

# 窓のサイズ (レイアウト確定後) を取得する。
decor_geo=""
for _ in $(seq 1 60); do
    decor_geo=$(decor_get "$DECOR_BASE/api/windows" | python3 -c 'import json,sys; d=json.load(sys.stdin); w=d[0]; print(w["id"],w["x"],w["y"],w["w"],w["h"])' 2>/dev/null)
    set -- $decor_geo
    if [ "${4:-0}" -gt 0 ] 2>/dev/null && [ "${5:-0}" -gt 0 ] 2>/dev/null; then break; fi
    sleep 0.2
done
set -- $decor_geo
decor_wid=${1:-0}
decor_wx=${2:-0}
decor_wy=${3:-0}
decor_ww=${4:-0}
decor_wh=${5:-0}

# 窓ごとに decoration scene が作られる (overlay scene とは別 scene)。
decor_state=""
for _ in $(seq 1 80); do
    decor_state=$(decor_get "$DECOR_BASE/api/state")
    if echo "$decor_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; sys.exit(0 if any(x.get("decoration") is not None and x.get("hasDocument") for x in s) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$decor_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; d=[x for x in s if x.get("decoration") is not None]; ok=(len(d)==1 and d[0].get("decoration")=='"$decor_wid"' and d[0].get("hasDocument") is True and d[0].get("layer") is None); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "decoration: per-window decoration scene is created"
else
    fail "decoration: per-window decoration scene is created ($decor_state)"
fi
# 装飾 scene の viewport は window + inset*2。
if echo "$decor_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; d=[x for x in s if x.get("decoration") is not None]; v=(d[0].get("viewport") or {}) if d else {}; ok=(v.get("width")=='"$decor_ww"'+12 and v.get("height")=='"$decor_wh"'+12); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "decoration: scene viewport covers the window plus the inset"
else
    fail "decoration: scene viewport covers the window plus the inset ($decor_state)"
fi
# 解決済み定義は /api/state から観測できる。
if echo "$decor_state" | python3 -c 'import json,sys; d=json.load(sys.stdin).get("decorations") or []; ok=(len(d)==1 and d[0].get("window")=='"$decor_wid"' and d[0].get("inset")==6 and d[0].get("input") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "decoration: state exposes the resolved decoration spec"
else
    fail "decoration: state exposes the resolved decoration spec ($decor_state)"
fi
# フックは active / hovered を受け取る。
decor_calls=$(decor_post -d '{"code":"globalThis.__decorCalls ?? []"}' "$DECOR_BASE/api/eval")
if echo "$decor_calls" | python3 -c 'import json,sys; c=json.load(sys.stdin).get("result") or []; ok=(len(c)>0 and "active" in c[-1] and "hovered" in c[-1] and c[-1].get("id")=='"$decor_wid"'); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "decoration: hook receives active and hovered flags"
else
    fail "decoration: hook receives active and hovered flags ($decor_calls)"
fi
# ポインタが窓へ入ると hovered=true で再解決される。
decor_cx=$((decor_wx + decor_ww / 2))
decor_cy=$((decor_wy + decor_wh / 2))
decor_post -d "{\"type\":\"pointer-motion\",\"x\":$decor_cx,\"y\":$decor_cy,\"forward\":true}" "$DECOR_BASE/api/input" >/dev/null
decor_hovered=0
for _ in $(seq 1 60); do
    decor_calls=$(decor_post -d '{"code":"globalThis.__decorCalls ?? []"}' "$DECOR_BASE/api/eval")
    if echo "$decor_calls" | python3 -c 'import json,sys; c=json.load(sys.stdin).get("result") or []; sys.exit(0 if any(x.get("hovered") is True for x in c) else 1)' 2>/dev/null; then
        decor_hovered=1
        break
    fi
    sleep 0.1
done
if [ "$decor_hovered" = 1 ]; then
    pass "decoration: pointer hover re-resolves the decoration hook"
else
    fail "decoration: pointer hover re-resolves the decoration hook ($decor_calls)"
fi

# `hovered` はスナップショット (Misty.windows() / /api/windows) からも読める。
# 装飾 hook と同じ状態を外部から観測できるようにする。
decor_hover_flag=""
for _ in $(seq 1 60); do
    decor_hover_flag=$(decor_get "$DECOR_BASE/api/windows" | python3 -c 'import json,sys; d=json.load(sys.stdin); print("yes" if any(w.get("hovered") is True for w in d) else "no")' 2>/dev/null)
    [ "$decor_hover_flag" = "yes" ] && break
    sleep 0.1
done
if [ "$decor_hover_flag" = "yes" ]; then
    pass "decoration: windows snapshot exposes the hovered flag"
else
    fail "decoration: windows snapshot exposes the hovered flag ($decor_hover_flag)"
fi

# 合成入力 (forward 無し) でも hover が追従する。
# `forward` は「protocol client へも流すか」だけを制御するため、
# compositor 内部の hover 状態 (装飾色・hovered フラグ) は
# forward 無しでも実入力と同じ条件で更新される。
decor_post -d "{\"type\":\"pointer-motion\",\"x\":$((decor_wx - 40)),\"y\":$((decor_wy - 40))}" "$DECOR_BASE/api/input" >/dev/null
decor_hover_off=0
for _ in $(seq 1 60); do
    decor_hover_flag=$(decor_get "$DECOR_BASE/api/windows" | python3 -c 'import json,sys; d=json.load(sys.stdin); print("yes" if any(w.get("hovered") is True for w in d) else "no")' 2>/dev/null)
    if [ "$decor_hover_flag" = "no" ]; then
        decor_hover_off=1
        break
    fi
    sleep 0.1
done
if [ "$decor_hover_off" = 1 ]; then
    pass "decoration: synthetic pointer motion (no forward) clears the hovered flag"
else
    fail "decoration: synthetic pointer motion (no forward) clears the hovered flag ($decor_hover_flag)"
fi

decor_post -d "{\"type\":\"pointer-motion\",\"x\":$decor_cx,\"y\":$decor_cy}" "$DECOR_BASE/api/input" >/dev/null
decor_hover_on=0
for _ in $(seq 1 60); do
    decor_hover_flag=$(decor_get "$DECOR_BASE/api/windows" | python3 -c 'import json,sys; d=json.load(sys.stdin); print("yes" if any(w.get("hovered") is True for w in d) else "no")' 2>/dev/null)
    if [ "$decor_hover_flag" = "yes" ]; then
        decor_hover_on=1
        break
    fi
    sleep 0.1
done
if [ "$decor_hover_on" = 1 ]; then
    pass "decoration: synthetic pointer motion (no forward) sets the hovered flag"
else
    fail "decoration: synthetic pointer motion (no forward) sets the hovered flag ($decor_hover_flag)"
fi

# `Misty.dom` の decoration 指定: 装飾 scene の DOM を直接操作できる。
decor_post -d "{\"code\":\"Misty.dom.request({op:'focus', selector:'#decor-input', decoration:$decor_wid})\"}" "$DECOR_BASE/api/eval" >/dev/null
decor_focused=0
for _ in $(seq 1 60); do
    decor_state=$(decor_get "$DECOR_BASE/api/state")
    if echo "$decor_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; d=[x for x in s if x.get("decoration") is not None]; ok=(len(d)==1 and d[0].get("focused") is True and d[0].get("wantsKeyboard") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
        decor_focused=1
        break
    fi
    sleep 0.1
done
if [ "$decor_focused" = 1 ]; then
    pass "decoration: Misty.dom focus targets the decoration scene"
else
    fail "decoration: Misty.dom focus targets the decoration scene ($decor_state)"
fi
# 装飾 scene が global focus を持つので keyboard input も届く。
decor_post -d '{"type":"key","code":30,"pressed":true,"forward":true}' "$DECOR_BASE/api/input" >/dev/null
decor_post -d '{"type":"key","code":30,"pressed":false,"forward":true}' "$DECOR_BASE/api/input" >/dev/null
decor_textlen=0
for _ in $(seq 1 60); do
    decor_state=$(decor_get "$DECOR_BASE/api/state")
    decor_textlen=$(echo "$decor_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; d=[x for x in s if x.get("decoration") is not None]; print((d[0].get("focusedTextLen") or 0) if d else 0)' 2>/dev/null)
    [ "${decor_textlen:-0}" -gt 0 ] 2>/dev/null && break
    sleep 0.1
done
if [ "${decor_textlen:-0}" -gt 0 ] 2>/dev/null; then
    pass "decoration: keyboard input reaches the focused decoration scene"
else
    fail "decoration: keyboard input reaches the focused decoration scene ($decor_state)"
fi
# timeline の decoration トラック: 窓装飾 scene へ style を適用して完走する。
decor_post -d "{\"code\":\"globalThis.__decorTl='pending'; Misty.timeline({id:'decor-tl', tracks:[{decoration:$decor_wid, selector:'#decor-input', prop:'opacity', from:0, to:1, duration:120}]}).then(()=>{globalThis.__decorTl='done';}).catch(()=>{globalThis.__decorTl='error';})\"}" "$DECOR_BASE/api/eval" >/dev/null
decor_tl="pending"
for _ in $(seq 1 80); do
    decor_tl=$(decor_post -d '{"code":"globalThis.__decorTl"}' "$DECOR_BASE/api/eval" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("result") or "")' 2>/dev/null)
    [ "$decor_tl" = "done" ] && break
    [ "$decor_tl" = "error" ] && break
    sleep 0.1
done
if [ "$decor_tl" = "done" ]; then
    pass "decoration: timeline with a decoration track completes"
else
    fail "decoration: timeline with a decoration track completes ($decor_tl)"
fi

# 装飾 HTML が変わると document が差し替えられる (再描画の契機)。
# 差し替えが検知されないと古い装飾のまま描画され続ける。
decor_state=$(decor_get "$DECOR_BASE/api/state")
decor_len_before=$(echo "$decor_state" | python3 -c 'import json,sys; d=json.load(sys.stdin).get("decorations") or []; print(d[0].get("htmlLength") if d else 0)' 2>/dev/null)
decor_post -d '{"code":"globalThis.__misty_on_decoration = (win) => ({html:`<style>html,body{margin:0;background:transparent}.frame{position:absolute;inset:0;border:9px solid #00ff88}</style><div class=frame></div>`, inset: 6, input: true});"}' "$DECOR_BASE/api/eval" >/dev/null
# relayout で decoration hook を再解決させる。
decor_post "$DECOR_BASE/api/relayout" >/dev/null
decor_len_after=""
for _ in $(seq 1 60); do
    decor_len_after=$(decor_get "$DECOR_BASE/api/state" | python3 -c 'import json,sys; d=json.load(sys.stdin).get("decorations") or []; print(d[0].get("htmlLength") if d else 0)' 2>/dev/null)
    [ -n "${decor_len_after:-}" ] && [ "${decor_len_after:-0}" != "${decor_len_before:-0}" ] && break
    sleep 0.1
done
if [ -n "${decor_len_after:-}" ] && [ "${decor_len_after:-0}" != "${decor_len_before:-0}" ] 2>/dev/null; then
    pass "decoration: a changed decoration HTML replaces the resolved document"
else
    fail "decoration: a changed decoration HTML replaces the resolved document (before=$decor_len_before after=$decor_len_after)"
fi

# 窓を閉じると decoration scene も破棄される。
decor_post -d "{\"id\":$decor_wid}" "$DECOR_BASE/api/close" >/dev/null
decor_closed=0
for _ in $(seq 1 80); do
    decor_state=$(decor_get "$DECOR_BASE/api/state")
    if echo "$decor_state" | python3 -c 'import json,sys; d=json.load(sys.stdin); s=d.get("uiScenes") or []; ok=(not any(x.get("decoration") is not None for x in s) and not (d.get("decorations") or [])); sys.exit(0 if ok else 1)' 2>/dev/null; then
        decor_closed=1
        break
    fi
    sleep 0.1
done
if [ "$decor_closed" = 1 ]; then
    pass "decoration: closing the window destroys the decoration scene"
else
    fail "decoration: closing the window destroys the decoration scene ($decor_state)"
fi

stop_pid "$DECOR_PID"
DECOR_PID=""
if [ -s "$DECOR_LOG" ]; then
    cp "$DECOR_LOG" /tmp/misty-decoration-last.log
fi
rm -f "$RUNTIME_DIR/$DECOR_SOCK" "$RUNTIME_DIR/$DECOR_SOCK.lock" "$DECOR_BRIDGE_SOCK"
rm -f "$DECOR_CONFIG" "$DECOR_LOG"

echo "== ui image assets (headless) =="
# `<img>` / `background-image` / `/ui/` アセットの読み込み、プロセス共有LRU
# キャッシュ、サイズ上限、壊れた画像で scene が落ちないことを検証する。
#
# 探索ルートは2つ使う:
#   - `_shared/` (各テンプレート探索ルートの共有ディレクトリ)
#   - `demo/ui/` (アクティブテンプレートの ui/。`MISTY_CONFIG` で設定ファイルを
#     明示した場合も解決されることを確認する)
ASSET_ROOT=$(mktemp -d /tmp/misty-assets-XXXXXX)
mkdir -p "$ASSET_ROOT/_shared" "$ASSET_ROOT/demo/ui"
cp "$ROOT/tests/assets/pixel_16x16.png" "$ASSET_ROOT/_shared/pixel_16x16.png"
cp "$ROOT/tests/assets/pixel_16x16.png" "$ASSET_ROOT/demo/ui/pixel_16x16.png"
# アクティブテンプレートの `ui/` だけが持つファイル名にして、
# テンプレートの ui/ が探索ルートに入ることを単独で検証する。
cp "$ROOT/tests/assets/pixel_16x16.png" "$ASSET_ROOT/demo/ui/template-only.png"
printf '// demo template (asset root only)\n' >"$ASSET_ROOT/demo/config.js"
ASSET_SOCK="wayland-misty-asset-$$-$RANDOM"
ASSET_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
ASSET_BASE="http://127.0.0.1:$ASSET_PORT"
ASSET_CONFIG=$(mktemp /tmp/misty-asset-config-XXXXXX.js)
ASSET_PROBE=$(mktemp /tmp/misty-asset-probe-XXXXXX.js)
ASSET_LOG=$(mktemp /tmp/misty-asset-XXXXXX.log)
ASSET_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-asset-$$-$RANDOM.sock"
cat >"$ASSET_CONFIG" <<'JS'
// 相対URL (base未設定 → /ui/ 名前空間) と絶対 `/ui/` URL の両方を試す。
// background-image と、壊れた画像の混在もここに入れる。
Misty.setOverlay(
  '<style>html,body{margin:0}</style>' +
  '<img src="pixel_16x16.png" style="width:32px;height:32px">' +
  '<img src="/ui/pixel_16x16.png" style="width:32px;height:32px">' +
  '<img src="/ui/template-only.png" style="width:32px;height:32px">' +
  '<div style="width:32px;height:32px;background-image:url(/ui/pixel_16x16.png)"></div>' +
  '<img src="broken-image.png" style="width:16px;height:16px">' +
  '<div style="width:16px;height:16px;background-image:url(/ui/broken-bg.png)"></div>'
);
JS
asset_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
asset_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_TEMPLATE_DIR="$ASSET_ROOT" MISTY_TEMPLATE=demo \
    MISTY_CONFIG="$ASSET_CONFIG" \
    MISTY_SOCKET="$ASSET_SOCK" MISTY_BRIDGE_PORT="$ASSET_PORT" \
    MISTY_BRIDGE_SOCK="$ASSET_BRIDGE_SOCK" \
    "$BIN" >"$ASSET_LOG" 2>&1 &
ASSET_PID=$!
asset_booted=0
for _ in $(seq 1 100); do
    if asset_get "$ASSET_BASE/api/outputs" >/dev/null 2>&1; then
        asset_booted=1
        break
    fi
    if ! kill -0 "$ASSET_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$asset_booted" = 1 ]; then pass "asset: headless boot"; else fail "asset: headless boot"; fi

asset_state=""
for _ in $(seq 1 80); do
    asset_state=$(asset_get "$ASSET_BASE/api/state")
    if echo "$asset_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; imgs=[i for x in s for i in (x.get("images") or [])]; ok=(any(i.get("kind")=="raster" for i in imgs) and any(i.get("kind")=="error" for i in imgs)); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
# `<img>` / background-image が読み込まれ、寸法も観測できる。
if echo "$asset_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; imgs=[i for x in s for i in (x.get("images") or [])]; rasters=[i for i in imgs if i.get("kind")=="raster"]; ok=(len(rasters)>=4 and all(i.get("width")==16 and i.get("height")==16 for i in rasters) and all("pixel_16x16.png" in (i.get("url") or "") or "template-only.png" in (i.get("url") or "") for i in rasters)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "asset: img and background-image are loaded from the /ui/ namespace"
else
    fail "asset: img and background-image are loaded from the /ui/ namespace ($asset_state)"
fi
# アクティブテンプレートの `ui/` は `$MISTY_CONFIG` で設定ファイルを明示した
# 場合も探索ルートに入る (テンプレート解決が設定ファイル探索と独立である)。
if echo "$asset_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; imgs=[i for x in s for i in (x.get("images") or [])]; ok=any(i.get("kind")=="raster" and "template-only.png" in (i.get("url") or "") for i in imgs); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "asset: the active template ui/ is an asset root even with MISTY_CONFIG"
else
    fail "asset: the active template ui/ is an asset root even with MISTY_CONFIG ($asset_state)"
fi
# 壊れた画像 (img / background とも) は error として報告されるが、
# scene 自体は生きている。
if echo "$asset_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; imgs=[i for x in s for i in (x.get("images") or [])]; errs=[i for i in imgs if i.get("kind")=="error"]; urls=[(i.get("url") or "") for i in errs]; ok=(any("broken-image.png" in u for u in urls) and any("broken-bg.png" in u for u in urls) and all(x.get("hasDocument") is True for x in s)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "asset: a broken image is reported but does not break the scene"
else
    fail "asset: a broken image is reported but does not break the scene ($asset_state)"
fi
# アセットキャッシュの統計と上限が公開されている。
if echo "$asset_state" | python3 -c 'import json,sys; c=json.load(sys.stdin).get("assetCache") or {}; ok=(c.get("misses",0)>=1 and c.get("maxFileBytes",0)>0 and c.get("maxPixels",0)>0 and c.get("maxBytes",0)>0 and c.get("maxEntries",0)>0); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "asset: state exposes the asset cache stats and limits"
else
    fail "asset: state exposes the asset cache stats and limits ($asset_state)"
fi
# 同じHTMLを別出力へ流しても、バイトはプロセス共有キャッシュから供給される。
# (HTMLを変えてdocumentを作り直すと同じURLを再度fetchする)
asset_hits_before=$(echo "$asset_state" | python3 -c 'import json,sys; print((json.load(sys.stdin).get("assetCache") or {}).get("hits") or 0)' 2>/dev/null)
cat >"$ASSET_PROBE" <<'JS'
(async () => {
  // HTMLを少し変えてdocumentを作り直し、同じ画像を読み直す。
  globalThis.__assetReload = {
    ok: await Misty.setOverlay(
      '<style>html,body{margin:0}</style>' +
      '<img src="pixel_16x16.png" style="width:32px;height:32px">' +
      '<img src="/ui/pixel_16x16.png" style="width:32px;height:32px">' +
      '<img src="/ui/template-only.png" style="width:32px;height:32px">' +
      '<div style="width:32px;height:32px;background-image:url(/ui/pixel_16x16.png)"></div>' +
      '<img src="broken-image.png" style="width:16px;height:16px">' +
      '<div style="width:16px;height:16px;background-image:url(/ui/broken-bg.png)"></div>' +
      '<!-- reload -->'
    ),
  };
})()
JS
asset_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$ASSET_PROBE")
asset_post -d "$asset_payload" "$ASSET_BASE/api/eval" >/dev/null
asset_hits_after=0
for _ in $(seq 1 60); do
    asset_state=$(asset_get "$ASSET_BASE/api/state")
    asset_hits_after=$(echo "$asset_state" | python3 -c 'import json,sys; print((json.load(sys.stdin).get("assetCache") or {}).get("hits") or 0)' 2>/dev/null)
    if [ "${asset_hits_after:-0}" -gt "${asset_hits_before:-0}" ] 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if [ "${asset_hits_after:-0}" -gt "${asset_hits_before:-0}" ] 2>/dev/null; then
    pass "asset: repeated loads are served from the shared LRU cache"
else
    fail "asset: repeated loads are served from the shared LRU cache ($asset_hits_before -> $asset_hits_after)"
fi
# 壊れた画像があっても compositor と scene は生き続けて応答する。
asset_alive=0
if kill -0 "$ASSET_PID" 2>/dev/null && \
   echo "$asset_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; imgs=[i for x in s for i in (x.get("images") or [])]; ok=(len(s)==1 and s[0].get("hasDocument") is True and any(i.get("kind")=="raster" for i in imgs) and any(i.get("kind")=="error" for i in imgs)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    asset_alive=1
fi
if [ "$asset_alive" = 1 ]; then
    pass "asset: the compositor keeps running with a broken image"
else
    fail "asset: the compositor keeps running with a broken image ($asset_state)"
fi

stop_pid "$ASSET_PID"
ASSET_PID=""
if [ -s "$ASSET_LOG" ]; then
    cp "$ASSET_LOG" /tmp/misty-asset-last.log
fi
rm -f "$RUNTIME_DIR/$ASSET_SOCK" "$RUNTIME_DIR/$ASSET_SOCK.lock" "$ASSET_BRIDGE_SOCK"
rm -rf "$ASSET_ROOT"
rm -f "$ASSET_CONFIG" "$ASSET_PROBE" "$ASSET_LOG"

echo "== animation timeline (headless) =="
# E-4: アニメーションtimeline (複数sceneを横断)、easing一括管理、reduceMotion、
# frame budget、動的品質、統計観測を検証する。
#
# 検証する契約:
# - 1つのtimelineで overlay scene / layer scene / 異なる出力のsceneを横断できる
# - 完了は `timeline-done` イベント + Promise解決で通知される
# - `Misty.cancelTimeline(id)` で中断できる (最終値は適用しない)
# - 1フレーム予算 (`animations.frameBudget`) を超えた分は次回フレームへ回され、
#   `overruns` として観測できる (動的品質も reduced になる)
# - reduceMotion 有効時は補間せず最終値を即時適用して完了扱いになる
ANIM_SOCK="wayland-misty-anim-$$-$RANDOM"
ANIM_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
ANIM_BASE="http://127.0.0.1:$ANIM_PORT"
ANIM_CONFIG=$(mktemp /tmp/misty-anim-config-XXXXXX.js)
ANIM_PROBE=$(mktemp /tmp/misty-anim-probe-XXXXXX.js)
ANIM_LOG=$(mktemp /tmp/misty-anim-XXXXXX.log)
ANIM_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-anim-$$-$RANDOM.sock"
cat >"$ANIM_CONFIG" <<'JS'
// overlay scene (2出力) と global layer scene の3種を用意する。
// timeline はこの3つ (overlay x2, layer) を横断できる。
const animStyle = '<style>html,body{margin:0;width:100%;height:100%}</style>';
// frame budget の検証用に、多数の要素を用意しておく (1フレームの更新が
// 確実に予算を超える量にするため)。
let animBoxes = "";
for (let i = 0; i < 120; i++) {
  animBoxes += `<div id="b${i}" style="width:4px;height:4px;background:#333"></div>`;
}
Misty.setOverlayFor("misty-headless-0", animStyle + '<div id="ov-box" style="width:40px;height:40px;background:#f00"></div>' + animBoxes);
Misty.setOverlayFor("misty-headless-1", animStyle + '<div id="ov-box" style="width:40px;height:40px;background:#0f0"></div>');
Misty.setLayer("bar", {
  html: animStyle + '<div id="layer-box" style="width:20px;height:20px;background:#00f"></div>',
  anchor: "top",
  size: 40,
  input: true,
  z: 0,
});
JS
anim_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
anim_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=2 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_CONFIG="$ANIM_CONFIG" \
    MISTY_SOCKET="$ANIM_SOCK" MISTY_BRIDGE_PORT="$ANIM_PORT" \
    MISTY_BRIDGE_SOCK="$ANIM_BRIDGE_SOCK" \
    "$BIN" >"$ANIM_LOG" 2>&1 &
ANIM_PID=$!
anim_booted=0
for _ in $(seq 1 100); do
    if anim_get "$ANIM_BASE/api/outputs" >/dev/null 2>&1; then
        anim_booted=1
        break
    fi
    if ! kill -0 "$ANIM_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$anim_booted" = 1 ]; then pass "anim: headless boot"; else fail "anim: headless boot"; fi

# timeline開始前に overlay / layer の document が用意されていることを待つ。
# (scene-local の document が無いと style 更新が反映されない)
anim_state=""
for _ in $(seq 1 80); do
    anim_state=$(anim_get "$ANIM_BASE/api/state")
    if echo "$anim_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; ov=[x for x in s if not x.get("layer")]; ly=[x for x in s if x.get("layer")=="bar"]; ok=(len(ov)==2 and len(ly)==2 and all(x.get("hasDocument") for x in s)); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$anim_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; ov=[x for x in s if not x.get("layer")]; ly=[x for x in s if x.get("layer")=="bar"]; ok=(len(ov)==2 and len(ly)==2 and all(x.get("hasDocument") for x in s)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: overlay and layer scenes are ready"
else
    fail "anim: overlay and layer scenes are ready ($anim_state)"
fi

# 既定の easing / 予算 / reduceMotion が公開されている。
anim_cfg=$(anim_post -d '{"code":"Misty.animationState()"}' "$ANIM_BASE/api/eval")
if echo "$anim_cfg" | python3 -c 'import json,sys; a=(json.load(sys.stdin).get("result") or {}); ok=(a.get("easing")=="cubic-out" and a.get("budgetMs")==8 and a.get("reduceMotion") is False); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: animationState exposes easing, frame budget and reduceMotion"
else
    fail "anim: animationState exposes easing, frame budget and reduceMotion ($anim_cfg)"
fi

# overlay scene (出力0/1) と layer scene を横断するtimeline。
cat >"$ANIM_PROBE" <<'JS'
(async () => {
  globalThis.__anim = { started: false, done: false, resolvedId: null, events: [] };
  const off = Misty.on("timeline-done", (e) => {
    globalThis.__anim.events.push({ type: e.type, id: e.id });
  });
  globalThis.__anim.started = true;
  globalThis.__anim.resolvedId = await Misty.timeline({
    id: "cross-scene",
    tracks: [
      { output: "misty-headless-0", selector: "#ov-box", prop: "opacity", from: 0, to: 1, duration: 1200 },
      { output: "misty-headless-1", selector: "#ov-box", prop: "opacity", from: 0, to: 1, duration: 1200 },
      { output: "misty-headless-0", layer: "bar", selector: "#layer-box", prop: "opacity", from: 0, to: 1, duration: 1200 },
    ],
  });
  globalThis.__anim.done = true;
  off();
})()
JS
anim_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$ANIM_PROBE")
anim_post -d "$anim_payload" "$ANIM_BASE/api/eval" >/dev/null

# 実行中: timeline と track が登録され、動的品質が reduced になる。
anim_active=0
for _ in $(seq 1 80); do
    anim_state=$(anim_get "$ANIM_BASE/api/state")
    if echo "$anim_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; ok=((a.get("activeTimelines") or 0)>=1 and (a.get("activeTracks") or 0)>=3 and a.get("quality")=="reduced"); sys.exit(0 if ok else 1)' 2>/dev/null; then
        anim_active=1
        break
    fi
    sleep 0.05
done
if [ "$anim_active" = 1 ]; then
    pass "anim: a timeline tracks overlay and layer scenes across outputs"
else
    fail "anim: a timeline tracks overlay and layer scenes across outputs ($anim_state)"
fi

# 完了: `timeline-done` イベントが発火し、Promiseも解決する。
anim_probe=""
for _ in $(seq 1 120); do
    anim_probe=$(anim_post -d '{"code":"globalThis.__anim ?? null"}' "$ANIM_BASE/api/eval")
    if echo "$anim_probe" | python3 -c 'import json,sys; r=json.load(sys.stdin).get("result") or {}; sys.exit(0 if r.get("done") is True else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$anim_probe" | python3 -c 'import json,sys; a=(json.load(sys.stdin).get("result") or {}); ev=a.get("events") or []; ok=(a.get("done") is True and a.get("resolvedId")=="cross-scene" and any(e.get("type")=="timeline-done" and e.get("id")=="cross-scene" for e in ev)); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: completion emits timeline-done and resolves the promise"
else
    fail "anim: completion emits timeline-done and resolves the promise ($anim_probe)"
fi
anim_state=$(anim_get "$ANIM_BASE/api/state")
if echo "$anim_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; ok=((a.get("activeTimelines") or 0)==0 and (a.get("completed") or 0)>=1 and a.get("quality")=="full"); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: the finished timeline is removed and quality returns to full"
else
    fail "anim: the finished timeline is removed and quality returns to full ($anim_state)"
fi

# cancel: timelineを中断する (最終値は適用しない → completed には数えない)。
anim_post -d '{"code":"(async()=>{globalThis.__cancel={};globalThis.__cancel.promise=Misty.timeline({id:\"cancel-me\",tracks:[{output:\"misty-headless-0\",selector:\"#ov-box\",prop:\"opacity\",from:0,to:1,duration:5000}]});})()"}' "$ANIM_BASE/api/eval" >/dev/null
# timeline が開始されるのを待ってから中断する。
for _ in $(seq 1 60); do
    anim_state=$(anim_get "$ANIM_BASE/api/state")
    if echo "$anim_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; sys.exit(0 if (a.get("activeTimelines") or 0)>=1 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.05
done
anim_post -d '{"code":"(async()=>{globalThis.__cancel.cancelResult=await Misty.cancelTimeline(\"cancel-me\");})()"}' "$ANIM_BASE/api/eval" >/dev/null
anim_cancel_state=""
for _ in $(seq 1 80); do
    anim_cancel_state=$(anim_get "$ANIM_BASE/api/state")
    if echo "$anim_cancel_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; ok=((a.get("cancelled") or 0)>=1 and (a.get("activeTimelines") or 0)==0); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.05
done
if echo "$anim_cancel_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; ok=((a.get("cancelled") or 0)>=1 and (a.get("activeTimelines") or 0)==0 and (a.get("completed") or 0)==1); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: cancelTimeline stops the timeline without completing it"
else
    fail "anim: cancelTimeline stops the timeline without completing it ($anim_cancel_state)"
fi

# frame budget: 1msの予算で多数のトラックを動かすと超過分が回延期され、
# `overruns` として観測できる (動的品質も reduced になる)。
anim_post -d '{"code":"Misty.configure({animations:{frameBudget:1}})"}' "$ANIM_BASE/api/eval" >/dev/null
anim_budget_cfg=""
for _ in $(seq 1 60); do
    anim_budget_cfg=$(anim_get "$ANIM_BASE/api/state")
    if echo "$anim_budget_cfg" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; sys.exit(0 if (a.get("budgetMs") or 0)==1 else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.05
done
if echo "$anim_budget_cfg" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; sys.exit(0 if (a.get("budgetMs") or 0)==1 else 1)' 2>/dev/null; then
    pass "anim: animations.frameBudget is applied and observable"
else
    fail "anim: animations.frameBudget is applied and observable ($anim_budget_cfg)"
fi
# 大量のトラックで1フレームの予算を確実に超えさせる。
python3 - "$ANIM_PROBE" <<'PY'
import json
import sys

tracks = [
    {
        "output": "misty-headless-0",
        "selector": "#b%d" % i,
        "prop": "opacity",
        "from": 0,
        "to": 1,
        "duration": 1500,
    }
    for i in range(120)
]
code = 'globalThis.__budget = Misty.timeline({id: "budget", tracks: %s});' % json.dumps(tracks)
with open(sys.argv[1], "w") as fh:
    fh.write(code)
PY
anim_payload=$(python3 -c 'import json,sys; print(json.dumps({"code":sys.stdin.read()}))' <"$ANIM_PROBE")
anim_post -d "$anim_payload" "$ANIM_BASE/api/eval" >/dev/null
anim_overrun_state=""
for _ in $(seq 1 80); do
    anim_overrun_state=$(anim_get "$ANIM_BASE/api/state")
    if echo "$anim_overrun_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; ok=((a.get("overruns") or 0)>=1 and (a.get("lastDeferred") or 0)>=1); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.05
done
if echo "$anim_overrun_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; ok=((a.get("overruns") or 0)>=1 and (a.get("lastDeferred") or 0)>=1 and a.get("quality")=="reduced"); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: a frame budget overrun defers updates to the next frame"
else
    fail "anim: a frame budget overrun defers updates to the next frame ($anim_overrun_state)"
fi
# 予算超過でも最終的に完了する (回延期された分は次回フレームで適用される)。
anim_post -d '{"code":"(async()=>{globalThis.__budgetDone=await Misty.timeline({id:\"budget-finish\",tracks:[{output:\"misty-headless-0\",selector:\"#ov-box\",prop:\"opacity\",from:0,to:1,duration:300}]});})()"}' "$ANIM_BASE/api/eval" >/dev/null
anim_budget_probe=""
for _ in $(seq 1 120); do
    anim_budget_probe=$(anim_post -d '{"code":"globalThis.__budgetDone ?? null"}' "$ANIM_BASE/api/eval")
    if echo "$anim_budget_probe" | python3 -c 'import json,sys; r=json.load(sys.stdin).get("result"); sys.exit(0 if r=="budget-finish" else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$anim_budget_probe" | python3 -c 'import json,sys; r=json.load(sys.stdin).get("result"); sys.exit(0 if r=="budget-finish" else 1)' 2>/dev/null; then
    pass "anim: a timeline still completes after a budget overrun"
else
    fail "anim: a timeline still completes after a budget overrun ($anim_budget_probe)"
fi
anim_post -d '{"code":"Misty.cancelTimeline(\"budget\")"}' "$ANIM_BASE/api/eval" >/dev/null

# easingの一括管理: 設定で切り替えるとRust側へ反映される。
anim_post -d '{"code":"Misty.configure({animations:{easing:\"linear\",frameBudget:8}})"}' "$ANIM_BASE/api/eval" >/dev/null
anim_easing=""
for _ in $(seq 1 60); do
    anim_easing=$(anim_get "$ANIM_BASE/api/state")
    if echo "$anim_easing" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; sys.exit(0 if a.get("easing")=="linear" else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.05
done
if echo "$anim_easing" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; sys.exit(0 if a.get("easing")=="linear" and (a.get("budgetMs") or 0)==8 else 1)' 2>/dev/null; then
    pass "anim: animations.easing is managed in one place"
else
    fail "anim: animations.easing is managed in one place ($anim_easing)"
fi
# JS側のeasing関数は端点 (0/1) を満たす (back系も標準式に揃える)。
anim_ease=$(anim_post -d '{"code":"[Misty.ease(\"linear\")(0.5),Misty.ease(\"cubic-out\")(1),Misty.ease(\"back-in\")(0),Misty.ease(\"back-in\")(1),Misty.ease(\"back-out\")(0),Misty.ease(\"back-out\")(1)]"}' "$ANIM_BASE/api/eval")
if echo "$anim_ease" | python3 -c 'import json,sys; r=json.load(sys.stdin).get("result") or []; ok=(isinstance(r,list) and len(r)==6 and abs(r[0]-0.5)<1e-9 and abs(r[1]-1)<1e-9 and abs(r[2])<1e-9 and abs(r[3]-1)<1e-9 and abs(r[4])<1e-9 and abs(r[5]-1)<1e-9); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: the easing registry keeps the endpoints at 0 and 1"
else
    fail "anim: the easing registry keeps the endpoints at 0 and 1 ($anim_ease)"
fi

stop_pid "$ANIM_PID"
ANIM_PID=""
if [ -s "$ANIM_LOG" ]; then
    cp "$ANIM_LOG" /tmp/misty-anim-last.log
fi
rm -f "$RUNTIME_DIR/$ANIM_SOCK" "$RUNTIME_DIR/$ANIM_SOCK.lock" "$ANIM_BRIDGE_SOCK"
rm -f "$ANIM_CONFIG" "$ANIM_PROBE" "$ANIM_LOG"

echo "== animation reduceMotion (headless) =="
# reduceMotion有効時は補間せず最終値を即時適用し、完了扱いにする。
# 環境変数 `MISTY_REDUCE_MOTION=1` は設定ファイルより優先する。
RM_SOCK="wayland-misty-animrm-$$-$RANDOM"
RM_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
RM_BASE="http://127.0.0.1:$RM_PORT"
RM_CONFIG=$(mktemp /tmp/misty-animrm-config-XXXXXX.js)
RM_LOG=$(mktemp /tmp/misty-animrm-XXXXXX.log)
RM_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-animrm-$$-$RANDOM.sock"
cat >"$RM_CONFIG" <<'JS'
Misty.setOverlayFor("misty-headless-0", '<style>html,body{margin:0;width:100%;height:100%}</style><div id="ov-box" style="width:40px;height:40px;background:#f00"></div>');
JS
rm_get() {
    command curl -sf --max-time 3 -H "X-Misty-Token: $TOKEN" "$1" 2>/dev/null
}
rm_post() {
    command curl -sf --max-time 5 -X POST -H 'Content-Type: text/plain' \
        -H "X-Misty-Token: $TOKEN" "$@" 2>/dev/null
}
MISTY_BACKEND=headless MISTY_HEADLESS_OUTPUTS=1 MISTY_HEADLESS_SIZE=800x600 MISTY_NO_XWAYLAND=1 \
    MISTY_REDUCE_MOTION=1 \
    MISTY_CONFIG="$RM_CONFIG" \
    MISTY_SOCKET="$RM_SOCK" MISTY_BRIDGE_PORT="$RM_PORT" \
    MISTY_BRIDGE_SOCK="$RM_BRIDGE_SOCK" \
    "$BIN" >"$RM_LOG" 2>&1 &
RM_PID=$!
rm_booted=0
for _ in $(seq 1 100); do
    if rm_get "$RM_BASE/api/outputs" >/dev/null 2>&1; then
        rm_booted=1
        break
    fi
    if ! kill -0 "$RM_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$rm_booted" = 1 ]; then pass "anim: reduceMotion headless boot"; else fail "anim: reduceMotion headless boot"; fi
rm_state=""
for _ in $(seq 1 80); do
    rm_state=$(rm_get "$RM_BASE/api/state")
    if echo "$rm_state" | python3 -c 'import json,sys; s=json.load(sys.stdin).get("uiScenes") or []; ok=(len(s)==1 and s[0].get("hasDocument") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$rm_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; ok=(a.get("reduceMotion") is True); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: MISTY_REDUCE_MOTION=1 is reported as reduceMotion"
else
    fail "anim: MISTY_REDUCE_MOTION=1 is reported as reduceMotion ($rm_state)"
fi
rm_post -d '{"code":"(async()=>{globalThis.__rm={done:false};globalThis.__rm.resolved=await Misty.timeline({id:\"rm\",tracks:[{output:\"misty-headless-0\",selector:\"#ov-box\",prop:\"opacity\",from:0,to:1,duration:5000}]});globalThis.__rm.done=true;})()"}' "$RM_BASE/api/eval" >/dev/null
rm_probe=""
for _ in $(seq 1 80); do
    rm_probe=$(rm_post -d '{"code":"globalThis.__rm ?? null"}' "$RM_BASE/api/eval")
    if echo "$rm_probe" | python3 -c 'import json,sys; r=json.load(sys.stdin).get("result") or {}; sys.exit(0 if r.get("done") is True else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.05
done
rm_state=$(rm_get "$RM_BASE/api/state")
if echo "$rm_probe" | python3 -c 'import json,sys; r=(json.load(sys.stdin).get("result") or {}); ok=(r.get("done") is True and r.get("resolved")=="rm"); sys.exit(0 if ok else 1)' 2>/dev/null && \
   echo "$rm_state" | python3 -c 'import json,sys; a=json.load(sys.stdin).get("animation") or {}; ok=((a.get("activeTimelines") or 0)==0 and (a.get("completed") or 0)>=1); sys.exit(0 if ok else 1)' 2>/dev/null; then
    pass "anim: reduceMotion applies the final value immediately and completes"
else
    fail "anim: reduceMotion applies the final value immediately and completes ($rm_probe / $rm_state)"
fi

stop_pid "$RM_PID"
RM_PID=""
if [ -s "$RM_LOG" ]; then
    cp "$RM_LOG" /tmp/misty-animrm-last.log
fi
rm -f "$RUNTIME_DIR/$RM_SOCK" "$RUNTIME_DIR/$RM_SOCK.lock" "$RM_BRIDGE_SOCK"
rm -f "$RM_CONFIG" "$RM_LOG"

echo "== fractional scale =="
# 親コンポジタの出力サイズを取得し、fullscreen後の物理サイズから期待する
# 論理サイズを計算する (CIのwestonは1920x1080、ローカルは1920x1200等)。
parent_dims=$(timeout 20 wayland-info 2>/dev/null | sed -n 's/^[[:space:]]*width: \([0-9]\+\) px, height: \([0-9]\+\) px.*/\1 \2/p' | head -n1)
read -r parent_w parent_h <<< "$parent_dims"
if [ -n "${parent_w:-}" ] && [ -n "${parent_h:-}" ]; then
    expect_w=$((parent_w * 4 / 5))
    expect_h=$((parent_h * 4 / 5))
else
    # wayland-infoが使えない環境向けのフォールバック (1920x1200)。
    expect_w=1536
    expect_h=960
fi
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_SCALE=1.25 "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "scale: boot (1.25)"; else fail "scale: boot (1.25)"; fi
# fullscreenのresizeイベントはbridge起動より後に届くことがあるため、
# 期待サイズになるまで待つ (固定sleepだとCIで競合する)。
outs=""
for _ in $(seq 1 50); do
    outs=$(curl -sf --max-time 2 "$BASE/api/outputs" 2>/dev/null)
    if echo "$outs" | EXPECT_W="$expect_w" EXPECT_H="$expect_h" python3 -c 'import json,os,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if abs(o.get("scale",0)-1.25)<1e-6 and o.get("w")==int(os.environ["EXPECT_W"]) and o.get("h")==int(os.environ["EXPECT_H"]) else 1)' 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if echo "$outs" | EXPECT_W="$expect_w" EXPECT_H="$expect_h" python3 -c 'import json,os,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if abs(o.get("scale",0)-1.25)<1e-6 and o.get("w")==int(os.environ["EXPECT_W"]) and o.get("h")==int(os.environ["EXPECT_H"]) else 1)' 2>/dev/null; then
    pass "scale: outputs logical size (${expect_w}x${expect_h} @1.25)"
else
    fail "scale: outputs logical size (expected ${expect_w}x${expect_h}; got $outs)"
fi
out=$(curl -sf --max-time 2 "$BASE/api/output" 2>/dev/null)
if echo "$out" | EXPECT_W="$expect_w" EXPECT_H="$expect_h" python3 -c 'import json,os,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("w")==int(os.environ["EXPECT_W"]) and d.get("h")==int(os.environ["EXPECT_H"]) else 1)' 2>/dev/null; then
    pass "scale: Misty.output logical size"
else
    fail "scale: Misty.output logical size (expected ${expect_w}x${expect_h}; got $out)"
fi
# resize後にLayerMapの排他ゾーン (usable area) も出力全体へ追従すること。
if echo "$outs" | python3 -c 'import json,sys; d=json.load(sys.stdin); o=d[0] if d else {}; sys.exit(0 if o.get("usableW")==o.get("w") and o.get("usableH")==o.get("h") else 1)' 2>/dev/null; then
    pass "scale: usable area follows resize"
else
    fail "scale: usable area follows resize ($outs)"
fi
stop_pid "$MISTY_PID"

echo "== fractional scale: screencopy size =="
# scale=1.5 のとき integer_scale() は 2 になる。screencopy が
# 「物理px * integer_scale」をクライアントへ告知すると、grim 等が
# 実バッファの2倍サイズを要求し、範囲外読み出しで出力の絵が欠ける
# (実機では画面左下1/4だけが返っていた)。
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_SCALE=1.5 "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "scale 1.5: boot"; else fail "scale 1.5: boot"; fi
# 起動直後は fullscreen 化で出力がリサイズするため、比較の前に
# 出力が安定するのを待つ (リサイズと競合すると期待値がずれる)。
wait_output_stable
# 期待する物理pxサイズ = 論理px * scale (screencopy は物理pxを告知すべき)。
phys_of() {
    curl -sf --max-time 2 "$BASE/api/outputs" 2>/dev/null | python3 -c '
import json,sys
d=json.load(sys.stdin); o=d[0] if d else {}
s=o.get("scale",1.0) or 1.0
print("%d %d" % (round(o.get("w",0)*s), round(o.get("h",0)*s)))' 2>/dev/null
}
if command -v grim >/dev/null 2>&1; then
    shot=$(mktemp /tmp/misty-scale-shot-XXXXXX.png)
    phys=""
    read -r phys_w phys_h <<< "$phys"
    cap_ok=0
    size_ok=0
    # 撮影と期待値の取得の間にリサイズが起きるとずれるため、
    # 撮影直後に期待値を取り直し、ずれていれば撮り直す。
    for _ in $(seq 1 3); do
        rm -f "$shot"
        if WAYLAND_DISPLAY="$SOCK" timeout 20 grim -o misty-winit-0 "$shot" >/dev/null 2>&1 && [ -s "$shot" ]; then
            cap_ok=1
            phys=$(phys_of)
            read -r phys_w phys_h <<< "$phys"
            if [ -n "${phys_w:-}" ] && [ -n "${phys_h:-}" ] && python3 -c '
import struct,sys
d=open(sys.argv[1],"rb").read(24)
w,h=struct.unpack(">II", d[16:24])
ew,eh=int(sys.argv[2]),int(sys.argv[3])
sys.exit(0 if abs(w-ew)<=2 and abs(h-eh)<=2 else 1)' "$shot" "$phys_w" "$phys_h" 2>/dev/null; then
                size_ok=1
                break
            fi
        fi
        sleep 0.5
    done
    if [ "$size_ok" = "1" ]; then
        pass "scale 1.5: screencopy PNG size is physical (${phys_w}x${phys_h})"
    elif [ "$cap_ok" = "1" ]; then
        fail "scale 1.5: screencopy PNG size (expected ${phys_w}x${phys_h})"
    else
        fail "scale 1.5: screencopy capture"
    fi
    rm -f "$shot"
else
    echo "SKIP: grim not installed"
fi
stop_pid "$MISTY_PID"

# P0 protocol lifecycleは、main E2Eの窓・lock状態を巻き込まないよう別の
# headless compositorで検証する。debug buildと短い実protocol event列だけを
# 使い、release buildは使用しない。
echo "== P0 pointer-constraints / session-lock protocol lifecycle =="
P0_SOCK="wayland-misty-p0-$$-$RANDOM"
P0_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
P0_BASE="http://127.0.0.1:$P0_PORT"
P0_LOG=$(mktemp /tmp/misty-p0-e2e.XXXXXX.log)
P0_POINTER_STATE="/tmp/misty-p0-pointer-$$-$RANDOM.state"
P0_POINTER_CONFINED_STATE="/tmp/misty-p0-pointer-confined-$$-$RANDOM.state"
P0_POINTER_UNMAP_STATE="/tmp/misty-p0-pointer-unmap-$$-$RANDOM.state"
P0_POINTER_LEAF_STATE="/tmp/misty-p0-pointer-leaf-$$-$RANDOM.state"
P0_SESSION_STATE="/tmp/misty-p0-session-$$-$RANDOM.state"
P0_SESSION_RETRY_STATE="/tmp/misty-p0-session-retry-$$-$RANDOM.state"
P0_SESSION_DENIED_STATE="/tmp/misty-p0-session-denied-$$-$RANDOM.state"
P0_SESSION_DENIED_CLIENT_STATE="/tmp/misty-p0-session-denied-client-$$-$RANDOM.state"
P0_SESSION_COMMIT_STATE="/tmp/misty-p0-session-commit-$$-$RANDOM.state"
P0_SESSION_VIEWPORT_STATE="/tmp/misty-p0-session-viewport-$$-$RANDOM.state"
P0_SESSION_CONSTRUCTED_STATE="/tmp/misty-p0-session-constructed-$$-$RANDOM.state"
P0_SESSION_RECOVERY_STATE="/tmp/misty-p0-session-recovery-$$-$RANDOM.state"
P0_SESSION_RECOVERY_WRONG_STATE="/tmp/misty-p0-session-recovery-wrong-$$-$RANDOM.state"
P0_SESSION_RECOVERY_HOLD_STATE="/tmp/misty-p0-session-recovery-hold-$$-$RANDOM.state"
P0_SESSION_RECOVERY_KBD_STATE="/tmp/misty-p0-session-recovery-kbd-$$-$RANDOM.state"
P0_VK_IME_CONTROL="/tmp/misty-p0-vk-ime-$$-$RANDOM.control"
P0_VK_IME_STATE="/tmp/misty-p0-vk-ime-$$-$RANDOM.state"
P0_VK_IME_LOG="/tmp/misty-p0-vk-ime-$$-$RANDOM.log"
P0_DEADLINE_STATE="/tmp/misty-p0-session-deadline-$$-$RANDOM.state"
P0_OUTPUT_STATE="/tmp/misty-p0-output-$$-$RANDOM.state"
P0_POINTER_LOG="/tmp/misty-p0-pointer-$$-$RANDOM.log"
P0_POINTER_CONFINED_LOG="/tmp/misty-p0-pointer-confined-$$-$RANDOM.log"
P0_POINTER_UNMAP_LOG="/tmp/misty-p0-pointer-unmap-$$-$RANDOM.log"
P0_POINTER_LEAF_LOG="/tmp/misty-p0-pointer-leaf-$$-$RANDOM.log"
P0_SESSION_LOG="/tmp/misty-p0-session-$$-$RANDOM.log"
P0_SESSION_RETRY_LOG="/tmp/misty-p0-session-retry-$$-$RANDOM.log"
P0_SESSION_DENIED_LOG="/tmp/misty-p0-session-denied-$$-$RANDOM.log"
P0_SESSION_DENIED_CLIENT_LOG="/tmp/misty-p0-session-denied-client-$$-$RANDOM.log"
P0_SESSION_COMMIT_LOG="/tmp/misty-p0-session-commit-$$-$RANDOM.log"
P0_SESSION_VIEWPORT_LOG="/tmp/misty-p0-session-viewport-$$-$RANDOM.log"
P0_SESSION_CONSTRUCTED_LOG="/tmp/misty-p0-session-constructed-$$-$RANDOM.log"
P0_SESSION_RECOVERY_LOG="/tmp/misty-p0-session-recovery-$$-$RANDOM.log"
P0_SESSION_RECOVERY_WRONG_LOG="/tmp/misty-p0-session-recovery-wrong-$$-$RANDOM.log"
P0_SESSION_RECOVERY_HOLD_LOG="/tmp/misty-p0-session-recovery-hold-$$-$RANDOM.log"
P0_SESSION_RECOVERY_KBD_LOG="/tmp/misty-p0-session-recovery-kbd-$$-$RANDOM.log"
P0_DEADLINE_LOG="/tmp/misty-p0-session-deadline-$$-$RANDOM.log"
P0_OUTPUT_LOG="/tmp/misty-p0-output-$$-$RANDOM.log"
P0_OUTPUT_HOTPLUG_CONTROL="/tmp/misty-p0-output-hotplug-$$-$RANDOM.control"
P0_OUTPUT_RESIZE_CONTROL="/tmp/misty-p0-output-resize-$$-$RANDOM.control"
P0_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-$$-p0.sock"
P0_DEADLINE_BRIDGE_SOCK="$RUNTIME_DIR/misty-bridge-$$-p0-deadline.sock"
# Protocol regressionは既定テンプレートのJS layoutへ依存しない。空configで通常窓を
# compositor-nativeな配置のまま focus/constraint検証へ進める。
P0_CONFIG="$RUNTIME_DIR/misty-p0-empty-$$.js"
printf '%s\n' '// P0 protocol regression: intentionally empty JS config' >"$P0_CONFIG"
P0_DEADLINE_SOCK="wayland-misty-p0-deadline-$$-$RANDOM"
P0_DEADLINE_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
P0_DEADLINE_BASE="http://127.0.0.1:$P0_DEADLINE_PORT"
rm -f "$P0_POINTER_STATE" "$P0_POINTER_CONFINED_STATE" "$P0_POINTER_UNMAP_STATE" \
    "$P0_POINTER_LEAF_STATE" "$P0_SESSION_STATE" "$P0_SESSION_RETRY_STATE" \
    "$P0_SESSION_DENIED_STATE" "$P0_SESSION_DENIED_CLIENT_STATE" \
    "$P0_SESSION_COMMIT_STATE" "$P0_SESSION_VIEWPORT_STATE" \
    "$P0_SESSION_CONSTRUCTED_STATE" "$P0_SESSION_RECOVERY_STATE" \
    "$P0_SESSION_RECOVERY_WRONG_STATE" "$P0_SESSION_RECOVERY_HOLD_STATE" \
    "$P0_SESSION_RECOVERY_KBD_STATE" \
    "$P0_VK_IME_CONTROL" "$P0_VK_IME_STATE" \
    "$P0_DEADLINE_STATE" "$P0_OUTPUT_STATE" \
    "$P0_POINTER_LOG" "$P0_POINTER_CONFINED_LOG" "$P0_POINTER_UNMAP_LOG" \
    "$P0_POINTER_LEAF_LOG" "$P0_SESSION_LOG" "$P0_SESSION_RETRY_LOG" \
    "$P0_SESSION_DENIED_LOG" "$P0_SESSION_DENIED_CLIENT_LOG" \
    "$P0_SESSION_COMMIT_LOG" "$P0_SESSION_VIEWPORT_LOG" \
    "$P0_SESSION_CONSTRUCTED_LOG" "$P0_SESSION_RECOVERY_LOG" \
    "$P0_SESSION_RECOVERY_WRONG_LOG" "$P0_SESSION_RECOVERY_HOLD_LOG" \
    "$P0_SESSION_RECOVERY_KBD_LOG" "$P0_VK_IME_LOG" \
    "$P0_DEADLINE_LOG" \
    "$P0_OUTPUT_LOG" "$P0_OUTPUT_HOTPLUG_CONTROL" "$P0_OUTPUT_RESIZE_CONTROL" \
    "$RUNTIME_DIR/$P0_SOCK" "$RUNTIME_DIR/$P0_SOCK.lock" "$P0_BRIDGE_SOCK" \
    "$P0_DEADLINE_BRIDGE_SOCK" \
    "$RUNTIME_DIR/$P0_DEADLINE_SOCK" "$RUNTIME_DIR/$P0_DEADLINE_SOCK.lock"
MISTY_BACKEND=headless MISTY_HEADLESS_SIZE=800x600 MISTY_HEADLESS_OUTPUTS=2 MISTY_NO_XWAYLAND=1 \
MISTY_CONFIG="$P0_CONFIG" \
MISTY_HEADLESS_HOTPLUG_CONTROL="$P0_OUTPUT_HOTPLUG_CONTROL" \
MISTY_HEADLESS_RESIZE_CONTROL="$P0_OUTPUT_RESIZE_CONTROL" \
MISTY_HEADLESS_SESSION_LOCK_SIMULATE_PRESENT=1 \
MISTY_SOCKET="$P0_SOCK" MISTY_BRIDGE_PORT="$P0_PORT" MISTY_BRIDGE_SOCK="$P0_BRIDGE_SOCK" \
MISTY_BRIDGE_INSECURE=1 \
MISTY_SESSION_LOCK_CLIENTS="$FAKE_SESSION_LOCK_BIN,$FAKE_SESSION_LOCK_RECOVERY_BIN" \
MISTY_SESSION_LOCK_RECOVERY_CLIENTS="$FAKE_SESSION_LOCK_RECOVERY_BIN" \
    "$BIN" >"$P0_LOG" 2>&1 &
P0_PID=$!
p0_booted=0
for _ in $(seq 1 100); do
    if command curl -sf --max-time 1 "$P0_BASE/api/output" >/dev/null 2>&1; then
        p0_booted=1
        break
    fi
    if ! kill -0 "$P0_PID" 2>/dev/null; then break; fi
    sleep 0.1
done
if [ "$p0_booted" -eq 1 ]; then
    pass "P0 protocol lifecycle: headless compositor boot"
else
    fail "P0 protocol lifecycle: headless compositor boot"
    tail -n 40 "$P0_LOG" 2>/dev/null || true
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_POINTER_CONSTRAINTS_BIN" ]; then
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_POINTER_CONSTRAINTS_STATE="$P0_POINTER_STATE" \
    FAKE_POINTER_CONSTRAINTS_TIMEOUT_SECONDS=30 FAKE_POINTER_CONSTRAINTS_HOLD_SECONDS=2 \
        "$FAKE_POINTER_CONSTRAINTS_BIN" >"$P0_POINTER_LOG" 2>&1 &
    P0_CLIENT_PID=$!
    p0_ready=0
    for _ in $(seq 1 200); do
        if [ -f "$P0_POINTER_STATE" ] && grep -q '"ready": true' "$P0_POINTER_STATE"; then
            p0_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_ready" -eq 1 ]; then
        # focus前pendingのままabsolute motionを送り、focus/region条件成立後の
        # activationとlocked eventを確認する。layer geometryの反映前に届いた
        # 1回ではactivationしないことがあるため、locked eventまで同じ位置へ
        # absolute motionを繰り返す。
        p0_locked=0
        for _ in $(seq 1 100); do
            command curl -sf -X POST -H 'Content-Type: application/json' \
                -d '{"type":"pointer-motion","x":100,"y":100,"forward":true}' \
                "$P0_BASE/api/input" >/dev/null 2>&1
            if grep -q '"locked": true' "$P0_POINTER_STATE"; then
                p0_locked=1
                break
            fi
            sleep 0.05
        done
        # locked中のrelative motionは維持し、absolute motionは送られないこと。
        command curl -sf -X POST -H 'Content-Type: application/json' \
            -d '{"type":"pointer-motion","relative":true,"dx":7,"dy":-3,"dxUnaccel":2,"dyUnaccel":-1,"forward":true}' \
            "$P0_BASE/api/input" >/dev/null 2>&1
        p0_relative=0
        for _ in $(seq 1 200); do
            if grep -Eq '"relative_after_lock": [1-9]' "$P0_POINTER_STATE"; then
                p0_relative=1
                break
            fi
            sleep 0.05
        done
        command curl -sf -X POST -H 'Content-Type: application/json' \
            -d '{"type":"pointer-motion","x":120,"y":120,"forward":true}' \
            "$P0_BASE/api/input" >/dev/null 2>&1
        wait_pid "$P0_CLIENT_PID"
        p0_pointer_rc=$?
        P0_CLIENT_PID=""
        if [ "$p0_locked" -eq 1 ] && [ "$p0_relative" -eq 1 ] && [ "$p0_pointer_rc" -eq 0 ] && \
            python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d.get("locked") is True, d; assert d.get("motion_after_lock",0)==0, d; assert [7.0,-3.0] in d.get("locked_relative_deltas",[]), d; assert [2.0,-1.0] in d.get("locked_relative_unaccel_deltas",[]), d; assert [20.0,20.0] in d.get("locked_relative_deltas",[]), d; assert d.get("unlocked_count",0)==0, d; assert d.get("error") is None, d' "$P0_POINTER_STATE" 2>/dev/null; then
            pass "P0 pointer-constraints: pending -> locked, absolute motion suppressed, relative/unaccel retained"
        else
            fail "P0 pointer-constraints lifecycle (rc=$p0_pointer_rc)"
            cat "$P0_POINTER_STATE" 2>/dev/null || true
            cat "$P0_POINTER_LOG" 2>/dev/null || true
        fi
    else
        fail "P0 pointer-constraints: request became ready"
        cat "$P0_POINTER_STATE" 2>/dev/null || true
        cat "$P0_POINTER_LOG" 2>/dev/null || true
        stop_pid "$P0_CLIENT_PID"
        P0_CLIENT_PID=""
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_POINTER_LEAF_BIN" ]; then
    # XDG root上のsubsurfaceを実際のpointer focus対象にする。subsurface自身へ
    # lockをrequestし、leaf-local motion座標とlocked eventを検証する。
    rm -f "$P0_POINTER_LEAF_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_POINTER_LEAF_STATE="$P0_POINTER_LEAF_STATE" \
    FAKE_POINTER_LEAF_TIMEOUT_SECONDS=25 FAKE_POINTER_LEAF_HOLD_SECONDS=2 \
        "$FAKE_POINTER_LEAF_BIN" >"$P0_POINTER_LEAF_LOG" 2>&1 &
    P0_CLIENT_PID=$!
    p0_leaf_ready=0
    for _ in $(seq 1 200); do
        if [ -f "$P0_POINTER_LEAF_STATE" ] && grep -q '"configured": true' "$P0_POINTER_LEAF_STATE"; then
            p0_leaf_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_leaf_ready" -eq 1 ]; then
        # APIのwindow originはXDG window geometryの内容原点。通常窓は内容を
        # 1:1で描画するため、root surface-local (200,200) にあるsubsurface中心は
        # content-local座標をそのまま足したglobal座標になる。
        p0_leaf_point=""
        for _ in $(seq 1 100); do
            p0_leaf_point=$(command curl -sf --max-time 2 "$P0_BASE/api/windows" 2>/dev/null | \
                python3 -c 'import json,sys; d=json.load(sys.stdin); w=d[0] if d else {}; x=int(w.get("x",0)); y=int(w.get("y",0)); ww=int(w.get("w",0)); hh=int(w.get("h",0)); print(f"{x + 200} {y + 200}") if ww > 0 and hh > 0 else None' 2>/dev/null || true)
            if [ -n "$p0_leaf_point" ]; then
                break
            fi
            sleep 0.05
        done
        p0_leaf_locked=0
        if [ -n "$p0_leaf_point" ]; then
            p0_leaf_x=${p0_leaf_point%% *}
            p0_leaf_y=${p0_leaf_point##* }
            for _ in $(seq 1 100); do
                command curl -sf -X POST -H 'Content-Type: application/json' \
                    -d "{\"type\":\"pointer-motion\",\"x\":$p0_leaf_x,\"y\":$p0_leaf_y,\"forward\":true}" \
                    "$P0_BASE/api/input" >/dev/null 2>&1
                if grep -q '"locked": true' "$P0_POINTER_LEAF_STATE"; then
                    p0_leaf_locked=1
                    break
                fi
                sleep 0.05
            done
        fi
        wait_pid "$P0_CLIENT_PID"
        p0_pointer_leaf_rc=$?
        P0_CLIENT_PID=""
        if [ "$p0_leaf_locked" -eq 1 ] && [ "$p0_pointer_leaf_rc" -eq 0 ] && \
            python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d.get("locked") is True, d; assert d.get("enter_count",0)>0, d; assert d.get("leaf_enter_count",0)>0, d; assert d.get("motion_count",0)>0, d; m=d.get("last_motion"); assert m is not None, d; assert abs(m[0]-100.0)<1.0 and abs(m[1]-100.0)<1.0, d; assert d.get("error") is None, d' "$P0_POINTER_LEAF_STATE" 2>/dev/null; then
            pass "P0 pointer-constraints: XDG subsurface is leaf focus and supports constraint"
        else
            fail "P0 pointer-constraints XDG subsurface leaf lifecycle (rc=$p0_pointer_leaf_rc)"
            cat "$P0_POINTER_LEAF_STATE" 2>/dev/null || true
            cat "$P0_POINTER_LEAF_LOG" 2>/dev/null || true
        fi
    else
        fail "P0 pointer-constraints: XDG subsurface request became ready"
        cat "$P0_POINTER_LEAF_STATE" 2>/dev/null || true
        cat "$P0_POINTER_LEAF_LOG" 2>/dev/null || true
        stop_pid "$P0_CLIENT_PID"
        P0_CLIENT_PID=""
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_POINTER_CONSTRAINTS_BIN" ]; then
    # locked surfaceをnull-bufferでunmapする。constraint解除処理中や解除後の
    # motionで`wl_pointer.motion`が送られないことを確認する。
    rm -f "$P0_POINTER_UNMAP_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_POINTER_CONSTRAINTS_STATE="$P0_POINTER_UNMAP_STATE" \
    FAKE_POINTER_CONSTRAINTS_UNMAP=1 FAKE_POINTER_CONSTRAINTS_EXPECTED_RELATIVE=11,-5 \
    FAKE_POINTER_CONSTRAINTS_TIMEOUT_SECONDS=20 \
    FAKE_POINTER_CONSTRAINTS_HOLD_SECONDS=4 \
        "$FAKE_POINTER_CONSTRAINTS_BIN" >"$P0_POINTER_UNMAP_LOG" 2>&1 &
    P0_CLIENT_PID=$!
    p0_unmap_ready=0
    for _ in $(seq 1 200); do
        if [ -f "$P0_POINTER_UNMAP_STATE" ] && grep -q '"ready": true' "$P0_POINTER_UNMAP_STATE"; then
            p0_unmap_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_unmap_ready" -eq 1 ]; then
        p0_unmap_locked=0
        for _ in $(seq 1 100); do
            command curl -sf -X POST -H 'Content-Type: application/json' \
                -d '{"type":"pointer-motion","x":100,"y":100,"forward":true}' \
                "$P0_BASE/api/input" >/dev/null 2>&1
            if grep -q '"locked": true' "$P0_POINTER_UNMAP_STATE"; then
                p0_unmap_locked=1
                break
            fi
            sleep 0.05
        done
        if [ "$p0_unmap_locked" -eq 1 ]; then
            # clientはrelative motion受信後にnull-buffer commitを送る。
            command curl -sf -X POST -H 'Content-Type: application/json' \
                -d '{"type":"pointer-motion","relative":true,"dx":11,"dy":-5,"dxUnaccel":4,"dyUnaccel":-2,"forward":true}' \
                "$P0_BASE/api/input" >/dev/null 2>&1
            p0_unmapped=0
            for _ in $(seq 1 200); do
                if grep -q '"unmapped": true' "$P0_POINTER_UNMAP_STATE"; then
                    p0_unmapped=1
                    break
                fi
                sleep 0.05
            done
            if [ "$p0_unmapped" -eq 1 ]; then
                # unmap後のabsolute proposalでもclientへmotionを送らない。
                command curl -sf -X POST -H 'Content-Type: application/json' \
                    -d '{"type":"pointer-motion","x":140,"y":140,"forward":true}' \
                    "$P0_BASE/api/input" >/dev/null 2>&1
            fi
        fi
        wait_pid "$P0_CLIENT_PID"
        p0_pointer_unmap_rc=$?
        P0_CLIENT_PID=""
        if [ "$p0_unmap_locked" -eq 1 ] && [ "$p0_unmapped" -eq 1 ] && \
            [ "$p0_pointer_unmap_rc" -eq 0 ] && \
            python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d.get("unmapped") is True, d; assert d.get("unlocked_count",0)==1, d; assert d.get("motion_after_lock",0)==0, d; assert d.get("motion_after_unmap",0)==0, d; assert [11.0,-5.0] in d.get("locked_relative_deltas",[]), d; assert [4.0,-2.0] in d.get("locked_relative_unaccel_deltas",[]), d; assert d.get("error") is None, d' "$P0_POINTER_UNMAP_STATE" 2>/dev/null; then
            pass "P0 pointer-constraints: locked surface unmap suppresses motion"
        else
            fail "P0 pointer-constraints unmap lifecycle (rc=$p0_pointer_unmap_rc)"
            cat "$P0_POINTER_UNMAP_STATE" 2>/dev/null || true
            cat "$P0_POINTER_UNMAP_LOG" 2>/dev/null || true
        fi
    else
        fail "P0 pointer-constraints: unmap request became ready"
        cat "$P0_POINTER_UNMAP_STATE" 2>/dev/null || true
        cat "$P0_POINTER_UNMAP_LOG" 2>/dev/null || true
        stop_pid "$P0_CLIENT_PID"
        P0_CLIENT_PID=""
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_POINTER_CONSTRAINTS_BIN" ]; then
    # confined pointerの領域外移動ではabsolute位置を保持する一方、
    # clipping前のunclipped relative motionをdropしないことを確認する。
    rm -f "$P0_POINTER_CONFINED_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_POINTER_CONSTRAINTS_STATE="$P0_POINTER_CONFINED_STATE" \
    FAKE_POINTER_CONSTRAINTS_MODE=confined FAKE_POINTER_CONSTRAINTS_EXPECTED_RELATIVE=1000,1000 \
    FAKE_POINTER_CONSTRAINTS_TIMEOUT_SECONDS=20 \
        "$FAKE_POINTER_CONSTRAINTS_BIN" >"$P0_POINTER_CONFINED_LOG" 2>&1 &
    P0_CLIENT_PID=$!
    p0_confined_ready=0
    for _ in $(seq 1 200); do
        if [ -f "$P0_POINTER_CONFINED_STATE" ] && grep -q '"ready": true' "$P0_POINTER_CONFINED_STATE"; then
            p0_confined_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_confined_ready" -eq 1 ]; then
        p0_confined=0
        for _ in $(seq 1 100); do
            command curl -sf -X POST -H 'Content-Type: application/json' \
                -d '{"type":"pointer-motion","x":100,"y":100,"forward":true}' \
                "$P0_BASE/api/input" >/dev/null 2>&1
            if grep -q '"confined": true' "$P0_POINTER_CONFINED_STATE"; then
                p0_confined=1
                break
            fi
            sleep 0.05
        done
        if [ "$p0_confined" -eq 1 ]; then
            # activationに使ったabsolute motionは正当に転送済みなので、
            # outward relative motionの前後でwl_pointer.motion件数を比較する。
            # activation eventとmotion eventのdelivery順序にraceがあるため、
            # 件数が連続して安定してからbaselineを記録する。
            p0_confined_motion_before=""
            p0_confined_motion_prev=""
            p0_confined_motion_stable=0
            for _ in $(seq 1 20); do
                p0_confined_motion_now=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("motion_after_confined",0))' "$P0_POINTER_CONFINED_STATE" 2>/dev/null || true)
                if [ -n "$p0_confined_motion_now" ] && \
                    [ "$p0_confined_motion_now" = "$p0_confined_motion_prev" ]; then
                    p0_confined_motion_stable=$((p0_confined_motion_stable + 1))
                else
                    p0_confined_motion_stable=0
                fi
                p0_confined_motion_prev="$p0_confined_motion_now"
                if [ "$p0_confined_motion_stable" -ge 3 ]; then
                    p0_confined_motion_before="$p0_confined_motion_now"
                    break
                fi
                sleep 0.05
            done
            # 800x600 outputのregion外へ大きくproposed relative moveを送る。
            # absolute位置は保持し、元の1000x1000 deltaがrelative eventへ残る。
            command curl -sf -X POST -H 'Content-Type: application/json' \
                -d '{"type":"pointer-motion","relative":true,"dx":1000,"dy":1000,"forward":true}' \
                "$P0_BASE/api/input" >/dev/null 2>&1
        fi
        wait_pid "$P0_CLIENT_PID"
        p0_pointer_confined_rc=$?
        P0_CLIENT_PID=""
        if [ "$p0_confined" -eq 1 ] && [ "$p0_pointer_confined_rc" -eq 0 ] && \
            python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); before=int(sys.argv[2]); assert d.get("confined") is True, d; assert d.get("motion_after_confined",0)==before, (before,d); assert [1000.0,1000.0] in d.get("confined_relative_deltas",[]), d; assert d.get("unconfined_count",0)==0, d; assert d.get("error") is None, d' "$P0_POINTER_CONFINED_STATE" "${p0_confined_motion_before:-}" 2>/dev/null; then
            pass "P0 pointer-constraints: confined clipping retains unclipped relative motion"
        else
            fail "P0 pointer-constraints confined lifecycle (rc=$p0_pointer_confined_rc)"
            cat "$P0_POINTER_CONFINED_STATE" 2>/dev/null || true
            cat "$P0_POINTER_CONFINED_LOG" 2>/dev/null || true
        fi
    else
        fail "P0 pointer-constraints: confined request became ready"
        cat "$P0_POINTER_CONFINED_STATE" 2>/dev/null || true
        cat "$P0_POINTER_CONFINED_LOG" 2>/dev/null || true
        stop_pid "$P0_CLIENT_PID"
        P0_CLIENT_PID=""
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_SESSION_LOCK_BIN" ]; then
    # pending lock objectをdestroyして同一connection/outputで再試行し、
    # さらにlock-surface protocol resourceだけをdestroyする。underlying
    # wl_surfaceはclient内に残す。
    rm -f "$P0_SESSION_RETRY_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_RETRY_STATE" \
    FAKE_SESSION_LOCK_RETRY_PENDING=1 FAKE_SESSION_LOCK_DESTROY_RESOURCE=1 \
    FAKE_SESSION_LOCK_UNLOCK=1 FAKE_SESSION_LOCK_HOLD_SECONDS=3 \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_RETRY_LOG" 2>&1 &
    P0_CLIENT_PID=$!
    p0_fallback=0
    for _ in $(seq 1 200); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_confirmed") is True, d; assert d.get("session_lock_fallback_outputs")==1, d' 2>/dev/null; then
            p0_fallback=1
            break
        fi
        sleep 0.05
    done
    wait_pid "$P0_CLIENT_PID"
    p0_session_retry_rc=$?
    P0_CLIENT_PID=""
    if [ "$p0_session_retry_rc" -eq 0 ] && \
        grep -q '^retried_pending=true$' "$P0_SESSION_RETRY_STATE" && \
        grep -q '^destroyed_resource=true$' "$P0_SESSION_RETRY_STATE"; then
        pass "P0 session-lock: pending retry reuses output after lock destroy"
    else
        fail "P0 session-lock: pending retry (rc=$p0_session_retry_rc)"
        cat "$P0_SESSION_RETRY_STATE" 2>/dev/null || true
        cat "$P0_SESSION_RETRY_LOG" 2>/dev/null || true
    fi
    if [ "$p0_fallback" -eq 1 ]; then
        pass "P0 session-lock: lock-surface resource destroy triggers one-output fallback"
    else
        fail "P0 session-lock: lock-surface resource destroy fallback"
        cat "$P0_SESSION_RETRY_STATE" 2>/dev/null || true
        cat "$P0_SESSION_RETRY_LOG" 2>/dev/null || true
    fi
    p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
    if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is False, d' 2>/dev/null; then
        pass "P0 session-lock: unlock restores idle state after resource regression"
    else
        fail "P0 session-lock: unlock after resource regression ($p0_stats)"
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_SESSION_LOCK_BIN" ]; then
    # active lockがある状態でdenied objectを同一connectionからdestroyし、
    # さらに別connectionのdenied object切断後もactive lockが維持されることを
    # 確認する。denied objectのlock surface作成もactive surface registryへ
    # 混ざらないことをstatsのfallback countで検証する。
    rm -f "$P0_SESSION_DENIED_STATE" "$P0_SESSION_DENIED_CLIENT_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_DENIED_STATE" \
    FAKE_SESSION_LOCK_DENIED_OBJECT=1 FAKE_SESSION_LOCK_UNLOCK=1 \
    FAKE_SESSION_LOCK_HOLD_SECONDS=4 \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_DENIED_LOG" 2>&1 &
    P0_CLIENT_PID=$!
    p0_denied_ready=0
    for _ in $(seq 1 200); do
        if [ -f "$P0_SESSION_DENIED_STATE" ] && \
            grep -q '^active_locked_after_denied_destroy=true$' "$P0_SESSION_DENIED_STATE"; then
            p0_denied_ready=1
            break
        fi
        sleep 0.05
    done
    p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
    if [ "$p0_denied_ready" -eq 1 ] && echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_confirmed") is True, d; assert d.get("session_lock_fallback_outputs")==0, d' 2>/dev/null; then
        pass "P0 session-lock: denied object surface/destroy does not affect active lock"
    else
        fail "P0 session-lock: denied object destroy isolation ($p0_stats)"
        cat "$P0_SESSION_DENIED_STATE" 2>/dev/null || true
        cat "$P0_SESSION_DENIED_LOG" 2>/dev/null || true
    fi

    # 別clientのdenied objectはfinished後に切断される。denied resourceの
    # destroy callbackがactive lockをabort/finishしないことを確認する。
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_DENIED_CLIENT_STATE" \
    FAKE_SESSION_LOCK_DENIED_ONLY=1 \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_DENIED_CLIENT_LOG" 2>&1
    p0_denied_client_rc=$?
    p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
    if [ "$p0_denied_client_rc" -eq 0 ] && \
        grep -q '^status=denied$' "$P0_SESSION_DENIED_CLIENT_STATE" && \
        grep -q '^denied_finished=true$' "$P0_SESSION_DENIED_CLIENT_STATE" && \
        grep -q '^finished=false$' "$P0_SESSION_DENIED_CLIENT_STATE" && \
        echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_confirmed") is True, d; assert d.get("session_lock_fallback_outputs")==0, d' 2>/dev/null; then
        pass "P0 session-lock: denied object disconnect does not affect active lock"
    else
        fail "P0 session-lock: denied object disconnect isolation (rc=$p0_denied_client_rc, $p0_stats)"
        cat "$P0_SESSION_DENIED_CLIENT_STATE" 2>/dev/null || true
        cat "$P0_SESSION_DENIED_CLIENT_LOG" 2>/dev/null || true
    fi

    wait_pid "$P0_CLIENT_PID"
    p0_denied_rc=$?
    P0_CLIENT_PID=""
    if [ "$p0_denied_rc" -eq 0 ] && \
        grep -q '^active_locked_after_denied_destroy=true$' "$P0_SESSION_DENIED_STATE" && \
        grep -q '^denied_destroyed=true$' "$P0_SESSION_DENIED_STATE" && \
        grep -q '^denied_surface_destroyed=true$' "$P0_SESSION_DENIED_STATE"; then
        pass "P0 session-lock: denied object configure ack and cleanup completed"
    else
        fail "P0 session-lock: denied object cleanup (rc=$p0_denied_rc)"
        cat "$P0_SESSION_DENIED_STATE" 2>/dev/null || true
        cat "$P0_SESSION_DENIED_LOG" 2>/dev/null || true
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_SESSION_LOCK_BIN" ]; then
    # 新しいbufferをattachしないcommitは、直前のcurrent bufferをeffective
    # contentとして寸法検証へ渡せなければならない。protocol errorなしで
    # lockedへ到達することを確認する。
    rm -f "$P0_SESSION_COMMIT_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_COMMIT_STATE" \
    FAKE_SESSION_LOCK_COMMIT_WITHOUT_BUFFER=1 FAKE_SESSION_LOCK_UNLOCK=1 \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_COMMIT_LOG" 2>&1
    p0_commit_rc=$?
    if [ "$p0_commit_rc" -eq 0 ] && \
        grep -q '^status=locked$' "$P0_SESSION_COMMIT_STATE" && \
        grep -q '^commit_without_new_buffer=true$' "$P0_SESSION_COMMIT_STATE" && \
        grep -q '^finished=false$' "$P0_SESSION_COMMIT_STATE"; then
        pass "P0 session-lock: commit without a new buffer keeps current content valid"
    else
        fail "P0 session-lock: commit without a new buffer (rc=$p0_commit_rc)"
        cat "$P0_SESSION_COMMIT_STATE" 2>/dev/null || true
        cat "$P0_SESSION_COMMIT_LOG" 2>/dev/null || true
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_SESSION_LOCK_BIN" ]; then
    # wp_viewportのsource-only cropは、destinationなしでもsource rectangleを
    # surfaceの有効寸法として扱う。2倍bufferをconfigure寸法だけcropして
    # commitし、buffer logical sizeへの誤fallbackがdimensions_mismatchに
    # ならないことを確認する。
    rm -f "$P0_SESSION_VIEWPORT_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_VIEWPORT_STATE" \
    FAKE_SESSION_LOCK_SOURCE_VIEWPORT=1 FAKE_SESSION_LOCK_UNLOCK=1 \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_VIEWPORT_LOG" 2>&1
    p0_viewport_rc=$?
    if [ "$p0_viewport_rc" -eq 0 ] && \
        grep -q '^status=locked$' "$P0_SESSION_VIEWPORT_STATE" && \
        grep -q '^finished=false$' "$P0_SESSION_VIEWPORT_STATE"; then
        pass "P0 session-lock: source-only viewport uses effective source dimensions"
    else
        fail "P0 session-lock: source-only viewport dimensions (rc=$p0_viewport_rc)"
        cat "$P0_SESSION_VIEWPORT_STATE" 2>/dev/null || true
        cat "$P0_SESSION_VIEWPORT_LOG" 2>/dev/null || true
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_SESSION_LOCK_BIN" ]; then
    # 先に空commitされたsurfaceをget_lock_surfaceへ渡した場合は
    # already_constructed protocol errorになること。
    rm -f "$P0_SESSION_CONSTRUCTED_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_CONSTRUCTED_STATE" \
    FAKE_SESSION_LOCK_EXPECT_ALREADY_CONSTRUCTED=1 \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_CONSTRUCTED_LOG" 2>&1
    p0_constructed_rc=$?
    if [ "$p0_constructed_rc" -eq 0 ] && \
        grep -q '^status=already-constructed$' "$P0_SESSION_CONSTRUCTED_STATE" && \
        grep -q '^already_constructed=true$' "$P0_SESSION_CONSTRUCTED_STATE"; then
        pass "P0 session-lock: previously committed surface is already_constructed"
    else
        fail "P0 session-lock: already_constructed protocol error (rc=$p0_constructed_rc)"
        cat "$P0_SESSION_CONSTRUCTED_STATE" 2>/dev/null || true
        cat "$P0_SESSION_CONSTRUCTED_LOG" 2>/dev/null || true
    fi
fi

if [ -x "$FAKE_SESSION_LOCK_BIN" ]; then
    # required black frameが永久にpresentされないheadless模擬環境。2秒の
    # terminal deadlineでrequestがfinishedへ終端し、sessionがidleへ戻ることを
    # 実protocol eventで確認する。
    rm -f "$P0_DEADLINE_STATE"
    MISTY_BACKEND=headless MISTY_HEADLESS_SIZE=800x600 MISTY_HEADLESS_OUTPUTS=1 \
    MISTY_NO_XWAYLAND=1 MISTY_HEADLESS_SESSION_LOCK_SIMULATE_PRESENT=0 \
    MISTY_SOCKET="$P0_DEADLINE_SOCK" MISTY_BRIDGE_PORT="$P0_DEADLINE_PORT" \
    MISTY_BRIDGE_SOCK="$P0_DEADLINE_BRIDGE_SOCK" \
    MISTY_BRIDGE_INSECURE=1 MISTY_SESSION_LOCK_CLIENTS="$FAKE_SESSION_LOCK_BIN" \
        "$BIN" >"$P0_DEADLINE_LOG" 2>&1 &
    P0_DEADLINE_PID=$!
    p0_deadline_booted=0
    for _ in $(seq 1 100); do
        if command curl -sf --max-time 1 "$P0_DEADLINE_BASE/api/output" >/dev/null 2>&1; then
            p0_deadline_booted=1
            break
        fi
        if ! kill -0 "$P0_DEADLINE_PID" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if [ "$p0_deadline_booted" -eq 1 ]; then
        WAYLAND_DISPLAY="$P0_DEADLINE_SOCK" FAKE_SESSION_LOCK_STATE="$P0_DEADLINE_STATE" \
        FAKE_SESSION_LOCK_EXPECT_FINISHED=1 \
            "$FAKE_SESSION_LOCK_BIN" >/dev/null 2>&1
        p0_deadline_rc=$?
    else
        p0_deadline_rc=1
    fi
    p0_deadline_stats=$(command curl -sf --max-time 2 "$P0_DEADLINE_BASE/api/stats/frame" 2>/dev/null)
    if [ "$p0_deadline_booted" -eq 1 ] && [ "$p0_deadline_rc" -eq 0 ] && \
        grep -q '^status=finished$' "$P0_DEADLINE_STATE" && \
        grep -q '^finished=true$' "$P0_DEADLINE_STATE" && \
        grep -q '^locked=false$' "$P0_DEADLINE_STATE" && \
        echo "$p0_deadline_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is False, d; assert d.get("session_lock_confirmed") is False, d' 2>/dev/null; then
        pass "P0 session-lock: missing required frame reaches terminal finished deadline"
    else
        fail "P0 session-lock: terminal deadline (rc=$p0_deadline_rc, $p0_deadline_stats)"
        cat "$P0_DEADLINE_STATE" 2>/dev/null || true
        tail -n 60 "$P0_DEADLINE_LOG" 2>/dev/null || true
    fi
    stop_pid "$P0_DEADLINE_PID"
    P0_DEADLINE_PID=""
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_SESSION_LOCK_BIN" ]; then
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_STATE" \
    FAKE_SESSION_LOCK_DESTROY_RESOURCE=1 FAKE_SESSION_LOCK_REUSE_RETAINED_SURFACE=1 \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_LOG" 2>&1 &
    P0_CLIENT_PID=$!
    p0_session_locked=0
    for _ in $(seq 1 200); do
        if [ -f "$P0_SESSION_STATE" ] && grep -q '^status=role-rejected$' "$P0_SESSION_STATE"; then
            p0_session_locked=1
            break
        fi
        sleep 0.05
    done
    p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
    if [ "$p0_session_locked" -eq 1 ] && echo "$p0_stats" | \
        python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_confirmed") is True, d' 2>/dev/null; then
        pass "P0 session-lock: all outputs locked/confirmed while client is connected"
    else
        fail "P0 session-lock locked state ($p0_stats)"
    fi
    wait_pid "$P0_CLIENT_PID"
    p0_session_rc=$?
    P0_CLIENT_PID=""
    if [ "$p0_session_rc" -eq 0 ] && grep -q '^status=role-rejected$' "$P0_SESSION_STATE" && \
        grep -q '^locked=true$' "$P0_SESSION_STATE" && \
        grep -q '^destroyed_resource=true$' "$P0_SESSION_STATE" && \
        grep -q '^retained_surface_rejected=true$' "$P0_SESSION_STATE" && \
        grep -q '^outputs=2$' "$P0_SESSION_STATE" && \
        grep -q '^surfaces=2$' "$P0_SESSION_STATE" && \
        grep -q '^configures=2$' "$P0_SESSION_STATE"; then
        pass "P0 session-lock: lock surface created/configured for every output"
        pass "P0 session-lock: retained lock surface reuse is rejected"
    else
        fail "P0 session-lock lifecycle (rc=$p0_session_rc)"
        cat "$P0_SESSION_STATE" 2>/dev/null || true
        cat "$P0_SESSION_LOG" 2>/dev/null || true
    fi
    # ext-session-lock-v1仕様では、locked event送信後のclient切断でも
    # compositorがsessionをunlockしてはいけない。black fallbackのままlocked維持する。
    p0_disconnected=0
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_confirmed") is True, d' 2>/dev/null; then
            p0_disconnected=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_disconnected" -eq 1 ]; then
        pass "P0 session-lock: client disconnect keeps session locked"
    else
        fail "P0 session-lock unlocked after client disconnect ($p0_stats)"
    fi
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_SESSION_LOCK_RECOVERY_BIN" ]; then
    # D-4: 死亡したlock ownerをrecovery clientが引き継ぐ (protocol上、
    # Compositors may allow a new client to take responsibility for unlocking)。
    # 1) 引き継ぎ後のownerはrecoveryになり、sessionはlockedのまま維持される。
    # 2) recovery clientの切断で引き継ぎが失敗しても、sessionはunlockされない。
    # 3) 誤ったtokenではunlockできず、sessionはlockedのまま維持される。
    # 4) 正しいtokenならrecovery clientが`locked` eventを受け取り、
    #    `unlock_and_destroy` で通常状態へ戻る。
    rm -f "$P0_SESSION_RECOVERY_STATE" "$P0_SESSION_RECOVERY_WRONG_STATE" \
        "$P0_SESSION_RECOVERY_HOLD_STATE"
    # 现任ownerの死亡をcompositorが検知する (recovery引き継ぎ可) まで待つ。
    p0_recovery_ready=0
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_confirmed") is True, d; assert d.get("session_lock_recovery_available") is True, d' 2>/dev/null; then
            p0_recovery_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_recovery_ready" -eq 1 ]; then
        pass "P0 session-lock recovery: dead owner exposes recovery takeover"
    else
        fail "P0 session-lock recovery: takeover is not available ($p0_stats)"
    fi

    # recovery clientを起動し、ownerの引き継ぎが成立する (owner=recovery,
    # さらにrecovery_available=false ＝ 现任ownerが生きている) まで待つ。
    WAYLAND_DISPLAY="$P0_SOCK" MISTY_RECOVERY_STATE="$P0_SESSION_RECOVERY_HOLD_STATE" \
    MISTY_RECOVERY_TOKEN="correct-recovery-token" MISTY_RECOVERY_SCRIPT=hold \
    MISTY_RECOVERY_TIMEOUT_SECONDS=30 \
        "$FAKE_SESSION_LOCK_RECOVERY_BIN" >"$P0_SESSION_RECOVERY_HOLD_LOG" 2>&1 &
    p0_recovery_hold_pid=$!
    p0_recovery_taken_over=0
    for _ in $(seq 1 200); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if grep -q '^status=locked$' "$P0_SESSION_RECOVERY_HOLD_STATE" 2>/dev/null && \
            grep -q '^surfaces=2$' "$P0_SESSION_RECOVERY_HOLD_STATE" 2>/dev/null && \
            echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_owner")=="recovery", d; assert d.get("session_lock_recovery_available") is False, d; assert d.get("session_lock_owner_generation")>=1, d' 2>/dev/null; then
            p0_recovery_taken_over=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_recovery_taken_over" -eq 1 ]; then
        pass "P0 session-lock recovery: recovery client takes over the dead owner"
    else
        fail "P0 session-lock recovery: takeover did not happen ($p0_stats)"
        cat "$P0_SESSION_RECOVERY_HOLD_STATE" 2>/dev/null || true
        cat "$P0_SESSION_RECOVERY_HOLD_LOG" 2>/dev/null || true
    fi

    # recovery clientを切断する。引き継ぎが失敗しても **sessionはlockedのまま**
    # 維持され (unlockしない)、次のrecovery clientが引き継げる状態へ戻る。
    kill "$p0_recovery_hold_pid" 2>/dev/null || true
    wait "$p0_recovery_hold_pid" 2>/dev/null || true
    p0_recovery_ready=0
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_confirmed") is True, d; assert d.get("session_lock_recovery_available") is True, d' 2>/dev/null; then
            p0_recovery_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_recovery_ready" -eq 1 ]; then
        pass "P0 session-lock recovery: recovery client disconnect keeps the session locked"
    else
        fail "P0 session-lock recovery: session was unlocked after recovery disconnect ($p0_stats)"
    fi

    WAYLAND_DISPLAY="$P0_SOCK" MISTY_RECOVERY_STATE="$P0_SESSION_RECOVERY_WRONG_STATE" \
    MISTY_RECOVERY_TOKEN="correct-recovery-token" MISTY_RECOVERY_SCRIPT=wrong \
        "$FAKE_SESSION_LOCK_RECOVERY_BIN" >"$P0_SESSION_RECOVERY_WRONG_LOG" 2>&1
    p0_recovery_wrong_rc=$?
    p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
    if [ "$p0_recovery_wrong_rc" -eq 0 ] && \
        grep -q '^status=rejected$' "$P0_SESSION_RECOVERY_WRONG_STATE" && \
        echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_confirmed") is True, d' 2>/dev/null; then
        pass "P0 session-lock recovery: wrong token keeps the session locked"
    else
        fail "P0 session-lock recovery: wrong token (rc=$p0_recovery_wrong_rc, $p0_stats)"
        cat "$P0_SESSION_RECOVERY_WRONG_STATE" 2>/dev/null || true
        cat "$P0_SESSION_RECOVERY_WRONG_LOG" 2>/dev/null || true
    fi

    # recovery clientは切断済み → 次のrecovery clientが引き継げる。
    p0_recovery_ready=0
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is True, d; assert d.get("session_lock_recovery_available") is True, d' 2>/dev/null; then
            p0_recovery_ready=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_recovery_ready" -ne 1 ]; then
        fail "P0 session-lock recovery: second takeover is not available ($p0_stats)"
    fi

    WAYLAND_DISPLAY="$P0_SOCK" MISTY_RECOVERY_STATE="$P0_SESSION_RECOVERY_STATE" \
    MISTY_RECOVERY_TOKEN="correct-recovery-token" MISTY_RECOVERY_SCRIPT=unlock \
        "$FAKE_SESSION_LOCK_RECOVERY_BIN" >"$P0_SESSION_RECOVERY_LOG" 2>&1
    p0_recovery_rc=$?
    p0_recovery_unlocked=0
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is False, d; assert d.get("session_lock_confirmed") is False, d; assert d.get("session_lock_owner")=="none", d' 2>/dev/null; then
            p0_recovery_unlocked=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_recovery_rc" -eq 0 ] && [ "$p0_recovery_unlocked" -eq 1 ] && \
        grep -q '^status=unlocked$' "$P0_SESSION_RECOVERY_STATE" && \
        grep -q '^surfaces=2$' "$P0_SESSION_RECOVERY_STATE"; then
        pass "P0 session-lock recovery: takeover unlocks the session"
    else
        fail "P0 session-lock recovery: takeover unlock (rc=$p0_recovery_rc, $p0_stats)"
        cat "$P0_SESSION_RECOVERY_STATE" 2>/dev/null || true
        cat "$P0_SESSION_RECOVERY_LOG" 2>/dev/null || true
    fi

    # 対話モード (keyboard入力) の回帰。
    # `wl_keyboard` は global ではないので `wl_seat.get_keyboard` 経由で取得
    # する。加えて、keymap fd は SCM_RIGHTS で受け取った **sender と同じ
    # open file description** を共有するため file offset も共有され、seek
    # せずに読むと **空** になる (key event を解釈できない)。
    # ここでは「keymap を受け取って解釈できた」こと (keymap=true) を観測する。
    # lock 中は合成入力 (`/api/input`) が意図的にdropされるため、token 入力
    # 自体は実キーボードによる目視確認に委ねる。
    rm -f "$P0_SESSION_RECOVERY_KBD_STATE"
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_STATE" \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_LOG" 2>&1 &
    p0_kbd_primary_pid=$!
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_lock_owner")=="primary", d' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    kill -9 "$p0_kbd_primary_pid" 2>/dev/null || true
    wait "$p0_kbd_primary_pid" 2>/dev/null || true
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_lock_recovery_available") is True, d' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    WAYLAND_DISPLAY="$P0_SOCK" MISTY_RECOVERY_STATE="$P0_SESSION_RECOVERY_KBD_STATE" \
    MISTY_RECOVERY_TOKEN="correct-recovery-token" MISTY_RECOVERY_TIMEOUT_SECONDS=20 \
        "$FAKE_SESSION_LOCK_RECOVERY_BIN" >"$P0_SESSION_RECOVERY_KBD_LOG" 2>&1 &
    p0_kbd_recovery_pid=$!
    p0_kbd_keymap=0
    for _ in $(seq 1 200); do
        if grep -q '^keymap=true$' "$P0_SESSION_RECOVERY_KBD_STATE" 2>/dev/null; then
            p0_kbd_keymap=1
            break
        fi
        sleep 0.05
    done
    if [ "$p0_kbd_keymap" -eq 1 ]; then
        pass "P0 session-lock recovery: interactive mode receives the keyboard keymap"
    else
        fail "P0 session-lock recovery: interactive mode did not receive the keymap"
        cat "$P0_SESSION_RECOVERY_KBD_STATE" 2>/dev/null || true
        cat "$P0_SESSION_RECOVERY_KBD_LOG" 2>/dev/null || true
    fi
    kill "$p0_kbd_recovery_pid" 2>/dev/null || true
    wait "$p0_kbd_recovery_pid" 2>/dev/null || true

    # ------------------------------------------------------------------
    # 対話モードの **token入力** を自動化する。
    #
    # 実キーボード (uinput) はテスト環境から操作できないため、
    # `zwp_virtual_keyboard_v1` 経路で **実 key event と同じ evdev keycode**
    # を送る。compositor は virtual-keyboard の key をそのまま
    # `wl_keyboard.key` へ流す (evdev keycode のまま) ので、受け取る client は
    # protocol 規定どおり **+8** して xkb keycode へ変換する必要がある。
    #
    # ここで検証する:
    #   - 入力した文字が **正しい文字** として入ること (化けていない)
    #   - Backspace が直前の1文字を **消す** こと (文字に数えない)
    #   - Enter が文字数に **数えられない** こと
    #   - その結果 token が一致して unlock されること
    #
    # 「+8 を忘れる」実装 (Backspace→'5' / Enter→'t' になる) だと
    # typed が 0 にならず unlock できないため、必ず落ちる。
    # ------------------------------------------------------------------
    rm -f "$P0_SESSION_RECOVERY_KBD_STATE" "$P0_VK_IME_CONTROL" "$P0_VK_IME_STATE" \
        "$P0_VK_IME_LOG"
    # primary ownerを立てて死亡させ、引き継ぎ可能にする。
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_SESSION_LOCK_STATE="$P0_SESSION_STATE" \
        "$FAKE_SESSION_LOCK_BIN" >"$P0_SESSION_LOG" 2>&1 &
    p0_vk_primary_pid=$!
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_lock_owner")=="primary", d' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    kill -9 "$p0_vk_primary_pid" 2>/dev/null || true
    wait "$p0_vk_primary_pid" 2>/dev/null || true
    for _ in $(seq 1 100); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_lock_recovery_available") is True, d' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done

    # virtual-keyboard クライアント (fake-ime) を起動する。
    WAYLAND_DISPLAY="$P0_SOCK" FAKE_IME_VIRTUAL_KEYBOARD=1 \
    FAKE_IME_CONTROL="$P0_VK_IME_CONTROL" FAKE_IME_STATE="$P0_VK_IME_STATE" \
        "$FAKE_IME_BIN" >"$P0_VK_IME_LOG" 2>&1 &
    p0_vk_ime_pid=$!
    p0_vk_ready=0
    for _ in $(seq 1 100); do
        if grep -aq 'virtual-keyboard-created' "$P0_VK_IME_STATE" 2>/dev/null; then
            p0_vk_ready=1
            break
        fi
        sleep 0.05
    done

    # recovery clientを対話モードで起動する (引き継ぎを待つ)。
    #
    # token は **大文字を含む** ものを使う。修飾キー (Shift) を保持する
    # 実装が壊れていると大文字が小文字のままになり、token が一致しない
    # (=この E2E が落ちる) ため。
    WAYLAND_DISPLAY="$P0_SOCK" MISTY_RECOVERY_STATE="$P0_SESSION_RECOVERY_KBD_STATE" \
    MISTY_RECOVERY_TOKEN="Correct-Recovery-Token" MISTY_RECOVERY_TIMEOUT_SECONDS=30 \
        "$FAKE_SESSION_LOCK_RECOVERY_BIN" >"$P0_SESSION_RECOVERY_KBD_LOG" 2>&1 &
    p0_vk_recovery_pid=$!
    p0_vk_owner=0
    for _ in $(seq 1 200); do
        p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
        if grep -q '^keymap=true$' "$P0_SESSION_RECOVERY_KBD_STATE" 2>/dev/null && \
            echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_lock_owner")=="recovery", d' 2>/dev/null; then
            p0_vk_owner=1
            break
        fi
        sleep 0.05
    done

    if [ "$p0_vk_ready" -ne 1 ] || [ "$p0_vk_owner" -ne 1 ]; then
        fail "P0 session-lock recovery: virtual keyboard input setup (ime=$p0_vk_ready owner=$p0_vk_owner)"
        cat "$P0_VK_IME_LOG" 2>/dev/null || true
        cat "$P0_SESSION_RECOVERY_KBD_LOG" 2>/dev/null || true
    else
        # token + 余分な1文字を入力してから、Backspace で余分な1文字を消し、
        # Enter で確定する。
        #   - 余分な1文字 → Backspace で消せること (文字数が増えないこと)
        #   - Enter → 文字数が増えず、token が一致して unlock されること
        #
        # 余分な1文字は **大文字 `X`** にする。Shift は「押している間だけ」
        # 効くので、Shift を保持する実装 (press で保持 → release で離す) が
        # 壊れていると `X` が小文字 `x` になる。token 自体にも大文字が
        # あるので、その場合も token が一致せず unlock されない。
        p0_vk_token="Correct-Recovery-Token"
        p0_vk_expected=$((${#p0_vk_token} + 1))
        printf '%s\n' '{"id":1,"command":"virtual-type","text":"Correct-Recovery-TokenX"}' \
            >"$P0_VK_IME_CONTROL"
        # 文字入力 (token+1文字) が反映されるまで待つ。
        p0_vk_typed=0
        for _ in $(seq 1 200); do
            p0_vk_typed=$(sed -n 's/^typed=//p' "$P0_SESSION_RECOVERY_KBD_STATE" 2>/dev/null | tail -1)
            if [ "${p0_vk_typed:-0}" -ge "$p0_vk_expected" ] 2>/dev/null; then
                break
            fi
            sleep 0.05
        done
        # Backspace (evdev 14) → 余分な1文字を消す。文字数は token の長さのまま。
        printf '%s\n' '{"id":2,"command":"virtual-keys","keys":[14]}' \
            >"$P0_VK_IME_CONTROL"
        p0_vk_after_backspace=""
        for _ in $(seq 1 200); do
            p0_vk_after_backspace=$(sed -n 's/^typed=//p' "$P0_SESSION_RECOVERY_KBD_STATE" 2>/dev/null | tail -1)
            if [ "${p0_vk_after_backspace:-0}" -eq "${#p0_vk_token}" ] 2>/dev/null; then
                break
            fi
            sleep 0.05
        done
        # Enter (evdev 28) → 文字数は変わらず、token が一致して unlock される。
        printf '%s\n' '{"id":3,"command":"virtual-keys","keys":[28]}' \
            >"$P0_VK_IME_CONTROL"
        p0_vk_rc=1
        for _ in $(seq 1 200); do
            if ! kill -0 "$p0_vk_recovery_pid" 2>/dev/null; then
                wait "$p0_vk_recovery_pid" 2>/dev/null
                p0_vk_rc=$?
                break
            fi
            sleep 0.05
        done
        p0_vk_unlocked=0
        for _ in $(seq 1 100); do
            p0_stats=$(command curl -sf --max-time 2 "$P0_BASE/api/stats/frame" 2>/dev/null)
            if echo "$p0_stats" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("session_locked") is False, d; assert d.get("session_lock_owner")=="none", d' 2>/dev/null; then
                p0_vk_unlocked=1
                break
            fi
            sleep 0.05
        done
        if [ "$p0_vk_rc" -eq 0 ] && [ "$p0_vk_unlocked" -eq 1 ] && \
            grep -q '^status=unlocked$' "$P0_SESSION_RECOVERY_KBD_STATE" 2>/dev/null && \
            grep -q '^input_model=action$' "$P0_SESSION_RECOVERY_KBD_STATE" 2>/dev/null; then
            pass "P0 session-lock recovery: virtual keyboard types the token and unlocks"
        else
            fail "P0 session-lock recovery: virtual keyboard input (rc=$p0_vk_rc typed=$p0_vk_typed after_backspace=$p0_vk_after_backspace unlocked=$p0_vk_unlocked, $p0_stats)"
            cat "$P0_SESSION_RECOVERY_KBD_STATE" 2>/dev/null || true
            cat "$P0_SESSION_RECOVERY_KBD_LOG" 2>/dev/null || true
            cat "$P0_VK_IME_LOG" 2>/dev/null || true
        fi
    fi
    kill "$p0_vk_recovery_pid" 2>/dev/null || true
    wait "$p0_vk_recovery_pid" 2>/dev/null || true
    kill "$p0_vk_ime_pid" 2>/dev/null || true
    wait "$p0_vk_ime_pid" 2>/dev/null || true
fi

if [ "$p0_booted" -eq 1 ] && [ -x "$FAKE_OUTPUT_MGMT_BIN" ]; then
    # per-output overlay source policyは出力集合の変化で消さない。未接続の
    # 出力名へ設定した専用overlayも保持される (detach済み出力のsceneは
    # registryが破棄するが、source policyは残す)。
    P0_FUTURE_OUTPUT="misty-headless-future"
    p0_overlay_payload=$(python3 -c 'import json,sys; print(json.dumps({"output":sys.argv[1],"html":"<div id=\"only-z\">Z</div>"}))' "$P0_FUTURE_OUTPUT")
    command curl -sf -X POST -H 'Content-Type: application/json' \
        -d "$p0_overlay_payload" "$P0_BASE/api/overlay-for" >/dev/null 2>&1
    p0_source_list=""
    for _ in $(seq 1 40); do
        p0_state=$(command curl -sf --max-time 2 "$P0_BASE/api/state" 2>/dev/null)
        p0_source_list=$(echo "$p0_state" | python3 -c 'import json,sys; print(",".join(json.load(sys.stdin).get("overlaySources",{}).get("perOutput",[])))' 2>/dev/null)
        case ",$p0_source_list," in *",$P0_FUTURE_OUTPUT,"*) break ;; esac
        sleep 0.1
    done
    if case ",$p0_source_list," in *",$P0_FUTURE_OUTPUT,"*) true ;; *) false ;; esac; then
        pass "P0 overlay source policy: per-output source is registered"
    else
        fail "P0 overlay source policy: per-output source is registered ($p0_source_list)"
    fi

    # headless test controlでoutputを追加・削除し、bound managerへ
    # head add/finishedと新しいmanager.doneが届くこと、古いserialの
    # configurationがcancelledになることを確認する。
    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=hotplug \
        FAKE_OUTPUT_MGMT_HOTPLUG_CONTROL="$P0_OUTPUT_HOTPLUG_CONTROL" \
        "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^scenario=hotplug$' "$P0_OUTPUT_STATE" && \
        grep -q '^outcomes=cancelled,succeeded$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: hotplug head add/remove and stale serial"
    else
        fail "P0 output-management: hotplug head add/remove"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    # output-management外のresizeでも、mode/current_mode/position変更と
    # serial advance、manager.doneがbound managerへ通知されることを確認する。
    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=resize \
        FAKE_OUTPUT_MGMT_RESIZE_CONTROL="$P0_OUTPUT_RESIZE_CONTROL" \
        "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^scenario=resize$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: external resize publishes mode/current_mode/done"
    else
        fail "P0 output-management: external resize publishes mode/current_mode/done"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    # output-managementは全headをちょうど一度ずつ有効/無効化する
    # configuration state machineと、stale serial/property errorを実protocolで検証する。
    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=lifecycle "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^outcomes=succeeded,succeeded,succeeded,cancelled,failed$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: test/apply/failed/cancelled lifecycle"
    else
        fail "P0 output-management lifecycle"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    # D-2: 出力のdisable/enable来回。disableした出力はWaylandから消え、
    # 再enableで復帰する (headlessはsoftware相当で成功する)。
    # disable前の出力の並びを覚えておき、往復後に同じ並びへ戻ることを確認する
    # (`Space::map_output` は末尾へ積むため、並びを戻さない実装がある)。
    p0_output_order_before=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | \
        python3 -c 'import json,sys; print(",".join(str(o.get("name","")) for o in (json.load(sys.stdin) or [])))' 2>/dev/null)
    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=disable FAKE_OUTPUT_MGMT_DISABLE_PHASE=disable \
        "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^phase=disable$' "$P0_OUTPUT_STATE" && \
        grep -q '^disabled_enabled=false$' "$P0_OUTPUT_STATE" && \
        grep -q '^wl_output_removed=true$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: disable removes the output from Wayland"
    else
        fail "P0 output-management: disable removes the output from Wayland"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    # disable中の `/api/outputs` には対象出力が含まれない。
    p0_disabled_output_count=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | \
        python3 -c 'import json,sys; print(len(json.load(sys.stdin) or []))' 2>/dev/null)
    if [ "$p0_disabled_output_count" = "1" ]; then
        pass "P0 output-management: disabled output disappears from /api/outputs"
    else
        fail "P0 output-management: disabled output disappears from /api/outputs ($p0_disabled_output_count)"
    fi

    # 別clientから再enableし、出力がWaylandへ復活することを確認する。
    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=disable FAKE_OUTPUT_MGMT_DISABLE_PHASE=enable \
        "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^phase=enable$' "$P0_OUTPUT_STATE" && \
        grep -q '^reenabled_enabled=true$' "$P0_OUTPUT_STATE" && \
        grep -q '^wl_output_restored=true$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: re-enable restores the output"
    else
        fail "P0 output-management: re-enable restores the output"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    p0_restored_output_count=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | \
        python3 -c 'import json,sys; print(len(json.load(sys.stdin) or []))' 2>/dev/null)
    if [ "$p0_restored_output_count" = "2" ]; then
        pass "P0 output-management: re-enabled output returns to /api/outputs"
    else
        fail "P0 output-management: re-enabled output returns to /api/outputs ($p0_restored_output_count)"
    fi

    # 再enable 後も出力の並びは disable前と同じ (順序の保存)。
    p0_output_order_after=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | \
        python3 -c 'import json,sys; print(",".join(str(o.get("name","")) for o in (json.load(sys.stdin) or [])))' 2>/dev/null)
    if [ -n "$p0_output_order_before" ] && [ "$p0_output_order_before" = "$p0_output_order_after" ]; then
        pass "P0 output-management: re-enable restores the output order"
    else
        fail "P0 output-management: re-enable restores the output order ($p0_output_order_before -> $p0_output_order_after)"
    fi

    # 同一client内でのdisable→enable往復も成功する (round trip)。
    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=disable "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^phase=full$' "$P0_OUTPUT_STATE" && \
        grep -q '^outcomes=succeeded,succeeded$' "$P0_OUTPUT_STATE" && \
        grep -q '^disabled_enabled=false$' "$P0_OUTPUT_STATE" && \
        grep -q '^reenabled_enabled=true$' "$P0_OUTPUT_STATE" && \
        grep -q '^wl_output_removed=true$' "$P0_OUTPUT_STATE" && \
        grep -q '^wl_output_restored=true$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: disable/enable round trip"
    else
        fail "P0 output-management: disable/enable round trip"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    # 外部resize (mode変更) 後は `/api/outputs` のスナップショットも新サイズへ
    # 更新される。headless/DRM backendは layout_step を通らないため、
    # output-managementの通知で明示的に更新する (D-1)。
    p0_resize_snapshot=""
    p0_resize_snapshot_ok=0
    for _ in $(seq 1 40); do
        p0_resize_snapshot=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | python3 -c 'import json,sys; print(",".join("%sx%s" % (o.get("w",0), o.get("h",0)) for o in (json.load(sys.stdin) or [])))' 2>/dev/null)
        case ",$p0_resize_snapshot," in
            *,640x480,*) p0_resize_snapshot_ok=1; break ;;
        esac
        sleep 0.1
    done
    if [ "$p0_resize_snapshot_ok" = 1 ]; then
        pass "P0 output-management: external resize updates the /api/outputs snapshot"
    else
        fail "P0 output-management: external resize updates the /api/outputs snapshot ($p0_resize_snapshot)"
    fi

    # hardware mode setはopt-inなしのheadlessでは `failed` になり、
    # current modeと出力サイズが変わらないことを確認する (D-1)。
    p0_mode_size_before=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | python3 -c 'import json,sys; o=(json.load(sys.stdin) or [{}])[0]; print("%s %s %s" % (o.get("name",""), o.get("w",0), o.get("h",0)))' 2>/dev/null)
    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=mode-change \
        "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^scenario=mode-change$' "$P0_OUTPUT_STATE" && \
        grep -q '^expected=failed$' "$P0_OUTPUT_STATE" && \
        grep -q '^outcomes=failed,failed$' "$P0_OUTPUT_STATE" && \
        grep -q '^current_mode_changed=false$' "$P0_OUTPUT_STATE" && \
        [ "$(grep '^applied_size=' "$P0_OUTPUT_STATE" 2>/dev/null | head -n1 | cut -d= -f2)" = \
          "$(grep '^current_size=' "$P0_OUTPUT_STATE" 2>/dev/null | head -n1 | cut -d= -f2)" ]; then
        p0_mode_size_after=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | python3 -c 'import json,sys; o=(json.load(sys.stdin) or [{}])[0]; print("%s %s %s" % (o.get("name",""), o.get("w",0), o.get("h",0)))' 2>/dev/null)
        if [ -n "$p0_mode_size_before" ] && [ "$p0_mode_size_before" = "$p0_mode_size_after" ]; then
            pass "P0 output-management: mode change fails without hardware modeset opt-in"
        else
            fail "P0 output-management: failed mode change kept the output size ($p0_mode_size_before -> $p0_mode_size_after)"
            cat "$P0_OUTPUT_STATE" 2>/dev/null || true
            cat "$P0_OUTPUT_LOG" 2>/dev/null || true
        fi
    else
        fail "P0 output-management: mode change fails without hardware modeset opt-in"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    # D-3: 出力transformの変更。headlessはsoftware相当なので成功し、
    # headのtransformと出力のlogical size (post-transform) が入れ替わる。
    # 変更後は元のtransformへ戻す (後続テストへ影響させない)。
    p0_transform_size_before=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | python3 -c 'import json,sys; o=(json.load(sys.stdin) or [{}])[0]; print("%s %s %s" % (o.get("name",""), o.get("w",0), o.get("h",0)))' 2>/dev/null)
    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=transform \
        FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded \
        FAKE_OUTPUT_MGMT_TRANSFORM_TARGET=90 \
        FAKE_OUTPUT_MGMT_TRANSFORM_RESTORE=1 \
        "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^scenario=transform$' "$P0_OUTPUT_STATE" && \
        grep -q '^expected=succeeded$' "$P0_OUTPUT_STATE" && \
        grep -q '^outcomes=succeeded,succeeded,succeeded$' "$P0_OUTPUT_STATE" && \
        grep -q '^transform_changed=true$' "$P0_OUTPUT_STATE" && \
        grep -q '^restored=true$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: transform change updates the head transform"
    else
        fail "P0 output-management: transform change updates the head transform"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    # transform変更 (90度) 中は出力のlogical sizeも入れ替わる (post-transform)。
    # 復元後は元のサイズへ戻る。
    p0_transform_size_after=$(command curl -sf --max-time 2 "$P0_BASE/api/outputs" 2>/dev/null | python3 -c 'import json,sys; o=(json.load(sys.stdin) or [{}])[0]; print("%s %s %s" % (o.get("name",""), o.get("w",0), o.get("h",0)))' 2>/dev/null)
    if [ -n "$p0_transform_size_before" ] && [ "$p0_transform_size_before" = "$p0_transform_size_after" ]; then
        pass "P0 output-management: transform restore keeps the output size"
    else
        fail "P0 output-management: transform restore keeps the output size ($p0_transform_size_before -> $p0_transform_size_after)"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    # output-managementのapply (出力集合の変化) を経ても per-output source
    # policyは保持される。detach済みの出力名への設定も捨てない。
    p0_source_list=""
    for _ in $(seq 1 40); do
        p0_state=$(command curl -sf --max-time 2 "$P0_BASE/api/state" 2>/dev/null)
        p0_source_list=$(echo "$p0_state" | python3 -c 'import json,sys; print(",".join(json.load(sys.stdin).get("overlaySources",{}).get("perOutput",[])))' 2>/dev/null)
        case ",$p0_source_list," in *",$P0_FUTURE_OUTPUT,"*) break ;; esac
        sleep 0.1
    done
    if case ",$p0_source_list," in *",$P0_FUTURE_OUTPUT,"*) true ;; *) false ;; esac; then
        pass "P0 overlay source policy: per-output source survives output set change"
    else
        fail "P0 overlay source policy: per-output source survives output set change ($p0_source_list)"
    fi

    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=manager-stop "$FAKE_OUTPUT_MGMT_BIN" \
        >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^scenario=manager-stop$' "$P0_OUTPUT_STATE" && \
        grep -q '^manager_finished=true$' "$P0_OUTPUT_STATE" && \
        grep -q '^manager_invalidated=true$' "$P0_OUTPUT_STATE" && \
        grep -q '^manager_alive=false$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: manager stop invalidates manager without retiring heads"
    else
        fail "P0 output-management: manager stop lifecycle"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=manager-capacity "$FAKE_OUTPUT_MGMT_BIN" \
        >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^scenario=manager-capacity$' "$P0_OUTPUT_STATE" && \
        grep -q '^manager_finished=true$' "$P0_OUTPUT_STATE" && \
        grep -q '^manager_invalidated=true$' "$P0_OUTPUT_STATE" && \
        grep -q '^manager_alive=false$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: manager capacity refusal invalidates manager"
    else
        fail "P0 output-management: manager capacity lifecycle"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=disconnect-rebind "$FAKE_OUTPUT_MGMT_BIN" \
        >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=ok$' "$P0_OUTPUT_STATE" && \
        grep -q '^disconnect_cycles=70$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: disconnected manager records are reclaimed"
    else
        fail "P0 output-management: disconnected manager records are reclaimed"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    rm -f "$P0_OUTPUT_STATE"
    if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
        FAKE_OUTPUT_MGMT_SCENARIO=unsupported-scale "$FAKE_OUTPUT_MGMT_BIN" \
        >"$P0_OUTPUT_LOG" 2>&1 && \
        grep -q '^status=failed$' "$P0_OUTPUT_STATE" && \
        grep -q '^scenario=unsupported-scale$' "$P0_OUTPUT_STATE"; then
        pass "P0 output-management: unsupported positive scale fails configuration"
    else
        fail "P0 output-management: unsupported positive scale fails configuration"
        cat "$P0_OUTPUT_STATE" 2>/dev/null || true
        cat "$P0_OUTPUT_LOG" 2>/dev/null || true
    fi

    for p0_output_scenario in duplicate-head omitted-head already-set already-used invalid-scale \
        negative-scale invalid-custom-size negative-refresh second-apply config-destroy \
        foreign-mode foreign-manager-mode; do
        rm -f "$P0_OUTPUT_STATE"
        if WAYLAND_DISPLAY="$P0_SOCK" FAKE_OUTPUT_MGMT_STATE="$P0_OUTPUT_STATE" \
            FAKE_OUTPUT_MGMT_SCENARIO="$p0_output_scenario" \
            "$FAKE_OUTPUT_MGMT_BIN" >"$P0_OUTPUT_LOG" 2>&1 && \
            grep -q '^status=protocol-error$' "$P0_OUTPUT_STATE" && \
            grep -q "^scenario=$p0_output_scenario$" "$P0_OUTPUT_STATE"; then
            pass "P0 output-management: $p0_output_scenario protocol error"
        else
            fail "P0 output-management: $p0_output_scenario protocol error"
            cat "$P0_OUTPUT_STATE" 2>/dev/null || true
            cat "$P0_OUTPUT_LOG" 2>/dev/null || true
        fi
    done
fi

stop_pid "$P0_PID"
P0_PID=""

echo "== allowlist fail-closed =="
# data-control / session-lock はcanonical path + device/inodeの許可リスト制で、
# 環境変数が未設定なら **どのクライアントにも広告しない** (fail-closed)。
# 許可リスト unset の状態で起動し直して検証する。
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
env -u MISTY_DATA_CONTROL_CLIENTS -u MISTY_SESSION_LOCK_CLIENTS \
    MISTY_CONFIG="$ROOT/examples/grid.js" "$BIN" >>"$LOG" 2>&1 &
MISTY_PID=$!
booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then booted=1; break; fi
    if ! kill -0 "$MISTY_PID" 2>/dev/null; then break; fi
    sleep 0.2
done
if [ "$booted" = "1" ]; then pass "allowlist fail-closed: boot"; else fail "allowlist fail-closed: boot"; fi
if command -v wayland-info >/dev/null 2>&1; then
    fcinfo=$(WAYLAND_DISPLAY="$SOCK" timeout 20 "$WAYLAND_INFO_BIN" 2>/dev/null)
    fc_leak=""
    for g in zwlr_data_control_manager_v1 ext_data_control_manager_v1 ext_session_lock_manager_v1; do
        echo "$fcinfo" | grep -q "$g" && fc_leak="$fc_leak $g"
    done
    if [ -z "$fc_leak" ]; then
        pass "allowlist fail-closed: globals not advertised without allowlist"
    else
        fail "allowlist fail-closed: advertised anyway ($fc_leak)"
    fi
else
    echo "SKIP: wayland-info not installed"
fi
stop_pid "$MISTY_PID"

echo "== SIGTERM stops the compositor =="
# SIGTERMを受けたcompositorは有限時間内に必ず終了する。
#
# winitバックエンドは親Wayland compositorの応答を待ってblockするため、親が
# DPMS offになるとメインループが interrupted flag を確認できない。CIのe2eは
# ここで「kill 後の wait」が永久に返らず、ジョブがタイムアウトしていた。
# compositor側のwatchdog (猶予10秒で強制終了) の回帰。
rm -f "$RUNTIME_DIR/$SOCK" "$RUNTIME_DIR/$SOCK.lock"; rm -rf "$XDG_STATE_HOME"
MISTY_CONFIG="$ROOT/examples/grid.js" "$BIN" >>"$LOG" 2>&1 &
SIG_PID=$!
sig_booted=0
for _ in $(seq 1 60); do
    if curl -sf --max-time 1 "$BASE/api/output" >/dev/null 2>&1; then sig_booted=1; break; fi
    if ! pid_alive "$SIG_PID"; then break; fi
    sleep 0.2
done
if [ "$sig_booted" = "1" ]; then pass "sigterm: boot"; else fail "sigterm: boot"; fi
kill -TERM "$SIG_PID" 2>/dev/null || true
sig_stopped=0
for _ in $(seq 1 200); do
    if ! pid_alive "$SIG_PID"; then sig_stopped=1; break; fi
    sleep 0.1
done
if [ "$sig_stopped" = "1" ]; then
    pass "sigterm: exits within 20s"
else
    fail "sigterm: still running after 20s (watchdog did not fire)"
fi
stop_pid "$SIG_PID"

# 親(weston headless)がno-opレンダラのとき、smithayのEGL初期化はDRI2プローブに
# 一度失敗して benign な BAD_ALLOC をERRORログし、その後Wayland platformで成功する。
# この環境依存のノイズだけを除外し、panic と BAD_SURFACE、および想定外の
# BAD_ALLOC は失敗として扱う。
if grep -aE 'panicked|BAD_SURFACE' "$LOG" >/dev/null 2>&1; then
    fail "log hygiene (panic/fatal EGL errors found)"
    grep -aE 'panicked|BAD_SURFACE' "$LOG" | head -n 5
elif grep -a 'BAD_ALLOC' "$LOG" | grep -avE 'eglInitialize|failed to get driver name|failed to setup EGLDevice' | grep -aq 'BAD_ALLOC'; then
    fail "log hygiene (unexpected BAD_ALLOC)"
    grep -a 'BAD_ALLOC' "$LOG" | grep -avE 'eglInitialize|failed to get driver name|failed to setup EGLDevice' | head -n 5
else
    pass "log hygiene (no panic/fatal EGL errors)"
fi

echo "== result: $PASS passed, $FAIL failed =="
exit "$([ "$FAIL" -eq 0 ] && echo 0 || echo 1)"
