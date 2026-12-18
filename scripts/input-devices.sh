#!/usr/bin/env bash
# misty-input-devices.sh — 接続中の入力deviceとconnector関連付けを表示する
#
#   ./scripts/input-devices.sh
#
# 実;DRM実機で「absolute入力deviceが存在するか」「deviceがどの出力へ
# 関連付くか」を確認するためのread-only観測スクリプト。
# /api/state の `inputDevices` を読むだけなので、Compositorの挙動は変更しない。
#
# 表示:
#   NAME                 device名
#   SYSNAME              /dev/input/event* 相当の識別子
#   CONNECTOR            関連付いたkernel connector (未関連付けは "-")
#   ABSOLUTE             absolute motion/touchを実際に送ったか (yes/no)
#   CAPABILITIES         keyboard/pointer/touch/tabletTool/... (comma区切り)
#
# 環境変数:
#   MISTY_TOKEN  bridge token (既定 misty-ime-test-87efd17)
#   MISTY_BASE   bridge base URL (既定 http://127.0.0.1:3940)
set -u

TOKEN="${MISTY_TOKEN:-misty-ime-test-87efd17}"
BASE="${MISTY_BASE:-http://127.0.0.1:3940}"

state="$(curl -sf --max-time 5 -H "X-Misty-Token: $TOKEN" "$BASE/api/state" 2>/dev/null)" || {
    echo "FAIL: /api/state を取得できません (base=$BASE)" >&2
    exit 1
}

STATE_FILE="$(mktemp /tmp/misty-input-devices.XXXXXX.json)"
trap 'rm -f "$STATE_FILE"' EXIT
printf '%s' "$state" >"$STATE_FILE"

python3 - "$STATE_FILE" <<'PY'
import json
import sys

try:
    with open(sys.argv[1], encoding="utf-8") as fh:
        state = json.load(fh)
except Exception as exc:  # pragma: no cover - 表示用
    print(f"FAIL: /api/state のJSONを解釈できません: {exc}", file=sys.stderr)
    raise SystemExit(1)

devices = state.get("inputDevices")
if devices is None:
    print(
        "FAIL: /api/state に inputDevices がありません (DRM build?)",
        file=sys.stderr,
    )
    raise SystemExit(1)
if not devices:
    print("接続中の入力deviceはありません (headless/winit build または device 未接続)")
    raise SystemExit(0)

print(f"{len(devices)} device(s)")
for dev in devices:
    caps = ",".join(dev.get("capabilities") or []) or "-"
    print(
        f"- name={dev.get('name') or '-'} "
        f"sysname={dev.get('sysname') or '-'} "
        f"connector={dev.get('connector') or '-'} "
        f"absolute={'yes' if dev.get('absolute') else 'no'} "
        f"capabilities={caps}"
    )

absolute = [d.get("sysname") for d in devices if d.get("absolute")]
if absolute:
    print(f"absolute motion/touch を送った device: {', '.join(absolute)}")
else:
    print("absolute motion/touch を送った device はありません (実absolute入力は未検証のまま)")
PY
