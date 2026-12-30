# Server API reference (`/api/v1/mypulse/*`)

Implemented by the reference server (`mypulse-server`, Axum + SQLite) and
frozen as the v1 contract for integration into the lab dashboard. All bodies
are JSON unless noted. Errors use `{"error": "<code>", "message": "..."}` with
codes `unauthorized` (401), `forbidden` (403), `not_found` (404),
`bad_request` (400), `conflict` (409), `internal_error` (500).

## Authentication

| Caller | Credential | Used for |
|---|---|---|
| Device (client daemon) | `Authorization: Bearer mpd_…` device access token (returned once at registration) | `events/batch`, `snapshots`, `DELETE devices/{id}` for own device, read endpoints (ACL-filtered) |
| Dashboard/read client | `MYPULSE_DASHBOARD_TOKEN` as `Bearer` or `?token=` (EventSource cannot set headers) | all GET read endpoints and `/stream`; sees all projects |
| Operator | `MYPULSE_ADMIN_TOKEN` as `Bearer` | admin endpoints and any read/revoke |
| GitHub | `X-Hub-Signature-256: sha256=<hmac>` with `MYPULSE_GITHUB_WEBHOOK_SECRET` | webhook endpoint |

When `MYPULSE_DASHBOARD_TOKEN` is not set the reference server allows
unauthenticated reads (loopback/trusted-network development mode). Device
tokens are stored only as SHA-256 hashes and can be revoked immediately.

## Endpoints

### `GET /healthz`
Returns `{status, service, version, server_time, database, github_webhook_configured, dashboard_auth_required}`.
Used by `mypulse doctor` for reachability and clock-skew checks.

### `POST /api/v1/mypulse/devices/register`
Header: `Authorization: Bearer <one-time enrollment token>` (issued by
`mypulse-server member add` / `token create` or the admin API; single use).

```json
{
  "device_id": "01900000-0000-7000-8000-0000000000aa",
  "device_name": "alice-macbook",
  "os": "macos",
  "arch": "aarch64",
  "agent_version": "0.1.0"
}
```

Response `200`:

```json
{
  "device_id": "…",
  "access_token": "mpd_…",
  "member": {"id": "mem_…", "name": "Alice", "handle": "alice", "github_login": "alice-gh"},
  "server_time": "2026-12-30T12:00:00Z"
}
```

Rules: invalid/used token → 401. Re-registering an existing `device_id`
belonging to the same member rotates the token and clears revocation;
another member's `device_id` → 409. The token is consumed atomically.

### `POST /api/v1/mypulse/events/batch`
Device auth. Body: `{"events": [ActivityEvent, …]}` (≤ 100).

```json
{
  "results": [
    {"event_id": "…", "status": "accepted"},
    {"event_id": "…", "status": "duplicate"},
    {"event_id": "…", "status": "rejected", "reason": "sequence_conflict"}
  ],
  "ack_sequence": 1017,
  "server_time": "2026-12-30T12:00:02Z"
}
```

Always `200` for well-formed batches; per-event rejection reasons include
`invalid event: …`, `sequence_conflict`, `device_mismatch`, `ingest error: …`.
Duplicate delivery of the same `event_id` returns `duplicate` and has no effect.

### `POST /api/v1/mypulse/snapshots`
Device auth. Body: `{"schema_version": 1, "snapshot": DeviceStateSnapshotPayload}`
(see `schemas/v1/models.schema.json`). Response `{"accepted": true, "server_time": …}`.
The snapshot is projected authoritatively for that device (see `docs/protocol.md`).

### Read endpoints

| Endpoint | Response | Query parameters |
|---|---|---|
| `GET /api/v1/mypulse/members` | `MembersResponse` — members with devices, online flag, worktrees, sessions, recent activity, `last_updated_at` | – |
| `GET /api/v1/mypulse/devices` | `DevicesResponse` (admin: all; device token: own member) | – |
| `GET /api/v1/mypulse/repositories` | `RepositoriesResponse` — active members/workspaces/open sessions, GitHub issues, PRs, CI | – |
| `GET /api/v1/mypulse/worktrees` | `WorktreesResponse` — active `WorkspaceState` incl. open sessions | – |
| `GET /api/v1/mypulse/sessions` | `SessionsResponse` — `WorkSession` incl. `test_status` | – |
| `GET /api/v1/mypulse/activity` | `ActivityResponse` — timeline items + stream cursor | `after=<cursor>`, `limit` (1–500, default 100) |
| `GET /api/v1/mypulse/overlaps` | `OverlapsResponse` — potential overlaps | – |
| `GET /api/v1/mypulse/state` | `DashboardState` — everything the dashboard needs + `cursor` | – |
| `GET /api/v1/mypulse/stream` | `text/event-stream` | `since=<cursor>` or `Last-Event-ID`, `token=` (if dashboard token configured) |

Project ACLs: a device-token read only sees repositories that are unrestricted
or granted to the member (`project_acl.restricted = 1` + `project_access`).
Team-level entities (members, devices) are visible to the team; sessions with
no repository are team-visible. Admin/dashboard viewers see everything.

