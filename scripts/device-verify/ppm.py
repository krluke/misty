#!/usr/bin/env python3
"""実機計測用の共有ヘルパ (PPM 読み出しとピクセル走査)。

`grim -t ppm` が出力する P6 (binary PPM) を読み、矩形領域の統計や
色带的走査を行う。点数え上げたいものはすべてこのモジュールの上に
実装する (読み込み parsers が分散すると色定義がずれるため)。
"""
from __future__ import annotations

import sys

# compositor の clear color (0.05, 0.06, 0.12) * 255。
# 部分damageの座標がずれると、この色が透けて「点滅」になる。
CLEAR = (13, 15, 31)
CLEAR_TOL = 3

# 装飾 ring の色。config の `__misty_on_decoration` が返す frame の
# border-color と一致する。
RING_COLORS = {
    (58, 90, 138): "inactive-blue #3a5a8a",
    (255, 138, 61): "active-orange #ff8a3d",
    (74, 208, 122): "hover-green #4ad07a",
}

# BAR の `#deco-state` の文字色。
BAR_STATE_COLOR = (0x9F, 0xE8, 0xC0)
BAR_STATE_TOL = 24


def read_ppm(path: str) -> tuple[int, int, bytes]:
    """P6 PPM を読み、(width, height, RGB bytes) を返す。"""
    with open(path, "rb") as fh:
        data = fh.read()
    if not data.startswith(b"P6"):
        raise ValueError(f"{path}: not a P6 PPM")
    fields: list[int] = []
    idx = 2
    while len(fields) < 3:
        while data[idx:idx + 1].isspace():
            idx += 1
        if data[idx:idx + 1] == b"#":
            while data[idx:idx + 1] != b"\n":
                idx += 1
            continue
        start = idx
        while idx < len(data) and not data[idx:idx + 1].isspace():
            idx += 1
        fields.append(int(data[start:idx]))
    idx += 1  # maxval の後に来る改行を消費
    width, height, _ = fields
    expected = width * height * 3
    pixels = data[idx:idx + expected]
    if len(pixels) != expected:
        raise ValueError(f"{path}: truncated pixel data")
    return width, height, pixels


def pixel(width: int, pixels: bytes, x: int, y: int) -> tuple[int, int, int]:
    offset = (y * width + x) * 3
    return (pixels[offset], pixels[offset + 1], pixels[offset + 2])


def near(color: tuple[int, int, int], target: tuple[int, int, int], tol: int) -> bool:
    return (
        abs(color[0] - target[0]) <= tol
        and abs(color[1] - target[1]) <= tol
        and abs(color[2] - target[2]) <= tol
    )


def count_color(
    width: int,
    pixels: bytes,
    x0: int,
    y0: int,
    x1: int,
    y1: int,
    target: tuple[int, int, int],
    tol: int,
) -> tuple[int, tuple[int, int, int, int] | None]:
    """矩形内で target に近いピクセルの個数と bounding box を返す。

    bbox は (x, y, width, height)。1ピクセルも無ければ None。
    """
    count = 0
    minx, miny, maxx, maxy = x1, y1, x0, y0
    for y in range(max(0, y0), y1):
        base = y * width * 3
        for x in range(max(0, x0), x1):
            offset = base + x * 3
            color = (pixels[offset], pixels[offset + 1], pixels[offset + 2])
            if near(color, target, tol):
                count += 1
                minx = min(minx, x)
                miny = min(miny, y)
                maxx = max(maxx, x)
                maxy = max(maxy, y)
    if count == 0:
        return 0, None
    return count, (minx, miny, maxx - minx + 1, maxy - miny + 1)


def runs_of(
    width: int,
    pixels: bytes,
    axis: str,
    position: int,
    start: int,
    end: int,
) -> list[tuple[str, int, int]]:
    """走査線を連続区間 (tag, 始, 終) にまとめる。

    axis は "x" (水平走査) か "y" (垂直走査)。tag は ring 色名、
    "bg" (clear color)、"other(r,g,b)" のいずれか。
    """
    out: list[tuple[str, int, int]] = []
    current: list | None = None

    def tag_at(index: int) -> str:
        if axis == "x":
            color = pixel(width, pixels, index, position)
        else:
            color = pixel(width, pixels, position, index)
        if color in RING_COLORS:
            return RING_COLORS[color]
        if color == CLEAR:
            return "bg"
        return f"other{color}"

    for index in range(start, end):
        tag = tag_at(index)
        if current and current[0] == tag and current[2] == index - 1:
            current[2] = index
        else:
            if current:
                out.append((current[0], current[1], current[2]))
            current = [tag, index, index]
    if current:
        out.append((current[0], current[1], current[2]))
    return out


def main() -> int:  # pragma: no cover - 補助
    print(__doc__)
    return 0


if __name__ == "__main__":
    sys.exit(main())
