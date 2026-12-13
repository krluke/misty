#!/usr/bin/env python3
"""X11 ウィンドウを単色で塗りつぶしてマップする (X11 コアプロトコルのみ)。

XWayland に対して "クライアント描画内容 = 指定色で埋まったバッファ" を
確実にコミットさせるための回帰テスト用ヘルパ。libX11 は不要。

Usage:
    x11-solid-window.py <display-number> [xauthority] <x> <y> <w> <h> [title]

ウィンドウ背景を白 (WhitePixel) で塗りつぶし、タイトルを設定してマップする。
XWayland はマップ時に wl_surface へ白バッファをコミットするため、
コンポジタ側で grim 等によりキャプチャすれば窓全体が白く描画されるはず。
"""
import json
import os
import socket
import struct
import sys
import time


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
    """Minimal X11 core protocol client (setup + create/map window)."""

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

    def _request(self, opcode, data=b""):
        self.sock.sendall(
            struct.pack("<BBH", opcode, 0, 1 + len(data) // 4) + data
        )
        return self._read_reply()

    def intern_atom(self, name):
        # opcode 16 = InternAtom
        raw = name.encode("latin1")
        payload = struct.pack("<I", len(raw)) + raw + b"\0" * pad4(len(raw))
        head, _body = self._request(16, payload)
        (atom,) = struct.unpack_from("<I", head, 8)
        return atom

    def change_property(self, window, property_, type_, format_, mode, data):
        # opcode 18 = ChangeProperty
        # value mask / data follows header; format_ is 8-bit unit count
        payload = struct.pack("<IIBB", window, property_, type_, format_, mode)
        payload += data
        pad = pad4(len(payload))
        if pad:
            payload += b"\0" * pad
        self._request(18, payload)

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
        self.screens = []
        for _ in range(self.num_screens):
            root, cmap, white, black, _masks = struct.unpack_from("<IIIII", body, off)
            off += 20
            width, height, mm_w, mm_h, _min, _max = struct.unpack_from(
                "<HHHHHH", body, off
            )
            off += 12
            self.screens.append(
                {
                    "root": root,
                    "white": white,
                    "black": black,
                    "width": width,
                    "height": height,
                    "mm_width": mm_w,
                    "mm_height": mm_h,
                }
            )

    def create_simple_window(self, x, y, w, h, background):
        screen = self.screens[0]
        root = screen["root"]
        wid = self._alloc_id()
        # opcode 1 = CreateWindow; value mask CWBackPixel (1<<1 = 0x2)
        payload = struct.pack(
            "<IIIIHHHHIIII",
            wid, root, x, y, w, h, 0,  # border_width=0
            1,  # class: InputOutput
            0,  # visual (copy from parent)
            0x00000002,  # value mask: CWBackPixel
            background,
        )
        self._request(1, payload)
        return wid

    def _alloc_id(self):
        # 動的リソースID割り当てを省略し、衝突しにくい固定IDを使う。
        return 0x01000001

    def map_window(self, wid):
        # opcode 14 = MapWindow
        self._request(14, struct.pack("<I", wid))

    def flush(self):
        try:
            self.sock.sendall(b"")
        except OSError:
            pass


def main():
    if len(sys.argv) < 7:
        print(
            "usage: x11-solid-window.py <display> [xauthority] <x> <y> <w> <h>",
            file=sys.stderr,
        )
        return 2
    display_num = int(sys.argv[1])
    xauthority = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else ""
    x = int(sys.argv[3])
    y = int(sys.argv[4])
    w = int(sys.argv[5])
    h = int(sys.argv[6])
    title = sys.argv[7].encode("utf-8") if len(sys.argv) > 7 else b""

    try:
        conn = XConnection(display_num, xauthority)
    except (OSError, XError) as error:
        print(json.dumps({"error": str(error)}))
        return 1

    white = conn.screens[0]["white"]
    wid = conn.create_simple_window(x, y, w, h, white)
    if title:
        utf8 = conn.intern_atom("UTF8_STRING")
        net_wm_name = conn.intern_atom("_NET_WM_NAME")
        conn.change_property(net_wm_name, utf8, 8, 0, title)
    conn.map_window(wid)

    # MapNotify を待ってウィンドウが実在化するのを確実にする。
    deadline = time.time() + 3.0
    mapped = False
    conn.sock.settimeout(0.2)
    while time.time() < deadline:
        try:
            head = conn._recv(32)
        except socket.timeout:
            continue
        except OSError:
            break
        kind = head[0]
        if kind == 0:
            # X error; 無視
            continue
        if kind == 1:
            # 先行リクエストへの返信; 読み飛ばす
            (extra,) = struct.unpack_from("<I", head, 4)
            try:
                conn._recv(extra * 4)
            except OSError:
                break
            continue
        # イベント
        if head[0] == 19:  # MapNotify
            mapped = True
            break

    conn.flush()
    result = {
        "window": wid,
        "mapped": mapped,
        "x": x,
        "y": y,
        "w": w,
        "h": h,
        "white": white,
    }
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
