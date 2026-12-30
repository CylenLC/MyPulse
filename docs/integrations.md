# Coding-agent & tool integrations

All integrations funnel through the local daemon's IPC. An agent never opens
its own remote connection, and prompts, tool calls, tool outputs and assistant
messages are never read or uploaded.

| Harness | Adapter | Mechanism | Files |
|---|---|---|---|
| Claude Code | `claude-code` | Lifecycle hooks configured in `.claude/settings.json`; hook JSON on stdin | [`integrations/claude-code/`](../integrations/claude-code/) |
| Codex | `codex` | `notify = ["mypulse", "hook", "codex"]` in `~/.codex/config.toml` (notification JSON appended to argv; hook-style payloads also accepted) | [`integrations/codex/`](../integrations/codex/) |
| Any CLI / tool | `generic` | JSON on stdin or positional argument | [`integrations/generic/`](../integrations/generic/) |
| Human | CLI | `mypulse session …`, `mypulse test …` | see below |

## Common behaviour

- Session identity: `agent_key` = `claude-code:<session_id>` or
  `codex:<thread-id>`. The first event creates a MyPulse session bound to the
  git worktree containing `cwd`; later events resume/heartbeat it (no duplicate
  `session.started`).
- Sessions with no report for `session.stale_seconds` (default 1800 s) are
  marked `stale` by the daemon, covering agents that crash without `SessionEnd`.
- Owner semantics: objectives/steps/summaries come only from explicit
  `--objective`, explicit `mypulse session update`, or fields the harness
  actually supplies. Otherwise the dashboard shows "objective not reported".
  MyPulse never fabricates semantic state.
- Hook commands always exit 0 on MyPulse errors to avoid breaking the host
  agent (`MYPULSE_HOOK_STRICT=1` to debug).

## Claude Code example

```json
{
  "hooks": {
    "SessionStart": [{"hooks": [{"type": "command", "command": "mypulse hook claude-code"}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "mypulse hook claude-code"}]}],
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "mypulse hook claude-code"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "mypulse hook claude-code"}]}]
  }
}
```

Merge idempotently with:

```sh
python3 integrations/claude-code/merge_hooks.py .claude/settings.json
# or set an objective explicitly:
python3 integrations/claude-code/merge_hooks.py .claude/settings.json --objective "Implement execution records"
```

Then set the step from inside the session when useful:

```sh
mypulse session update --step "Write adapter tests"
```

## Codex example

```toml
# ~/.codex/config.toml
notify = ["mypulse", "hook", "codex"]
```

Codex appends its notification JSON (`type: "agent-turn-complete"`,
`thread-id`, `turn-id`, `cwd`, `input-messages`, `last-assistant-message`) as
the final argument. The adapter reads only `type`, `thread-id` and `cwd`.

## Generic example

```sh
echo '{"event":"session.start","objective":"Build feature X"}' | mypulse hook generic
echo '{"event":"session.update","step":"Add tests"}' | mypulse hook generic
echo '{"event":"session.block","reason":"Waiting for API changes"}' | mypulse hook generic
echo '{"event":"session.finish","summary":"Implementation completed"}' | mypulse hook generic
```

## Test results

```sh
mypulse test started --framework pytest --target tests/unit
mypulse test completed --framework pytest --target tests/unit \
  --outcome passed --passed 120 --failed 0 --skipped 2 --duration-ms 4200 \
  --summary "unit suite green"
```

`test.completed` is attached to the active session (if any) and its worktree,
shown on the timeline as "Tests passed: 120 passed, 0 failed, 2 skipped" and
as a badge on the member's session.

## Verification status

Unit tests and the end-to-end test exercise the adapters' payload parsing,
translation, session resume, heartbeat, finish, stale expiry and privacy
behaviour through the real CLI and daemon. The adapters were **not** run inside
a live Claude Code or Codex process in this environment; confirm hook/notify
configuration against the versions your team uses.
