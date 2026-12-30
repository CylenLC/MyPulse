# Architecture

## Components

```
Developer devices (macOS, Linux; Windows later)
  mypulse (CLI)   Claude Code hooks   Codex notify   generic stdio tools
        \               |                  |              /
         \____ Unix socket NDJSON (0600, peer-uid checked) ____/
                              |
                     mypulse-daemon  (one per user/home, lock file)
                     ├── Workspace Discovery Engine  (roots, git probes, worktree list)
                     ├── Workspace Watcher           (notify → filter → debounce → single-flight refresh)
                     ├── Git State Tracker           (git CLI, timeouts, concurrency semaphore)
                     ├── Work Session Manager        (sessions, stale sweeper, test results)
                     ├── Agent Adapters              (claude-code, codex, generic)
                     ├── Privacy Filter              (central scrubbing / switches)
                     ├── Local Registry + SQLite Outbox (WAL, transactional sequence)
                     └── Sync Engine                 (snapshot, batches, backoff, heartbeat, prune)
                              |
                              | HTTPS / JSON / batch events + snapshots (device bearer token)
                              ▼
              mypulse-server (reference dashboard server; Axum + SQLite)
                     ├── Auth & Device Registry      (enrollment/device tokens, revocation, ACLs)
                     ├── Event Ingestion             (schema validation, idempotency, dedupe)
                     ├── Event Store                 (append-only history)
                     ├── State Projection            (late-event safe, per workspace/session)
                     ├── GitHub Integration          (HMAC webhook, dedupe, REST poller fallback)
                     ├── SSE Hub + durable stream_log (state / update / replay / resync)
                     └── Embedded Team Activity Dashboard (/dashboard)
```

MyPulse never schedules or controls agents, never modifies MyRuntime, and never
introduces message brokers, caches or peer-to-peer links.

## Crates

| Crate | Responsibility |
|---|---|
| `mypulse-protocol` | Envelope, 17 event bodies, models, API wire types, remote URL normalization, JSON Schema exporter |
| `mypulse-core` | `config`, `privacy`, `git`, `discovery`, `storage`, `runtime`, `watcher`, `session`, `adapters/*`, `auth`, `sync`, `ipc`, `service`, `daemon` |
| `mypulse-daemon` | Thin binary calling `mypulse_core::daemon::run_daemon` (used by launchd/systemd or `mypulse start`) |
| `mypulse-cli` | `mypulse` command-line client and hooks |
| `mypulse-server` | Reference server library + binary + embedded dashboard assets |

## Local data model (SQLite, `mypulse.db`, WAL)

`meta` (`device_id`, `next_sequence`, `paused`, `online_since`, drop counters),
`local_repositories` (per clone; `common_dir` unique), `workspaces` (per
worktree, absolute local paths live only here), `sessions`, `outbox`
(`event_json`, `status via acked_at`, `attempts`, `last_error`), `sync_state`.
The database file, home directory, socket and fallback credential file are
chmod-restricted (0600/0700).

## Server data model (SQLite, WAL, `schema_migrations`)

`members`, `enrollment_tokens`, `devices`, `events` (append-only, unique
`event_id`, unique `(device_id, device_sequence)`), `repositories`,
`repo_local`, `workspaces` (projected `WorkspaceState` with
`last_occurred_us,last_sequence`), `sessions`, `project_acl`, `project_access`,
`github_deliveries`, `github_issues`, `github_pulls`, `github_ci`, `activity`
(timeline, cursor), `stream_log` (durable SSE updates, cursor).

## Watcher pipeline

```
OS filesystem event (notify)
  → relevance filter (excluded dirs, .git objects/logs/locks, git metadata allow-list)
  → per-workspace debounce (2 s default; resets while events keep arriving)
  → single-flight git refresh (one in-flight refresh per workspace; dirty-while-busy re-queued)
  → git status --porcelain=v2 -z --branch + numstat (bounded 5 s timeout, 3 concurrent git processes, GIT_OPTIONAL_LOCKS=0)
  → compare with last persisted state
  → emit only changes: git.branch_changed / git.head_changed / git.commit_created / git.workspace_changed
  → outbox coalescing → sync
```

Linked worktrees are watched through both their worktree path and their
per-worktree git dir + the shared common dir (`.git/refs`, `.git/HEAD`, …).
Watcher overflow (`need_rescan`) or notify errors schedule a full rescan.
Worktree reconciliation runs every 60 s (discover added/removed worktrees,
refresh ahead/behind and last activity); repository reconciliation rescans
roots every 15 min. Authorized roots are also watched non-recursively so a new
project directory containing `.git` is discovered within one debounce window.

## Discovery rules

- Roots are explicitly configured/confirmed; `/`, `$HOME` and ancestors of
  `$HOME` are refused. Symlinked directories are never traversed (loop-safe).
- Directories matching excludes (`node_modules`, `.venv`, `venv`,
  `__pycache__`, `.cache`, `datasets`, `checkpoints`, `outputs`, `target`,
  `.tox`, …) are skipped; `.git/objects` is never watched.
- Repositories are identified by git (`rev-parse`, `remote get-url origin`,
  `worktree list --porcelain -z`), grouped by canonical `--git-common-dir`;
  directory names and branch names are never used as identity. `.git` files
  (linked worktrees, submodules) and `.git` directories are both recognized.
- Submodules are not registered as independent repositories. Unborn repos
  (no commits), detached HEADs, multiple clones of the same remote and
  local-only repos (stable `local_<uuid>` id) are supported.
- A repo/worktree under an unreadable or unmounted root is kept in the registry
  instead of being deleted; missing worktrees are removed via `git worktree
  list` reconciliation.

## Reliability & failure modes

| Failure | Behaviour |
|---|---|
| Server unreachable / offline | Events stay in outbox; exponential backoff with jitter; state `backoff` then `offline` after `offline_timeout_seconds`; auto-resume |
| Lost ACK / duplicate delivery | Redelivery deduplicated by `event_id` (client's `duplicate` results are acked) |
| Client crash mid-send | Outbox rows remain unacked; sequence gaps allowed; restart resumes; snapshot on start |
| Daemon crash | launchd/systemd restarts it; lock file prevents duplicates; stale socket removed on bind |
| Watcher overflow | Full rescan + reconciliation refresh |
| Late/out-of-order events | Stored historically; projection ignores events older than `(occurred_at, sequence)` |
| Pause | No events produced or sent; resume sends a fresh snapshot |
| Device revoked | Sync enters `unauthorized`, stops retrying aggressively, keeps queued events, re-login rotates token |

## Three distinct states (never conflated)

1. **Device online** — recent authenticated contact (`last_seen_at` within
   offline timeout, not revoked). Shown on device chips only.
2. **Workspace recently changed** — `last_activity_at` of a worktree from git
   or filesystem observation.
3. **Work session active/blocked** — explicitly reported session lifecycle.

The dashboard does not treat online or dirty files as "working", and computes
no productivity metrics from line counts, online time or agent calls.

## Potential overlap detection

Computed server-side on demand from active, visible worktrees of the same
`repository_id` (different workspaces): overlapping relative `changed_files`,
same normalized `related_issue` across their open sessions, identical
non-default branch, or shared branch prefix (`feat/*`). Results are labelled
`potential_overlap` with reasons, never as merge conflicts; no LLM is used and
nothing is blocked or modified. Only repositories visible to the viewer are
considered.
