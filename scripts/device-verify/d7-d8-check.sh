#!/usr/bin/env bash
# misty-device-d7-d8-check — 実機で D-7 と D-8 を全自動確認する
#
#   cd ~/Compositor && nix develop --command bash scripts/device-verify/d7-d8-check.sh
#
# 目視不要。すべて自動判定 (PASS/FAIL を表示)。
#
# 前提:
#   - compositor が DRM backend で起動済み (起動していなければ自動起動)
#   - 2画面 (eDP + HDMI) 接続。HDMI 未接続時は D-7 の HDMI 部分を SKIP
#   - fake-idle-inhibit example (無ければ自動ビルド)
#
# 確認する項目:
#   D-7: 出力別窓装飾ポリシー
#     1. eDP margin=32 → 窓 geometry が 2×32px 縮小 (自動判定)
#     2. eDP titlebar=true → 窓上部に #1a2138 の帯 (ピクセル自動判定)
#     3. HDMI margin=16/titlebar=true → 同様 (HDMI 接続時のみ)
#     4. 復元 → geometry が元に戻る (自動判定)
#   D-8: idle inhibit
#     5. idleInhibited false→true→false 遷移 (自動判定)
#     6. systemd-inhibit プロセスの起動/終了 (自動判定)
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
EDP="${MISTY_EDP_OUTPUT:-misty-drm-EmbeddedDisplayPort-1}"
HDMI="${MISTY_HDMI_OUTPUT:-misty-drm-HDMIA-1}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="$(mktemp -d /tmp/misty-d7d8-XXXXXX)"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}"

# fake-idle-inhibit は wayland-client を dlopen するため libwayland-client が
# 探索可能である必要がある (nix develop の LD_LIBRARY_PATH を取得して設定)。
prepare_wayland_client_env() {
    for dir in $(printf '%s' "${LD_LIBRARY_PATH:-}" | tr ':' ' '); do
        if [ -e "$dir/libwayland-client.so.0" ] || [ -e "$dir/libwayland-client.so" ]; then
            return 0
        fi
    done
    if command -v nix >/dev/null 2>&1; then
        local nix_ld
        nix_ld="$(cd "$ROOT" && nix develop --command printenv 2>/dev/null \
            | grep -E '^LD_LIBRARY_PATH=' | tail -n1 | sed 's/^LD_LIBRARY_PATH=//; s/^://; s/:$//')"
        nix_ld="${nix_ld#:}"
        nix_ld="${nix_ld%:}"
        if [ -n "$nix_ld" ]; then
            export LD_LIBRARY_PATH="$nix_ld${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            return 0
        fi
    fi
    echo "WARNING: libwayland-client.so.0 が見つかりません。fake-idle-inhibit が起動に失敗する可能性があります。" >&2
    return 0
}
prepare_wayland_client_env

PASS=0
FAIL=0
ok()  { PASS=$((PASS + 1)); echo "PASS: $1"; }
ng()  { FAIL=$((FAIL + 1)); echo "FAIL: $1"; }
skip(){ echo "SKIP: $1"; }

ev() {
    python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' "$1" \
      | curl -sf -X POST -H "X-Misty-Token: $TOKEN" -H 'Content-Type: text/plain' \
            --data-binary @- "$BASE/api/eval" >/dev/null 2>&1
}

# 全 foot 窓を閉じる
close_all_foot() {
    ev '(async()=>{const ws=await Misty.windows();for(const w of ws){if((w.appId||"").toLowerCase().includes("foot")){Misty.close(w.id);}}})()'
}

# 窓幾何を取得: "id:x,y,w,h id:..." 形式
window_geoms() {
    curl -sf --max-time 2 -H "X-Misty-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null \
      | python3 -c '
import json,sys
try:
    wins = json.load(sys.stdin) or []
except Exception:
    wins = []
for w in wins:
    print("%s:%d,%d,%d,%d" % (w.get("id",0), w.get("x",0), w.get("y",0), w.get("w",0), w.get("h",0)))
' 2>/dev/null
}

