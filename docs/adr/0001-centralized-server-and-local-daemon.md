# ADR-0001: Centralized dashboard server with a local daemon per device / ADR-0001：集中式看板服务端 + 每设备本地守护进程

- Status: Accepted / 状态：已采纳
- Date: 2026-12-30 / 日期：2026-12-30

## Context / 背景

MyPulse must let team members see each other's ongoing engineering activity
without changing developer workflows. Clients are on macOS (Linux and later
Windows), may be offline or behind NAT, and must not require peer-to-peer
connectivity. The lab already runs a dashboard backend (MyRuntime), but its
source lives in a separate repository that MyPulse must not modify.

MyPulse 需要在不改变开发者工作流的前提下，让团队成员看到彼此正在进行的工程活动。客户端运行在 macOS（后续支持 Linux 与 Windows），可能离线或位于 NAT 之后，且不能要求点对点连通。实验室已有一个看板后端（MyRuntime），但其源码位于独立仓库中，MyPulse 不得修改它。

## Decision / 决策

1. Each device runs a single **local daemon** (`mypulse-daemon`, started by
   `mypulse start` or a user-level launchd/systemd unit) that owns discovery,
   watching, sessions, the SQLite outbox and the only outbound HTTPS connection.
2. The **CLI** (`mypulse`) and agent hooks talk to the daemon over a per-user
   Unix socket (0700 directory, 0600 socket, peer-uid check). They never open
   remote connections themselves, so every repository, worktree and agent shares
   one queue and one sync loop.
3. Clients always connect **outbound** to a centralized dashboard server over
   HTTP(S) carrying JSON batches and SSE. No P2P, no broker, no Redis/Kafka.
4. Because the MyRuntime dashboard source is not part of this repository and
   cannot be modified, MyPulse v0.1 ships a **standalone reference server**
   (`mypulse-server`) implementing the full `/api/v1/mypulse/*` contract and an
   embedded Team Activity dashboard. The API contract is versioned so the
   reference module can later be mounted into the existing dashboard backend.

1. 每台设备运行一个**本地守护进程**（`mypulse-daemon`，由 `mypulse start` 或用户级 launchd/systemd 单元启动），由它负责发现、监听、会话、SQLite 发件箱以及唯一的出站 HTTPS 连接。
2. **CLI**（`mypulse`）与各类智能体 hooks 通过按用户隔离的 Unix socket（目录 0700、socket 0600、校验对端 uid）与守护进程通信。它们从不自行建立远端连接，因此所有仓库、工作树与智能体共享同一个队列和同一条同步循环。
3. 客户端始终以**出站**方式连接集中式看板服务端，通过 HTTP(S) 传输 JSON 批次与 SSE。不使用 P2P、消息中间件、Redis 或 Kafka。
4. 由于 MyRuntime 看板源码不属于本仓库且不可修改，MyPulse v0.1 提供一个**独立的参考服务端**（`mypulse-server`），完整实现 `/api/v1/mypulse/*` 契约并内嵌团队动态看板。API 契约已版本化，后续可将参考模块挂载进现有看板后端。

## Consequences / 影响

- One process performs all git/filesystem work per device, enabling
  single-flight refreshes and bounded git subprocess concurrency.
- Offline operation is natural: everything queues locally in SQLite.
- The reference server is an extra deployable component until integrated into
  the lab dashboard; its schema and API are deliberately small and portable.
- Native credential storage and local IPC restrict blast radius if the network
  is compromised.

- 每台设备由单一进程完成全部 git/文件系统工作，便于实现单飞刷新与有界的 git 子进程并发。
- 离线运行是天然属性：所有数据都先在本地 SQLite 中排队。
- 在集成进实验室看板之前，参考服务端是一个额外的可部署组件；其 Schema 与 API 刻意保持精简、便于移植。
- 原生凭据存储与本地 IPC 可在网络被攻破时限制影响范围。
