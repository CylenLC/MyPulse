# Performance report / 性能报告

All numbers below were **measured on this machine** on 2026-12-30 with release
binaries (`cargo build --release`, v0.1.0) and are reproducible with
`scripts/perf_measure.sh` and `scripts/load_test.py`. Nothing here is a
projection presented as an achieved result; estimates are labelled as such.

以下所有数据均为 2026-12-30 在**本机**使用 release 构建（`cargo build --release`，v0.1.0）**实测**所得，可通过 `scripts/perf_measure.sh` 与 `scripts/load_test.py` 复现。本文不含任何把预测当作已达成结果的表述；凡属推算的数据均已明确标注。

## Environment / 测试环境

| Item | Value |
|---|---|
| Machine | Apple M1 Pro, 10 cores, 16 GiB RAM (arm64) |
| OS | macOS 27.3.1 (build 26C91) |
| Rust | rustc 1.96.0 (stable aarch64-apple-darwin) |
| Binaries | `mypulse` 7.7 MB, `mypulse-daemon` 7.2 MB, `mypulse-server` 7.3 MB (stripped release) |
| Network | loopback HTTP (`127.0.0.1`); no TLS overhead included |
| Load generator | Python 3.15.2 standard library, same machine as the server |

| 项目 | 取值 |
|---|---|
| 机器 | Apple M1 Pro，10 核，16 GiB 内存（arm64） |
| 操作系统 | macOS 27.3.1（build 26C91） |
| Rust | rustc 1.96.0（stable aarch64-apple-darwin） |
| 二进制体积 | `mypulse` 7.7 MB、`mypulse-daemon` 7.2 MB、`mypulse-server` 7.3 MB（strip 后的 release） |
| 网络 | 回环 HTTP（`127.0.0.1`）；未计入 TLS 开销 |
| 压测工具 | Python 3.15.2 标准库，与服务端同一台机器 |

## Summary against targets / 与目标值对比

| Metric | Target | Measured | Verdict |
|---|---|---|---|
| Idle CPU (25 worktrees, 60 s window incl. one reconciliation cycle) | < 0.5% | **0.420%** (0.26 CPU-s / 61.87 s) | meets target on this machine (narrow margin) |
| Daemon RSS (same run) | < 50 MiB | **12.99 MiB avg**, 13.08 MiB max | meets |
| Daily sync traffic per device | < 5 MiB | **≈ 1.90 MiB/day** (extrapolated from a 2-minute scripted scenario + measured heartbeat rate) | meets target under this scenario; see caveats |
| End-to-end update latency P95 | < 5 s | **5.208 s** with spec-suggested defaults (2 s debounce + 3 s flush window); **4.213 s** with `sync.flush_window_seconds = 2` | target slightly missed with default flush 3 s; met when flush window is 2 s |
| Team scale (20 members / 50 devices) | 50 concurrent devices | 50 devices, 20 members, 19,100 events in 24.6 s, 0 errors | scripted single-host load (see caveats) |
| Duplicate persisted events | 0 | **0** (19,100 rows = 19,100 distinct `event_id`s; also 0 in client fault tests) | meets |
| Lost persisted events in tested fault scenarios | 0 | 0 observed (offline, crash, lost ACK, revocation, duplicate, out-of-order, backlog tests) | meets within tested scenarios |

