# Performance report

All numbers below were **measured on this machine** on 2026-12-30 with release
binaries (`cargo build --release`, v0.1.0) and are reproducible with
`scripts/perf_measure.sh` and `scripts/load_test.py`. Nothing here is a
projection presented as an achieved result; estimates are labelled as such.

## Environment

| Item | Value |
|---|---|
| Machine | Apple M1 Pro, 10 cores, 16 GiB RAM (arm64) |
| OS | macOS 27.3.1 (build 26C91) |
| Rust | rustc 1.96.0 (stable aarch64-apple-darwin) |
| Binaries | `mypulse` 7.7 MB, `mypulse-daemon` 7.2 MB, `mypulse-server` 7.3 MB (stripped release) |
| Network | loopback HTTP (`127.0.0.1`); no TLS overhead included |
| Load generator | Python 3.15.2 standard library, same machine as the server |

## Summary against targets

| Metric | Target | Measured | Verdict |
|---|---|---|---|
| Idle CPU (25 worktrees, 60 s window incl. one reconciliation cycle) | < 0.5% | **0.420%** (0.26 CPU-s / 61.87 s) | meets target on this machine (narrow margin) |
| Daemon RSS (same run) | < 50 MiB | **12.99 MiB avg**, 13.08 MiB max | meets |
| Daily sync traffic per device | < 5 MiB | **≈ 1.90 MiB/day** (extrapolated from a 2-minute scripted scenario + measured heartbeat rate) | meets target under this scenario; see caveats |
| End-to-end update latency P95 | < 5 s | **5.208 s** with spec-suggested defaults (2 s debounce + 3 s flush window); **4.213 s** with `sync.flush_window_seconds = 2` | target slightly missed with default flush 3 s; met when flush window is 2 s |
| Team scale (20 members / 50 devices) | 50 concurrent devices | 50 devices, 20 members, 19,100 events in 24.6 s, 0 errors | scripted single-host load (see caveats) |
| Duplicate persisted events | 0 | **0** (19,100 rows = 19,100 distinct `event_id`s; also 0 in client fault tests) | meets |
| Lost persisted events in tested fault scenarios | 0 | 0 observed (offline, crash, lost ACK, revocation, duplicate, out-of-order, backlog tests) | meets within tested scenarios |

## Measurement definitions (口径)

- **Idle CPU**: `ps -o time=` (process CPU time, 10 ms resolution) sampled for
  the daemon PID at the start and end of the window; CPU% = ΔCPU-time / wall
  time × 100. This is a true interval average, not `ps -o %cpu=` (which on
  macOS is a lifetime average). The daemon was idle: no edits, no sessions, no
  CLI calls during the window. A 60 s worktree reconciliation tick fires inside
  the 60 s window, so the measured value represents steady-state idle with
  reconciliation, not a tick-free minimum.
- **RSS**: `ps -o rss=` (KiB) sampled every 2 s; average and maximum reported.
- **Change → dashboard latency**: write a tracked file (each edit grows the
  diff so the server projection must change), then poll
  `GET /api/v1/mypulse/worktrees` every 20 ms (loopback) until `added_lines`
  reflects the edit. Measured wall-clock time includes watcher debounce
  (`watcher.debounce_seconds = 2`), notify delivery, debounce tick (100 ms),
  git refresh, outbox enqueue, sync flush window (3 s or 2 s), HTTP upload,
  projection and poll granularity. 12 samples; P50/P95 computed on sorted
  samples.
- **Traffic**: delta of `sync.bytes_sent` (request body bytes of snapshots +
  batches, reported by the daemon) across an idle window and across a scripted
  120 s development scenario (edit a tracked file every ~10 s, commit every
  ~40 s, one branch switch, one session start + update). Daily estimate = 4 h
  at the measured active rate + 4 h at the measured idle/heartbeat rate. This
  is an extrapolation, not a full-day observation; real usage with many
  worktrees changing simultaneously or larger sessions will differ.
