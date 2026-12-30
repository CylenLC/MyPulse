#!/usr/bin/env python3
"""MyPulse reference-server load test (standard library only).

Registers N members, M devices (one or more devices per member) through the
real HTTP API, then has each device continuously upload protocol batches
(mix of git.workspace_changed + heartbeats) with periodic duplicate resends.
A few SSE stream clients consume the live stream concurrently.

Usage:
  python3 scripts/load_test.py --base http://127.0.0.1:8787 --admin-token TOKEN \
      [--members 20] [--devices 50] [--duration 20] [--interval 0.5] [--batch 10] [--sse-clients 5]
"""

from __future__ import annotations

import argparse
import http.client
import json
import random
import threading
import time
import urllib.parse
import uuid

GIT_WORKSPACE_EVENT_TYPES = 4


def request(base: str, method: str, path: str, token: str | None, body: dict | None, timeout: float = 10.0):
    parsed = urllib.parse.urlparse(base)
    conn = http.client.HTTPConnection(parsed.hostname, parsed.port or 80, timeout=timeout)
    headers = {"content-type": "application/json", "accept": "application/json"}
    if token:
        headers["authorization"] = "Bearer " + token
    data = json.dumps(body).encode() if body is not None else None
    t0 = time.time()
    conn.request(method, path, body=data, headers=headers)
    resp = conn.getresponse()
    raw = resp.read()
    elapsed = time.time() - t0
    conn.close()
    try:
        parsed_body = json.loads(raw) if raw else None
    except ValueError:
        parsed_body = raw.decode(errors="replace")
    return resp.status, parsed_body, elapsed


def isoz(t: float) -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t)) + ".000000Z"