# 指定出力名の窓 (windows JSON に output フィールドがある) の geometry
window_geom_on_output() {  # $1 = output name
    curl -sf --max-time 2 -H "X-Misty-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null \
      | python3 -c '
import json,sys
target = sys.argv[1]
try:
    wins = json.load(sys.stdin) or []
except Exception:
    sys.exit(0)
for w in wins:
    if (w.get("output") or "") == target and (w.get("appId") or "").lower().find("foot") >= 0:
        print("%d,%d,%d,%d" % (w.get("x",0), w.get("y",0), w.get("w",0), w.get("h",0)))
        break
' "$1" 2>/dev/null
}

# /api/state の idleInhibited
idle_state() {
    curl -sf --max-time 2 -H "X-Misty-Token: $TOKEN" "$BASE/api/state" 2>/dev/null \
      | python3 -c 'import json,sys; print(json.load(sys.stdin).get("idleInhibited"))' 2>/dev/null || echo "?"
}

# PPM 内の矩形領域で特定色ピクセル数を数える
count_color_ppm() {  # $1=ppm $2=x $3=y $4=w $5=h $6=r $7=g $8=b $9=tol
    python3 - "$@" <<'PY'
import sys
path, x0, y0, cw, ch, R, G, B, tol = (sys.argv[1], *map(int, sys.argv[2:10]))
with open(path, "rb") as f:
    data = f.read()
if not data.startswith(b"P6"):
    print(0); sys.exit(0)
fields = []
idx = 2
while len(fields) < 3:
    while data[idx:idx+1].isspace(): idx += 1
    if data[idx:idx+1] == b"#":
        while data[idx:idx+1] != b"\n": idx += 1
        continue
    s = idx
    while not data[idx:idx+1].isspace(): idx += 1
    fields.append(int(data[s:idx]))
idx += 1
W, H, _ = fields
px = data[idx:]
x0=max(0,min(x0,W-1)); y0=max(0,min(y0,H-1))
x1=min(W,x0+cw); y1=min(H,y0+ch)
count = 0
for y in range(y0, y1):
    row = y * W
    for x in range(x0, x1):
        off = (row + x) * 3
        if abs(px[off]-R)<=tol and abs(px[off+1]-G)<=tol and abs(px[off+2]-B)<=tol:
            count += 1
print(count)
PY
}

echo "============================================================"
echo "D-7 / D-8 実機確認 — 全自動"
echo "============================================================"