- **Server load**: each device (thread) uploads a 10-event batch
  (9 × `git.workspace_changed` + 1 `device.heartbeat`) every 0.5 s, with a 10%
  chance to resend a previously acknowledged event (byte-identical duplicate),
  after one initial discovery batch. Latency is measured client-side around
  each HTTP request (connect + send + response, loopback). 5 concurrent SSE
  clients read `/stream` with the admin token. Duration 20 s (24.6 s total
  including setup/teardown).

## Client measurement — Run A (shipped defaults: debounce 2 s, flush window 3 s)

Command:

```sh
scripts/perf_measure.sh --repos 20 --worktrees 5 --idle-seconds 60 \
  --latency-samples 12 --scenario-seconds 120 --output perf-defaults.json
```

Workload: 20 git repositories + 5 linked worktrees = 25 workspaces, 1 daemon,
local reference server.

| Metric | Result |
|---|---|
| Idle window | 61.87 s |
| RSS | avg 13,306.7 KiB (**12.99 MiB**), max 13,392 KiB (13.08 MiB) |
| Idle CPU | **0.4202%** (0.26 CPU-seconds / 61.87 s) |
| Latency samples (s) | 2.702, 5.136, 5.162, 5.167, 5.178, 5.181, 5.193, 5.201, 5.202, 5.203, 5.208, 5.231 |
| Latency P50 / P95 / max | **5.193 s / 5.208 s / 5.231 s** |
| Scenario traffic | 120.1 s, 12 edits, 3 commits, 25 events sent, 15,717 bytes, 0 pending at end (≈ 629 B/event) |
| Idle (heartbeat) rate | 25,776.6 bytes/hour |
| Active rate | 471,117.4 bytes/hour |
| Extrapolated daily (4 h active + 4 h idle) | 1,987,576 bytes ≈ **1.90 MiB/day** |

Observation: latency ≈ 2 s debounce + 0.1 s tick + ~0.05 s git + 3 s flush
window + ~0.02 s poll ≈ 5.17 s. The first sample (2.70 s) arrived while the
sync loop was already inside a flush window from a preceding event.

## Client measurement — Run B (`sync.flush_window_seconds = 2`)

Command (shorter idle/scenario window; same 25 workspaces):

```sh
scripts/perf_measure.sh --repos 20 --worktrees 5 --idle-seconds 20 \
  --latency-samples 12 --scenario-seconds 40 --flush-window 2 --output perf-flush2.json
```

| Metric | Result |
|---|---|
| Idle window | 21.31 s (no reconciliation tick inside window) |
| RSS | avg 13,160 KiB (**12.85 MiB**), max 13,184 KiB |
| Idle CPU | 0.1408% (0.03 CPU-s / 21.31 s) |
| Latency samples (s) | 3.810, 4.167, 4.180, 4.181, 4.185, 4.187, 4.199, 4.200, 4.202, 4.211, 4.213, 5.173 |
| Latency P50 / P95 / max | **4.199 s / 4.213 s / 5.173 s** |
| Scenario traffic | 40.0 s, 4 edits, 1 commit, 7 events, 4,424 bytes (1 event still inside flush window at stop); active rate 398,160 B/h → 1.52 MiB/day extrapolated |

The single 5.173 s sample is an outlier consistent with a batch landing at the
edge of a flush window / reconciliation tick.

**Recommendation.** The specification's suggested initial parameters (2 s
debounce + 3 s flush window) add up to ~5.0 s before processing, so the 5 s P95
target is met only when the flush window is reduced to 2 s (4.21 s P95) or the
debounce to 1 s. `examples/config.toml` documents both; shipped defaults keep
the suggested values and users who want strict P95 < 5 s can set
`mypulse config set sync.flush_window_seconds 2`.

## Server load test — 20 members / 50 devices

Command:

