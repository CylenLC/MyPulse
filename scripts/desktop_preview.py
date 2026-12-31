#!/usr/bin/env python3
"""Browser preview harness for the MyPulse desktop UI.

Serves the *real* Tauri frontend assets (crates/mypulse-desktop/ui) with a
small shim that emulates the `window.__TAURI__` IPC surface against a live
MyPulse server and the local agent home. Used only for fast visual iteration
and documentation screenshots when OS-level window capture is unavailable.

The production app never loads this file; it talks to the Rust commands.

Usage:
  python3 scripts/desktop_preview.py [--port 4173] [--server http://127.0.0.1:8788] \
      [--agent-home .demo-team/alice] [--wallpaper-dark path --wallpaper-light path]
"""
from __future__ import annotations

import argparse
import copy
import json
import os
import re
import subprocess
import sys
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UI_DIR = ROOT / "crates" / "mypulse-desktop" / "ui"

ARGS = None
STATE = {"settings": {}, "prefs": {}}


def upstream(path: str) -> bytes:
    url = ARGS.server.rstrip("/") + path
    req = urllib.request.Request(url, headers={"Accept": "application/json"})
    token = ARGS.dashboard_token
    if token:
        req.add_header("Authorization", "Bearer " + token)
    with urllib.request.urlopen(req, timeout=8) as resp:
        return resp.read()


def agent_snapshot() -> dict:
    home = Path(ARGS.agent_home).expanduser().resolve()
    config_path = home / "config.toml"
    cfg = {}
    if config_path.exists():
        try:
            raw = tomllib.loads(config_path.read_text())
            cfg = raw
        except Exception:
            cfg = {}
    status = None
    try:
        out = subprocess.run(
            [ARGS.cli, "--home", str(home), "--json", "status"],
            capture_output=True, text=True, timeout=4,
        )
        if out.returncode == 0:
            status = json.loads(out.stdout)
    except Exception:
        status = None
    creds = {"present": False}
    cred_file = home / "credentials.json"
    if cred_file.exists():
        try:
            c = json.loads(cred_file.read_text())
            creds = {
                "present": True,
                "member": c.get("member"),
                "device_id": c.get("device_id"),
                "server_url": c.get("server_url"),
                "registered_at": c.get("registered_at"),
            }
        except Exception:
            pass
    config = None
    if cfg:
        config = {
            "server_url": cfg.get("server", {}).get("url", ""),
            "device_name": cfg.get("device", {}).get("name", ""),
            "roots": cfg.get("discovery", {}).get("roots", []),
            "exclude": cfg.get("discovery", {}).get("exclude", []),
            "auto_scan_home": cfg.get("discovery", {}).get("auto_scan_home", False),
            "share_file_paths": cfg.get("privacy", {}).get("share_file_paths", True),
            "share_objectives": cfg.get("privacy", {}).get("share_objectives", True),
            "share_summaries": cfg.get("privacy", {}).get("share_summaries", True),
            "default_visibility": cfg.get("sharing", {}).get("default_visibility", "team"),
            "max_depth": cfg.get("discovery", {}).get("max_depth", 6),
            "watch_debounce_seconds": cfg.get("watcher", {}).get("debounce_seconds", 2),
            "flush_window_seconds": cfg.get("sync", {}).get("flush_window_seconds", 3),
            "heartbeat_seconds": cfg.get("sync", {}).get("heartbeat_seconds", 60),
        }
    log_path = home / "daemon.log"
    log_tail = ""
    if log_path.exists():
        try:
            log_tail = log_path.read_text(errors="replace")[-6000:]
            log_tail = re.sub(r"\x1b\[[0-9;?]*[ -/]*[@-~]", "", log_tail)
        except Exception:
            pass
    return {
        "configured": bool(cfg),
        "home": str(home),
        "config_path": str(config_path),
        "log_path": str(log_path),
        "db_path": str(home / "mypulse.db"),
        "socket_path": str(home / "daemon.sock"),
        "running": status is not None,
        "paused": bool(status.get("paused")) if status else False,
        "status": status,
        "config": config,
        "credentials": creds,
        "service_installed": False,
        "daemon_binary": ARGS.daemon_bin,
        "log_tail": log_tail,
    }


