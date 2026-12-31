# ADR-0006: Work sessions and coding-agent adapters / ADR-0006：工作会话与编码智能体适配器

- Status: Accepted / 状态：已采纳
- Date: 2026-12-30 / 日期：2026-12-30

## Context / 背景

Coding agents differ in hooks and event shapes. MyPulse must show what each
person/agent is working on without uploading conversations, and without
inventing semantics it cannot reliably observe.

各类编码智能体的 hooks 与事件结构各不相同。MyPulse 必须在不实际上传对话内容、也不编造无法可靠观测的语义的前提下，展示每个人/每个智能体正在做什么。

## Decision / 决策

- A single `SessionManager` owns session rows locally
  (`session_id, workspace_id, repository_id, source, objective, current_step,
  status, latest_summary, blockers, related_issue, related_pr, test_status,
  started_at, updated_at, ended_at, last_reported_at, agent_key`) and emits
  `session.started|updated|blocked|completed` events through the daemon outbox.
- Sessions auto-associate with the git worktree containing the current
  directory; an explicitly used repository outside scan roots is registered and
  authorized on the spot.
- Multiple parallel sessions are supported per worktree and per member; agent
  sessions are keyed by `agent_key` (`claude-code:<session_id>`,
  `codex:<thread-id>`), and re-starting an existing agent key resumes it
  without duplicate `session.started` events.
- **Adapter pattern**: `AgentAdapter::translate` maps raw harness payloads to
  adapter-neutral actions; each harness has its own mapping
  (`claude-code`, `codex`, `generic`).
  - Claude Code hooks: `SessionStart` → start, `SessionEnd` → finish, all other
    lifecycle hooks (`UserPromptSubmit`, `PreToolUse`, `PostToolUse`,
    `Notification`, `Stop`, `SubagentStop`, `PreCompact`) → heartbeat only.
  - Codex: `notify` `agent-turn-complete` (or hook-style payloads) →
    start/resume; `SessionEnd`-style events → finish.
  - Prompt text, tool calls, `input-messages` and `last-assistant-message` are
    ignored by construction; semantic fields come only from explicit
    `--objective` / `mypulse session update` reports or supported interface
    fields, otherwise the dashboard displays "not reported".
- Agent hooks always exit 0 on MyPulse failures so they never break the host
  tool (`MYPULSE_HOOK_STRICT=1` for debugging).
- Sessions with no report for `session.stale_seconds` (default 30 min) become
  `stale` via a daemon sweeper; snapshots also expire missing open sessions.
- No LLM API is called by MyPulse; there is no token cost.

- 单一的 `SessionManager` 在本地持有会话记录（`session_id, workspace_id, repository_id, source, objective, current_step, status, latest_summary, blockers, related_issue, related_pr, test_status, started_at, updated_at, ended_at, last_reported_at, agent_key`），并通过守护进程发件箱发出 `session.started|updated|blocked|completed` 事件。
- 会话会自动关联到包含当前目录的 Git 工作树；显式使用但位于扫描根目录之外的仓库会被当场注册并授权。
- 每个工作树、每个成员都支持多个并行会话；智能体会话以 `agent_key` 为键（`claude-code:<session_id>`、`codex:<thread-id>`），对已存在的 agent key 再次启动会恢复会话，不会重复发出 `session.started`。
- **适配器模式**：`AgentAdapter::translate` 将各宿主的原始负载映射为与适配器无关的动作；每个宿主拥有自己的映射（`claude-code`、`codex`、`generic`）。
  - Claude Code hooks：`SessionStart` → 启动，`SessionEnd` → 结束，其余生命周期 hooks（`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`Notification`、`Stop`、`SubagentStop`、`PreCompact`）仅作为心跳。
  - Codex：`notify` 的 `agent-turn-complete`（或 hook 风格负载）→ 启动/恢复；`SessionEnd` 风格事件 → 结束。
  - 提示词文本、工具调用、`input-messages` 与 `last-assistant-message` 按构造即被忽略；语义字段仅来自显式的 `--objective` / `mypulse session update` 上报或受支持的接口字段，否则看板显示“未上报”。
- 发生 MyPulse 自身故障时，智能体 hooks 始终以 0 退出，绝不破坏宿主工具（调试时可设置 `MYPULSE_HOOK_STRICT=1`）。
- 超过 `session.stale_seconds`（默认 30 分钟）没有上报的会话，会由守护进程的清理任务置为 `stale`；快照同样会令缺失的开放会话过期。
- MyPulse 不调用任何 LLM API，因此没有 token 成本。

## Consequences / 影响

- Adding a harness means adding one adapter and unit tests; the protocol is
  unchanged.
- The dashboard honestly shows `objective not reported` for agents that cannot
  supply semantics without extra user configuration.

- 接入新的宿主工具只需新增一个适配器及相应单元测试，协议保持不变。
- 对于无法在不做额外用户配置的情况下提供语义信息的智能体，看板会如实显示“未上报目标”。
