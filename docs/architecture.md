# Architecture / 架构

## Components / 组件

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

MyPulse 从不调度或控制智能体，从不修改 MyRuntime，也不引入消息中间件、缓存或点对点直连。

## Crates / 各 crate 职责

| Crate | Responsibility |
|---|---|
| `mypulse-protocol` | Envelope, 20 event bodies, models, API wire types, remote URL normalization, JSON Schema exporter |
| `mypulse-core` | `config`, `privacy`, `git`, `discovery`, `storage`, `runtime`, `watcher`, `session`, `adapters/*`, `auth`, `sync`, `ipc`, `service`, `daemon` |
| `mypulse-daemon` | Thin binary calling `mypulse_core::daemon::run_daemon` (used by launchd/systemd or `mypulse start`) |
| `mypulse-cli` | `mypulse` command-line client and hooks |
| `mypulse-server` | Reference server library + binary + embedded dashboard assets |

| Crate | 中文职责 |
|---|---|
| `mypulse-protocol` | 事件信封（Envelope）、20 种事件体、数据模型、API 传输类型、远端 URL 规范化、JSON Schema 导出器 |
| `mypulse-core` | `config`、`privacy`、`git`、`discovery`、`storage`、`runtime`、`watcher`、`session`、`adapters/*`、`auth`、`sync`、`ipc`、`service`、`daemon` |
| `mypulse-daemon` | 轻量二进制，调用 `mypulse_core::daemon::run_daemon`（由 launchd/systemd 或 `mypulse start` 启动） |
| `mypulse-cli` | `mypulse` 命令行客户端与各类 hooks |
| `mypulse-server` | 参考服务端库 + 二进制 + 内嵌看板静态资源 |

## Local data model (SQLite, `mypulse.db`, WAL) / 本地数据模型（SQLite、`mypulse.db`、WAL）

`meta` (`device_id`, `next_sequence`, `presence_generation`, `paused`, `online_since`, drop counters),
`local_repositories` (per clone; `common_dir` unique), `workspaces` (per
worktree, absolute local paths live only here), `sessions`, `outbox`
(`event_json`, `status via acked_at`, `attempts`, `last_error`), `sync_state`.
The database file, home directory, socket and fallback credential file are
chmod-restricted (0600/0700).

表结构包括：`meta`（`device_id`、`next_sequence`、`presence_generation`、`paused`、`online_since`、丢弃计数器）、`local_repositories`（按克隆记录，`common_dir` 唯一）、`workspaces`（按工作树记录，本地绝对路径仅存于此）、`sessions`、`outbox`（`event_json`、通过 `acked_at` 表示状态、`attempts`、`last_error`）以及 `sync_state`。数据库文件、主目录、Unix socket 和兜底凭据文件均通过 chmod 限制权限（0600/0700）。

## Server data model (SQLite, WAL, `schema_migrations`) / 服务端数据模型（SQLite、WAL、`schema_migrations`）

`members`, `enrollment_tokens`, `devices`, `events` (append-only, unique
`event_id`, unique `(device_id, device_sequence)`), `repositories`,
`repo_local`, `workspaces` (projected `WorkspaceState` with
`last_occurred_us,last_sequence`), `sessions`, `project_acl`, `project_access`,
`github_deliveries`, `github_issues`, `github_pulls`, `github_ci`, `activity`
(timeline, cursor), `stream_log` (durable SSE updates, cursor).
Migration v5 adds repository lifecycle/identity metadata
(`repositories.lifecycle`, `repositories.merged_into`, `repo_local.updated_us/updated_sequence`)
and device presence state (`devices.presence_generation/state/heartbeat_at/event_us/sequence/heartbeat_interval_seconds`).
Active projects are `lifecycle='active'`; historical rows stay in the table so
historical activity and ACLs still resolve; orphan rows have no references.

