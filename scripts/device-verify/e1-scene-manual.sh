#!/usr/bin/env bash
# nexus-device-e1-scene-manual — 実機で E-1 (統合 scene model) を目視確認する
#
#   cd ~/Compositor && nix develop --command bash scripts/device-verify/e1-scene-manual.sh
#
# 実施項目:
#   E-1a 出力別 layer scene (bar/panel)
#   E-1b 窓装飾 scene (window decoration)
#   E-1c カスタムタイル (Atlas)
#
# このスクリプトは「1コマンド」で実行します。
# 実機 shell は fish のため、nix develop --command bash でラップしています。
#
# 操作中に「Enter を押す」と表示されたら、キーボードの Enter キーを押してください。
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
echo "E-1 統合 scene model — 実機目視確認 (詳細手順)"
echo "============================================================"
echo ""
echo "【前提】"
echo "  - コンポジタが DRM backend で起動済み (実機の画面に compositor が表示されている)"
echo "  - 2画面 (eDP + HDMI) 接続が理想。1画面 (eDP のみ) でも実施可能。"
echo "  - キーボードとマウス/タッチパッドが使えること。"
echo ""
echo "【操作の基本】"
echo "  - このスクリプト中で「Enter を押す」と表示されたら、キーボードの Enter キーを押す。"
echo "  - 「ウィンドウを開く」と表示されたら、ターミナルを2つ開く。"
echo "  - 画面上の「〇」などのマークは、操作後に視覚的に変化する場所を指す。"
echo ""

# ------------------------------------------------------------
# E-1a: 出力別 layer scene
# ------------------------------------------------------------
echo "============================================================"
echo "E-1a: 出力別 layer scene (bar/パネル)"
echo "============================================================"
echo ""
echo "【目的】バー(パネル)のテキストを変更したとき、"
echo "  グローバル設定なら両画面に、eDP 指定なら eDP のみに反映されるか確認する。"
echo ""

echo "【手順 E-1a-1】グローバル layer に 'LAYER-GLOBAL' を設定"
echo "  1. スクリプトが自動でバーのテキストを 'LAYER-GLOBAL' に変更する。"
echo "  2. eDP 画面と HDMI 画面の両方のバー(上部パネル)を見る。"
echo "  3. 両方のバーに 'LAYER-GLOBAL' と表示されれば OK。"
echo ""
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#deco-state",text:"LAYER-GLOBAL",layer:"bar"}))()'
sleep 2
echo "  -> 実行済み。両画面のバーに 'LAYER-GLOBAL' が表示されているか？"
echo "     表示されていれば OK、表示されていなければ NG。"
echo ""
read -rp "  E-1a-1 の確認が終わったら Enter を押す..."

echo ""
echo "【手順 E-1a-2】eDP 専用 layer に 'LAYER-EDP-ONLY' を設定"
echo "  1. スクリプトが自動で eDP のみのバーを 'LAYER-EDP-ONLY' に変更する。"
echo "  2. eDP 画面のバーを見る → 'LAYER-EDP-ONLY' と表示されているか？"
echo "  3. HDMI 画面のバーを見る → 'LAYER-GLOBAL' のままか？"
echo "  4. eDP だけ変わり、HDMI は変わっていなければ OK。"
echo ""
ev "(async()=>await Nexus.dom.request({op:\"setText\",selector:\"#deco-state\",text:\"LAYER-EDP-ONLY\",layer:\"bar\",output:\"$EDP\"}))()"
sleep 2
echo "  -> 実行済み。eDP のバーは 'LAYER-EDP-ONLY'、HDMI のバーは 'LAYER-GLOBAL' のままか？"
echo "     そうであれば OK。"
echo ""
read -rp "  E-1a-2 の確認が終わったら Enter を押す..."

echo ""
echo "【手順 E-1a-3】元に戻す"
echo "  1. スクリプトが自動でバーのテキストを元の 'deco clicks: 0' に戻す。"
echo "  2. 両画面のバーが元の表示に戻れば OK。"
echo ""
ev '(async()=>await Nexus.dom.request({op:"setText",selector:"#deco-state",text:"deco clicks: 0",layer:"bar"}))()'
sleep 2
echo "  -> 実行済み。両画面のバーが元の表示に戻ったか？"
echo "     戻っていれば OK。"
echo ""
read -rp "  E-1a-3 の確認が終わったら Enter を押す..."

# ------------------------------------------------------------
# E-1b: 窓装飾 scene
# ------------------------------------------------------------
echo ""
echo "============================================================"
echo "E-1b: 窓装飾 scene (window decoration)"
echo "============================================================"
echo ""
echo "【目的】窓の装飾(リング/タイトル)を変更したとき、"
echo "  その窓だけに反映され、他の窓には影響しないか確認する。"
echo ""

