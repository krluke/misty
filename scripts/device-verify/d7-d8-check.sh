#!/usr/bin/env bash
# nexus-device-d7-d8-check — 実機で D-7 (出力別窓装飾ポリシー) と D-8 (idle inhibit) を確認する
#
#   cd ~/Compositor && nix develop --command bash scripts/device-verify/d7-d8-check.sh
#
# 前提:
#   - compositor が DRM backend で起動済み (起動していなければ自動起動)
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - `fake-idle-inhibit` example がビルド済み (自動ビルドを試みる)
#
# 確認する項目:
#   D-7: 出力別窓装飾ポリシー (margin/titlebar)
#     1. eDP に margin=32, titlebar=true を設定 → eDP の窓に余白とタイトルバー
#     2. HDMI は不変 (margin=0, titlebar=false)
#     3. 復元後は元に戻る
#   D-8: idle inhibit (suspend/DPMS 抑制)
#     4. /api/state の idleInhibited=false (要求前)
#     5. fake-idle-inhibit 起動 → idleInhibited=true
#     6. systemd-inhibit プロセスが起動する
#     7. クライアント終了 → idleInhibited=false に戻る
#
# 操作中に「Enter を押す」と表示されたら、キーボードの Enter キーを押してください。
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
EDP="${NEXUS_EDP_OUTPUT:-nexus-drm-EmbeddedDisplayPort-1}"
HDMI="${NEXUS_HDMI_OUTPUT:-nexus-drm-HDMIA-1}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}"

ok()  { echo "PASS: $1"; }
ng()  { echo "FAIL: $1"; }
skip(){ echo "SKIP: $1"; }

ev() {
    python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' "$1" \
      | curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
            --data-binary @- "$BASE/api/eval" 2>/dev/null
}

# ------------------------------------------------------------
# コンポジタ起動確認・自動起動
# ------------------------------------------------------------
echo "============================================================"
echo "D-7 / D-8 実機確認 — コンポジタ起動確認"
echo "============================================================"
ensure_compositor_running() {
    if curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/xwayland" >/dev/null 2>&1; then
        echo "OK: コンポジタが起動しています"
        return 0
    fi
    echo "コンポジタが起動していません。自動起動します..."
    pkill -f "target/release/nexus-compositor" 2>/dev/null || true
    pkill -f "Xwayland :1" 2>/dev/null || true
    sleep 2
    rm -f /run/user/1000/wayland-nexus-0
    if [ -f /tmp/start-nexus-d4.sh ]; then
        nohup /tmp/start-nexus-d4.sh > /tmp/nexus-device-compositor.log 2>&1 &
    else
        echo "ERROR: /tmp/start-nexus-d4.sh が見つかりません"
        return 1
    fi
    for i in $(seq 1 30); do
        if curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/xwayland" >/dev/null 2>&1; then
            echo "OK: コンポジタが起動しました"
            return 0
        fi
        sleep 1
    done
    echo "ERROR: コンポジタの起動に失敗しました"
    return 1
}
if ! ensure_compositor_running; then
    exit 1
fi

# ------------------------------------------------------------
# D-7: 出力別窓装飾ポリシー
# ------------------------------------------------------------
echo ""
echo "============================================================"
echo "D-7: 出力別窓装飾ポリシー (margin/titlebar)"
echo "============================================================"
echo ""
echo "【手順 D-7-1】現状確認 (グローバル: margin=0, titlebar=false)"
echo "  ターミナルウィンドウ (foot) を開いてください。"
echo "  - キーボードで Ctrl+Alt+T を押す (ターミナル 'foot' が開く)。"
echo "    開かなければアプリメニューから foot / ターミナル を開く。"
echo "  - eDP と HDMI の両画面を見て、窓に余白・タイトルバーが無いことを確認。"
echo ""
read -rp "  ターミナルを開いたら Enter を押す..."

echo ""
echo "【手順 D-7-2】eDP に margin=32, titlebar=true を設定"
echo "  スクリプトが自動で設定します。"
ev "(async()=>await Nexus.configure({window:{per_output:{\"$EDP\":{margin:32,titlebar:true}}}}))()" >/dev/null 2>&1
sleep 2
echo "  1. eDP 画面を見る → 窓に余白 (32px) とタイトルバーが現れたか？"
echo "  2. HDMI 画面を見る → 窓に変化がないか (余白 0, タイトルバー無し)？"
echo "  3. eDP だけ変化していれば OK。"
echo ""
read -rp "  eDP と HDMI の窓を確認したら Enter を押す..."

echo ""
echo "【手順 D-7-3】HDMI に margin=16, titlebar=true を設定"
echo "  スクリプトが自動で設定します。"
ev "(async()=>await Nexus.configure({window:{per_output:{\"$HDMI\":{margin:16,titlebar:true}}}}))()" >/dev/null 2>&1
sleep 2
echo "  1. HDMI 画面を見る → 窓に余白 (16px) とタイトルバーが現れたか？"
echo "     (HDMI が接続されていない場合は SKIP してください)"
echo ""
read -rp "  HDMI の窓を確認したら Enter を押す..."

echo ""
echo "【手順 D-7-4】復元 (per_output を削除)"
echo "  スクリプトが自動で復元します。"
ev '(async()=>await Nexus.configure({window:{per_output:null}}))()' >/dev/null 2>&1
sleep 2
echo "  1. eDP と HDMI の窓が元の状態 (余白 0, タイトルバー無し) に戻ったか？"
echo "     戻っていれば OK。"
echo ""
read -rp "  復元を確認したら Enter を押す..."

