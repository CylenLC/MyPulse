# Development line A: project identity migration, repository lifecycle & device presence

Development line A（`fix/identity-presence`）修复 ISSUE-1、ISSUE-2、ISSUE-4，并为
开发线 B/C/D 提供稳定接口。本文记录根因、设计选择、协议与数据库兼容性、接口变更
和回滚/恢复说明。

## 1. 根因

1. **ISSUE-1（P1）**：客户端发现引擎在 remote 变化后只更新本地
   `local_repositories.repository_id` 与 `workspaces.repository_id`，既不发送任何
   事件，也不重发 worktree 事件；服务端在收到新 `repository_id` 的工作区事件时由
   `ensure_repository` 创建 `name=repository_id, canonical_remote=NULL` 的占位行，
   旧 `repository_id` 行永不归档。路由/名字/ACL 因此分裂成“旧项目 + 无名占位项目”。
2. **ISSUE-2（P2）**：在线状态仅由 `last_seen_at + offline_timeout` 推断，daemon 正常
   退出不做主动通知，Dashboard 在默认 180 秒内仍显示在线；同时没有区分空闲、工作中、
   正常退出、断连暂时未知与心跳超时离线。
3. **ISSUE-4（P3）**：服务端 `build_repositories` 遍历全部 `repositories` 行，迁移或
   移除后的历史/占位项目以 0 工作区“幽灵项目”形式留在当前项目列表。

## 2. 身份模型（最小变更，不引入全局身份层）

| 概念 | 标识 | 稳定性 |
|---|---|---|
| 逻辑仓库 | `repository_id = repo_<sha256("mypulse-repository-v1:" + canonical_remote)[:16]>`；无远端/无历史为 `local_<uuid>` | 规范化 `origin` remote 决定；SSH/HTTPS/大小写等价地址不变；删除 origin 保留最后一次已知逻辑 ID |
| 本地仓库实例（clone） | `local_repository_id = lr_<uuid>`，按 `common_dir` 持久化 | 跨 remote 变化、worktree 增减、进程重启稳定 |
| worktree | `workspace_id = ws_<uuid>`，按规范路径持久化 | 跨 remote 迁移稳定；多个 clone/worktree 各自独立 |
| 远端身份 | 规范化 `origin` URL | `origin` 决定项目身份；其他 remote（如 `upstream`）不影响，fork 与 upstream 天然区分 |

多 remote 规则：只以 `origin` 作为逻辑身份；添加/修改非 `origin` remote 不改变身份。
同一逻辑仓库的多个 clone 共享 `repository_id`、拥有独立 `local_repository_id` 与
workspace；同一 clone 的多个 worktree 共享 `local_repository_id` 与 `repository_id`、
各自 workspace。迁移只影响发生变化的那个 clone 的所有 worktree，不误移其他 clone。

## 3. 身份迁移事件与顺序

新增 v1 兼容生命周期事件 **`repository.migrated`**（`schema_version=1`，新增事件类型，
不改变既有事件字段；`EventType::ALL` 从 18 增至 20，JSON Schema 与 fixture 同步生成）：

```json
{
  "event_type": "repository.migrated",
  "repository_id": "<new_repository_id>",
  "local_repository_id": "lr_...",
  "payload": {
    "local_repository_id": "lr_...",
    "previous_repository_id": "<old_repository_id>",
    "name": "repo-name",
    "canonical_remote": "github.com/owner/name",
    "host": "github.com", "owner": "owner",
    "has_remote": true, "worktree_count": 2
  }
}
```

- 触发：discovery 发现同一 `common_dir` 的既有本地仓库 `existing.repository_id != new_id`
  （首次添加 remote、修改 owner/name、GitHub 重命名/迁移、删除后重新添加不同 remote
  等）。同时重发该 clone 所有共享 worktree 的 `worktree.discovered`（同一 workspace_id，
  新 repository_id）。
- 等价地址切换（SSH ↔ HTTPS、大小写、凭据）规范化后 ID 相同：不产生迁移事件。
- 删除 origin：本地保留最后一次 `repository_id`（`has_remote=false`），不产生迁移；
  重新添加同一 remote 无变化，添加不同 remote 触发一次迁移。
- 隐私：本地 `repo_sharing` 可见性跨迁移复制（旧 `private` 不会因 remote 变化变成
  `team`；私有仓库迁移事件被抑制不上传）。

服务端幂等与乱序：

