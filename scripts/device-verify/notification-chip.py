#!/usr/bin/env python3
"""通知 (E-5) の toast の位置と色を読み出す。

実機計測 (scripts/device-verify/notification-check.sh) 用。

通知は出力の **右下** に段積みする (既定 360x64 logical px、margin 16、
gap 8)。toast の左端に 4px のアクセントバー (var(--misty-accent)) がある
ので、その位置をサンプルすれば:

  - 通知が画面に出ているか (アクセントバーがある)
  - 出力のどこに出ているか (bbox)
  - テーマのアクセント色が変わったか (色)

を客観的に判定できる。

  notification-chip.py <frame.ppm> <width> <height> [scale]

出力:
  ACCENT_RGB=r,g,b      アクセントバーの色
  ACCENT_COUNT=n        アクセント色に近いピクセルの数 (右下象限のみ)
  ACCENT_BBOX=x,y,w,h   アクセント色に近いピクセルの bounding box (右下象限)
  PANEL_RGB=r,g,b       通知のパネル部分の色
  BOTTOM_EDGE=n         出力の下端から通知までの距離 (px)
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm import count_color, pixel, read_ppm  # noqa: E402

# 既定のアクセント色 (テーマ既定 #5b6cff)。
DEFAULT_ACCENT = (0x5B, 0x6C, 0xFF)
# 既定の panel 色 (テーマ既定 #16202e)。
DEFAULT_PANEL = (0x16, 0x20, 0x2E)
# 判定の許容差。
ACCENT_TOL = 18
PANEL_TOL = 18


def main() -> int:
    if len(sys.argv) < 4:
        print(__doc__, file=sys.stderr)
        return 2
    path = sys.argv[1]
    out_w = int(sys.argv[2])
    out_h = int(sys.argv[3])
    scale = float(sys.argv[4]) if len(sys.argv) >= 5 else 1.0
    try:
        width, height, pixels = read_ppm(path)
    except Exception as exc:  # pragma: no cover - 補助
        print(f"ERROR: {exc}")
        return 1
    if (width, height) != (out_w, out_h):
        print(f"ERROR: {path} is {width}x{height}, expected {out_w}x{out_h}")
        return 1

    # 通知は出力の右下 (margin 16) に 360x64 で出る。
    margin = int(round(16 * scale))
    notif_w = int(round(360 * scale))
    notif_h = int(round(64 * scale))
    notif_x = out_w - margin - notif_w
    notif_y = out_h - margin - notif_h

    # アクセントバーは border 1px + padding 14px の位置、縦は中央。
    accent_x = notif_x + int(round(15 * scale))
    accent_y = notif_y + int(round(32 * scale))
    accent = pixel(width, pixels, accent_x, accent_y)

    # パネル部分 (テキストの無い右側)。
    panel_x = notif_x + int(round(300 * scale))
    panel_y = notif_y + int(round(8 * scale))
    panel = pixel(width, pixels, panel_x, panel_y)

    # 通知の位置の客観測定。BAR の #theme-chip も同じアクセント色なので、
    # 探索領域は **右下象限** (BARより下・画面中央より右) に限定する。
    search_x0 = width // 2
    search_y0 = 100  # BAR (上端40px) より下
    count, bbox = count_color(
        width,
        pixels,
        search_x0,
        search_y0,
        width,
        height,
        DEFAULT_ACCENT,
        ACCENT_TOL,
    )

    print(f"file={path}")
    print(f"  expected rect = ({notif_x},{notif_y}) {notif_w}x{notif_h}")
    print(
        f"  accent({accent_x},{accent_y}) = #{accent[0]:02x}{accent[1]:02x}{accent[2]:02x} {accent}"
    )
    print(
        f"  panel({panel_x},{panel_y}) = #{panel[0]:02x}{panel[1]:02x}{panel[2]:02x} {panel}"
    )
    print(f"  accent-colored pixels = {count}")
    if bbox:
        print(f"  accent bbox = {bbox}")
    print(f"  bottom edge = {out_h - (notif_y + notif_h)} (margin {margin})")
    print(f"  search region = ({search_x0},{search_y0}) .. ({width},{height})")

    # 機械可読な行 (シェラ側はこの行だけを読む)。
    print(f"ACCENT_RGB={accent[0]},{accent[1]},{accent[2]}")
    print(f"ACCENT_COUNT={count}")
    print(f"ACCENT_BBOX={bbox[0]},{bbox[1]},{bbox[2]},{bbox[3]}" if bbox else "ACCENT_BBOX=")
    print(f"PANEL_RGB={panel[0]},{panel[1]},{panel[2]}")
    print(f"BOTTOM_EDGE={out_h - (notif_y + notif_h)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