def percentile(values, p):
    if not values:
        return None
    s = sorted(values)
    k = max(0, min(len(s) - 1, int(round((p / 100.0) * (len(s) - 1)))))
    return s[k]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    ap.add_argument("--admin-token", required=True)
    ap.add_argument("--members", type=int, default=20)
    ap.add_argument("--devices", type=int, default=50)
    ap.add_argument("--duration", type=float, default=20.0)
    ap.add_argument("--interval", type=float, default=0.5)
    ap.add_argument("--batch", type=int, default=10)
    ap.add_argument("--sse-clients", type=int, default=5)
    ap.add_argument("--output")
    args = ap.parse_args()

    run = uuid.uuid4().hex[:6]
    # --- create members and enrollment tokens for the requested device count ---
    members = []
    for i in range(args.members):
        status, body, _ = request(args.base, "POST", "/api/v1/mypulse/admin/members", args.admin_token,
                                  {"name": f"Load Member {i}", "handle": f"load-{run}-{i}", "github_login": f"load-{run}-{i}"})
        assert status == 201, (status, body)
        members.append({"handle": f"load-{run}-{i}", "id": body["member_id"], "tokens": [body["enrollment_token"]]})

    tokens_needed = args.devices
    idx = 0
    while sum(len(m["tokens"]) for m in members) < tokens_needed:
        m = members[idx % len(members)]
        status, body, _ = request(args.base, "POST", f"/api/v1/mypulse/admin/members/{m['handle']}/tokens",
                                  args.admin_token, {"label": "load"})
        assert status == 200, (status, body)
        m["tokens"].append(body["enrollment_token"])
        idx += 1
    flat_tokens = [(m, t) for m in members for t in m["tokens"]][:tokens_needed]

    devices = []
    for d, (m, enrollment) in enumerate(flat_tokens):
        dev_id = str(uuid.uuid4())
        status, body, _ = request(args.base, "POST", "/api/v1/mypulse/devices/register", enrollment,
                                  {"device_id": dev_id, "device_name": f"load-dev-{d}", "os": "linux", "arch": "x86_64", "agent_version": "0.1.0"})
        assert status == 200, (status, body)
        repo_id = f"repo_load_{d % max(1, args.members // 2)}"
        devices.append({
            "device_id": body["device_id"],
            "member_id": m["id"],
            "member_name": m["handle"],
            "token": body["access_token"],
            "repo_id": repo_id,
            "ws_id": f"ws_load_{d}",
            "seq": 0,
            "history": [],
            "raw_events": {},
        })

    results_lock = threading.Lock()
    stats = {"requests": 0, "latencies": [], "accepted": 0, "duplicate": 0, "rejected": 0, "bytes_up": 0, "errors": 0}
    sse_stats = {"frames": 0, "connections": 0, "errors": 0}
    stop = threading.Event()
    start_barrier = threading.Barrier(len(devices) + 1)

    def next_event(dev, kind, occurred):
        with results_lock:
            dev["seq"] += 1
            seq = dev["seq"]
            repo, ws, dev_id = dev["repo_id"], dev["ws_id"], dev["device_id"]
        base = {
            "schema_version": 1,
            "event_id": str(uuid.uuid4()),
            "device_id": dev_id,
            "repository_id": repo,
            "local_repository_id": f"lr_{dev['device_id'][:8]}",
            "workspace_id": ws,
            "session_id": None,
            "sequence": seq,
            "occurred_at": isoz(occurred),
            "source": "git-watcher",
        }
        if kind == "heartbeat":
            base["source"] = "daemon"
            base["event_type"] = "device.heartbeat"
            base["payload"] = {"agent_version": "0.1.0", "paused": False, "pending_events": 0, "online_since": isoz(occurred - 60)}
            return base
        if kind == "discovered":
            base["source"] = "repository-discovery"
            base["event_type"] = "repository.discovered"
            base["payload"] = {
                "local_repository_id": base["local_repository_id"], "name": repo,
                "canonical_remote": f"github.com/load/{repo}", "host": "github.com", "owner": "load",
                "has_remote": True, "worktree_count": 1,
            }
            return base
        if kind == "worktree":
            base["source"] = "worktree-discovery"
            base["event_type"] = "worktree.discovered"
            base["payload"] = {
                "local_repository_id": base["local_repository_id"], "branch": "feat/load",
                "head_commit": "1" * 40, "detached": False, "is_main": True, "outside_authorized_roots": False,
            }
            return base
        base["event_type"] = "git.workspace_changed"
        base["payload"] = {
            "branch": "feat/load", "detached": False, "modified_files": random.randint(1, 9),
            "staged_files": random.randint(0, 3), "untracked_files": random.randint(0, 4),
            "added_lines": random.randint(0, 200), "deleted_lines": random.randint(0, 80),
            "has_uncommitted_changes": True,
            "changed_files": [f"src/module_{random.randint(1, 20)}.rs"],
            "last_activity_at": isoz(occurred),
        }
        return base

    def post_batch(dev, batch):
        body = json.dumps({"events": batch}).encode()
        t0 = time.time()
        try:
            parsed_url = urllib.parse.urlparse(args.base)
            c = http.client.HTTPConnection(parsed_url.hostname, parsed_url.port or 80, timeout=15)
            c.request("POST", "/api/v1/mypulse/events/batch", body=body,
                      headers={"content-type": "application/json", "authorization": "Bearer " + dev["token"]})
            resp = c.getresponse()
            raw = resp.read()
            status = resp.status
            c.close()
        except Exception:
            with results_lock:
                stats["errors"] += 1
            return
        elapsed = time.time() - t0
        with results_lock:
            stats["requests"] += 1
            stats["latencies"].append(elapsed)
            stats["bytes_up"] += len(body)
            if status == 200:
                for r in json.loads(raw).get("results", []):
                    if r["status"] == "accepted":
                        stats["accepted"] += 1
                        if len(dev["history"]) < 50:
                            dev["history"].append(r["event_id"])
                    elif r["status"] == "duplicate":
                        stats["duplicate"] += 1
                    else:
                        stats["rejected"] += 1
            else:
                stats["errors"] += 1

    def device_worker(dev, index):
        start_barrier.wait()
        now = time.time()
        # Initial discovery events, then continuous batches.
        post_batch(dev, [next_event(dev, "discovered", now), next_event(dev, "worktree", now)])
        while not stop.is_set():
            now = time.time()
            events = [next_event(dev, "git", now) for _ in range(args.batch - 1)]
            events.append(next_event(dev, "heartbeat", now))
            # 10% of batches resend one previously acknowledged event (duplicate delivery / lost ACK).
            if dev["history"] and random.random() < 0.10:
                events.append({"__duplicate_of": random.choice(dev["history"])})
            # Duplicates must be byte-identical events, so track the raw event dicts.
            sent_events = []
            for e in events:
                if isinstance(e, dict) and "__duplicate_of" in e:
                    raw = dev["raw_events"].get(e["__duplicate_of"])
                    if raw is not None:
                        sent_events.append(raw)
                else:
                    dev["raw_events"][e["event_id"]] = e
                    while len(dev["raw_events"]) > 80:
                        dev["raw_events"].pop(next(iter(dev["raw_events"])))
                    sent_events.append(e)
            post_batch(dev, sent_events)
            time.sleep(args.interval)

    def sse_worker(i):
        parsed = urllib.parse.urlparse(args.base)
        try:
            conn = http.client.HTTPConnection(parsed.hostname, parsed.port or 80, timeout=5)
            conn.request("GET", "/api/v1/mypulse/stream", headers={"authorization": "Bearer " + args.admin_token, "accept": "text/event-stream"})
            resp = conn.getresponse()
            if resp.status != 200:
                with results_lock:
                    sse_stats["errors"] += 1
                return
            with results_lock:
                sse_stats["connections"] += 1
            buf = b""
            while not stop.is_set():
                try:
                    chunk = resp.read1(4096) if hasattr(resp, "read1") else resp.read(1024)
                except Exception:
                    break
                if not chunk:
                    break
                buf += chunk
                while b"\n\n" in buf:
                    frame, buf = buf.split(b"\n\n", 1)
                    if frame.startswith(b"event: update") or frame.startswith(b"event: state"):
                        with results_lock:
                            sse_stats["frames"] += 1
            conn.close()
        except Exception:
            with results_lock:
                sse_stats["errors"] += 1

    threads = [threading.Thread(target=device_worker, args=(d, i), daemon=True) for i, d in enumerate(devices)]
    sse_threads = [threading.Thread(target=sse_worker, args=(i,), daemon=True) for i in range(args.sse_clients)]
    for t in sse_threads:
        t.start()
    for t in threads:
        t.start()
    t_start = time.time()
    start_barrier.wait()
    time.sleep(args.duration)
    stop.set()
    for t in threads:
        t.join(timeout=10)
    for t in sse_threads:
        t.join(timeout=6)
    elapsed = time.time() - t_start

    lat = stats["latencies"]
    summary = {
        "base": args.base,
        "members": args.members,
        "devices": len(devices),
        "duration_seconds": round(elapsed, 2),
        "batch_size": args.batch,
        "requests": stats["requests"],
        "requests_per_second": round(stats["requests"] / elapsed, 1) if elapsed else None,
        "events_accepted": stats["accepted"],
        "events_duplicate": stats["duplicate"],
        "events_rejected": stats["rejected"],
        "events_accepted_per_second": round(stats["accepted"] / elapsed, 1) if elapsed else None,
        "client_errors": stats["errors"],
        "upload_bytes": stats["bytes_up"],
        "request_latency_ms": {
            "p50": round(percentile(lat, 50) * 1000, 2) if lat else None,
            "p95": round(percentile(lat, 95) * 1000, 2) if lat else None,
            "p99": round(percentile(lat, 99) * 1000, 2) if lat else None,
            "max": round(max(lat) * 1000, 2) if lat else None,
        },
        "sse_clients": args.sse_clients,
        "sse_connections": sse_stats["connections"],
        "sse_frames_received_total": sse_stats["frames"],
        "sse_errors": sse_stats["errors"],
    }
    print(json.dumps(summary, indent=2))
    if args.output:
        with open(args.output, "w") as f:
            json.dump(summary, f, indent=2)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