def presence_demo(state: dict) -> dict:
    """Preview-only fixture (clearly marked in the UI via ?presence=demo) that
    exercises all five device presence states from PR #9 without touching
    production data paths: working, idle, unknown, stopped, offline."""
    data = copy.deepcopy(state)
    now = "2026-12-31T08:30:00Z"

    def device(member, base_idx, name, presence, device_id):
        m = next((x for x in data["members"] if x["member"]["name"] == member), None)
        if not m or not m.get("devices"):
            return None
        d = copy.deepcopy(m["devices"][base_idx])
        d["name"] = name
        d["device_id"] = device_id
        d["presence"] = presence
        d["online"] = presence in ("working", "idle")
        if presence in ("stopped", "offline"):
            d["last_seen_at"] = now
        return d

    for m in data["members"]:
        name = m["member"]["name"]
        if name == "Alice" and m.get("devices"):
            m["devices"][0]["presence"] = "working"
            m["devices"][0]["online"] = True
            extra = device("Alice", 0, "Alice-MacBook-Air", "stopped", "01a2cae3-84bf-74da-b663-8050c7dccf00")
            if extra:
                m["devices"].append(extra)
            m["online"] = True
        elif name == "Bob" and m.get("devices"):
            m["devices"][0]["presence"] = "idle"
            m["devices"][0]["online"] = True
            extra = device("Bob", 0, "Bob-Mac-mini", "unknown", "01a2cae3-84bf-74da-b663-8050c7dccf01")
            if extra:
                m["devices"].append(extra)
            m["online"] = True
        elif name == "Carol" and m.get("devices"):
            m["devices"][0]["presence"] = "offline"
            m["devices"][0]["online"] = False
            m["online"] = False
            m["sessions"] = []
            m["worktrees"] = []
    alice = next((x for x in data["members"] if x["member"]["name"] == "Alice"), None)
    if alice:
        template = copy.deepcopy(alice["devices"][0])
        template.update({
            "device_id": "01a2cae3-84bf-74da-b663-8050c7dccf02",
            "member_id": "mem_preview_dana",
            "name": "Dana-MacBook-Pro",
            "presence": "stopped",
            "online": False,
            "paused": False,
            "last_seen_at": now,
        })
        data["members"].append({
            "member": {"id": "mem_preview_dana", "name": "Dana", "handle": "dana"},
            "devices": [template],
            "online": False,
            "worktrees": [],
            "sessions": [],
            "last_updated_at": now,
        })
    return data


