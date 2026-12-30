# Implementation status, verification boundaries and known issues

Version: v0.1.0 (protocol v1). Last updated: 2026-12-30.

This document distinguishes **implemented and verified** (automated tests or
real local measurements), **implemented but not verified in this environment**,
and **not implemented**. Nothing in this repository was validated against a
real team of 20 people or a live GitHub/Claude Code/Codex installation.

## Implemented and verified

| Area | Evidence |
|---|---|
| Work Event Protocol v1 (17 event types, typed envelope, models, API types, remote normalization) | `mypulse-protocol` tests: wire format, round-trip, validation, remote canonicalization; generated JSON Schemas + 17 fixtures; Python cross-language validator (`tests/cross_language/validate_samples.py`) |
| Workspace discovery (authorized roots, `.git` dir/file, clones, linked worktrees, detached HEAD, unborn repo, submodule exclusion, excludes, symlink loop, unreadable dir, outside-root worktrees, missing root retention, removal events) | real-git integration tests in `crates/mypulse-core/tests/workspace.rs` |
| Git state (branch/head/detached/ahead-behind/status v2/numstat/commit stats/reflog-based local commit detection) | unit + integration tests on real repos |
| Watcher pipeline (notify, filtering, debounce, burst aggregation, single-flight, branch/commit/file events, linked worktree common-dir watch, new repo auto-discovery, overflow rescan path) | real filesystem integration tests |
| Worktree/repository reconciliation (add/remove worktree, state_changed ahead/behind, missing repo) | integration tests |
| Privacy filter (central scrubbing, switches, relative-path validation, pause suppression) | unit + integration tests; e2e asserts no absolute paths/tokens/prompts uploaded |
| SQLite local registry + outbox (monotonic sequence across reopen, coalescing excluding lifecycle, retention + capacity pruning, dead-letter) | unit tests |
| Daemon runtime, lock file, private socket + peer-uid check, IPC methods, status/doctor (offline & online), graceful shutdown | IPC unit test, e2e (`doctor` all-ok, status, start/stop, double-start via lock) |
| CLI commands (init, login, logout, start, stop, restart, status, doctor, discover, repositories, worktrees, sessions, config show/get/set, pause, resume, sync status/flush, session, test, hook) | e2e test drives all of them except `install`/`uninstall` |
| Device registration, single-use enrollment, token hashing, token rotation on re-register, revocation (admin/self/sibling, cross-member forbidden) | server API tests + e2e |
| Idempotent batch ingestion (duplicates, sequence conflicts, device mismatch, per-item validation, batch limit, ack_sequence) | server API tests |
| Late-event protection & snapshot authority (state ordering, stale sessions, workspace deactivation) | server API tests |
| SSE (state frame, live updates, replay via `since` and `Last-Event-ID`, `since=0`, gap→state path code, ACL-filtered frame) | server API tests + e2e live update |
| Project ACL (`restrict`/`open`/`grant`/`revoke`, filtered read endpoints and SSE) | server API tests + e2e |
| Potential overlap detection (changed files, normalized issue, same branch, related branch, default branch ignored, cross-member vs same-member) | server API tests + e2e |
| GitHub webhook (HMAC-SHA256, delivery dedupe, push / pull_request / issues / pull_request_review / check_run / workflow_run, member attribution, repo linking) | server API tests with locally signed payloads + e2e |
| Sync engine (snapshot, batch, flush, exponential backoff+jitter, heartbeat, pause/resume snapshot, unauthorized queue retention, credential reload) | e2e (revocation/flush paths), `sync_faults` tests (server down → queue → recovery, SIGKILL with pending events, lost ACK redelivery) + unit tests for jitter |
| Session manager & adapters (parallel sessions, resume without duplicate started, block/resume, finish, test status, stale expiry, Claude Code hooks via stdin, Codex notify payload, generic adapter) | integration tests + e2e |
| Team Activity dashboard (Members/Projects/Activity, provenance badges, overlap notices, light/dark theme, SSE, 401 token prompt) | static asset HTTP tests, CSP assertions, dataset/SSE e2e assertions, `node --check`; **no automated browser rendering test** |
| Reference server CLI (serve, member add/list, token create, device list/revoke, project restrict/open/grant/revoke/list) | used in manual and scripted runs; HTTP admin equivalents tested |
| Performance harness | `scripts/perf_measure.sh`, `scripts/load_test.py`, results in `docs/performance-report.md` |

Test count (this machine, macOS arm64): **74 automated tests** via
`cargo test --workspace` (protocol 14, core unit 32, core integration 11,
server unit 2, server API 12, CLI end-to-end 1, CLI fault-injection 2) — all
green; `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo fmt --check` clean. Raw performance artifacts are stored in
`docs/perf-results/`.

## Implemented but not verified in this environment

- **launchd / systemd user service installation** — unit/plist rendering is
  unit-tested; `mypulse install` was not executed against a live
  launchd/systemd session here (it would register a real login agent on this
  machine). Use `mypulse start` as the tested fallback.