| 指标 | 目标 | 实测 | 结论 |
|---|---|---|---|
| 空闲 CPU（25 个工作树，60 秒窗口，含一次对账周期） | < 0.5% | **0.420%**（0.26 CPU 秒 / 61.87 秒） | 本机达标（余量较小） |
| 守护进程 RSS（同一次运行） | < 50 MiB | 平均 **12.99 MiB**，最大 13.08 MiB | 达标 |
| 单设备每日同步流量 | < 5 MiB | **约 1.90 MiB/天**（由 2 分钟脚本化场景 + 实测心跳速率外推） | 该场景下达标；见注意事项 |
| 端到端更新延迟 P95 | < 5 秒 | 规范建议默认值（2 秒防抖 + 3 秒刷出窗口）下为 **5.208 秒**；`sync.flush_window_seconds = 2` 时为 **4.213 秒** | 默认 3 秒刷出窗口时略未达标；刷出窗口为 2 秒时达标 |
| 团队规模（20 成员 / 50 设备） | 50 台并发设备 | 50 台设备、20 名成员、24.6 秒内 19,100 条事件、0 错误 | 脚本化单机压测（见注意事项） |
| 重复持久化事件 | 0 | **0**（19,100 行 = 19,100 个不同 `event_id`；客户端故障测试同样为 0） | 达标 |
| 已测试故障场景中的持久化事件丢失 | 0 | 观测到 0（离线、崩溃、ACK 丢失、吊销、重复、乱序、积压测试） | 在已测试场景内达标 |

## Measurement definitions (口径) / 指标定义（口径）

- **Idle CPU**: `ps -o time=` (process CPU time, 10 ms resolution) sampled for
  the daemon PID at the start and end of the window; CPU% = ΔCPU-time / wall
  time × 100. This is a true interval average, not `ps -o %cpu=` (which on
  macOS is a lifetime average). The daemon was idle: no edits, no sessions, no
  CLI calls during the window. A 60 s worktree reconciliation tick fires inside
  the 60 s window, so the measured value represents steady-state idle with
  reconciliation, not a tick-free minimum.
- **RSS**: `ps -o rss=` (KiB) sampled every 2 s; average and maximum reported.
- **Change → dashboard latency**: write a tracked file (each edit grows the
  diff so the server projection must change), then poll
  `GET /api/v1/mypulse/worktrees` every 20 ms (loopback) until `added_lines`
  reflects the edit. Measured wall-clock time includes watcher debounce
  (`watcher.debounce_seconds = 2`), notify delivery, debounce tick (100 ms),
  git refresh, outbox enqueue, sync flush window (3 s or 2 s), HTTP upload,
  projection and poll granularity. 12 samples; P50/P95 computed on sorted
  samples.
- **Traffic**: delta of `sync.bytes_sent` (request body bytes of snapshots +
  batches, reported by the daemon) across an idle window and across a scripted
  120 s development scenario (edit a tracked file every ~10 s, commit every
  ~40 s, one branch switch, one session start + update). Daily estimate = 4 h
  at the measured active rate + 4 h at the measured idle/heartbeat rate. This
  is an extrapolation, not a full-day observation; real usage with many
  worktrees changing simultaneously or larger sessions will differ.
- **Server load**: each device (thread) uploads a 10-event batch
  (9 × `git.workspace_changed` + 1 `device.heartbeat`) every 0.5 s, with a 10%
  chance to resend a previously acknowledged event (byte-identical duplicate),
  after one initial discovery batch. Latency is measured client-side around
  each HTTP request (connect + send + response, loopback). 5 concurrent SSE
  clients read `/stream` with the admin token. Duration 20 s (24.6 s total
  including setup/teardown).

