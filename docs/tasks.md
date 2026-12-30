# Task breakdown (dependencies & acceptance criteria)

Status legend: ✅ done and verified by automated tests or real measurements ·
🟡 partial · ⬜ not implemented. Verification evidence lives in the test suite
(`cargo test --workspace`), `docs/performance-report.md` and `docs/status.md`.

## Phase 0 — Architecture & Protocol

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P0-1 | Inspect existing dashboard / repo environment | – | Existing MyRuntime checkout located read-only; no files modified; decision recorded | ✅ (MyRuntime not modified; reference server chosen) |
| P0-2 | ADRs for architecture, protocol, outbox, privacy, server, sessions | P0-1 | 6 ADRs merged under `docs/adr/` | ✅ |
| P0-3 | `mypulse-protocol` crate: envelope, 17 event types, models, API types | P0-2 | Typed round-trip tests, wire format matches spec example, unknown types rejected | ✅ (11 unit tests) |
| P0-4 | JSON Schema + fixtures + cross-language checker | P0-3 | `export-schemas --check` clean; 17 fixtures validate in Rust and Python | ✅ |
| P0-5 | Freeze `/api/v1/mypulse/*` contract in `api.rs` + `docs/api.md` | P0-3 | Client & server compile against the same types | ✅ |

## Phase 1 — Local Workspace Awareness

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P1-1 | Config, paths, privacy filter | P0-3 | Defaults match spec parameters; secret/path scrubbing tests | ✅ |
| P1-2 | Git CLI wrapper (probe, status v2, numstat, worktrees, reflog, stats) | P1-1 | Real-repo tests incl. unborn, detached, ahead/behind, linked worktree | ✅ |
| P1-3 | Discovery engine (roots, excludes, worktree native, clones, submodules, symlinks, unreadable dirs, outside roots) | P1-2 | Real git integration tests for every listed edge case | ✅ |
| P1-4 | SQLite registry + outbox storage | P1-1 | Sequence monotonic across reopen; coalescing; prune rules; lifecycle retention | ✅ |
| P1-5 | Watcher pipeline (notify → filter → debounce → single-flight refresh → diff → events) | P1-2, P1-3, P1-4 | Real filesystem events, burst aggregation, commit/branch detection, linked worktree common-dir watch, new-repo auto discovery | ✅ |
| P1-6 | Worktree/repository reconciliation timers | P1-5 | Add/remove worktree detected, vanished repo removed, missing root retained | ✅ |
| P1-7 | Daemon runtime + IPC + lock + status + doctor | P1-5 | Socket 0600/0700, peer uid, single instance, graceful shutdown, status/doctor JSON | ✅ |
| P1-8 | CLI commands (init/login/logout/start/stop/restart/status/doctor/discover/repositories/worktrees/sessions/config/pause/resume/sync/session/test/hook) | P1-7 | CLI exercised end-to-end in tests | ✅ |
| P1-9 | launchd / systemd user services | P1-7 | Unit/plist generation, install/uninstall without sudo | 🟡 generated & unit-rendered; live `launchctl`/`systemctl --user` install not run in this sandbox |
| P1-10 | Windows platform abstraction | – | Compiles on Windows | ⬜ deferred by spec |