echo "【手順 E-1b-0】ターミナルウィンドウを2つ開く"
echo "  1. キーボードで Ctrl+Alt+T を押す (ターミナル 'foot' が開く)。"
echo "     ※ もし開かなければ、画面上のアプリケーションメニューから 'foot' または 'ターミナル' を探して開く。"
echo "  2. もう一度 Ctrl+Alt+T を押す (2つ目のターミナルが開く)。"
echo "  3. 2つのウィンドウが画面上に表示されることを確認する。"
echo ""
read -rp "  2つのターミナルウィンドウを開いたら Enter を押す..."

echo ""
echo "【手順 E-1b-1】ウィンドウIDを確認"
echo "  スクリプトが自動で現在のウィンドウ一覧を取得する。"
echo "  開いた2つのターミナルのウィンドウIDが表示される。"
WINS=$(curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null || echo "[]")
WIN_IDS=$(printf '%s' "$WINS" | python3 -c 'import json,sys; wins=json.load(sys.stdin); print(" ".join(str(w["id"]) for w in wins if w.get("appId")=="foot" or w.get("title","").lower().find("foot")>=0))' 2>/dev/null || echo "")
ALL_IDS=$(printf '%s' "$WINS" | python3 -c 'import json,sys; wins=json.load(sys.stdin); print(" ".join(str(w["id"]) for w in wins))' 2>/dev/null || echo "")
echo "  全ウィンドウID: $ALL_IDS"
echo "  foot(ターミナル) のID: $WIN_IDS"
echo ""

echo "【手順 E-1b-2】1つ目のウィンドウの装飾を変更"
echo "  1. スクリプトが自動で、最初のウィンドウ ($WIN_IDS の最初のID) の装飾(#tag) テキストを 'DECO-WIN1-<ID>' に変更する。"
echo "  2. そのウィンドウの装飾(リング枠内のタグ部分)を見る → テキストが 'DECO-WIN1-<ID>' に変わっているか？"
echo "  3. もう1つのウィンドウを見る → 変更されていない(元のまま)か？"
echo "  4. 1つ目のウィンドウだけ変わっていれば OK。"
echo ""
if [ -n "$WIN_IDS" ]; then
    W1=$(printf '%s' "$WIN_IDS" | awk '{print $1}')
    ev "(async()=>await Nexus.dom.request({op:\"setText\",selector:\"#tag\",text:\"DECO-WIN1-$W1\",decoration:$W1}))()" 2>/dev/null || true
    sleep 2
    echo "  -> 実行済み。ウィンドウID $W1 の装飾タグに 'DECO-WIN1-$W1' が表示されているか？"
    echo "     もう1つのウィンドウは変わっていないか？"
    echo "     そうであれば OK。"
else
    echo "  SKIP: ウィンドウIDが取得できませんでした。手動で確認してください。"
fi
echo ""
read -rp "  E-1b-2 の確認が終わったら Enter を押す..."

echo ""
echo "【手順 E-1b-3】1つ目のウィンドウを閉じる"
echo "  1. スクリプトが自動で最初のウィンドウを閉じる。"
echo "  2. 閉じたウィンドウの装飾(リング/タイトル)が消えるか確認する。"
echo "  3. 残ったもう1つのウィンドウの装飾はそのままか確認する。"
echo "  4. 閉じたウィンドウの装飾だけ消えていれば OK。"
echo ""
if [ -n "$WIN_IDS" ]; then
    W1=$(printf '%s' "$WIN_IDS" | awk '{print $1}')
    curl -sf -X POST -H "X-Nexus-Token: $TOKEN" "$BASE/api/close" -d "{\"id\":$W1}" >/dev/null 2>&1 || true
    sleep 2
    echo "  -> 実行済み。ウィンドウID $W1 の装飾が消えたか？"
    echo "     残ったウィンドウの装飾は変わっていないか？"
    echo "     そうであれば OK。"
else
    echo "  SKIP: ウィンドウIDが取得できませんでした。手動でウィンドウを閉じて確認してください。"
fi
echo ""
read -rp "  E-1b-3 の確認が終わったら Enter を押す..."

# ------------------------------------------------------------
# E-1c: カスタムタイル (Atlas)
# ------------------------------------------------------------
echo ""
echo "============================================================"
echo "E-1c: カスタムタイル (Atlas)"
echo "============================================================"
echo ""
echo "【目的】画面上の任意位置に色付きの四角(タイル)を表示し、"
echo "  両画面に出るか、1画面だけに出るか、ウィンドウより背面にあるかを確認する。"
echo ""

