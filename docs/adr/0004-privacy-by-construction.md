# ADR-0004: Privacy by construction

- Status: Accepted
- Date: 2026-12-30

## Context

MyPulse observes developer machines. It must never become an employee
monitoring tool, leak source code/secrets, or export absolute paths. Privacy
cannot be a later patch on event producers.

## Decision

- **Central filter**: every event body passes through
  `mypulse_core::privacy::filter_body` inside `WorkspaceRuntime::emit` before it
  enters the outbox. Producers cannot bypass it.
- **Never shared**: source code, diffs, absolute paths, environment variables,
  credentials, terminal commands, agent prompt text, tool calls/outputs, full
  agent conversations. Git remote URLs are normalized and credentials stripped
  (`mypulse_protocol::remote`); absolute paths exist only in the local registry.
- **Configurable switches**: `privacy.share_file_paths` (relative paths only,
  validated to reject absolute paths, `..` escapes and drive letters),
  `privacy.share_objectives`, `privacy.share_summaries`.
- **Scrubbing**: free-form objective/step/summary/blocker/test text is redacted
  for known token prefixes (`sk-`, `ghp_`, `AKIA`, `Bearer`, JWT `eyJ`, …),
  `key=value` secrets, URL credentials, email addresses and absolute paths,
  then truncated to `max_summary_chars`.
- **Pause**: `mypulse pause` stops both event collection and syncing; resuming
  sends a fresh snapshot so the server converges without replaying suppressed
  events.
- **Scan authorization**: roots must be explicitly configured (`mypulse init`
  proposes detected defaults and asks for confirmation); filesystem root, the
  home directory itself and its ancestors are refused. Worktrees outside
  authorized roots are recognized locally but shared only when
  `discovery.share_outside_roots = true`.
- **Transport & storage**: device tokens are stored hashed (SHA-256) server
  side; client credentials live in the OS credential store (macOS Keychain /
  Linux Secret Service) or a 0600 file fallback and are never written to config
  or logs. Local IPC socket is 0600 in a 0700 directory with peer-uid checks.
  HTTPS is expected outside loopback; the reference server also supports an
  optional dashboard read token and per-project ACLs.
- **Server ACLs**: restricting a repository limits it to granted members for
  device-authenticated reads and SSE updates; `project_acl` + `project_access`.
- **No surveillance signals**: no keyboard, mouse, screen or app tracking; no
  productivity scoring; online devices and dirty files are presented as distinct
  states, never as "working".

## Consequences

- Some semantic data is intentionally absent ("objective not reported") instead
  of being inferred or uploaded from prompts.
- Operators must configure `dashboard_token` and HTTPS for non-loopback
  deployments (documented in `docs/deployment.md`).
