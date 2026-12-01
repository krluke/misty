#!/usr/bin/env python3
"""連続 PPM フレームのフレーム間差分を汇总する (busy client の部分damage確認)。

  ppm-seq-diff.py <dir> [x0 y0 x1 y1]

各隣接フレームの差分ピクセル数と bbox を集計する。差分が特定領域
(例: busy client の時刻テキスト) だけに出ていることは、部分更新が
起きており、その領域だけが正しく再描画されていることの証拠になる。
背景や ring に差分が出ているなら点滅の疑いがある。
"""
from __future__ import annotations

import glob
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import read_ppm  # noqa: E402


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    directory = sys.argv[1]
    if len(sys.argv) >= 6:
        x0, y0, x1, y1 = (int(v) for v in sys.argv[2:6])
    else:
        x0 = y0 = x1 = y1 = None

    frames = sorted(
        glob.glob(os.path.join(directory, "frame-*.ppm")),
        key=lambda p: int(os.path.basename(p).split("-")[1].split(".")[0]),
    )
    if len(frames) < 2:
        print("need at least 2 frames")
        return 1

    previous = None
    diffs: list[int] = []
    boxes: list[tuple[int, int, int, int]] = []
    for path in frames:
        width, height, data = read_ppm(path)
        if previous is not None:
            if x0 is None:
                rx0, ry0, rx1, ry1 = 0, 0, width, height
            else:
                rx0, ry0, rx1, ry1 = x0, y0, x1, y1
            n = 0
            minx, miny, maxx, maxy = rx1, ry1, rx0, ry0
            for y in range(max(0, ry0), min(ry1, height)):
                base = y * width * 3
                for x in range(max(0, rx0), min(rx1, width)):
                    i = base + x * 3
                    if previous[i:i + 3] != data[i:i + 3]:
                        n += 1
                        minx, miny = min(minx, x), min(miny, y)
                        maxx, maxy = max(maxx, x), max(maxy, y)
            diffs.append(n)
            if n:
                boxes.append((minx, miny, maxx, maxy))
        previous = data

    print(f"frames={len(frames)} pairs={len(diffs)}")
    print(f"  changed_pairs={sum(1 for n in diffs if n)}/{len(diffs)}")
    print(
        f"  diff_px min={min(diffs)} max={max(diffs)} "
        f"mean={sum(diffs) / len(diffs):.1f}"
    )
    if boxes:
        minx = min(b[0] for b in boxes)
        miny = min(b[1] for b in boxes)
        maxx = max(b[2] for b in boxes)
        maxy = max(b[3] for b in boxes)
        print(f"  union bbox=({minx},{miny})-({maxx},{maxy})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
