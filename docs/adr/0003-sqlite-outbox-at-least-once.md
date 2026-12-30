# ADR-0003: SQLite outbox with at-least-once delivery and late-event protection

- Status: Accepted
- Date: 2026-12-30

## Context

Devices go offline, the server may be down, acknowledgements can be lost and
the process can crash mid-send. The system must not lose persisted events and
must not let delayed events overwrite newer state.

## Decision

- All locally produced events are persisted in a SQLite `outbox` table in the
  same transaction that allocates the device-level sequence number
  (`meta.next_sequence`), so a crash can leave a sequence gap but never reuse a
  number.
- One sync loop drains the outbox in batches of ≤100 with a 3 s flush window.
  Successfully acknowledged (`accepted` or `duplicate`) events are marked
  `acked_at`; rejected events are dead-lettered with a reason so they cannot
  poison the queue; transport failures increment attempts and trigger
  exponential backoff with ±25% jitter (1 s → 60 s cap).
- **Coalescing** replaces an unsent (`attempts = 0`) pending row of the same
  type/workspace (or heartbeat) with the newer event. Lifecycle events
  (`session.*`, `repository.*`, `worktree.discovered/removed`,
  `git.branch_changed`, `git.head_changed`, `git.commit_created`, tests) are
  never coalesced.
- **Retention/capacity**: acknowledged rows and pending rows older than the
  offline retention (7 days default) are purged; when pending rows exceed
  `max_outbox_events`, unsent non-lifecycle rows are dropped oldest-first and
  lifecycle rows only as a last resort. Drop counters are surfaced by
  `mypulse sync status`.
- **Server-side ordering**: the server stores every accepted event historically
  and projects state per workspace/session using the tuple
  `(occurred_at_micros, sequence)`; an event older than the stored tuple is
  persisted but does not modify current state.
- **Snapshots** (`POST /snapshots`, sent after startup/credential change/resume
  from pause) carry a full device view with ordering key
  `(generated_at, i64::MAX)`; they are authoritative for that device at that
  instant, deactivating missing workspaces and expiring missing open sessions
  as stale. Events newer than the snapshot still apply.

## Consequences

- Delivery is at-least-once; the server is idempotent by `event_id`.
- Late events never regress the dashboard.
- A crashed client resumes from its outbox; `mypulse sync flush` waits for the
  queue to drain after reconnecting.