### `DELETE /api/v1/mypulse/devices/{device_id}`
Allowed for the admin token, dashboard token, the device itself (used by
`mypulse logout`), or a sibling device of the same member; other members → 403.
Sets `revoked_at`; subsequent ingestion with that token returns 401.
Response `{"revoked": true, "device_id": "…"}`.

### `POST /api/v1/mypulse/github/webhook`
Headers: `X-GitHub-Event`, `X-GitHub-Delivery`, `X-Hub-Signature-256`.
Requires `MYPULSE_GITHUB_WEBHOOK_SECRET` (503/404 when unset). Invalid or
missing signature → 401. Deliveries are deduplicated by delivery id
(`{"duplicate": true}` on redelivery). Handled events: `push`,
`pull_request`, `issues`, `pull_request_review`, `check_run`, `workflow_run`,
`ping`; others return `{"handled": false}`. A repository is linked by
normalizing `repository.full_name` to `github.com/<owner>/<name>` — the same
`repository_id` clients derive from git remotes. Push/PR/issue/review activity
is attributed to the member whose `github_login` matches.

### Admin endpoints (`Authorization: Bearer <MYPULSE_ADMIN_TOKEN>`)

| Endpoint | Body | Response |
|---|---|---|
| `POST /api/v1/mypulse/admin/members` | `{"name","handle","github_login"?}` | `201 {"member", "member_id", "enrollment_token"}` |
| `POST /api/v1/mypulse/admin/members/{handle-or-id}/tokens` | `{"label"?}` | `{"member_id","enrollment_token"}` |
| `POST /api/v1/mypulse/admin/projects/{repository_id}/access` | `{"action":"restrict"}` / `{"action":"open"}` / `{"action":"grant","member":"handle"}` / `{"action":"revoke","member":"handle"}` | `{"repository_id","restricted","members":[member_id]}` |

Enrollment tokens are shown once and register exactly one device. The same
operations are available offline with `mypulse-server member|token|project`
CLI commands against the server database.

## SSE protocol

Each frame is `event: <name>`, `id: <cursor>` and `data: <json>`.

1. On connect without `since`: the first frame is `event: state` with a full
   `DashboardState` and `cursor` equal to the latest `stream_log` cursor.
2. Then every accepted event, snapshot, device registration/revocation and
   GitHub change produces `event: update` with a `StreamUpdate`
   (`cursor, kind, event_type, repository_id?, workspace_id?, session_id?, member_id?, activity?`).
   Only timeline-worthy events carry `activity`.
3. Reconnect compensation: send `Last-Event-ID` (EventSource does this
   automatically) or `?since=<cursor>`. If the cursor is still covered by
   `stream_log`, missed updates are replayed as `update` frames (no state
   frame). If the cursor is too old / log empty / `since=0`, the server sends a
   fresh `state` frame instead.
4. Access filtering applies to both `state` and every replayed/live update.
5. `: keepalive` comments every 15 seconds. On broadcast lag the server sends
   a fresh `state` frame (client resync).

## Dashboard

`GET /dashboard` (HTML), `/dashboard/app.js`, `/dashboard/app.css`. The page
subscribes to `/stream`, requests `/state`, and uses relative `changed`/`ago`
labels. Inline reports: `GET /api/v1/mypulse/overlaps` items are labelled
`classification: "potential_overlap"` with reasons `changed_files`,
`related_issue`, `same_branch`, `related_branch` — never a confirmed conflict.

## Server CLI

```
mypulse-server serve [--bind ADDR] [--db PATH] [--admin-token T] [--dashboard-token T] [--github-webhook-secret S]
mypulse-server member add --name N --handle H [--github LOGIN]
mypulse-server member list
mypulse-server token create --member HANDLE [--label L]
mypulse-server device list
mypulse-server device revoke --device DEVICE_ID
mypulse-server project restrict|open|grant|revoke|list --repo REPO [--member HANDLE]
```

Environment variables: `MYPULSE_BIND` (default `127.0.0.1:8787`),
`MYPULSE_SERVER_DB` (default platform data dir `mypulse-server/mypulse.db`),
`MYPULSE_ADMIN_TOKEN`, `MYPULSE_DASHBOARD_TOKEN`,
`MYPULSE_GITHUB_WEBHOOK_SECRET`, `MYPULSE_GITHUB_TOKEN`, `MYPULSE_GITHUB_REPOS`
(comma-separated `owner/name`), `MYPULSE_GITHUB_POLL_SECONDS` (default 900),
`MYPULSE_OFFLINE_TIMEOUT_SECONDS` (default 180), `MYPULSE_PUBLIC_URL`.

## Local daemon IPC (Unix socket)

Newline-delimited JSON over `<mypulse home>/daemon.sock` (0600, home 0700,
peer uid must match). Request: `{"id": 1, "method": "status", "params": {}}`;
response: `{"id": 1, "ok": true, "result": {…}}` or
`{"id": 1, "ok": false, "error": "…"}`. Methods: `ping`, `status`, `pause`,
`resume`, `discover`, `repositories`, `worktrees`, `sessions`, `sync.status`,
`sync.flush`, `doctor`, `shutdown`, `credentials.reload`, `session.start`,
`session.update`, `session.block`, `session.finish`, `session.heartbeat`,
`test.started`, `test.completed`, `hook.run`.
