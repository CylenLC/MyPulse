# MyPulse

**Real-time engineering awareness for small teams.** MyPulse shows what each
teammate is working on — repositories, worktrees, branches, uncommitted changes,
work sessions and coding-agent activity — on one shared, push-updated dashboard,
without changing anyone's development workflow and without collecting source
code, diffs, prompts or personal activity.

MyPulse is independent from MyRuntime (it does not schedule or control agents
and does not modify MyRuntime). It is not a project-management system and not
employee monitoring software.

```text
Developer devices (macOS, Linux)                         Central server
┌──────────────────────────────────────────┐        ┌──────────────────────────────┐
│ mypulse CLI / Claude Code / Codex hooks  │        │ mypulse-server (reference)   │
│        │ local IPC (0600 Unix socket)     │        │  auth · ingestion · store    │
│        ▼                                  │ HTTPS  │  projection · ACL · GitHub   │
│ mypulse-daemon                            │───────▶│  SSE hub · /dashboard        │
│  discovery · watcher · sessions · privacy │  JSON  └──────────────────────────────┘
│  SQLite registry + outbox · sync engine   │  + SSE
└──────────────────────────────────────────┘
```

## Highlights

- **Automatic workspace discovery** — authorized roots, git-native repository
  identity (normalized remote, never directory/branch names), linked worktrees,
  multiple clones, unborn repos, detached HEAD, submodules, symlink-loop and
  permission-error safety, outside-root worktrees recognized but not shared by
  default.
- **Low-overhead watching** — OS filesystem notifications (`notify`), relevance
  filtering, 2 s debounce, single-flight git refresh, bounded git subprocess
  concurrency and timeouts, state-diff-only events, reconciliation timers and
  overflow recovery.
- **Unified work sessions** — human CLI sessions, Claude Code hooks, Codex
  notify, generic stdio adapter; parallel sessions; stale-session expiry; test
  result reporting; honest "objective not reported" instead of invented
  semantics; no LLM calls.
- **Reliable sync** — SQLite outbox, device-monotonic sequences, UUID v7 event
  ids, at-least-once batches with idempotent server ingestion, exponential
  backoff with jitter, offline retention, heartbeats, full snapshots, late-event
  protection and pause/resume.
- **Privacy by construction** — central filter before the outbox; no source
  code, diffs, absolute paths, prompts, tool logs or secrets ever leave the
  device; independent switches for relative file paths, objectives and
  summaries; OS-native credential storage; per-project ACLs.
- **Team Activity dashboard** — Members / Projects / Activity Timeline views,
  SSE initial state + incremental updates + reconnect replay, light/dark theme,
  explicit provenance badges (`AUTO` / `REPORTED` / `GITHUB`), potential overlap
  hints (never labelled conflicts).
- **GitHub integration** — verified, deduplicated webhooks for push, PR, issue,
  PR review, check run and workflow run; optional low-frequency REST polling
  fallback; member ↔ GitHub login linking.

## Repository layout

```text
crates/
  mypulse-protocol/   Work Event Protocol v1, models, API types, schemas exporter
  mypulse-core/       config, privacy, git, discovery, storage, watcher,
                      session, adapters, auth, sync, ipc, service, daemon
  mypulse-daemon/     background daemon binary
  mypulse-cli/        `mypulse` CLI (+ end-to-end test)
  mypulse-server/     reference server + embedded dashboard (static/)
schemas/v1/           generated JSON Schemas + 17 fixtures
docs/                 ADRs, protocol, API, architecture, deployment, onboarding,
                      integrations, troubleshooting, tasks, performance, status
integrations/         Claude Code hooks, Codex notify, generic stdio adapter
scripts/              install/uninstall, dev-server, perf_measure, load_test
tests/cross_language/ Python validator for protocol fixtures
examples/config.toml  annotated client configuration
```

## Quick start (local, two “devices”)

