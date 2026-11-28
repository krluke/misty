#!/usr/bin/env bash
# nexus-ime-verify.sh — 実機 external IME の自動検証 (release build)
#
#   ./scripts/ime-verify.sh
#
# 実;DRM 実機で external IME (fcitx5) 経由の入力を合成キー入力で検証する。
# 検査項目:
#   1. English: 1入力 = 1文字
#   2. English: 長押し (auto-repeat) = 複数文字
#   3. Japanese: 1入力 = 1文字 (debug buildの入力遅延で「13文字」になる現象の回帰)
#
# 前提:
#   - compositorは **release build** で起動済み
#     (`cargo build --locked --release --features drm` → target/release/nexus-compositor)
#     debug buildではCPU scene renderの遅延でIME内部auto-repeatが誤発火し、
#     routing不具合と誤診するため。
#   - fcitx5 が `NEXUS_IME_CLIENTS` の許可リストで接続済み。
#   - `NEXUS_CONFIG` の設定ファイルに `<input id="ime-left" data-nexus="ime-left">`
#     を持つ panel が載っていること (scripts 内で一時的に global focus を得る)。
#
# 環境変数:
#   NEXUS_TOKEN  bridge token (既定 nexus-ime-test-87efd17)
#   NEXUS_BASE   bridge base URL (既定 http://127.0.0.1:3940)
#   NEXUS_CONFIG 設定ファイル path (既定 /tmp/nexus-ime-two-screen-test.js)
set -u

TOKEN="${NEXUS_TOKEN:-nexus-ime-test-87efd17}"
BASE="${NEXUS_BASE:-http://127.0.0.1:3940}"
CFG="${NEXUS_CONFIG:-/tmp/nexus-ime-two-screen-test.js}"
RC=0

# key payload は事前に生成する。生成のたびに python を起動すると
# press->release が数十ms 伸び、fcitx5 の auto-repeat (delay 200ms) が
# 誤発火して「tapでも2文字」になる。実機tap (50-80ms) を再現するため固定値。
KEY_A=38 # xkb keycode (evdev 30 + 8)
PAY_PRESS='{"type":"key","code":38,"pressed":true,"forward":true}'
PAY_RELEASE='{"type":"key","code":38,"pressed":false,"forward":true}'

FOCUS_MARK='// --- automated IME verification: keep global focus on the first panel input ---'

api_get() { curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" "$BASE$1"; }
api_post() {
    curl -sf --max-time 5 -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: application/json' \
        -d "$2" "$BASE$1" >/dev/null
}

scene_len() {
    api_get /api/state | python3 -c '
import json,sys
d = json.load(sys.stdin)
focused = [s for s in (d.get("uiScenes") or []) if s.get("focused")]
if not focused:
    print(-1); raise SystemExit(0)
print(focused[0].get("focusedTextLen"))
'
}

wait_scene_len() {
    # $1: 期待値, $2: タイムアウト秒
    local want="$1" timeout="$2" got
    for _ in $(seq 1 $((timeout * 20))); do
        got="$(scene_len)"
        if [ "$got" = "$want" ]; then
            echo "$got"
            return 0
        fi
        sleep 0.05
    done
    echo "$got"
    return 1
}

set_ime() {
    # $1: keyboard-us | mozc
    fcitx5-remote -s "$1" >/dev/null 2>&1 || true
    sleep 0.4
}

key_event() {
    if [ "$1" = "press" ]; then
        api_post /api/input "$PAY_PRESS"
    else
        api_post /api/input "$PAY_RELEASE"
    fi
}

add_focus_block() {
    python3 - "$CFG" "$FOCUS_MARK" <<'PY'
import sys
path, mark = sys.argv[1], sys.argv[2]
s = open(path).read()
if mark in s:
    raise SystemExit(0)
block = """
%s
(async () => {
  const outputs = await Nexus.outputs();
  if (!outputs || outputs.length === 0) return;
  const name = outputs[0].name;
  Nexus.setInterval(() => {
    try { Nexus.dom.focus("#ime-left", name); } catch (e) { /* ignore */ }
  }, 250);
})();
""" % mark
if not s.endswith("\n"):
    s += "\n"
open(path, "w").write(s + block)
PY
}

remove_focus_block() {
    python3 - "$CFG" "$FOCUS_MARK" <<'PY'
import sys
path, mark = sys.argv[1], sys.argv[2]
s = open(path).read()
if mark not in s:
    raise SystemExit(0)
s = s[:s.index(mark)]
open(path, "w").write(s)
PY
}

cleanup() {
    remove_focus_block
    sleep 1.5
}
trap cleanup EXIT

echo "== nexus-ime-verify =="
if ! api_get /api/state >/dev/null; then
    echo "FAIL: bridge unreachable ($BASE)"
    exit 1
fi

# global focus を1枚目の scene inputへ移す (config reload で input が.focus を失うため)
add_focus_block
sleep 2.5
if ! api_get /api/state | python3 -c '
import json,sys
d=json.load(sys.stdin)
s=(d.get("uiScenes") or [{}])[0]
sys.exit(0 if s.get("focused") is True and s.get("wantsKeyboard") is True else 1)
'; then
    echo "FAIL: scene input does not have global focus"
    exit 1
fi

# ---- 1. English 1入力 = 1文字 ----
set_ime keyboard-us
before="$(scene_len)"
echo "-- English tap: before=$before"
key_event press
sleep 0.05
key_event release
got="$(wait_scene_len $((before + 1)) 2)"
if [ "$got" = "$((before + 1))" ]; then
    echo "PASS: English tap inserts exactly 1 character ($before -> $got)"
else
    echo "FAIL: English tap inserted wrong count ($before -> $got, expected $((before + 1)))"
    RC=1
fi

# ---- 2. English 長押し = 複数文字 ----
before="$(scene_len)"
echo "-- English long press (1.2s): before=$before"
key_event press
sleep 1.2
key_event release
sleep 0.6
got="$(scene_len)"
delta=$((got - before))
if [ "$delta" -ge 2 ]; then
    echo "PASS: English long press auto-repeat inserted $delta characters"
else
    echo "FAIL: English long press auto-repeat inserted only $delta characters ($before -> $got)"
    RC=1
fi

# ---- 3. Japanese 1入力 = 1文字 ----
set_ime mozc
before="$(scene_len)"
echo "-- Japanese tap: before=$before"
key_event press
sleep 0.05
key_event release
# 「あ」はUTF-8で3 bytes。1文字なら +3、13文字なら +39。
got="$(wait_scene_len $((before + 3)) 2)"
if [ "$got" = "$((before + 3))" ]; then
    echo "PASS: Japanese tap commits exactly 1 character ($before -> $got bytes)"
else
    echo "FAIL: Japanese tap committed wrong count ($before -> $got bytes, expected $((before + 3)))"
    RC=1
fi

set_ime keyboard-us
echo "== result: $([ $RC -eq 0 ] && echo PASS || echo FAIL) =="
exit $RC
