#!/usr/bin/env bash
# misty-device-e1-scene-manual — 実機で E-1 (統合 scene model) を目視確認する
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

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
EDP="${MISTY_EDP_OUTPUT:-misty-drm-EmbeddedDisplayPort-1}"
HDMI="${MISTY_HDMI_OUTPUT:-misty-drm-HDMIA-1}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-misty-0}"

# ------------------------------------------------------------
# コンポジタ起動チェック・自動起動
# ------------------------------------------------------------
ensure_compositor_running() {
    if curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/xwayland" >/dev/null 2>&1; then
        echo "OK: コンポジタが起動しています (bridge応答あり)"
        return 0
    fi
    echo "コンポジタが起動していません。自動起動します..."
    # 古いプロセスが残っていれば停止
    pkill -f "target/release/misty-compositor" 2>/dev/null || true
    pkill -f "Xwayland :1" 2>/dev/null || true
    sleep 2
    rm -f /run/user/1000/wayland-misty-0
    # 起動スクリプトでコンポジタを起動
    if [ -f /tmp/start-misty-d4.sh ]; then
        nohup /tmp/start-misty-d4.sh > /tmp/misty-device-compositor.log 2>&1 &
    else
        echo "ERROR: /tmp/start-misty-d4.sh が見つかりません。手動でコンポジタを起動してください。"
        return 1
    fi
    # bridge の応答を待つ (最大 30 秒)
    for i in $(seq 1 30); do
        if curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/xwayland" >/dev/null 2>&1; then
            echo "OK: コンポジタが起動しました (bridge応答あり)"
            return 0
        fi
        sleep 1
    done
    echo "ERROR: コンポジタの起動に失敗しました (bridge応答なし)"
    return 1
}

if ! ensure_compositor_running; then
    exit 1
fi

