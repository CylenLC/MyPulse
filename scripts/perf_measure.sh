#!/usr/bin/env bash
# MyPulse performance measurement harness.
#
# Measures, on this machine, with release binaries and default client timing
# parameters:
#   - daemon RSS and idle CPU (from process CPU-time delta, not lifetime avg)
#   - end-to-end change -> dashboard visibility latency (P50 / P95)
#   - sync traffic for an idle window and a scripted "normal development" scenario
#
# Usage: scripts/perf_measure.sh [--repos N] [--worktrees M] [--idle-seconds S]
#                                [--latency-samples K] [--scenario-seconds S]
#                                [--output FILE.json]
# Env: BIN_DIR (default: target/release)
set -euo pipefail

REPOS=20
WORKTREES=5
IDLE_SECONDS=60
LATENCY_SAMPLES=12
SCENARIO_SECONDS=120
FLUSH_WINDOW=3
DEBOUNCE=2
OUTPUT="perf-results.json"
while [ $# -gt 0 ]; do
  case "$1" in
    --repos) REPOS="$2"; shift 2;;
    --worktrees) WORKTREES="$2"; shift 2;;
    --idle-seconds) IDLE_SECONDS="$2"; shift 2;;
    --latency-samples) LATENCY_SAMPLES="$2"; shift 2;;
    --scenario-seconds) SCENARIO_SECONDS="$2"; shift 2;;
    --flush-window) FLUSH_WINDOW="$2"; shift 2;;
    --debounce) DEBOUNCE="$2"; shift 2;;
    --output) OUTPUT="$2"; shift 2;;
    *) echo "unknown arg $1" >&2; exit 2;;
  esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN_DIR="${BIN_DIR:-$ROOT/target/release}"
MYPULSE="$BIN_DIR/mypulse"
SERVER_BIN="$BIN_DIR/mypulse-server"
if [ ! -x "$MYPULSE" ] || [ ! -x "$SERVER_BIN" ]; then
  echo "release binaries not found in $BIN_DIR (run: cargo build --release)" >&2
  exit 1
fi
command -v python3 >/dev/null || { echo "python3 required" >&2; exit 1; }

TMP="$(mktemp -d "${TMPDIR:-/tmp}/mypulse-perf.XXXXXX")"
PORT="$(python3 - <<'PY'
import socket
s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()
PY
)"
BASE="http://127.0.0.1:$PORT"
ADMIN="perf-admin-$RANDOM"
SERVER_PID=""
DAEMON_HOME="$TMP/home"

cleanup() {
  MYPULSE_CREDENTIAL_BACKEND=file "$MYPULSE" --home "$DAEMON_HOME" stop >/dev/null 2>&1 || true
  if [ -n "$SERVER_PID" ]; then kill "$SERVER_PID" >/dev/null 2>&1 || true; fi
  rm -rf "$TMP"
}
trap cleanup EXIT

echo "== preparing $REPOS repositories ($WORKTREES linked worktrees) =="
mkdir -p "$TMP/projects"
for i in $(seq 1 "$REPOS"); do
  r="$TMP/projects/repo-$i"
  mkdir -p "$r"
  git -C "$r" init -q -b main
  printf '# repo %s\n' "$i" > "$r/README.md"
  mkdir -p "$r/src"; printf 'pub fn f%s() {}\n' "$i" > "$r/src/lib.rs"
  git -C "$r" -c user.email=perf@example.invalid -c user.name=Perf add .
  git -C "$r" -c user.email=perf@example.invalid -c user.name=Perf commit -qm "initial $i"
  git -C "$r" remote add origin "git@github.com:acme/repo-$i.git"
done
for i in $(seq 1 "$WORKTREES"); do
  git -C "$TMP/projects/repo-$i" worktree add -q -b "feat/perf-$i" "$TMP/projects/repo-$i-wt" 2>/dev/null
done

echo "== starting server on $BASE =="
MYPULSE_SERVER_DB="$TMP/server.db" MYPULSE_ADMIN_TOKEN="$ADMIN" \
  "$SERVER_BIN" serve --bind "127.0.0.1:$PORT" --db "$TMP/server.db" --admin-token "$ADMIN" >"$TMP/server.log" 2>&1 &
SERVER_PID=$!
for _ in $(seq 1 50); do curl -sf "$BASE/healthz" >/dev/null && break; sleep 0.1; done

TOKEN="$(curl -sf -X POST "$BASE/api/v1/mypulse/admin/members" -H "Authorization: Bearer $ADMIN" \
  -H 'content-type: application/json' -d '{"name":"Perf User","handle":"perf"}' |
  python3 -c 'import sys,json;print(json.load(sys.stdin)["enrollment_token"])')"

mkdir -p "$DAEMON_HOME"
cat > "$DAEMON_HOME/config.toml" <<EOF
[server]
url = "$BASE"
[discovery]
roots = ["$TMP/projects"]
[sync]
flush_window_seconds = $FLUSH_WINDOW
heartbeat_seconds = 60
[watcher]
debounce_seconds = $DEBOUNCE
EOF
MYPULSE_CREDENTIAL_BACKEND=file "$MYPULSE" --home "$DAEMON_HOME" init --yes \
  --server "$BASE" --roots "$TMP/projects" --token "$TOKEN" --device-name perf-device >/dev/null
