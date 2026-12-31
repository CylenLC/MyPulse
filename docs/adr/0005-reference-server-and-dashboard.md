# ADR-0005: Standalone reference server and embedded Team Activity dashboard / ADR-0005：独立参考服务端与内嵌团队动态看板

- Status: Accepted / 状态：已采纳
- Date: 2026-12-30 / 日期：2026-12-30

## Context / 背景

The existing lab dashboard (MyRuntime, Python/Starlette, SQLite) is a separate
repository and must not be modified for v0.1; its source was inspected only for
visual language and conventions (dark navy header `#112b42`, teal accent
`#56ddc0`, dense tables, read-only monitoring views, security headers). The
requirements say to implement an independent minimal reference server and
standard API when the existing backend is not accessible, without blocking
client development.

现有实验室看板（MyRuntime，Python/Starlette，SQLite）属于独立仓库，v0.1 不得修改；其源码仅用于参考视觉语言与惯例（深海军蓝页头 `#112b42`、青绿色强调色 `#56ddc0`、紧凑表格、只读监控视图、安全响应头）。需求规定：当现有后端不可直接接入时，应实现一个独立的最小参考服务端与标准 API，且不阻塞客户端开发。

## Decision / 决策

- Ship `mypulse-server`, a Rust/Axum + SQLite reference server that implements
  the frozen API, projection, SSE hub, GitHub webhooks and serves the dashboard
  from embedded static assets. `axum`, `rusqlite`, and `reqwest` reuse mature
  infrastructure; no new message broker or cache is introduced.
- SQLite schema migrations are versioned (`schema_migrations`).
- The dashboard is a dependency-free vanilla HTML/CSS/JS app (`/dashboard`)
  served with strict CSP. It shares the MyRuntime palette/typography spirit but
  adds light/dark themes, dense member/project/activity views, explicit
  provenance badges (`AUTO` / `REPORTED` / `GITHUB` / `UNKNOWN`) and inline
  "Potential overlap" notices.
- Data flow: SSE sends a full `state` frame on connect, then `update` frames
  (`StreamUpdate`, including timeline items). Every update is durably logged in
  `stream_log`; reconnects with `Last-Event-ID`/`since` replay missed updates or
  fall back to a fresh `state` when the log no longer covers the cursor.
- GitHub integration is server-side only: webhook with HMAC-SHA256 verification
  and delivery-id dedupe, plus an optional REST polling fallback for
  deployments that cannot receive public webhooks.
- Integration path for the lab dashboard: mount the same path prefix/routes and
  reuse the `mypulse-protocol` types and the SQL schema; no client change is
  expected because the API is frozen.
- Authentication: device tokens for ingestion; optional `dashboard_token` for
  reads; optional `admin_token` for admin APIs. When `dashboard_token` is unset
  the reference server permits unauthenticated reads, which is only appropriate
  for loopback or trusted private networks.

- 交付 `mypulse-server`：基于 Rust/Axum + SQLite 的参考服务端，实现已冻结的 API、状态投影、SSE 中心与 GitHub webhooks，并从内嵌静态资源提供看板。`axum`、`rusqlite`、`reqwest` 复用成熟基础设施；不引入任何新的消息中间件或缓存。
- SQLite Schema 迁移带版本管理（`schema_migrations`）。
- 看板是零依赖的原生 HTML/CSS/JS 应用（`/dashboard`），以严格 CSP 提供。它延续 MyRuntime 的配色/字体气质，同时新增明暗主题、紧凑的成员/项目/活动视图、明确的数据来源徽标（`AUTO` / `REPORTED` / `GITHUB` / `UNKNOWN`）以及内联的“潜在重叠”提示。
- 数据流：SSE 在连接时发送完整的 `state` 帧，随后发送 `update` 帧（`StreamUpdate`，内含时间线条目）。每次更新都会持久化记录到 `stream_log`；断线重连时通过 `Last-Event-ID`/`since` 回放错过的更新，若日志已无法覆盖游标，则回退为发送新的 `state` 帧。
- GitHub 集成仅存在于服务端：带 HMAC-SHA256 验签与 delivery id 去重的 webhook，以及面向无法接收公网 webhook 的部署的可选 REST 轮询兜底。
- 实验室看板的集成路径：挂载相同路径前缀/路由，复用 `mypulse-protocol` 类型与 SQL Schema；由于 API 已冻结，客户端无需任何改动。
- 认证：入库使用设备令牌；读取可选启用 `dashboard_token`；管理 API 可选启用 `admin_token`。未设置 `dashboard_token` 时参考服务端允许未认证读取，这仅适用于回环或可信内网。

## Consequences / 影响

- A complete, testable end-to-end product exists in one repository.
- The reference server duplicates whatever auth/UI shell the lab dashboard has;
  integrating it later is a routing + auth adapter task rather than a protocol
  change.

- 在一个仓库内即可获得完整、可测试的端到端产品。
- 参考服务端会与实验室看板现有的认证/UI 外壳存在一定重复；后续集成主要是路由与认证适配工作，而非协议变更。
