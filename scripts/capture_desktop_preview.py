#!/usr/bin/env python3
"""Capture a screenshot of a page with headless Chrome over CDP.

Used for the MyPulse desktop UI preview harness (scripts/desktop_preview.py):
drives the real frontend assets in Chromium and saves a PNG after optional JS
interactions (`--eval`). Stdlib only.
"""
from __future__ import annotations

import argparse
import base64
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

CHROME_CANDIDATES = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
]


def free_port() -> int:
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class WS:
    def __init__(self, url: str):
        assert url.startswith("ws://")
        hostport, path = url[5:].split("/", 1)
        host, port = hostport.split(":")
        self.sock = socket.create_connection((host, int(port)), timeout=30)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (
            f"GET /{path} HTTP/1.1\r\nHost: {hostport}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            buf += self.sock.recv(4096)
        head, self._pending = buf.split(b"\r\n\r\n", 1)
        if b" 101 " not in head.split(b"\r\n")[0]:
            raise RuntimeError("websocket handshake failed: " + head.decode(errors="replace"))

    def _read_exact(self, n: int) -> bytes:
        data = self._pending[:n]
        self._pending = self._pending[n:]
        while len(data) < n:
            chunk = self.sock.recv(n - len(data))
            if not chunk:
                raise RuntimeError("websocket closed")
            data += chunk
        return data

    def send(self, obj):
        payload = json.dumps(obj).encode()
        header = bytearray([0x81])
        n = len(payload)
        if n < 126:
            header.append(0x80 | n)
        elif n < 65536:
            header.append(0x80 | 126)
            header += struct.pack(">H", n)
        else:
            header.append(0x80 | 127)
            header += struct.pack(">Q", n)
        mask = os.urandom(4)
        header += mask
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def recv(self):
        while True:
            b1, b2 = self._read_exact(2)
            opcode = b1 & 0x0F
            ln = b2 & 0x7F
            if ln == 126:
                ln = struct.unpack(">H", self._read_exact(2))[0]
            elif ln == 127:
                ln = struct.unpack(">Q", self._read_exact(8))[0]
            if b2 & 0x80:
                mask = self._read_exact(4)
                data = bytes(b ^ mask[i % 4] for i, b in enumerate(self._read_exact(ln)))
            else:
                data = self._read_exact(ln)
            if opcode == 0x9:
                self.sock.sendall(bytes([0x8A, 0x80]) + os.urandom(4))
                continue
            if opcode == 0x8:
                raise RuntimeError("websocket closed by server")
            if opcode in (0x1, 0x2):
                return json.loads(data.decode())

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass


def cdp(ws: WS, msg_id: int, method: str, params: dict | None = None) -> dict:
    ws.send({"id": msg_id, "method": method, "params": params or {}})
    while True:
        msg = ws.recv()
        if msg.get("id") == msg_id:
            if "error" in msg:
                raise RuntimeError(f"{method}: {msg['error']}")
            return msg.get("result", {})


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--width", type=int, default=1360)
    ap.add_argument("--height", type=int, default=900)
    ap.add_argument("--scale", type=float, default=2)
    ap.add_argument("--wait", type=float, default=2.2)
    ap.add_argument("--eval", action="append", default=[], help="JS expression(s) evaluated before capture")
    ap.add_argument("--eval-wait", type=float, default=0.7)
    args = ap.parse_args()

    chrome = next((c for c in CHROME_CANDIDATES if Path(c).exists()), None)
    if not chrome:
        print("No Chromium-based browser found", file=sys.stderr)
        return 2

    port = free_port()
    profile = tempfile.mkdtemp(prefix="mypulse-shot-")
    proc = subprocess.Popen(
        [
            chrome,
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--hide-scrollbars",
            "--force-color-profile=srgb",
            f"--remote-debugging-port={port}",
            f"--user-data-dir={profile}",
            "about:blank",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        ws_url = None
        for _ in range(60):
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/json", timeout=1) as resp:
                    tabs = json.load(resp)
                page = next((t for t in tabs if t.get("type") == "page"), None)
                if page:
                    ws_url = page["webSocketDebuggerUrl"]
                    break
            except Exception:
                pass
            time.sleep(0.15)
        if not ws_url:
            raise RuntimeError("Chrome DevTools endpoint not ready")

        ws = WS(ws_url)
        mid = 1
        cdp(ws, mid, "Page.enable"); mid += 1
        cdp(ws, mid, "Runtime.enable"); mid += 1
        cdp(ws, mid, "Emulation.setDeviceMetricsOverride", {
            "width": args.width, "height": args.height, "deviceScaleFactor": args.scale, "mobile": False,
        }); mid += 1
        cdp(ws, mid, "Page.navigate", {"url": args.url}); mid += 1
        time.sleep(args.wait)
        for expr in args.eval:
            res = cdp(ws, mid, "Runtime.evaluate", {"expression": expr, "awaitPromise": True, "returnByValue": True}); mid += 1
            if res.get("exceptionDetails"):
                print("eval error:", res["exceptionDetails"].get("text"), file=sys.stderr)
            elif isinstance(res.get("result", {}).get("value"), (str, int, float, bool)):
                print("eval ->", res["result"]["value"])
            time.sleep(args.eval_wait)
        shot = cdp(ws, mid, "Page.captureScreenshot", {"format": "png", "fromSurface": True}); mid += 1
        out = Path(args.out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_bytes(base64.b64decode(shot["data"]))
        print(f"saved {out} ({out.stat().st_size} bytes)")
        ws.close()
        return 0
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
        shutil.rmtree(profile, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
