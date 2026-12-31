#!/usr/bin/env python3
"""Live verification for MyPulse AI coding-activity perception (development line D).

Uses the real locally installed Claude Code and Codex CLI binaries against an
isolated MyPulse server/daemon, real Git repositories and worktrees. It never
modifies the developer's ~/.claude or ~/.codex configuration: tool config
directories are isolated via CLAUDE_CONFIG_DIR / CODEX_HOME and hooks are
installed explicitly by the MyPulse CLI into those isolated directories.

Backend note:
- Claude Code runs against the model endpoint already configured in the
  developer's environment (environment variables are copied into the child
  process, never logged).
- Codex runs its real binary and real hooks against a local, scripted
  OpenAI Responses-compatible endpoint because the local ChatGPT plan's usage
  limit was exhausted during verification. No network prompt content leaves the
  machine for Codex; the verification records this explicitly.

Usage:
  python3 scripts/verify_coding_activity.py \
      [--bin-dir target/release] [--output docs/verification/coding-activity] \
      [--scenarios all|core|control|perf] [--keep] [--strict]

Exit code 0 when the harness completed; --strict returns 2 if any check fails.
"""

from __future__ import annotations

import argparse
import ctypes
import datetime as dt
import http.server
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# ---------------------------------------------------------------------------
# process sampling (macOS libproc, Linux /proc fallback)
# ---------------------------------------------------------------------------

class _ProcTaskInfo(ctypes.Structure):
    _fields_ = [
        ("virtual_size", ctypes.c_uint64),
        ("resident_size", ctypes.c_uint64),
        ("total_user", ctypes.c_uint64),
        ("total_system", ctypes.c_uint64),
        ("threads_user", ctypes.c_uint64),
        ("threads_system", ctypes.c_uint64),
        ("policy", ctypes.c_int32),
        ("faults", ctypes.c_int32),
        ("pageins", ctypes.c_int32),
        ("cow_faults", ctypes.c_int32),
        ("messages_sent", ctypes.c_int32),
        ("messages_received", ctypes.c_int32),
        ("syscalls_mach", ctypes.c_int32),
        ("syscalls_unix", ctypes.c_int32),
        ("csw", ctypes.c_int32),
        ("threadnum", ctypes.c_int32),
        ("numrunning", ctypes.c_int32),
        ("priority", ctypes.c_int32),
    ]


_libproc = None
try:
    _libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
    _libproc.proc_pidinfo.restype = ctypes.c_int
    _libproc.proc_pidinfo.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_uint64, ctypes.c_void_p, ctypes.c_int]
except OSError:
    _libproc = None


def proc_info(pid: int):
    if _libproc is not None:
        ti = _ProcTaskInfo()
        n = _libproc.proc_pidinfo(int(pid), 4, 0, ctypes.byref(ti), ctypes.sizeof(ti))
        if n == ctypes.sizeof(ti):
            return {"rss_kb": ti.resident_size // 1024, "cpu_s": (ti.total_user + ti.total_system) / 1e9}
        return None
    try:
        stat = Path(f"/proc/{pid}/stat").read_text().split()
        ticks = os.sysconf("SC_CLK_TCK")
        cpu_s = (int(stat[13]) + int(stat[14])) / ticks
        rss_pages = int(stat[23])
        return {"rss_kb": rss_pages * os.sysconf("SC_PAGE_SIZE") // 1024, "cpu_s": cpu_s}
    except Exception:
        return None


class Sampler(threading.Thread):
    def __init__(self, pid: int, interval: float = 0.5):
        super().__init__(daemon=True)
        self.pid = int(pid)
        self.interval = interval
        self._stop = threading.Event()
        self.before = None
        self.after = None
        self.rss = []
        self.t0 = None
        self.t1 = None

    def run(self):
        self.t0 = time.time()
        self.before = proc_info(self.pid)
        while not self._stop.is_set():
            info = proc_info(self.pid)
            if info:
                self.rss.append(info["rss_kb"])
            self._stop.wait(self.interval)
        self.t1 = time.time()
        self.after = proc_info(self.pid)

    def stop(self):
        self._stop.set()
        self.join(timeout=5)
        wall = max(0.001, (self.t1 or time.time()) - (self.t0 or time.time()))
        b, a = self.before, self.after
        if not b or not a:
            return {"wall_seconds": round(wall, 2), "error": "process not sampled"}
        cpu_delta = a["cpu_s"] - b["cpu_s"]
        return {
            "wall_seconds": round(wall, 2),
            "rss_kb_avg": round(sum(self.rss) / len(self.rss), 1) if self.rss else None,
            "rss_mib_avg": round(sum(self.rss) / len(self.rss) / 1024, 2) if self.rss else None,
            "cpu_seconds_delta": round(cpu_delta, 4),
            "cpu_percent": round(cpu_delta / wall * 100.0, 4),
            "samples": len(self.rss),
        }


# ---------------------------------------------------------------------------
# local scripted OpenAI Responses endpoint (for Codex)
# ---------------------------------------------------------------------------

class MockResponses(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(n)
        try:
            req = json.loads(raw or b"{}")
        except Exception:
            req = {}
        mock = self.server.mock  # type: ignore[attr-defined]
        with mock.lock:
            mock.requests.append({"path": self.path, "model": req.get("model"), "stream": req.get("stream")})
        if mock.delay:
            time.sleep(mock.delay)
        if not self.path.endswith("/responses"):
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        now = int(time.time())
        rid = "resp_mock"
        msg = {
            "id": "msg_mock",
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "OK", "annotations": []}],
        }
        base_resp = {
            "id": rid,
            "object": "response",
            "created_at": now,
            "status": "in_progress",
            "model": req.get("model", "mock-model"),
            "output": [],
            "parallel_tool_calls": True,
            "tool_choice": "auto",
            "tools": [],
        }
        events = [
            ("response.created", {"type": "response.created", "response": base_resp}),
            ("response.in_progress", {"type": "response.in_progress", "response": base_resp}),
            (
                "response.output_item.added",
                {
                    "type": "response.output_item.added",
                    "output_index": 0,
                    "item": {"id": "msg_mock", "type": "message", "status": "in_progress", "role": "assistant", "content": []},
                },
            ),
            (
                "response.content_part.added",
                {
                    "type": "response.content_part.added",
                    "item_id": "msg_mock",
                    "output_index": 0,
                    "content_index": 0,
                    "part": {"type": "output_text", "text": "", "annotations": []},
                },
            ),
            (
                "response.output_text.delta",
                {"type": "response.output_text.delta", "item_id": "msg_mock", "output_index": 0, "content_index": 0, "delta": "OK"},
            ),
            (
                "response.output_text.done",
                {"type": "response.output_text.done", "item_id": "msg_mock", "output_index": 0, "content_index": 0, "text": "OK"},
            ),
            (
                "response.content_part.done",
                {
                    "type": "response.content_part.done",
                    "item_id": "msg_mock",
                    "output_index": 0,
                    "content_index": 0,
                    "part": {"type": "output_text", "text": "OK", "annotations": []},
                },
            ),
            ("response.output_item.done", {"type": "response.output_item.done", "output_index": 0, "item": msg}),
        ]
        done = dict(base_resp)
        done["status"] = "completed"
        done["output"] = [msg]
        done["usage"] = {
            "input_tokens": 8,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens": 1,
            "output_tokens_details": {"reasoning_tokens": 0},
            "total_tokens": 9,
        }
        events.append(("response.completed", {"type": "response.completed", "response": done}))
        body = "".join(f"event: {e}\ndata: {json.dumps(d, separators=(',', ':'))}\n\n" for e, d in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class MockModel:
    def __init__(self):
        self.delay = 0.0
        self.requests = []
        self.lock = threading.Lock()
        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), MockResponses)
        self.httpd.mock = self  # type: ignore[attr-defined]
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()

    def set_delay(self, seconds: float):
        self.delay = seconds

    def close(self):
        self.httpd.shutdown()


# ---------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------

def ensure_dir(path: Path):
    if not path.exists():
        path.mkdir(parents=True)


def free_port() -> int:
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def http_json(method: str, url: str, body=None, token: str | None = None, timeout: float = 10.0):
    data = None
    headers = {"Accept": "application/json"}
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        raw = resp.read().decode()
        return resp.status, (json.loads(raw) if raw.strip().startswith(("{", "[")) else raw)


def wait_until(desc: str, cond, timeout: float = 30.0, interval: float = 0.25):
    start = time.time()
    last_err = None
    while time.time() - start < timeout:
        try:
            value = cond()
            if value:
                return value
        except Exception as e:  # noqa: BLE001
            last_err = e
        time.sleep(interval)
    raise AssertionError(f"timed out waiting for {desc}" + (f" (last error: {last_err})" if last_err else ""))