- `events.event_id` 去重使重复上传/断网重传幂等；迁移为生命周期事件，不参与发件箱合并。
- `repo_local` 增加 `updated_us/updated_sequence`，按 `(device_id, local_repository_id)`
  记录最后一次身份变更排序元组。迁移/发现/删除事件均按该顺序判定，旧于当前身份的
  迟到迁移或删除事件只入库历史、不改变投影。
- 工作区/会话事件通过 `(device_id, local_repository_id) -> repository_id` 映射解析身份，
  延迟到达的旧 ID 事件不会把工作区或会话回退到旧项目。
- 迁移事件在单个 SQLite 事务中：写入新仓库元数据（复制旧仓库的 visibility/owner）、
  更新 `repo_local`、重定位该 clone 的全部工作区与会话、归档旧项目行；读取方不会观察
  到短暂的“双活跃项目”。
- **ACL 冲突保护**：若源仓库为 `private`，目标仓库已存在且为更宽可见性（如 `team`）或
  属于其他 owner 且有活跃工作区，服务端拒绝该迁移重指向（事件入库但不改变投影），
  snapshot 隐式迁移同样跳过；仅当目标不存在、为同 owner 私有、或无活跃工作区的同
  owner/无主占位行时才允许，并强制复制源仓库的私有 ACL。非 owner 对他人私有仓库发起
  迁移会被拒绝 `repository_private`。

## 4. 仓库生命周期（ISSUE-4）

`repositories` 新增 `lifecycle`（`active` / `historical` / `orphan`）与 `merged_into`：

- **active**：有至少一个活跃工作区（或 GitHub-only 真实项目保留元数据默认 active）。
- **historical**：无活跃工作区，但仍被 events/activity/sessions/summaries/repo_local/
  workspaces/GitHub 数据引用。保留行与元数据，历史活动仍能解析原仓库名，旧 ACL
  仍生效；`merged_into` 记录迁移去向。
- **orphan**：无活跃工作区且无任何有效引用。只分类不自动删除引用数据。

`build_repositories` 只返回 `lifecycle='active'` 且具有真实元数据的项目，过滤
`name == repository_id && canonical_remote IS NULL && !has_remote` 的无意义占位行；
`repo_names`/`repo_visible` 仍读取所有行，因此历史时间线与汇总仍能显示原仓库名和权限。
`RepositoryRemoved` 将 clone 的 `repo_local` 保留为排序墓碑，移除后旧迁移事件不能复活
旧项目；重新发现同一项目仍可正常恢复。

## 5. 设备在线状态（ISSUE-2）

新增 v1 兼容生命周期事件 **`device.offline`**（payload `generation`,
`pending_events?`）；`device.heartbeat` 新增可选 `generation`、
`heartbeat_interval_seconds`；`device.state_snapshot` 新增可选 `generation`（均可选、
旧客户端省略时按既有排序逻辑兼容）。

本地 `meta.presence_generation` 每次 daemon 启动原子递增；启动时清理上一轮未送达的
`device.offline` 挂起事件（新 generation 的心跳会覆盖它）。daemon 在 IPC `stop`、
SIGTERM、SIGINT 的统一优雅退出路径中入队 `device.offline`，并以 ≤1.2s 超时直接向
Server 发送该事件（不等待后台同步循环）；Server 不可达时快速退出、事件留在 outbox，
由心跳超时兜底。SIGKILL/崩溃/断网不发送离线事件，仍由心跳超时标记离线。

`DeviceView` 新增 `presence` 字段（`working` / `idle` / `stopped` / `unknown` /
`offline`）；`online` 仅对 `working`/`idle` 为 true：

- `working`：在线且该设备存在 `active`/`blocked` 工作会话（不把在线等同于正在工作）。
- `idle`：在线、心跳新鲜且无开放会话。
- `stopped`：收到显式 `device.offline`（正常退出），与吊销/超时离线区分。
- `unknown`：心跳超过 `1.5 × heartbeat_interval`（旧客户端回退为
  `offline_timeout/3`）但未超过 `offline_timeout`，对应连接中断/状态暂时未知。
- `offline`：超过 `offline_timeout`（默认 180s）、被吊销或从未上线。

服务端 `devices` 增加 `presence_generation/presence_state/presence_heartbeat_at/
presence_event_us/presence_sequence/heartbeat_interval_seconds`。接收规则：更大
`generation` 总是覆盖旧 generation；同一 generation 内按 `(occurred_at, sequence)`
比较；更小 generation 或更旧同代事件只入库历史、不改变当前在线状态。快速重启后旧
连接延迟到达的 `device.offline` 不会把新连接标记为离线；同一用户的多台设备互相独立。

