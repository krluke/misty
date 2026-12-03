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

が成り立つので、背景色によらず accent を取り出せる。

**差分の解析は通知ゾーン矩形の近傍 (SEARCH_MARGIN) に限定する。**
画面全体を比較すると、窓の内容が repaint した差分が混ざって判定が
ぶれるため (実機で一度この事象があった)。枠の位置・形・色は
近傍だけで完結して判定できるので、遠い所の変化は情報として出すだけ。

  zone-frame.py <off.ppm> <on.ppm> <out_w> <out_h> [scale]

出力:
  ZONE_RECT=x,y,w,h     期待する通知ゾーン矩形 (物理px)
  DIFF_COUNT=n          通知ゾーン近傍の差分ピクセルの数
  DIFF_BBOX=x,y,w,h     近傍の差分ピクセルの bounding box
  INTERIOR_DIFF=n       矩形を3px内側にinsetした領域の差分数 (角の
                         anti-aliasing だけ数えるので 0 にならない)
  TOP_DIFF=n / BOTTOM_DIFF=n / LEFT_DIFF=n / RIGHT_DIFF=n
                         枠の上端・下端・左端・右端の行/列の差分数
  OUTSIDE_DIFF=n        近傍のうち通知ゾーン矩形の外側の差分数
  SCREEN_DIFF=n         画面全体の差分数 (情報。窓の repaint 等を含む)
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
# 差分を解析する領域 (通知ゾーン矩形の周囲何pxまで見るか)。
# ここを絞るのは、窓の repaint などの無関係な差分が混ざらないように
# するため。
SEARCH_MARGIN = 4
# 内側の inset (角の anti-aliasing を数えないための余裕)。
INTERIOR_INSET = 3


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

    # 探索領域 (通知ゾーン近傍)。
    sx0 = max(0, zx - SEARCH_MARGIN)
    sy0 = max(0, zy - SEARCH_MARGIN)
    sx1 = min(width, zx + zone_w + SEARCH_MARGIN)
    sy1 = min(height, zy + zone_h + SEARCH_MARGIN)

    screen_diff = 0
    count = 0
    minx, miny, maxx, maxy = sx1, sy1, sx0 - 1, sy0 - 1
    rec_sum = [0.0, 0.0, 0.0]
    rec_n = 0
    interior = 0
    outside = 0
    top = bottom = left = right = 0

    for y in range(height):
        row = y * width
        near = sy0 <= y < sy1
        for x in range(width):
            o = (row + x) * 3
            if (
                off[o] == on[o]
                and off[o + 1] == on[o + 1]
                and off[o + 2] == on[o + 2]
            ):
                continue
            screen_diff += 1
            if not near or not (sx0 <= x < sx1):
                continue
            count += 1
            if x < minx:
                minx = x
            if x > maxx:
                maxx = x
            if y < miny:
                miny = y
            if y > maxy:
                maxy = y
            inx = zx <= x < zx + zone_w
            iny = zy <= y < zy + zone_h
            if not (inx and iny):
                outside += 1
                continue
            for c in range(3):
                rec_sum[c] += off[o + c] + (on[o + c] - off[o + c]) / ZONE_ALPHA
            rec_n += 1
            if (
                zx + INTERIOR_INSET <= x < zx + zone_w - INTERIOR_INSET
                and zy + INTERIOR_INSET <= y < zy + zone_h - INTERIOR_INSET
            ):
                interior += 1
            if y == zy:
                top += 1
            elif y == zy + zone_h - 1:
                bottom += 1
            if x == zx:
                left += 1
            elif x == zx + zone_w - 1:
                right += 1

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
    print(f"  search region = ({sx0},{sy0}) .. ({sx1},{sy1})")
    print(f"  diff pixels (near zone) = {count}")
    if count:
        print(f"  diff bbox = ({minx},{miny}) {maxx - minx + 1}x{maxy - miny + 1}")
    print(f"  interior diff (inset {INTERIOR_INSET}px) = {interior}")
    print(f"  frame edges: top={top} bottom={bottom} left={left} right={right}")
    print(f"  outside diff (near zone) = {outside}")
    print(f"  screen diff (whole output, informational) = {screen_diff}")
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
    print(f"SCREEN_DIFF={screen_diff}")
    print(f"RECOVERED_RGB={recovered[0]},{recovered[1]},{recovered[2]}")
    print(f"RECOVERED_OK={rec_ok}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
