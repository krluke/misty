#!/usr/bin/env bash
# 実機のスペックを読み取り専用で収集する。lspci が無くても動く (sysfs ベース)。
# DRMブリングアップ前の Go/No-Go 判定に使う。
set -u

echo "== model =="
cat /sys/class/dmi/id/product_name 2>/dev/null
cat /sys/class/dmi/id/product_version 2>/dev/null

echo "== cpu =="
lscpu 2>/dev/null | grep -E 'Model name|^Flags' | cut -c1-200

echo "== gpu (sysfs) =="
for c in /sys/class/drm/card[0-9]; do
    [ -e "$c" ] || continue
    echo "$(basename "$c")"
    cat "$c/device/uevent" 2>/dev/null | grep -E 'DRIVER|PCI_ID|PCI_SUBSYS_ID'
done

echo "== boot =="
if [ -d /sys/firmware/efi ]; then echo UEFI; else echo BIOS; fi

echo "== kernel =="
uname -r

echo "== dri =="
ls -l /dev/dri 2>/dev/null

echo "== connectors =="
for c in /sys/class/drm/card*-*; do
    [ -e "$c" ] || continue
    echo "$(basename "$c"): $(cat "$c/status" 2>/dev/null)"
done

echo "== modes =="
cat /sys/class/drm/card*-*/modes 2>/dev/null | head -5

echo "== mem =="
free -h

echo "== disk =="
lsblk -o NAME,SIZE,MODEL

echo "== net =="
ip -br a 2>/dev/null
