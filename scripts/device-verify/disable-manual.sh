#!/usr/bin/env bash
# misty-device-disable-manual — physical output disable (D-2) を **目視** 確認する
#
#   bash scripts/device-verify/disable-manual.sh
#
#   # 2枚目の出力 (HDMI) を対象にする / 保持時間を変える
#   MISTY_DISABLE_HEAD_INDEX=1 MISTY_DISABLE_HOLD_SECS=30 \
#     bash scripts/device-verify/disable-manual.sh
#
#   # disable したまま止める (自分で戻す場合)
#   MISTY_DISABLE_KEEP_DISABLED=1 bash scripts/device-verify/disable-manual.sh
#
# なぜ専用スクリプトがあるか:
#   自動計測 (`disable-check.sh`) は disable→再enable を **約0.1秒** で往復する
#   ため、肉眼では何も見えない。このスクリプトは disable 状態を一定時間保持
#   してから再enable するので、画面の挙動を目視できる。
#
# 前提:
#   - compositor が `MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1` 付きで DRM 起動済み
#   - `fake-output-mgmt` の client binary が実機にある
#     (`cargo build --release --features drm --example fake-output-mgmt`)
#   - bridge token が有効 (MISTY_TOKEN / MISTY_BASE で上書きできる)
set -uo pipefail

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"
LOG="${MISTY_COMPOSITOR_LOG:-/tmp/misty-device-compositor.log}"
STATE="$(mktemp /tmp/misty-device-disable-manual-XXXXXX.state)"
ENABLE_STATE="$(mktemp /tmp/misty-device-disable-manual-XXXXXX.enable.state)"
CLIENT_LOG="$(mktemp /tmp/misty-device-disable-manual-XXXXXX.log)"
ENABLE_LOG="$(mktemp /tmp/misty-device-disable-manual-XXXXXX.enable.log)"
READBACK_LOG="$(mktemp /tmp/misty-device-disable-manual-XXXXXX.readback)"
READBACK_STATE="$(mktemp /tmp/misty-device-disable-manual-XXXXXX.readback.state)"
# 対象のhead (active head の並びでの添字)。既定は先頭 (eDP)。
HEAD_INDEX="${MISTY_DISABLE_HEAD_INDEX:-0}"
# disable状態を保持する秒数。
HOLD_SECS="${MISTY_DISABLE_HOLD_SECS:-20}"
# 1のとき最後に再enableしない (disable状態のまま残す)。
KEEP_DISABLED="${MISTY_DISABLE_KEEP_DISABLED:-0}"
WAYLAND_SOCKET="${WAYLAND_DISPLAY:-wayland-misty-0}"

FAILED=0
ok() { echo "PASS: $1"; }
ng() {
    echo "FAIL: $1"
    FAILED=1
}