## 6. 协议、数据库与接口兼容性影响（B/C/D）

协议（`mypulse-protocol`，仍为 `schema_version=1`、兼容新增）：

- 新增 `EventType::RepositoryMigrated`（`repository.migrated`）与
  `EventType::DeviceOffline`（`device.offline`），事件总数 20；新增
  `RepositoryMigratedPayload`、`DeviceOfflinePayload`。
- 可选新增字段：`DeviceHeartbeatPayload::{generation, heartbeat_interval_seconds}`、
  `DeviceStateSnapshotPayload::generation`；旧客户端/旧样例省略仍可解析与校验。
- `DeviceView` 新增 `presence: DevicePresence`（默认 `offline`），`online` 语义收紧为
  仅 `working`/`idle`；成员 `online` 仍为任一设备在线。依赖 `DeviceView.online`
  判断“是否可工作”的前端/第三方应改用 `presence == working` 判断“正在工作”。
- JSON Schema 与 fixture 已重新生成（20 个事件）。

服务端数据库（SQLite migration **v5**，纯新增、离线兼容）：

- `repositories.lifecycle`（默认 `'active'`）、`repositories.merged_into`；
  `repo_local.updated_us/updated_sequence`（默认 0）；
  `devices.presence_generation/presence_state/presence_heartbeat_at/
  presence_event_us/presence_sequence/heartbeat_interval_seconds`（默认/可空）。
- 旧库升级自动执行；旧数据默认 `active`，旧设备无 presence 状态按 `last_seen_at`
  回退到现有在线超时逻辑，无需回填。

**回滚/恢复说明**：v5 只做 `ALTER TABLE ... ADD COLUMN`，不删除或改写既有行。
升级前备份 `server.db`（建议 `sqlite3 server.db ".backup server-v4.db"`）。若要回退到
旧服务端二进制：先停服务端，再用备份恢复；或在确认不再回退数据后删除新增列（SQLite
需重建表，复杂且有风险，推荐直接恢复升级前备份）。客户端降级：旧服务端不识别两个新
事件类型会把它们逐条 `rejected`（旧客户端仍无法修复 identity 迁移，但已确认事件不会
阻塞队列）；建议服务端与客户端同版本升级，或先升级服务端再升级客户端。

CLI/daemon 生命周期接口兼容新增：

- `mypulse status --json` 字段保持兼容；优雅退出语义增强（正常 stop 会多一点网络
  等待，有界 1.2s；Server 不可达时立即失败并退出）。
- daemon 启动时清理上一轮未送达的 `device.offline` 挂起行，并递增
  `presence_generation`；不改变 `--home`/锁/socket 协议。
- Dashboard 设备标签新增中文 presence 文案，未改变页面结构与 API 路径。

## 7. 回归测试与验证

- `crates/mypulse-core/tests/workspace.rs`：
  `remote_identity_changes_migrate_stably_and_preserve_events`（首次添加/等价切换/
  多 remote/多 worktree 迁移/删除/re-add/私有可见性迁移），
  `fork_and_upstream_clones_keep_distinct_identity`。
- `crates/mypulse-server/tests/api.rs`：
  `repository_migration_repoints_workspaces_and_keeps_history`、
  `migration_copies_private_visibility_and_owner`、
  `placeholder_repository_is_hidden_until_metadata_arrives`、
  `removed_repository_is_hidden_but_history_remains_resolvable`、
  `device_presence_states_and_generation_ordering`、
  `stale_migration_event_does_not_revert_newer_identity`、
  `migration_and_snapshot_cannot_widen_private_repository_into_existing_team`、
  `identity_migration_cycle_reactivates_original_without_merged_into_loop`。
- `crates/mypulse-server/src/db.rs`：`v4_db_upgrades_backfills_lifecycle_and_presence_defaults`；
  `crates/mypulse-core/src/storage.rs`：`presence_generation_is_monotonic_and_recovers_from_corruption`。
- `crates/mypulse-protocol/tests/schemas.rs`：20 个事件 schema/fixture 漂移检查通过。
- `scripts/verify_e2e.py --phase all`：A18b 修复通过；A11 正常退出后立即离线（B7
  实测 0.00s）；其余场景与多用户阶段全部通过。
