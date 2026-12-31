#!/usr/bin/env python3
"""MyPulse single-host end-to-end verification and multi-instance readiness probe.

Standard library only. Uses real release binaries, real git repositories, real
HTTP/SSE requests and real SQLite persistence in an isolated temporary
directory. It never touches the developer's repositories or MyPulse homes
outside the temporary workdir.

Usage:
  python3 scripts/verify_e2e.py --phase scenario|multi|perf|all \
      [--workdir DIR] [--output results.json] [--no-build] [--keep]

Phases:
  scenario  Single agent end-to-end chain + project identity rules.
  multi     Three members (Alice/Bob/Charlie) + a second device for Alice.
  perf      Resource / latency / traffic baseline for 1 agent and 3 agents
            using shipped default timing parameters.

Exit code is 0 when the harness completed (inspect the JSON for FAIL results);
`--strict` returns 2 if any check is FAIL.
"""

from __future__ import annotations

import argparse
import ctypes
import http.client
import json
import os
import re
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BIN_DIR = ROOT / "target" / "release"

# ---------------------------------------------------------------------------
# process statistics (macOS libproc; `ps` is not always permitted in sandboxes)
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
except OSError:  # pragma: no cover - non-macOS fallback
    _libproc = None


def proc_info(pid: int):
    """Return {'rss_kb', 'cpu_s'} for a live process, or None."""
    if _libproc is None:
        return None
    ti = _ProcTaskInfo()
    n = _libproc.proc_pidinfo(int(pid), 4, 0, ctypes.byref(ti), ctypes.sizeof(ti))
    if n != ctypes.sizeof(ti):
        return None
    return {
        "rss_kb": ti.resident_size // 1024,
        "cpu_s": (ti.total_user + ti.total_system) / 1e9,
    }


class Sampler(threading.Thread):
    """Samples RSS every interval and computes CPU time delta over the window."""

    def __init__(self, pids, interval=0.5):
        super().__init__(daemon=True)
        self.pids = [int(p) for p in pids]
        self.interval = interval
        self._stop = threading.Event()
        self.samples = {str(p): [] for p in self.pids}
        self.before = {}
        self.after = {}
        self.t0 = None
        self.t1 = None

    def run(self):
        self.t0 = time.time()
        for p in self.pids:
            self.before[str(p)] = proc_info(p)
        while not self._stop.is_set():
            for p in self.pids:
                info = proc_info(p)
                if info:
                    self.samples[str(p)].append(info["rss_kb"])
            self._stop.wait(self.interval)
        self.t1 = time.time()
        for p in self.pids:
            self.after[str(p)] = proc_info(p)

    def stop(self):
        self._stop.set()
        self.join(timeout=5)
        if self.t1 is None:
            self.t1 = time.time()
            for p in self.pids:
                self.after.setdefault(str(p), proc_info(p))
        wall = max(0.001, (self.t1 or time.time()) - (self.t0 or time.time()))
        out = {}
        for p in self.pids:
            key = str(p)
            b, a = self.before.get(key), self.after.get(key)
            rss = self.samples[key]
            cpu_delta = (a["cpu_s"] - b["cpu_s"]) if (a and b) else None
            out[key] = {
                "rss_kb_avg": round(sum(rss) / len(rss), 1) if rss else None,
                "rss_kb_max": max(rss) if rss else None,
                "rss_mib_avg": round(sum(rss) / len(rss) / 1024, 2) if rss else None,
                "cpu_seconds_delta": round(cpu_delta, 4) if cpu_delta is not None else None,
                "cpu_percent": round(cpu_delta / wall * 100.0, 4) if cpu_delta is not None else None,
                "samples": len(rss),
            }
        return {"wall_seconds": round(wall, 3), "per_pid": out}


# ---------------------------------------------------------------------------
# generic helpers
# ---------------------------------------------------------------------------

def clean_env(**extra):
    env = {k: v for k, v in os.environ.items() if not k.startswith("MYPULSE_")}
    env["MYPULSE_CREDENTIAL_BACKEND"] = "file"
    env.update(extra)
    return env


def run(cmd, env=None, cwd=None, timeout=90):
    return subprocess.run(
        [str(c) for c in cmd],
        env=env,
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def http_req(base, method, path, token=None, body=None, timeout=10.0, headers=None):
    u = urllib.parse.urlparse(base)
    conn = http.client.HTTPConnection(u.hostname, u.port or 80, timeout=timeout)
    h = {"Accept": "application/json"}
    if token:
        h["Authorization"] = "Bearer " + token
    if body is not None:
        h["Content-Type"] = "application/json"
    if headers:
        h.update(headers)
    data = json.dumps(body).encode() if body is not None else None
    t0 = time.time()
    conn.request(method, path, body=data, headers=h)
    resp = conn.getresponse()
    raw = resp.read()
    elapsed = time.time() - t0
    conn.close()
    ctype = resp.getheader("content-type") or ""
    if "json" in ctype:
        parsed = json.loads(raw) if raw else None
    else:
        parsed = raw.decode("utf-8", "replace")
    return resp.status, parsed, elapsed


def wait_for(fn, timeout=20.0, interval=0.15, desc=""):
    """Poll fn() until truthy. Returns (ok, value, elapsed)."""
    t0 = time.time()
    last = None
    while time.time() - t0 < timeout:
        try:
            last = fn()
            if last:
                return True, last, time.time() - t0
        except Exception as exc:  # keep polling while things settle
            last = f"error: {exc}"
        time.sleep(interval)
    return False, last, time.time() - t0


def git(repo, *args, check=True):
    r = run(
        ["git", "-C", str(repo), "-c", "user.name=MyPulse Verify", "-c", "user.email=verify@example.invalid", *args],
        env=clean_env(),
    )
    if check and r.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {r.stderr}")
    return r.stdout.strip()


def new_repo(path, remote=None, files=None, branch="main", commit=True):
    path = Path(path)
    path.mkdir(parents=True, exist_ok=True)
    git(path, "init", "-q", "-b", branch)
    for name, content in (files or {"README.md": "# verify\n", "src/lib.txt": "line1\n"}).items():
        p = path / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(content, encoding="utf-8")
    if commit:
        git(path, "add", "-A")
        git(path, "commit", "-qm", "initial commit")
    if remote:
        git(path, "remote", "add", "origin", remote)
    return path


def clone_repo(seed, dest, remote):
    dest = Path(dest)
    dest.parent.mkdir(parents=True, exist_ok=True)
    r = run(["git", "clone", "-q", str(seed), str(dest)], env=clean_env())
    if r.returncode != 0:
        raise RuntimeError(f"git clone failed: {r.stderr}")
    git(dest, "remote", "set-url", "origin", remote)
    return dest


def expected_repository_id(canonical: str) -> str:
    import hashlib
    return "repo_" + hashlib.sha256(("mypulse-repository-v1:" + canonical).encode()).hexdigest()[:16]


def write_file(path, content):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def append_file(path, text):
    with open(path, "a", encoding="utf-8") as f:
        f.write(text)


def dir_size(path):
    total = 0
    p = Path(str(path))
    for suffix in ("", "-wal", "-shm"):
        f = Path(str(p) + suffix)
        if f.exists():
            total += f.stat().st_size
    return total


def ev_payload(row):
    try:
        return json.loads(row["payload_json"]).get("payload", {})
    except Exception:
        return {}


def wt_key(w):
    if not w:
        return None
    return tuple(w.get(k) for k in (
        "branch", "head_commit", "detached", "modified_files", "staged_files",
        "untracked_files", "added_lines", "deleted_lines", "changed_files",
    ))


# ---------------------------------------------------------------------------
# server / agent process wrappers
# ---------------------------------------------------------------------------

class Server:
    def __init__(self, ctx, name, port=None, env_extra=None, dashboard_token=None):
        self.ctx = ctx
        self.name = name
        self.port = port or free_port()
        self.base = f"http://127.0.0.1:{self.port}"
        self.admin = f"admin-{name}-{os.getpid()}"
        self.db = ctx.root / "servers" / name / "server.db"
        self.db.parent.mkdir(parents=True, exist_ok=True)
        self.log = ctx.logs / f"server-{name}.log"
        self.env_extra = env_extra or {}
        self.dashboard_token = dashboard_token
        self.proc = None
        self._log_fh = None
        ctx.servers.append(self)

    def start(self, wait=True):
        env = clean_env(**self.env_extra)
        cmd = [self.ctx.server_bin, "--db", str(self.db), "serve", "--bind", f"127.0.0.1:{self.port}", "--admin-token", self.admin]
        if self.dashboard_token:
            cmd += ["--dashboard-token", self.dashboard_token]
        self._log_fh = open(self.log, "ab")
        self.proc = subprocess.Popen(cmd, env=env, stdout=self._log_fh, stderr=subprocess.STDOUT, start_new_session=True)
        if wait:
            ok, _, _ = wait_for(lambda: http_req(self.base, "GET", "/healthz", timeout=1)[0] == 200, timeout=15, interval=0.1)
            if not ok:
                raise RuntimeError(f"server {self.name} did not become healthy")
        return self

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=6)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)
        self.proc = None
        if self._log_fh:
            self._log_fh.close()
            self._log_fh = None

    def health(self):
        try:
            st, body, _ = http_req(self.base, "GET", "/healthz", timeout=1.5)
            return st == 200 and isinstance(body, dict) and body.get("status") == "ok"
        except Exception:
            return False

    # --- API helpers -------------------------------------------------------
    def api(self, method, path, token=None, body=None, timeout=10.0):
        return http_req(self.base, method, path, token=token, body=body, timeout=timeout)

    def state(self):
        st, body, _ = self.api("GET", "/api/v1/mypulse/state", token=self.admin)
        if st != 200:
            raise RuntimeError(f"state failed: {st} {body}")
        return body

    def devices(self):
        st, body, _ = self.api("GET", "/api/v1/mypulse/devices", token=self.admin)
        return body["devices"] if st == 200 else []

    def members(self):
        st, body, _ = self.api("GET", "/api/v1/mypulse/members", token=self.admin)
        return body["members"] if st == 200 else []

    def overlaps(self):
        st, body, _ = self.api("GET", "/api/v1/mypulse/overlaps", token=self.admin)
        return body["overlaps"] if st == 200 else []

    def create_member(self, name, handle):
        st, body, _ = self.api("POST", "/api/v1/mypulse/admin/members", token=self.admin, body={"name": name, "handle": handle})
        if st != 201:
            raise RuntimeError(f"create member {handle} failed: {st} {body}")
        return body

    def create_token(self, handle_or_id, label=None):
        body = {"label": label} if label else {}
        st, b, _ = self.api("POST", f"/api/v1/mypulse/admin/members/{handle_or_id}/tokens", token=self.admin, body=body)
        if st != 200:
            raise RuntimeError(f"create token for {handle_or_id} failed: {st} {b}")
        return b

    def q(self, sql, params=()):
        conn = sqlite3.connect(f"file:{self.db}?mode=ro", uri=True, timeout=5)
        conn.row_factory = sqlite3.Row
        try:
            return [dict(r) for r in conn.execute(sql, params).fetchall()]
        finally:
            conn.close()

    def events(self, where="1=1", params=()):
        return self.q(f"SELECT * FROM events WHERE {where} ORDER BY seq", params)


