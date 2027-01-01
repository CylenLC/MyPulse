#!/usr/bin/env python3
"""Small, dependency-free harness primitives shared by MyPulse dev tools.

Extracted from the patterns proven in ``scripts/verify_e2e.py`` (isolated
temp environment, real release binaries, real git repositories, real HTTP/SSE
checks).  Nothing here imports project code; everything drives the shipped
``mypulse`` / ``mypulse-daemon`` / ``mypulse-server`` binaries and ``git``.

Used by ``scripts/simulate_team.py``.  Standard library only.
"""

from __future__ import annotations

import ctypes
import http.client
import json
import os
import signal
import socket
import sqlite3
import subprocess
import threading
import time
import urllib.parse
from pathlib import Path

# ---------------------------------------------------------------------------
# process statistics / identity (macOS libproc; `ps` is not always permitted)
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
    _libproc.proc_pidpath.restype = ctypes.c_int
    _libproc.proc_pidpath.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
except OSError:  # pragma: no cover - non-macOS fallback
    _libproc = None


def proc_info(pid: int):
    """Return ``{'rss_kb', 'cpu_s'}`` for a live process, or ``None``."""
    if _libproc is None or not pid or pid <= 0:
        return None
    ti = _ProcTaskInfo()
    n = _libproc.proc_pidinfo(int(pid), 4, 0, ctypes.byref(ti), ctypes.sizeof(ti))
    if n != ctypes.sizeof(ti):
        return None
    return {
        "rss_kb": int(ti.resident_size // 1024),
        "cpu_s": (ti.total_user + ti.total_system) / 1e9,
    }


def proc_pidpath(pid: int):
    """Best-effort executable path for a live process (macOS libproc)."""
    if _libproc is None or not pid or pid <= 0:
        return None
    buf = ctypes.create_string_buffer(4096)
    n = _libproc.proc_pidpath(int(pid), buf, 4096)
    if n <= 0:
        return None
    return buf.value.decode("utf-8", "replace")


def pid_alive(pid) -> bool:
    try:
        pid = int(pid)
    except (TypeError, ValueError):
        return False
    return bool(pid > 0 and proc_info(pid) is not None)


def pid_is_binary(pid, names) -> bool:
    """True when the live process executes one of ``names`` (basenames)."""
    path = proc_pidpath(pid)
    if not path:
        return False
    base = os.path.basename(path)
    return any(base == n or base.startswith(n) for n in names)


# ---------------------------------------------------------------------------
# generic helpers
# ---------------------------------------------------------------------------

def clean_env(**extra):
    """Environment stripped of real MyPulse variables; file credential backend."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("MYPULSE_")}
    env["MYPULSE_CREDENTIAL_BACKEND"] = "file"
    env.update(extra)
    return env


def git_env(**extra):
    """Isolated git environment: never reads the developer's git config."""
    env = clean_env()
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_TERMINAL_PROMPT"] = "0"
    env.update(extra)
    return env


def run(cmd, env=None, cwd=None, timeout=90, input_text=None):
    return subprocess.run(
        [str(c) for c in cmd],
        env=env,
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
        timeout=timeout,
        input=input_text,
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
    """Poll ``fn()`` until truthy. Returns ``(ok, value, elapsed)``."""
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


def atomic_write_json(path, data, mode=0o644):
    """Write JSON atomically (tmp file + rename); optionally force a file mode."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + f".tmp.{os.getpid()}.{threading.get_ident()}")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2, sort_keys=True), encoding="utf-8")
    if mode is not None:
        os.chmod(tmp, mode)
    os.replace(tmp, path)


def read_json(path, default=None):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8"))
    except Exception:
        return default


# ---------------------------------------------------------------------------
# git helpers (real git; never network)
# ---------------------------------------------------------------------------

def git(repo, *args, check=True, name="MyPulse Sim", email="sim@example.invalid", timeout=30):
    r = run(
        ["git", "-C", str(repo), "-c", f"user.name={name}", "-c", f"user.email={email}", *args],
        env=git_env(),
        timeout=timeout,
    )
    if check and r.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed in {repo}: {r.stderr.strip() or r.stdout.strip()}")
    return r


def git_out(repo, *args, name="MyPulse Sim", email="sim@example.invalid", timeout=30, check=True):
    return git(repo, *args, check=check, name=name, email=email, timeout=timeout).stdout.strip()


def new_repo(path, remote=None, files=None, branch="main", commit=True, message="initial commit"):
    path = Path(path)
    path.mkdir(parents=True, exist_ok=True)
    git(path, "init", "-q", "-b", branch)
    for name, content in (files or {"README.md": "# repo\n", "src/lib.txt": "line1\n"}).items():
        write_file(path / name, content)
    if commit:
        git(path, "add", "-A")
        git(path, "commit", "-qm", message)
    if remote:
        git(path, "remote", "add", "origin", remote)
    return path


def clone_repo(seed, dest, remote, branch=None, name="MyPulse Sim", email="sim@example.invalid"):
    dest = Path(dest)
    dest.parent.mkdir(parents=True, exist_ok=True)
    r = run(["git", "clone", "-q", str(seed), str(dest)], env=git_env(), timeout=60)
    if r.returncode != 0:
        raise RuntimeError(f"git clone failed: {r.stderr}")
    git(dest, "remote", "set-url", "origin", remote, name=name, email=email)
    if branch:
        git(dest, "checkout", "-q", "-b", branch, name=name, email=email)
    return dest


# ---------------------------------------------------------------------------
# server / agent process wrappers
# ---------------------------------------------------------------------------

class Server:
    """Isolated reference server process (real ``mypulse-server serve``)."""

    def __init__(self, server_bin, name, admin, port=None, db=None, log=None, env_extra=None):
        self.server_bin = str(server_bin)
        self.name = name
        self.port = port or free_port()
        self.base = f"http://127.0.0.1:{self.port}"
        self.admin = admin
        self.db = Path(db)
        self.db.parent.mkdir(parents=True, exist_ok=True)
        self.log = Path(log)
        self.log.parent.mkdir(parents=True, exist_ok=True)
        self.env_extra = env_extra or {}
        self.proc = None
        self._log_fh = None

    def start(self, wait=True):
        env = clean_env(**self.env_extra)
        cmd = [
            self.server_bin, "--db", str(self.db), "serve",
            "--bind", f"127.0.0.1:{self.port}", "--admin-token", self.admin,
        ]
        self._log_fh = open(self.log, "ab")
        self.proc = subprocess.Popen(
            cmd, env=env, stdout=self._log_fh, stderr=subprocess.STDOUT, start_new_session=True
        )
        if wait:
            ok, _, _ = wait_for(lambda: http_req(self.base, "GET", "/healthz", timeout=1)[0] == 200, timeout=15, interval=0.1)
            if not ok:
                raise RuntimeError(f"server {self.name} did not become healthy (see {self.log})")
        return self

    def stop(self, timeout=6.0):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)
        self.proc = None
        if self._log_fh:
            try:
                self._log_fh.close()
            except Exception:
                pass
            self._log_fh = None

    def pid(self):
        return self.proc.pid if self.proc and self.proc.poll() is None else None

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
        st, body, _ = self.api(
            "POST", "/api/v1/mypulse/admin/members", token=self.admin, body={"name": name, "handle": handle}
        )
        if st != 201:
            raise RuntimeError(f"create member {handle} failed: {st} {body}")
        return body

    def create_token(self, handle_or_id, label=None):
        body = {"label": label} if label else {}
        st, b, _ = self.api(
            "POST", f"/api/v1/mypulse/admin/members/{handle_or_id}/tokens", token=self.admin, body=body
        )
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
    """One simulated device: real ``mypulse`` CLI + real daemon under its own ``--home``."""

    def __init__(self, cli_bin, name, token, server, root_dir, home, device_name=None, env=None):
        self.cli_bin = str(cli_bin)
        self.name = name
        self.token = token
        self.server = server
        self.root_dir = Path(root_dir)
        self.root_dir.mkdir(parents=True, exist_ok=True)
        self.home = Path(home)
        self.home.mkdir(parents=True, exist_ok=True)
        self.device_name = device_name or name
        self.env = env or clean_env()

    def cli(self, *args, cwd=None, timeout=60, check=False):
        r = run(
            [self.cli_bin, "--home", self.home, *args],
            env=self.env, cwd=cwd or self.root_dir, timeout=timeout,
        )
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
        cfg = {
            "discovery.auto_scan_home": "false",
            "discovery.scan_time_budget_ms": "500",
            "sharing.default_visibility": "team",
        }
        if extra_config:
            cfg.update(extra_config)
        for k, v in cfg.items():
            rr = self.cli("config", "set", k, str(v))
            if rr.returncode != 0:
                raise RuntimeError(f"config set {k} failed for {self.name}: {rr.stderr or rr.stdout}")

    def start(self, wait=True, timeout=20):
        r = self.cli("start", timeout=30)
        if r.returncode != 0:
            raise RuntimeError(f"start failed for {self.name}: {r.stdout}\n{r.stderr}")
        if wait:
            ok, _, _ = wait_for(lambda: self.status_json().get("running"), timeout=timeout, interval=0.1)
            if not ok:
                raise RuntimeError(f"daemon {self.name} did not start: {self.log_text()[-1500:]}")
        return self

    def stop(self, timeout=15):
        r = self.cli("stop", timeout=timeout)
        try:
            pid = int((self.home / "daemon.pid").read_text().strip())
            if pid > 0:
                wait_for(lambda: not pid_alive(pid), timeout=8, interval=0.05)
        except Exception:
            pass
        return r

    def status_json(self):
        r = self.cli("status", "--json", timeout=20)
        try:
            return json.loads(r.stdout)
        except Exception:
            return {"running": False, "raw": r.stdout, "err": r.stderr}

    def pid_file(self):
        try:
            return int((self.home / "daemon.pid").read_text().strip())
        except Exception:
            return None

    def pid(self):
        s = self.status_json()
        if s.get("running") and s.get("pid"):
            return int(s["pid"])
        return self.pid_file()

    def alive(self):
        p = self.pid_file()
        return bool(p and pid_alive(p) and pid_is_binary(p, ("mypulse-daemon",)))

    def kill9(self):
        p = self.pid_file()
        if p and pid_is_binary(p, ("mypulse-daemon",)):
            try:
                os.kill(p, signal.SIGKILL)
            except ProcessLookupError:
                pass
            wait_for(lambda: not pid_alive(p), timeout=5, interval=0.05)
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
            return (
                bool(s.get("running"))
                and s.get("sync", {}).get("state") == "ok"
                and s.get("pending_events") == 0
                and s.get("sync", {}).get("pending_events") == 0
            )
        return wait_for(ok, timeout=timeout, interval=0.2)


class SSEClient(threading.Thread):
    """Minimal SSE reader (same approach as scripts/verify_e2e.py)."""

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
                        ev = {"event": cur.get("event", "message"), "id": cur.get("id"), "data": cur.get("data"), "recv": time.time()}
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