MYPULSE_CREDENTIAL_BACKEND=file "$MYPULSE" --home "$DAEMON_HOME" start >/dev/null

# Wait for discovery + initial sync to settle.
python3 - "$MYPULSE" "$DAEMON_HOME" "$REPOS" <<'PY'
import json, subprocess, sys, time, os
binp, home, repos = sys.argv[1], sys.argv[2], int(sys.argv[3])
env = dict(os.environ, MYPULSE_CREDENTIAL_BACKEND="file", RUST_LOG="warn")
deadline = time.time() + 60
while time.time() < deadline:
    out = subprocess.run([binp, "--home", home, "status", "--json"], capture_output=True, text=True, env=env).stdout
    try:
        s = json.loads(out)
    except Exception:
        time.sleep(0.5); continue
    if s.get("repositories") == repos and s.get("pending_events") == 0 and s.get("sync", {}).get("state") == "ok" and s.get("sync", {}).get("events_sent", 0) > 0:
        break
    time.sleep(0.5)
else:
    print("discovery did not settle in time", file=sys.stderr); sys.exit(1)
PY
sleep 2

echo "== measuring idle RSS / CPU for ${IDLE_SECONDS}s =="
PID="$(cat "$DAEMON_HOME/daemon.pid" | tr -d '[:space:]')"
STATUS_BEFORE="$(MYPULSE_CREDENTIAL_BACKEND=file "$MYPULSE" --home "$DAEMON_HOME" status --json)"
IDLE_JSON="$(python3 - "$PID" "$IDLE_SECONDS" <<'PY'
import subprocess, sys, time, json
pid, seconds = sys.argv[1], float(sys.argv[2])

def cputime_seconds(pid):
    out = subprocess.run(["ps", "-o", "rss=,time=", "-p", pid], capture_output=True, text=True).stdout.strip()
    if not out:
        return None, None
    rss, t = out.split()[:2]
    days = 0
    if "-" in t:
        d, t = t.split("-"); days = int(d)
    parts = [float(x) for x in t.split(":")]
    while len(parts) < 3:
        parts.insert(0, 0.0)
    secs = days * 86400 + parts[0] * 3600 + parts[1] * 60 + parts[2]
    return int(rss), secs

rss0, cpu0 = cputime_seconds(pid)
wall0 = time.time()
rss_samples = []
time.sleep(1)
while time.time() - wall0 < seconds:
    rss, _ = cputime_seconds(pid)
    if rss is None:
        break
    rss_samples.append(rss)
    time.sleep(2)
rss1, cpu1 = cputime_seconds(pid)
wall = time.time() - wall0
avg_cpu = (cpu1 - cpu0) / wall * 100.0 if cpu1 is not None and wall > 0 else None
print(json.dumps({
    "idle_seconds": round(wall, 2),
    "rss_kb_avg": round(sum(rss_samples) / len(rss_samples), 1) if rss_samples else None,
    "rss_kb_max": max(rss_samples) if rss_samples else None,
    "rss_mib_avg": round(sum(rss_samples) / len(rss_samples) / 1024.0, 2) if rss_samples else None,
    "idle_cpu_percent": round(avg_cpu, 4) if avg_cpu is not None else None,
    "cpu_seconds_delta": round(cpu1 - cpu0, 3) if cpu1 is not None else None,
}))
PY
)"
STATUS_AFTER_IDLE="$(MYPULSE_CREDENTIAL_BACKEND=file "$MYPULSE" --home "$DAEMON_HOME" status --json)"

echo "== measuring change -> dashboard latency ($LATENCY_SAMPLES samples) =="
LATENCY_JSON="$(python3 - "$TMP" "$BASE" "$ADMIN" "$LATENCY_SAMPLES" <<'PY'
import json, sys, time, urllib.request
tmp, base, admin, samples = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
repo = f"{tmp}/projects/repo-1"
def get_state():
    req = urllib.request.Request(base + "/api/v1/mypulse/worktrees", headers={"Authorization": "Bearer " + admin})
    with urllib.request.urlopen(req, timeout=5) as r:
        return json.load(r)["worktrees"]
def wait_for(pred, timeout=30):
    end = time.time() + timeout
    while time.time() < end:
        for w in get_state():
            if pred(w):
                return True
        time.sleep(0.02)
    return False
wait_for(lambda w: w["branch"] == "main" and "repo-1" in w["repository_name"], 10)
lat = []
for i in range(1, samples + 1):
    lines = ["# repo 1"] + [f"change {i}.{j}" for j in range(i + 1)]
    open(repo + "/README.md", "w").write("\n".join(lines) + "\n")
    t0 = time.time()
    target_added = i + 1
    ok = wait_for(lambda w: w["branch"] == "main" and "repo-1" in w["repository_name"] and w["added_lines"] >= target_added, 20)
    t1 = time.time()
    if ok:
        lat.append(round(t1 - t0, 3))
    time.sleep(0.3)