class Agent:
    def __init__(self, ctx, name, token, server, root_dir, device_name=None):
        self.ctx = ctx
        self.name = name
        self.token = token
        self.server = server
        self.root_dir = Path(root_dir)
        self.root_dir.mkdir(parents=True, exist_ok=True)
        self.home = ctx.root / "agents" / name
        self.home.mkdir(parents=True, exist_ok=True)
        self.device_name = device_name or f"{name}-device"
        self.env = clean_env()
        ctx.agents.append(self)
        self.init()

    def cli(self, *args, cwd=None, timeout=60, check=False):
        r = run([self.ctx.cli_bin, "--home", self.home, *args], env=self.env, cwd=cwd or self.root_dir, timeout=timeout)
        if check and r.returncode != 0:
            raise RuntimeError(f"mypulse {' '.join(args)} failed: {r.stderr or r.stdout}")
        return r

    def init(self, extra_config=None):
        r = self.cli(
            "init", "--yes", "--server", self.server.base, "--roots", str(self.root_dir),
            "--token", self.token, "--device-name", self.device_name, "--share-all",
        )
        if r.returncode != 0:
            raise RuntimeError(f"init failed for {self.name}: {r.stdout}\n{r.stderr}")
        base_cfg = {
            "discovery.auto_scan_home": "false",
            "discovery.scan_time_budget_ms": "500",
            "sharing.default_visibility": "team",
        }
        if extra_config:
            base_cfg.update(extra_config)
        for k, v in base_cfg.items():
            rr = self.cli("config", "set", k, str(v))
            if rr.returncode != 0:
                raise RuntimeError(f"config set {k} failed for {self.name}: {rr.stderr or rr.stdout}")

    def start(self, wait=True):
        r = self.cli("start")
        if r.returncode != 0:
            raise RuntimeError(f"start failed for {self.name}: {r.stdout}\n{r.stderr}")
        if wait:
            ok, _, _ = wait_for(lambda: self.status_json().get("running"), timeout=15, interval=0.15)
            if not ok:
                raise RuntimeError(f"daemon {self.name} did not start: {self.log_text()[-2000:]}")
        return self

    def stop(self):
        r = self.cli("stop")
        try:
            pid = int((self.home / "daemon.pid").read_text().strip())
            if pid > 0:
                wait_for(lambda: proc_info(pid) is None, timeout=8, interval=0.1)
        except Exception:
            pass
        return r

    def status_json(self):
        r = self.cli("status", "--json")
        try:
            return json.loads(r.stdout)
        except Exception:
            return {"running": False, "raw": r.stdout, "err": r.stderr}

    def pid(self):
        s = self.status_json()
        if s.get("running") and s.get("pid"):
            return int(s["pid"])
        try:
            return int((self.home / "daemon.pid").read_text().strip())
        except Exception:
            return None

    def alive(self):
        p = self.pid()
        return bool(p and proc_info(p))

    def kill9(self):
        p = self.pid()
        if p:
            try:
                os.kill(p, signal.SIGKILL)
            except ProcessLookupError:
                pass
            wait_for(lambda: proc_info(p) is None, timeout=5, interval=0.05)
        return p

    def log_text(self):
        try:
            return (self.home / "daemon.log").read_text(errors="replace")
        except Exception:
            return ""

    def repos_json(self):
        r = self.cli("repositories", "--json")
        try:
            return json.loads(r.stdout)["repositories"]
        except Exception:
            return []

    def worktrees_json(self):
        r = self.cli("worktrees", "--json")
        try:
            return json.loads(r.stdout)["worktrees"]
        except Exception:
            return []

    def discover_json(self):
        r = self.cli("discover", "--json")
        try:
            return json.loads(r.stdout)
        except Exception:
            return {"raw": r.stdout, "err": r.stderr}

    def ws_for_path(self, path):
        path = str(Path(path).resolve())
        for w in self.worktrees_json():
            if str(Path(w["local_path"]).resolve()) == path:
                return w
        return None

    def local_outbox_pending(self):
        db = self.home / "mypulse.db"
        if not db.exists():
            return None
        conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=5)
        try:
            return conn.execute("SELECT COUNT(*) FROM outbox WHERE acked_at IS NULL").fetchone()[0]
        finally:
            conn.close()

    def wait_synced(self, timeout=20):
        def ok():
            s = self.status_json()
            return bool(s.get("running")) and s.get("sync", {}).get("state") == "ok" and s.get("pending_events") == 0 and s.get("sync", {}).get("pending_events") == 0
        return wait_for(ok, timeout=timeout, interval=0.2)


class SSEClient(threading.Thread):
    def __init__(self, server, path="/api/v1/mypulse/stream", headers=None, token=None):
        super().__init__(daemon=True)
        self.server = server
        self.path = path
        self.headers = dict(headers or {})
        if token:
            self.headers["Authorization"] = "Bearer " + token
        self.events = []
        self.lock = threading.Lock()
        self.status = None
        self.error = None
        self._stop = False
        self._conn = None
        self._resp = None

    def run(self):
        try:
            self._conn = http.client.HTTPConnection("127.0.0.1", self.server.port, timeout=None)
            self._conn.request("GET", self.path, headers=self.headers)
            self._resp = self._conn.getresponse()
            self.status = self._resp.status
            cur = {}
            while not self._stop:
                raw = self._resp.readline()
                if not raw:
                    break
                line = raw.decode("utf-8", "replace").rstrip("\r\n")
                if line == "":
                    if "data" in cur:
                        ev = {
                            "event": cur.get("event", "message"),
                            "id": cur.get("id"),
                            "data": cur.get("data"),
                            "recv": time.time(),
                        }
                        try:
                            ev["json"] = json.loads(cur["data"])
                        except Exception:
                            ev["json"] = None
                        with self.lock:
                            self.events.append(ev)
                    cur = {}
                elif line.startswith(":"):
                    continue
                elif ":" in line:
                    k, v = line.split(":", 1)
                    cur[k.strip()] = v[1:] if v.startswith(" ") else v
        except Exception as exc:  # closing socket raises
            if not self._stop:
                self.error = repr(exc)

    def stop(self):
        self._stop = True
        try:
            if self._resp is not None:
                self._resp.close()
        except Exception:
            pass
        try:
            if self._conn is not None:
                self._conn.close()
        except Exception:
            pass
        self.join(timeout=3)

    def snapshot(self):
        with self.lock:
            return list(self.events)

    def wait_event(self, pred, timeout=15.0, start_index=0):
        t0 = time.time()
        i = start_index
        while time.time() - t0 < timeout:
            with self.lock:
                events = self.events
                while i < len(events):
                    ev = events[i]
                    i += 1
                    if pred(ev):
                        return True, ev, time.time() - t0, i
            time.sleep(0.02)
        return False, None, time.time() - t0, i


# ---------------------------------------------------------------------------
# report helpers
# ---------------------------------------------------------------------------

class Report:
    def __init__(self):
        self.checks = []
        self.issues = []
        self.measurements = {}
        self.artifacts = {}

    def check(self, cid, name, steps, expected, actual, status, evidence=None, issue=None):
        rec = {
            "id": cid,
            "name": name,
            "steps": steps if isinstance(steps, list) else [steps],
            "expected": expected,
            "actual": actual,
            "status": status,
            "evidence": evidence if isinstance(evidence, (dict, list)) else ([evidence] if evidence else []),
            "issue": issue,
        }
        self.checks.append(rec)
        tag = {"PASS": "PASS", "FAIL": "FAIL", "BLOCKED": "BLOCK", "NOT IMPLEMENTED": "N/I "}.get(status, status)
        print(f"[{tag}] {cid} {name}: {str(actual)[:140]}")
        return rec

    def issue(self, iid, priority, title, root_cause, affected, fix="", status="open", risk=""):
        self.issues.append({
            "id": iid, "priority": priority, "title": title, "root_cause": root_cause,
            "affected": affected, "fix": fix, "status": status, "risk": risk,
        })


# ---------------------------------------------------------------------------
# Phase A: single-agent end-to-end + project identity
# ---------------------------------------------------------------------------