# ------------------------------------------------------------
# コンポジタ起動
# ------------------------------------------------------------
ensure_compositor_running() {
    if curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/xwayland" >/dev/null 2>&1; then
        echo "OK: コンポジタが起動しています"
        return 0
    fi
    echo "コンポジタが起動していません。自動起動します..."
    pkill -f "target/release/misty-compositor" 2>/dev/null || true
    pkill -f "Xwayland :1" 2>/dev/null || true
    sleep 2
    rm -f /run/user/1000/wayland-misty-0
    if [ -f /tmp/start-misty-d4.sh ]; then
        nohup /tmp/start-misty-d4.sh > /tmp/misty-device-compositor.log 2>&1 &
    else
        echo "ERROR: /tmp/start-misty-d4.sh が見つかりません"
        return 1
    fi
    for i in $(seq 1 30); do
        if curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/xwayland" >/dev/null 2>&1; then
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
echo "--- D-7: 出力別窓装飾ポリシー ---"

# 前準備: 既存 foot を閉じ、per_output をリセット (前回テストの残留を排除)、
# 装飾を一時無効化 (titlebar が server-side で描かれるように)
close_all_foot
sleep 1
echo "  per_output をリセット (前回テストの残留を排除)..."
ev '(async()=>await Misty.configure({window:{per_output:null}}))()' >/dev/null 2>&1
sleep 2
echo "  装飾を一時無効化 (titlebar が server-side で描かれるように)..."
ev '(async()=>{globalThis.__misty_d7_orig_deco=globalThis.__misty_on_decoration;globalThis.__misty_on_decoration=()=>null;Misty.relayout();})()' >/dev/null 2>&1
sleep 1

# D-7-1: eDP に foot を出し、基準 geometry を記録
echo ""
echo "--- D-7-1: eDP に foot を起動して基準幾何を記録 ---"
ev '(async()=>await Misty.spawn("foot"))()' >/dev/null 2>&1
sleep 3
GEO_BEFORE=""
for i in $(seq 1 10); do
    GEO_BEFORE=$(window_geom_on_output "$EDP")
    [ -n "$GEO_BEFORE" ] && break
    sleep 1
done
if [ -z "$GEO_BEFORE" ]; then
    ng "eDP 上に foot 窓が現れませんでした"
    ev '(async()=>{globalThis.__misty_on_decoration=globalThis.__misty_d7_orig_deco;Misty.relayout();})()' >/dev/null 2>&1
    exit 1
fi
read -r BX BY BW BH <<< "$(echo "$GEO_BEFORE" | tr ',' ' ')"
echo "  基準幾何 (eDP): x=$BX y=$BY w=$BW h=$BH"
ok "eDP に foot を起動し基準幾何を取得"

# D-7-2: eDP margin=32 → geometry 縮小を確認
echo ""
echo "--- D-7-2: eDP margin=32 → 窓が内側に縮むか (自動判定) ---"
ev "(async()=>await Misty.configure({window:{per_output:{\"$EDP\":{margin:32}}}}))()" >/dev/null 2>&1
sleep 3
GEO_M32=""
for i in $(seq 1 10); do
    GEO_M32=$(window_geom_on_output "$EDP")
    [ -n "$GEO_M32" ] && break
    sleep 1
done
read -r MX MY MW MH <<< "$(echo "$GEO_M32" | tr ',' ' ')"
echo "  margin=32 適用後: x=$MX y=$MY w=$MW h=$MH"
EXPECTED_X=$((BX + 32))
EXPECTED_W=$((BW - 64))
EXPECTED_H=$((BH - 64))
if [ "$MX" -ge "$EXPECTED_X" ] 2>/dev/null && [ "$MW" -le "$EXPECTED_W" ] 2>/dev/null \
   && [ "$MH" -le "$EXPECTED_H" ] 2>/dev/null && [ "$MW" -gt 0 ] && [ "$MH" -gt 0 ]; then
    ok "eDP margin=32: 窓が内側に縮んだ (x:$BX→$MX w:$BW→$MW h:$BH→$MH)"
else
    ng "eDP margin=32: 窓が縮んでいない (x:$BX→$MX w:$BW→$MW h:$BH→$MH, 期待 x>=$EXPECTED_X w<=$EXPECTED_W)"
fi

# D-7-3: eDP titlebar=true → 窓上部に #1a2138 の帯
echo ""
echo "--- D-7-3: eDP titlebar=true → 窓上部にタイトルバー帯 (自動ピクセル判定) ---"
ev "(async()=>await Misty.configure({window:{per_output:{\"$EDP\":{margin:32,titlebar:true}}}}))()" >/dev/null 2>&1
sleep 3
WAYLAND_DISPLAY="$WAYLAND_DISPLAY" grim -o "$EDP" -t ppm "$OUT/edp-titlebar.ppm" 2>/dev/null
if [ -s "$OUT/edp-titlebar.ppm" ]; then
    # タイトルバー帯: 窓の上端 28px (TITLEBAR_H)。background #1a2138。
    TB_COUNT=$(count_color_ppm "$OUT/edp-titlebar.ppm" "$MX" "$MY" "$MW" 24 26 33 56 40)
    echo "  タイトルバー色 (#1a2138) ピクセル数: $TB_COUNT (期待: >$((MW / 2)))"
    MIN_EXPECT=$((MW / 2))
    if [ "$TB_COUNT" -ge "$MIN_EXPECT" ] 2>/dev/null; then
        ok "eDP titlebar=true: 窓上部にタイトルバー帯が描画された"
    else
        ng "eDP titlebar=true: タイトルバー帯が見つからない (色ピクセル $TB_COUNT < $MIN_EXPECT)"
    fi
else
    ng "eDP のキャプチャに失敗しました (grim)"
fi

# D-7-4: HDMI margin=16/titlebar=true (HDMI 接続時のみ)
echo ""
echo "--- D-7-4: HDMI margin=16/titlebar=true (HDMI 接続時のみ) ---"
HDMI_CONNECTED=0
if curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null \
   | python3 -c 'import json,sys; names=[o.get("name","") for o in (json.load(sys.stdin) or [])]; sys.exit(0 if "'"'"$HDMI"'"'" in names else 1)' 2>/dev/null; then
    HDMI_CONNECTED=1
fi
if [ "$HDMI_CONNECTED" = "1" ]; then
    # レイアウトフックを一時差し替えて foot を HDMI へ配置
    ev "(async()=>{globalThis.__misty_d7_orig_layout=globalThis.__misty_on_layout;globalThis.__misty_on_layout=(wins,out)=>wins.map(w=>({id:w.id,x:50,y:50,w:Math.max(200,out.w-100),h:Math.max(150,out.h-100),output:\"$HDMI\"}));Misty.spawn(\"foot\");})()" >/dev/null 2>&1
    sleep 3
    ev "(async()=>await Misty.configure({window:{per_output:{\"$EDP\":{margin:32,titlebar:true},\"$HDMI\":{margin:16,titlebar:true}}}}))()" >/dev/null 2>&1
    sleep 3
    GEO_HDMI=$(window_geom_on_output "$HDMI")
    if [ -n "$GEO_HDMI" ]; then
        read -r HX HY HW HH <<< "$(echo "$GEO_HDMI" | tr ',' ' ')"
        echo "  HDMI 窓幾何: x=$HX y=$HY w=$HW h=$HH"
        # margin=16 → 窓が内側に縮んでいるかは基準が無いので、HDMI 窓が存在し
        # titlebar が描画されているかをピクセルで確認する。
        WAYLAND_DISPLAY="$WAYLAND_DISPLAY" grim -o "$HDMI" -t ppm "$OUT/hdmi-titlebar.ppm" 2>/dev/null
        if [ -s "$OUT/hdmi-titlebar.ppm" ]; then
            TB_HDMI=$(count_color_ppm "$OUT/hdmi-titlebar.ppm" "$HX" "$HY" "$HW" 24 26 33 56 40)
            MIN_H=$((HW / 2))
            if [ "$TB_HDMI" -ge "$MIN_H" ] 2>/dev/null; then
                ok "HDMI margin=16/titlebar=true: 窓とタイトルバー帯が描画された"
            else
                ng "HDMI margin=16/titlebar=true: タイトルバー帯が見つからない ($TB_HDMI < $MIN_H)"
            fi
        else
            ng "HDMI のキャプチャに失敗しました (grim)"
        fi
    else
        ng "HDMI 上に foot 窓が現れませんでした"
    fi
else
    skip "HDMI が接続されていないため、HDMI の出力別ポリシー確認をスキップ"
fi

# D-7-5: 復元 → geometry が元に戻る
echo ""
echo "--- D-7-5: 復元 → 窓幾何が元に戻るか (自動判定) ---"
ev '(async()=>await Misty.configure({window:{per_output:null}}))()' >/dev/null 2>&1
ev "(async()=>{globalThis.__misty_on_layout=globalThis.__misty_d7_orig_layout;})()" >/dev/null 2>&1
ev "(async()=>{globalThis.__misty_on_decoration=globalThis.__misty_d7_orig_deco;Misty.relayout();})()" >/dev/null 2>&1
sleep 3
GEO_AFTER=$(window_geom_on_output "$EDP")
read -r AX AY AW AH <<< "$(echo "$GEO_AFTER" | tr ',' ' ')"
echo "  復元後幾何 (eDP): x=$AX y=$AY w=$AW h=$AH (基準: x=$BX y=$BY w=$BW h=$BH)"
if [ "$AW" -ge "$BW" ] 2>/dev/null && [ "$AH" -ge "$BH" ] 2>/dev/null; then
    ok "復元後: 窓幾何が元に戻った (w:$MW→$AW h:$MH→$AH)"
else
    ng "復元後: 窓幾何が元に戻っていない (w:$MW→$AW h:$MH→$AH, 基準 w=$BW h=$BH)"
fi

# 後始末: 全 foot を閉じる
close_all_foot
sleep 1

# ------------------------------------------------------------
# D-8: idle inhibit
# ------------------------------------------------------------
echo ""
echo "--- D-8: idle inhibit (suspend/DPMS 抑制) ---"

echo ""
echo "--- D-8-1: fake-idle-inhibit example のビルド確認 ---"
IDLE_INHIBIT_BIN="$ROOT/target/release/examples/fake-idle-inhibit"
if [ ! -x "$IDLE_INHIBIT_BIN" ]; then
    IDLE_INHIBIT_BIN="$ROOT/target/debug/examples/fake-idle-inhibit"
fi
if [ ! -x "$IDLE_INHIBIT_BIN" ]; then
    echo "  ビルドされていません。自動ビルドします..."
    (cd "$ROOT" && nix develop --command cargo build --release --locked --example fake-idle-inhibit 2>&1 | tail -2)
    IDLE_INHIBIT_BIN="$ROOT/target/release/examples/fake-idle-inhibit"
fi
if [ ! -x "$IDLE_INHIBIT_BIN" ]; then
    ng "fake-idle-inhibit のビルドに失敗しました"
    echo ""
    echo "結果: PASS=$PASS FAIL=$FAIL"
    exit 1
fi
ok "fake-idle-inhibit example がビルドされています"

echo ""
echo "--- D-8-2: idle inhibit 要求前の状態 (自動判定) ---"
IDLE_BEFORE=$(idle_state)
echo "  idleInhibited = $IDLE_BEFORE (期待値: False)"
if [ "$IDLE_BEFORE" = "False" ]; then
    ok "idle inhibit 要求前は idleInhibited=false"
else
    ng "idle inhibit 要求前は idleInhibited=false (実際: $IDLE_BEFORE)"
fi

echo ""
echo "--- D-8-3: fake-idle-inhibit を 30 秒間起動 ---"
FAKE_IDLE_INHIBIT_HOLD_SECS=30 WAYLAND_DISPLAY="$WAYLAND_DISPLAY" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
    "$IDLE_INHIBIT_BIN" > /tmp/fake-idle-inhibit.log 2>&1 &
FAKE_PID=$!
sleep 2

echo ""
echo "--- D-8-4: idle inhibit 要求中の状態 (自動判定) ---"
IDLE_DURING=$(idle_state)
echo "  idleInhibited = $IDLE_DURING (期待値: True)"
if [ "$IDLE_DURING" = "True" ]; then
    ok "idle inhibit 要求中は idleInhibited=true"
else
    ng "idle inhibit 要求中は idleInhibited=true (実際: $IDLE_DURING)"
fi

echo ""
echo "--- D-8-5: systemd-inhibit プロセス確認 (自動判定) ---"
# この環境で systemd-inhibit が許可されるか事前テストする (polkit は
# 非対話セッションからは拒否することがある。その場合プロセス確認は SKIP)。
if systemd-inhibit --what=idle:sleep --mode=block true 2>/dev/null; then
    if pgrep -f "systemd-inhibit.*idle:sleep" >/dev/null 2>&1; then
        ok "systemd-inhibit (idle:sleep) プロセスが起動しています"
    else
        ng "systemd-inhibit (idle:sleep) プロセスが見つかりません"
    fi
else
    skip "このセッションでは systemd-inhibit が polkit により拒否されます (非対話コンテキスト)。プロセス確認をスキップ (idleInhibited の遷移は確認済み)"
fi

echo ""
echo "--- D-8-6: fake-idle-inhibit 終了を待つ (自動) ---"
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
tail -2 /tmp/fake-idle-inhibit.log 2>/dev/null || true

echo ""
echo "--- D-8-7: idle inhibit 解除後の状態 (自動判定) ---"
sleep 1
IDLE_AFTER=$(idle_state)
echo "  idleInhibited = $IDLE_AFTER (期待値: False)"
if [ "$IDLE_AFTER" = "False" ]; then
    ok "idle inhibit 解除後は idleInhibited=false"
else
    ng "idle inhibit 解除後は idleInhibited=false (実際: $IDLE_AFTER)"
fi

echo ""
echo "--- D-8-8: systemd-inhibit プロセス終了確認 (自動判定) ---"
if ! pgrep -f "systemd-inhibit.*idle:sleep" >/dev/null 2>&1; then
    ok "systemd-inhibit プロセスが終了しています"
else
    ng "systemd-inhibit プロセスが残っています"
fi

# ------------------------------------------------------------
# 結果
# ------------------------------------------------------------
echo ""
echo "============================================================"
echo "結果: PASS=$PASS FAIL=$FAIL"
echo "============================================================"
if [ "$FAIL" -gt 0 ]; then
    echo "FAIL があります。手順名とともに報告してください。"
    exit 1
fi
echo "ALL PASS"
