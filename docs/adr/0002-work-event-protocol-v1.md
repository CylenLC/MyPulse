# ADR-0002: Versioned Work Event Protocol v1

- Status: Accepted
- Date: 2026-12-30

## Context

Clients, the server, the dashboard and future integrations need one stable wire
contract. Events must be idempotent, tolerate reordering and duplicate delivery,
distinguish occurrence time from server receipt time, and separate historical
events from current projected state.

## Decision

- `mypulse-protocol` is the single source of truth for the protocol. JSON
  Schemas and fixtures are generated from the Rust types by
  `mypulse-protocol --bin export-schemas` (drift-checked in CI).
- Every event is an envelope:
  `schema_version`, `event_id` (UUID v7), `device_id`, optional
  `repository_id`/`local_repository_id`/`workspace_id`/`session_id`,
  `sequence` (device-level monotonic), `occurred_at`, `source`, `event_type`,
  `payload`.
- `event_type` + `payload` are modelled as an internally tagged Rust enum
  (`EventBody`) flattened into the envelope, so mismatch between type and
  payload is unrepresentable in typed code. Each event type also has its own
  JSON Schema and a deterministic fixture under `schemas/v1/`.
- 17 event types cover device, repository, worktree, git, session and test
  lifecycle (`device.heartbeat` … `test.completed`).
- `schema_version` is an integer; v1 is frozen. Additive optional fields are
  allowed within v1; breaking changes require v2 schemas and a new endpoint or
  negotiated version.
- `source` values are a closed enum (`git-watcher`, `repository-discovery`,
  `worktree-discovery`, `session-cli`, `claude-code`, `codex`, `daemon`,
  `test-reporter`, `generic-ipc`, `manual`, `github`) so the dashboard can label
  provenance honestly.
- Device identity is a client-generated UUID persisted in the local registry
  **before** login and sent in the registration request. The server binds a
  device token to that id and rejects events whose `device_id` differs from the
  authenticated device. Member identity is derived only from the credential,
  never from the event body.

## Consequences

- Event producers cannot lie about which device produced an event; re-using a
  device id across members is rejected with 409.
- Sequence numbers are unique per device; redelivery is deduplicated by
  `event_id`, while a different event reusing a sequence is rejected
  (`sequence_conflict`).
- Regenerating schemas is a one-command operation checked in CI
  (`export-schemas --check`).