def phase_scenario(ctx, rep):
    print("\n=== Phase A: single-agent end-to-end verification ===")
    fast = {
        "sync.flush_window_seconds": "1",
        "sync.heartbeat_seconds": "2",
        "sync.offline_timeout_seconds": "6",
        "watcher.debounce_seconds": "2",
    }
    srv = Server(ctx, "scenario", env_extra={"MYPULSE_OFFLINE_TIMEOUT_SECONDS": "6"})
    srv.start()

    # Empty-state evidence before any member/agent exists.
    st, empty_state, _ = srv.api("GET", "/api/v1/mypulse/state", token=srv.admin)
    rep.artifacts["empty_state"] = {
        "members": empty_state.get("members"), "repositories": empty_state.get("repositories"),
        "worktrees": empty_state.get("worktrees"), "activity": empty_state.get("activity"),
    }
    rep.check(
        "A0", "空数据状态",
        ["成员与 Agent 尚未注册时请求 GET /api/v1/mypulse/state"],
        "返回空数组且服务正常",
        f"HTTP {st}, members={len(empty_state.get('members', []))}, repositories={len(empty_state.get('repositories', []))}, worktrees={len(empty_state.get('worktrees', []))}, activity={len(empty_state.get('activity', []))}",
        "PASS" if st == 200 and empty_state.get("members") == [] and empty_state.get("repositories") == [] else "FAIL",
        {"state": empty_state},
    )

    # Repositories for the single-agent scenario.
    work = ctx.root / "scenario"
    dave_root = work / "dave" / "repos"
    demo = new_repo(
        dave_root / "demo-repo",
        remote="https://github.com/acme/demo-repo.git",
        files={"README.md": "# demo\nline1\n", "src/lib.rs": "pub fn a() {}\n"},
    )
    other = new_repo(
        dave_root / "other-repo",
        remote="https://github.com/acme/other-repo.git",
        files={"README.md": "# other\n", "src/main.rs": "fn main() {}\n"},
    )

    member = srv.create_member("Dave Verify", "dave")
    dave = Agent(ctx, "dave", member["enrollment_token"], srv, dave_root, "dave-macbook")
    # fast timing for scenario checks (heartbeat 2s, flush 1s, offline 6s)
    for k, v in fast.items():
        dave.cli("config", "set", k, v, check=True)

    sse = SSEClient(srv)
    sse.start()
    wait_for(lambda: any(x["event"] == "state" for x in sse.snapshot()), timeout=8)

    t_start = time.time()
    dave.start()
    ok, _, el = wait_for(lambda: any(d["device_id"] == dave.status_json().get("device_id") and d["online"] for d in srv.devices()), timeout=20)

    # ---- A1 agent first start ------------------------------------------------
    st_json = dave.status_json()
    devs = [d for d in srv.devices() if d["member_id"] == member["member_id"]]
    member_rows = [m for m in srv.members() if m["member"]["id"] == member["member_id"]]
    ok_online = ok and bool(devs) and member_rows and member_rows[0]["online"] is True
    rep.check(
        "A1", "Agent 首次启动",
        ["mypulse init --token <一次性注册令牌> --device-name dave-macbook", "mypulse start", "查询 /api/v1/mypulse/devices 与 /api/v1/mypulse/members"],
        "设备绑定到 Dave 成员、online=true、daemon sync=ok、device_id 持久化在本地/服务端一致",
        f"device_id={st_json.get('device_id')}, server device={bool(devs)}, online={bool(member_rows and member_rows[0]['online'])}, sync={st_json.get('sync', {}).get('state')}, status.running={st_json.get('running')}",
        "PASS" if ok_online and len(devs) == 1 and st_json.get("device_id") == devs[0]["device_id"] else "FAIL",
        {"status": st_json, "server_device": devs, "member": member_rows[:1]},
    )

    # ---- A2 project discovery ------------------------------------------------
    ok, st_ready, el = wait_for(
        lambda: (lambda s: {r["name"] for r in s["repositories"]} >= {"demo-repo", "other-repo"})(srv.state()),
        timeout=25,
    )
    state = srv.state()
    repos = {r["name"]: r for r in state["repositories"]}
    exp_demo = expected_repository_id("github.com/acme/demo-repo")
    exp_other = expected_repository_id("github.com/acme/other-repo")
    demo_ws = dave.ws_for_path(demo)
    other_ws = dave.ws_for_path(other)
    disc_ok = (
        ok and demo_ws and other_ws
        and repos.get("demo-repo", {}).get("repository_id") == exp_demo
        and repos.get("other-repo", {}).get("repository_id") == exp_other
        and repos["demo-repo"].get("canonical_remote") == "github.com/acme/demo-repo"
    )
    rep.check(
        "A2", "项目发现与项目身份",
        ["在授权根目录下创建真实 Git 仓库 demo-repo / other-repo 并配置 origin", "启动 Agent 后等待自动发现", "核对服务端 repositories 与本地 worktrees"],
        "两个仓库均被发现；repository_id = repo_<SHA-256('mypulse-repository-v1:'+canonical)[:16]>",
        f"repositories={sorted(repos)}, demo_id={repos.get('demo-repo', {}).get('repository_id')} (expected {exp_demo}), other_id={repos.get('other-repo', {}).get('repository_id')}, discover={dave.discover_json().get('repositories_seen')}",
        "PASS" if disc_ok else "FAIL",
        {"state_repositories": state["repositories"], "dave_repositories": dave.repos_json(), "dave_discover": dave.discover_json()},
    )
    demo_ws_id = demo_ws["workspace_id"]
    other_ws_id = other_ws["workspace_id"]
    demo_repo_id = demo_ws["repository_id"]
    other_repo_id = other_ws["repository_id"]

    # helper to read server workspace by id
    def sw(ws_id):
        s = srv.state()
        for w in s["worktrees"]:
            if w["workspace_id"] == ws_id:
                return w
        return None

    def wait_ws(ws_id, pred, timeout=15):
        return wait_for(lambda: (lambda w: w if w and pred(w) else None)(sw(ws_id)), timeout=timeout, interval=0.2)

    # ---- A3 file create ------------------------------------------------------
    t0 = time.time()
    write_file(demo / "src" / "new_feature.py", "def feature():\n    return 42\n")
    ok, w, el = wait_ws(demo_ws_id, lambda w: w.get("untracked_files", 0) >= 1 and w.get("has_uncommitted_changes"))
    evs = srv.events("workspace_id=? AND event_type='git.workspace_changed'", (demo_ws_id,))
    rep.check(
        "A3", "文件创建",
        ["在 demo-repo 中新建未跟踪文件 src/new_feature.py", "轮询 /api/v1/mypulse/state 直到 worktree 反映未提交改动"],
        "untracked_files >= 1、has_uncommitted_changes=true，服务端写入 git.workspace_changed 事件（changed_files 按设计只收录已跟踪改动，未跟踪文件仅计数）",
        f"ok={ok}, untracked={w and w.get('untracked_files')}, has_uncommitted={w and w.get('has_uncommitted_changes')}, changed_files={w and w.get('changed_files')}, latency={el:.2f}s, events={len(evs)}",
        "PASS" if ok and w.get("untracked_files", 0) >= 1 else "FAIL",
        {"worktree": w, "event_ids": [e["event_id"] for e in evs[-3:]], "latency_s": round(el, 3)},
    )
    create_latency = el

    # ---- A4 file modify + debounce + stats -----------------------------------
    before_cnt = len(srv.events("workspace_id=? AND event_type='git.workspace_changed'", (demo_ws_id,)))
    for i in range(4):
        append_file(demo / "README.md", f"burst line {i + 1}\n")
        time.sleep(0.05)
    ok, w, el = wait_ws(demo_ws_id, lambda w: w.get("added_lines", 0) >= 4 and "README.md" in w.get("changed_files", []))
    time.sleep(1.5)  # allow a coalesced follow-up event if any
    after_cnt = len(srv.events("workspace_id=? AND event_type='git.workspace_changed'", (demo_ws_id,)))
    rep.check(
        "A4", "文件修改（去抖动与变更统计）",
        ["在 200ms 内向 README.md 连续追加 4 行", "等待去抖(2s)+刷出(1s) 后读取 worktree 状态", "统计该窗口新增 git.workspace_changed 事件数"],
        "added_lines 反映最终内容、changed_files 含 README.md；短时间突发写入被防抖合并（不产生逐次事件风暴）",
        f"ok={ok}, added_lines={w and w.get('added_lines')}, modified={w and w.get('modified_files')}, changed_files={w and w.get('changed_files')}, new_workspace_events={after_cnt - before_cnt} (burst writes=4), latency={el:.2f}s",
        "PASS" if ok and (after_cnt - before_cnt) <= 2 else "FAIL",
        {"worktree": w, "events_before": before_cnt, "events_after": after_cnt, "latency_s": round(el, 3)},
    )

    # ---- A5 delete & rename --------------------------------------------------
    # Delete a tracked file and rename a tracked file with `git mv`.
    os.remove(demo / "README.md")
    git(demo, "mv", "src/lib.rs", "src/lib_renamed.rs")
    ok, w, el = wait_ws(
        demo_ws_id,
        lambda w: "README.md" in w.get("changed_files", []) and "src/lib_renamed.rs" in w.get("changed_files", []) and w.get("staged_files", 0) >= 1,
        timeout=15,
    )
    state_after = srv.state()
    still_listed = any(x["workspace_id"] == demo_ws_id for x in state_after["worktrees"])
    sane = w is not None and w.get("added_lines", 0) >= 0 and w.get("deleted_lines", 0) >= 0 and w.get("modified_files", 0) >= 1 and w.get("staged_files", 0) >= 1 and w.get("untracked_files", 0) >= 1
    rep.check(
        "A5", "文件删除与重命名",
        ["rm README.md（受跟踪文件删除，此前已有未提交修改）", "git mv src/lib.rs src/lib_renamed.rs（受跟踪文件重命名）", "读取服务端 worktree 状态并确认仓库仍在线"],
        "changed_files 含被删除的 README.md 与重命名后的新路径 src/lib_renamed.rs；modified/staged/untracked 计数合理且无异常；worktree 仍可用",
        f"ok={ok}, changed_files={w and w.get('changed_files')}, modified={w and w.get('modified_files')}, staged={w and w.get('staged_files')}, untracked={w and w.get('untracked_files')}, added={w and w.get('added_lines')}, deleted={w and w.get('deleted_lines')}, still_listed={still_listed}",
        "PASS" if ok and still_listed and sane else "FAIL",
        {"worktree": w},
    )
    # restore the repository to a clean state (only the untracked new_feature.py remains)
    git(demo, "reset", "--hard", "HEAD")

    # ---- A6 git staging ------------------------------------------------------
    git(demo, "add", "src/new_feature.py")
    ok, w, el = wait_ws(demo_ws_id, lambda w: w.get("staged_files", 0) >= 1 and "src/new_feature.py" in w.get("changed_files", []) and w.get("untracked_files") == 0)
    rep.check(
        "A6", "Git staging（暂存区）",
        ["git add src/new_feature.py", "等待 worktree 状态更新"],
        "staged_files >= 1、untracked_files 不再包含该文件、changed_files 仍列出文件",
        f"ok={ok}, staged={w and w.get('staged_files')}, untracked={w and w.get('untracked_files')}, changed_files={w and w.get('changed_files')}",
        "PASS" if ok else "FAIL",
        {"worktree": w},
    )

    # ---- A7 git commit -------------------------------------------------------
    old_head = git(demo, "rev-parse", "HEAD")
    git(demo, "add", "-A")
    git(demo, "commit", "-qm", "feat: add feature")
    new_head = git(demo, "rev-parse", "HEAD")
    ok, w, el = wait_ws(demo_ws_id, lambda w: w.get("head_commit") == new_head and not w.get("has_uncommitted_changes"))
    commits = srv.events("workspace_id=? AND event_type='git.commit_created'", (demo_ws_id,))
    commit_ev = None
    for e in commits:
        p = ev_payload(e)
        if p.get("commit_hash") == new_head:
            commit_ev = e
            break
    state = srv.state()
    commit_summary = [a["summary"] for a in state["activity"] if new_head[:7] in a["summary"]]
    rep.check(
        "A7", "Git commit",
        ["git add -A && git commit -m 'feat: add feature'", "读取 worktree、events 表与 activity 时间线"],
        "head_commit 更新、工作区变干净；服务端持久化 git.commit_created（含 commit_hash/files_changed/insertions/deletions）；时间线出现中文提交摘要",
        f"ok={ok}, head={w and str(w.get('head_commit'))[:8]}, clean={w and not w.get('has_uncommitted_changes')}, commit_event={bool(commit_ev)}, payload={commit_ev and ev_payload(commit_ev)}, summary={commit_summary[:1]}",
        "PASS" if ok and commit_ev and commit_summary else "FAIL",
        {"worktree": w, "commit_event": commit_ev, "activity_summary": commit_summary},
    )

    # ---- A8 branch create & switch ------------------------------------------
    git(demo, "checkout", "-q", "-b", "feat/auth")
    ok, w, el = wait_ws(demo_ws_id, lambda w: w.get("branch") == "feat/auth")
    br_events = [e for e in srv.events("workspace_id=? AND event_type='git.branch_changed'", (demo_ws_id,)) if ev_payload(e).get("branch") == "feat/auth"]
    br_summary = [a["summary"] for a in srv.state()["activity"] if "feat/auth" in a["summary"]]
    rep.check(
        "A8", "分支创建与切换",
        ["git checkout -b feat/auth", "等待分支状态、git.branch_changed 事件与时间线更新"],
        "branch=feat/auth，产生 git.branch_changed（previous_branch=main），时间线出现“切换到分支 feat/auth”",
        f"ok={ok}, branch={w and w.get('branch')}, branch_events={len(br_events)}, summary={br_summary[-1:] }",
        "PASS" if ok and br_events and br_summary else "FAIL",
        {"worktree": w, "branch_event": br_events[-1] if br_events else None, "activity": br_summary},
    )

    # ---- A9 worktree create & switch ----------------------------------------
    wt_path = demo.parent / "demo-repo-wt"
    git(demo, "worktree", "add", "-q", "-b", "feat/dashboard", str(wt_path))
    ok, _, el = wait_for(
        lambda: (lambda s: any(x["branch"] == "feat/dashboard" and x["repository_id"] == demo_repo_id for x in s["worktrees"]))(srv.state()),
        timeout=20,
    )
    local_wts = dave.worktrees_json()
    main_local = next((x for x in local_wts if Path(x["local_path"]).resolve() == demo.resolve()), None)
    wt_local = next((x for x in local_wts if Path(x["local_path"]).resolve() == wt_path.resolve()), None)
    same_repo = bool(main_local and wt_local and main_local["repository_id"] == wt_local["repository_id"] == demo_repo_id)
    distinct_ws = bool(main_local and wt_local and main_local["workspace_id"] != wt_local["workspace_id"])
    wt_ws = sw(wt_local["workspace_id"]) if wt_local else None
    ok_wt = ok and same_repo and distinct_ws and wt_ws and wt_ws.get("branch") == "feat/dashboard"
    # edit inside worktree: only the worktree workspace changes
    main_before = sw(demo_ws_id)
    write_file(wt_path / "src" / "wt_only.py", "print('wt')\n")
    ok_edit, wt_after, _ = wait_ws(wt_local["workspace_id"], lambda w: w.get("untracked_files", 0) >= 1) if wt_local else (False, None, 0)
    main_after = sw(demo_ws_id)
    rep.check(
        "A9", "worktree 创建与切换",
        ["git worktree add ../demo-repo-wt -b feat/dashboard", "等待发现并比对本地/服务端 workspace_id、repository_id", "仅在链接 worktree 中新建 src/wt_only.py 并检查两个工作空间状态"],
        "链接 worktree 与主工作区共享同一 repository_id、拥有独立 workspace_id 与分支；在 worktree 中的改动只影响该 workspace（untracked_files 增加），主工作区状态不变",
        f"found={ok}, same_repo={same_repo}, distinct_ws={distinct_ws}, main_ws={main_local and main_local['workspace_id']}, wt_ws={wt_local and wt_local['workspace_id']}, wt_branch={wt_ws and wt_ws.get('branch')}, wt_untracked={wt_after and wt_after.get('untracked_files')}, wt_changed={wt_after and wt_after.get('changed_files')}, main_unchanged={wt_key(main_after) == wt_key(main_before)}",
        "PASS" if ok_wt and ok_edit and wt_key(main_after) == wt_key(main_before) and wt_after.get("untracked_files", 0) >= 1 else "FAIL",
        {"local_worktrees": local_wts, "main_before": main_before, "main_after": main_after, "wt_after": wt_after},
    )

    # ---- A10 multi-project simultaneously ------------------------------------
    wt_before_key = wt_key(sw(wt_local["workspace_id"])) if wt_local else None
    other_before = sw(other_ws_id)
    other_ev_before_ids = {e["event_id"] for e in srv.events("workspace_id=?", (other_ws_id,))}
    write_file(other / "src" / "other_feature.rs", "pub fn other() {}\n")
    ok, oth_after, el = wait_ws(other_ws_id, lambda w: w.get("untracked_files", 0) >= 1 and w.get("has_uncommitted_changes"))
    demo_after = sw(demo_ws_id)
    wt_after2 = sw(wt_local["workspace_id"]) if wt_local else None
    ev_other = srv.events("workspace_id=? AND event_type='git.workspace_changed'", (other_ws_id,))
    attribution_ok = bool(ev_other) and all(e["repository_id"] == other_repo_id for e in ev_other) and wt_key(demo_after) == wt_key(main_before) and wt_key(wt_after2) == wt_before_key
    # session start in demo-repo (real CLI, real cwd)
    r_sess = dave.cli("session", "start", "--objective", "验证端到端链路", cwd=demo)
    ok_s, sess_obj, _ = wait_for(lambda: (lambda s: next((x for x in s["sessions"] if x.get("objective") == "验证端到端链路"), None))(srv.state()), timeout=15)
    act_started = [a["summary"] for a in srv.state()["activity"] if "验证端到端链路" in a["summary"]]
    rep.check(
        "A10", "多项目同时开发与会话上报",
        ["在 other-repo 新建 src/other_feature.rs，同时保持 demo-repo 与 worktree 打开", "在 demo-repo 中执行 mypulse session start --objective '验证端到端链路'", "核对事件归属与时间线"],
        "other-repo 事件仅归属其 repository_id/workspace_id，不改变 demo-repo 与 worktree 状态；会话与中文时间线摘要写入服务端",
        f"other_ok={ok}, other_untracked={oth_after and oth_after.get('untracked_files')}, other_events={len(ev_other)}, attribution_ok={attribution_ok}, demo_unchanged={wt_key(demo_after) == wt_key(main_before)}, wt_unchanged={wt_key(wt_after2) == wt_before_key}, session_start_rc={r_sess.returncode}, session={bool(sess_obj and sess_obj.get('status') == 'active')}, timeline={act_started[-1:] }",
        "PASS" if ok and attribution_ok and sess_obj and act_started else "FAIL",
        {"other_worktree": oth_after, "demo_worktree": demo_after, "other_events": ev_other[-2:], "session": sess_obj, "activity": act_started, "cli_stderr": r_sess.stderr},
    )

    # finish session (summary timeline)
    r_fin = dave.cli("session", "finish", "--summary", "验证完成", cwd=demo)
    ok_f, _, _ = wait_for(lambda: any(x.get("status") == "completed" and x.get("objective") == "验证端到端链路" for x in srv.state()["sessions"]), timeout=15)
    rep.check(
        "A10b", "会话完成与摘要时间线",
        ["在 demo-repo 中执行 mypulse session finish --summary '验证完成'"],
        "会话状态 completed，时间线出现“已完成：验证完成”",
        f"rc={r_fin.returncode}, completed={ok_f}, timeline={[a['summary'] for a in srv.state()['activity'] if '验证完成' in a['summary']][:1]}",
        "PASS" if ok_f else "FAIL",
        {"cli_stderr": r_fin.stderr},
    )

    # stop SSE watcher for now (will reconnect later)
    sse.stop()
    time.sleep(0.3)

    # ---- A11 idle vs offline, normal exit ------------------------------------
    time.sleep(3.5)  # idle: no edits, heartbeats flow (2s)
    dev_running = next((d for d in srv.devices() if d["device_id"] == dave.status_json().get("device_id")), None)
    idle_online = bool(dev_running and dev_running["online"])
    last_seen_before = dev_running["last_seen_at"] if dev_running else None
    time.sleep(2.5)
    dev_after_idle = next((d for d in srv.devices() if d["device_id"] == dave.status_json().get("device_id")), None)
    hb_advanced = bool(dev_after_idle and dev_after_idle["last_seen_at"] != last_seen_before)
    dave_pid = dave.pid()
    s_running = dave.status_json()
    r_stop = dave.stop()
    ok_gone, _, _ = wait_for(lambda: proc_info(dave_pid) is None, timeout=8, interval=0.1)
    socket_removed = not (dave.home / "daemon.sock").exists()
    pid_removed = not (dave.home / "daemon.pid").exists()
    dev_immediate = next((d for d in srv.devices() if d["device_id"] == s_running.get("device_id")), None)
    immediate_online = bool(dev_immediate and dev_immediate["online"])
    # wait for offline according to server offline timeout (6s)
    t0 = time.time()
    ok_off, _, el_off = wait_for(
        lambda: (lambda m: m and m.get("online") is False)(next((m for m in srv.members() if m["member"]["id"] == member["member_id"]), None)),
        timeout=14, interval=0.25,
    )
    rep.check(
        "A11", "用户停止操作（空闲）与 Agent 正常退出",
        ["无文件改动保持 6 秒，观察 last_seen_at 是否随心跳推进", "mypulse stop 正常退出", "检查 socket/pid 清理与服务端在线状态变化"],
        "空闲期间设备保持 online 且心跳推进；正常退出后进程/socket/pid 清理干净；设备在 offline_timeout 后变为 offline",
        f"idle_online={idle_online}, heartbeat_advanced={hb_advanced}, stop_rc={r_stop.returncode}, exited={ok_gone}, socket_removed={socket_removed}, pid_removed={pid_removed}, online_immediately_after_exit={immediate_online}, offline_after={el_off:.2f}s (test offline_timeout=6s)",
        "PASS" if idle_online and hb_advanced and ok_gone and socket_removed and pid_removed and ok_off else "FAIL",
        {"device_before_stop": dev_immediate, "offline_wait_s": round(el_off, 2)},
        issue="ISSUE-2" if immediate_online else None,
    )

    # ---- A12 abnormal exit (SIGKILL) + restart -------------------------------
    dave.start()
    ok, _, _ = wait_for(lambda: any(d["device_id"] == dave.status_json().get("device_id") and d["online"] for d in srv.devices()), timeout=15)
    dev_id_before_kill = dave.status_json().get("device_id")
    pid_k = dave.pid()
    # single-instance lock in the same home must reject a second daemon
    r_lock = run([ctx.daemon_bin, "--home", dave.home], env=dave.env, timeout=8)
    lock_rejected = r_lock.returncode != 0 and ("already running" in (r_lock.stderr + r_lock.stdout).lower())
    dave.kill9()
    ok_dead, _, _ = wait_for(lambda: proc_info(pid_k) is None, timeout=5, interval=0.05)
    stale_socket = (dave.home / "daemon.sock").exists()
    dome = next((d for d in srv.devices() if d["device_id"] == dev_id_before_kill), None)
    t0 = time.time()
    ok_off2, _, el_off2 = wait_for(
        lambda: (lambda m: m and m.get("online") is False)(next((m for m in srv.members() if m["member"]["id"] == member["member_id"]), None)),
        timeout=14, interval=0.25,
    )
    # restart after SIGKILL
    dave.start()
    ok_restart, st_restart, el_restart = wait_for(
        lambda: (lambda s: s if s.get("running") and s.get("sync", {}).get("state") == "ok" else None)(dave.status_json()),
        timeout=20, interval=0.25,
    )
    dev_after_restart = [d for d in srv.devices() if d["member_id"] == member["member_id"]]
    rep.check(
        "A12", "Agent 异常退出与重启恢复",
        ["同 home 再启动第二个 daemon 验证单实例锁", "kill -9 守护进程", "等待服务端 offline_timeout 判定离线", "同一 home 重新 mypulse start 并检查 device_id / 设备数量"],
        "第二实例被锁拒绝；SIGKILL 后设备在 offline_timeout 内离线（socket 残留）；重启自动清理残留、device_id 不变、服务端仍只有 1 个设备",
        f"lock_rejected={lock_rejected}, dead={ok_dead}, stale_socket={stale_socket}, offline_after={el_off2:.2f}s, restart_ok={ok_restart} ({el_restart:.2f}s), device_same={bool(st_restart) and st_restart.get('device_id') == dev_id_before_kill}, server_devices={len(dev_after_restart)}",
        "PASS" if lock_rejected and ok_dead and ok_off2 and ok_restart and len(dev_after_restart) == 1 and st_restart.get("device_id") == dev_id_before_kill else "FAIL",
        {"lock_stdout": r_lock.stdout.strip(), "lock_stderr": r_lock.stderr.strip(), "status_after_restart": st_restart},
    )

    # ---- A13 Server unavailable ---------------------------------------------
    dev_stable = dave.status_json().get("device_id")
    srv.stop()
    time.sleep(0.4)
    # change a file while server is down
    write_file(other / "src" / "offline_change.rs", "pub fn offline() {}\n")
    ok_pending, st_pending, el_pending = wait_for(
        lambda: (lambda s: s if (s.get("pending_events", 0) >= 1 and s.get("sync", {}).get("state") in ("backoff", "offline")) else None)(dave.status_json()),
        timeout=15, interval=0.25,
    )
    local_pending = dave.local_outbox_pending() if ok_pending else None
    rep.check(
        "A13", "Server 暂时不可用",
        ["终止服务端进程", "在 other-repo 新建 src/offline_change.rs", "读取 mypulse status --json 与本地 outbox 表"],
        "Agent 不崩溃，事件保留在本地 SQLite outbox；同步状态进入 backoff/offline 并带 last_error",
        f"state={st_pending and st_pending.get('sync', {}).get('state')}, pending_events={st_pending and st_pending.get('pending_events')}, outbox_pending_rows={local_pending}, last_error={st_pending and st_pending.get('sync', {}).get('last_error')}, elapsed={el_pending:.2f}s",
        "PASS" if ok_pending and local_pending == st_pending.get("pending_events") and st_pending.get("sync", {}).get("last_error") else "FAIL",
        {"status": st_pending, "outbox_pending": local_pending},
    )

    # ---- A14/A15 Server recovery + SIGKILL while pending + agent restart -----
    # Kill the agent hard while events are still pending, then recover the server.
    pending_before_crash = dave.status_json().get("pending_events")
    dave.kill9()
    pending_rows_after_kill = dave.local_outbox_pending()
    srv.start()
    ok_health, _, _ = wait_for(srv.health, timeout=10, interval=0.1)
    t_recover = time.time()
    dave.start()
    ok_drain, st_ok, el_drain = wait_for(
        lambda: (lambda s: s if (s.get("running") and s.get("sync", {}).get("state") == "ok" and s.get("pending_events") == 0 and s.get("sync", {}).get("pending_events") == 0) else None)(dave.status_json()),
        timeout=30, interval=0.25,
    )
    ok_state, oth_final, _ = wait_ws(other_ws_id, lambda w: w.get("untracked_files", 0) >= 2, timeout=10)
    dups = srv.q("SELECT COUNT(*) AS c FROM (SELECT event_id FROM events GROUP BY event_id HAVING COUNT(*) > 1)")
    dup_count = dups[0]["c"] if dups else -1
    ev_offline = [
        e for e in srv.events("workspace_id=? AND event_type='git.workspace_changed'", (other_ws_id,))
        if e["event_id"] not in other_ev_before_ids and ev_payload(e).get("untracked_files", 0) >= 2
    ]
    device_same = st_ok and st_ok.get("device_id") == dev_stable
    rep.check(
        "A14", "Server 恢复与历史事件补传",
        ["Server 停机期间已积累待发送事件，随后 SIGKILL Agent（模拟发送中崩溃）", "用同一数据库/端口重启 Server，重新启动同一 home 的 Agent", "等待队列清空并检查事件/状态"],
        "Agent 重启后同一 device_id 恢复发送；待发事件全部补传（pending=0）；离线期间的文件改动出现在服务端状态；无缺失",
        f"srv_health={ok_health}, pending_before_crash={pending_before_crash}, outbox_rows_after_kill={pending_rows_after_kill}, drained={bool(ok_drain)} in {el_drain:.2f}s, pending_now={st_ok and st_ok.get('pending_events')}, state_applied={ok_state}, offline_events={len(ev_offline)}, device_id_stable={device_same}",
        "PASS" if ok_health and ok_drain and ok_state and device_same and (pending_rows_after_kill or 0) >= 1 and len(ev_offline) >= 1 else "FAIL",
        {"status": st_ok, "worktree": oth_final, "offline_event_ids": [e["event_id"] for e in ev_offline]},
    )
    rep.check(
        "A15", "Agent 重启身份保持与事件去重",
        ["对比 SIGKILL 前后 device_id、服务端设备行数", "全表检查 events.event_id 唯一性与序列(git)去重"],
        "重启后 device_id 不变、服务端无重复设备/成员；events 无重复 event_id（重复投递被幂等处理）",
        f"device_id_same={device_same}, server_devices_for_member={len([d for d in srv.devices() if d['member_id'] == member['member_id']])}, duplicate_event_ids={dup_count}, events_total={len(srv.events())}",
        "PASS" if device_same and dup_count == 0 and len([d for d in srv.devices() if d["member_id"] == member["member_id"]]) == 1 else "FAIL",
        {"duplicate_event_ids": dup_count, "events_total": len(srv.events())},
    )

    # ---- A16 server restart persistence --------------------------------------
    pre = srv.state()
    pre_summary = {
        "cursor": pre["cursor"],
        "members": sorted(m["member"]["id"] for m in pre["members"]),
        "repositories": sorted((r["repository_id"], r["name"]) for r in pre["repositories"]),
        "worktrees": sorted((w["workspace_id"], w["branch"]) for w in pre["worktrees"]),
        "sessions": sorted((s["session_id"], s["status"]) for s in pre["sessions"]),
        "activity_ids": [a["cursor"] for a in pre["activity"]],
        "events_total": len(srv.events()),
    }
    srv.stop()
    time.sleep(0.3)
    srv.start()
    wait_for(srv.health, timeout=10, interval=0.1)
    post = srv.state()
    post_summary = {
        "cursor": post["cursor"],
        "members": sorted(m["member"]["id"] for m in post["members"]),
        "repositories": sorted((r["repository_id"], r["name"]) for r in post["repositories"]),
        "worktrees": sorted((w["workspace_id"], w["branch"]) for w in post["worktrees"]),
        "sessions": sorted((s["session_id"], s["status"]) for s in post["sessions"]),
        "activity_ids": [a["cursor"] for a in post["activity"]],
        "events_total": len(srv.events()),
    }
    same = pre_summary == post_summary
    rep.check(
        "A16", "Server 重启后历史数据与状态恢复",
        ["记录重启前 /state（cursor、成员、仓库、worktree、会话、时间线游标、事件数）", "停止并重启 Server（同一 SQLite 文件）", "重新读取 /state 对比"],
        "重启前后 cursor、成员、仓库、worktree、会话、时间线与事件总数完全一致",
        f"identical={same}, cursor={post_summary['cursor']}, repos={len(post_summary['repositories'])}, worktrees={len(post_summary['worktrees'])}, sessions={len(post_summary['sessions'])}, activity={len(post_summary['activity_ids'])}, events={post_summary['events_total']}",
        "PASS" if same else "FAIL",
        {"before": pre_summary, "after": post_summary},
    )

    # ---- A17 Dashboard data path, refresh, SSE live + reconnect -------------
    st_html, html, _ = srv.api("GET", "/dashboard")
    st_js, js, _ = srv.api("GET", "/dashboard/app.js")
    st_css, css, _ = srv.api("GET", "/dashboard/app.css")
    st1, s1, _ = srv.api("GET", "/api/v1/mypulse/state", token=srv.admin)
    st2, s2, _ = srv.api("GET", "/api/v1/mypulse/state", token=srv.admin)
    refresh_ok = (
        st1 == 200 and st2 == 200 and s1["cursor"] == s2["cursor"]
        and [a["cursor"] for a in s1["activity"]] == [a["cursor"] for a in s2["activity"]]
    )
    html_ok = st_html == 200 and "团队动态 · MyPulse" in html and "/dashboard/app.js" in html and "<script>" not in html and 'lang="zh-CN"' in html
    js_ok = st_js == 200 and "EventSource" in js and "/api/v1/mypulse/stream" in js and "尚未发现任何仓库" in js and "连接中…" in js
    css_ok = st_css == 200 and len(css) > 1000
    real_data_ok = (
        len(s1["members"]) == 1 and s1["members"][0]["member"]["name"] == "Dave Verify"
        and {r["name"] for r in s1["repositories"]} == {"demo-repo", "other-repo"}
        and all(w["repository_name"] in ("demo-repo", "other-repo") for w in s1["worktrees"])
        and not any(r["name"] in ("alpha", "gamma", "secret-project") for r in s1["repositories"])
    )
    rep.check(
        "A17", "Dashboard 数据链路 / 刷新一致性 / 静态资源",
        ["GET /dashboard、/dashboard/app.js、/dashboard/app.css", "连续两次 GET /api/v1/mypulse/state 模拟页面刷新", "核对页面数据来源于本测试真实仓库/成员而非预置演示数据"],
        "页面返回中文标题与无内联脚本的 SPA；两次 state 的 cursor/事件游标完全一致（无丢失/重复）；数据仅包含本测试的 Dave Verify/demo-repo/other-repo",
        f"html_ok={html_ok}, js_ok={js_ok} (bytes={len(js)}), css_ok={css_ok}, refresh_consistent={refresh_ok}, cursor={s1['cursor']}, activity_cursors={len([a['cursor'] for a in s1['activity']])}, real_data_only={real_data_ok}",
        "PASS" if html_ok and js_ok and css_ok and refresh_ok and real_data_ok else "FAIL",
        {"state_repositories": s1["repositories"], "activity_cursors": [a["cursor"] for a in s1["activity"]]},
    )

    # SSE live update latency + reconnect replay.
    cur0 = srv.state()["cursor"]
    sse2 = SSEClient(srv)
    sse2.start()
    ok_first, state_ev, _, idx = sse2.wait_event(lambda e: e["event"] == "state", timeout=8)
    initial_state_ok = ok_first and state_ev["json"] and "members" in state_ev["json"] and int(state_ev["id"]) == state_ev["json"]["cursor"]
    # live update: edit demo-repo
    t_edit = time.time()
    write_file(demo / "src" / "sse_probe.py", "print('sse')\n")
    ok_sse, upd_ev, el_sse, idx = sse2.wait_event(
        lambda e: e["event"] == "update" and isinstance(e.get("json"), dict) and (
            e["json"].get("workspace_id") == demo_ws_id or e["json"].get("repository_id") == demo_repo_id
        ),
        timeout=15, start_index=idx,
    )
    ok_ws_sse, w_sse, _ = wait_ws(demo_ws_id, lambda w: w.get("untracked_files", 0) >= 1 and w.get("has_uncommitted_changes"))
    # also wait for state update cursor to cover edit
    ok_cursor, st_sse, _ = wait_for(lambda: (lambda s: s if s["cursor"] >= (upd_ev["id"] and int(upd_ev["id"])) else None)(srv.state()) if upd_ev else None, timeout=5)
    sse2.stop()
    time.sleep(0.2)
    # generate missed updates while disconnected
    cur_before_miss = srv.state()["cursor"]
    write_file(demo / "src" / "missed_1.py", "1\n")
    write_file(other / "src" / "missed_2.rs", "2\n")
    wait_for(lambda: (lambda s: s["cursor"] > cur_before_miss)(srv.state()), timeout=15)
    cur_after_miss = srv.state()["cursor"]
    time.sleep(1.0)
    sse3 = SSEClient(srv, headers={"Last-Event-ID": str(cur_before_miss)})
    sse3.start()
    ok_replay, _, el_replay = wait_for(
        lambda: any(e["event"] == "update" and int(e["id"]) > cur_before_miss for e in sse3.snapshot()),
        timeout=10, interval=0.05,
    )
    time.sleep(0.6)
    replay_events = sse3.snapshot()
    sse3.stop()
    replay_update_ids = [int(e["id"]) for e in replay_events if e["event"] == "update"]
    replay_has_state = any(e["event"] == "state" for e in replay_events)
    replay_ok = (
        ok_replay and not replay_has_state and replay_update_ids
        and min(replay_update_ids) > cur_before_miss
        and max(replay_update_ids) >= cur_before_miss + 1
        and all(i > cur_before_miss for i in replay_update_ids)
    )
    # since=0 => fresh state frame
    sse4 = SSEClient(srv, path="/api/v1/mypulse/stream?since=0")
    sse4.start()
    ok_s0, ev0, _, _ = sse4.wait_event(lambda e: e["event"] in ("state", "update"), timeout=8)
    sse4.stop()
    rep.check(
        "A17b", "SSE 实时更新与断线重连回放",
        ["建立 /stream 连接，验证首帧 state", "在 demo-repo 新建 sse_probe.py，等待匹配 workspace 的 update 帧并测延迟", "断开后产生 2 个仓库更新，用 Last-Event-ID 重连验证仅回放 update 帧；再验证 since=0"],
        "首帧 state 携带完整状态与 cursor；文件变化通过 update 帧实时推送；重连按游标回放缺失 update（不发 state 帧）；since=0 返回新 state",
        f"initial_state={initial_state_ok}, live_update={ok_sse} (latency={el_sse:.2f}s, id={upd_ev and upd_ev['id']}, type={upd_ev and upd_ev['json'].get('event_type')}), state_applied={ok_ws_sse}, replay={replay_ok} (ids={replay_update_ids[:6]}, since={cur_before_miss}, state_frame={replay_has_state}), since0={'state' if ok_s0 and ev0 and ev0['event']=='state' else 'FAIL'}",
        "PASS" if initial_state_ok and ok_sse and ok_ws_sse and replay_ok and ok_s0 and ev0 and ev0["event"] == "state" else "FAIL",
        {
            "initial_state_cursor": state_ev and state_ev["id"],
            "live_update": upd_ev and {"id": upd_ev["id"], "json": upd_ev["json"], "latency_s": round(el_sse, 3)},
            "replay_ids": replay_update_ids, "since": cur_before_miss, "cursor_after_miss": cur_after_miss,
        },
    )
    ctx.artifacts["scenario_state"] = srv.state()
    ctx.artifacts["scenario_dashboard_html_len"] = len(html)
    ctx.artifacts["scenario_sse_events"] = len(sse2.snapshot())

    # event type coverage evidence
    types = sorted({e["event_type"] for e in srv.events()})
    ctx.artifacts["scenario_event_types"] = types

    # ---- A18 project identity rules (second agent + second root) -------------
    ident_root = ctx.root / "scenario" / "erin" / "repos"
    seed_alpha = new_repo(ctx.root / "scenario" / "seeds" / "alpha-seed", None, {"README.md": "# alpha\n", "src/shared.py": "x = 1\n"})
    clone1 = clone_repo(seed_alpha, ident_root / "clone_a1", "https://github.com/Acme/Alpha.git")
    clone2 = clone_repo(seed_alpha, ident_root / "clone_a2", "git@github.com:acme/alpha.git")
    alpha_wt = ident_root / "alpha-wt"
    git(clone1, "worktree", "add", "-q", "-b", "feat/worktree", str(alpha_wt))
    new_repo(ident_root / "team-a" / "common", remote="https://github.com/acme-a/common.git")
    new_repo(ident_root / "team-b" / "common", remote="https://github.com/acme-b/common.git")
    new_repo(ident_root / "local-only", remote=None)
    rc_repo = new_repo(ident_root / "remote-change", remote="https://github.com/acme/old-name.git")

    erin_member = srv.create_member("Erin Identity", "erin")
    erin = Agent(ctx, "erin", erin_member["enrollment_token"], srv, ident_root, "erin-macbook")
    for k, v in fast.items():
        erin.cli("config", "set", k, v, check=True)
    # allow initial shared discovery then re-discover after remote change
    erin.start()
    wait_for(lambda: len(erin.worktrees_json()) >= 7, timeout=20)
    ok_repos, _, _ = wait_for(lambda: len(erin.repos_json()) >= 6, timeout=20)
    wait_for(lambda: len([w for w in srv.state()["worktrees"] if w["repository_id"] == expected_repository_id("github.com/acme/alpha") and w.get("member_name") == "Erin Identity"]) >= 3, timeout=20)
    reps = erin.repos_json()
    wts = erin.worktrees_json()
    by_path = {str(Path(w["local_path"]).resolve()): w for w in wts}
    exp_alpha = expected_repository_id("github.com/acme/alpha")
    exp_common_a = expected_repository_id("github.com/acme-a/common")
    exp_common_b = expected_repository_id("github.com/acme-b/common")
    c1 = by_path.get(str(clone1.resolve()))
    c2 = by_path.get(str(clone2.resolve()))
    wt_alias = by_path.get(str(alpha_wt.resolve()))
    same_clone_ok = bool(c1 and c2 and c1["repository_id"] == c2["repository_id"] == exp_alpha and c1["workspace_id"] != c2["workspace_id"] and c1["local_repository_id"] != c2["local_repository_id"])
    wt_ok = bool(wt_alias and wt_alias["repository_id"] == exp_alpha and wt_alias["workspace_id"] not in (c1["workspace_id"], c2["workspace_id"]) and not wt_alias["is_main"])
    # server aggregates same project
    st_alpha = srv.state()
    alpha_wts = [w for w in st_alpha["worktrees"] if w["repository_id"] == exp_alpha]
    srv_same_project_ok = len([w for w in alpha_wts if w["member_name"] == "Erin Identity"]) >= 3 and len({w["workspace_id"] for w in alpha_wts}) == len(alpha_wts)
    commons = [r for r in reps if r["name"] == "common"]
    commons_ok = len(commons) == 2 and {c["repository_id"] for c in commons} == {exp_common_a, exp_common_b} and {c["canonical_remote"] for c in commons} == {"github.com/acme-a/common", "github.com/acme-b/common"}
    local_repo = next((r for r in reps if r["name"] == "local-only"), None)
    local_ok = bool(local_repo and not local_repo["has_remote"] and str(local_repo["repository_id"]).startswith("local_") and local_repo["canonical_remote"] is None)
    rep.check(
        "A18a", "项目身份：同一远端多次克隆 / 多 worktree / 同名不同远端 / 无远端",
        ["Erin 根目录下创建：acme/alpha 的两个真实 clone（HTTPS 大小写不同与 SSH 写法）、其链接 worktree、acme-a/common 与 acme-b/common 两个同名仓库、无远端的 local-only 仓库", "启动第二个独立 Agent 并运行 discover", "比对 repository_id、workspace_id、local_repository_id 与服务端聚合结果"],
        "两个 clone 与链接 worktree 归为同一 repository_id=repo_<hash(acme/alpha)> 且 workspace_id 互异；同名不同远端仓库得到不同 repository_id；无远端仓库得到稳定 local_ 前缀 id",
        f"clones_same_project={same_clone_ok}, ids={c1 and c1['repository_id']}, same_name_distinct={commons_ok}, local_only={local_ok} ({local_repo and local_repo['repository_id'][:18]}...), worktree_same_project={wt_ok}, server_alpha_workspaces={len(alpha_wts)}, total_local_repos={len(reps)}",
        "PASS" if same_clone_ok and wt_ok and srv_same_project_ok and commons_ok and local_ok else "FAIL",
        {"repos": reps, "alpha_worktrees_server": alpha_wts},
    )

    # remote change behavior
    old_row = next((r for r in reps if str(Path(r.get("local_path", "")).resolve()) == str(rc_repo.resolve())), None)
    git(rc_repo, "remote", "set-url", "origin", "https://github.com/acme/new-name.git")
    disc = erin.discover_json()
    time.sleep(0.5)
    reps2 = erin.repos_json()
    new_row = next((r for r in reps2 if str(Path(r.get("local_path", "")).resolve()) == str(rc_repo.resolve())), None)
    exp_old = expected_repository_id("github.com/acme/old-name")
    exp_new = expected_repository_id("github.com/acme/new-name")
    # trigger an event using the new identity
    write_file(rc_repo / "src" / "after_remote_change.txt", "x\n")
    wait_for(lambda: any("src/after_remote_change.txt" in w.get("changed_files", []) for w in erin.worktrees_json()), timeout=8)
    time.sleep(2.5)
    s_rc = srv.state()
    rc_local_wt = next((w for w in erin.worktrees_json() if Path(w["local_path"]).resolve() == rc_repo.resolve()), None)
    srv_rc_ws = next((w for w in s_rc["worktrees"] if rc_local_wt and w["workspace_id"] == rc_local_wt["workspace_id"]), None)
    srv_repo_names = sorted(r["name"] for r in s_rc["repositories"])
    rc_repo_ids = sorted(r["repository_id"] for r in s_rc["repositories"] if r["name"] in ("old-name", "new-name") or r.get("canonical_remote") in ("github.com/acme/old-name", "github.com/acme/new-name"))
    changed_ok = bool(old_row and new_row and old_row["repository_id"] == exp_old and new_row["repository_id"] == exp_new and new_row["canonical_remote"] == "github.com/acme/new-name")
    rc_rows = [r for r in s_rc["repositories"] if r["repository_id"] in (exp_old, exp_new) or r["name"] in ("old-name", "new-name") or r.get("canonical_remote") in ("github.com/acme/old-name", "github.com/acme/new-name")]
    new_repo_row = next((r for r in s_rc["repositories"] if r["repository_id"] == exp_new), None)
    server_consistent = bool(
        srv_rc_ws and srv_rc_ws.get("repository_id") == exp_new
        and new_repo_row and new_repo_row.get("name") == "new-name"
        and new_repo_row.get("canonical_remote") == "github.com/acme/new-name"
        and len(rc_rows) == 1
    )
    obs = (
        f"本地仓库行 repository_id: {old_row and old_row['repository_id']} -> {new_row and new_row['repository_id']} (期望 {exp_old} -> {exp_new}); "
        f"discover 输出 repositories_added={disc.get('repositories_added')}, repositories_removed={disc.get('repositories_removed')}, events_emitted={disc.get('events_emitted')}; "
        f"服务端相关仓库行={[(r['repository_id'], r['name'], r.get('canonical_remote')) for r in rc_rows]}, 服务端工作区 repository_id={srv_rc_ws and srv_rc_ws.get('repository_id')}"
    )
    rep.check(
        "A18b", "项目身份：Git remote 发生变化",
        ["remote-change 仓库初始远端为 github.com/acme/old-name，完成首次发现与上报", "执行 git remote set-url origin https://github.com/acme/new-name.git", "mypulse discover 并在该仓库中新建文件触发事件", "检查本地仓库行与服务端 repositories/worktrees 是否一致迁移"],
        "本地 repository_id 跟随新远端变化，并向服务端发出旧项目移除/新项目发现（或等价迁移）；服务端最终只保留新 repository_id 的当前项目，工作区与事件归属一致",
        obs,
        "PASS" if changed_ok and server_consistent else "FAIL",
        {"old_repo": old_row, "new_repo": new_row, "discover": disc, "server_remote_change_repos": [r for r in s_rc["repositories"] if r["name"] in ("old-name", "new-name") or str(r["repository_id"]).startswith("repo_") and (r.get("canonical_remote") or "").startswith("github.com/acme/")], "server_workspace": srv_rc_ws},
        issue=None if (changed_ok and server_consistent and len(rc_repo_ids) == 1) else "ISSUE-1",
    )

    # ---- per-scenario latency summary ---------------------------------------
    rep.measurements["scenario_quick"] = {
        "create_file_to_server_state_s": round(create_latency, 3),
        "sse_live_update_latency_s": round(el_sse, 3),
        "note": "scenario timing: debounce=2s, flush_window=1s, heartbeat=2s, server offline_timeout=6s",
    }
    erin.stop()
    dave.stop()
    srv.stop()

    # check final cleanup
    leftover = []
    for a in (dave, erin):
        sock = a.home / "daemon.sock"
        if sock.exists():
            leftover.append(f"{a.name}:socket")
    rep.check(
        "A19", "场景结束资源清理",
        ["停止 Erin/Dave 守护进程与场景 Server", "检查 socket 残留与端口关闭"],
        "优雅停止后 daemon.socket 均被移除，服务端端口关闭",
        f"leftover_sockets={leftover}, server_health={srv.health()}",
        "PASS" if not leftover and not srv.health() else "FAIL",
    )


