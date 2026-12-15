#!/usr/bin/env bash
# nexus-device-e9-external-check — 実機で E-9 (外部 managed client) を全自動確認する
#
#   cd ~/Compositor && nix develop --command bash scripts/device-verify/e9-external-check.sh
#
# 目視不要。foot を「外部 managed client」として起動し、
# 出力固定・自動再起動・観測APIを自動判定する。
#
# 前提:
#   - compositor が DRM backend で起動済み (起動していなければ自動起動)
#   - bridge token が有効
#
# 確認する項目:
#   1. NEXUS_EXTERNAL_CLIENT_CMD 未設定時は externalClient.enabled=false
#   2. CMD 設定付きで compositor を再起動 → foot が自動起動する
#   3. externalClient.windowId が設定される (窓同定)
#   4. NEXUS_EXTERNAL_CLIENT_OUTPUT で窓が出力へ固定される
#   5. 窓を閉じる → 自動再起動で窓が復活する
#   6. プロセス確認
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
EDP="${NEXUS_EDP_OUTPUT:-nexus-drm-EmbeddedDisplayPort-1}"
HDMI="${NEXUS_HDMI_OUTPUT:-nexus-drm-HDMIA-1}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
START_SCRIPT="${NEXUS_START_SCRIPT:-/tmp/start-nexus-d4.sh}"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}"

PASS=0
FAIL=0
ok()  { PASS=$((PASS + 1)); echo "PASS: $1"; }
ng()  { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }
skip(){ echo "SKIP: $1"; }

# compositor を環境変数付きで (再) 起動する
restart_compositor() {  # $1 = env string (KEY=VALUE のリスト、空可)
    pkill -f "target/release/nexus-compositor" 2>/dev/null || true
    pkill -f "Xwayland :1" 2>/dev/null || true
    sleep 2
    rm -f /run/user/1000/wayland-nexus-0
    local envs="$1"
    if [ -f "$START_SCRIPT" ]; then
        # shellcheck disable=SC2086
        env $envs nohup bash "$START_SCRIPT" > /tmp/nexus-device-compositor.log 2>&1 &
    else
        echo "ERROR: $START_SCRIPT が見つかりません"
        return 1
    fi
    for i in $(seq 1 30); do
        if curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/xwayland" >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    return 1
}

