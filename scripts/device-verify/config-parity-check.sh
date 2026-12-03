#!/usr/bin/env bash
# nexus-device-config-parity-check — 実機で JS/HTTP API の入力契約 (parity) を客観検証する
#
#   bash scripts/device-verify/config-parity-check.sh
#
# 前提:
#   - compositor が scripts/device-verify/config.js で DRM 起動済み
#   - bridge token が有効 (NEXUS_TOKEN / NEXUS_BASE で上書きできる)
#   - `python3` が使える (JSON の判定用)
#   - `/api/eval` が有効 (NEXUS_ALLOW_EVAL=1 で起動した compositor)
#
# 判定する項目 (物理ポインタ・目視不要):
#   1. HTTP `POST /api/configure` が `layout.preset` を受け付ける
#      (実装済みだが HTTP では 400 になっていた drift の回帰)
#   2. 同じキーが JS 経路 (`Nexus.configure`) でも同じように効く
#   3. HTTP `POST /api/keybinds` が発火条件 (`when`) を受け付ける
#      (JS 側でしか通らなかった drift の回帰)
#   4. HTTP は未知キーを 400 で拒否する (タイポ検出)
#   5. JS 経路は前方互換のため未知キーを無視する (状態は変わらない)
#   6. JS 経路の未知キーは警告ログに出る
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
LOG="${NEXUS_COMPOSITOR_LOG:-/tmp/nexus-device-compositor.log}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}

# code <path> <json> → HTTP ステータスコード
code() {
    curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST \
        -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
        --data-binary "$2" "$BASE$1" 2>/dev/null
}

post() {  # post <path> <json>
    curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
        --data-binary "$2" "$BASE$1" >/dev/null 2>&1
}

# JS を評価する (JSONのcodeは python で組み立てる)。
eval_js() {  # eval_js <js expression>
    python3 -c 'import json,sys; print(json.dumps({"code": sys.argv[1]}))' "$1" \
        | curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
              --data-binary @- "$BASE/api/eval" >/dev/null 2>&1
}

layout_preset() {
    curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/config" 2>/dev/null \
        | python3 -c 'import json,sys; print(json.load(sys.stdin).get("layout",{}).get("preset",""))' 2>/dev/null
}

wait_preset() {  # wait_preset <value>
    for _ in $(seq 1 40); do
        [ "$(layout_preset)" = "$1" ] && return 0
        sleep 0.1
    done
    return 1
}

echo "=== config parity (JS / HTTP) ==="

echo "--- 1) HTTP accepts layout.preset ---"
C=$(code /api/configure '{"layout":{"preset":"columns","gap":12}}')
if [ "$C" = "200" ]; then
    ok "POST /api/configure accepts layout.preset (200)"
else
    ng "POST /api/configure accepts layout.preset (got $C)"
fi
if wait_preset "columns"; then
    ok "layout.preset is applied (columns)"
else
    ng "layout.preset is applied (got '$(layout_preset)')"
fi

echo "--- 2) the JS path applies the same key ---"
eval_js 'Nexus.configure({layout:{preset:"rows"}})'
if wait_preset "rows"; then
    ok "Nexus.configure applies layout.preset too (rows)"
else
    ng "Nexus.configure applies layout.preset too (got '$(layout_preset)')"
fi

echo "--- 3) HTTP accepts keybind conditions (when) ---"
C=$(code /api/keybinds '[{"code":24,"action":"close","when":{"appId":"foot"}}]')
if [ "$C" = "200" ]; then
    ok "POST /api/keybinds accepts when (200)"
else
    ng "POST /api/keybinds accepts when (got $C)"
fi

echo "--- 4) HTTP rejects an unknown key ---"
C=$(code /api/configure '{"layout":{"presett":"columns"}}')
if [ "$C" = "400" ]; then
    ok "POST /api/configure rejects an unknown key (400)"
else
    ng "POST /api/configure rejects an unknown key (got $C)"
fi

echo "--- 5) the JS path ignores an unknown key (forward compatible) ---"
eval_js 'Nexus.configure({layout:{presett:"columns"}})'
sleep 0.5
if [ "$(layout_preset)" = "rows" ]; then
    ok "Nexus.configure ignores an unknown key (state unchanged)"
else
    ng "Nexus.configure ignores an unknown key (got '$(layout_preset)')"
fi

echo "--- 6) the JS path warns about an unknown key ---"
if [ -f "$LOG" ] && grep -aq 'configure\.layout\.presett: unknown key' "$LOG"; then
    ok "the compositor logs the unknown key on the JS path"
else
    ng "the compositor logs the unknown key on the JS path (log=$LOG)"
fi

# 恒久的な状態変更を残さない (内蔵レイアウトの既定へ戻す)。
post /api/configure '{"layout":{"gap":8,"margin":0,"preset":"grid"}}'

if [ "$FAILED" = 0 ]; then
    echo "ALL PASS"
else
    echo "SOME FAILED"
fi
exit "$FAILED"