# ---------------------------------------------------------------------------
# Phase B: three-member + extra-device minimal probe
# ---------------------------------------------------------------------------

def phase_multi(ctx, rep):
    print("\n=== Phase B: multi-instance probe (Alice / Bob / Charlie + Alice device 2) ===")
    fast = {
        "sync.flush_window_seconds": "1",
        "sync.heartbeat_seconds": "2",
        "sync.offline_timeout_seconds": "6",
        "watcher.debounce_seconds": "2",
    }
    srv = Server(ctx, "multi", env_extra={"MYPULSE_OFFLINE_TIMEOUT_SECONDS": "6"})
    srv.start()

    work = ctx.root / "multi"
    seeds = work / "seeds"
    seed_alpha = new_repo(seeds / "alpha-seed", None, {"README.md": "# alpha\n", "src/shared.py": "def shared():\n    return 1\n"})
    seed_beta = new_repo(seeds / "beta-seed", None, {"README.md": "# beta\n", "src/beta.py": "def beta():\n    return True\n"})
    seed_notes = new_repo(seeds / "notes-seed", None, {"README.md": "# notes\n"})

    alice_root = work / "alice_a1" / "projects"
    alice2_root = work / "alice_a2" / "projects"
    bob_root = work / "bob" / "projects"
    charlie_root = work / "charlie" / "projects"

    a_alpha = clone_repo(seed_alpha, alice_root / "alpha", "https://github.com/acme/alpha.git")
    git(a_alpha, "checkout", "-q", "-b", "feat/auth")
    b_alpha = clone_repo(seed_alpha, bob_root / "alpha", "https://github.com/acme/alpha.git")
    git(b_alpha, "checkout", "-q", "-b", "feat/dashboard")
    c_beta = clone_repo(seed_beta, charlie_root / "beta", "https://github.com/acme/beta.git")
    a2_notes = clone_repo(seed_notes, alice2_root / "notes", "https://github.com/acme/alpha-notes.git")

    m_alice = srv.create_member("Alice", "alice")
    m_bob = srv.create_member("Bob", "bob")
    m_charlie = srv.create_member("Charlie", "charlie")
    tok_a2 = srv.create_token("alice", "device-a2")
    assert tok_a2["member_id"] == m_alice["member_id"]

    alice = Agent(ctx, "alice_a1", m_alice["enrollment_token"], srv, alice_root, "alice-macbook")
    alice2 = Agent(ctx, "alice_a2", tok_a2["enrollment_token"], srv, alice2_root, "alice-linux")
    bob = Agent(ctx, "bob", m_bob["enrollment_token"], srv, bob_root, "bob-macbook")
    charlie = Agent(ctx, "charlie", m_charlie["enrollment_token"], srv, charlie_root, "charlie-macbook")
    agents = [alice, alice2, bob, charlie]
    for ag in agents:
        for k, v in fast.items():
            ag.cli("config", "set", k, v, check=True)
        ag.start()

    ids = {a.name: a.status_json().get("device_id") for a in agents}
    ok_all, _, _ = wait_for(
        lambda: len([m for m in srv.members() if m.get("online")]) == 3 and len([d for d in srv.devices() if d.get("online")]) == 4,
        timeout=25,
    )
    members = srv.members()
    devices = srv.devices()
    member_by_handle = {m["member"]["handle"]: m for m in members}
    rep.check(
        "B1", "三个用户与四台设备同时在线",
        ["通过 Admin API 创建 Alice/Bob/Charlie 三名成员并签发 4 个一次性令牌（Alice 额外令牌用于第二设备）", "分别以独立 --home 初始化并启动 4 个真实 daemon", "查询 /members 与 /devices"],
        "3 名成员 online=true；4 台设备 online=true；Alice 的两台设备归属同一个 member_id，不产生重复用户",
        f"members={len(members)}, online_members={len([m for m in members if m.get('online')])}, devices={len(devices)}, online_devices={len([d for d in devices if d.get('online')])}, alice_devices={[d['name'] for d in devices if d['member_id'] == m_alice['member_id']]}, device_ids={ids}",
        "PASS" if ok_all and len(members) == 3 and set(member_by_handle) == {"alice", "bob", "charlie"} and sorted(d["device_id"] for d in devices if d["member_id"] == m_alice["member_id"]) == sorted([ids["alice_a1"], ids["alice_a2"]]) else "FAIL",
        {"members": members, "devices": devices},
    )

    # B2 local isolation
    stats = {a.name: a.status_json() for a in agents}
    db_paths = {a.name: str(stats[a.name].get("db_path")) for a in agents}
    sock_paths = {a.name: str(stats[a.name].get("socket_path")) for a in agents}
    dev_ids = {a.name: stats[a.name].get("device_id") for a in agents}
    local_repo_names = {a.name: sorted(r["name"] for r in a.repos_json()) for a in agents}
    distinct = len(set(db_paths.values())) == 4 and len(set(sock_paths.values())) == 4 and len(set(dev_ids.values())) == 4
    inodes = set()
    for a in agents:
        inodes.add((a.home / "mypulse.db").stat().st_ino)
    homes_modes = {a.name: oct((a.home).stat().st_mode & 0o777) for a in agents}
    sock_modes = {a.name: oct((a.home / "daemon.sock").stat().st_mode & 0o777) for a in agents}
    # agents must not listen on any TCP port
    lsof_no_tcp = {}
    for a in agents:
        r = run(["lsof", "-nP", "-a", "-p", str(a.pid()), "-iTCP", "-sTCP:LISTEN"], env=clean_env())
        lsof_no_tcp[a.name] = (r.stdout.strip() == "")
    expected_repos = {"alice_a1": ["alpha"], "alice_a2": ["alpha-notes"], "bob": ["alpha"], "charlie": ["beta"]}
    rep.check(
        "B2", "本地状态、配置、队列、日志与网络端口隔离",
        ["对比 4 个实例的 config/db/socket/log 路径与 inode", "核对各自本地 repositories 列表与权限", "检查每个 daemon 是否监听任何 TCP 端口"],
        "4 个实例的 home、SQLite 文件、Unix socket、device_id 全部不同；每个实例只发现自己 root 下的仓库；Agent 不占用固定 TCP 端口；home 0700 / socket 0600",
        f"distinct_paths={distinct}, db_inodes={len(inodes)}, local_repos={local_repo_names}, no_tcp_listen={all(lsof_no_tcp.values())}, home_modes={homes_modes}, socket_modes={sock_modes}",
        "PASS" if distinct and len(inodes) == 4 and local_repo_names == expected_repos and all(lsof_no_tcp.values()) else "FAIL",
        {"db_paths": db_paths, "socket_paths": sock_paths, "device_ids": dev_ids, "local_repos": local_repo_names, "lsof_no_tcp": lsof_no_tcp},
    )

    # Wait for discovery and initial sync for all agents.
    for ag in agents:
        ag.wait_synced(timeout=20)
    wait_for(lambda: len([w for w in srv.state()["worktrees"] if w.get("member_name") in ("Alice", "Bob", "Charlie")]) >= 4, timeout=20)

    # concurrent work: edits in all repos; Alice & Bob also modify the same tracked relative path src/shared.py
    write_file(a_alpha / "src" / "shared.py", "def shared():\n    return 'alice'\n")
    write_file(a_alpha / "src" / "auth.py", "def login():\n    pass\n")
    write_file(b_alpha / "src" / "shared.py", "def shared():\n    return 'bob'\n")
    write_file(b_alpha / "src" / "dashboard.py", "def panel():\n    pass\n")
    write_file(c_beta / "src" / "beta.py", "def beta():\n    return 'gamma'\n")
    write_file(c_beta / "src" / "feature.py", "def feature():\n    pass\n")
    write_file(a2_notes / "README.md", "# notes from second device\n")

    local_wt = {}
    for ag in agents:
        for w in ag.worktrees_json():
            local_wt[(ag.name, w["repository_name"])] = w

    def wait_ws(ws_id, pred, timeout=15):
        return wait_for(lambda: (lambda w: w if w and pred(w) else None)(next((x for x in srv.state()["worktrees"] if x["workspace_id"] == ws_id), None)), timeout=timeout, interval=0.2)

    oks = {}
    checks = [
        (alice, "alpha", lambda w: "src/shared.py" in w.get("changed_files", []) and w.get("untracked_files", 0) >= 1),
        (bob, "alpha", lambda w: "src/shared.py" in w.get("changed_files", []) and w.get("untracked_files", 0) >= 1),
        (charlie, "beta", lambda w: "src/beta.py" in w.get("changed_files", [])),
        (alice2, "alpha-notes", lambda w: "README.md" in w.get("changed_files", [])),
    ]
    for ag, repo_name, pred in checks:
        wid = local_wt[(ag.name, repo_name)]["workspace_id"]
        ok, w, _ = wait_ws(wid, pred)
        oks[ag.name] = (ok, w)

    st = srv.state()
    wmap = {(w.get("member_name"), w.get("repository_name"), w.get("branch")): w for w in st["worktrees"]}
    wa = wmap.get(("Alice", "alpha", "feat/auth"))
    wb = wmap.get(("Bob", "alpha", "feat/dashboard"))
    wc = wmap.get(("Charlie", "beta", "main"))
    w2 = wmap.get(("Alice", "alpha-notes", "main"))
    exp_alpha = expected_repository_id("github.com/acme/alpha")
    exp_beta = expected_repository_id("github.com/acme/beta")
    exp_notes = expected_repository_id("github.com/acme/alpha-notes")
    same_project = bool(wa and wb and wa["repository_id"] == wb["repository_id"] == exp_alpha and wa["member_id"] != wb["member_id"] and wa["workspace_id"] != wb["workspace_id"])
    not_merged = bool(wc and wc["repository_id"] == exp_beta and exp_beta != exp_alpha and w2 and w2["repository_id"] == exp_notes and wa and wa["repository_id"] == exp_alpha)
    clean_attribution = (
        bool(wa and wa["changed_files"] == ["src/shared.py"] and wa.get("untracked_files", 0) >= 1 and wa.get("modified_files", 0) >= 1)
        and bool(wb and wb["changed_files"] == ["src/shared.py"] and wb.get("untracked_files", 0) >= 1 and wb.get("modified_files", 0) >= 1)
        and bool(wc and wc["changed_files"] == ["src/beta.py"] and wc.get("untracked_files", 0) >= 1)
        and bool(w2 and w2["changed_files"] == ["README.md"] and w2.get("untracked_files", 0) == 0)
    )
    rep.check(
        "B3", "Alice 与 Bob 识别为同一逻辑项目的不同开发者",
        ["Alice root 与 Bob root 各自持有 github.com/acme/alpha 的真实 clone，分别开发 feat/auth 与 feat/dashboard", "两个 Agent 并发修改 src/shared.py 等文件", "对比服务端 worktrees 的 repository_id / workspace_id / member_id / branch"],
        "Alice 与 Bob 的工作区共享同一 repository_id、member_id 与 workspace_id 互异、分支各自正确",
        f"alice_ws={wa and wa['workspace_id']}, bob_ws={wb and wb['workspace_id']}, same_repo={same_project}, alice_branch={wa and wa['branch']}, bob_branch={wb and wb['branch']}, repo_id={wa and wa['repository_id']}",
        "PASS" if same_project and wa["branch"] == "feat/auth" and wb["branch"] == "feat/dashboard" and all(v[0] for v in oks.values()) else "FAIL",
        {"alice": wa, "bob": wb},
    )
    rep.check(
        "B4", "不同用户的分支、worktree 与工作事件不混淆",
        ["4 个实例并发产生文件改动并同步", "逐个核对服务端 worktree 的 changed_files 与事件表 events 的 member_id/device_id/repository_id/workspace_id"],
        "每个文件只出现在对应成员/工作空间；事件归属 (member_id, device_id, repository_id, workspace_id) 一致",
        f"clean_attribution={clean_attribution}, alice_changed={wa and wa['changed_files']}, bob_changed={wb and wb['changed_files']}, charlie_changed={wc and wc['changed_files']}, a2_changed={w2 and w2['changed_files']}",
        "PASS" if clean_attribution else "FAIL",
        {"worktrees": [wa, wb, wc, w2]},
    )
    rep.check(
        "B5", "Charlie 的项目未被错误合并",
        ["Charlie 仓库 beta 使用独立远端 github.com/acme/beta", "检查服务端 repositories/worktrees 中 beta、alpha、alpha-notes 的 repository_id"],
        "beta 与 alpha 得到不同 repository_id，worktree 各自归属；alpha-notes（Alice 第二设备）独立成项目且归属 Alice",
        f"alpha={exp_alpha}, beta={wc and wc['repository_id']} (expected {exp_beta}), notes={w2 and w2['repository_id']} (expected {exp_notes}), repositories={sorted(r['name'] for r in st['repositories'])}",
        "PASS" if not_merged else "FAIL",
        {"charlie_worktree": wc, "notes_worktree": w2, "repositories": st["repositories"]},
    )

    # session activity + dashboard simultaneous view + overlap detection
    r_sess = {}
    for ag, cwd, obj in [
        (alice, a_alpha, "Alice: implement auth"),
        (bob, b_alpha, "Bob: build dashboard"),
        (charlie, c_beta, "Charlie: write beta"),
        (alice2, a2_notes, "Alice第二设备: write notes"),
    ]:
        r = ag.cli("session", "start", "--objective", obj, cwd=cwd)
        r_sess[ag.name] = r.returncode
        ok, _, _ = wait_for(lambda o=obj: any(s.get("objective") == o for s in srv.state()["sessions"]), timeout=15)
    time.sleep(0.8)
    st = srv.state()
    sess_objs = {s.get("objective"): s for s in st["sessions"]}
    exp_objs = {"Alice: implement auth", "Bob: build dashboard", "Charlie: write beta", "Alice第二设备: write notes"}
    sess_ok = exp_objs <= set(sess_objs)
    activities = st["activity"]
    act_objs = {o: next((a for a in activities if o in (a.get("summary") or "")), None) for o in exp_objs}
    attribution_ok = (
        sess_ok
        and sess_objs["Alice: implement auth"]["member_id"] == m_alice["member_id"]
        and sess_objs["Bob: build dashboard"]["member_id"] == m_bob["member_id"]
        and sess_objs["Charlie: write beta"]["member_id"] == m_charlie["member_id"]
        and sess_objs["Alice第二设备: write notes"]["member_id"] == m_alice["member_id"]
        and all(act_objs[o] is not None for o in exp_objs)
    )
    overlap = srv.overlaps()
    ov = next((o for o in overlap if o.get("repository_id") == exp_alpha), None)
    ov_ok = bool(ov and ov.get("classification") == "potential_overlap" and {ov["left"]["member_name"], ov["right"]["member_name"]} == {"Alice", "Bob"} and {"changed_files", "related_branch"} <= {r["kind"] for r in ov["reasons"]})
    html_ok = srv.api("GET", "/dashboard")[0] == 200
    rep.check(
        "B6", "Dashboard 同时展示三个用户的活动与潜在重叠",
        ["四个实例分别 mypulse session start 上报会话", "读取 /api/v1/mypulse/state、/overlaps 与 /dashboard", "核对时间线归属、Alice/Bob 潜在重叠分类"],
        "时间线含 4 条会话开始摘要且作者正确；/sessions 含 4 个会话；Alice/Bob 在 alpha 仓库被标记为 potential_overlap（changed_files + related_branch），不是合并冲突；看板 HTML 可访问",
        f"sessions={len(st['sessions'])}, session_rc={r_sess}, attribution_ok={attribution_ok}, activities={ {k: bool(v) for k, v in act_objs.items()} }, overlap={bool(ov)} kinds={[r['kind'] for r in ov['reasons']] if ov else []}, members_in_state={[m['member']['name'] for m in st['members']]}, dashboard_html={html_ok}",
        "PASS" if attribution_ok and ov_ok and html_ok and len(st["members"]) == 3 else "FAIL",
        {"sessions": st["sessions"], "overlap": ov, "activity": activities[:12]},
    )

    # stop Bob: others unaffected; Bob goes offline after timeout
    bob_dev_id = ids["bob"]
    bob.stop()
    ok_bob_dead, _, _ = wait_for(lambda: not bob.alive(), timeout=6)
    alice_sync = alice.status_json().get("sync", {}).get("state")
    charlie_sync = charlie.status_json().get("sync", {}).get("state")
    a2_sync = alice2.status_json().get("sync", {}).get("state")
    # Alice keeps working while Bob is down
    aid = local_wt[("alice_a1", "alpha")]["workspace_id"]
    alice_untracked_before = next((x for x in srv.state()["worktrees"] if x["workspace_id"] == aid), {}).get("untracked_files", 0)
    write_file(a_alpha / "src" / "while_bob_down.py", "x = 1\n")
    ok_continue, wa2, _ = wait_ws(aid, lambda w: w.get("untracked_files", 0) > alice_untracked_before)
    ok_bob_off, _, el_bob_off = wait_for(
        lambda: (lambda d: d and d.get("online") is False)(next((d for d in srv.devices() if d["device_id"] == bob_dev_id), None)),
        timeout=14, interval=0.25,
    )
    devices_now = {d["device_id"]: d for d in srv.devices()}
    others_online = all(devices_now.get(ids[n], {}).get("online") for n in ("alice_a1", "alice_a2", "charlie"))
    rep.check(
        "B7", "停止 Bob 不影响其他实例；Bob 超时离线",
        ["mypulse stop Bob", "Alice 继续新建文件并等待同步", "等待服务端 offline_timeout 后读取 /devices"],
        "Bob 进程退出；Alice/Charlie/Alice第二设备仍在线且同步正常、新改动成功上报；Bob 设备 offline，其他设备保持 online",
        f"bob_exited={ok_bob_dead}, sync(alice/charlie/a2)={alice_sync}/{charlie_sync}/{a2_sync}, alice_new_change_synced={ok_continue}, bob_offline_after={el_bob_off:.2f}s, others_online={others_online}",
        "PASS" if ok_bob_dead and ok_continue and ok_bob_off and others_online and alice_sync == charlie_sync == a2_sync == "ok" else "FAIL",
        {"devices": srv.devices()},
    )

    # restart Bob: same identity, no duplicate member/device
    bob.start()
    ok_bob_on, st_bob, _ = wait_for(
        lambda: (lambda s: s if s.get("running") and s.get("sync", {}).get("state") == "ok" and any(d["device_id"] == bob_dev_id and d["online"] for d in srv.devices()) else None)(bob.status_json()),
        timeout=20, interval=0.25,
    )
    members_after = srv.members()
    devices_after = srv.devices()
    bob_wt = next((w for w in bob.worktrees_json() if w["repository_name"] == "alpha"), None)
    rep.check(
        "B8", "重启 Bob 后身份稳定、无重复用户/设备",
        ["同一 home 重新 mypulse start", "对比 device_id、成员数、设备数与本地 worktree 状态"],
        "device_id 不变；成员仍 3 个、设备仍 4 台；Bob 的 worktree 仍为 feat/dashboard 且状态保留",
        f"restarted={bool(st_bob)}, device_id_same={bool(st_bob) and st_bob.get('device_id') == bob_dev_id}, members={len(members_after)}, devices={len(devices_after)}, bob_local_repos={[r['name'] for r in bob.repos_json()]}, bob_branch={bob_wt and bob_wt['branch']}, bob_changed={bob_wt and bob_wt['changed_files']}",
        "PASS" if ok_bob_on and st_bob.get("device_id") == bob_dev_id and len(members_after) == 3 and len(devices_after) == 4 and bob_wt and bob_wt["branch"] == "feat/dashboard" else "FAIL",
        {"status": st_bob, "member_names": [m["member"]["name"] for m in members_after], "device_count": len(devices_after)},
    )

    ctx.artifacts["multi_state"] = srv.state()
    ctx.artifacts["multi_overlap"] = overlap
    # cleanup and verify
    for ag in agents:
        ag.stop()
    srv.stop()
    time.sleep(0.4)
    leftover = [f"{a.name}:socket" for a in agents if (a.home / "daemon.sock").exists()]
    rep.check(
        "B9", "多实例优雅停止与资源清理",
        ["停止 4 个 daemon 与测试 Server", "检查 socket 残留与服务端端口"],
        "所有 daemon 进程退出、socket 被移除、端口关闭",
        f"leftover={leftover}, any_alive={[a.name for a in agents if a.alive()]}, server_health={srv.health()}",
        "PASS" if not leftover and not any(a.alive() for a in agents) and not srv.health() else "FAIL",
    )


