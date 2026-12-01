#!/usr/bin/env python3
"""部分damageの誤描画 (背景色パッチ) を検出する。

DRM backend の部分更新フレームで damage 座標がずれると、client の
部分更新フレームで「ウィンドウ内の一部が clear 色のまま残る /
内容が別位置へ二重描画される」症状が出る (clear → 要素を誤位置で
描画 → clear 領域が背景色のまま残る)。

このスクリプトは各フレームについて:
  - 指定領域内で clear 色 (compositor の clear color) に近いピクセルの
    個数と bounding box を求める
  - 全フレームの分布 (modal / max) を報告する

さらに領域上部 (STRIP 行) は「部分damageが起きる位置」なので、
別に集計して strip 内の clear ピクセルも出す。

使い方:
  clear-patch.py <dir> [x0 y0 x1 y1] [strip_h]
"""
from __future__ import annotations

import os
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import CLEAR, CLEAR_TOL, count_color, read_ppm  # noqa: E402


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    outdir = sys.argv[1]
    if len(sys.argv) >= 6:
        x0, y0, x1, y1 = (int(v) for v in sys.argv[2:6])
    else:
        x0, y0, x1, y1 = 120, 120, 912, 960
    strip_h = int(sys.argv[6]) if len(sys.argv) >= 7 else 32

    files = sorted(
        (f for f in os.listdir(outdir) if f.startswith("frame-") and f.endswith(".ppm")),
        key=lambda f: int(f.split("-")[1].split(".")[0]),
    )
    if not files:
        print("no frames")
        return 1

    counts: list[tuple[str, int, tuple[int, int, int, int] | None]] = []
    strips: list[tuple[str, int]] = []
    for name in files:
        width, _height, pixels = read_ppm(os.path.join(outdir, name))
        n, box = count_color(width, pixels, x0, y0, x1, y1, CLEAR, CLEAR_TOL)
        counts.append((name, n, box))
        ns, _ = count_color(
            width, pixels, x0, y0, x1, min(y0 + strip_h, y1), CLEAR, CLEAR_TOL
        )
        strips.append((name, ns))

    total = sum(n for _, n, _ in counts)
    modal = Counter(n for _, n, _ in counts).most_common(1)[0]
    modal_s = Counter(n for _, n in strips).most_common(1)[0]
    print(f"frames={len(files)} region=({x0},{y0})-({x1},{y1}) clear={CLEAR}+-{CLEAR_TOL}")
    print(
        f"  window: clear-pixel count modal={modal[0]} (x{modal[1]}) "
        f"max={max(n for _, n, _ in counts)} total={total}"
    )
    print(
        f"  top {strip_h}px strip: modal={modal_s[0]} (x{modal_s[1]}) "
        f"max={max(n for _, n in strips)} "
        f"frames_with_any={sum(1 for _, n in strips if n > 0)}/{len(strips)}"
    )

    spikes = [(n, name, box) for name, n, box in counts if n > modal[0]]
    spikes.sort(reverse=True)
    for n, name, box in spikes[:10]:
        print(f"  spike {name}: {n} px bbox={box}")
    if not spikes:
        print("  no clear-color spikes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
