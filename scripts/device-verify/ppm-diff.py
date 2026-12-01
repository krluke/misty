#!/usr/bin/env python3
"""2つの PPM を比較して差分の範囲と数を出す。

  ppm-diff.py <a.ppm> <b.ppm> [x0 y0 x1 y1]

領域を指定しない場合は画面全体を比較する。差分が「client が更新した
文字領域だけ」に限定されていることは、ring や背景が变动していない
 (=点滅していない) ことの客観的な証拠になる。
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import read_ppm  # noqa: E402


def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__, file=sys.stderr)
        return 2
    a_path, b_path = sys.argv[1], sys.argv[2]
    if len(sys.argv) >= 7:
        x0, y0, x1, y1 = (int(v) for v in sys.argv[3:7])
    else:
        x0 = y0 = x1 = y1 = None

    wa, ha, da = read_ppm(a_path)
    wb, hb, db = read_ppm(b_path)
    if (wa, ha) != (wb, hb):
        print(f"size mismatch: {wa}x{ha} vs {wb}x{hb}")
        return 2
    if x0 is None:
        x0, y0, x1, y1 = 0, 0, wa, ha

    diff = 0
    minx, miny, maxx, maxy = x1, y1, x0, y0
    samples: list[tuple[int, int, tuple[int, int, int], tuple[int, int, int]]] = []
    for y in range(max(0, y0), min(y1, ha)):
        base = y * wa * 3
        for x in range(max(0, x0), min(x1, wa)):
            i = base + x * 3
            if da[i:i + 3] != db[i:i + 3]:
                diff += 1
                minx, miny = min(minx, x), min(miny, y)
                maxx, maxy = max(maxx, x), max(maxy, y)
                if len(samples) < 8:
                    samples.append(
                        (x, y, tuple(da[i:i + 3]), tuple(db[i:i + 3]))
                    )
    area = (x1 - x0) * (y1 - y0)
    print(f"region=({x0},{y0})-({x1},{y1}) diff_px={diff} ({100.0 * diff / max(area, 1):.3f}%)")
    if diff:
        print(f"  diff bbox=({minx},{miny})-({maxx},{maxy})")
        for x, y, a, b in samples:
            print(f"  {x},{y}: a={a} b={b}")
    else:
        print("  no diff")
    return 0


if __name__ == "__main__":
    sys.exit(main())
