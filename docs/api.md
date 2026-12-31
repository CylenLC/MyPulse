# Server API reference (`/api/v1/mypulse/*`) / 服务端 API 参考（`/api/v1/mypulse/*`）

Implemented by the reference server (`mypulse-server`, Axum + SQLite) and
frozen as the v1 contract for integration into the lab dashboard. All bodies
are JSON unless noted. Errors use `{"error": "<code>", "message": "..."}` with
codes `unauthorized` (401), `forbidden` (403), `not_found` (404),
`bad_request` (400), `conflict` (409), `internal_error` (500).

由参考服务端（`mypulse-server`，Axum + SQLite）实现，并作为接入实验室看板的 v1 契约冻结。除特别说明外，所有请求体与响应体均为 JSON。错误响应格式为 `{"error": "<code>", "message": "..."}`，错误码包括 `unauthorized`（401）、`forbidden`（403）、`not_found`（404）、`bad_request`（400）、`conflict`（409）、`internal_error`（500）。

## Authentication / 认证

| Caller | Credential | Used for |
|---|---|---|
| Device (client daemon) | `Authorization: Bearer mpd_…` device access token (returned once at registration) | `events/batch`, `snapshots`, `DELETE devices/{id}` for own device, read endpoints (ACL-filtered) |
| Dashboard/read client | `MYPULSE_DASHBOARD_TOKEN` as `Bearer` or `?token=` (EventSource cannot set headers) | all GET read endpoints and `/stream`; sees all projects |
| Operator | `MYPULSE_ADMIN_TOKEN` as `Bearer` | admin endpoints and any read/revoke |
| GitHub | `X-Hub-Signature-256: sha256=<hmac>` with `MYPULSE_GITHUB_WEBHOOK_SECRET` | webhook endpoint |

| 调用方 | 凭据 | 用途 |
|---|---|---|
| 设备（客户端守护进程） | `Authorization: Bearer mpd_…` 设备访问令牌（注册时仅返回一次） | `events/batch`、`snapshots`、针对自身设备的 `DELETE devices/{id}`、读接口（按 ACL 过滤） |
| 看板/只读客户端 | `MYPULSE_DASHBOARD_TOKEN`，通过 `Bearer` 或 `?token=` 传递（EventSource 无法设置请求头） | 全部 GET 读接口与 `/stream`；可见所有项目 |
| 运维/管理员 | `MYPULSE_ADMIN_TOKEN`，通过 `Bearer` 传递 | 管理接口以及任意读取/吊销操作 |
| GitHub | `X-Hub-Signature-256: sha256=<hmac>` 配合 `MYPULSE_GITHUB_WEBHOOK_SECRET` | webhook 接口 |

When `MYPULSE_DASHBOARD_TOKEN` is not set the reference server allows
unauthenticated reads (loopback/trusted-network development mode). Device
tokens are stored only as SHA-256 hashes and can be revoked immediately.

未设置 `MYPULSE_DASHBOARD_TOKEN` 时，参考服务端允许未认证读取（回环地址/可信网络下的开发模式）。设备令牌仅以 SHA-256 哈希形式存储，可立即吊销。

## Endpoints / 接口

### `GET /healthz`
Returns `{status, service, version, server_time, database, github_webhook_configured, dashboard_auth_required}`.
Used by `mypulse doctor` for reachability and clock-skew checks.

返回 `{status, service, version, server_time, database, github_webhook_configured, dashboard_auth_required}`。供 `mypulse doctor` 做可达性与时钟偏差检查。

### `POST /api/v1/mypulse/devices/register`
Header: `Authorization: Bearer <one-time enrollment token>` (issued by
`mypulse-server member add` / `token create` or the admin API; single use).

请求头：`Authorization: Bearer <一次性注册令牌>`（由 `mypulse-server member add` / `token create` 或管理 API 签发，仅可使用一次）。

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

响应 `200`：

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

规则：令牌无效或已使用 → 401。重新注册属于同一成员的已有 `device_id` 会轮换令牌并解除吊销；使用其他成员的 `device_id` → 409。令牌以原子方式消耗。