- **空闲 CPU**：在窗口开始与结束时分别对守护进程 PID 采样 `ps -o time=`（进程 CPU 时间，10 毫秒精度）；CPU% = ΔCPU 时间 / 墙钟时间 × 100。这是真正的区间平均值，而非 `ps -o %cpu=`（在 macOS 上该值是进程生命周期平均值）。窗口期间守护进程处于空闲状态：无文件修改、无会话、无 CLI 调用。60 秒窗口内恰好触发一次 60 秒的工作树对账，因此测得值代表“带对账的稳态空闲”，而非无定时任务的极小值。
- **RSS**：每 2 秒采样一次 `ps -o rss=`（KiB），报告平均值与最大值。
- **变更 → 看板延迟**：写入一个受跟踪文件（每次编辑都会让 diff 增长，从而必然改变服务端投影），然后每 20 毫秒轮询一次 `GET /api/v1/mypulse/worktrees`（回环），直到 `added_lines` 反映该次编辑。测得的墙钟时间包含监听防抖（`watcher.debounce_seconds = 2`）、notify 投递、防抖定时器（100 毫秒）、git 刷新、发件箱入队、同步刷出窗口（3 秒或 2 秒）、HTTP 上传、投影与轮询粒度。共 12 个样本；P50/P95 基于排序后的样本计算。
- **流量**：统计空闲窗口与 120 秒脚本化开发场景（约每 10 秒编辑一个受跟踪文件、约每 40 秒提交一次、一次分支切换、一次会话启动 + 更新）期间 `sync.bytes_sent`（守护进程上报的快照 + 批次请求体字节数）的增量。每日估算 = 按实测活跃速率计 4 小时 + 按实测空闲/心跳速率计 4 小时。这是外推值，并非整日观测；真实使用中若大量工作树同时变更或会话规模更大，结果会有所不同。
- **服务端压测**：每台设备（线程）在完成一次初始发现批次后，每 0.5 秒上传一个 10 条事件的批次（9 条 `git.workspace_changed` + 1 条 `device.heartbeat`），并有 10% 概率重发一条此前已确认的事件（字节完全相同的重复）。延迟在客户端侧围绕每次 HTTP 请求测量（连接 + 发送 + 响应，回环）。5 个并发 SSE 客户端使用管理员令牌读取 `/stream`。持续 20 秒（含准备与收尾共 24.6 秒）。

## Client measurement — Run A (shipped defaults: debounce 2 s, flush window 3 s) / 客户端测量——运行 A（出厂默认：防抖 2 秒，刷出窗口 3 秒）

Command:

命令：

```sh
scripts/perf_measure.sh --repos 20 --worktrees 5 --idle-seconds 60 \
  --latency-samples 12 --scenario-seconds 120 --output perf-defaults.json
```

Workload: 20 git repositories + 5 linked worktrees = 25 workspaces, 1 daemon,
local reference server.

负载：20 个 Git 仓库 + 5 个链接工作树 = 25 个工作区、1 个守护进程、本地参考服务端。

| Metric | Result |
|---|---|
| Idle window | 61.87 s |
| RSS | avg 13,306.7 KiB (**12.99 MiB**), max 13,392 KiB (13.08 MiB) |
| Idle CPU | **0.4202%** (0.26 CPU-seconds / 61.87 s) |
| Latency samples (s) | 2.702, 5.136, 5.162, 5.167, 5.178, 5.181, 5.193, 5.201, 5.202, 5.203, 5.208, 5.231 |
| Latency P50 / P95 / max | **5.193 s / 5.208 s / 5.231 s** |
| Scenario traffic | 120.1 s, 12 edits, 3 commits, 25 events sent, 15,717 bytes, 0 pending at end (≈ 629 B/event) |
| Idle (heartbeat) rate | 25,776.6 bytes/hour |
| Active rate | 471,117.4 bytes/hour |
| Extrapolated daily (4 h active + 4 h idle) | 1,987,576 bytes ≈ **1.90 MiB/day** |

| 指标 | 结果 |
|---|---|
| 空闲窗口 | 61.87 秒 |
| RSS | 平均 13,306.7 KiB（**12.99 MiB**），最大 13,392 KiB（13.08 MiB） |
| 空闲 CPU | **0.4202%**（0.26 CPU 秒 / 61.87 秒） |
| 延迟样本（秒） | 2.702、5.136、5.162、5.167、5.178、5.181、5.193、5.201、5.202、5.203、5.208、5.231 |
| 延迟 P50 / P95 / 最大值 | **5.193 秒 / 5.208 秒 / 5.231 秒** |
| 场景流量 | 120.1 秒内 12 次编辑、3 次提交、发送 25 条事件、15,717 字节，结束时待发送 0 条（约 629 字节/事件） |
| 空闲（心跳）速率 | 25,776.6 字节/小时 |
| 活跃速率 | 471,117.4 字节/小时 |
| 日流量外推（4 小时活跃 + 4 小时空闲） | 1,987,576 字节 ≈ **1.90 MiB/天** |

