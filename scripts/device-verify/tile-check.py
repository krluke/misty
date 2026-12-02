#!/usr/bin/env python3
"""カスタムタイル (E-1c) の実機計測用ヘルパ。

実機計測 (scripts/device-verify/tile-check.sh) から使う。

  tile-check.py free-rect <outputs.json> <windows.json> <output-names> <w> <h>

    指定出力 (カンマ区切り) の **全部** で窓・layer に隠れない空き位置を
    探す。出力local logical px の "x y" を返す (見つからなければ空行)。
    タイルは `background → tile → decoration → window → layer → overlay` の
    順に描画されるため、窓 (と その外周の decoration inset) と layer
    (BAR / DOCK) の上には描かれない。

  tile-check.py count <frame.ppm> <x0> <y0> <x1> <y1> <r,g,b> [tol]

    指定領域内で色に近いピクセルの数と bounding box を出す。
    機械可読な行: COUNT=n / BBOX=x,y,w,h
"""
from __future__ import annotations

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import count_color, read_ppm  # noqa: E402

# 上端の BAR (40px) と下端の DOCK (48px) は layer なのでタイルより前面。
LAYER_TOP = 40
LAYER_BOTTOM = 48
# 左端の VEIL (40px) も layer。
LAYER_LEFT = 40
# 窓装飾 (E-1b) の既定 inset。装飾もタイルより前面。
DECO_INSET = 32
# 端の余裕。
EDGE = 8


def _blocked(outputs: list[dict], windows: list[dict], name: str) -> list[tuple[int, int, int, int]]:
    """出力local logical px で、タイルが隠れる矩形の一覧を返す。"""
    out = next((o for o in outputs if o.get("name") == name), None)
    if out is None:
        return []
    ox, oy = int(out.get("x") or 0), int(out.get("y") or 0)
    ow, oh = int(out.get("w") or 0), int(out.get("h") or 0)
    blocked = [
        # BAR (上端) と DOCK (下端) は layer。
        (0, 0, ow, LAYER_TOP),
        (0, max(0, oh - LAYER_BOTTOM), ow, oh),
        # 左端の VEIL も layer。
        (0, 0, min(LAYER_LEFT, ow), oh),
    ]
    for win in windows:
        if win.get("output") != name:
            continue
        if win.get("hidden") or win.get("minimized"):
            continue
        wx = int(win.get("x") or 0) - ox - DECO_INSET
        wy = int(win.get("y") or 0) - oy - DECO_INSET
        ww = int(win.get("w") or 0) + DECO_INSET * 2
        wh = int(win.get("h") or 0) + DECO_INSET * 2
        blocked.append((wx, wy, wx + ww, wy + wh))
    return blocked


def _free_at(blocked: list[tuple[int, int, int, int]], x: int, y: int, w: int, h: int) -> bool:
    for x0, y0, x1, y1 in blocked:
        if x < x1 and x + w > x0 and y < y1 and y + h > y0:
            return False
    return True


def cmd_free_rect(argv: list[str]) -> int:
    if len(argv) < 5:
        print(__doc__, file=sys.stderr)
        return 2
    outputs = json.loads(open(argv[0], encoding="utf-8").read())
    windows = json.loads(open(argv[1], encoding="utf-8").read())
    names = [n for n in argv[2].split(",") if n]
    need_w, need_h = int(argv[3]), int(argv[4])

    blocked_all = []
    size = None
    for name in names:
        blocked = _blocked(outputs, windows, name)
        blocked_all.append(blocked)
        out = next((o for o in outputs if o.get("name") == name), None)
        if out is None:
            print("", end="")
            return 1
        size = (int(out.get("w") or 0), int(out.get("h") or 0))
    if size is None:
        print("", end="")
        return 1
    out_w, out_h = size

    y = LAYER_TOP + EDGE
    while y + need_h <= out_h - LAYER_BOTTOM - EDGE:
        x = EDGE
        while x + need_w <= out_w - EDGE:
            if all(_free_at(b, x, y, need_w, need_h) for b in blocked_all):
                print(f"{x} {y}")
                return 0
            x += 5
        y += 5
    print("", end="")
    return 1


def cmd_count(argv: list[str]) -> int:
    if len(argv) < 5:
        print(__doc__, file=sys.stderr)
        return 2
    path = argv[0]
    x0, y0, x1, y1 = (int(v) for v in argv[1:5])
    rgb = tuple(int(v) for v in argv[5].split(","))
    tol = int(argv[6]) if len(argv) > 6 else 18
    try:
        width, height, pixels = read_ppm(path)
    except Exception as exc:  # pragma: no cover - 補助
        print(f"ERROR: {exc}")
        return 1
    count, bbox = count_color(
        width, pixels, x0, y0, min(x1, width), min(y1, height), rgb, tol
    )
    print(f"file={path}")
    print(f"  region=({x0},{y0})-({x1},{y1}) color={rgb} tol={tol}")
    print(f"  matching pixels = {count}")
    if bbox:
        print(f"  bbox = {bbox}")
    print(f"COUNT={count}")
    print(f"BBOX={bbox[0]},{bbox[1]},{bbox[2]},{bbox[3]}" if bbox else "BBOX=")
    return 0


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    cmd = sys.argv[1]
    rest = sys.argv[2:]
    if cmd == "free-rect":
        return cmd_free_rect(rest)
    if cmd == "count":
        return cmd_count(rest)
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