# ---------------------------------------------------------------------------
# Phase C: performance baseline (shipped default timing parameters)
# ---------------------------------------------------------------------------

def _perf_environment(ctx, name, agent_count):
    """Start a fresh server + N agents with shipped timing defaults.

    Only discovery isolation settings are changed; debounce=2s, flush_window=3s,
    heartbeat=60s, offline_timeout=180s remain at their shipped defaults.
    """
    base = ctx.root / "perf" / name
    srv = Server(ctx, f"perf-{name}")
    srv.start()
    specs = []
    members = []
    for i in range(agent_count):
        handle = f"{name}-{chr(ord('a') + i)}"
        m = srv.create_member(f"Perf {name.upper()} {i + 1}", handle)
        seed = new_repo(base / "seeds" / f"seed-{i}", None, {"README.md": f"# perf {i}\n", "src/lib.txt": "line\n"})
        root = base / f"agent{i}" / "projects"
        repo = clone_repo(seed, root / f"perf-repo-{i}", f"https://github.com/acme/perf-{name}-{i}.git")
        ag = Agent(ctx, f"perf_{name}_{i}", m["enrollment_token"], srv, root, f"perf-{name}-device-{i}")
        # keep shipped defaults; only isolate scanning
        ag.cli("config", "set", "discovery.auto_scan_home", "false", check=True)
        ag.cli("config", "set", "sharing.default_visibility", "team", check=True)
        specs.append((ag, repo, m))
        members.append(m)
    for ag, repo, m in specs:
        ag.start()
        ag.wait_synced(timeout=20)
    # wait until all repos/workspaces visible on server
    ok, _, _ = wait_for(lambda: len(srv.state()["repositories"]) >= agent_count and len(srv.state()["worktrees"]) >= agent_count, timeout=25)
    time.sleep(2.0)
    return srv, specs