```sh
cargo build --release

# 1. Start the reference server (terminal 1)
MYPULSE_ADMIN_TOKEN=dev-admin ./target/release/mypulse-server serve \
  --bind 127.0.0.1:8787 --db /tmp/mypulse-dev.db --admin-token dev-admin

# 2. Create two members and note their one-time enrollment tokens
./target/release/mypulse-server --db /tmp/mypulse-dev.db member add --name Alice --handle alice --github alice-gh
./target/release/mypulse-server --db /tmp/mypulse-dev.db member add --name Bob   --handle bob   --github bob-gh

# 3. On each “device” (separate --home and MYPULSE_CREDENTIAL_BACKEND=file for a demo)
export MYPULSE_CREDENTIAL_BACKEND=file
./target/release/mypulse --home /tmp/mp-alice init --server http://127.0.0.1:8787 \
  --roots ~/Projects --token <ALICE_TOKEN>
./target/release/mypulse --home /tmp/mp-alice start

./target/release/mypulse --home /tmp/mp-bob init --server http://127.0.0.1:8787 \
  --roots ~/Projects --token <BOB_TOKEN>
./target/release/mypulse --home /tmp/mp-bob start

# 4. Report work and open the dashboard
cd ~/Projects/some-repo
./target/release/mypulse --home /tmp/mp-alice session start --objective "Implement execution records"
# → http://127.0.0.1:8787/dashboard
```

For real machines use `mypulse init` without `--home` (platform data dir) and
`mypulse login`/`mypulse install`; see [docs/client-onboarding.md](docs/client-onboarding.md).
Server deployment and TLS/ACL/GitHub setup: [docs/deployment.md](docs/deployment.md).

## CLI overview

```text
mypulse init | login | logout | install | uninstall | start | stop | restart
        status | doctor | discover | repositories | worktrees | sessions
        share [<repo> --private|--team]
        ai [status|enable|disable|set-key|clear-key]
        summary [--session ID] | summaries [--repo NAME]
        config [show|path|get|set] | pause | resume
        sync status | sync flush
        session start|update|block|finish
        test started|completed
        hook <claude-code|codex|generic> [JSON]
```

All commands accept `--json`; `mypulse --home DIR` overrides the home directory
(or set `MYPULSE_HOME`). Configuration lives in `config.toml` (see
[`examples/config.toml`](examples/config.toml)); credentials live in the macOS
Keychain, Linux Secret Service, or a 0600 fallback file.

## Protocol & API

- Protocol: [docs/protocol.md](docs/protocol.md), JSON Schemas and fixtures in
  [`schemas/v1/`](schemas/v1), cross-language validator in
  `tests/cross_language/validate_samples.py`.
- HTTP API & SSE: [docs/api.md](docs/api.md), frozen types in
  `crates/mypulse-protocol/src/api.rs`.
- Design decisions: [docs/adr/](docs/adr).

## Testing

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -q -p mypulse-protocol --bin export-schemas -- schemas/v1 --check
python3 tests/cross_language/validate_samples.py
```

The suite includes real-Git integration tests (discovery, worktrees, watcher,
reconciliation, privacy, sessions, adapters), server API tests (auth,
idempotency, late events, snapshots, ACL, SSE replay, GitHub webhooks,
overlaps) and a full end-to-end test with a real server, two daemons, real
repositories and CLI commands (`crates/mypulse-cli/tests/e2e.rs`).

## Documentation

- [Architecture](docs/architecture.md)
- [Protocol v1](docs/protocol.md) · [API reference](docs/api.md)
- [Server deployment](docs/deployment.md) · [Client onboarding](docs/client-onboarding.md)
- [Integrations (Claude Code, Codex, generic)](docs/integrations.md)
- [Troubleshooting](docs/troubleshooting.md)
- [Task breakdown](docs/tasks.md) · [Performance report](docs/performance-report.md) · [Implementation status & known issues](docs/status.md)
- [ADRs](docs/adr/)

## Status

v0.1.0 implementation status, verification boundaries and known limitations are
tracked in [docs/status.md](docs/status.md). Measured performance numbers and
their methodology are in [docs/performance-report.md](docs/performance-report.md);
targets are not presented as achieved results.
