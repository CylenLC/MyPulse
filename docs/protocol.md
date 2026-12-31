# MyPulse Work Event Protocol v1 / MyPulse 工作事件协议 v1

Machine-readable contract: [`schemas/v1/activity-event.schema.json`](../schemas/v1/activity-event.schema.json)
(combined, `oneOf` per event type), [`schemas/v1/events/*.schema.json`](../schemas/v1/events),
[`schemas/v1/models.schema.json`](../schemas/v1/models.schema.json) (read models)
and one deterministic fixture per event type in [`schemas/v1/examples/`](../schemas/v1/examples).
The schema files are generated from `crates/mypulse-protocol` by
`cargo run -p mypulse-protocol --bin export-schemas -- schemas/v1` and checked
for drift in CI. Cross-language fixtures are validated by
`tests/cross_language/validate_samples.py` (Python standard library only).

机器可读契约：[`schemas/v1/activity-event.schema.json`](../schemas/v1/activity-event.schema.json)（合并版，每种事件类型一个 `oneOf` 分支）、[`schemas/v1/events/*.schema.json`](../schemas/v1/events)、[`schemas/v1/models.schema.json`](../schemas/v1/models.schema.json)（读模型），以及 [`schemas/v1/examples/`](../schemas/v1/examples) 中每种事件类型各一份的确定性样例。Schema 文件由 `crates/mypulse-protocol` 通过 `cargo run -p mypulse-protocol --bin export-schemas -- schemas/v1` 生成，并在 CI 中校验是否发生漂移。跨语言样例由 `tests/cross_language/validate_samples.py` 校验（仅依赖 Python 标准库）。

## Envelope / 事件信封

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
| `event_type` | One of the 20 event types below. Must agree with `payload`. |
| `device_id` | Stable UUID generated and persisted locally **before** registration. Must equal the authenticated device. |
| `repository_id` | Logical repository id shared by all clones of the same remote: `repo_<first 16 hex of SHA-256("mypulse-repository-v1:" + canonical_remote)>`, or `local_<uuid>` for repos without a remote. Never derived from directory or branch names. |
| `local_repository_id` | Opaque per-clone id on the device (`lr_<uuid>`). Stable across remote URL changes and worktrees; used with `device_id` to order identity migrations. |
| `workspace_id` | Worktree id (`ws_<uuid>`), stable for the worktree path. |
| `session_id` | Work session id (`sess_<uuid>`), required for `session.*`. |
| `sequence` | Device-level strictly monotonic positive integer (allocated in the outbox transaction; gaps after crashes/coalescing are allowed and expected). |
| `occurred_at` | Client clock time of the occurrence (RFC 3339 UTC). Server receipt time is stored separately and never replaces it. |
| `source` | Provenance enum: `git-watcher`, `repository-discovery`, `worktree-discovery`, `session-cli`, `claude-code`, `codex`, `daemon`, `test-reporter`, `generic-ipc`, `manual`, `github`. |
| `payload` | Event-type-specific object (see below). |

| 字段 | 含义 |
|---|---|
| `schema_version` | 本文档对应 `1`。其他取值会被拒绝。 |
| `event_id` | 全局唯一 UUID（推荐 UUID v7），是服务端的幂等键。 |
| `event_type` | 下文 20 种事件类型之一，必须与 `payload` 匹配。 |
| `device_id` | 在注册**之前**于本地生成并持久化的稳定 UUID，必须与认证设备一致。 |
| `repository_id` | 同一远端所有克隆共享的逻辑仓库 ID：`repo_<SHA-256("mypulse-repository-v1:" + canonical_remote) 的前 16 位十六进制>`；无远端的仓库为 `local_<uuid>`。绝不由目录名或分支名派生。 |
| `local_repository_id` | 设备内每个克隆的不透明 ID（`lr_<uuid>`）；在 remote URL 变更和 worktree 间保持稳定，并与 `device_id` 一起用于身份迁移排序。 |
| `workspace_id` | 工作树 ID（`ws_<uuid>`），对工作树路径保持稳定。 |
| `session_id` | 工作会话 ID（`sess_<uuid>`），`session.*` 事件必填。 |
| `sequence` | 设备级严格单调递增的正整数（在发件箱事务中分配；崩溃或合并后允许且预期出现空洞）。 |
| `occurred_at` | 事件发生时的客户端时钟时间（RFC 3339 UTC）。服务端接收时间单独存储，绝不替换它。 |
| `source` | 来源枚举：`git-watcher`、`repository-discovery`、`worktree-discovery`、`session-cli`、`claude-code`、`codex`、`daemon`、`test-reporter`、`generic-ipc`、`manual`、`github`。 |
| `payload` | 因事件类型而异的对象（见下文）。 |