## Phase 2 — Reliable Synchronization

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P2-1 | Device credential storage (Keychain / Secret Service / 0600 file) | P1-7 | 0600 permissions, no secrets in config/logs, logout clears | ✅ (file backend tested; keychain/secret-tool wrappers implemented, not exercised in this environment) |
| P2-2 | Registration + device tokens + revocation | P0-5 | Single-use enrollment, token rotation, 401 after revoke, 403 cross-member | ✅ |
| P2-3 | Server SQLite migrations, event store, idempotent batch ingestion | P2-2 | Duplicates/sequence conflicts/device mismatch tests; 0 duplicate rows | ✅ |
| P2-4 | State projection with late-event protection + snapshots | P2-3 | Late events stored but ignored for state; snapshot authoritative; stale sessions | ✅ |
| P2-5 | Sync engine (snapshot, batch, flush window, backoff+jitter, heartbeat, offline, prune) | P1-4, P2-2 | Offline queueing, flush, unauthorized handling, recovery in e2e | ✅ (`sync_faults.rs`: server down/up, SIGKILL with pending events, lost ACK) |
| P2-6 | Read endpoints + SSE hub with replay/resync | P2-4 | Initial state frame, live update, `since`/Last-Event-ID replay, gap→state, ACL filtering | ✅ |
| P2-7 | Load / multi-device verification (20 members / 50 devices) | P2-6 | Duplicate persistence 0; report measured latency/throughput | ✅ (see performance report; scripted single-host load, not a real 20-person team) |

## Phase 3 — Work Session Awareness

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P3-1 | Session Manager (start/update/block/finish, parallel sessions, auto workspace, stale sweeper) | P1-8 | Lifecycle events, parallel sessions, stale expiry, pause behaviour tests | ✅ |
| P3-2 | CLI `mypulse session …` + `mypulse test …` | P3-1 | Commands work from real repo dirs; e2e coverage | ✅ |
| P3-3 | Generic IPC/hook adapter | P3-1 | event mapping tests | ✅ |
| P3-4 | Claude Code adapter + hook config & merge script | P3-1 | Unit + e2e stdin hook; prompt text never uploaded | ✅ (not run inside a live Claude Code process) |
| P3-5 | Codex adapter + notify config | P3-1 | Payload parsing tests incl. ignored message fields; e2e turn events | ✅ (not run inside a live Codex process) |

## Phase 4 — Team Collaboration

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P4-1 | GitHub webhook verification, dedupe, event mapping, member/repo linking | P2-4 | HMAC tests, 6 event types, duplicates, attribution | ✅ |
| P4-2 | GitHub REST compensation poller | P4-1 | Configured, parses PRs/issues/runs | 🟡 implemented; not exercised against live GitHub API |
| P4-3 | Team Activity dashboard (Members / Projects / Activity, SSE, light/dark, provenance badges) | P2-6 | Served with CSP; assets tested; JS syntax checked; data endpoints e2e-tested | ✅ (no automated browser rendering test) |
| P4-4 | Project ACLs + filtered reads/SSE | P2-3 | Restricted repo hidden from non-granted device tokens & streams | ✅ |
| P4-5 | Potential overlap detection | P2-4, P4-4 | changed files / issue / same & related branch; default branch ignored; labeled potential | ✅ |
| P4-6 | Real two-member end-to-end scenario | P1–P4 | Two homes/daemons, real repos & worktrees, CLI + hooks, watcher, overlap, webhook, ACL, SSE, revoke | ✅ (`mypulse-cli/tests/e2e.rs`) |

## Phase 5 — Release Validation

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P5-1 | Unit + integration + e2e + fault-injection tests | P0–P4 | `cargo test --workspace` green | ✅ (74 tests incl. offline/crash/lost-ACK) |
| P5-2 | Performance measurement harness + report | P2, P3 | Recorded environment, method and real numbers | ✅ (`scripts/perf_measure.sh`, `scripts/load_test.py`, report) |
| P5-3 | CI (fmt, clippy -D warnings, schema check, tests, release matrix, artifacts) | P5-1 | `.github/workflows/ci.yml` | ✅ configured; not executed on GitHub runners from this environment |
| P5-4 | Install/uninstall scripts, example config, docs suite | P1-8 | scripts syntax-checked; docs cover deploy/onboarding/integrations/troubleshooting | ✅ |
| P5-5 | Cross-platform release binaries (macOS + Linux) | P5-3 | Built on CI matrix and attached to tag releases | 🟡 macOS built locally; Linux build only via CI definition (not run here) |
| P5-6 | Security review / live multi-user pilot | all | Two real users on two machines | ⬜ requires real deployment and users |
