#!/usr/bin/env python3
"""Capture screenshots of the MyPulse dashboard with headless Chrome (CDP, stdlib only).

The dashboard keeps an SSE connection open, so `chrome --screenshot` never
finishes loading; this helper drives Chrome through the DevTools protocol
instead, waits for the page to render, optionally switches tabs and captures
PNG screenshots.

Usage:
  python3 scripts/capture_dashboard.py --url http://127.0.0.1:8788/dashboard \
      --out-dir docs/verification/screenshots [--tabs members,projects,activity]
"""

from __future__ import annotations

import argparse
import base64
import http.client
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


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


class WS:
    def __init__(self, url):
        assert url.startswith("ws://")
        rest = url[5:]
        hostport, path = rest.split("/", 1)
        path = "/" + path
        host, port = hostport.split(":")
        self.sock = socket.create_connection((host, int(port)), timeout=15)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (
            f"GET {path} HTTP/1.1\r\nHost: {hostport}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("websocket handshake closed")
            buf += chunk
        head, self._pending = buf.split(b"\r\n\r\n", 1)
        if b" 101 " not in head.split(b"\r\n")[0]:
            raise RuntimeError("websocket handshake failed: " + head.decode(errors="replace"))

    def _read_exact(self, n):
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
            if opcode == 0x9:  # ping -> pong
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


def cdp(ws, msg_id, method, params=None):
    ws.send({"id": msg_id, "method": method, "params": params or {}})
    while True:
        msg = ws.recv()
        if msg.get("id") == msg_id:
            if "error" in msg:
                raise RuntimeError(f"{method}: {msg['error']}")
            return msg.get("result", {})


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", required=True)
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--tabs", default="members,projects,activity")
    ap.add_argument("--prefix", default="dashboard")
    ap.add_argument("--width", type=int, default=1440)
    ap.add_argument("--height", type=int, default=1100)
    ap.add_argument("--settle", type=float, default=2.5)
    args = ap.parse_args()

    chrome = next((c for c in CHROME_CANDIDATES if Path(c).exists()), None)
    if not chrome:
        print("No Chromium-based browser found", file=sys.stderr)
        return 2
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    profile = tempfile.mkdtemp(prefix="mypulse-shot-")
    port = free_port()
    cmd = [
        chrome, "--headless=new", "--disable-gpu", "--no-sandbox", "--no-first-run",
        "--disable-extensions", "--hide-scrollbars", f"--user-data-dir={profile}",
        f"--remote-debugging-port={port}", f"--window-size={args.width},{args.height}",
        args.url,
    ]
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    ws = None
    saved = []
    try:
        target = None
        deadline = time.time() + 15
        while time.time() < deadline:
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=1) as r:
                    targets = json.load(r)
                target = next((t for t in targets if t.get("type") == "page" and "webSocketDebuggerUrl" in t), None)
                if target:
                    break
            except Exception:
                pass
            time.sleep(0.2)
        if not target:
            print("Chrome DevTools target not available", file=sys.stderr)
            return 1
        ws = WS(target["webSocketDebuggerUrl"])
        cdp(ws, 1, "Page.enable")
        time.sleep(args.settle)
        msg_id = 10
        for tab in [t.strip() for t in args.tabs.split(",") if t.strip()]:
            msg_id += 1
            cdp(ws, msg_id, "Runtime.evaluate", {
                "expression": f"(() => {{ const b = document.querySelector('.tab[data-view=\"{tab}\"]'); if (b) b.click(); return !!b; }})()",
                "returnByValue": True,
            })
            time.sleep(1.8)
            msg_id += 1
            res = cdp(ws, msg_id, "Page.captureScreenshot", {"format": "png", "captureBeyondViewport": False})
            path = out_dir / f"{args.prefix}_{tab}.png"
            path.write_bytes(base64.b64decode(res["data"]))
            saved.append(str(path))
            print("saved", path)
        # page diagnostics
        msg_id += 1
        diag = cdp(ws, msg_id, "Runtime.evaluate", {
            "expression": "JSON.stringify({title: document.title, lang: document.documentElement.lang, tabs: [...document.querySelectorAll('.tab')].map(t => ({view: t.dataset.view, text: t.textContent.trim()})), members: document.querySelectorAll('#view-members .block').length, bodyText: document.body.innerText.slice(0, 500)})",
            "returnByValue": True,
        })
        print("PAGE:", diag.get("result", {}).get("value"))
    finally:
        if ws:
            ws.close()
        try:
            proc.terminate()
            proc.wait(timeout=5)
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass
        shutil.rmtree(profile, ignore_errors=True)
    return 0 if saved else 1


if __name__ == "__main__":
    sys.exit(main())
