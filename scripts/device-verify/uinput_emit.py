#!/usr/bin/env python3
"""Create a minimal uinput absolute touchscreen or pointer and emit events.

Used by uinput-absolute-check.sh / uinput-constraint-check.sh on a real DRM
device. Requires write access to /dev/uinput (usually a udev rule or root).

Touch mode (default) creates an absolute touchscreen (BTN_TOUCH + ABS_X/Y +
INPUT_PROP_DIRECT). Pointer mode creates an absolute pointer (BTN_LEFT +
ABS_X/Y + INPUT_PROP_POINTER) used by the pointer-constraints check.
"""

import argparse
import ctypes
import fcntl
import json
import os
import time
import urllib.request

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
BTN_LEFT = 0x110
BTN_TOUCH = 0x14A
INPUT_PROP_POINTER = 0x00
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


def ioctl_struct(fd, request, struct_obj):
    # fcntl.ioctl does not accept ctypes.byref(...) as its third argument.
    # Pass the raw struct bytes instead (the kernel copies them into place).
    fcntl.ioctl(fd, request, bytes(struct_obj))


def emit_point(fd, x, y):
    emit(fd, EV_ABS, ABS_X, max(0, min(1000, int(x * 1000))))
    emit(fd, EV_ABS, ABS_Y, max(0, min(1000, int(y * 1000))))
    emit(fd, EV_SYN, SYN_REPORT, 0)


def wait_for_device_registration(args):
    """Wait until the compositor reports this uinput device as connected."""
    url = args.wait_api_url.rstrip("/") + "/api/state"
    deadline = time.time() + args.wait_timeout
    headers = {}
    if args.wait_api_token:
        headers["X-Misty-Token"] = args.wait_api_token
    while time.time() < deadline:
        try:
            request = urllib.request.Request(url, headers=headers)
            with urllib.request.urlopen(request, timeout=1.0) as response:
                data = json.loads(response.read().decode("utf-8"))
            if any(dev.get("name") == args.name for dev in data.get("inputDevices") or []):
                return True
        except Exception:
            pass
        time.sleep(0.1)
    return False


def parse_points(raw):
    points = []
    for part in raw.split(";"):
        part = part.strip()
        if not part:
            continue
        x_str, y_str = part.split(",", 1)
        points.append((float(x_str), float(y_str)))
    if not points:
        raise SystemExit("error: empty --points")
    return points


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--name", default="misty-uinput-absolute")
    parser.add_argument("--mode", choices=["touch", "pointer"], default="touch")
    parser.add_argument("--x", type=float, default=0.5)
    parser.add_argument("--y", type=float, default=0.5)
    parser.add_argument(
        "--points",
        default="",
        help="normalized 'x,y;x2,y2' sequence (default: --x/--y)",
    )
    parser.add_argument("--settle", type=float, default=1.5)
    parser.add_argument("--interval", type=float, default=1.0)
    parser.add_argument("--hold", type=float, default=6.0)
    parser.add_argument(
        "--wait-api-url",
        default="",
        help="poll /api/state until this device appears in inputDevices before emitting",
    )
    parser.add_argument("--wait-api-token", default="")
    parser.add_argument("--wait-timeout", type=float, default=10.0)
    args = parser.parse_args()

    points = parse_points(args.points) if args.points else [(args.x, args.y)]
    fd = os.open("/dev/uinput", os.O_WRONLY | os.O_NONBLOCK)
    try:
        fcntl.ioctl(fd, UI_SET_EVBIT, EV_SYN)
        fcntl.ioctl(fd, UI_SET_EVBIT, EV_KEY)
        fcntl.ioctl(fd, UI_SET_EVBIT, EV_ABS)
        if args.mode == "touch":
            fcntl.ioctl(fd, UI_SET_KEYBIT, BTN_TOUCH)
            prop = INPUT_PROP_DIRECT
        else:
            fcntl.ioctl(fd, UI_SET_KEYBIT, BTN_LEFT)
            prop = INPUT_PROP_POINTER
        fcntl.ioctl(fd, UI_SET_ABSBIT, ABS_X)
        fcntl.ioctl(fd, UI_SET_ABSBIT, ABS_Y)
        try:
            fcntl.ioctl(fd, UI_SET_PROPBIT, prop)
        except OSError:
            pass
        for code in (ABS_X, ABS_Y):
            absinfo = InputAbsInfo(0, 0, 1000, 0, 0, 0)
            setup = UinputAbsSetup(code, (ctypes.c_uint8 * 2)(), absinfo)
            ioctl_struct(fd, UI_ABS_SETUP, setup)
        setup = UinputSetup()
        setup.id = InputId(BUS_USB, 0x1234, 0x5678, 1)
        setup.name = args.name.encode("utf-8")[: UINPUT_MAX_NAME_SIZE - 1]
        setup.ff_effects_max = 0
        ioctl_struct(fd, UI_DEV_SETUP, setup)
        fcntl.ioctl(fd, UI_DEV_CREATE)

        if args.wait_api_url:
            if not wait_for_device_registration(args):
                raise SystemExit(
                    f"error: device {args.name!r} did not appear in {args.wait_api_url} "
                    f"within {args.wait_timeout:.1f}s"
                )
            time.sleep(0.2)
        else:
            time.sleep(args.settle)
        if args.mode == "touch":
            x, y = points[0]
            emit_point(fd, x, y)
            emit(fd, EV_KEY, BTN_TOUCH, 1)
            emit(fd, EV_SYN, SYN_REPORT, 0)
            time.sleep(0.2)
            emit(fd, EV_KEY, BTN_TOUCH, 0)
            emit(fd, EV_SYN, SYN_REPORT, 0)
        else:
            for index, (x, y) in enumerate(points):
                if index > 0:
                    time.sleep(args.interval)
                emit_point(fd, x, y)
        time.sleep(args.hold)
    finally:
        try:
            fcntl.ioctl(fd, UI_DEV_DESTROY)
        except OSError:
            pass
        os.close(fd)


if __name__ == "__main__":
    main()