```sh
MYPULSE_SERVER_DB=/tmp/mp-load/server.db MYPULSE_ADMIN_TOKEN=load-admin \
  target/release/mypulse-server serve --bind 127.0.0.1:18788 --db /tmp/mp-load/server.db --admin-token load-admin &

python3 scripts/load_test.py --base http://127.0.0.1:18788 --admin-token load-admin \
  --members 20 --devices 50 --duration 20 --interval 0.5 --batch 10 --sse-clients 5 \
  --output load-results.json
```

Results:

| Metric | Result |
|---|---|
| Members / devices (real HTTP registration with 50 single-use tokens) | 20 / 50 (10 members × 3 devices, 10 × 2) |
| Duration / requests | 24.64 s / 1,950 batch requests (79.2 req/s) |
| Events accepted / duplicate / rejected | 19,100 / 39 / 0 |
| Accepted throughput | 775.3 events/s |
| Client errors | 0 |
| Upload bytes | 12,225,646 (~6.3 KB per 10-event batch) |
| Request latency | P50 **18.76 ms**, P95 **39.51 ms**, P99 54.47 ms, max 61.89 ms |
| SSE clients | 5 connected, 95,505 `state`/`update` frames delivered total, 0 errors |
| Server RSS after load | 20,672 KiB (≈ 20.2 MiB) |
| Server log errors/panics | 0 |

Database verification after the run (`sqlite3 server.db`):

| Check | Result |
|---|---|
| `events` rows / distinct `event_id` | 19,100 / 19,100 → **0 duplicates persisted** (39 duplicate deliveries were acknowledged idempotently) |
| Duplicate `(device_id, device_sequence)` rows | 0 (unique constraint; no `sequence_conflict` rejections) |
| `workspaces` / `repositories` / `devices` / `members` | 50 / 10 / 50 / 20 |
| `activity` (timeline items) | 50 (only `worktree.discovered`; `workspace_changed` and heartbeats are correctly excluded) |
| `stream_log` rows | 19,150 |

Caveats: single host, loopback (no TLS, no WAN latency/packet loss), synthetic
uniform batches from threads (not 20 humans on 50 physical machines), 20 s
duration. It demonstrates the server handles the target concurrency and volume
without duplicate persistence or errors; it is **not** a substitute for the
20-person real-world pilot, which has not been performed.

## Fault-injection verification (no data loss / duplication)

`crates/mypulse-cli/tests/sync_faults.rs` runs real server + daemon processes:

| Scenario | Result |
|---|---|
| Server shut down while events are produced | Events remain queued (`pending >= 2`), sync reports `backoff`/`offline` with `network error: connection failed`; after server restart on the same DB/port the queue drains to 0 and the server projects objective + dirty-file state |
| Client daemon killed with `SIGKILL` while events are pending (server down) | After restarting server and daemon, pending events are delivered exactly once; `(device_id, device_sequence)` stays unique |
| Lost ACK (HTTP proxy drops the first `/events/batch` response after the server persisted it) | Client retries the same `event_id`s; server answers duplicate; client acks; event count increases by exactly 1, 0 duplicate rows, session visible on the dashboard |

Additional automated coverage (server API tests): duplicate redelivery,
out-of-order/late events not overwriting newer state, per-item rejection
isolation, device revocation, offline retention/capacity prune, coalescing
without losing lifecycle events, 5,000-update SSE replay and ACL filtering.

## What was not measured

- Linux client/server performance (only macOS was available locally).
- Multi-hour or full-workday runs; traffic/day is extrapolated from 120 s.
- WAN/HTTPS latency and packet loss; the 5 s latency target was evaluated on
  loopback.
- 20 real users on 50 physical devices; CPU/RSS for larger repositories
  (multi-hundred-MB worktrees) or very large monorepos.
- Dashboard browser rendering cost (no headless browser benchmark).
- GitHub API polling, Claude Code and Codex runtime overhead (not run live).