Context fields may be `null` when not applicable. Events should stay well under
the 64 KiB payload limit (server body limit 8 MiB per request, max 100 events
per batch).

上下文类字段在不适用时可为 `null`。事件负载应远小于 64 KiB 上限（服务端请求体上限 8 MiB，单批最多 100 条事件）。

## Event types / 事件类型

| `event_type` | Payload fields | Notes |
|---|---|---|
| `device.heartbeat` | `agent_version`, `paused`, `pending_events`, `online_since`, `generation?`, `heartbeat_interval_seconds?` | Coalescable; default every 60 s. `generation` is a monotonic daemon-run number. Not shown on the timeline. |
| `device.offline` | `generation`, `pending_events?` | Lifecycle event emitted on graceful stop / SIGTERM / SIGINT. Not coalesced; not on the timeline. |
| `device.state_snapshot` | `device{name,os,arch,agent_version}`, `paused`, `repositories[]`, `workspaces[]`, `sessions[]`, `generated_at`, `generation?` | Full device view; normally sent to `POST /snapshots`. |
| `repository.discovered` | `local_repository_id`, `name`, `canonical_remote?`, `host?`, `owner?`, `has_remote`, `worktree_count` | `repository_id` in envelope required. Remote is normalized; credentials stripped. |
| `repository.migrated` | `local_repository_id`, `previous_repository_id`, `name`, `canonical_remote?`, `host?`, `owner?`, `has_remote`, `worktree_count` | Lifecycle event when a clone's logical identity changes (remote added/changed/renamed/re-added). Envelope `repository_id` is the new id; server re-points workspaces atomically and archives the old project row as historical. |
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