- **macOS Keychain / Linux Secret Service credential backends** — wrappers use
  the standard `security` / `secret-tool` CLIs and are selected automatically;
  only the `file-0600` backend is exercised by tests (`MYPULSE_CREDENTIAL_BACKEND=file`).
  Keychain CLI passes the secret as an argument (briefly visible to the same
  user's process list).
- **Linux build and tests** — code is `cfg(unix)` cross-platform and CI
  defines an Ubuntu job, but only macOS was executed locally.
- **Live GitHub API polling fallback** — implemented (PRs, issues, latest
  Actions run) and shares the webhook mapping code tested with fixtures, but
  never called against `api.github.com` (no credentials in this environment).
- **Live Claude Code / Codex processes** — adapters are covered by unit tests
  and the e2e stdin/argv hook path, but no actual Claude Code or Codex binary
  was run. Hook/notify field names should be confirmed against your installed
  versions.
- **Browser rendering of the dashboard** — HTML/CSS/JS are served and asserted
  over HTTP; JS syntax is checked and all data/SSE endpoints are tested, but no
  headless browser screenshot/interaction test was run.
- **CI workflow on GitHub runners** — `.github/workflows/ci.yml` is written
  but was not executed on GitHub from this environment.
- **Real multi-machine pilot** — the two-member scenario ran as two separate
  `--home` "devices" with two real daemon processes on one host (loopback HTTP).

## Not implemented (v0.1 scope boundaries)

- Windows client support (deferred by specification; platform-specific code is
  guarded by `cfg(unix)`).
- Agent scheduling/remote control, code sync, P2P, blockchain, chat, AI daily
  reports, GitLab/GitCode, productivity scoring (explicitly out of scope).
- Automatic updates and graphical installer.
- Server-side data retention job (manual SQL documented; `stream_log` replay is
  capped at 5,000 updates, then falls back to a fresh `state` frame).
- Multi-tenant teams (single team per server; project-level ACLs only).
- Semantic (LLM-based) conflict detection (explicitly out of scope; overlaps
  are heuristic potential-overlap hints only).
- Dashboard live-update granularity: timeline items append in place from SSE;
  member/project panels are re-fetched via `/state` on a 250 ms debounce and
  re-rendered only when their data hash changes (push-driven, not polled).
  DOM is patched per section, not per entity.

## Known issues / limitations

1. **Reconciliation cost scales with workspaces** — every 60 s each repo runs
   `git worktree list` and each worktree a `git status` (numstat only when
   tracked changes exist). On 25 idle workspaces idle CPU measured 0.420%
   (60 s run including one reconciliation cycle; 0.141% in a 21 s tick-free
   window) on an M1 Pro — under the 0.5% target but with a narrow margin.
   Very large numbers of workspaces are bounded by
   `watcher.max_watched_workspaces` (default 200) for watching, but
   reconciliation still walks all active workspaces.
2. **`daemon.log` growth** — `mypulse start` redirects daemon output to
   `<home>/daemon.log` with no rotation. Use launchd/systemd or periodic
   truncation.
3. **Keychain argv exposure** — see above; acceptable for a per-user token but
   worth replacing with stdin-based storage in a future release.
4. **Dashboard token in URL** — when `MYPULSE_DASHBOARD_TOKEN` is enabled,
   EventSource cannot set headers, so the page passes `?token=`. Avoid logging
   query strings at your reverse proxy or inject the header there.
5. **Dashboard is open when no token is configured** — intended for loopback /
   trusted networks only; set `MYPULSE_DASHBOARD_TOKEN` for shared deployments.
6. **Project ACL scope** — restricted projects are hidden from device-token
   reads and SSE updates for non-granted members; the admin/dashboard view
   (operator or dashboard token) intentionally sees all projects. Member names,
   devices, and sessions without a repository are team-visible.
7. **Overlap detection depends on shared relative file paths** — disabling
   `privacy.share_file_paths` removes the file-overlap reason (issue/branch
   reasons still work). Paths are only compared as exact relative strings.
8. **History ordering** — the timeline is ordered by server receive cursor;
   `occurred_at` is displayed and used for last-write-wins state within a
   device. Large clock skew between devices does not corrupt projection but can
   make timeline timestamps look out of order.
9. **Snapshots include only open sessions** — a session finished while the
   client was paused/offline appears as `stale` on the server after resume
   rather than `completed` (and a "Session expired" timeline entry is recorded
   only for events, not snapshots). No duplicate or lost state otherwise.
10. **Restart required for config edits** — `mypulse config set` does not hot
    reload the daemon; run `mypulse restart` (pause/resume does apply live).
11. **`mypulse init` non-interactive** — without `--yes` and without a TTY it
    proceeds with detected roots instead of failing; pass `--roots` or `--yes`
    explicitly in automation.
12. **SQLite single-writer server** — one connection behind a mutex and a
    global ingest lock; sufficient for team scale (see load test) but not
    horizontally scalable.
13. **Sequence gaps** — crashes between sequence allocation and insert, and
    in-place coalescing, leave gaps in device sequences. `ack_sequence` is the
    highest persisted sequence, not a contiguous watermark.
14. **Hook failures are silent by default** — by design hooks exit 0; use
    `MYPULSE_HOOK_STRICT=1` while setting them up.

## Next steps

1. Run the full suite and CI on Linux/macOS runners; fix any platform drift.
2. Live pilot with two real users on separate machines over HTTPS; measure a
   real working day's traffic and latency.
3. Verify `mypulse install` on real launchd/systemd user sessions; exercise the
   Keychain and Secret Service backends.
4. Confirm Claude Code hook names and Codex `notify` payload against current
   releases; adjust adapters if fields changed.
5. Configure a GitHub App in a test org and verify webhook delivery plus the
   polling fallback with a real token.
6. Integrate the reference server module into the existing lab dashboard
   (auth adapter + route mounting) per ADR-0005 / `docs/deployment.md` §9.
7. Add server-side retention job and log rotation; optionally switch Keychain
   secret input to stdin.
