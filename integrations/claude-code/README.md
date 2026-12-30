# Claude Code integration

MyPulse ships a `claude-code` adapter that turns Claude Code hook lifecycle
events into MyPulse work-session events. Only the hook event name, `session_id`
and `cwd` are read. Prompt text, tool inputs/outputs and assistant messages are
**never** parsed, stored or uploaded.

## Setup (project or user settings)

1. Make sure the MyPulse daemon is running (`mypulse status`) and `mypulse` is on `PATH`.
2. Merge the hooks from [`settings.example.json`](settings.example.json) into
   `.claude/settings.json` (project) or `~/.claude/settings.json` (user):

   ```sh
   python3 integrations/claude-code/merge_hooks.py .claude/settings.json
   ```

   The script is idempotent, keeps your existing settings and writes a
   `.bak` backup before modifying the file.
3. Optionally name the objective for a session. Claude Code hooks pass no
   objective by default, so the dashboard shows `objective not reported` until
   you set one explicitly:

   ```sh
   # Use the wrapper command in your hook instead of `mypulse hook claude-code`:
   mypulse hook claude-code --objective "Implement execution records"
   ```

   or send updates from inside the session:

   ```sh
   mypulse session update --step "Write adapter tests"
   ```

## Event mapping

| Claude Code hook    | MyPulse behaviour                                              |
|---------------------|----------------------------------------------------------------|
| `SessionStart`      | `session.started` (objective unknown unless `--objective` given) |
| `UserPromptSubmit`  | heartbeat only (keeps the session from going stale)            |
| `PreToolUse` / `PostToolUse` | heartbeat only (tool names/inputs ignored)            |
| `Notification` / `Stop` / `SubagentStop` / `PreCompact` | heartbeat only |
| `SessionEnd`        | `session.completed`                                            |
| anything else       | ignored (never fails the host agent)                           |

Hooks always exit `0` on MyPulse errors so they never block Claude Code. Set
`MYPULSE_HOOK_STRICT=1` to make failures visible (exit 1) while debugging.

## Notes and verification status

* The adapter consumes the documented hook JSON shape (`hook_event_name`,
  `session_id`, `cwd`). It is covered by unit tests and the end-to-end test
  (`hook claude-code` over stdin against a real daemon).
* Hook *configuration* was not executed inside a live Claude Code CLI session
  in this environment; confirm the hook names for your installed version with
  `/hooks` in Claude Code.