def now_iso() -> str:
    return dt.datetime.now(dt.timezone.utc).isoformat()


class ScenarioBlocked(Exception):
    """Raised by a scenario that cannot run in the current mode (e.g.
    --no-model): reported as BLOCKED, not FAIL."""


class SimProc:
    """Minimal process-like handle for `--no-model` simulated tool turns."""

    def __init__(self, thread: threading.Thread, record: dict):
        self._thread = thread
        self._record = record
        self.returncode = None

    def poll(self):
        if self._thread.is_alive():
            return None
        if self.returncode is None:
            self.returncode = 1 if self._record.get("error") else 0
        return self.returncode

    def wait(self, timeout=None):
        self._thread.join(timeout)
        if not self._thread.is_alive() and self.returncode is None:
            self.returncode = 1 if self._record.get("error") else 0
        return self.returncode


class LiveHarness:
    def __init__(self, args):
        self.args = args
        self.bin_dir = Path(args.bin_dir).resolve()
        self.mypulse = str(self.bin_dir / "mypulse")
        self.server_bin = str(self.bin_dir / "mypulse-server")
        self.mock = MockModel()
        self.work = Path(tempfile.mkdtemp(prefix="mypulse-coding-live-"))
        self.projects = self.work / "projects"
        ensure_dir(self.projects)
        self.cc_home = self.work / "claude-home"
        self.cx_home = self.work / "codex-home"
        ensure_dir(self.cc_home)
        ensure_dir(self.cx_home)
        self.home = self.work / "mypulse-home"
        self.logs = self.work / "logs"
        ensure_dir(self.logs)
        self.server_proc = None
        self.server_log = None
        self.daemon_proc = None
        self.daemon_log_handle = None
        self.env_extra = {"CLAUDE_CONFIG_DIR": str(self.cc_home), "CODEX_HOME": str(self.cx_home)}
        self.results = {
            "generated_at": now_iso(),
            "bin_dir": str(self.bin_dir),
            "workdir": str(self.work),
            "scenarios": {},
        }
        self.server_url = ""
        self.admin_token = "live-admin-token"
        self.alpha = self.projects / "alpha"
        self.alpha_wt = self.projects / "alpha-wt"
        self.beta = self.projects / "beta"
        self.seen_native_ids: set[str] = set()
        self.tools = {"claude": "", "codex": ""}
        self.no_model = bool(getattr(args, "no_model", False))

    # -- environment ------------------------------------------------------
    def base_env(self, extra: dict | None = None) -> dict:
        env = {k: v for k, v in os.environ.items() if not k.startswith("MYPULSE_")}
        env["MYPULSE_CREDENTIAL_BACKEND"] = "file"
        env.update(self.env_extra)
        env.setdefault("RUST_LOG", "info")
        if extra:
            env.update(extra)
        return env

    def claude_env(self) -> dict:
        env = self.base_env()
        # Copy the model endpoint env configured by the developer without
        # logging or persisting it.
        try:
            settings = json.loads((Path.home() / ".claude" / "settings.json").read_text())
            for k, v in (settings.get("env") or {}).items():
                env[str(k)] = str(v)
        except Exception:
            pass
        env["CLAUDE_CONFIG_DIR"] = str(self.cc_home)
        return env

    def codex_env(self) -> dict:
        return self.base_env({"CODEX_HOME": str(self.cx_home), "MOCK_API_KEY": "local-mock-key"})

    def run(self, cmd, env=None, cwd=None, timeout=120, input=None):
        return subprocess.run(
            [str(c) for c in cmd],
            env=env or self.base_env(),
            cwd=str(cwd) if cwd else None,
            capture_output=True,
            text=True,
            timeout=timeout,
            input=input,
        )

    def mp(self, *args, json_out=True, env=None, timeout=60):
        cmd = [self.mypulse, "--home", str(self.home)]
        if json_out:
            cmd.append("--json")
        cmd.extend(str(a) for a in args)
        proc = self.run(cmd, env=env or self.base_env(), timeout=timeout)
        if proc.returncode != 0:
            raise RuntimeError(f"mypulse {' '.join(map(str, args))} failed: {proc.stderr.strip()[:800]}")
        if json_out:
            out = proc.stdout.strip()
            try:
                return json.loads(out)
            except json.JSONDecodeError:
                lines = [ln for ln in out.splitlines() if ln.strip().startswith(("{", "["))]
                if lines:
                    return json.loads(lines[-1])
                raise RuntimeError(f"non-JSON output from mypulse {' '.join(map(str, args))}: {out[:400]}")
        return proc.stdout

    # -- server / daemon --------------------------------------------------
    def start_server(self):
        port = free_port()
        self.server_url = f"http://127.0.0.1:{port}"
        self.db_path = self.work / "server.db"
        self.server_log = open(self.logs / "server.log", "w")
        env = {k: v for k, v in os.environ.items() if not k.startswith("MYPULSE_")}
        self.server_proc = subprocess.Popen(
            [
                self.server_bin,
                "serve",
                "--bind",
                f"127.0.0.1:{port}",
                "--db",
                str(self.db_path),
                "--admin-token",
                self.admin_token,
            ],
            env=env,
            stdout=self.server_log,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        wait_until("server healthz", lambda: http_json("GET", self.server_url + "/healthz", timeout=2)[1], timeout=20)

    def stop_server(self):
        if self.server_proc and self.server_proc.poll() is None:
            try:
                os.killpg(self.server_proc.pid, signal.SIGTERM)
            except Exception:
                pass
            try:
                self.server_proc.wait(timeout=5)
            except Exception:
                try:
                    os.killpg(self.server_proc.pid, signal.SIGKILL)
                except Exception:
                    pass
        if self.server_log:
            self.server_log.close()

    def create_member(self):
        status, body = http_json(
            "POST",
            self.server_url + "/api/v1/mypulse/admin/members",
            {"name": "Alice", "handle": "alice"},
            token=self.admin_token,
        )
        assert status in (200, 201), body
        return body["enrollment_token"]

    def git(self, cwd, *args):
        env = dict(os.environ)
        env.update(
            {
                "GIT_AUTHOR_NAME": "Live Test",
                "GIT_AUTHOR_EMAIL": "live@example.com",
                "GIT_COMMITTER_NAME": "Live Test",
                "GIT_COMMITTER_EMAIL": "live@example.com",
            }
        )
        proc = subprocess.run(["git", *args], cwd=str(cwd), env=env, capture_output=True, text=True)
        if proc.returncode != 0:
            raise RuntimeError(f"git {' '.join(args)} failed: {proc.stderr}")
        return proc.stdout.strip()

    def init_repo(self, path: Path) -> Path:
        ensure_dir(path)
        self.git(path, "init", "-q", "-b", "main")
        (path / "README.md").write_text("# demo\n")
        ensure_dir(path / "src")
        (path / "src" / "lib.rs").write_text("pub fn demo() {}\n")
        self.git(path, "add", ".")
        self.git(path, "commit", "-q", "-m", "initial")
        return path

    def setup_repos(self):
        self.init_repo(self.alpha)
        self.git(self.alpha, "worktree", "add", "-q", "-b", "feat/auth", str(self.alpha_wt))
        self.init_repo(self.beta)

    def install_hooks(self):
        # Seed foreign settings/hooks to prove preservation.
        (self.cc_home / "settings.json").write_text(
            json.dumps(
                {
                    "model": "sonnet",
                    "permissions": {"allow": ["Read"]},
                    "hooks": {
                        "SessionStart": [{"hooks": [{"type": "command", "command": "echo keep-claude-hook"}]}]
                    },
                }
            )
        )
        (self.cx_home / "hooks.json").write_text(
            json.dumps({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo keep-codex-hook"}]}]}})
        )
        (self.cx_home / "config.toml").write_text(
            f'''model = "mock-model"
model_provider = "mock"
sandbox_mode = "read-only"
approval_policy = "never"

[model_providers.mock]
name = "mock"
base_url = "http://127.0.0.1:{self.mock.port}/v1"
env_key = "MOCK_API_KEY"
wire_api = "responses"
'''
        )
        res_claude = self.mp("hooks", "install", "claude-code", env=self.base_env())
        res_codex = self.mp("hooks", "install", "codex", env=self.base_env())
        settings = json.loads((self.cc_home / "settings.json").read_text())
        hooks = json.loads((self.cx_home / "hooks.json").read_text())
        assert settings["model"] == "sonnet" and settings["permissions"]["allow"] == ["Read"]
        assert settings["hooks"]["SessionStart"][0]["hooks"][0]["command"] == "echo keep-claude-hook"
        assert hooks["hooks"]["Stop"][0]["hooks"][0]["command"] == "echo keep-codex-hook"
        assert (self.cc_home / "settings.json.mypulse.bak").exists()
        assert (self.cx_home / "hooks.json.mypulse.bak").exists()
        st = self.mp("hooks", "status", env=self.base_env())
        ch, cx = st["hooks"]["claude"], st["hooks"]["codex"]
        assert ch["installed"] and ch["complete"] and ch["foreign_hooks"] == 1, ch
        assert cx["installed"] and cx["complete"] and cx["foreign_hooks"] == 1, cx
        return {"claude": res_claude, "codex": res_codex, "status": st}

    def hooks_install_uninstall_iso(self):
        iso = self.work / "hooks-iso"
        cc = iso / "cc"
        cx = iso / "cx"
        ensure_dir(cc)
        ensure_dir(cx)
        original_cc = {
            "theme": "light",
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo foreign"}]}]},
        }
        original_cx = {"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "echo foreign-cx"}]}]}}
        (cc / "settings.json").write_text(json.dumps(original_cc))
        (cx / "hooks.json").write_text(json.dumps(original_cx))
        env = self.base_env({"CLAUDE_CONFIG_DIR": str(cc), "CODEX_HOME": str(cx)})
        self.mp("hooks", "install", "claude-code", env=env)
        self.mp("hooks", "install", "codex", env=env)
        st = self.mp("hooks", "status", env=env)
        assert st["hooks"]["claude"]["installed"] and st["hooks"]["codex"]["installed"]
        self.mp("hooks", "uninstall", "claude-code", env=env)
        self.mp("hooks", "uninstall", "codex", env=env)
        after_cc = json.loads((cc / "settings.json").read_text())
        after_cx = json.loads((cx / "hooks.json").read_text())
        assert after_cc == original_cc, (after_cc, original_cc)
        assert after_cx == original_cx, (after_cx, original_cx)
        return {"restored_claude": True, "restored_codex": True}

    def setup_my_pulse(self):
        token = self.create_member()
        res = self.run(
            [
                self.mypulse,
                "--home",
                str(self.home),
                "init",
                "--server",
                self.server_url,
                "--token",
                token,
                "--roots",
                str(self.projects),
                "--yes",
                "--share-all",
            ],
            env=self.base_env(),
            timeout=60,
        )
        if res.returncode != 0:
            raise RuntimeError(f"init failed: {res.stderr[:1000]}")
        for key, val in [
            # Never scan the developer's home directory in verification runs:
            # only the isolated projects root may be observed.
            ("discovery.auto_scan_home", "false"),
            ("coding.poll_seconds", "2"),
            ("coding.active_window_seconds", "15"),
            ("coding.idle_after_seconds", "20"),
            ("coding.abandoned_after_seconds", "30"),
        ]:
            self.mp("config", "set", key, val, json_out=False)

    def start_daemon(self, env=None):
        log_path = self.logs / "daemon.log"
        self.daemon_log_handle = open(log_path, "a")
        self.daemon_proc = subprocess.Popen(
            [self.mypulse, "--home", str(self.home), "daemon"],
            env=env or self.base_env(),
            stdout=self.daemon_log_handle,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        wait_until(
            "daemon status running",
            lambda: self.mp("status", env=env or self.base_env(), timeout=10).get("running") is True,
            timeout=20,
        )

    def stop_daemon(self, env=None):
        try:
            self.mp("stop", env=env or self.base_env(), timeout=10)
        except Exception:
            pass
        if self.daemon_proc:
            try:
                self.daemon_proc.wait(timeout=8)
            except Exception:
                try:
                    os.killpg(self.daemon_proc.pid, signal.SIGTERM)
                except Exception:
                    pass
                try:
                    self.daemon_proc.wait(timeout=5)
                except Exception:
                    try:
                        os.killpg(self.daemon_proc.pid, signal.SIGKILL)
                    except Exception:
                        pass
            self.daemon_proc = None
        if self.daemon_log_handle:
            self.daemon_log_handle.close()
            self.daemon_log_handle = None

    def wait_discovery(self):
        wait_until(
            "discovery of 3 worktrees",
            lambda: len(self.mp("worktrees")["worktrees"]) >= 3,
            timeout=30,
        )
        wait_until(
            "coding observer first tick",
            lambda: self.mp("coding", "status")["observer"].get("last_tick_at") is not None,
            timeout=15,
        )

    # -- inspection -------------------------------------------------------
    def server_state(self) -> dict:
        return http_json("GET", self.server_url + "/api/v1/mypulse/state")[1]

    def server_sessions(self) -> list:
        return self.server_state().get("sessions", [])

    def server_activity(self) -> list:
        return http_json("GET", self.server_url + "/api/v1/mypulse/activity")[1].get("items", [])

    def flush(self):
        return self.mp("sync", "flush", timeout=25)

    def local_sessions(self):
        return self.mp("sessions", "--all")["sessions"]

    def session_by_native(self, native_id: str):
        for s in self.local_sessions():
            c = s.get("coding") or {}
            if c.get("native_session_id") == native_id:
                return s
        return None

    def local_events(self, my_session_id: str):
        db = sqlite3.connect(str(self.home / "mypulse.db"))
        try:
            rows = db.execute("SELECT event_json FROM outbox ORDER BY id").fetchall()
        finally:
            db.close()
        events = []
        for (raw,) in rows:
            try:
                ev = json.loads(raw)
            except Exception:
                continue
            if ev.get("session_id") == my_session_id:
                events.append(ev)
        return events

    def timeline_for(self, ev: dict, _events: list | None = None):
        payload = ev["payload"]
        coding = payload.get("coding") or {}
        return {
            "event_type": ev["event_type"],
            "status": payload.get("status"),
            "coding_state": coding.get("activity_state"),
            "evidence": coding.get("state_evidence"),
            "reason": coding.get("state_reason"),
            "source": coding.get("activity_source"),
            "summary": (payload.get("activity_summary") or coding.get("activity_summary")),
            "event_id": ev.get("event_id"),
        }

    def new_native_ids(self, tool: str) -> set:
        ids = set()
        for s in self.local_sessions():
            c = s.get("coding") or {}
            if c.get("tool") == tool and c.get("native_session_id"):
                ids.add(c["native_session_id"])
        return ids

    # -- real tool runners ------------------------------------------------
    def _hook(self, adapter: str, payload: dict, cwd: Path):
        """Invoke the same `mypulse hook` entry point the installed hooks use."""
        cmd = [self.mypulse, "--home", str(self.home), "hook", adapter]
        return self.run(cmd, env=self.base_env(), cwd=cwd, timeout=30, input=json.dumps(payload))

    def sim_run(self, adapter: str, cwd: Path, resume_native: str | None = None):
        """Simulate one full tool turn by feeding hook payloads directly.

        Zero model tokens: no Claude Code / Codex process is started, the
        lifecycle hooks the real tools would deliver are sent instead.
        """
        sid = resume_native or f"sim-{adapter}-{uuid.uuid4().hex[:12]}"
        src = "resume" if resume_native else "startup"
        self._hook(adapter, {"hook_event_name": "SessionStart", "session_id": sid, "cwd": str(cwd), "source": src}, cwd)
        self._hook(adapter, {"hook_event_name": "UserPromptSubmit", "session_id": sid, "cwd": str(cwd)}, cwd)
        self._hook(adapter, {"hook_event_name": "Stop", "session_id": sid, "cwd": str(cwd)}, cwd)
        self._hook(adapter, {"hook_event_name": "SessionEnd", "session_id": sid, "cwd": str(cwd), "reason": "exit"}, cwd)
        return subprocess.CompletedProcess([], 0, "OK\n", "")

    def sim_spawn(self, adapter: str, cwd: Path, hold_seconds: float) -> "SimProc":
        """Background variant of sim_run holding the session open (`hold_seconds`)
        between prompt submission and turn end."""
        record: dict = {"sid": None, "error": None}

        def worker():
            try:
                sid = f"sim-{adapter}-{uuid.uuid4().hex[:12]}"
                record["sid"] = sid
                self._hook(adapter, {"hook_event_name": "SessionStart", "session_id": sid, "cwd": str(cwd)}, cwd)
                self._hook(adapter, {"hook_event_name": "UserPromptSubmit", "session_id": sid, "cwd": str(cwd)}, cwd)
                if hold_seconds:
                    time.sleep(hold_seconds)
                self._hook(adapter, {"hook_event_name": "Stop", "session_id": sid, "cwd": str(cwd)}, cwd)
                self._hook(adapter, {"hook_event_name": "SessionEnd", "session_id": sid, "cwd": str(cwd), "reason": "exit"}, cwd)
            except Exception as e:  # noqa: BLE001 — recorded for diagnostics
                record["error"] = str(e)

        t = threading.Thread(target=worker, daemon=True)
        t.start()
        return SimProc(t, record)

    def run_claude(self, cwd: Path, prompt: str = "Reply with exactly: OK", timeout: float = 120, extra=None):
        if self.no_model:
            resume = None
            if extra and "--resume" in extra:
                idx = extra.index("--resume")
                if idx + 1 < len(extra):
                    resume = extra[idx + 1]
            return self.sim_run("claude-code", cwd, resume_native=resume)
        cmd = ["claude", "-p", prompt, "--output-format", "text"] + (extra or [])
        return self.run(cmd, env=self.claude_env(), cwd=cwd, timeout=timeout)

    def spawn_claude(self, cwd: Path, prompt: str):
        if self.no_model:
            return self.sim_spawn("claude-code", cwd, hold_seconds=4.0), None
        out = open(self.logs / f"claude-bg-{time.time_ns()}.log", "w")
        proc = subprocess.Popen(
            ["claude", "-p", prompt, "--output-format", "text"],
            cwd=str(cwd),
            env=self.claude_env(),
            stdout=out,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        return proc, out

    def run_codex(self, cwd: Path, timeout: float = 120):
        if self.no_model:
            return self.sim_run("codex", cwd)
        cmd = [
            "codex",
            "exec",
            "--dangerously-bypass-hook-trust",
            "--skip-git-repo-check",
            "--color",
            "never",
            "Reply with exactly: OK",
        ]
        return self.run(cmd, env=self.codex_env(), cwd=cwd, timeout=timeout)

    def spawn_codex(self, cwd: Path):
        if self.no_model:
            return self.sim_spawn("codex", cwd, hold_seconds=20.0), None
        out = open(self.logs / f"codex-bg-{time.time_ns()}.log", "w")
        cmd = [
            "codex",
            "exec",
            "--dangerously-bypass-hook-trust",
            "--skip-git-repo-check",
            "--color",
            "never",
            "Reply with exactly: OK",
        ]
        proc = subprocess.Popen(
            cmd,
            cwd=str(cwd),
            env=self.codex_env(),
            stdout=out,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        return proc, out

    def kill_group(self, proc):
        if not hasattr(proc, "pid"):
            # Simulated turn (--no-model): nothing to kill; wait for the worker.
            try:
                proc.wait(timeout=10)
            except Exception:
                pass
            return
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        try:
            proc.wait(timeout=5)
        except Exception:
            pass

    def _run_one(self, name: str, fn):
        started = time.time()
        checks = []

        def check(label, cond, detail=None):
            ok = bool(cond)
            checks.append({"check": label, "ok": ok, "detail": detail})
            if not ok:
                raise AssertionError(f"{name}: {label}" + (f" ({detail})" if detail else ""))

        try:
            evidence = fn(check) or {}
            status = "PASS"
        except ScenarioBlocked as e:
            status = "BLOCKED"
            evidence = {"reason": str(e)}
        except Exception as e:  # noqa: BLE001
            status = "FAIL"
            evidence = {"error": str(e)}
        self.results["scenarios"][name] = {
            "status": status,
            "duration_seconds": round(time.time() - started, 2),
            "checks": checks,
            "evidence": evidence,
        }
        print(f"[{status}] {name} ({round(time.time() - started, 2)}s)")
        if status != "PASS":
            print(f"   -> {evidence.get('error', '')[:500]}")
        return status == "PASS"

    # -- scenarios --------------------------------------------------------
    def run_all(self, selected: set):
        self.start_server()
        self.setup_repos()
        hook_install = self.install_hooks()
        self.results["hooks_install"] = hook_install
        self.results["hooks_iso_restore"] = self.hooks_install_uninstall_iso()
        self.setup_my_pulse()
        self.start_daemon()
        self.wait_discovery()
        for tool in ("claude", "codex"):
            proc = self.run([tool, "--version"], env=self.base_env(), timeout=20)
            self.tools[tool] = (proc.stdout or proc.stderr).strip().splitlines()[0] if proc.returncode == 0 else "unknown"
        self.results["versions"] = self.tools
        self.results["backend_note"] = (
            (
                "--no-model mode: NO Claude Code / Codex model tokens consumed. "
                "Tool turns are simulated by feeding the exact hook payloads the "
                "real tools deliver to the same `mypulse hook` entry point; the "
                "real-tool run (Claude Code real model turns, Codex real binary "
                "+ hooks with a local scripted endpoint) is archived in "
                "docs/verification/coding-activity/results.json. abnormal_exit "
                "requires a real process and is BLOCKED here."
            )
            if self.no_model
            else (
                "Claude Code: real installed binary against the developer's configured model endpoint. "
                "Codex: real installed binary + real hooks against a local scripted OpenAI Responses-compatible endpoint "
                "because the local ChatGPT plan hit its usage limit; no Codex conversation content was sent anywhere."
            )
        )

        # Seed tracked native ids with any pre-existing sessions.
        self.seen_native_ids = self.new_native_ids("claude-code") | self.new_native_ids("codex")

        order = [
            "claude_single",
            "claude_resume",
            "codex_single",
            "simultaneous_tools",
            "same_tool_multiple_worktrees",
            "multi_project",
            "abnormal_exit",
            "daemon_restart_recovery",
            "provider_toggle_project_switch",
            "missing_logs_incompatible_versions",
            "performance",
        ]
        runners = {
            "claude_single": self.sc_claude_single,
            "claude_resume": self.sc_claude_resume,
            "codex_single": self.sc_codex_single,
            "simultaneous_tools": self.sc_simultaneous,
            "same_tool_multiple_worktrees": self.sc_worktrees,
            "multi_project": self.sc_multi_project,
            "abnormal_exit": self.sc_abnormal_exit,
            "daemon_restart_recovery": self.sc_daemon_restart,
            "provider_toggle_project_switch": self.sc_provider_control,
            "missing_logs_incompatible_versions": self.sc_missing_incompatible,
            "performance": self.sc_performance,
        }
        core = {"claude_single", "codex_single"}
        control = {"provider_toggle_project_switch", "missing_logs_incompatible_versions", "performance"}
        for name in order:
            if selected == "all" or (selected == "core" and name in core) or (selected == "control" and name in control):
                self._run_one(name, runners[name])
                if name == "claude_single" and self.results["scenarios"][name]["status"] != "PASS":
                    # Without a working Claude Code run, later Claude-dependent
                    # scenarios are blocked rather than silently failing.
                    for dep in order[1:]:
                        if dep not in self.results["scenarios"] and dep != "codex_single":
                            self.results["scenarios"][dep] = {
                                "status": "BLOCKED",
                                "reason": "claude_single failed",
                                "checks": [],
                                "evidence": {},
                            }
                    break
        return self.results

    def sc_claude_single(self, check):
        before = self.new_native_ids("claude-code")
        proc = self.run_claude(self.alpha)
        check("claude exited 0", proc.returncode == 0, proc.stderr[-400:])
        check("claude replied OK", "OK" in proc.stdout)
        wait_until(
            "claude session persisted",
            lambda: len(self.new_native_ids("claude-code") - before) >= 1,
            timeout=15,
        )
        new_ids = sorted(self.new_native_ids("claude-code") - before)
        native = new_ids[-1]
        self.seen_native_ids.add(native)
        sess = wait_until(
            "claude session completed",
            lambda: (lambda s: s if s and s["status"] == "completed" else None)(self.session_by_native(native)),
            timeout=15,
        )
        coding = sess["coding"]
        check("tool recorded", coding["tool"] == "claude-code")
        check("state completed observed", coding["activity_state"] == "completed" and coding["state_evidence"] == "observed")
        check("state reason explicit SessionEnd", coding["state_reason"] == "hook_session_end")
        check("confidence high", coding["confidence"] == "high")
        check("activity source is official hooks", coding["activity_source"] == "claude-code.hooks")
        check("session end timestamp present", bool(sess.get("ended_at")))
        ws_alpha = next(w for w in self.mp("worktrees")["worktrees"] if w["local_path"].endswith("/alpha"))
        check("associated to alpha main worktree", sess["workspace_id"] == ws_alpha["workspace_id"], sess["workspace_id"])
        check("branch summary includes main", "main" in coding["activity_summary"], coding["activity_summary"])
        check("worktree kind recorded", coding["is_worktree"] is False)
        events = self.local_events(sess["session_id"])
        seq = [self.timeline_for(s, events) for s in events]
        reasons = [(e["event_type"], e["coding_state"], e["evidence"], e["reason"]) for e in seq if e["coding_state"]]
        check(
            "outbox shows observed start",
            any(r[1] == "active" and r[2] == "observed" and r[3] == "hook_session_start" for r in reasons)
            and any(r[0] == "session.started" for r in reasons),
            reasons,
        )
        check("outbox shows observed turn stop -> idle", any(r[1] == "idle" and r[2] == "observed" and r[3] == "hook_turn_stopped" for r in reasons), reasons)
        check("outbox shows observed completion", any(r[0] == "session.completed" and r[1] == "completed" and r[2] == "observed" for r in reasons), reasons)
        self.flush()
        server_sessions = self.server_sessions()
        ss = next((s for s in server_sessions if (s.get("coding") or {}).get("native_session_id") == native), None)
        check("server projected session", ss is not None)
        check("server state completed observed", ss["coding"]["activity_state"] == "completed" and ss["coding"]["state_evidence"] == "observed")
        check("server summary present", bool(ss["coding"].get("activity_summary")))
        activity = self.server_activity()
        check(
            "timeline has AI coding start",
            any(a.get("session_id") == sess["session_id"] and str(a.get("summary", "")).startswith("开始 AI 编码：") for a in activity),
        )
        # Privacy: prompts and absolute paths never leave the device.
        db = sqlite3.connect(str(self.db_path))
        try:
            rows = db.execute("SELECT payload_json FROM events WHERE session_id=?1", (sess["session_id"],)).fetchall()
        finally:
            db.close()
        payloads = "\n".join(r[0] for r in rows)
        check("prompt text not uploaded", "Reply with exactly" not in payloads)
        check("absolute paths not uploaded", str(self.work) not in payloads and "/Users/" not in payloads)
        summary = {
            "native_session_id": native,
            "my_session_id": sess["session_id"],
            "events_emitted_for_one_turn": len([e for e in seq if e["coding_state"]]),
            "state_sequence": reasons,
            "server_session": {
                "tool": ss["coding"]["tool"],
                "activity_state": ss["coding"]["activity_state"],
                "state_evidence": ss["coding"]["state_evidence"],
                "state_reason": ss["coding"]["state_reason"],
                "activity_source": ss["coding"]["activity_source"],
                "is_worktree": ss["coding"]["is_worktree"],
                "activity_summary": ss["coding"]["activity_summary"],
            },
        }
        self.results["claude_single"] = summary
        return summary

    def sc_claude_resume(self, check):
        native = self.results.get("claude_single", {}).get("native_session_id")
        check("previous claude session available", native is not None)
        session_id = self.results["claude_single"]["my_session_id"]
        proc = self.run_claude(self.alpha, "Reply with exactly: OK", extra=["--resume", native])
        check("claude resume exited 0", proc.returncode == 0, proc.stderr[-400:])
        wait_until(
            "resumed claude completed",
            lambda: (lambda s: s if s and s["status"] == "completed" else None)(self.session_by_native(native)),
            timeout=20,
        )
        sessions = [s for s in self.local_sessions() if (s.get("coding") or {}).get("native_session_id") == native]
        check("resume did not duplicate native session", len(sessions) == 1, len(sessions))
        check("same MyPulse session id reused", sessions[0]["session_id"] == session_id)
        events = self.local_events(session_id)
        seq = [self.timeline_for(s, events) for s in events]
        check(
            "resume hook observed",
            any(e["reason"] == "hook_session_resumed" and e["evidence"] == "observed" for e in seq),
            [e["reason"] for e in seq],
        )
        check(
            "resumed session ends observed",
            any(e["event_type"] == "session.completed" and e["coding_state"] == "completed" for e in seq),
            [e["reason"] for e in seq],
        )
        self.flush()
        server_sessions = [s for s in self.server_sessions() if (s.get("coding") or {}).get("native_session_id") == native]
        check("server keeps one session after resume", len(server_sessions) == 1, len(server_sessions))
        return {
            "native_session_id": native,
            "my_session_id": session_id,
            "resume_event_seen": True,
            "server_session_count": len(server_sessions),
        }

    def sc_codex_single(self, check):
        before = self.new_native_ids("codex")
        self.mock.set_delay(0)
        proc = self.run_codex(self.alpha)
        check("codex exited 0", proc.returncode == 0, (proc.stderr or proc.stdout)[-800:])
        wait_until("codex session persisted", lambda: len(self.new_native_ids("codex") - before) >= 1, timeout=15)
        native = sorted(self.new_native_ids("codex") - before)[-1]
        self.seen_native_ids.add(native)
        sess = wait_until(
            "codex session completed",
            lambda: (lambda s: s if s and s["status"] == "completed" else None)(self.session_by_native(native)),
            timeout=20,
        )
        coding = sess["coding"]
        check("tool recorded", coding["tool"] == "codex")
        check("observed completion via SessionEnd", coding["activity_state"] == "completed" and coding["state_evidence"] == "observed" and coding["state_reason"] == "hook_session_end")
        check("activity source is codex hooks", coding["activity_source"] == "codex.hooks")
        ws_alpha = next(w for w in self.mp("worktrees")["worktrees"] if w["local_path"].endswith("/alpha"))
        check("associated to alpha workspace", sess["workspace_id"] == ws_alpha["workspace_id"])
        check("summary mentions Codex", "Codex" in coding["activity_summary"], coding["activity_summary"])
        events = self.local_events(sess["session_id"])
        seq = [self.timeline_for(s, events) for s in events if (s["payload"].get("coding") or {}).get("activity_state")]
        reasons = [(e["event_type"], e["coding_state"], e["evidence"], e["reason"]) for e in seq]
        check(
            "codex outbox observed hook start",
            any(r[1] == "active" and r[2] == "observed" and r[3] == "hook_session_start" for r in reasons)
            and any(r[0] == "session.started" for r in reasons),
            reasons,
        )
        check("codex outbox stop idle observed", any(r[1] == "idle" and r[2] == "observed" and r[3] == "hook_turn_stopped" for r in reasons), reasons)
        check("codex outbox completed observed", any(r[0] == "session.completed" and r[1] == "completed" and r[2] == "observed" for r in reasons), reasons)
        self.flush()
        ss = next((s for s in self.server_sessions() if (s.get("coding") or {}).get("native_session_id") == native), None)
        check("server projected codex session", ss is not None and ss["coding"]["activity_state"] == "completed")
        db = sqlite3.connect(str(self.db_path))
        try:
            rows = db.execute("SELECT payload_json FROM events WHERE session_id=?1", (sess["session_id"],)).fetchall()
        finally:
            db.close()
        payloads = "\n".join(r[0] for r in rows)
        check("codex prompt/conversation not uploaded", "Reply with exactly" not in payloads and "SECRET" not in payloads)
        info = {
            "native_session_id": native,
            "my_session_id": sess["session_id"],
            "events_emitted_for_one_turn": len(reasons),
            "state_sequence": reasons,
            "activity_summary": coding["activity_summary"],
            "model_backend": "local scripted OpenAI Responses-compatible mock (real codex binary and hooks)",
        }
        self.results["codex_single"] = info
        return info

    def sc_simultaneous(self, check):
        claude_before = self.new_native_ids("claude-code")
        codex_before = self.new_native_ids("codex")
        self.mock.set_delay(15)
        codex_proc, codex_out = self.spawn_codex(self.alpha)
        try:
            wait_until(
                "codex session active before starting claude",
                lambda: any(
                    (s.get("coding") or {}).get("activity_state") == "active" and s["status"] == "active"
                    for s in self.local_sessions()
                    if (s.get("coding") or {}).get("native_session_id") in (self.new_native_ids("codex") - codex_before)
                ),
                timeout=20,
            )
            claude_proc, claude_out = self.spawn_claude(self.alpha, "Reply with exactly: OK")
            overlap = {"seen": False, "snapshot": None}

            current_c = set()
            current_x = set()

            def both_open():
                sessions = self.local_sessions()
                coding = [s for s in sessions if s.get("coding")]
                for s in coding:
                    c = s["coding"]
                    if c["tool"] == "claude-code":
                        current_c.add(c["native_session_id"])
                    elif c["tool"] == "codex":
                        current_x.add(c["native_session_id"])
                c_sessions = [s for s in coding if s["coding"]["tool"] == "claude-code" and s["coding"]["native_session_id"] in (current_c - claude_before)]
                x_sessions = [s for s in coding if s["coding"]["tool"] == "codex" and s["coding"]["native_session_id"] in (current_x - codex_before)]
                active_c = [s for s in c_sessions if s["status"] == "active"]
                active_x = [s for s in x_sessions if s["status"] == "active"]
                if active_c and active_x:
                    overlap["seen"] = True
                    overlap["snapshot"] = [
                        {
                            "tool": s["coding"]["tool"],
                            "native_session_id": s["coding"]["native_session_id"],
                            "activity_state": s["coding"]["activity_state"],
                            "state_evidence": s["coding"]["state_evidence"],
                            "workspace_id": s["workspace_id"],
                        }
                        for s in (active_c[:1] + active_x[:1])
                    ]
                    return True
                return False

            wait_until("claude and codex sessions open simultaneously", both_open, timeout=25, interval=0.15)
            claude_proc.wait(timeout=120)
            codex_proc.wait(timeout=60)
        finally:
            self.mock.set_delay(0)
            for p in (codex_proc,):
                if p.poll() is None:
                    self.kill_group(p)
        self.flush()
        sessions = self.local_sessions()
        claude_after = {s["coding"]["native_session_id"] for s in sessions if (s.get("coding") or {}).get("tool") == "claude-code"}
        codex_after = {s["coding"]["native_session_id"] for s in sessions if (s.get("coding") or {}).get("tool") == "codex"}
        c_new = [s for s in sessions if (s.get("coding") or {}).get("tool") == "claude-code" and s["coding"]["native_session_id"] in (claude_after - claude_before)]
        x_new = [s for s in sessions if (s.get("coding") or {}).get("tool") == "codex" and s["coding"]["native_session_id"] in (codex_after - codex_before)]
        check("simultaneous sessions both recorded", len(c_new) >= 1 and len(x_new) >= 1, (len(c_new), len(x_new)))
        check("overlap observed", overlap["seen"], overlap)
        c_s, x_s = c_new[-1], x_new[-1]
        check("sessions have distinct ids", c_s["session_id"] != x_s["session_id"])
        check("same workspace for both tools", c_s["workspace_id"] == x_s["workspace_id"])
        check("claude stays claude-code", c_s["coding"]["tool"] == "claude-code")
        check("codex stays codex", x_s["coding"]["tool"] == "codex")
        check("no cross-overwrite of completed state", c_s["status"] == "completed" and x_s["status"] == "completed")
        for s in (c_s, x_s):
            check(f"{s['coding']['tool']} completed observed", s["coding"]["activity_state"] == "completed" and s["coding"]["state_evidence"] == "observed")
        server_sessions = self.server_sessions()
        ids = {s["session_id"] for s in server_sessions}
        check("both projected on server", c_s["session_id"] in ids and x_s["session_id"] in ids)
        return {"overlap": overlap, "claude_session": c_s["session_id"], "codex_session": x_s["session_id"]}

    def sc_worktrees(self, check):
        before = self.new_native_ids("claude-code")
        procs = []
        for cwd in (self.alpha, self.alpha_wt):
            p, out = self.spawn_claude(cwd, "Reply with exactly: OK")
            procs.append((p, out))
        for p, _ in procs:
            p.wait(timeout=120)
            check("worktree claude exited 0", p.returncode == 0)
        wait_until("two new claude worktree sessions", lambda: len(self.new_native_ids("claude-code") - before) >= 2, timeout=20)
        self.flush()
        new_sessions = [
            s
            for s in self.local_sessions()
            if (s.get("coding") or {}).get("tool") == "claude-code" and s["coding"]["native_session_id"] in (self.new_native_ids("claude-code") - before)
        ]
        check("two sessions for two worktrees", len(new_sessions) >= 2, len(new_sessions))
        worktrees = self.mp("worktrees")["worktrees"]
        main_ws = next(w for w in worktrees if w["local_path"].endswith("/alpha"))
        wt_ws = next(w for w in worktrees if w["local_path"].endswith("/alpha-wt"))
        main_sessions = [s for s in new_sessions if s["workspace_id"] == main_ws["workspace_id"]]
        wt_sessions = [s for s in new_sessions if s["workspace_id"] == wt_ws["workspace_id"]]
        check("main worktree session associated", len(main_sessions) == 1, len(main_sessions))
        check("linked worktree session associated", len(wt_sessions) == 1, len(wt_sessions))
        m, w = main_sessions[0], wt_sessions[0]
        check("distinct session ids", m["session_id"] != w["session_id"])
        check("same logical repository", m["repository_id"] == w["repository_id"])
        check("main branch recorded", m["coding"]["is_worktree"] is False and m["coding"]["activity_summary"].find("main") >= 0)
        check(
            "linked worktree branch and kind recorded",
            w["coding"]["is_worktree"] is True and "feat/auth" in w["coding"]["activity_summary"] and "独立 worktree" in w["coding"]["activity_summary"],
            w["coding"]["activity_summary"],
        )
        server_sessions = {s["session_id"]: s for s in self.server_sessions()}
        check("worktree sessions on server with branch join", m["session_id"] in server_sessions and w["session_id"] in server_sessions)
        srv_w = server_sessions[w["session_id"]]
        srv_ws = next(x for x in self.server_state()["worktrees"] if x["workspace_id"] == srv_w["workspace_id"])
        check("server workspace branch is feat/auth", srv_ws["branch"] == "feat/auth", srv_ws["branch"])
        return {
            "main": {"session_id": m["session_id"], "branch": "main", "is_worktree": False},
            "linked": {"session_id": w["session_id"], "branch": srv_ws["branch"], "is_worktree": True},
        }

    def sc_multi_project(self, check):
        before = self.new_native_ids("claude-code")
        proc = self.run_claude(self.beta)
        check("beta claude exited 0", proc.returncode == 0)
        wait_until("beta session persisted", lambda: len(self.new_native_ids("claude-code") - before) >= 1, timeout=15)
        self.flush()
        native = sorted(self.new_native_ids("claude-code") - before)[-1]
        sess = self.server_session_by_native(native)
        check("beta session projected", sess is not None)
        ws_beta = next(w for w in self.mp("worktrees")["worktrees"] if w["local_path"].endswith("/beta"))
        check("beta workspace association", sess["workspace_id"] == ws_beta["workspace_id"])
        alpha_sessions = [s for s in self.server_sessions() if s["session_id"] == self.results["claude_single"]["my_session_id"]]
        check("different project from alpha", alpha_sessions and alpha_sessions[0]["repository_id"] != sess["repository_id"])
        check("beta summary names beta", "beta" in (sess["coding"].get("activity_summary") or ""), sess["coding"].get("activity_summary"))
        return {
            "beta_session_id": sess["session_id"],
            "beta_repository_id": sess["repository_id"],
            "alpha_repository_id": alpha_sessions[0]["repository_id"],
        }

    def server_session_by_native(self, native_id: str):
        for s in self.server_sessions():
            if (s.get("coding") or {}).get("native_session_id") == native_id:
                return s
        return None

    def sc_abnormal_exit(self, check):
        if self.no_model:
            # Abnormal-exit detection needs a real tool process that is
            # SIGKILLed mid-turn; simulated hooks have no process to kill.
            # This scenario is covered by the archived real-tool run in
            # docs/verification/coding-activity/ (results.json).
            raise ScenarioBlocked(
                "no-model mode: requires killing a real Claude/Codex process; "
                "covered by the archived real-tool evidence"
            )
        c_before = self.new_native_ids("claude-code")
        x_before = self.new_native_ids("codex")
        self.mock.set_delay(45)
        claude_proc, claude_out = self.spawn_claude(
            self.alpha, "Write a 2000 word essay about distributed systems. Do not stop early."
        )
        codex_proc, codex_out = self.spawn_codex(self.beta)
        claude_native = codex_native = None
        try:
            def topen():
                nonlocal claude_native, codex_native
                sessions = self.local_sessions()
                c_ids = {s["coding"]["native_session_id"] for s in sessions if (s.get("coding") or {}).get("tool") == "claude-code"}
                x_ids = {s["coding"]["native_session_id"] for s in sessions if (s.get("coding") or {}).get("tool") == "codex"}
                for s in sessions:
                    c = s.get("coding") or {}
                    if c.get("tool") == "claude-code" and c.get("native_session_id") in (c_ids - c_before) and s["status"] == "active":
                        claude_native = c["native_session_id"]
                    if c.get("tool") == "codex" and c.get("native_session_id") in (x_ids - x_before) and s["status"] == "active":
                        codex_native = c["native_session_id"]
                return claude_native and codex_native

            wait_until("both tool sessions active before kill", topen, timeout=25, interval=0.1)
            self.kill_group(claude_proc)
            self.kill_group(codex_proc)
        finally:
            self.mock.set_delay(0)
            if claude_proc.poll() is None:
                self.kill_group(claude_proc)
            if codex_proc.poll() is None:
                self.kill_group(codex_proc)
        check("claude process killed", claude_proc.returncode is not None and claude_proc.returncode != 0, claude_proc.returncode)
        check("codex process killed", codex_proc.returncode is not None and codex_proc.returncode != 0, codex_proc.returncode)
        killed_at = time.time()
        final = {}

        def both_settled():
            cs = self.session_by_native(claude_native)
            xs = self.session_by_native(codex_native)
            for label, s in (("claude", cs), ("codex", xs)):
                if s and s["status"] == "stale" and (s.get("coding") or {}).get("activity_state") == "unknown":
                    final[label] = {
                        "state": s["coding"]["activity_state"],
                        "evidence": s["coding"]["state_evidence"],
                        "reason": s["coding"]["state_reason"],
                        "status": s["status"],
                        "ended_at": s.get("ended_at"),
                    }
            return "claude" in final and "codex" in final

        wait_until("abnormal exits inferred as unknown/stale", both_settled, timeout=75, interval=0.5)
        settle = round(time.time() - killed_at, 1)
        for label, native in (("claude", claude_native), ("codex", codex_native)):
            f = final[label]
            check(f"{label} unknown state is inferred", f["evidence"] == "inferred", f)
            check(f"{label} ended timestamp recorded (inferred)", bool(f["ended_at"]), f)
            s = self.session_by_native(native)
            events = self.local_events(s["session_id"])
            check(
                f"{label} never reported fake completion",
                not any(e["event_type"] == "session.completed" for e in events),
                [e["event_type"] for e in events],
            )
            check(f"{label} ended timestamp present", bool(s.get("ended_at")))
        self.flush()
        return {"settled_after_seconds": settle, "claude": final["claude"], "codex": final["codex"]}

    def sc_daemon_restart(self, check):
        x_before = self.new_native_ids("codex")
        self.mock.set_delay(10)
        proc, out = self.spawn_codex(self.alpha)
        try:
            wait_until(
                "codex session active before daemon restart",
                lambda: any(
                    (s.get("coding") or {}).get("native_session_id") in (self.new_native_ids("codex") - x_before)
                    and s["status"] == "active"
                    for s in self.local_sessions()
                ),
                timeout=20,
                interval=0.15,
            )
            native = sorted(self.new_native_ids("codex") - x_before)[-1]
            before = self.session_by_native(native)
            before_id = before["session_id"]
            self.flush()
            self.stop_daemon()
            # Server still holds the persisted active session while the daemon is down.
            check("session persisted on server while daemon stopped", self.server_session_by_native(native) is not None)
            self.start_daemon()
            wait_until(
                "restarted daemon observer tick",
                lambda: self.mp("coding", "status")["observer"].get("last_tick_at") is not None,
                timeout=15,
            )
            rows = [s for s in self.local_sessions() if (s.get("coding") or {}).get("native_session_id") == native]
            check("recovered without duplicate session", len(rows) == 1 and rows[0]["session_id"] == before_id, [(r["session_id"], r["status"]) for r in rows])
            check("recovered session still open", rows[0]["status"] == "active", rows[0]["status"])
            proc.wait(timeout=40)
            if out:
                out.close()
        finally:
            self.mock.set_delay(0)
            if proc.poll() is None:
                self.kill_group(proc)
        wait_until(
            "post-restart completion observed",
            lambda: (lambda s: s if s and s["status"] == "completed" else None)(self.session_by_native(native)),
            timeout=20,
        )
        after = self.session_by_native(native)
        check("same session completed after hook reached restarted daemon", after["session_id"] == before_id)
        check("completion observed via hooks", after["coding"]["activity_state"] == "completed" and after["coding"]["state_evidence"] == "observed" and after["coding"]["state_reason"] == "hook_session_end")
        self.flush()
        srv = [s for s in self.server_sessions() if (s.get("coding") or {}).get("native_session_id") == native]
        check("server keeps single session after restart", len(srv) == 1 and srv[0]["session_id"] == before_id, len(srv))
        check("server shows completed observed", srv[0]["coding"]["activity_state"] == "completed" and srv[0]["coding"]["state_evidence"] == "observed")
        return {"native_session_id": native, "my_session_id": before_id, "recovered_active": True, "completed_after_restart": True}

    def sc_provider_control(self, check):
        # 1) Disable Claude Code provider live; Codex stays independent.
        st = self.mp("providers", "disable", "claude-code")
        providers = {p["name"]: p for p in st["providers"]}
        check("claude-code disabled live", providers["claude-code"]["enabled"] is False)
        check("codex remains enabled", providers["codex"]["enabled"] is True)
        claude_before = self.new_native_ids("claude-code")
        codex_before = self.new_native_ids("codex")
        proc = self.run_claude(self.alpha)
        check("claude still works while provider disabled", proc.returncode == 0 and "OK" in proc.stdout)
        time.sleep(1.0)
        check("no claude session collected while disabled", self.new_native_ids("claude-code") == claude_before, sorted(self.new_native_ids("claude-code") - claude_before))
        self.mock.set_delay(0)
        xproc = self.run_codex(self.alpha)
        check("codex still collected independently", xproc.returncode == 0)
        wait_until("codex recovered while claude disabled", lambda: len(self.new_native_ids("codex") - codex_before) >= 1, timeout=15)
        # restore
        st = self.mp("providers", "enable", "claude-code")
        providers = {p["name"]: p for p in st["providers"]}
        check("claude-code restored live", providers["claude-code"]["enabled"] is True)
        proc = self.run_claude(self.alpha)
        check("claude restored run ok", proc.returncode == 0)
        wait_until("claude collected after restore", lambda: len(self.new_native_ids("claude-code") - claude_before) >= 1, timeout=15)
        restored_native = sorted(self.new_native_ids("claude-code") - claude_before)[-1]
        wait_until(
            "restored claude completed",
            lambda: (lambda s: s if s and s["status"] == "completed" else None)(self.session_by_native(restored_native)),
            timeout=15,
        )

        # 2) Per-project collection switch.
        st = self.mp("coding", "project", "alpha", "--disable")
        alpha_proj = next(p for p in st["projects"] if p["name"] == "alpha")
        check("alpha collection disabled", alpha_proj["coding_enabled"] is False)
        before2 = self.new_native_ids("claude-code")
        proc = self.run_claude(self.alpha)
        check("claude works while project collection off", proc.returncode == 0)
        time.sleep(1.0)
        check("no new claude session for disabled project", self.new_native_ids("claude-code") == before2, sorted(self.new_native_ids("claude-code") - before2))
        self.mp("coding", "project", "alpha", "--enable")
        proc = self.run_claude(self.alpha)
        check("claude run ok after project re-enable", proc.returncode == 0)
        wait_until("claude collected after project re-enable", lambda: len(self.new_native_ids("claude-code") - before2) >= 1, timeout=15)
        self.flush()
        return {
            "claude_disabled_no_collection": True,
            "codex_independent": True,
            "claude_restored": True,
            "project_switch_alpha": True,
        }

    def sc_missing_incompatible(self, check):
        # Incompatible / malformed metadata alongside the isolated live configs.
        cc_sessions = self.cc_home / "sessions"
        ensure_dir(cc_sessions)
        (cc_sessions / "future.json").write_text(
            json.dumps(
                {
                    "pid": os.getpid(),
                    "sessionId": "future-version-session",
                    "cwd": str(self.alpha),
                    "status": "busy",
                    "version": "9.0.0",
                }
            )
        )
        (cc_sessions / "broken.json").write_text("{ not json")
        local = dt.datetime.now()
        cx_day = self.cx_home / "sessions" / f"{local:%Y}" / f"{local:%m}" / f"{local:%d}"
        ensure_dir(cx_day)
        (cx_day / "rollout-broken.jsonl").write_text("this is not json\n")
        wait_until(
            "observer diagnostics show skipped entries",
            lambda: (
                lambda st: st["providers"][0]["observer"].get("unsupported_version_entries", 0) >= 1
                and st["providers"][0]["observer"].get("unreadable_entries", 0) >= 1
                and st["providers"][1]["observer"].get("unreadable_headers", 0) >= 1
            )(self.mp("coding", "status")),
            timeout=15,
        )
        st = self.mp("coding", "status")
        check("future version skipped conservatively", st["providers"][0]["observer"]["unsupported_version_entries"] >= 1)
        check("malformed registry entry skipped", st["providers"][0]["observer"]["unreadable_entries"] >= 1)
        check("malformed rollout header skipped", st["providers"][1]["observer"]["unreadable_headers"] >= 1)
        check("no session created from incompatible data", self.session_by_native("future-version-session") is None)
        check("daemon still running", self.mp("status").get("running") is True)
        # A real tool session still works after incompatible metadata.
        before = self.new_native_ids("claude-code")
        proc = self.run_claude(self.alpha)
        check("real tool unaffected by incompatible files", proc.returncode == 0 and "OK" in proc.stdout)
        wait_until("real session still collected", lambda: len(self.new_native_ids("claude-code") - before) >= 1, timeout=15)
        (cc_sessions / "future.json").unlink()
        (cc_sessions / "broken.json").unlink()
        (cx_day / "rollout-broken.jsonl").unlink()

        # Missing metadata directories: run the daemon against empty dirs.
        empty_cc = self.work / "empty-claude"
        empty_cx = self.work / "empty-codex"
        ensure_dir(empty_cc)
        ensure_dir(empty_cx)
        self.stop_daemon()
        missing_env = self.base_env({"CLAUDE_CONFIG_DIR": str(empty_cc), "CODEX_HOME": str(empty_cx)})
        self.start_daemon(env=missing_env)
        wait_until(
            "observer tick with missing dirs",
            lambda: (
                lambda st: st["observer"].get("last_tick_at") is not None
                and st["providers"][0]["observer"].get("registry_present") is False
                and st["providers"][1]["observer"].get("sessions_dir_present") is False
            )(self.mp("coding", "status", env=missing_env)),
            timeout=15,
        )
        st = self.mp("coding", "status", env=missing_env)
        check("missing Claude registry tolerated", st["providers"][0]["observer"]["registry_present"] is False)
        check("missing Codex sessions dir tolerated", st["providers"][1]["observer"]["sessions_dir_present"] is False)
        check("daemon healthy with missing dirs", st["daemon_running"] is True)
        self.stop_daemon(env=missing_env)
        # Restore main environment daemon for subsequent phases.
        self.start_daemon()
        wait_until("observer tick after env restore", lambda: self.mp("coding", "status")["observer"].get("last_tick_at") is not None, timeout=15)
        return {
            "incompatible_version_skipped": True,
            "malformed_entries_skipped": True,
            "real_tool_unaffected": True,
            "missing_dirs_tolerated": True,
        }

    def sc_performance(self, check):
        # Use default observer cadence for the comparison.
        self.stop_daemon()
        for key, val in [("coding.poll_seconds", "10")]:
            self.mp("config", "set", key, val, json_out=False)
        self.start_daemon()
        wait_until("observer tick for perf", lambda: self.mp("coding", "status")["observer"].get("last_tick_at") is not None, timeout=20)
        time.sleep(2.0)
        pid = self.daemon_proc.pid
        sampler = Sampler(pid)
        sampler.start()
        time.sleep(20)
        enabled = sampler.stop()

        # Disable all coding providers live, then measure the same idle profile.
        for p in ("claude-code", "codex", "git-files"):
            self.mp("providers", "disable", p)
        time.sleep(2.0)
        sampler2 = Sampler(pid)
        sampler2.start()
        time.sleep(20)
        disabled = sampler2.stop()
        for p in ("claude-code", "codex", "git-files"):
            self.mp("providers", "enable", p)
        # Hook callback latency: real CLI invocation + local IPC (20 samples).
        latencies = []
        payload = json.dumps(
            {"hook_event_name": "BenchmarkPing", "session_id": "bench-hook", "cwd": str(self.alpha)}
        )
        for _ in range(20):
            t0 = time.perf_counter()
            proc = subprocess.run(
                [self.mypulse, "--home", str(self.home), "hook", "claude-code"],
                input=payload,
                env=self.base_env(),
                capture_output=True,
                text=True,
                timeout=10,
            )
            latencies.append((time.perf_counter() - t0) * 1000.0)
            if proc.returncode != 0:
                break
        latencies.sort()
        # Clean the benchmark session from the local registry (not uploaded state).
        check("daemon survived performance window", self.daemon_proc.poll() is None)
        check("providers re-enabled", all(p["enabled"] for p in self.mp("providers")["providers"]))
        info = {
            "idle_with_coding_providers_enabled": enabled,
            "idle_with_coding_providers_disabled": disabled,
            "delta_rss_mib": round((enabled.get("rss_mib_avg") or 0) - (disabled.get("rss_mib_avg") or 0), 2),
            "delta_cpu_percent": round((enabled.get("cpu_percent") or 0) - (disabled.get("cpu_percent") or 0), 4),
            "hook_callback_ms": {
                "samples": len(latencies),
                "avg": round(sum(latencies) / len(latencies), 2) if latencies else None,
                "p50": round(latencies[len(latencies) // 2], 2) if latencies else None,
                "p95": round(latencies[min(len(latencies) - 1, int(len(latencies) * 0.95))], 2) if latencies else None,
                "max": round(latencies[-1], 2) if latencies else None,
            },
            "one_real_turn_events": {
                "claude": self.results.get("claude_single", {}).get("events_emitted_for_one_turn"),
                "codex": self.results.get("codex_single", {}).get("events_emitted_for_one_turn"),
            },
            "note": "Measured on the live daemon with default poll interval (10s), idle workspace, release binaries; CPU percent is sampled process CPU time over wall time.",
        }
        return info

    def collect_dashboard_evidence(self):
        try:
            state = self.server_state()
            (self.logs / "dashboard-state.json").write_text(json.dumps(state, indent=2, ensure_ascii=False))
            html = http_json("GET", self.server_url + "/dashboard")
            self.results["dashboard"] = {
                "state_sessions": len(state.get("sessions", [])),
                "coding_sessions": sum(1 for s in state.get("sessions", []) if s.get("coding")),
                "tools": sorted({s["coding"]["tool"] for s in state.get("sessions", []) if s.get("coding")}),
            }
        except Exception as e:  # noqa: BLE001
            self.results["dashboard"] = {"error": str(e)}

    def close(self):
        try:
            self.stop_daemon()
        except Exception:
            pass
        self.stop_server()
        try:
            self.mock.close()
        except Exception:
            pass
        summary = {"passed": 0, "failed": 0, "blocked": 0}
        for sc in self.results["scenarios"].values():
            key = {"PASS": "passed", "FAIL": "failed", "BLOCKED": "blocked"}[sc["status"]]
            summary[key] += 1
        self.results["summary"] = summary
        self.results["finished_at"] = now_iso()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=str(ROOT / "target" / "release"))
    ap.add_argument("--output", default="")
    ap.add_argument("--scenarios", default="all", choices=["all", "core", "control"])
    ap.add_argument(
        "--no-model",
        action="store_true",
        help="Do not start real Claude Code / Codex model turns (zero token "
        "consumption). Hook lifecycles are driven by feeding synthetic hook "
        "payloads to the same `mypulse hook` entry point the real tools "
        "invoke; scenarios that require killing a real tool process are "
        "reported BLOCKED instead of silently faked.",
    )
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--strict", action="store_true")
    args = ap.parse_args()
    h = LiveHarness(args)
    try:
        h.run_all(args.scenarios)
        h.collect_dashboard_evidence()
    finally:
        h.close()
        out_dir = Path(args.output) if args.output else None
        out_file = None
        if out_dir:
            if out_dir.suffix == ".json":
                # Allow an explicit results file path (e.g. a no-model run
                # archived next to, not over, the real-tool evidence).
                out_file = out_dir
                out_dir = out_dir.parent
            ensure_dir(out_dir)
            # Redact machine-specific absolute paths from archived evidence.
            raw = json.dumps(h.results, ensure_ascii=False, default=lambda o: sorted(o) if isinstance(o, set) else str(o))
            for needle, placeholder in (
                (str(h.work), "<workdir>"),
                (str(h.bin_dir), "<bin-dir>"),
                (str(Path.home()), "<home>"),
            ):
                raw = raw.replace(needle, placeholder)
            (out_file or out_dir / "results.json").write_text(json.dumps(json.loads(raw), indent=2, ensure_ascii=False))
            for log in h.logs.glob("*"):
                try:
                    shutil.copy2(log, out_dir / log.name)
                except Exception:
                    pass
        print(json.dumps({"summary": h.results.get("summary"), "scenarios": {k: v["status"] for k, v in h.results["scenarios"].items()}}, indent=2))
        if not args.keep:
            shutil.rmtree(h.work, ignore_errors=True)
    failed = h.results["summary"]["failed"] > 0 or h.results["summary"]["blocked"] > 0
    if args.strict and failed:
        sys.exit(2)


if __name__ == "__main__":
    main()
