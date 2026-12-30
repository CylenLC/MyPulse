# Codex integration

MyPulse ships a `codex` adapter. Codex `notify` invocations append a JSON
payload as the final argv element, e.g.:

```json
{"type":"agent-turn-complete","thread-id":"...","turn-id":"...","cwd":"/path/to/repo",
 "input-messages":["..."],"last-assistant-message":"..."}
```

## Setup

Add to `~/.codex/config.toml` (see [`config.example.toml`](config.example.toml)):

```toml
notify = ["mypulse", "hook", "codex"]
```

Create a MyPulse session per thread lazily: the first `agent-turn-complete`
notification for a `thread-id` starts a session bound to the repository of
`cwd`; later notifications for the same thread resume it (heartbeat) without
emitting duplicate `session.started` events.

## Event mapping

| Codex payload / hook name | MyPulse behaviour |
|---|---|
| `agent-turn-complete`, `SessionStart`, `session.start`, `thread.started` | `session.started` or resume/heartbeat |
| `SessionEnd`, `session.end`, `session.finish`, `agent-turn-failed` | `session.completed` |
| `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Stop`, `PreCompact`, `heartbeat` | heartbeat only |
| anything else | ignored |

## Privacy

`input-messages`, `last-assistant-message`, prompt text and tool calls are
**never** read by the adapter. The session objective is `unknown` unless you
pass it explicitly:

```toml
notify = ["mypulse", "hook", "codex", "--objective", "Refactor the parser"]
```

(Codex appends its JSON payload after the configured arguments, which the CLI
accepts as the positional payload.)

## Verification status

* The adapter's payload parsing and session lifecycle are covered by unit tests
  and the end-to-end test.
* The exact `notify` payload shape varies between Codex versions; the adapter
  tolerates both the `notify` JSON format and hook-style fields
  (`hook_event_name`, `session_id`, `cwd`). It was not exercised against a live
  Codex installation in this environment. Check your Codex version's notify
  documentation if fields differ; unknown shapes are ignored, never uploaded.
