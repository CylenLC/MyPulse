# ADR-0006: Work sessions and coding-agent adapters

- Status: Accepted
- Date: 2026-12-30

## Context

Coding agents differ in hooks and event shapes. MyPulse must show what each
person/agent is working on without uploading conversations, and without
inventing semantics it cannot reliably observe.

## Decision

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

## Consequences

- Adding a harness means adding one adapter and unit tests; the protocol is
  unchanged.
- The dashboard honestly shows `objective not reported` for agents that cannot
  supply semantics without extra user configuration.