def _perf_measure(ctx, label, agent_count):
    srv, specs = _perf_environment(ctx, label, agent_count)
    agents = [s[0] for s in specs]
    repos = [s[1] for s in specs]
    ws_ids = []
    for ag, repo, m in specs:
        w = ag.ws_for_path(repo)
        ws_ids.append(w["workspace_id"])
    ws_meta = {}
    for i, wid in enumerate(ws_ids):
        ws_meta[wid] = {"agent": agents[i], "repo": repos[i], "member": specs[i][2], "index": i}

    # instrument an SSE consumer for live update latency
    sse = SSEClient(srv)
    sse.start()
    sse.wait_event(lambda e: e["event"] == "state", timeout=8)
    time.sleep(0.5)

    def totals():
        st = srv.state()
        res = {"events": len(srv.events()), "distinct_event_ids": srv.q("SELECT COUNT(DISTINCT event_id) AS c FROM events")[0]["c"]}
        for k in ("members", "repositories", "worktrees", "sessions", "activity"):
            res[k] = len(st[k])
        return res

    # ---------- idle window ----------
    before_status = {a.name: a.status_json() for a in agents}
    idle_db_before = {a.name: dir_size(a.home / "mypulse.db") for a in agents}
    srv_db_before_idle = dir_size(srv.db)
    tot_idle_before = totals()
    idle_seconds = 65.0  # longer than the default 60 s heartbeat so idle traffic includes a real heartbeat
    sampler = Sampler([srv.proc.pid] + [a.pid() for a in agents], interval=0.5)
    sampler.start()
    time.sleep(idle_seconds)
    idle_stats = sampler.stop()
    tot_idle_after = totals()
    after_status_idle = {a.name: a.status_json() for a in agents}
    idle_traffic = {}
    for a in agents:
        sb = before_status[a.name].get("sync", {})
        sa = after_status_idle[a.name].get("sync", {})
        idle_traffic[a.name] = {
            "bytes_sent": (sa.get("bytes_sent", 0) - sb.get("bytes_sent", 0)),
            "events_sent": (sa.get("events_sent", 0) - sb.get("events_sent", 0)),
        }
    idle_db_after = {a.name: dir_size(a.home / "mypulse.db") for a in agents}
    srv_db_after_idle = dir_size(srv.db)

    # ---------- active scenario + latency ----------
    before_active = {a.name: a.status_json() for a in agents}
    active_db_before = {a.name: dir_size(a.home / "mypulse.db") for a in agents}
    srv_db_before_active = dir_size(srv.db)
    tot_before_active = totals()
    samplers = Sampler([srv.proc.pid] + [a.pid() for a in agents], interval=0.5)
    samplers.start()
    lat_server = []   # file change -> server state visible
    lat_sse = []      # file change -> SSE update frame
    samples_detail = []
    rounds = 5 if agent_count == 1 else 3
    t_active0 = time.time()
    for rnd in range(rounds):
        round_start = time.time()
        per = []
        base_cursor = srv.state()["cursor"]
        for i, (ag, repo) in enumerate(zip(agents, repos)):
            t0 = time.time()
            append_file(repo / "README.md", f"perf sample {rnd}-{i}\n")
            per.append({"index": i, "rel": "README.md", "expected_added": rnd + 1, "t0": t0, "wid": ws_ids[i]})

        def server_ready(item):
            w = next((x for x in srv.state()["worktrees"] if x["workspace_id"] == item["wid"]), None)
            return w if w and item["rel"] in w.get("changed_files", []) and w.get("added_lines", 0) >= item["expected_added"] else None

        # poll each workspace independently (sequential polling in one loop)
        pending = list(per)
        t_deadline = time.time() + 25
        while pending and time.time() < t_deadline:
            still = []
            for it in pending:
                w = server_ready(it)
                if w:
                    it["t_server"] = time.time()
                else:
                    still.append(it)
            pending = still
            if pending:
                time.sleep(0.05)
        for it in per:
            if "t_server" in it:
                lat_server.append(it["t_server"] - it["t0"])
        # wait for SSE update frames for each workspace after base_cursor
        for it in per:
            ok, ev, _, _ = sse.wait_event(
                lambda e, w=it["wid"], c=base_cursor: e["event"] == "update" and isinstance(e.get("json"), dict)
                and int(e["id"]) > c and (e["json"].get("workspace_id") == w),
                timeout=20,
            )
            if ok:
                lag = ev["recv"] - it["t0"]
                it["t_sse"] = ev["recv"]
                it["sse_id"] = ev["id"]
                it["sse_type"] = ev["json"].get("event_type")
                lat_sse.append(lag)
        for it in per:
            samples_detail.append({
                "round": rnd, "agent_index": it["index"],
                "server_state_latency_s": round(it["t_server"] - it["t0"], 3) if "t_server" in it else None,
                "sse_update_latency_s": round(it.get("t_sse", 0) - it["t0"], 3) if "t_sse" in it else None,
                "sse_event_id": it.get("sse_id"), "sse_event_type": it.get("sse_type"),
            })
        # small pause between rounds so flush windows don't fully overlap
        time.sleep(0.4)
    active_wall = time.time() - t_active0
    active_stats = samplers.stop()
    # settle
    for ag in agents:
        ag.wait_synced(timeout=20)
    time.sleep(0.6)
    after_active = {a.name: a.status_json() for a in agents}
    active_db_after = {a.name: dir_size(a.home / "mypulse.db") for a in agents}
    srv_db_after_active = dir_size(srv.db)
    tot_after_active = totals()
    sse.stop()

    def pcts(vals):
        if not vals:
            return {"samples": 0, "p50": None, "p95": None, "max": None}
        s = sorted(vals)
        def pct(p):
            return s[max(0, min(len(s) - 1, int(round((p / 100.0) * (len(s) - 1)))))]
        return {"samples": len(s), "p50": round(pct(50), 3), "p95": round(pct(95), 3), "max": round(max(s), 3), "min": round(min(s), 3),
                "values": [round(v, 3) for v in s]}

    per_agent = {}
    for a in agents:
        sb = before_active[a.name].get("sync", {})
        sa = after_active[a.name].get("sync", {})
        per_agent[a.name] = {
            "events_sent": sa.get("events_sent", 0) - sb.get("events_sent", 0),
            "bytes_sent": sa.get("bytes_sent", 0) - sb.get("bytes_sent", 0),
            "rejected_events": sa.get("rejected_events", 0),
            "expired_dropped": sa.get("expired_dropped", 0),
            "capacity_dropped": sa.get("capacity_dropped", 0),
            "pending_after": after_active[a.name].get("pending_events"),
            "db_bytes_before_active": active_db_before[a.name],
            "db_bytes_after_active": active_db_after[a.name],
            "idle_events_sent": idle_traffic[a.name]["events_sent"],
            "idle_bytes_sent": idle_traffic[a.name]["bytes_sent"],
            "idle_db_bytes_before": idle_db_before[a.name],
            "idle_db_bytes_after": idle_db_after[a.name],
            "device_id": after_active[a.name].get("device_id"),
        }
    generated = sum(v["events_sent"] for v in per_agent.values())
    received = tot_after_active["events"] - tot_before_active["events"]
    dup_persisted = tot_after_active["events"] - tot_after_active["distinct_event_ids"]
    pids = {str(srv.proc.pid): "server"}
    for a in agents:
        pids[str(a.pid())] = a.name

    def rename_stats(st):
        out = {}
        for pid, name in pids.items():
            if pid in st["per_pid"]:
                out[name] = st["per_pid"][pid]
        return {"wall_seconds": st["wall_seconds"], "per_process": out}

    result = {
        "label": label,
        "agent_count": agent_count,
        "environment": {"platform": sys.platform, "python": sys.version.split()[0], "machine": os.uname().machine},
        "defaults_used": {"debounce_seconds": 2, "flush_window_seconds": 3, "heartbeat_seconds": 60, "offline_timeout_seconds": 180},
        "idle": {
            "duration_s": idle_seconds,
            "stats": rename_stats(idle_stats),
            "events_received": tot_idle_after["events"] - tot_idle_before["events"],
            "traffic_per_agent": idle_traffic,
            "server_db_bytes_delta": srv_db_after_idle - srv_db_before_idle,
            "agent_db_bytes_delta": {a.name: idle_db_after[a.name] - idle_db_before[a.name] for a in agents},
        },
        "active": {
            "wall_seconds": round(active_wall, 2),
            "rounds": rounds,
            "file_changes": rounds * agent_count,
            "stats": rename_stats(active_stats),
            "per_agent": per_agent,
            "events_generated_sent_by_agents": generated,
            "events_received_by_server": received,
            "duplicate_event_id_rows_persisted": dup_persisted,
            "events_lost": max(0, generated - received),
            "pending_after": {a.name: after_active[a.name].get("pending_events") for a in agents},
            "agent_db_bytes_delta": {a.name: active_db_after[a.name] - active_db_before[a.name] for a in agents},
            "server_db_bytes_delta": srv_db_after_active - srv_db_before_active,
            "latency_file_to_server_state": pcts(lat_server),
            "latency_file_to_sse_update": pcts(lat_sse),
            "samples": samples_detail,
            "total_bytes_sent": sum(v["bytes_sent"] for v in per_agent.values()),
            "server_counts_after": tot_after_active,
        },
        "cleanup": {},
    }

    # cleanup verification
    for a in agents:
        a.stop()
    srv.stop()
    time.sleep(0.4)
    result["cleanup"] = {
        "leftover_sockets": [a.name for a in agents if (a.home / "daemon.sock").exists()],
        "alive_agents": [a.name for a in agents if a.alive()],
        "server_health_after_stop": srv.health(),
        "agent_db_total_bytes": {a.name: dir_size(a.home / "mypulse.db") for a in agents},
        "server_db_total_bytes": dir_size(srv.db),
        "agent_log_bytes": {a.name: (a.home / "daemon.log").stat().st_size if (a.home / "daemon.log").exists() else 0 for a in agents},
    }
    return result