表结构包括：`members`、`enrollment_tokens`、`devices`、`events`（只追加，`event_id` 唯一，`(device_id, device_sequence)` 唯一）、`repositories`、`repo_local`、`workspaces`（投影后的 `WorkspaceState`，带 `last_occurred_us,last_sequence`）、`sessions`、`project_acl`、`project_access`、`github_deliveries`、`github_issues`、`github_pulls`、`github_ci`、`activity`（时间线及游标）、`stream_log`（持久化的 SSE 更新及游标）。迁移 v5 增加仓库生命周期/身份元数据（`repositories.lifecycle`、`repositories.merged_into`、`repo_local.updated_us/updated_sequence`）和设备在线状态字段（`devices.presence_generation/state/heartbeat_at/event_us/sequence/heartbeat_interval_seconds`）。活跃项目为 `lifecycle='active'`；历史仓库行保留在表中以便历史活动和 ACL 仍可解析；孤立行没有任何引用。

## Watcher pipeline / 监听流水线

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

```
操作系统文件系统事件（notify）
  → 相关性过滤（排除目录、.git objects/logs/locks、Git 元数据白名单）
  → 按工作区防抖（默认 2 秒；事件持续到达时重置计时）
  → 单飞 Git 刷新（每个工作区同时至多一次刷新；忙碌期间的新变更重新排队）
  → git status --porcelain=v2 -z --branch + numstat（5 秒超时上限、最多 3 个并发 Git 进程、GIT_OPTIONAL_LOCKS=0）
  → 与上次持久化状态比较
  → 仅发出变化事件：git.branch_changed / git.head_changed / git.commit_created / git.workspace_changed
  → 发件箱合并 → 同步
```

Linked worktrees are watched through both their worktree path and their
per-worktree git dir + the shared common dir (`.git/refs`, `.git/HEAD`, …).
Watcher overflow (`need_rescan`) or notify errors schedule a full rescan.
Worktree reconciliation runs every 60 s (discover added/removed worktrees,
refresh ahead/behind and last activity); repository reconciliation rescans
roots every 15 min. Authorized roots are also watched non-recursively so a new
project directory containing `.git` is discovered within one debounce window.

链接工作树会同时监听其工作树路径、该工作树专属的 git 目录以及共享的公共目录（`.git/refs`、`.git/HEAD` 等）。当监听器溢出（`need_rescan`）或 notify 报错时会安排一次全量重扫。工作树对账每 60 秒执行一次（发现新增/移除的工作树，刷新 ahead/behind 与最近活动时间）；仓库对账每 15 分钟重扫一次根目录。授权根目录本身也会被非递归监听，因此新增的包含 `.git` 的项目目录会在一个防抖窗口内被发现。

## Discovery rules / 发现规则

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

- 根目录必须显式配置或确认；`/`、`$HOME` 以及 `$HOME` 的祖先目录会被拒绝。符号链接目录永不遍历（避免环路）。
- 命中排除列表的目录（`node_modules`、`.venv`、`venv`、`__pycache__`、`.cache`、`datasets`、`checkpoints`、`outputs`、`target`、`.tox` 等）会被跳过；`.git/objects` 永不监听。
- 仓库标识完全由 Git 决定（`rev-parse`、`remote get-url origin`、`worktree list --porcelain -z`），并按规范化的 `--git-common-dir` 分组；绝不以目录名或分支名作为标识。`.git` 文件（链接工作树、子模块）与 `.git` 目录均会被识别。
- 子模块不会注册为独立仓库。支持尚无提交的仓库、分离头指针（detached HEAD）、同一远端的多个克隆，以及仅本地仓库（使用稳定的 `local_<uuid>` 标识）。
- 根目录处于不可读或未挂载状态时，其下的仓库/工作树会保留在注册表中而不会被删除；已不存在的工作树通过 `git worktree list` 对账移除。

## Reliability & failure modes / 可靠性与故障模式