ev() {
    python3 -c 'import json,sys; print(json.dumps({"code":sys.argv[1]}))' "$1" \
      | curl -sf -X POST -H "X-Misty-Token: $TOKEN" -H 'Content-Type: text/plain' \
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
echo "  - TTY (コンソール画面) に戻ってしまった場合は、"
echo "    Ctrl+Alt+F7 または Ctrl+Alt+F2 などでグラフィカル画面に戻る。"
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
ev '(async()=>await Misty.dom.request({op:"setText",selector:"#deco-state",text:"LAYER-GLOBAL",layer:"bar"}))()'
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
ev "(async()=>await Misty.dom.request({op:\"setText\",selector:\"#deco-state\",text:\"LAYER-EDP-ONLY\",layer:\"bar\",output:\"$EDP\"}))()"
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
ev '(async()=>await Misty.dom.request({op:"setText",selector:"#deco-state",text:"deco clicks: 0",layer:"bar"}))()'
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
echo "【手順 E-1b-1】ウィンドウ一覧を取得"
echo "  スクリプトが自動で現在のウィンドウ一覧を取得します。"
echo ""
WINS_JSON="$(curl -sf --max-time 5 -H "X-Misty-Token: $TOKEN" "$BASE/api/windows" 2>/dev/null || echo "[]")"
echo "$WINS_JSON" | python3 -c '
import json, sys
try:
    wins = json.load(sys.stdin)
except Exception:
    print("  (JSON パースエラー)")
    sys.exit(0)
if not wins:
    print("  ウィンドウが見つかりません。ターミナルを開いてから再実行してください。")
    sys.exit(0)
print(f"  ウィンドウ数: {len(wins)}")
for w in wins:
    wid = w.get("id", "?")
    title = w.get("title", "") or ""
    appid = w.get("appId", "") or ""
    x, y = w.get("x", 0), w.get("y", 0)
    w_, h_ = w.get("w", 0), w.get("h", 0)
    print(f"  ID={wid} title=\"{title}\" appId=\"{appid}\" pos=({x},{y}) size=({w_},{h_})")
'
echo ""
echo "  ↑ この一覧から、装飾を変更したいウィンドウの ID をメモしてください。"
echo ""

WIN_IDS="$(printf '%s' "$WINS_JSON" | python3 -c 'import json,sys; wins=json.load(sys.stdin); print(" ".join(str(w["id"]) for w in wins))' 2>/dev/null || echo "")"
echo "  検出ウィンドウID: $WIN_IDS"
echo ""

echo "【手順 E-1b-2】1つ目のウィンドウの装飾を変更"
echo "  1. 最初のウィンドウ ($WIN_IDS の最初のID) の装飾(#tag) テキストを 'DECO-WIN1-<ID>' に変更する。"
echo "  2. そのウィンドウの装飾(リング枠内のタグ部分)を見る → テキストが変わっているか？"
echo "  3. もう1つのウィンドウを見る → 変更されていない(元のまま)か？"
echo "  4. 1つ目のウィンドウだけ変わっていれば OK。"
echo ""
if [ -n "$WIN_IDS" ]; then
    W1=$(printf '%s' "$WIN_IDS" | awk '{print $1}')
    ev "(async()=>await Misty.dom.request({op:\"setText\",selector:\"#tag\",text:\"DECO-WIN1-$W1\",decoration:$W1}))()" 2>/dev/null || true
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
echo "  3. 残ったもう1つのウィンドウは、元の装飾(タイトルなど)に戻るか確認する。"
echo "     ※ ウィンドウを閉じると、そのウィンドウの装飾 scene は破棄され、"
echo "       残ったウィンドウの装飾は __misty_on_decoration フックから再生成される。"
echo "       これは正しい動作。"
echo "  4. 閉じたウィンドウの装飾だけ消えていれば OK。"
echo ""
if [ -n "$WIN_IDS" ]; then
    W1=$(printf '%s' "$WIN_IDS" | awk '{print $1}')
    curl -sf -X POST -H "X-Misty-Token: $TOKEN" "$BASE/api/close" -d "{\"id\":$W1}" >/dev/null 2>&1 || true
    sleep 2
    echo "  -> 実行済み。ウィンドウID $W1 の装飾が消えたか？"
    echo "     残ったウィンドウの装飾は元の表示（タイトルなど）に戻っているか？"
    echo "     閉じたウィンドウの装飾だけ消えていれば OK。"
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
curl -sf -X POST -H "X-Misty-Token: $TOKEN" -H "Content-Type: application/json" \
    --data-binary '{"id":"tile-global","spec":{"html":"<style>html,body{margin:0;width:100%;height:100%;background:transparent}.box{position:absolute;inset:0;background:#ff0000}</style><div class=\"box\"></div>","rect":{"x":50,"y":50,"w":200,"h":100},"input":false,"z":0}}' \
    "$BASE/api/tile" >/dev/null 2>&1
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
echo "DEBUG: EDP=$EDP BASE=$BASE TOKEN=${TOKEN:0:10}..."
curl -s -w "\nHTTP_STATUS:%{http_code}\n" -X POST -H "X-Misty-Token: $TOKEN" -H "Content-Type: application/json" \
    --data-binary '{"output":"'"$EDP"'","id":"tile-edp","spec":{"html":"<style>html,body{margin:0;width:100%;height:100%;background:transparent}.box{position:absolute;inset:0;background:#0000ff}</style><div class=\"box\"></div>","rect":{"x":300,"y":300,"w":150,"h":150},"input":false,"z":1}}' \
    "$BASE/api/tile-for"
sleep 2
echo "  -> 実行済み。eDP に青い四角が、HDMI には出ていないか？"
echo "     そうであれば OK。"
echo ""
read -rp "  E-1c-2 の確認が終わったら Enter を押す..."

echo ""
echo "【手順 E-1c-3】タイルはウィンドウより背面"
echo "  1. 開いているターミナルウィンドウを、青いタイル(300,300-450,450)の上に重ねる。"
echo "     - ウィンドウのタイトルバーをマウスで掴んで、青い四角の上に移動させる。"
echo "     - もしドラッグが難しければ、ウィンドウをタイルの位置付近に配置するだけでよい。"
echo "  2. ウィンドウがタイル(青い四角)の上にかかっている部分では、タイルが見えないことを確認する。"
echo "     - タイルはウィンドウより背面にあるため、ウィンドウで隠れた部分には青い四角が見えない。"
echo "  3. ウィンドウをどかすと、青い四角が再び見えることを確認する。"
echo "  4. ウィンドウでタイルが隠れていれば OK。"
echo ""
read -rp "  ウィンドウをタイル(青い四角)の上に重ねたら Enter を押す..."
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
curl -sf -X POST -H "X-Misty-Token: $TOKEN" -H "Content-Type: application/json" \
    --data-binary '{"id":"tile-global","spec":null}' \
    "$BASE/api/tile" >/dev/null 2>&1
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