Observation: latency ≈ 2 s debounce + 0.1 s tick + ~0.05 s git + 3 s flush
window + ~0.02 s poll ≈ 5.17 s. The first sample (2.70 s) arrived while the
sync loop was already inside a flush window from a preceding event.

观察：延迟 ≈ 2 秒防抖 + 0.1 秒定时器 + 约 0.05 秒 git + 3 秒刷出窗口 + 约 0.02 秒轮询 ≈ 5.17 秒。第一个样本（2.70 秒）之所以更短，是因为同步循环正好处于上一条事件触发的刷出窗口内。

## Client measurement — Run B (`sync.flush_window_seconds = 2`) / 客户端测量——运行 B（`sync.flush_window_seconds = 2`）

Command (shorter idle/scenario window; same 25 workspaces):

命令（更短的空闲/场景窗口；同样 25 个工作区）：

```sh
scripts/perf_measure.sh --repos 20 --worktrees 5 --idle-seconds 20 \
  --latency-samples 12 --scenario-seconds 40 --flush-window 2 --output perf-flush2.json
```

| Metric | Result |
|---|---|
| Idle window | 21.31 s (no reconciliation tick inside window) |
| RSS | avg 13,160 KiB (**12.85 MiB**), max 13,184 KiB |
| Idle CPU | 0.1408% (0.03 CPU-s / 21.31 s) |
| Latency samples (s) | 3.810, 4.167, 4.180, 4.181, 4.185, 4.187, 4.199, 4.200, 4.202, 4.211, 4.213, 5.173 |
| Latency P50 / P95 / max | **4.199 s / 4.213 s / 5.173 s** |
| Scenario traffic | 40.0 s, 4 edits, 1 commit, 7 events, 4,424 bytes (1 event still inside flush window at stop); active rate 398,160 B/h → 1.52 MiB/day extrapolated |

| 指标 | 结果 |
|---|---|
| 空闲窗口 | 21.31 秒（窗口内未触发对账） |
| RSS | 平均 13,160 KiB（**12.85 MiB**），最大 13,184 KiB |
| 空闲 CPU | 0.1408%（0.03 CPU 秒 / 21.31 秒） |
| 延迟样本（秒） | 3.810、4.167、4.180、4.181、4.185、4.187、4.199、4.200、4.202、4.211、4.213、5.173 |
| 延迟 P50 / P95 / 最大值 | **4.199 秒 / 4.213 秒 / 5.173 秒** |
| 场景流量 | 40.0 秒内 4 次编辑、1 次提交、7 条事件、4,424 字节（停止时仍有 1 条事件处于刷出窗口内）；活跃速率 398,160 字节/小时 → 外推 1.52 MiB/天 |

The single 5.173 s sample is an outlier consistent with a batch landing at the
edge of a flush window / reconciliation tick.

唯一的 5.173 秒样本是离群值，符合批次恰好落在刷出窗口/对账边界的情况。

**Recommendation.** The specification's suggested initial parameters (2 s
debounce + 3 s flush window) add up to ~5.0 s before processing, so the 5 s P95
target is met only when the flush window is reduced to 2 s (4.21 s P95) or the
debounce to 1 s. `examples/config.toml` documents both; shipped defaults keep
the suggested values and users who want strict P95 < 5 s can set
`mypulse config set sync.flush_window_seconds 2`.

**建议**：规范建议的初始参数（2 秒防抖 + 3 秒刷出窗口）在进入处理前就已累计约 5.0 秒，因此只有在将刷出窗口调至 2 秒（P95 为 4.21 秒）或将防抖调至 1 秒时，P95 < 5 秒的目标才能真正达成。`examples/config.toml` 对两者均有说明；默认配置保留建议值，如需严格满足 P95 < 5 秒，可执行 `mypulse config set sync.flush_window_seconds 2`。

