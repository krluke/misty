#!/usr/bin/env python3
"""装飾 ring の幾何を客観計測する。

- window の左右/上下で ring 帯 (色) の内外端を走査する
- ring が窓の縁に接しているか (隙間 pixel の有無)
- 2窓の ring が重ならないか (間の背景 pixel)
- BAR (上端) / VEIL (左端) の帯

usage: ring-geometry.py <frame.ppm> <windows.json>
"""
from __future__ import annotations

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import CLEAR, pixel, read_ppm, runs_of  # noqa: E402


def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__, file=sys.stderr)
        return 2
    ppm_path, winjson = sys.argv[1], sys.argv[2]
    width, height, pixels = read_ppm(ppm_path)
    with open(winjson, encoding="utf-8") as fh:
        wins = json.load(fh)

    print(f"# frame={ppm_path} size={width}x{height}")
    for win in sorted(wins, key=lambda x: x["x"]):
        x, y = win["x"], win["y"]
        ww, wh = win["w"], win["h"]
        midy = y + wh // 2
        midx = x + ww // 2
        print(
            f"\n## win id={win['id']} app={win.get('appId')} "
            f"active={win.get('active')} rect=({x},{y})-({x + ww},{y + wh})"
        )
        print(f"  horizontal scan y={midy} x={x - 48}..{x + ww + 48}:")
        for tag, a, b in runs_of(
            width, pixels, "x", midy, max(0, x - 48), min(width, x + ww + 48)
        ):
            print(f"    [{a:4d}..{b:4d}] {tag}")
        print(f"  vertical scan x={midx} y={y - 48}..{y + wh + 48}:")
        for tag, a, b in runs_of(
            width, pixels, "y", midx, max(0, y - 48), min(height, y + wh + 48)
        ):
            print(f"    [{a:4d}..{b:4d}] {tag}")

    print("\n## global bands")
    print("  top rows (x=800):")
    for yy in range(0, 60):
        print(f"    y={yy:3d} {pixel(width, pixels, 800, yy)}")

    print("\n## legend")
    print(f"  bg = clear color {CLEAR} (gap / overlap の判定に使う)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