### `POST /api/v1/mypulse/events/batch`
Device auth. Body: `{"events": [ActivityEvent, …]}` (≤ 100).

设备认证。请求体：`{"events": [ActivityEvent, …]}`（≤ 100 条）。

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

格式正确的批次始终返回 `200`；单条事件被拒的原因包括 `invalid event: …`、`sequence_conflict`、`device_mismatch`、`ingest error: …`。重复投递相同 `event_id` 会返回 `duplicate` 且不产生任何影响。

### `POST /api/v1/mypulse/snapshots`
Device auth. Body: `{"schema_version": 1, "snapshot": DeviceStateSnapshotPayload}`
(see `schemas/v1/models.schema.json`). Response `{"accepted": true, "server_time": …}`.
The snapshot is projected authoritatively for that device (see `docs/protocol.md`).

设备认证。请求体：`{"schema_version": 1, "snapshot": DeviceStateSnapshotPayload}`（见 `schemas/v1/models.schema.json`）。响应 `{"accepted": true, "server_time": …}`。该快照会按发送设备的权威视图进行投影（见 `docs/protocol.md`）。

### Read endpoints / 读接口

| Endpoint | Response | Query parameters |
|---|---|---|
| `GET /api/v1/mypulse/members` | `MembersResponse` — members with devices, online flag, worktrees, sessions, recent activity, `last_updated_at` | – |
| `GET /api/v1/mypulse/devices` | `DevicesResponse` — each device has `online` plus `presence` (`working` / `idle` / `stopped` / `unknown` / `offline`) (admin: all; device token: own member) | – |
| `GET /api/v1/mypulse/repositories` | `RepositoriesResponse` — current active projects only (historical/orphan repository rows are retained for history/ACL resolution but excluded), active members/workspaces/open sessions, GitHub issues, PRs, CI | – |
| `GET /api/v1/mypulse/worktrees` | `WorktreesResponse` — active `WorkspaceState` incl. open sessions | – |
| `GET /api/v1/mypulse/sessions` | `SessionsResponse` — `WorkSession` incl. `test_status` | – |
| `GET /api/v1/mypulse/activity` | `ActivityResponse` — timeline items + stream cursor | `after=<cursor>`, `limit` (1–500, default 100) |
| `GET /api/v1/mypulse/overlaps` | `OverlapsResponse` — potential overlaps | – |
| `GET /api/v1/mypulse/state` | `DashboardState` — everything the dashboard needs + `cursor` | – |
| `GET /api/v1/mypulse/stream` | `text/event-stream` | `since=<cursor>` or `Last-Event-ID`, `token=` (if dashboard token configured) |

| 接口 | 响应 | 查询参数 |
|---|---|---|
| `GET /api/v1/mypulse/members` | `MembersResponse`——成员及其设备、在线标记、工作树、会话、近期活动、`last_updated_at` | – |
| `GET /api/v1/mypulse/devices` | `DevicesResponse`——每个设备包含 `online` 与 `presence`（`working` / `idle` / `stopped` / `unknown` / `offline`）（管理员：全部；设备令牌：仅所属成员） | – |
| `GET /api/v1/mypulse/repositories` | `RepositoriesResponse`——仅当前活跃项目（历史/孤立仓库行为历史活动与 ACL 保留但不在此列出）、活跃成员/工作区/开放会话、GitHub issues、PR、CI | – |
| `GET /api/v1/mypulse/worktrees` | `WorktreesResponse`——活跃的 `WorkspaceState`（含开放会话） | – |
| `GET /api/v1/mypulse/sessions` | `SessionsResponse`——`WorkSession`（含 `test_status`） | – |
| `GET /api/v1/mypulse/activity` | `ActivityResponse`——时间线条目 + 流游标 | `after=<cursor>`、`limit`（1–500，默认 100） |
| `GET /api/v1/mypulse/overlaps` | `OverlapsResponse`——潜在重叠 | – |
| `GET /api/v1/mypulse/state` | `DashboardState`——看板所需的全部数据 + `cursor` | – |
| `GET /api/v1/mypulse/stream` | `text/event-stream` | `since=<cursor>` 或 `Last-Event-ID`、`token=`（配置了看板令牌时） |

