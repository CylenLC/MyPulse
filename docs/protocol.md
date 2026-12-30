# MyPulse Work Event Protocol v1

Machine-readable contract: [`schemas/v1/activity-event.schema.json`](../schemas/v1/activity-event.schema.json)
(combined, `oneOf` per event type), [`schemas/v1/events/*.schema.json`](../schemas/v1/events),
[`schemas/v1/models.schema.json`](../schemas/v1/models.schema.json) (read models)
and one deterministic fixture per event type in [`schemas/v1/examples/`](../schemas/v1/examples).
The schema files are generated from `crates/mypulse-protocol` by
`cargo run -p mypulse-protocol --bin export-schemas -- schemas/v1` and checked
for drift in CI. Cross-language fixtures are validated by
`tests/cross_language/validate_samples.py` (Python standard library only).

## Envelope

```json
{
  "schema_version": 1,
  "event_id": "01900000-0000-7000-8000-00000000000a",
  "event_type": "git.workspace_changed",
  "device_id": "01900000-0000-7000-8000-0000000000aa",
  "repository_id": "repo_7c9d4f2a1b8e6c30",
  "local_repository_id": "lr_4f1c2a9b",
  "workspace_id": "ws_9a3e7b21",
  "session_id": null,
  "sequence": 1010,
  "occurred_at": "2026-12-30T12:00:10Z",
  "source": "git-watcher",
  "payload": {
    "branch": "feat/example",
    "detached": false,
    "modified_files": 8,
    "staged_files": 2,
    "untracked_files": 1,
    "added_lines": 128,
    "deleted_lines": 36,
    "has_uncommitted_changes": true,
    "changed_files": ["src/lib.rs"],
    "last_activity_at": "2026-12-30T12:00:00Z"
  }
}
```

| Field | Meaning |
|---|---|
| `schema_version` | `1` for this document. Other values are rejected. |
| `event_id` | Globally unique UUID (UUID v7 recommended). The server's idempotency key. |
| `event_type` | One of the 17 event types below. Must agree with `payload`. |
| `device_id` | Stable UUID generated and persisted locally **before** registration. Must equal the authenticated device. |
| `repository_id` | Logical repository id shared by all clones of the same remote: `repo_<first 16 hex of SHA-256("mypulse-repository-v1:" + canonical_remote)>`, or `local_<uuid>` for repos without a remote. Never derived from directory or branch names. |
| `local_repository_id` | Opaque per-clone id on the device (`lr_<uuid>`). |
| `workspace_id` | Worktree id (`ws_<uuid>`), stable for the worktree path. |
| `session_id` | Work session id (`sess_<uuid>`), required for `session.*`. |
| `sequence` | Device-level strictly monotonic positive integer (allocated in the outbox transaction; gaps after crashes/coalescing are allowed and expected). |
| `occurred_at` | Client clock time of the occurrence (RFC 3339 UTC). Server receipt time is stored separately and never replaces it. |
| `source` | Provenance enum: `git-watcher`, `repository-discovery`, `worktree-discovery`, `session-cli`, `claude-code`, `codex`, `daemon`, `test-reporter`, `generic-ipc`, `manual`, `github`. |
| `payload` | Event-type-specific object (see below). |

Context fields may be `null` when not applicable. Events should stay well under
the 64 KiB payload limit (server body limit 8 MiB per request, max 100 events
per batch).

## Event types