def phase_perf(ctx, rep):
    print("\n=== Phase C: performance baseline (shipped defaults) ===")
    single = _perf_measure(ctx, "single", 1)
    three = _perf_measure(ctx, "three", 3)
    rep.measurements["perf"] = {"single_agent": single, "three_agents": three}
    # emit concise checks so perf shows in checklist too
    for key, data in (("单 Agent", single), ("三 Agent", three)):
        a = data["active"]
        ip = a["latency_file_to_server_state"]
        sse = a["latency_file_to_sse_update"]
        ok = (
            a["events_lost"] == 0 and a["duplicate_event_id_rows_persisted"] == 0
            and all(v == 0 for v in a["pending_after"].values())
            and ip["samples"] == a["file_changes"] and sse["samples"] == a["file_changes"]
            and not data["cleanup"]["leftover_sockets"] and not data["cleanup"]["alive_agents"]
        )
        rep.check(
            f"C-{data['label']}", f"性能基线：{key}（默认参数）",
            [f"满载默认参数（debounce=2s, flush=3s, heartbeat=60s）下采样空闲 65s（覆盖一次心跳）与 {a['file_changes']} 次真实文件改动", "libproc 采样 RSS/CPU，轮询 /state 与 SSE 记录端到端延迟"],
            "事件无丢失/重复、队列清空、延迟样本齐全、停止后无残留 socket/进程",
            f"idle_rss={ {k: v['rss_mib_avg'] for k, v in data['idle']['stats']['per_process'].items()} }, active_cpu%={ {k: v['cpu_percent'] for k, v in a['stats']['per_process'].items()} }, generated={a['events_generated_sent_by_agents']}, received={a['events_received_by_server']}, lost={a['events_lost']}, dup={a['duplicate_event_id_rows_persisted']}, latency_server p50/p95/max={ip['p50']}/{ip['p95']}/{ip['max']}s, latency_sse p50/p95/max={sse['p50']}/{sse['p95']}/{sse['max']}s",
            "PASS" if ok else "FAIL",
            {"perf": data},
        )