Project ACLs: a device-token read only sees repositories that are unrestricted
or granted to the member (`project_acl.restricted = 1` + `project_access`).
Team-level entities (members, devices) are visible to the team; sessions with
no repository are team-visible. Admin/dashboard viewers see everything.

项目 ACL：使用设备令牌读取时，只能看到未受限或已授予该成员的仓库（`project_acl.restricted = 1` + `project_access`）。团队级实体（成员、设备）对团队可见；不关联仓库的会话同样对团队可见。管理员/看板查看者可见全部内容。

### `DELETE /api/v1/mypulse/devices/{device_id}`
Allowed for the admin token, dashboard token, the device itself (used by
`mypulse logout`), or a sibling device of the same member; other members → 403.
Sets `revoked_at`; subsequent ingestion with that token returns 401.
Response `{"revoked": true, "device_id": "…"}`.

允许管理员令牌、看板令牌、设备自身（供 `mypulse logout` 使用）或同一成员的其他设备调用；其他成员 → 403。设置 `revoked_at` 后，使用该令牌继续上报会返回 401。响应为 `{"revoked": true, "device_id": "…"}`。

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

请求头：`X-GitHub-Event`、`X-GitHub-Delivery`、`X-Hub-Signature-256`。需要配置 `MYPULSE_GITHUB_WEBHOOK_SECRET`（未配置时返回 503/404）。签名缺失或无效 → 401。投递按 delivery id 去重（重复投递返回 `{"duplicate": true}`）。处理的事件：`push`、`pull_request`、`issues`、`pull_request_review`、`check_run`、`workflow_run`、`ping`；其他事件返回 `{"handled": false}`。仓库通过将 `repository.full_name` 规范化为 `github.com/<owner>/<name>` 进行关联——这与客户端根据 git 远端派生的 `repository_id` 完全一致。push/PR/issue/review 活动会归属到 `github_login` 匹配的成员。

### Admin endpoints (`Authorization: Bearer <MYPULSE_ADMIN_TOKEN>`) / 管理接口（`Authorization: Bearer <MYPULSE_ADMIN_TOKEN>`）

| Endpoint | Body | Response |
|---|---|---|
| `POST /api/v1/mypulse/admin/members` | `{"name","handle","github_login"?}` | `201 {"member", "member_id", "enrollment_token"}` |
| `POST /api/v1/mypulse/admin/members/{handle-or-id}/tokens` | `{"label"?}` | `{"member_id","enrollment_token"}` |
| `POST /api/v1/mypulse/admin/projects/{repository_id}/access` | `{"action":"restrict"}` / `{"action":"open"}` / `{"action":"grant","member":"handle"}` / `{"action":"revoke","member":"handle"}` | `{"repository_id","restricted","members":[member_id]}` |

| 接口 | 请求体 | 响应 |
|---|---|---|
| `POST /api/v1/mypulse/admin/members` | `{"name","handle","github_login"?}` | `201 {"member", "member_id", "enrollment_token"}` |
| `POST /api/v1/mypulse/admin/members/{handle-or-id}/tokens` | `{"label"?}` | `{"member_id","enrollment_token"}` |
| `POST /api/v1/mypulse/admin/projects/{repository_id}/access` | `{"action":"restrict"}` / `{"action":"open"}` / `{"action":"grant","member":"handle"}` / `{"action":"revoke","member":"handle"}` | `{"repository_id","restricted","members":[member_id]}` |

Enrollment tokens are shown once and register exactly one device. The same
operations are available offline with `mypulse-server member|token|project`
CLI commands against the server database.

注册令牌只展示一次，且只能注册一台设备。同样的操作也可以离线通过针对服务端数据库的 `mypulse-server member|token|project` CLI 命令完成。

## SSE protocol / SSE 协议

Each frame is `event: <name>`, `id: <cursor>` and `data: <json>`.

每一帧由 `event: <name>`、`id: <cursor>` 和 `data: <json>` 组成。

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

