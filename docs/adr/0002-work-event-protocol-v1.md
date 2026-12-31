# ADR-0002: Versioned Work Event Protocol v1 / ADR-0002：带版本的工作事件协议 v1

- Status: Accepted / 状态：已采纳
- Date: 2026-12-30 / 日期：2026-12-30

## Context / 背景

Clients, the server, the dashboard and future integrations need one stable wire
contract. Events must be idempotent, tolerate reordering and duplicate delivery,
distinguish occurrence time from server receipt time, and separate historical
events from current projected state.

客户端、服务端、看板以及未来的集成需要一份稳定的线格式契约。事件必须幂等、能够容忍乱序与重复投递、区分发生时间与服务端接收时间，并把历史事件与当前投影状态分开。

## Decision / 决策

- `mypulse-protocol` is the single source of truth for the protocol. JSON
  Schemas and fixtures are generated from the Rust types by
  `mypulse-protocol --bin export-schemas` (drift-checked in CI).
- Every event is an envelope:
  `schema_version`, `event_id` (UUID v7), `device_id`, optional
  `repository_id`/`local_repository_id`/`workspace_id`/`session_id`,
  `sequence` (device-level monotonic), `occurred_at`, `source`, `event_type`,
  `payload`.
- `event_type` + `payload` are modelled as an internally tagged Rust enum
  (`EventBody`) flattened into the envelope, so mismatch between type and
  payload is unrepresentable in typed code. Each event type also has its own
  JSON Schema and a deterministic fixture under `schemas/v1/`.
- 20 event types cover device, repository, worktree, git, session and test
  lifecycle (`device.heartbeat` … `test.completed`).
- `schema_version` is an integer; v1 is frozen. Additive optional fields are
  allowed within v1; breaking changes require v2 schemas and a new endpoint or
  negotiated version.
- `source` values are a closed enum (`git-watcher`, `repository-discovery`,
  `worktree-discovery`, `session-cli`, `claude-code`, `codex`, `daemon`,
  `test-reporter`, `generic-ipc`, `manual`, `github`) so the dashboard can label
  provenance honestly.
- Device identity is a client-generated UUID persisted in the local registry
  **before** login and sent in the registration request. The server binds a
  device token to that id and rejects events whose `device_id` differs from the
  authenticated device. Member identity is derived only from the credential,
  never from the event body.

- `mypulse-protocol` 是协议的唯一事实来源。JSON Schema 与样例夹具由 Rust 类型通过 `mypulse-protocol --bin export-schemas` 生成（CI 中校验漂移）。
- 每个事件都是一个信封：`schema_version`、`event_id`（UUID v7）、`device_id`，可选的 `repository_id`/`local_repository_id`/`workspace_id`/`session_id`，`sequence`（设备级单调递增）、`occurred_at`、`source`、`event_type`、`payload`。
- `event_type` + `payload` 被建模为内部标记的 Rust 枚举（`EventBody`）并平铺进信封，因此在强类型代码中不可能出现类型与负载不匹配。每种事件类型在 `schemas/v1/` 下都有独立的 JSON Schema 与确定性样例。
- 20 种事件类型覆盖设备、仓库、工作树、git、会话与测试的生命周期（`device.heartbeat` … `test.completed`）。
- `schema_version` 为整数；v1 已冻结。v1 内允许新增可选字段；破坏性变更需要 v2 Schema 以及新端点或协商后的版本。
- `source` 为封闭枚举（`git-watcher`、`repository-discovery`、`worktree-discovery`、`session-cli`、`claude-code`、`codex`、`daemon`、`test-reporter`、`generic-ipc`、`manual`、`github`），使看板能如实标注数据来源。
- 设备标识是客户端在登录**之前**生成并持久化到本地注册表的 UUID，并在注册请求中上报。服务端将设备令牌绑定到该 ID，并拒绝 `device_id` 与已认证设备不一致的事件。成员身份仅来自凭据，绝不来自事件体。

## Consequences / 影响

- Event producers cannot lie about which device produced an event; re-using a
  device id across members is rejected with 409.
- Sequence numbers are unique per device; redelivery is deduplicated by
  `event_id`, while a different event reusing a sequence is rejected
  (`sequence_conflict`).
- Regenerating schemas is a one-command operation checked in CI
  (`export-schemas --check`).

- 事件生产方无法伪报事件来自哪台设备；跨成员复用设备 ID 会以 409 被拒绝。
- 序列号在每台设备内唯一；重复投递按 `event_id` 去重，而不同事件复用同一序列号会被拒绝（`sequence_conflict`）。
- 重新生成 Schema 只需一条命令，并在 CI 中通过 `export-schemas --check` 校验。