| `event_type` | 负载字段 | 说明 |
|---|---|---|
| `device.heartbeat` | `agent_version`、`paused`、`pending_events`、`online_since`、`generation?`、`heartbeat_interval_seconds?` | 可合并；默认每 60 秒一次。`generation` 为单调递增的守护进程运行代号。不出现在时间线上。 |
| `device.offline` | `generation`、`pending_events?` | 正常退出 / SIGTERM / SIGINT 时发出的生命周期事件，不参与合并，不出现在时间线上。 |
| `device.state_snapshot` | `device{name,os,arch,agent_version}`、`paused`、`repositories[]`、`workspaces[]`、`sessions[]`、`generated_at`、`generation?` | 设备完整视图；通常发送到 `POST /snapshots`。 |
| `repository.discovered` | `local_repository_id`、`name`、`canonical_remote?`、`host?`、`owner?`、`has_remote`、`worktree_count` | 信封中必须包含 `repository_id`。远端地址会被规范化并去除凭据。 |
| `repository.migrated` | `local_repository_id`、`previous_repository_id`、`name`、`canonical_remote?`、`host?`、`owner?`、`has_remote`、`worktree_count` | 同一克隆的逻辑身份变化（首次添加/修改/重命名/重新添加 remote）时发出的生命周期事件；信封 `repository_id` 为新 ID，服务端原子迁移工作区并将旧项目标记为历史仓库。 |
| `repository.removed` | `local_repository_id`、`reason`（`deleted`、`moved`、`excluded`、`missing_from_scan`） | |
| `worktree.discovered` | `local_repository_id`、`branch?`、`head_commit?`、`detached`、`is_main`、`outside_authorized_roots` | 必须包含 `workspace_id`。时间线文案为“创建了工作树 …”。 |
| `worktree.removed` | `local_repository_id`、`reason` | |
| `worktree.state_changed` | `branch?`、`head_commit?`、`detached`、`ahead?`、`behind?`、`modified_files`、`staged_files`、`untracked_files`、`added_lines`、`deleted_lines`、`has_uncommitted_changes`、`changed_files[]`、`last_activity_at?` | 对账（60 秒）事件。`ahead/behind` 是相对本地远端跟踪分支的计数，可能已过时。 |
| `git.branch_changed` | `previous_branch?`、`branch?`、`detached`、`head_commit?` | 时间线文案：“切换到分支 …” / “分离 HEAD …”。 |
| `git.head_changed` | `previous_head?`、`head_commit?`、`branch?`、`detached` | 不出现在时间线上（与提交事件配对）。 |
| `git.workspace_changed` | `branch?`、`detached`、`modified_files`、`staged_files`、`untracked_files`、`added_lines`、`deleted_lines`、`has_uncommitted_changes`、`changed_files[]`、`last_activity_at?` | 可合并；仅在未提交改动的指标变化时发出。永不进入时间线。 |
| `git.commit_created` | `commit_hash`、`parent_hash?`、`branch?`、`files_changed`、`insertions`、`deletions` | 仅针对本地创建的提交（reflog 主题以 `commit` 开头），不包含拉取/检出。 |
| `session.started` | 会话负载（见下文） | 必须包含 `session_id`。 |
| `session.updated` | 会话负载 | 也用于过期失效（`status: "stale"`）。 |
| `session.blocked` | 带 `blockers[]` 的会话负载 | |
| `session.completed` | 带 `ended_at` 及可选 `latest_summary` 的会话负载 | |
| `test.started` | `framework?`、`target?` | |
| `test.completed` | `framework?`、`target?`、`outcome`（`passed`/`failed`/`unknown`）、`passed?`、`failed?`、`skipped?`、`duration_ms?`、`summary?` | 时间线文案：“测试通过：12 通过，0 失败”。 |

### Session payload / 会话负载

