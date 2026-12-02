#!/usr/bin/env python3
"""BAR 左端のテーマ chip (`#theme-chip`) の色を読み出す。

実機計測 (scripts/device-verify/theme-check.sh) 用。chip は BAR の先頭
(`.in` の padding 14px + 16px幅) にあり、背景色はテーマの
`--nexus-accent` なので、テーマ変更の有無を客观に判定できる。

  theme-chip.py <frame.ppm> [x y]
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import pixel, read_ppm  # noqa: E402

# chip の既定位置 (BAR 上端帯 / 16x16 / 左端から 14px)。
DEFAULT_X = 20
DEFAULT_Y = 20


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    path = sys.argv[1]
    x = int(sys.argv[2]) if len(sys.argv) >= 3 else DEFAULT_X
    y = int(sys.argv[3]) if len(sys.argv) >= 4 else DEFAULT_Y
    try:
        width, _height, pixels = read_ppm(path)
    except Exception as exc:  # pragma: no cover - 補助
        print(f"ERROR: {exc}")
        return 1
    if x >= width or y < 0:
        print(f"ERROR: {path} is too small for ({x},{y})")
        return 1
    color = pixel(width, pixels, x, y)
    print(f"file={path}")
    print(f"  chip({x},{y}) = #{color[0]:02x}{color[1]:02x}{color[2]:02x} {color}")
    # 機械可読な行 (シェラ側はこの行だけを読む)。
    print(f"RGB={color[0]},{color[1]},{color[2]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
