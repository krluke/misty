#!/usr/bin/env python3
"""通知ゾーン枠 (通知ゾーン表示) の実ピクセル差分を読む。

実機計測 (scripts/device-verify/notification-zone-check.sh) 用。

通知ゾーン表示は「通知 toast と同じ場所 (出力の右下 360x64, margin 16)」に
1px の角丸枠をaccent色で低アルファ (72/255) で描く。枠は Rust 側の
tiny_skia 生成なので、**通知が無い出力でも** 常設する。

判定は「枠を消したフレーム」と「枠を出したフレーム」の差分で行う。
背景が何色でも:

  on  = accent * a + bg * (1 - a)     (a = 72/255)
  off = bg
  ⇒   off + (on - off) / a = accent

が成り立つので、背景色 Essa不由に accent を取り出せる。

  zone-frame.py <off.ppm> <on.ppm> <out_w> <out_h> [scale]

出力:
  ZONE_RECT=x,y,w,h     期待する通知ゾーン矩形 (物理px)
  DIFF_COUNT=n          差分ピクセルの総数
  DIFF_BBOX=x,y,w,h     差分ピクセルの bounding box
  INTERIOR_DIFF=n       矩形を3px内側にinsetした領域の差分数 (0が正)
  TOP_DIFF=n / BOTTOM_DIFF=n / LEFT_DIFF=n / RIGHT_DIFF=n
                         枠の上端・下端・左端・右端の行/列の差分数
  OUTSIDE_DIFF=n        期待矩形の外側 (余裕2px) の差分数 (0が正)
  RECOVERED_RGB=r,g,b   差分から復元した枠の色 (accent のはず)
  RECOVERED_OK=0|1      復元色が accent に近いか
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import read_ppm  # noqa: E402

# 通知ゾーン枠の不透明度 (src/notification.rs の ZONE_ALPHA)。
ZONE_ALPHA = 72 / 255.0
# テーマ既定のアクセント色 (#5b6cff)。
DEFAULT_ACCENT = (0x5B, 0x6C, 0xFF)
# 復元色の許容差 (premultiplied 丸めと背景の量子化を考慮)。
RECOVERED_TOL = 46


def main() -> int:
    if len(sys.argv) < 5:
        print(__doc__, file=sys.stderr)
        return 2
    off_path, on_path = sys.argv[1], sys.argv[2]
    out_w, out_h = int(sys.argv[3]), int(sys.argv[4])
    scale = float(sys.argv[5]) if len(sys.argv) >= 6 else 1.0
    try:
        width, height, off = read_ppm(off_path)
        width2, height2, on = read_ppm(on_path)
    except Exception as exc:
        print(f"ERROR: {exc}")
        return 1
    if (width, height) != (out_w, out_h) or (width2, height2) != (out_w, out_h):
        print(
            f"ERROR: size mismatch off={width}x{height} on={width2}x{height2} "
            f"expected {out_w}x{out_h}"
        )
        return 1

    # 通知ゾーン矩形 (出力の右下、margin 16、360x64)。
    margin = int(round(16 * scale))
    zone_w = int(round(360 * scale))
    zone_h = int(round(64 * scale))
    zx = out_w - margin - zone_w
    zy = out_h - margin - zone_h
    if zx < 0 or zy < 0:
        print("ERROR: the output is too small for the notification zone")
        return 1

    total = width * height
    diff = bytearray(total)
    count = 0
    minx, miny, maxx, maxy = width, height, -1, -1
    rec_sum = [0.0, 0.0, 0.0]
    rec_n = 0
    for i in range(total):
        o = i * 3
        if off[o] != on[o] or off[o + 1] != on[o + 1] or off[o + 2] != on[o + 2]:
            diff[i] = 1
            count += 1
            y, x = divmod(i, width)
            if x < minx:
                minx = x
            if x > maxx:
                maxx = x
            if y < miny:
                miny = y
            if y > maxy:
                maxy = y
            for c in range(3):
                rec_sum[c] += off[o + c] + (on[o + c] - off[o + c]) / ZONE_ALPHA
            rec_n += 1

    interior = 0
    outside = 0
    top = bottom = left = right = 0
    inset = 3
    for y in range(height):
        row = y * width
        for x in range(width):
            if not diff[row + x]:
                continue
            inx = zx <= x < zx + zone_w
            iny = zy <= y < zy + zone_h
            if inx and iny:
                if zx + inset <= x < zx + zone_w - inset and zy + inset <= y < zy + zone_h - inset:
                    interior += 1
                if y == zy:
                    top += 1
                elif y == zy + zone_h - 1:
                    bottom += 1
                if x == zx:
                    left += 1
                elif x == zx + zone_w - 1:
                    right += 1
            # 期待矩形の外側 (余裕2px) も差分があれば «別の変化» なので数える。
            if not (zx - 2 <= x <= zx + zone_w + 1 and zy - 2 <= y <= zy + zone_h + 1):
                outside += 1

    recovered = (
        tuple(int(round(v / rec_n)) for v in rec_sum) if rec_n else (0, 0, 0)
    )
    rec_ok = (
        1
        if rec_n
        and all(
            abs(recovered[c] - DEFAULT_ACCENT[c]) <= RECOVERED_TOL for c in range(3)
        )
        else 0
    )

    print(f"off={off_path}")
    print(f"on={on_path}")
    print(f"  expected zone rect = ({zx},{zy}) {zone_w}x{zone_h}")
    print(f"  diff pixels = {count}")
    if count:
        print(f"  diff bbox = ({minx},{miny}) {maxx - minx + 1}x{maxy - miny + 1}")
    print(f"  interior diff (inset {inset}px) = {interior}")
    print(f"  frame edges: top={top} bottom={bottom} left={left} right={right}")
    print(f"  outside diff = {outside}")
    print(
        "  recovered color = "
        f"#{recovered[0]:02x}{recovered[1]:02x}{recovered[2]:02x} {recovered}"
    )

    print(f"ZONE_RECT={zx},{zy},{zone_w},{zone_h}")
    print(f"DIFF_COUNT={count}")
    print(f"DIFF_BBOX={minx},{miny},{maxx - minx + 1},{maxy - miny + 1}" if count else "DIFF_BBOX=")
    print(f"INTERIOR_DIFF={interior}")
    print(f"TOP_DIFF={top}")
    print(f"BOTTOM_DIFF={bottom}")
    print(f"LEFT_DIFF={left}")
    print(f"RIGHT_DIFF={right}")
    print(f"OUTSIDE_DIFF={outside}")
    print(f"RECOVERED_RGB={recovered[0]},{recovered[1]},{recovered[2]}")
    print(f"RECOVERED_OK={rec_ok}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