def base_settings() -> dict:
    merged = {
        "server_url": ARGS.server.rstrip("/"),
        "theme": "system",
        "glass_opacity": 0.38,
        "material": "native",
        "notifications": True,
        "onboarding_complete": True,
    }
    merged.update(STATE.get("prefs", {}))
    return merged


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):  # quieter output
        if ARGS.verbose:
            super().log_message(fmt, *args)

    def send(self, code: int, body: bytes, ctype: str, extra: dict | None = None):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def json(self, obj, code: int = 200):
        self.send(code, json.dumps(obj, ensure_ascii=False).encode("utf-8"), "application/json; charset=utf-8")

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(length) or b"{}") if length else {}
        path = urllib.parse.urlparse(self.path).path
        if path == "/__preview/prefs":
            patch = {k: v for k, v in body.items() if v is not None}
            mapping = {"glassOpacity": "glass_opacity", "onboardingComplete": "onboarding_complete"}
            for k, v in list(patch.items()):
                if k in mapping:
                    patch[mapping.pop(k)] = v
            prefs = base_settings()
            prefs.update(patch)
            STATE["prefs"] = prefs
            self.json(prefs)
        elif path == "/__preview/save_server":
            prefs = base_settings()
            prefs["server_url"] = body.get("url", prefs["server_url"])
            STATE["prefs"] = prefs
            self.json({"saved": True, "server_url": prefs["server_url"], "has_token": bool(body.get("token"))})
        elif path in ("/__preview/agent_start", "/__preview/agent_stop", "/__preview/agent_restart", "/__preview/agent_pause", "/__preview/agent_resume", "/__preview/save_discovery", "/__preview/autostart"):
            self.json(agent_snapshot())
        else:
            self.json({"ok": True})

    def do_GET(self):
        parsed = urllib.parse.urlparse(self.path)
        path = parsed.path
        query = urllib.parse.parse_qs(parsed.query)
        try:
            if path == "/__preview.js":
                self.send(200, PREVIEW_JS.encode("utf-8"), "text/javascript; charset=utf-8")
                return
            if path == "/__preview.css":
                theme = (query.get("theme") or ["dark"])[0]
                wp = (query.get("wallpaper") or ["dark"])[0]
                self.send(200, preview_css(theme, wp).encode("utf-8"), "text/css; charset=utf-8")
                return
            if path.startswith("/__wallpaper"):
                wp = (query.get("w") or ["dark"])[0]
                target = Path(ARGS.wallpaper_dark if wp == "dark" else ARGS.wallpaper_light)
                self.send(200, target.read_bytes(), "image/jpeg")
                return
            if path == "/__preview/bootstrap":
                agent = agent_snapshot()
                settings = base_settings()
                if (query.get("theme") or [""])[0] in ("dark", "light"):
                    settings["theme"] = query["theme"][0]
                if query.get("opacity"):
                    try:
                        settings["glass_opacity"] = float(query["opacity"][0])
                    except ValueError:
                        pass
                if (query.get("onboarding") or [""])[0] == "1":
                    settings["onboarding_complete"] = False
                self.json({
                    "settings": settings,
                    "agent": agent,
                    "server": {"url": settings["server_url"], "has_dashboard_token": bool(ARGS.dashboard_token)},
                    "desktop": {
                        "version": "0.1.0",
                        "platform": "macos",
                        "arch": "aarch64",
                        "autostart": False,
                        "data_dir": "/tmp/mypulse-desktop-preview",
                    },
                    "stream_generation": 1,
                })
                return
            if path == "/__preview/state":
                raw_state = json.loads(upstream("/api/v1/mypulse/state").decode("utf-8"))
                if (query.get("presence") or [""])[0] == "demo":
                    raw_state = presence_demo(raw_state)
                self.json(raw_state)
                return
            if path == "/__preview/health":
                self.send(200, upstream("/healthz"), "application/json; charset=utf-8")
                return
            if path == "/__preview/activity":
                q = urllib.parse.urlencode({k: v[0] for k, v in query.items()})
                self.send(200, upstream("/api/v1/mypulse/activity?" + q), "application/json; charset=utf-8")
                return
            if path == "/__preview/agent":
                self.json(agent_snapshot())
                return
            if path == "/__preview/logs":
                snap = agent_snapshot()
                lines = (snap.get("log_tail") or "").splitlines()[-120:]
                self.json("\n".join(lines) or "暂无日志输出。")
                return
            if path == "/__preview/me":
                self.send(200, upstream("/api/v1/mypulse/me"), "application/json; charset=utf-8")
                return
            if path == "/__preview/doctor":
                self.json({"checks": [
                    {"name": "config", "ok": True, "detail": "config.toml loaded (roots: 1)"},
                    {"name": "home_permissions", "ok": True, "detail": "mode 700"},
                    {"name": "ipc_socket", "ok": True, "detail": "mode 600"},
                    {"name": "credentials", "ok": True, "detail": "member Alice (alice)"},
                    {"name": "server", "ok": True, "detail": "http://127.0.0.1:8788 reachable"},
                    {"name": "git", "ok": True, "detail": "git 2.x"},
                ]})
                return
            if path in ("/", "/index.html"):
                html = (UI_DIR / "index.html").read_text()
                qs = parsed.query
                html = html.replace(
                    '<link rel="stylesheet" href="css/app.css" />',
                    f'<link rel="stylesheet" href="css/app.css" />\n    <link rel="stylesheet" href="/__preview.css?{qs}" />',
                )
                html = html.replace(
                    '<script src="shared/mypulse-shared.js"></script>',
                    '<script src="/__preview.js"></script>\n    <script src="shared/mypulse-shared.js"></script>',
                )
                self.send(200, html.encode("utf-8"), "text/html; charset=utf-8")
                return
            # static files under ui/
            rel = path.lstrip("/")
            if ".." in rel:
                self.send(403, b"forbidden", "text/plain")
                return
            target = UI_DIR / rel
            if target.is_file():
                ctype = {
                    ".html": "text/html; charset=utf-8",
                    ".css": "text/css; charset=utf-8",
                    ".js": "text/javascript; charset=utf-8",
                    ".svg": "image/svg+xml",
                    ".png": "image/png",
                }.get(target.suffix, "application/octet-stream")
                self.send(200, target.read_bytes(), ctype)
                return
            self.send(404, b"not found", "text/plain")
        except urllib.error.HTTPError as exc:
            self.json({"error": str(exc)}, exc.code)
        except Exception as exc:  # noqa: BLE001
            self.json({"error": str(exc)}, 500)


