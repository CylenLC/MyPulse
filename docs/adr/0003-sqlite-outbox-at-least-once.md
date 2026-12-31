# ADR-0003: SQLite outbox with at-least-once delivery and late-event protection / ADR-0003：SQLite 发件箱、至少一次投递与迟到事件保护

- Status: Accepted / 状态：已采纳
- Date: 2026-12-30 / 日期：2026-12-30

## Context / 背景

Devices go offline, the server may be down, acknowledgements can be lost and
the process can crash mid-send. The system must not lose persisted events and
must not let delayed events overwrite newer state.

设备会离线，服务端可能宕机，确认响应可能丢失，进程也可能在发送过程中崩溃。系统既不能丢失已持久化的事件，也不能让延迟到达的事件覆盖更新后的状态。

## Decision / 决策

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

- 所有本地产生的事件都在分配设备级序列号（`meta.next_sequence`）的同一事务中写入 SQLite `outbox` 表，因此崩溃可能留下序列号空洞，但绝不会复用已用过的编号。
- 单个同步循环以 ≤100 条的批次、3 秒刷出窗口清空发件箱。成功确认（`accepted` 或 `duplicate`）的事件写入 `acked_at`；被拒绝的事件连同原因进入死信，避免污染队列；传输失败会累加尝试次数并触发带 ±25% 抖动的指数退避（1 秒 → 上限 60 秒）。
- **合并（Coalescing）**：同一类型/工作区（或心跳）的尚未发送（`attempts = 0`）待发记录会被较新的事件原地替换。生命周期事件（`session.*`、`repository.*`、`worktree.discovered/removed`、`git.branch_changed`、`git.head_changed`、`git.commit_created`、测试事件）永不合并。
- **保留与容量**：已确认记录以及超过离线保留期（默认 7 天）的待发记录会被清理；当待发记录超过 `max_outbox_events` 时，优先按最旧优先丢弃未发送的非生命周期记录，生命周期记录仅作为最后手段丢弃。丢弃计数通过 `mypulse sync status` 暴露。
- **服务端排序**：服务端将所有被接受的事件作为历史全量存储，并按 `(occurred_at_micros, sequence)` 元组为每个工作区/会话投影状态；早于已存储元组的事件仍会入库，但不会修改当前状态。
- **快照**（`POST /snapshots`，在启动/凭据变更/从暂停恢复后发送）携带完整设备视图，排序键为 `(generated_at, i64::MAX)`；在该时刻它对发送设备具有权威性：快照中缺失的工作区被停用，缺失的开放会话被标记为 stale。晚于快照的事件仍然有效。

## Consequences / 影响

- Delivery is at-least-once; the server is idempotent by `event_id`.
- Late events never regress the dashboard.
- A crashed client resumes from its outbox; `mypulse sync flush` waits for the
  queue to drain after reconnecting.

- 投递语义为至少一次；服务端按 `event_id` 幂等。
- 迟到事件绝不会让看板状态倒退。
- 崩溃的客户端会从发件箱继续发送；`mypulse sync flush` 会在重连后等待队列清空。
