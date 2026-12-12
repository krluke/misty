#!/usr/bin/env python3
"""Probe the X11 screen geometry / DPI / XSettings of an Xwayland server.

The probe speaks the X11 core protocol directly, so it does not need any X
client library (``xprop``/``xdpyinfo`` are not always installed).

Usage:
    x11-hidpi-probe.py <display-number> [xauthority-path]

It prints a single JSON object on stdout:

    {
      "display": ":1",
      "screenPx": [1920, 1080],
      "screenMm": [254, 142],
      "dpi": [192.0, 193.18],
      "xftDpi": 192,
      "gdkWindowScalingFactor": 2
    }

``dpi`` is derived from the X screen pixel size and its physical (mm) size,
i.e. what an X11 toolkit computes for the display resolution.
"""

import json
import os
import socket
import struct
import sys


def read_auth(path, display_num):
    """Parse an .Xauthority file and return (name, data) of the cookie."""
    if not path or not os.path.exists(path):
        return b"", b""
    with open(path, "rb") as handle:
        blob = handle.read()
    off = 0
    fallback = (b"", b"")
    while off + 2 <= len(blob):
        (family,) = struct.unpack_from(">H", blob, off)
        off += 2
        fields = []
        for _ in range(4):
            if off + 2 > len(blob):
                return fallback
            (length,) = struct.unpack_from(">H", blob, off)
            off += 2
            if off + length > len(blob):
                return fallback
            fields.append(blob[off:off + length])
            off += length
        _addr, number, name, data = fields
        if name == b"MIT-MAGIC-COOKIE-1":
            if number == str(display_num).encode() or family == 256:
                return name, data
            fallback = (name, data)
    return fallback


def pad4(length):
    return (4 - (length % 4)) % 4


class XError(Exception):
    pass


