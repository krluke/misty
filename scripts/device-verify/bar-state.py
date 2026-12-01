#!/usr/bin/env python3
"""BAR 右端 (#deco-state) のテキスト描画を客観計測する。

#deco-state は margin-left:auto で BAR の右端に配置され、色は #9fe8c0。
その色に近いピクセルの個数と bbox を出す。BAR は global layer なので
両出力に同じ内容が出る。出力だけを指定した DOM 操作では、対象出力
だけが変化し他出力は不変であるべき (その差で検証する)。

  bar-state.py <frame.ppm> [x0 x1]
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import BAR_STATE_COLOR, BAR_STATE_TOL, count_color, read_ppm  # noqa: E402


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    path = sys.argv[1]
    if len(sys.argv) >= 4:
        x0, x1 = int(sys.argv[2]), int(sys.argv[3])
    else:
        x0, x1 = 1500, 1920

    width, height, pixels = read_ppm(path)
    count, box = count_color(
        width, pixels, x0, 0, x1, min(40, height), BAR_STATE_COLOR, BAR_STATE_TOL
    )
    print(f"file={path}")
    if count:
        print(f"  deco-state pixels={count} bbox=({box[0]},{box[1]})-"
              f"({box[0] + box[2] - 1},{box[1] + box[3] - 1})")
    else:
        print("  deco-state pixels=0 (not found)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