# ------------------------------------------------------------
# D-8: idle inhibit (suspend/DPMS 抑制)
# ------------------------------------------------------------
echo ""
echo "============================================================"
echo "D-8: idle inhibit (suspend/DPMS 抑制)"
echo "============================================================"
echo ""

echo "【手順 D-8-1】fake-idle-inhibit example のビルド確認"
IDLE_INHIBIT_BIN="$ROOT/target/release/examples/fake-idle-inhibit"
if [ ! -x "$IDLE_INHIBIT_BIN" ]; then
    IDLE_INHIBIT_BIN="$ROOT/target/debug/examples/fake-idle-inhibit"
fi
if [ ! -x "$IDLE_INHIBIT_BIN" ]; then
    echo "  ビルドされていません。自動ビルドします (数分かかることがあります)..."
    (cd "$ROOT" && nix develop --command cargo build --release --locked --example fake-idle-inhibit 2>&1 | tail -2)
    IDLE_INHIBIT_BIN="$ROOT/target/release/examples/fake-idle-inhibit"
fi
if [ ! -x "$IDLE_INHIBIT_BIN" ]; then
    echo "ERROR: fake-idle-inhibit のビルドに失敗しました"
    exit 1
fi
ok "fake-idle-inhibit example がビルドされています"

echo ""
echo "【手順 D-8-2】idle inhibit 要求前の状態確認 (自動)"
IDLE_BEFORE=$(curl -sf --max-time 2 -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" 2>/dev/null \
    | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("idleInhibited"))' 2>/dev/null || echo "?")
echo "  idleInhibited = $IDLE_BEFORE (期待値: False)"
if [ "$IDLE_BEFORE" = "False" ]; then
    ok "idle inhibit 要求前は idleInhibited=false"
else
    ng "idle inhibit 要求前は idleInhibited=false (実際: $IDLE_BEFORE)"
fi

echo ""
echo "【手順 D-8-3】fake-idle-inhibit を起動 (30 秒間保持)"
echo "  スクリプトが自動で起動します。"
FAKE_IDLE_INHIBIT_HOLD_SECS=30 WAYLAND_DISPLAY="$WAYLAND_DISPLAY" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
    "$IDLE_INHIBIT_BIN" > /tmp/fake-idle-inhibit.log 2>&1 &
FAKE_PID=$!
sleep 2

echo ""
echo "【手順 D-8-4】idle inhibit 要求中の状態確認 (自動)"
IDLE_DURING=$(curl -sf --max-time 2 -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" 2>/dev/null \
    | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("idleInhibited"))' 2>/dev/null || echo "?")
echo "  idleInhibited = $IDLE_DURING (期待値: True)"
if [ "$IDLE_DURING" = "True" ]; then
    ok "idle inhibit 要求中は idleInhibited=true"
else
    ng "idle inhibit 要求中は idleInhibited=true (実際: $IDLE_DURING)"
fi

echo ""
echo "【手順 D-8-5】systemd-inhibit プロセス確認 (自動)"
if pgrep -f "systemd-inhibit.*idle:sleep" >/dev/null 2>&1; then
    ok "systemd-inhibit (idle:sleep) プロセスが起動しています"
    pgrep -fa "systemd-inhibit.*idle:sleep" | head -2
else
    ng "systemd-inhibit (idle:sleep) プロセスが見つかりません"
fi

echo ""
echo "【手順 D-8-6】fake-idle-inhibit 終了を待つ (自動、最大 30 秒)"
WAITED=0
while kill -0 "$FAKE_PID" 2>/dev/null && [ "$WAITED" -lt 35 ]; do
    sleep 1
    WAITED=$((WAITED + 1))
done
if kill -0 "$FAKE_PID" 2>/dev/null; then
    kill "$FAKE_PID" 2>/dev/null || true
    sleep 1
fi
echo "  fake-idle-inhibit が終了しました (待ち ${WAITED} 秒)"
tail -3 /tmp/fake-idle-inhibit.log 2>/dev/null || true

echo ""
echo "【手順 D-8-7】idle inhibit 解除後の状態確認 (自動)"
sleep 1
IDLE_AFTER=$(curl -sf --max-time 2 -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" 2>/dev/null \
    | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("idleInhibited"))' 2>/dev/null || echo "?")
echo "  idleInhibited = $IDLE_AFTER (期待値: False)"
if [ "$IDLE_AFTER" = "False" ]; then
    ok "idle inhibit 解除後は idleInhibited=false"
else
    ng "idle inhibit 解除後は idleInhibited=false (実際: $IDLE_AFTER)"
fi

echo ""
echo "【手順 D-8-8】systemd-inhibit プロセスが終了していること (自動)"
if ! pgrep -f "systemd-inhibit.*idle:sleep" >/dev/null 2>&1; then
    ok "systemd-inhibit プロセスが終了しています"
else
    ng "systemd-inhibit プロセスが残っています"
fi

echo ""
echo "============================================================"
echo "D-7 / D-8 実機確認 完了"
echo "============================================================"
echo ""
echo "目視確認が必要だった手順:"
echo "  - D-7-2: eDP の窓に余白 (32px) とタイトルバーが現れたか"
echo "  - D-7-3: HDMI の窓に余白 (16px) とタイトルバーが現れたか"
echo "  - D-7-4: 復元後、窓が元の状態に戻ったか"
echo ""
echo "自動確認だった手順:"
echo "  - D-8-2〜D-8-8: idleInhibited の遷移 / systemd-inhibit プロセス"
echo ""
echo "結果を教えてください。NG があれば手順番号と現象を添えて報告してください。"