echo "【手順 E-1c-1】グローバルタイル(赤)を設定"
echo "  1. スクリプトが自動で、画面上の (50,50) から (250,150) の範囲に赤い四角(200x100) を表示する。"
echo "  2. eDP 画面と HDMI 画面の両方を見る。"
echo "  3. 両方の画面に、左上から (50,50) の位置に赤い四角が表示されれば OK。"
echo ""
ev '(async()=>await Nexus.setTile({id:"tile-global",html:"<div style=\"background:#ff0000;width:200px;height:100px\"></div>",rect:{x:50,y:50,w:200,h:100},input:false,z:0}))()'
sleep 2
echo "  -> 実行済み。両画面に赤い四角が表示されているか？"
echo "     表示されていれば OK。"
echo ""
read -rp "  E-1c-1 の確認が終わったら Enter を押す..."

echo ""
echo "【手順 E-1c-2】eDP 専用タイル(青)を設定"
echo "  1. スクリプトが自動で、eDP のみの (300,300) から (450,450) の範囲に青い四角(150x150) を表示する。"
echo "  2. eDP 画面を見る → 青い四角が表示されているか？"
echo "  3. HDMI 画面を見る → 青い四角は出ていないか？"
echo "  4. eDP だけ青い四角が出て、HDMI は出ていなければ OK。"
echo ""
ev "(async()=>await Nexus.setTileFor({output:\"$EDP\",id:\"tile-edp\",html:\"<div style=\\\"background:#0000ff;width:150px;height:150px\\\"></div>\",rect:{x:300,y:300,w:150,h:150},input:false,z:1}))()"
sleep 2
echo "  -> 実行済み。eDP に青い四角が、HDMI には出ていないか？"
echo "     そうであれば OK。"
echo ""
read -rp "  E-1c-2 の確認が終わったら Enter を押す..."

echo ""
echo "【手順 E-1c-3】タイルはウィンドウより背面"
echo "  1. 開いているターミナルウィンドウを、青いタイル(300,300-450,450)の上にドラッグして重ねる。"
echo "     - ウィンドウのタイトルバーをマウスで掴んで、青い四角の上に移動させる。"
echo "  2. ウィンドウがタイルの上にかかっている部分では、タイル(青い四角)が見えないことを確認する。"
echo "     - タイルはウィンドウより背面にあるはずなので、ウィンドウで隠れたらタイルは見えない。"
echo "  3. ウィンドウをどかすと、青い四角が再び見えることを確認する。"
echo "  4. ウィンドウでタイルが隠れていれば OK。"
echo ""
read -rp "  ウィンドウをタイルの上に重ねたら Enter を押す..."
echo "  -> ウィンドウで青い四角が隠れているか？"
echo "     隠れていれば OK。ウィンドウをどかすと青い四角が再び見えるかも確認。"
echo ""
read -rp "  E-1c-3 の確認が終わったら Enter を押す..."

echo ""
echo "【手順 E-1c-4】タイルを削除"
echo "  1. スクリプトが自動で赤いタイル (tile-global) を削除する。"
echo "  2. 赤い四角が消えるか確認する。"
echo "  3. 青い四角(eDP 専用タイル)はそのまま残るか確認する。"
echo "  4. 赤だけ消えて青が残っていれば OK。"
echo ""
ev '(async()=>await Nexus.setTile({id:"tile-global",html:"",rect:{x:0,y:0,w:0,h:0},input:false,z:0}))()'
sleep 2
echo "  -> 実行済み。赤い四角が消えたか？青い四角は残っているか？"
echo "     赤だけ消えて青が残っていれば OK。"
echo ""
read -rp "  E-1c-4 の確認が終わったら Enter を押す..."

echo ""
echo "============================================================"
echo "E-1 統合 scene model — 実機目視確認 完了"
echo "============================================================"
echo ""
echo "【全項目の結果を記録】"
echo "  - E-1a (グローバル layer / eDP 専用 layer / 復元): OK / NG"
echo "  - E-1b (窓装飾の独立 / 窓を閉じて装飾消滅): OK / NG"
echo "  - E-1c (グローバルタイル / eDP 専用タイル / 背面 / 削除): OK / NG"
echo ""
echo "NG があった場合は、どの手順・どの出力で NG かを添えて報告してください。"
echo "すべて OK なら、roadmap/README の E-1a/E-1b/E-1c を「実機目視完了」に記録してください。"