`source`, `objective?`, `current_step?`, `status?` (`active`, `blocked`,
`completed`, `stale`), `latest_summary?`, `blockers?[]`, `related_issue?`,
`related_pr?`, `updated_at?`, `ended_at?`. Omitted optional fields mean "leave
unchanged" on the server. Text fields are already privacy-scrubbed by the
client; absent semantics are never invented (`objective` omitted = "not
reported").

包含 `source`、`objective?`、`current_step?`、`status?`（`active`、`blocked`、`completed`、`stale`）、`latest_summary?`、`blockers?[]`、`related_issue?`、`related_pr?`、`updated_at?`、`ended_at?`。省略的可选字段在服务端表示“保持不变”。文本字段在客户端已做隐私清洗；缺失的语义绝不臆造（省略 `objective` 即表示“未上报”）。

## Delivery semantics / 投递语义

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
- **Identity migration**: `repository.migrated` is ordered per
  `(device_id, local_repository_id)` using `(occurred_at, sequence)`. Workspace
  and session events from this clone resolve their `repository_id` through that
  mapping (so delayed old-id events cannot revert a migration). Historical
  `events`/`activity` rows keep their original `repository_id`; the old
  repository row is retained with `lifecycle='historical'` (never deleted while
  referenced) and excluded from the current project list.
- **Presence ordering**: heartbeats, snapshots and `device.offline` carry a
  daemon `generation` that increases on every daemon start. A higher generation
  always supersedes older ones; within the same generation
  `(occurred_at, sequence)` decides. Client outbox events are idempotent and
  migration/offline events are lifecycle events (never coalesced).
- **Transport**: JSON over HTTPS (HTTP is acceptable only for loopback/dev),
  `Authorization: Bearer <device access token>`.

- **至少一次投递**（客户端 → 服务端）。客户端将事件保存在 SQLite 发件箱中，直到服务端确认其为 `accepted` 或 `duplicate`。
- **幂等性**：同一设备重复发送相同的 `event_id` 返回 `duplicate` 且不做任何修改；其他设备发送相同 `event_id` 会被拒绝；使用不同 `event_id` 复用已存在的 `(device_id, sequence)` 会以 `sequence_conflict` 被拒绝。
- **顺序**：服务端接受乱序与迟到事件。历史记录始终入库；只有当 `(occurred_at_micros, sequence)` 大于或等于已存储的排序元组时，才更新工作区/会话的当前状态。快照使用 `(generated_at, i64::MAX)` 参与排序。
- **批量**：`POST /api/v1/mypulse/events/batch` 每批最多接收 100 条事件，返回逐条结果（`accepted` / `duplicate` / `rejected` 及 `reason`）、`ack_sequence`（该设备已持久化的最大序列号）和 `server_time`。某个格式错误的事件只会拒绝该条本身。
- **快照**对发送设备在 `generated_at` 时刻的状态具有权威性：快照中缺失的工作区会被停用，缺失的开放会话会变为 `stale`（除非已有更新的事件生效）。
- **时间**：保留 `occurred_at`，服务端额外记录 `received_at`。时钟偏差较大的设备只在其自身事件范围内依赖排序元组。
- **身份迁移**：`repository.migrated` 针对 `(device_id, local_repository_id)` 按 `(occurred_at, sequence)` 排序。该克隆的工作区/会话事件通过该映射解析 `repository_id`，因此延迟到达的旧 ID 事件不会回退迁移。历史 `events`/`activity` 行保留原 `repository_id`；旧仓库行以 `lifecycle='historical'` 保留（仍有引用时绝不删除）并从当前项目列表排除。
- **在线状态顺序**：心跳、快照和 `device.offline` 携带每次守护进程启动递增的 `generation`。更大 generation 总是覆盖旧 generation；同一 generation 内按 `(occurred_at, sequence)` 排序。客户端发件箱事件幂等，迁移/离线事件为生命周期事件（永不合并）。
- **传输**：通过 HTTPS 传输 JSON（HTTP 仅允许回环/开发环境），认证头为 `Authorization: Bearer <设备访问令牌>`。

## Validation rules enforced by the server / 服务端强制执行的校验规则

1. `schema_version == 1`, `event_id`/`device_id` non-nil, `sequence >= 1`.
2. `event.device_id` equals the authenticated device.
3. Event type-specific context (`repository_id` for `repository.discovered`
   and `repository.migrated`, `workspace_id` for `worktree.discovered`,
   `session_id` for `session.*`; `device.offline` requires `generation >= 1`).
4. Member identity comes exclusively from the credential; any member field in a
   payload is ignored.
5. Request body must be JSON ≤ 8 MiB, at most 100 events per batch.

1. `schema_version == 1`，`event_id`/`device_id` 非空，`sequence >= 1`。
2. `event.device_id` 必须等于已认证设备。
3. 特定事件类型要求的上下文（`repository.discovered` 与 `repository.migrated` 的 `repository_id`，`worktree.discovered` 的 `workspace_id`，`session.*` 的 `session_id`；`device.offline` 要求 `generation >= 1`）。
4. 成员身份完全来自凭据；负载中任何成员字段都会被忽略。
5. 请求体必须是 JSON 且不超过 8 MiB，单批最多 100 条事件。

## Models / 数据模型

Core entities and read models are defined in
`crates/mypulse-protocol/src/models.rs` and exported to
`schemas/v1/models.schema.json`: `Member`, `Device`, `Repository`,
`LocalRepository` (local only), `Worktree`/`WorkspaceState`, `WorkSession`,
`ActivityItem`, `OverlapItem`, `DashboardState`, `StreamUpdate`.

核心实体与读模型定义在 `crates/mypulse-protocol/src/models.rs`，并导出到 `schemas/v1/models.schema.json`，包括：`Member`、`Device`、`Repository`、`LocalRepository`（仅本地）、`Worktree`/`WorkspaceState`、`WorkSession`、`ActivityItem`、`OverlapItem`、`DashboardState`、`StreamUpdate`。

## AI coding activity metadata (additive v1 extension) / AI 编程活动元数据（v1 兼容新增）

Session payloads (`session.started/updated/completed/blocked`) and `WorkSession`
read models may carry an optional `coding` object. It is absent for
human/CLI-only sessions and is ignored by older parsers (additive, no new event
type on this branch; `schema_version` stays `1`):

```json
"coding": {
  "tool": "claude-code",
  "native_session_id": "cc-example-1",
  "activity_state": "active",
  "state_evidence": "observed",
  "state_reason": "hook_prompt_submitted",
  "confidence": "high",
  "activity_source": "claude-code.hooks",
  "tool_version": "2.1.358",
  "is_worktree": true,
  "recent_files_changed": 5,
  "activity_summary": "正在项目 MyPulse 的 feat/example 分支使用 Claude Code 开发（独立 worktree） · 最近修改了 5 个文件",
  "last_activity_at": "2026-12-30T12:00:00Z"
}
```

| Field | Values / meaning |
|---|---|
| `tool` | `claude-code` \| `codex` |
| `native_session_id?` | Tool-native session/thread id (opaque UUID) |
| `activity_state?` | `active` \| `idle` \| `completed` \| `unknown` — AI tool state, separate from `status` |
| `state_evidence?` | `observed` (directly reported by the tool) \| `inferred` (local metadata / process state / time window) |
| `state_reason?` | Short machine-readable reason (`hook_prompt_submitted`, `hook_turn_stopped`, `hook_session_end`, `process_exited`, `inactivity_timeout`, …) |
| `confidence?` | `high` \| `medium` \| `low` |
| `activity_source?` | `claude-code.hooks`, `claude-code.session-registry`, `codex.hooks`, `codex.notify`, `codex.rollout-metadata` |
| `tool_version?` | Only when reported by the tool itself |
| `is_worktree?` | `true` = linked worktree, `false` = main worktree |
| `recent_files_changed?` | Changed-file count from the existing Git watcher (counts only, no paths) |
| `activity_summary?` | Deterministic rule-based text; scrubbed and gated by `privacy.share_summaries` |
| `last_activity_at?` | Last observed coding-session activity |

Privacy: no prompts, conversation text, source code, diffs, command lines,
environment variables, credentials or absolute paths are represented here.
`completed` is never inferred; inferred ends use `activity_state=unknown` with
session `status=stale`. See [docs/coding-activity.md](coding-activity.md).

会话负载与 `WorkSession` 可携带可选 `coding` 对象（人类/CLI 会话省略）。这是 v1 内的兼容新增（本分支不新增事件类型，`schema_version` 仍为 1）；旧解析器忽略该字段。`activity_state` 与工作会话生命周期 `status` 相互独立；`observed` 表示工具直接上报，`inferred` 表示由本地元数据/进程状态/时间窗口推断；`completed` 绝不会被推断，推断结束使用 `activity_state=unknown` 且会话 `status=stale`。字段不包含提示词、对话、源码、diff、命令、环境变量、凭据或绝对路径。

## Versioning / 版本演进

v1 is frozen. Compatible additions (new optional payload fields, new source
values handled as strings by old clients) may land within v1; breaking changes
require `schema_version: 2`, a new schema directory and a new API version
prefix.

v1 已冻结。兼容性新增（新的可选负载字段、旧客户端按字符串处理的新来源值）可在 v1 内加入；破坏性变更需要 `schema_version: 2`、新的 Schema 目录以及新的 API 版本前缀。