class XConnection:
    """Minimal X11 core protocol client (setup + a few requests)."""

    def __init__(self, display_num, xauthority):
        self.display_num = display_num
        name, data = read_auth(xauthority, display_num)
        self.auth_name = name
        self.auth_data = data

        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(5)
        self.sock.connect("/tmp/.X11-unix/X%d" % display_num)

        setup = struct.pack(
            "<BBHHHHH", 0x6C, 0, 11, 0, len(name), len(data), 0
        )
        setup += name + b"\0" * pad4(len(name))
        setup += data + b"\0" * pad4(len(data))
        self.sock.sendall(setup)

        head = self._recv(8)
        status = head[0]
        (extra_words,) = struct.unpack_from("<H", head, 6)
        body = self._recv(extra_words * 4)
        if status != 1:
            reason_len = head[1]
            raise XError(
                "setup failed: status=%d reason=%r"
                % (status, body[:reason_len].decode("latin1", "replace"))
            )
        self._parse_setup(body)

    # -- low level -------------------------------------------------------

    def _recv(self, count):
        buf = b""
        while len(buf) < count:
            chunk = self.sock.recv(count - len(buf))
            if not chunk:
                raise XError("connection closed by X server")
            buf += chunk
        return buf

    def _read_reply(self):
        while True:
            head = self._recv(32)
            kind = head[0]
            if kind == 0:
                raise XError(
                    "X error reply: code=%d major=%d minor=%d"
                    % (head[1], head[10], struct.unpack_from("<H", head, 8)[0])
                )
            if kind == 1:
                (extra,) = struct.unpack_from("<I", head, 4)
                return head, self._recv(extra * 4)
            # An event arrived before the reply; the probe does not subscribe
            # to any event, so they can safely be ignored.

    def _request(self, opcode, data=b""):
        # The X11 request length counts 4-byte units and includes the
        # 4-byte request header.
        self.sock.sendall(
            struct.pack("<BBH", opcode, 0, 1 + len(data) // 4) + data
        )
        return self._read_reply()

    # -- setup -----------------------------------------------------------

    def _parse_setup(self, body):
        off = 0
        _release, _rid_base, _rid_mask, _motion = struct.unpack_from("<IIII", body, off)
        off += 16
        vendor_len, _max_req = struct.unpack_from("<HH", body, off)
        off += 4
        self.num_screens = body[off]
        self.num_formats = body[off + 1]
        off += 8
        off += 4
        self.vendor = body[off:off + vendor_len].decode("latin1")
        off += vendor_len + pad4(vendor_len)
        off += self.num_formats * 8

        screens = []
        for _ in range(self.num_screens):
            root, _cmap, _white, _black, _masks = struct.unpack_from("<IIIII", body, off)
            off += 20
            width, height, mm_w, mm_h, _min, _max = struct.unpack_from(
                "<HHHHHH", body, off
            )
            off += 12
            _root_visual, = struct.unpack_from("<I", body, off)
            off += 4
            _backing, _saves, depth, n_depths = struct.unpack_from("<BBBB", body, off)
            off += 4
            for _d in range(n_depths):
                # Xorg writes DEPTH as depth(1) pad(1) nvisuals(2) pad(4).
                n_vis, = struct.unpack_from("<H", body, off + 2)
                off += 8
                off += n_vis * 24
            screens.append(
                {
                    "root": root,
                    "width": width,
                    "height": height,
                    "mm_width": mm_w,
                    "mm_height": mm_h,
                    "depth": depth,
                }
            )
        self.screens = screens

    # -- requests --------------------------------------------------------

    def intern_atom(self, name):
        raw = name.encode("latin1")
        payload = struct.pack("<I", len(raw)) + raw + b"\0" * pad4(len(raw))
        head, _body = self._request(16, payload)
        atom, = struct.unpack_from("<I", head, 8)
        return atom

    def get_selection_owner(self, selection):
        head, _body = self._request(23, struct.pack("<I", selection))
        owner, = struct.unpack_from("<I", head, 8)
        return owner

    def get_property(self, window, prop, length_words=16384):
        payload = struct.pack("<IIIII", window, prop, 0, 0, length_words)
        head, body = self._request(20, payload)
        fmt = head[1]
        (bytes_after,) = struct.unpack_from("<I", head, 12)
        (value_len,) = struct.unpack_from("<I", head, 16)
        if fmt != 8:
            raise XError("unexpected property format: %d" % fmt)
        if value_len > len(body):
            value_len = len(body)
        return body[:value_len]


def parse_xsettings(data):
    """Parse the XSETTINGS `SETTINGS` property payload."""
    result = {}
    if len(data) < 12:
        return result
    byte_order = data[0]
    endian = "<" if byte_order == 0 else ">"
    (count,) = struct.unpack_from(endian + "I", data, 8)
    off = 12
    for _ in range(count):
        if off + 4 > len(data):
            break
        value_type = data[off]
        (name_len,) = struct.unpack_from("<H", data, off + 2)
        off += 4
        if off + name_len > len(data):
            break
        name = data[off:off + name_len].decode("latin1")
        off += name_len + pad4(name_len)
        if off + 4 > len(data):
            break
        off += 4  # last-changed serial
        if value_type == 0:
            value, = struct.unpack_from(endian + "i", data, off)
            off += 4
        elif value_type == 1:
            (length,) = struct.unpack_from(endian + "I", data, off)
            off += 4
            value = data[off:off + length].decode("latin1")
            off += length + pad4(length)
        elif value_type == 2:
            value = list(struct.unpack_from(endian + "4H", data, off))
            off += 8
        else:
            break
        result[name] = value
    return result


def main():
    if len(sys.argv) < 2:
        print("usage: x11-hidpi-probe.py <display-number> [xauthority]", file=sys.stderr)
        return 2
    display_num = int(sys.argv[1])
    xauthority = sys.argv[2] if len(sys.argv) > 2 else os.environ.get("XAUTHORITY", "")

    try:
        conn = XConnection(display_num, xauthority)
    except (OSError, XError) as error:
        print(json.dumps({"error": str(error)}))
        return 1

    screen = conn.screens[0]
    dpi_x = screen["width"] * 25.4 / screen["mm_width"] if screen["mm_width"] else 0.0
    dpi_y = screen["height"] * 25.4 / screen["mm_height"] if screen["mm_height"] else 0.0

    report = {
        "display": ":%d" % display_num,
        "screenPx": [screen["width"], screen["height"]],
        "screenMm": [screen["mm_width"], screen["mm_height"]],
        "dpi": [round(dpi_x, 2), round(dpi_y, 2)],
        "root": screen["root"],
        "depth": screen["depth"],
    }

    # XSettings (_XSETTINGS_S0 selection owner -> _XSETTINGS_SETTINGS property)
    try:
        selection = conn.intern_atom("_XSETTINGS_S0")
        owner = conn.get_selection_owner(selection)
        if owner:
            prop = conn.intern_atom("_XSETTINGS_SETTINGS")
            settings = parse_xsettings(conn.get_property(owner, prop))
            report["xsettings"] = settings
            # DPI 系は 1024 分の 1 dpi 単位 (Xft/DPI, Gdk/UnscaledDPI)。
            # 読みやすいように素の dpi へ換算して出す。
            if "Xft/DPI" in settings:
                report["xftDpiRaw"] = settings["Xft/DPI"]
                report["xftDpi"] = round(settings["Xft/DPI"] / 1024.0, 2)
            if "Gdk/UnscaledDPI" in settings:
                report["gdkUnscaledDpiRaw"] = settings["Gdk/UnscaledDPI"]
                report["gdkUnscaledDpi"] = round(
                    settings["Gdk/UnscaledDPI"] / 1024.0, 2
                )
            if "Gdk/WindowScalingFactor" in settings:
                report["gdkWindowScalingFactor"] = settings["Gdk/WindowScalingFactor"]
        else:
            report["xsettings"] = {}
    except (OSError, XError) as error:
        report["xsettingsError"] = str(error)

    print(json.dumps(report))
    return 0


if __name__ == "__main__":
    sys.exit(main())
