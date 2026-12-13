#!/usr/bin/env bash
# nexus-device-e1-scene-manual — 実機で E-1 (統合 scene model) を目視確認する
#
#   bash scripts/device-verify/e1-scene-manual.sh
#
# 実施項目:
#   E-1a 出力別 layer scene (bar/panel): global layer / output 指定 layer の DOM 反映を目視
#   E-1b 窓装飾 scene: 窓への装飾 DOM 反映・窓ごと独立を目視
#   E-1c カスタムタイル (Atlas): global/per-output タイル・窓より背面・DOM独立を目視
#
# 手順は1コマンドに固定。実機 shell は fish のため bash -c で実行すること。
#
set -uo pipefail

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
EDP="${NEXUS_EDP_OUTPUT:-nexus-drm-EmbeddedDisplayPort-1}"
HDMI="${NEXUS_HDMI_OUTPUT:-nexus-drm-HDMIA-1}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-nexus-0}"

ev() {
    python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' "$1" \
      | curl -sf -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
            --data-binary @- "$BASE/api/eval" >/dev/null 2>&1
}

echo "============================================================"
echo "E-1 統合 scene model — 実機目視確認 (D-7/D-8 完了後)"
echo "============================================================"
echo ""
echo "前提: コンポジタが DRM backend で起動済み (Xwayland 不要)"
echo "      2画面 (eDP + HDMI) 接続が理想。1画面でも実施可能。"
echo ""

# ------------------------------------------------------------
# E-1a: 出力別 layer scene
# ------------------------------------------------------------
echo "============================================================"
echo "E-1a: 出力別 layer scene (bar/panel)"
echo "============================================================"
echo ""
echo "[手順 1/3] グローバル layer に 'LAYER-GLOBAL' を設定 → 両出力に反映されるか目視"
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#deco-state",text:"LAYER-GLOBAL",layer:"bar"}))()'
sleep 2
echo "  → eDP と HDMI の両方のバーに 'LAYER-GLOBAL' が表示されるか確認"
echo ""

echo "[手順 2/3] eDP 専用 layer に 'LAYER-EDP-ONLY' を設定 → eDP のみ変化、HDMI は不変か目視"
ev "(async()=>await Nexus.dom.request({op:\"setText\",selector:\"#deco-state\",text:\"LAYER-EDP-ONLY\",layer:\"bar\",output:\"$EDP\"}))()"
sleep 2
echo "  → eDP のバーが 'LAYER-EDP-ONLY' に、HDMI のバーは 'LAYER-GLOBAL' のままか確認"
echo ""

echo "[手順 3/3] 復元 → 両出力が元に戻るか目視"
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#deco-state",text:"deco clicks: 0",layer:"bar"}))()'
sleep 2
echo "  → 両出力のバーが元の表示に戻ったか確認"
echo ""

# ------------------------------------------------------------
# E-1b: 窓装飾 scene
# ------------------------------------------------------------
echo "============================================================"
echo "E-1b: 窓装飾 scene (window decoration)"
echo "============================================================"
echo ""
echo "[手順 1/3] 窓を2つ開き、窓1の装飾に 'DECO-WIN1' を設定 → 窓1のみ反映されるか目視"
echo "  (まず足し窓: foot を2つ起動してください)"
read -rp "  2つの foot 窓を開いたら Enter を押す..." _ 
WINS=$(curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null || echo "[]")
WIN_IDS=$(printf '%s' "$WINS" | python3 -c 'import json,sys; wins=json.load(sys.stdin); print(" ".join(str(w["id"]) for w in wins))' 2>/dev/null || echo "")
echo "  現在の窓ID: $WIN_IDS"
echo ""

echo "[手順 2/3] 窓1の装飾 DOM を差し替え → 窓1のリング/装飾領域のみ変化、窓2は不変か目視"
if [ -n "$WIN_IDS" ]; then
    W1=$(printf '%s' "$WIN_IDS" | awk '{print $1}')
    ev "(async()=>await Nexus.dom.request({op:\"setText\",selector:\"#deco-state\",text:\"DECO-WIN1-$W1\",decoration:$W1}))()" 2>/dev/null || true
    sleep 2
    echo "  → 窓1($W1)の装飾リング/タイトル領域に 'DECO-WIN1-$W1' が表示され、窓2は変化しないか確認"
else
    echo "  SKIP: 窓IDが取得できませんでした"
fi
echo ""

echo "[手順 3/3] 窓1を閉じて装飾 scene も消滅するか目視"
if [ -n "$WIN_IDS" ]; then
    W1=$(printf '%s' "$WIN_IDS" | awk '{print $1}')
    curl -sf -X POST -H "X-Nexus-Token: $TOKEN" "$BASE/api/close" -d "{\"id\":$W1}" >/dev/null 2>&1 || true
    sleep 2
    echo "  → 窓1の装飾 scene (リング/タイトル) が消滅し、窓2だけ残るか確認"
else
    echo "  SKIP: 窓IDが取得できませんでした"
fi
echo ""

# ------------------------------------------------------------
# E-1c: カスタムタイル (Atlas)
# ------------------------------------------------------------
echo "============================================================"
echo "E-1c: カスタムタイル (Atlas)"
echo "============================================================"
echo ""
echo "[手順 1/4] グローバルタイル (赤, 矩形) を設定 → 両出力の指定位置に出るか目視"
ev '(async()=>await Nexus.setTile({id:"tile-global",html:"<div style=\"background:#ff0000;width:200px;height:100px\"></div>",rect:{x:50,y:50,w:200,h:100},input:false,z:0}))()'
sleep 2
echo "  → 両出力の (50,50)-(250,150) に赤いタイルが表示されるか確認"
echo ""

echo "[手順 2/4] eDP 専用タイル (青) を設定 → eDP のみに出るか目視"
ev "(async()=>await Nexus.setTileFor({output:\"$EDP\",id:\"tile-edp\",html:\"<div style=\\\"background:#0000ff;width:150px;height:150px\\\"></div>\",rect:{x:300,y:300,w:150,h:150},input:false,z:1}))()"
sleep 2
echo "  → eDP の (300,300)-(450,450) に青いタイルが、HDMI には出ないか確認"
echo ""

echo "[手順 3/4] タイルは窓より背面 → 窓をタイルの上に重ねて窓が優先か目視"
echo "  (foot 窓をタイル領域上にドラッグ/移動してください)"
read -rp "  窓をタイル上に重ねたら Enter を押す..." _
echo "  → タイルは窓より背面にあり、窓で隠れた部分はタイルが見えないか確認"
echo ""

echo "[手順 4/4] タイル削除 → scene も消滅するか目視"
ev '(async()=>await Nexus.setTile({id:"tile-global",html:"",rect:{x:0,y:0,w:0,h:0},input:false,z:0}))()'
sleep 2
echo "  → 赤いタイルが消滅するか確認 (青い eDP 専用タイルは残る)"
echo ""

echo "============================================================"
echo "E-1 実機目視確認 完了"
echo "============================================================"
echo ""
echo "全項目で期待通りの表示になったら、結果を roadmap/README に記録してください。"
echo "NG があった場合は、どの手順・どの出力でNGかを添えて報告してください。"