1. 未带 `since` 连接时：第一帧为 `event: state`，携带完整的 `DashboardState`，且 `cursor` 等于最新的 `stream_log` 游标。
2. 此后每条被接受的事件、快照、设备注册/吊销以及 GitHub 变更都会产生 `event: update`，载荷为 `StreamUpdate`（`cursor, kind, event_type, repository_id?, workspace_id?, session_id?, member_id?, activity?`）。只有值得进入时间线的事件才携带 `activity`。
3. 断线补偿：发送 `Last-Event-ID`（EventSource 会自动发送）或 `?since=<cursor>`。若该游标仍在 `stream_log` 覆盖范围内，则把错过的更新以 `update` 帧回放（不发送 state 帧）；若游标过旧 / 日志为空 / `since=0`，服务端改为发送一帧全新的 `state`。
4. 访问过滤同时作用于 `state` 以及每一条回放或实时的 update。
5. 每 15 秒发送一次 `: keepalive` 注释。广播积压导致滞后时，服务端会发送一帧新的 `state`（客户端重新同步）。

## Dashboard / 看板

`GET /dashboard` (HTML), `/dashboard/app.js`, `/dashboard/app.css`. The page
subscribes to `/stream`, requests `/state`, and uses relative `changed`/`ago`
labels. Inline reports: `GET /api/v1/mypulse/overlaps` items are labelled
`classification: "potential_overlap"` with reasons `changed_files`,
`related_issue`, `same_branch`, `related_branch` — never a confirmed conflict.

提供 `GET /dashboard`（HTML）、`/dashboard/app.js`、`/dashboard/app.css`。页面订阅 `/stream`、请求 `/state`，并使用相对的“变更于/多久之前”标签。内联报告：`GET /api/v1/mypulse/overlaps` 的条目带 `classification: "potential_overlap"`，原因包括 `changed_files`、`related_issue`、`same_branch`、`related_branch`——绝不称为已确认的冲突。

## Server CLI / 服务端 CLI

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

环境变量：`MYPULSE_BIND`（默认 `127.0.0.1:8787`）、`MYPULSE_SERVER_DB`（默认平台数据目录下的 `mypulse-server/mypulse.db`）、`MYPULSE_ADMIN_TOKEN`、`MYPULSE_DASHBOARD_TOKEN`、`MYPULSE_GITHUB_WEBHOOK_SECRET`、`MYPULSE_GITHUB_TOKEN`、`MYPULSE_GITHUB_REPOS`（逗号分隔的 `owner/name`）、`MYPULSE_GITHUB_POLL_SECONDS`（默认 900）、`MYPULSE_OFFLINE_TIMEOUT_SECONDS`（默认 180）、`MYPULSE_PUBLIC_URL`。

## Local daemon IPC (Unix socket) / 本地守护进程 IPC（Unix socket）

Newline-delimited JSON over `<mypulse home>/daemon.sock` (0600, home 0700,
peer uid must match). Request: `{"id": 1, "method": "status", "params": {}}`;
response: `{"id": 1, "ok": true, "result": {…}}` or
`{"id": 1, "ok": false, "error": "…"}`. Methods: `ping`, `status`, `pause`,
`resume`, `discover`, `repositories`, `worktrees`, `sessions`, `sync.status`,
`sync.flush`, `doctor`, `shutdown`, `credentials.reload`, `session.start`,
`session.update`, `session.block`, `session.finish`, `session.heartbeat`,
`test.started`, `test.completed`, `hook.run`.

通过 `<mypulse home>/daemon.sock` 传输的换行分隔 JSON（socket 权限 0600，主目录 0700，对端 uid 必须匹配）。请求：`{"id": 1, "method": "status", "params": {}}`；响应：`{"id": 1, "ok": true, "result": {…}}` 或 `{"id": 1, "ok": false, "error": "…"}`。方法包括：`ping`、`status`、`pause`、`resume`、`discover`、`repositories`、`worktrees`、`sessions`、`sync.status`、`sync.flush`、`doctor`、`shutdown`、`credentials.reload`、`session.start`、`session.update`、`session.block`、`session.finish`、`session.heartbeat`、`test.started`、`test.completed`、`hook.run`。