lat_sorted = sorted(lat)
def pct(p):
    if not lat_sorted: return None
    k = max(0, min(len(lat_sorted) - 1, int(round((p / 100.0) * (len(lat_sorted) - 1)))))
    return lat_sorted[k]
print(json.dumps({
    "samples": len(lat_sorted),
    "latency_seconds": lat_sorted,
    "p50_seconds": pct(50),
    "p95_seconds": pct(95),
    "max_seconds": max(lat_sorted) if lat_sorted else None,
}))
PY
)"

echo "== scripted development scenario for ${SCENARIO_SECONDS}s (traffic) =="
TRAFFIC_JSON="$(python3 - "$MYPULSE" "$DAEMON_HOME" "$TMP" "$SCENARIO_SECONDS" <<'PY'
import json, os, subprocess, sys, time
binp, home, tmp, seconds = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4])
env = dict(os.environ, MYPULSE_CREDENTIAL_BACKEND="file", RUST_LOG="warn")
def status():
    out = subprocess.run([binp, "--home", home, "status", "--json"], capture_output=True, text=True, env=env).stdout
    return json.loads(out)
def git(repo, *args):
    subprocess.run(["git", "-C", repo, "-c", "user.email=perf@example.invalid", "-c", "user.name=Perf", *args],
                   capture_output=True)
before = status()
t0 = time.time()
repo = f"{tmp}/projects/repo-2"
i = 0
commits = 0
while time.time() - t0 < seconds:
    i += 1
    # Typical edit burst: modify a tracked file every ~10 seconds, commit every ~40s.
    open(f"{repo}/src/lib.rs", "a").write(f"// edit {i}\n")
    if i % 4 == 0:
        git(repo, "add", ".")
        git(repo, "commit", "-qm", f"edit {i}")
        commits += 1
    if i == 3:
        git(repo, "checkout", "-q", "-b", "feat/perf-script")
    if i == 5:
        subprocess.run([binp, "--home", home, "session", "start", "--objective", "Perf scenario session"],
                       cwd=repo, env=env, capture_output=True)
        subprocess.run([binp, "--home", home, "session", "update", "--step", f"Step {i}"],
                       cwd=repo, env=env, capture_output=True)
    time.sleep(min(10.0, max(0.0, seconds - (time.time() - t0))))
after = status()
wall = time.time() - t0
print(json.dumps({
    "scenario_seconds": round(wall, 1),
    "edits": i,
    "commits": commits,
    "events_sent": after["sync"]["events_sent"] - before["sync"]["events_sent"],
    "bytes_sent": after["sync"]["bytes_sent"] - before["sync"]["bytes_sent"],
    "pending_after": after["pending_events"],
}))
PY
)"

python3 - "$OUTPUT" "$IDLE_JSON" "$LATENCY_JSON" "$TRAFFIC_JSON" "$STATUS_BEFORE" "$STATUS_AFTER_IDLE" "$REPOS" "$WORKTREES" "$FLUSH_WINDOW" "$DEBOUNCE" <<'PY'
import json, platform, subprocess, sys
out_path, idle, lat, traffic, sb, sa, repos, wts = sys.argv[1], json.loads(sys.argv[2]), json.loads(sys.argv[3]), json.loads(sys.argv[4]), json.loads(sys.argv[5]), json.loads(sys.argv[6]), int(sys.argv[7]), int(sys.argv[8])
flush_window, debounce = int(sys.argv[9]), int(sys.argv[10])
idle_bytes = sa["sync"]["bytes_sent"] - sb["sync"]["bytes_sent"]
idle_s = max(idle["idle_seconds"], 1)
active = traffic
active_hourly_bytes = active["bytes_sent"] * (3600.0 / max(active["scenario_seconds"], 1))
idle_hourly_bytes = idle_bytes * (3600.0 / idle_s)
# Daily estimate: 4 active hours (edits every ~10s) + 4 mostly-idle hours at the measured heartbeat rate.
daily_estimate = 4 * active_hourly_bytes + 4 * idle_hourly_bytes
result = {
    "environment": {
        "platform": platform.platform(),
        "machine": platform.machine(),
        "python": platform.python_version(),
        "cpu": subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip() or platform.processor(),
        "cpu_count": __import__("os").cpu_count(),
        "memory_bytes": int(subprocess.run(["sysctl", "-n", "hw.memsize"], capture_output=True, text=True).stdout.strip() or 0),
    },
    "workload": {"repositories": repos, "linked_worktrees": wts, "workspaces": repos + wts,
                 "debounce_seconds": debounce, "flush_window_seconds": flush_window},
    "idle": idle,
    "latency": lat,
    "traffic": {
        "scenario": active,
        "idle_bytes_per_hour": round(idle_hourly_bytes, 1),
        "active_bytes_per_hour": round(active_hourly_bytes, 1),
        "estimated_daily_bytes_4h_active_4h_idle": round(daily_estimate, 1),
        "estimated_daily_mib": round(daily_estimate / (1024 * 1024), 3),
    },
}
json.dump(result, open(out_path, "w"), indent=2)
print(json.dumps(result, indent=2))
PY