find_client() {
    if [ -n "${MISTY_OUTPUT_MGMT_BIN:-}" ] && [ -x "$MISTY_OUTPUT_MGMT_BIN" ]; then
        echo "$MISTY_OUTPUT_MGMT_BIN"
        return 0
    fi
    local root
    root="$(cd "$(dirname "$0")/../.." && pwd)"
    for candidate in \
        "$root/target/release/examples/fake-output-mgmt" \
        "$root/target/debug/examples/fake-output-mgmt"; do
        if [ -x "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

# /api/outputs にある出力名の一覧 (カンマ区切り)。
output_names() {
    curl -sf -H "X-Misty-Token: $TOKEN" "$BASE/api/outputs" 2>/dev/null \
        | python3 -c '
import json, sys
try:
    outs = json.load(sys.stdin) or []
except Exception:
    outs = []
print(",".join(str(o.get("name", "")) for o in outs))
' 2>/dev/null
}

# readback出力から「N番目のactive headの名前」を取り出す。finished headは数えない。
readback_head_name() {
    awk -v want="$HEAD_INDEX" '
    /^fake-output-mgmt: head=/ {
        finished = ($0 ~ / \(finished\)$/)
        if (!finished) {
            active++
            if (active == want + 1) {
                name = $0; sub(/^.*head=/, "", name); sub(/ \(finished\)$/, "", name)
                print name
                exit
            }
        }
    }
    ' "$1"
}

CLIENT="$(find_client)" || {
    echo "fake-output-mgmt client binary がありません (build: cargo build --release --features drm --example fake-output-mgmt)"
    exit 1
}

echo "==========================================================="
echo " physical output disable (D-2) の目視確認"
echo "==========================================================="
echo "対象のhead index : $HEAD_INDEX"
echo "disable保持時間   : ${HOLD_SECS} 秒"
echo
echo "【見方】"
echo "  * disable した出力の monitor は映像信号を失うので「消灯」する。"
echo "    外付け monitor なら OSD に「No Signal」が出るか、monitor 自身が"
echo "    スリープ (待機) へ移る。内蔵 eDP は OSD が無いので真っ暗になるだけ。"
echo "    ※ 消灯せず「最後の1フレームのままフリーズ」する monitor もあり得る。"
echo "      それが今回確認したい挙動差の1つ。"
echo "  * もう一方の出力は通常描画を続ける (BAR / DOCK / 窓が動き続ける)。"
echo "    ここで compositor が固まっていないかを見る。"
echo "  * 再 enable すると monitor が再同期して画面が戻る。"
echo "    復帰後に BAR (上端) と DOCK (HDMIなら下端) が正しい画面にあるか、"
echo "    窓の位置が元通りかを見る。"
echo "  * 内蔵 eDP と外付け HDMI を見分ける目印:"
echo "      - BAR (上端の帯) は両画面共通"
echo "      - DOCK (下端の帯) は HDMI 専用"
echo "      - 赤い 'OVERLAY' の四角が両画面の左上と右下にある"
echo "==========================================================="
echo

# 対象のhead名を先に読む。
if ! WAYLAND_DISPLAY="$WAYLAND_SOCKET" \
    FAKE_OUTPUT_MGMT_STATE="$READBACK_STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=readback \
    "$CLIENT" >"$READBACK_LOG" 2>&1; then
    echo "FAIL: head の readback に失敗しました"
    cat "$READBACK_LOG" 2>/dev/null || true
    exit 1
fi
HEAD_NAME="$(readback_head_name "$READBACK_LOG")"
if [ -z "$HEAD_NAME" ]; then
    echo "FAIL: 対象のhead名を解決できませんでした (index=$HEAD_INDEX)"
    cat "$READBACK_LOG" 2>/dev/null || true
    exit 1
fi
NAMES_BEFORE="$(output_names)"
echo "対象出力       : $HEAD_NAME"
echo "disable前の出力 : ${NAMES_BEFORE:-unknown}"
echo

echo "--- disable する ---"
rm -f "$STATE"
if WAYLAND_DISPLAY="$WAYLAND_SOCKET" \
    FAKE_OUTPUT_MGMT_STATE="$STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=disable \
    FAKE_OUTPUT_MGMT_DISABLE_PHASE=disable \
    FAKE_OUTPUT_MGMT_DISABLE_HEAD_INDEX="$HEAD_INDEX" \
    "$CLIENT" >"$CLIENT_LOG" 2>&1; then
    ok "disable の Apply が succeeded"
else
    ng "disable の Apply が failed"
    cat "$STATE" 2>/dev/null || true
    cat "$CLIENT_LOG" 2>/dev/null || true
    echo "SOME FAILED"
    exit 1
fi
cat "$STATE" 2>/dev/null || true
NAMES_DISABLED="$(output_names)"
echo "disable中の出力 : ${NAMES_DISABLED:-unknown}"
case ",$NAMES_DISABLED," in
    *",$HEAD_NAME,"*)
        ng "disableした出力が /api/outputs から消えた"
        ;;
    *)
        ok "disableした出力が /api/outputs から消えた"
        ;;