| Failure | Behaviour |
|---|---|
| Server unreachable / offline | Events stay in outbox; exponential backoff with jitter; state `backoff` then `offline` after `offline_timeout_seconds`; auto-resume |
| Lost ACK / duplicate delivery | Redelivery deduplicated by `event_id` (client's `duplicate` results are acked) |
| Client crash mid-send | Outbox rows remain unacked; sequence gaps allowed; restart resumes; snapshot on start |
| Daemon crash | launchd/systemd restarts it; lock file prevents duplicates; stale socket removed on bind |
| Watcher overflow | Full rescan + reconciliation refresh |
| Late/out-of-order events | Stored historically; projection ignores events older than `(occurred_at, sequence)`. Repository migration is ordered per `(device, local_repository_id)` and presence state by monotonic daemon generation before `(occurred_at, sequence)` |
| Pause | No events produced or sent; resume sends a fresh snapshot |
| Device revoked | Sync enters `unauthorized`, stops retrying aggressively, keeps queued events, re-login rotates token |

| 故障场景 | 行为 |
|---|---|
| 服务端不可达 / 离线 | 事件保留在发件箱；带抖动的指数退避；状态先进入 `backoff`，超过 `offline_timeout_seconds` 后转为 `offline`；恢复后自动续传 |
| ACK 丢失 / 重复投递 | 重投递按 `event_id` 去重（客户端返回的 `duplicate` 结果同样视为已确认） |
| 发送过程中客户端崩溃 | 发件箱记录保持未确认状态；允许序列号空洞；重启后继续发送；启动时上报全量快照 |
| 守护进程崩溃 | 由 launchd/systemd 重新拉起；锁文件防止重复实例；绑定时清理残留 socket |
| 监听器溢出 | 全量重扫 + 对账刷新 |
| 迟到/乱序事件 | 按历史事实入库；投影会忽略早于 `(occurred_at, sequence)` 的事件；仓库迁移按 `(device, local_repository_id)` 排序，在线状态先比较单调递增的 daemon generation，再比较 `(occurred_at, sequence)` |
| 暂停 | 不产生也不发送任何事件；恢复时发送一份全新快照 |
| 设备被吊销 | 同步进入 `unauthorized` 状态，不再频繁重试，保留队列中的事件；重新登录会轮换令牌 |

## Three distinct states (never conflated) / 三种严格区分的状态（绝不合流）

1. **Device presence** — `working` (online + open work session), `idle`
   (online, no open session), `stopped` (graceful shutdown notification),
   `unknown` (heartbeat overdue after connection loss), `offline` (heartbeat
   timeout / revoked / never seen). `online` is true only for `working`/`idle`.
   A delayed event from an older daemon generation can never override a newer
   connection. Shown on device chips only.
2. **Workspace recently changed** — `last_activity_at` of a worktree from git
   or filesystem observation.
3. **Work session active/blocked** — explicitly reported session lifecycle.

1. **设备在线状态** — `working`（在线且有开放工作会话）、`idle`（在线但无开放会话）、`stopped`（正常退出主动通知）、`unknown`（断连后心跳逾期但未达离线超时）、`offline`（心跳超时/被吊销/从未出现）。`online` 仅对 `working`/`idle` 为真；旧 generation 的延迟事件绝不会覆盖新连接状态。仅显示在设备标签上。
2. **工作区最近有变更** — 来自 Git 或文件系统观测的工作树 `last_activity_at`。
3. **工作会话活跃/受阻** — 由会话显式上报的生命周期状态。

The dashboard does not treat online or dirty files as "working", and computes
no productivity metrics from line counts, online time or agent calls.

看板不会把“在线”或“有未提交改动”当作“正在工作”，也不会根据代码行数、在线时长或智能体调用次数计算任何生产力指标。

## Potential overlap detection / 潜在重叠检测

Computed server-side on demand from active, visible worktrees of the same
`repository_id` (different workspaces): overlapping relative `changed_files`,
same normalized `related_issue` across their open sessions, identical
non-default branch, or shared branch prefix (`feat/*`). Results are labelled
`potential_overlap` with reasons, never as merge conflicts; no LLM is used and
nothing is blocked or modified. Only repositories visible to the viewer are
considered.

服务端按需根据同一 `repository_id` 下可见且活跃的工作树（属于不同工作区）实时计算：相对路径 `changed_files` 存在交集、各自开放会话中的规范化 `related_issue` 相同、处于相同的非默认分支，或共享同一分支前缀（如 `feat/*`）。结果标记为 `potential_overlap` 并附带原因，绝不称为合并冲突；不使用 LLM，也不会阻塞或修改任何内容。仅考虑当前查看者可见的仓库。