| `event_type` | Payload fields | Notes |
|---|---|---|
| `device.heartbeat` | `agent_version`, `paused`, `pending_events`, `online_since` | Coalescable; default every 60 s. Not shown on the timeline. |
| `device.state_snapshot` | `device{name,os,arch,agent_version}`, `paused`, `repositories[]`, `workspaces[]`, `sessions[]`, `generated_at` | Full device view; normally sent to `POST /snapshots`. |
| `repository.discovered` | `local_repository_id`, `name`, `canonical_remote?`, `host?`, `owner?`, `has_remote`, `worktree_count` | `repository_id` in envelope required. Remote is normalized; credentials stripped. |
| `repository.removed` | `local_repository_id`, `reason` (`deleted`, `moved`, `excluded`, `missing_from_scan`) | |
| `worktree.discovered` | `local_repository_id`, `branch?`, `head_commit?`, `detached`, `is_main`, `outside_authorized_roots` | `workspace_id` required. Timeline: "Created worktree …". |
| `worktree.removed` | `local_repository_id`, `reason` | |
| `worktree.state_changed` | `branch?`, `head_commit?`, `detached`, `ahead?`, `behind?`, `modified_files`, `staged_files`, `untracked_files`, `added_lines`, `deleted_lines`, `has_uncommitted_changes`, `changed_files[]`, `last_activity_at?` | Reconciliation (60 s) event. `ahead/behind` are relative to the local remote-tracking branch and may be stale. |
| `git.branch_changed` | `previous_branch?`, `branch?`, `detached`, `head_commit?` | Timeline: "Switched to branch …" / "Detached HEAD …". |
| `git.head_changed` | `previous_head?`, `head_commit?`, `branch?`, `detached` | Not on the timeline (pairs with commit events). |
| `git.workspace_changed` | `branch?`, `detached`, `modified_files`, `staged_files`, `untracked_files`, `added_lines`, `deleted_lines`, `has_uncommitted_changes`, `changed_files[]`, `last_activity_at?` | Coalescable; emitted only when dirty metrics change. Never on the timeline. |
| `git.commit_created` | `commit_hash`, `parent_hash?`, `branch?`, `files_changed`, `insertions`, `deletions` | Only for locally created commits (reflog subject starts with `commit`), not pulls/checkouts. |
| `session.started` | session payload (below) | `session_id` required. |
| `session.updated` | session payload | Also used for stale expiry (`status: "stale"`). |
| `session.blocked` | session payload with `blockers[]` | |
| `session.completed` | session payload with `ended_at`, optional `latest_summary` | |
| `test.started` | `framework?`, `target?` | |
| `test.completed` | `framework?`, `target?`, `outcome` (`passed`/`failed`/`unknown`), `passed?`, `failed?`, `skipped?`, `duration_ms?`, `summary?` | Timeline: "Tests passed: 12 passed, 0 failed". |

### Session payload

`source`, `objective?`, `current_step?`, `status?` (`active`, `blocked`,
`completed`, `stale`), `latest_summary?`, `blockers?[]`, `related_issue?`,
`related_pr?`, `updated_at?`, `ended_at?`. Omitted optional fields mean "leave
unchanged" on the server. Text fields are already privacy-scrubbed by the
client; absent semantics are never invented (`objective` omitted = "not
reported").

## Delivery semantics

- **At-least-once** from client to server. The client keeps events in a SQLite
  outbox until the server acknowledges them as `accepted` or `duplicate`.
- **Idempotency**: duplicate `event_id` from the same device returns
  `duplicate` and changes nothing. The same `event_id` from another device is
  rejected. A different `event_id` reusing an existing `(device_id, sequence)`
  is rejected with `sequence_conflict`.
- **Ordering**: the server accepts out-of-order and late events. Historical
  rows are always stored; current state for a workspace/session is only updated
  when `(occurred_at_micros, sequence)` is greater than or equal to the stored
  ordering tuple. Snapshots use `(generated_at, i64::MAX)`.
- **Batch**: `POST /api/v1/mypulse/events/batch` accepts up to 100 events and
  returns a per-event result (`accepted` / `duplicate` / `rejected` with
  `reason`), `ack_sequence` (highest sequence persisted for the device) and
  `server_time`. A malformed event rejects only that item.
- **Snapshots** are authoritative for the sending device at `generated_at`:
  workspaces absent from the snapshot are deactivated and open sessions absent
  from it become `stale` (unless a newer event already applied).
- **Time**: `occurred_at` is preserved; the server adds `received_at`. Devices
  with large clock skew rely on the ordering tuple only within their own events.
- **Transport**: JSON over HTTPS (HTTP is acceptable only for loopback/dev),
  `Authorization: Bearer <device access token>`.

## Validation rules enforced by the server

1. `schema_version == 1`, `event_id`/`device_id` non-nil, `sequence >= 1`.
2. `event.device_id` equals the authenticated device.
3. Event type-specific context (`repository_id` for `repository.discovered`,
   `workspace_id` for `worktree.discovered`, `session_id` for `session.*`).
4. Member identity comes exclusively from the credential; any member field in a
   payload is ignored.
5. Request body must be JSON ≤ 8 MiB, at most 100 events per batch.

## Models

Core entities and read models are defined in
`crates/mypulse-protocol/src/models.rs` and exported to
`schemas/v1/models.schema.json`: `Member`, `Device`, `Repository`,
`LocalRepository` (local only), `Worktree`/`WorkspaceState`, `WorkSession`,
`ActivityItem`, `OverlapItem`, `DashboardState`, `StreamUpdate`.

## Versioning

v1 is frozen. Compatible additions (new optional payload fields, new source
values handled as strings by old clients) may land within v1; breaking changes
require `schema_version: 2`, a new schema directory and a new API version
prefix.
