#!/usr/bin/env python3
"""Create a minimal uinput absolute touchscreen and emit touch events.

Used by uinput-absolute-check.sh on a real DRM device. Requires write access
to /dev/uinput (usually a udev rule or root).
"""

import argparse
import ctypes
import fcntl
import os
import struct
import time

UINPUT_IOCTL_BASE = ord("U")
UI_DEV_CREATE = 0x5501
UI_DEV_DESTROY = 0x5502
UI_DEV_SETUP = 0x405C5503
UI_ABS_SETUP = 0x401C5504
UI_SET_EVBIT = 0x40045564
UI_SET_KEYBIT = 0x40045565
UI_SET_ABSBIT = 0x40045567
UI_SET_PROPBIT = 0x4004556E

EV_SYN = 0x00
EV_KEY = 0x01
EV_ABS = 0x03
SYN_REPORT = 0
ABS_X = 0x00
ABS_Y = 0x01
BTN_TOUCH = 0x14A
INPUT_PROP_DIRECT = 0x01
BUS_USB = 0x03
UINPUT_MAX_NAME_SIZE = 80


class InputId(ctypes.Structure):
    _fields_ = [
        ("bustype", ctypes.c_uint16),
        ("vendor", ctypes.c_uint16),
        ("product", ctypes.c_uint16),
        ("version", ctypes.c_uint16),
    ]


class UinputSetup(ctypes.Structure):
    _fields_ = [
        ("id", InputId),
        ("name", ctypes.c_char * UINPUT_MAX_NAME_SIZE),
        ("ff_effects_max", ctypes.c_uint32),
    ]


class InputAbsInfo(ctypes.Structure):
    _fields_ = [
        ("value", ctypes.c_int32),
        ("minimum", ctypes.c_int32),
        ("maximum", ctypes.c_int32),
        ("fuzz", ctypes.c_int32),
        ("flat", ctypes.c_int32),
        ("resolution", ctypes.c_int32),
    ]


class UinputAbsSetup(ctypes.Structure):
    _fields_ = [
        ("code", ctypes.c_uint16),
        ("pad", ctypes.c_uint8 * 2),
        ("absinfo", InputAbsInfo),
    ]


class InputEvent(ctypes.Structure):
    _fields_ = [
        ("tv_sec", ctypes.c_long),
        ("tv_usec", ctypes.c_long),
        ("type", ctypes.c_uint16),
        ("code", ctypes.c_uint16),
        ("value", ctypes.c_int32),
    ]


def emit(fd, event_type, code, value):
    now = time.time()
    event = InputEvent(
        int(now),
        int((now - int(now)) * 1_000_000),
        event_type,
        code,
        value,
    )
    os.write(fd, ctypes.string_at(ctypes.pointer(event), ctypes.sizeof(event)))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--name", default="misty-uinput-absolute")
    parser.add_argument("--x", type=float, default=0.5)
    parser.add_argument("--y", type=float, default=0.5)
    parser.add_argument("--hold", type=float, default=6.0)
    args = parser.parse_args()

    fd = os.open("/dev/uinput", os.O_WRONLY | os.O_NONBLOCK)
    try:
        fcntl.ioctl(fd, UI_SET_EVBIT, EV_SYN)
        fcntl.ioctl(fd, UI_SET_EVBIT, EV_KEY)
        fcntl.ioctl(fd, UI_SET_EVBIT, EV_ABS)
        fcntl.ioctl(fd, UI_SET_KEYBIT, BTN_TOUCH)
        fcntl.ioctl(fd, UI_SET_ABSBIT, ABS_X)
        fcntl.ioctl(fd, UI_SET_ABSBIT, ABS_Y)
        try:
            fcntl.ioctl(fd, UI_SET_PROPBIT, INPUT_PROP_DIRECT)
        except OSError:
            pass
        for code in (ABS_X, ABS_Y):
            absinfo = InputAbsInfo(0, 0, 1000, 0, 0, 0)
            setup = UinputAbsSetup(code, (ctypes.c_uint8 * 2)(), absinfo)
            fcntl.ioctl(fd, UI_ABS_SETUP, ctypes.byref(setup))
        setup = UinputSetup()
        setup.id = InputId(BUS_USB, 0x1234, 0x5678, 1)
        setup.name = args.name.encode("utf-8")[: UINPUT_MAX_NAME_SIZE - 1]
        setup.ff_effects_max = 0
        fcntl.ioctl(fd, UI_DEV_SETUP, ctypes.byref(setup))
        fcntl.ioctl(fd, UI_DEV_CREATE)

        time.sleep(1.5)
        x = max(0, min(1000, int(args.x * 1000)))
        y = max(0, min(1000, int(args.y * 1000)))
        emit(fd, EV_ABS, ABS_X, x)
        emit(fd, EV_ABS, ABS_Y, y)
        emit(fd, EV_KEY, BTN_TOUCH, 1)
        emit(fd, EV_SYN, SYN_REPORT, 0)
        time.sleep(0.2)
        emit(fd, EV_KEY, BTN_TOUCH, 0)
        emit(fd, EV_SYN, SYN_REPORT, 0)
        time.sleep(args.hold)
    finally:
        try:
            fcntl.ioctl(fd, UI_DEV_DESTROY)
        except OSError:
            pass
        os.close(fd)


if __name__ == "__main__":
    main()