## Server load test — 20 members / 50 devices / 服务端压测——20 名成员 / 50 台设备

Command:

命令：

```sh
MYPULSE_SERVER_DB=/tmp/mp-load/server.db MYPULSE_ADMIN_TOKEN=load-admin \
  target/release/mypulse-server serve --bind 127.0.0.1:18788 --db /tmp/mp-load/server.db --admin-token load-admin &

python3 scripts/load_test.py --base http://127.0.0.1:18788 --admin-token load-admin \
  --members 20 --devices 50 --duration 20 --interval 0.5 --batch 10 --sse-clients 5 \
  --output load-results.json
```

Results:

结果：

| Metric | Result |
|---|---|
| Members / devices (real HTTP registration with 50 single-use tokens) | 20 / 50 (10 members × 3 devices, 10 × 2) |
| Duration / requests | 24.64 s / 1,950 batch requests (79.2 req/s) |
| Events accepted / duplicate / rejected | 19,100 / 39 / 0 |
| Accepted throughput | 775.3 events/s |
| Client errors | 0 |
| Upload bytes | 12,225,646 (~6.3 KB per 10-event batch) |
| Request latency | P50 **18.76 ms**, P95 **39.51 ms**, P99 54.47 ms, max 61.89 ms |
| SSE clients | 5 connected, 95,505 `state`/`update` frames delivered total, 0 errors |
| Server RSS after load | 20,672 KiB (≈ 20.2 MiB) |
| Server log errors/panics | 0 |

| 指标 | 结果 |
|---|---|
| 成员数 / 设备数（使用 50 个一次性令牌走真实 HTTP 注册） | 20 / 50（10 名成员 × 3 台设备，10 名 × 2 台） |
| 持续时间 / 请求数 | 24.64 秒 / 1,950 次批量请求（79.2 次/秒） |
| 事件：接受 / 重复 / 拒绝 | 19,100 / 39 / 0 |
| 接受吞吐 | 775.3 条事件/秒 |
| 客户端错误 | 0 |
| 上传字节数 | 12,225,646（每个 10 事件批次约 6.3 KB） |
| 请求延迟 | P50 **18.76 毫秒**、P95 **39.51 毫秒**、P99 54.47 毫秒、最大 61.89 毫秒 |
| SSE 客户端 | 5 个连接，共下发 95,505 帧 `state`/`update`，0 错误 |
| 压测后服务端 RSS | 20,672 KiB（约 20.2 MiB） |
| 服务端日志错误/panic | 0 |

Database verification after the run (`sqlite3 server.db`):

压测后对数据库的核验（`sqlite3 server.db`）：

| Check | Result |
|---|---|
| `events` rows / distinct `event_id` | 19,100 / 19,100 → **0 duplicates persisted** (39 duplicate deliveries were acknowledged idempotently) |
| Duplicate `(device_id, device_sequence)` rows | 0 (unique constraint; no `sequence_conflict` rejections) |
| `workspaces` / `repositories` / `devices` / `members` | 50 / 10 / 50 / 20 |
| `activity` (timeline items) | 50 (only `worktree.discovered`; `workspace_changed` and heartbeats are correctly excluded) |
| `stream_log` rows | 19,150 |

| 检查项 | 结果 |
|---|---|
| `events` 行数 / 不同 `event_id` 数 | 19,100 / 19,100 → **重复持久化 0 条**（39 次重复投递被幂等确认） |
| 重复的 `(device_id, device_sequence)` 行 | 0（唯一约束生效；无 `sequence_conflict` 拒绝） |
| `workspaces` / `repositories` / `devices` / `members` | 50 / 10 / 50 / 20 |
| `activity`（时间线条目） | 50（仅有 `worktree.discovered`；`workspace_changed` 与心跳被正确排除） |
| `stream_log` 行数 | 19,150 |