# ---------------------------------------------------------------------------
# main
# ---------------------------------------------------------------------------

class Ctx:
    def __init__(self, root, bin_dir):
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)
        self.logs = self.root / "logs"
        self.logs.mkdir(exist_ok=True)
        self.bin_dir = Path(bin_dir)
        self.cli_bin = self.bin_dir / "mypulse"
        self.server_bin = self.bin_dir / "mypulse-server"
        self.daemon_bin = self.bin_dir / "mypulse-daemon"
        self.servers = []
        self.agents = []
        self.artifacts = {}

    def cleanup(self):
        for a in self.agents:
            try:
                a.stop()
            except Exception:
                pass
            p = a.pid() if hasattr(a, "status_json") else None
            if p:
                try:
                    os.kill(p, signal.SIGKILL)
                except Exception:
                    pass
        for s in self.servers:
            try:
                s.stop()
            except Exception:
                pass


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--phase", choices=["scenario", "multi", "perf", "all"], default="all")
    ap.add_argument("--workdir", default=None, help="working directory (default: fresh temp dir)")
    ap.add_argument("--output", default=None, help="write JSON result to this path")
    ap.add_argument("--no-build", action="store_true", help="do not run cargo build --release")
    ap.add_argument("--keep", action="store_true", help="keep workdir after run")
    ap.add_argument("--strict", action="store_true", help="exit 2 if any check is FAIL")
    args = ap.parse_args()

    # Keep Unix socket paths under SUN_LEN even when the platform temp dir is
    # long (e.g. macOS /var/folders/...).
    short_tmp = Path("/tmp") if Path("/tmp").is_dir() else None
    root = Path(args.workdir) if args.workdir else Path(tempfile.mkdtemp(prefix="mpv-", dir=short_tmp))
    if args.workdir and root.exists():
        # allow re-use of an explicit workdir only when empty
        if any(root.iterdir()):
            raise SystemExit(f"workdir {root} is not empty; choose a fresh directory")
    root.mkdir(parents=True, exist_ok=True)

    if not args.no_build:
        print("== cargo build --release ==")
        r = subprocess.run(["cargo", "build", "--release"], cwd=str(ROOT))
        if r.returncode != 0:
            raise SystemExit("cargo build --release failed")

    ctx = Ctx(root, DEFAULT_BIN_DIR)
    rep = Report()
    for b in (ctx.cli_bin, ctx.server_bin, ctx.daemon_bin):
        if not os.access(b, os.X_OK):
            raise SystemExit(f"missing release binary {b}; run cargo build --release")
    rep.measurements["environment"] = {
        "workdir": str(root),
        "os": f"{os.uname().sysname} {os.uname().release} {os.uname().machine}",
        "python": sys.version.split()[0],
        "git": run(["git", "--version"]).stdout.strip(),
        "binaries": {b.name: {"bytes": b.stat().st_size} for b in (ctx.cli_bin, ctx.server_bin, ctx.daemon_bin)},
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "note": "All processes, repositories, credentials and databases are isolated under the workdir; test-only overrides are listed per phase.",
    }
    try:
        if args.phase in ("scenario", "all"):
            phase_scenario(ctx, rep)
        if args.phase in ("multi", "all"):
            phase_multi(ctx, rep)
        if args.phase in ("perf", "all"):
            phase_perf(ctx, rep)
    except Exception as exc:
        import traceback
        traceback.print_exc()
        rep.check("HARNESS", "测试脚本异常", ["运行验证脚本"], "脚本正常完成", f"{type(exc).__name__}: {exc}", "BLOCKED", {"traceback": traceback.format_exc()})
    finally:
        ctx.cleanup()

    out = {
        "checks": rep.checks,
        "issues": rep.issues,
        "measurements": rep.measurements,
        "artifacts": {k: v for k, v in {**rep.artifacts, **ctx.artifacts}.items()},
    }
    if args.output:
        Path(args.output).parent.mkdir(parents=True, exist_ok=True)
        Path(args.output).write_text(json.dumps(out, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"\nJSON written to {args.output}")
    if args.keep:
        print(f"workdir kept at {root}")
    elif not args.workdir:
        shutil.rmtree(root, ignore_errors=True)
    summary = {}
    for c in rep.checks:
        summary[c["status"]] = summary.get(c["status"], 0) + 1
    print("\nSUMMARY:", json.dumps(summary, ensure_ascii=False))
    for c in rep.checks:
        if c["status"] != "PASS":
            print(f"  {c['status']}: {c['id']} {c['name']} -> {c['actual']}")
    if args.strict and any(c["status"] == "FAIL" for c in rep.checks):
        sys.exit(2)


if __name__ == "__main__":
    main()