PREVIEW_JS = r"""
(function () {
  var listeners = {};
  function qs(name, fallback) {
    var p = new URLSearchParams(location.search);
    return p.get(name) || fallback;
  }
  function call(path, opts) {
    return fetch(path, opts).then(function (r) {
      return r.text().then(function (t) {
        var data;
        try { data = JSON.parse(t); } catch (e) { data = t; }
        if (!r.ok) throw new Error((data && data.error) || ("HTTP " + r.status));
        return data;
      });
    });
  }
  var invoke = function (cmd, args) {
    args = args || {};
    switch (cmd) {
      case "bootstrap": return call("/__preview/bootstrap" + location.search);
      case "server_state": return call("/__preview/state" + (qs("presence", "") ? "?presence=" + qs("presence", "") : ""));
      case "server_health": return call("/__preview/health");
      case "server_me": return call("/__preview/me");
      case "server_activity": return call("/__preview/activity?after=" + (args.after || 0) + "&limit=" + (args.limit || 200));
      case "agent_status": return call("/__preview/agent");
      case "agent_logs": return call("/__preview/logs");
      case "agent_start": return call("/__preview/agent_start", { method: "POST", body: "{}" });
      case "agent_stop": return call("/__preview/agent_stop", { method: "POST", body: "{}" });
      case "agent_restart": return call("/__preview/agent_restart", { method: "POST", body: "{}" });
      case "agent_pause": return call("/__preview/agent_pause", { method: "POST", body: "{}" });
      case "agent_resume": return call("/__preview/agent_resume", { method: "POST", body: "{}" });
      case "agent_doctor": return call("/__preview/doctor");
      case "agent_save_discovery": return call("/__preview/save_discovery", { method: "POST", body: "{}" });
      case "save_preferences": return call("/__preview/prefs", { method: "POST", body: JSON.stringify(args) });
      case "save_server": return call("/__preview/save_server", { method: "POST", body: JSON.stringify(args) });
      case "server_probe": return call("/__preview/health").then(function (h) {
        return call("/__preview/state").then(function (s) {
          return { ok: true, url: qs("server", "http://127.0.0.1:8788"), health: h, auth_required: !!h.dashboard_auth_required,
            has_token: true, state_ok: true, members: (s.members || []).length, repositories: (s.repositories || []).length, cursor: s.cursor };
        });
      });
      case "notify": return Promise.resolve(null);
      case "report_client": return Promise.resolve(null);
      case "show_window": return Promise.resolve(null);
      case "tray_refresh": return Promise.resolve(null);
      case "stream_start": return Promise.resolve(null);
      case "apply_material": return Promise.resolve(null);
      case "agent_set_autostart": return call("/__preview/autostart", { method: "POST", body: "{}" }).then(function () { return { enabled: !!args.enabled }; });
      case "desktop_set_autostart": return call("/__preview/autostart", { method: "POST", body: "{}" }).then(function () { return { enabled: !!args.enabled }; });
      case "agent_pick_directory": return Promise.resolve(null);
      default: return Promise.resolve(null);
    }
  };
  window.__TAURI__ = {
    core: { invoke: invoke },
    event: {
      listen: function (name, cb) {
        (listeners[name] = listeners[name] || []).push(cb);
        return Promise.resolve(function () {});
      },
    },
  };
  window.__PREVIEW_EMIT = function (name, payload) {
    (listeners[name] || []).forEach(function (cb) { cb({ payload: payload }); });
  };
  // Keep the preview live: poll real server state and feed it through the same
  // event shape the Rust SSE relay emits.
  setInterval(function () {
    call("/__preview/state" + (qs("presence", "") ? "?presence=" + qs("presence", "") : "")).then(function (state) {
      window.__PREVIEW_EMIT("mypulse://stream", { kind: "state", data: state });
    }).catch(function () {});
  }, 5000);
  window.addEventListener("load", function () {
    var frame = qs("frame", "1") === "1";
    if (frame) {
      var lights = document.createElement("div");
      lights.className = "preview-lights";
      lights.innerHTML = "<i></i><i></i><i></i>";
      document.body.appendChild(lights);
    }
  });
})();
"""