Caveats: single host, loopback (no TLS, no WAN latency/packet loss), synthetic
uniform batches from threads (not 20 humans on 50 physical machines), 20 s
duration. It demonstrates the server handles the target concurrency and volume
without duplicate persistence or errors; it is **not** a substitute for the
20-person real-world pilot, which has not been performed.

注意事项：单台主机、回环网络（无 TLS、无广域网延迟与丢包）、由线程生成的均匀合成批次（并非 50 台物理机上的 20 位真实用户）、持续时间仅 20 秒。它证明了服务端能够承受目标并发与数据量且无重复持久化或错误；但**不能**替代 20 人真实环境试点，后者尚未进行。

## Fault-injection verification (no data loss / duplication) / 故障注入验证（无数据丢失/重复）

`crates/mypulse-cli/tests/sync_faults.rs` runs real server + daemon processes:

`crates/mypulse-cli/tests/sync_faults.rs` 会启动真实的服务端与守护进程：

| Scenario | Result |
|---|---|
| Server shut down while events are produced | Events remain queued (`pending >= 2`), sync reports `backoff`/`offline` with `network error: connection failed`; after server restart on the same DB/port the queue drains to 0 and the server projects objective + dirty-file state |
| Client daemon killed with `SIGKILL` while events are pending (server down) | After restarting server and daemon, pending events are delivered exactly once; `(device_id, device_sequence)` stays unique |
| Lost ACK (HTTP proxy drops the first `/events/batch` response after the server persisted it) | Client retries the same `event_id`s; server answers duplicate; client acks; event count increases by exactly 1, 0 duplicate rows, session visible on the dashboard |

| 场景 | 结果 |
|---|---|
| 产生事件期间服务端停机 | 事件保留在队列中（`pending >= 2`），同步报告 `backoff`/`offline` 与 `network error: connection failed`；在同一数据库/端口重启服务端后队列清空为 0，服务端正确投影目标与脏文件状态 |
| 存在待发送事件时客户端守护进程被 `SIGKILL` 杀死（此时服务端已停机） | 重启服务端与守护进程后，待发送事件恰好投递一次；`(device_id, device_sequence)` 保持唯一 |
| ACK 丢失（服务端已持久化后，HTTP 代理丢弃了第一次 `/events/batch` 响应） | 客户端重试相同的 `event_id`；服务端返回 duplicate；客户端确认；事件总数恰好增加 1，重复行为 0，会话在看板上可见 |

Additional automated coverage (server API tests): duplicate redelivery,
out-of-order/late events not overwriting newer state, per-item rejection
isolation, device revocation, offline retention/capacity prune, coalescing
without losing lifecycle events, 5,000-update SSE replay and ACL filtering.

其他自动化覆盖（服务端 API 测试）：重复投递、乱序/迟到事件不会覆盖较新状态、单条拒绝隔离、设备吊销、离线保留与容量裁剪、合并不丢失生命周期事件、5,000 条更新的 SSE 回放以及 ACL 过滤。

## What was not measured / 未测量的内容

- Linux client/server performance (only macOS was available locally).
- Multi-hour or full-workday runs; traffic/day is extrapolated from 120 s.
- WAN/HTTPS latency and packet loss; the 5 s latency target was evaluated on
  loopback.
- 20 real users on 50 physical devices; CPU/RSS for larger repositories
  (multi-hundred-MB worktrees) or very large monorepos.
- Dashboard browser rendering cost (no headless browser benchmark).
- GitHub API polling, Claude Code and Codex runtime overhead (not run live).

- Linux 客户端/服务端性能（本地仅有 macOS 环境）。
- 连续数小时或整工作日的运行；每日流量由 120 秒数据外推。
- 广域网/HTTPS 延迟与丢包；5 秒延迟目标是在回环网络上评估的。
- 50 台物理设备上的 20 位真实用户；更大规模仓库（数百 MB 的工作树）或超大 monorepo 下的 CPU/RSS。
- 看板在浏览器中的渲染开销（未做无头浏览器基准测试）。
- GitHub API 轮询、Claude Code 与 Codex 的运行时开销（未实际运行）。