esac
echo
echo "############################################################"
echo "# ここが目視確認の猶予時間です (${HOLD_SECS} 秒)。"
echo "# 画面を見て、次を選んでください:"
echo "#   A) 対象画面は消灯した / No Signal になった  → 正常"
echo "#   B) 対象画面は最後の1フレームのままフリーズした → 要報告 (仕様差)"
echo "#   C) もう一方の画面も固まった / 描画が止まった   → 要報告 (バグ)"
echo "############################################################"
for _ in $(seq 1 "$HOLD_SECS"); do
    printf "."
    sleep 1
done
printf "\n\n"

if [ "$KEEP_DISABLED" = "1" ]; then
    echo "MISTY_DISABLE_KEEP_DISABLED=1 なので再enableしません。"
    echo " 手動で戻すには:"
    echo "   WAYLAND_DISPLAY=$WAYLAND_SOCKET \\"
    echo "     FAKE_OUTPUT_MGMT_SCENARIO=disable FAKE_OUTPUT_MGMT_DISABLE_PHASE=enable \\"
    echo "     $CLIENT"
    rm -f "$STATE" "$CLIENT_LOG" "$READBACK_LOG" "$READBACK_STATE"
    echo "ALL PASS (disable状態のまま残した)"
    exit 0
fi

echo "--- 再 enable する ---"
rm -f "$ENABLE_STATE"
if WAYLAND_DISPLAY="$WAYLAND_SOCKET" \
    FAKE_OUTPUT_MGMT_STATE="$ENABLE_STATE" \
    FAKE_OUTPUT_MGMT_SCENARIO=disable \
    FAKE_OUTPUT_MGMT_DISABLE_PHASE=enable \
    FAKE_OUTPUT_MGMT_DISABLE_HEAD_INDEX="$HEAD_INDEX" \
    "$CLIENT" >"$ENABLE_LOG" 2>&1; then
    ok "再 enable の Apply が succeeded"
else
    ng "再 enable の Apply が failed"
    cat "$ENABLE_STATE" 2>/dev/null || true
    cat "$ENABLE_LOG" 2>/dev/null || true
fi
cat "$ENABLE_STATE" 2>/dev/null || true
NAMES_AFTER="$(output_names)"
echo "再enable後の出力 : ${NAMES_AFTER:-unknown}"
case ",$NAMES_AFTER," in
    *",$HEAD_NAME,"*) ok "再 enable した出力が /api/outputs へ戻った" ;;
    *) ng "再 enable した出力が /api/outputs へ戻らなかった" ;;
esac
if [ -n "$NAMES_BEFORE" ] && [ "$NAMES_BEFORE" = "$NAMES_AFTER" ]; then
    ok "出力の集合と並びが元へ戻った"
else
    ng "出力の集合と並びが元へ戻らなかった ($NAMES_BEFORE -> $NAMES_AFTER)"
fi
echo
echo "------------------------------------------------------------"
echo " 目視確認の残り:"
echo "   * 対象 monitor が再同期して画面が戻ったか"
echo "   * 復帰後に BAR / DOCK が正しい画面にあるか (DOCK は HDMI 専用)"
echo "   * 窓の位置・色が元通りか (消灯前の状態と同じか)"
echo "   * もう一方の画面は最後まで通常描画を続けたか"
echo "------------------------------------------------------------"
echo " compositor ログ (disable/re-enable の行):"
grep -a -E "disabled \(connector stopped\)|re-enabled|toggle (succeeded|failed)" "$LOG" 2>/dev/null | tail -6 | cut -c1-160

rm -f "$STATE" "$ENABLE_STATE" "$CLIENT_LOG" "$ENABLE_LOG" "$READBACK_LOG" "$READBACK_STATE"

if [ "$FAILED" = 0 ]; then
    echo
    echo "ALL PASS (機械判定的部分)"
else
    echo
    echo "SOME FAILED"
fi
exit "$FAILED"