ext_state() {  # $1 = 取得フィールド (省略時は JSON 全体)
    local field="${1:-}"
    # 起動直後は /api/state スナップショットがまだ空のことがあるため、
    # externalClient キーが現れるまでリトライする (最大 5 秒)。
    local out="" i
    for i in $(seq 1 10); do
        out=$(curl -sf --max-time 2 -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" 2>/dev/null \
          | python3 -c "
import json,sys
d = json.load(sys.stdin)
ext = d.get('externalClient')
if ext is None:
    sys.exit(1)
f = '''$field'''
if f:
    v = ext.get(f)
    print('null' if v is None else json.dumps(v))
else:
    print(json.dumps(ext))
" 2>/dev/null) && [ -n "$out" ] && break
        sleep 0.5
    done
    if [ -z "$out" ]; then
        echo "?"
    else
        echo "$out"
    fi
}

count_foot_windows() {
    curl -sf --max-time 2 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null \
      | python3 -c '
import json,sys
try:
    wins = json.load(sys.stdin) or []
except Exception:
    wins = []
print(sum(1 for w in wins if (w.get("appId") or "").lower().find("foot") >= 0))
' 2>/dev/null || echo 0
}

echo "============================================================"
echo "E-9 外部 managed client — 実機確認 (全自動)"
echo "============================================================"

# ------------------------------------------------------------
# 1) 未設定時は機能無効
# ------------------------------------------------------------
echo ""
echo "--- 1) NEXUS_EXTERNAL_CLIENT_CMD 未設定時は機能無効 ---"
if ! restart_compositor ""; then
    ng "コンポジタの起動に失敗しました"
    echo "結果: PASS=$PASS FAIL=$FAIL"
    exit 1
fi
sleep 2
ENABLED=$(ext_state "enabled")
echo "  externalClient.enabled = $ENABLED (期待値: False)"
if [ "$(echo "$ENABLED" | tr -d '"' | tr 'A-Z' 'a-z')" = "false" ]; then
    ok "未設定時は externalClient.enabled=false"
else
    ng "未設定時は externalClient.enabled=false (実際: $ENABLED)"
fi

# ------------------------------------------------------------
# 2) CMD 設定で自動起動 + 出力固定
# ------------------------------------------------------------
echo ""
echo "--- 2) CMD 設定で foot を自動起動し eDP へ固定 ---"
if ! restart_compositor "NEXUS_EXTERNAL_CLIENT_CMD=foot NEXUS_EXTERNAL_CLIENT_OUTPUT=$EDP NEXUS_EXTERNAL_CLIENT_MATCH=foot"; then
    ng "コンポジタの再起動に失敗しました"
    echo "結果: PASS=$PASS FAIL=$FAIL"
    exit 1
fi
ENABLED=$(ext_state "enabled")
echo "  externalClient.enabled = $ENABLED (期待値: True)"
if [ "$(echo "$ENABLED" | tr -d '"' | tr 'A-Z' 'a-z')" = "true" ]; then
    ok "CMD 設定で externalClient.enabled=true"
else
    ng "CMD 設定で externalClient.enabled=true (実際: $ENABLED)"
fi

# foot の自動起動を待つ (最大 15 秒)
FOOT_WINDOWS=0
for i in $(seq 1 15); do
    FOOT_WINDOWS=$(count_foot_windows)
    [ "$FOOT_WINDOWS" -ge 1 ] 2>/dev/null && break
    sleep 1
done
echo "  foot 窓数: $FOOT_WINDOWS (期待値: >=1)"
if [ "$FOOT_WINDOWS" -ge 1 ] 2>/dev/null; then
    ok "外部 managed client (foot) が自動起動された"
else
    ng "外部 managed client (foot) が自動起動されない"
fi

# 窓同定と出力固定を確認
sleep 2
WINDOW_ID=$(ext_state "windowId")
OUTPUT_SET=$(ext_state "output")
echo "  externalClient.windowId = $WINDOW_ID / output = $OUTPUT_SET"
if [ -n "$WINDOW_ID" ] && [ "$WINDOW_ID" != "None" ] && [ "$WINDOW_ID" != "?" ]; then
    ok "窓が同定された (windowId=$WINDOW_ID)"
else
    ng "窓が同定されていない (windowId=$WINDOW_ID)"
fi
if [ "$(echo "$OUTPUT_SET" | tr -d '"')" = "$EDP" ]; then
    ok "出力固定が設定されている (output=$OUTPUT_SET)"
else
    ng "出力固定が設定されていない (output=$OUTPUT_SET, 期待 $EDP)"
fi

# 窓の実際の出力を確認
WIN_OUTPUT=$(curl -sf --max-time 2 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null \
  | python3 -c '
import json,sys
try:
    wins = json.load(sys.stdin) or []
except Exception:
    wins = []
for w in wins:
    if (w.get("appId") or "").lower().find("foot") >= 0:
        print(w.get("output") or "?")
        break
' 2>/dev/null || echo "?")
echo "  窓の実際の出力: $WIN_OUTPUT (期待値: $EDP)"
if [ "$WIN_OUTPUT" = "$EDP" ]; then
    ok "窓が指定出力 ($EDP) に配置された"
else
    ng "窓が指定出力に配置されていない (実際: $WIN_OUTPUT)"
fi

# ------------------------------------------------------------
# 3) 窓を閉じる → 自動再起動
# ------------------------------------------------------------
echo ""
echo "--- 3) 窓を閉じる → 自動再起動で復活 ---"
BEFORE_ID=$(ext_state "windowId")
echo "  閉じる前の windowId: $BEFORE_ID"
# 窓を閉じる (全 foot)
curl -sf --max-time 2 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null \
  | python3 -c '
import json,sys
try:
    wins = json.load(sys.stdin) or []
except Exception:
    wins = []
for w in wins:
    if (w.get("appId") or "").lower().find("foot") >= 0:
        print(w.get("id", 0))
' 2>/dev/null | while read -r wid; do
    [ -n "$wid" ] && curl -sf -X POST -H "X-Nexus-Token: $TOKEN" \
        -H "Content-Type: application/json" \
        -d "{\"id\":$wid}" "$BASE/api/close" >/dev/null 2>&1
done
echo "  窓を閉じました。自動再起動を待ちます (最大 15 秒)..."
FOOT_AFTER=0
for i in $(seq 1 15); do
    sleep 1
    FOOT_AFTER=$(count_foot_windows)
    [ "$FOOT_AFTER" -ge 1 ] 2>/dev/null && break
done
echo "  再起動後の foot 窓数: $FOOT_AFTER (期待値: >=1)"
if [ "$FOOT_AFTER" -ge 1 ] 2>/dev/null; then
    ok "窓クローズ後に自動再起動で復活した"
else
    ng "窓クローズ後に自動再起動しない"
fi

# ------------------------------------------------------------
# 4) プロセス確認
# ------------------------------------------------------------
echo ""
echo "--- 4) managed client プロセス確認 (自動) ---"
PID=$(ext_state "process" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("pid") or "")' 2>/dev/null || echo "")
if [ -n "$PID" ] && [ "$PID" != "null" ] && kill -0 "$PID" 2>/dev/null; then
    ok "managed client プロセスが生存しています (pid=$PID)"
else
    ng "managed client プロセスが確認できません (pid=$PID)"
fi

# ------------------------------------------------------------
# 後始末: 未設定状態へ戻す
# ------------------------------------------------------------
echo ""
echo "--- 後始末: 外部 client を無効化して元の状態へ戻す ---"
if ! restart_compositor ""; then
    echo "WARNING: 復元時の再起動に失敗しました"
fi
sleep 2

echo ""
echo "============================================================"
echo "結果: PASS=$PASS FAIL=$FAIL"
echo "============================================================"
if [ "$FAIL" -gt 0 ]; then
    echo "FAIL があります。手順名とともに報告してください。"
    exit 1
fi
echo "ALL PASS"