def preview_css(theme: str, wallpaper: str) -> str:
    # Simulated NSVisualEffectView: backdrop-filter blurs the desktop wallpaper
    # behind the rounded window; the app tint (design tokens) sits above it.
    backdrop = (
        "-webkit-backdrop-filter: blur(50px) saturate(1.2) brightness(0.66); backdrop-filter: blur(50px) saturate(1.2) brightness(0.66);"
        if theme == "dark"
        else "-webkit-backdrop-filter: blur(50px) saturate(0.85) brightness(1.18); backdrop-filter: blur(50px) saturate(0.85) brightness(1.18);"
    )
    return f"""
    :root {{
      --preview-wallpaper: url("/__wallpaper?w={wallpaper}");
    }}
    html {{
      background: #0b0f16 var(--preview-wallpaper) center / cover no-repeat fixed !important;
    }}
    html[data-theme="light"] {{
      background-color: #dfe7f2;
    }}
    body {{
      background: transparent !important;
      display: flex;
      align-items: center;
      justify-content: center;
    }}
    .app {{
      width: 1280px;
      height: 820px;
      border-radius: 14px;
      overflow: hidden;
      position: relative;
      {backdrop}
      box-shadow: 0 32px 80px rgba(0, 0, 0, 0.55), 0 0 0 0.5px rgba(255, 255, 255, 0.14);
      background: rgba(var(--glass-rgb), var(--glass-tint-alpha)) !important;
    }}
    html[data-theme="light"] .app {{
      box-shadow: 0 32px 80px rgba(10, 20, 35, 0.38), 0 0 0 0.5px rgba(0, 0, 0, 0.12);
    }}
    .preview-lights {{
      position: fixed;
      left: 56px;
      top: 62px;
      display: flex;
      gap: 8px;
      z-index: 999;
    }}
    .preview-lights i {{
      width: 12px;
      height: 12px;
      border-radius: 50%;
      display: block;
      box-shadow: inset 0 0 0 0.5px rgba(0, 0, 0, 0.28);
    }}
    .preview-lights i:nth-child(1) {{ background: #ff5f57; }}
    .preview-lights i:nth-child(2) {{ background: #febc2e; }}
    .preview-lights i:nth-child(3) {{ background: #28c840; }}
    .drag-strip {{ display: none; }}
    """


def main():
    global ARGS
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=4173)
    ap.add_argument("--server", default="http://127.0.0.1:8788")
    ap.add_argument("--agent-home", default=str(ROOT / ".demo-team" / "alice"))
    ap.add_argument("--cli", default=str(ROOT / "target" / "release" / "mypulse"))
    ap.add_argument("--daemon-bin", default=str(ROOT / "target" / "release" / "mypulse-daemon"))
    ap.add_argument("--wallpaper-dark", default="/tmp/wallpaper-dark.jpg")
    ap.add_argument("--wallpaper-light", default="/tmp/wallpaper-light.jpg")
    ap.add_argument("--dashboard-token", default=os.environ.get("MYPULSE_DESKTOP_DASHBOARD_TOKEN", ""))
    ap.add_argument("--verbose", action="store_true")
    ARGS = ap.parse_args()
    if not Path(ARGS.cli).exists():
        ARGS.cli = str(ROOT / "target" / "debug" / "mypulse")
    server = ThreadingHTTPServer(("127.0.0.1", ARGS.port), Handler)
    print(f"preview: http://127.0.0.1:{ARGS.port}/?theme=dark&wallpaper=dark&frame=1", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
