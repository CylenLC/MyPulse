# Claude Code integration / Claude Code 集成

MyPulse ships a `claude-code` adapter that turns Claude Code hook lifecycle
events into MyPulse work-session events. Only the hook event name, `session_id`
and `cwd` are read. Prompt text, tool inputs/outputs and assistant messages are
**never** parsed, stored or uploaded.

MyPulse 提供 `claude-code` 适配器，用于将 Claude Code 的 hook 生命周期事件转换为 MyPulse 工作会话事件。它只读取 hook 事件名称、`session_id` 和 `cwd`。提示词文本、工具输入/输出以及助手消息**永远不会**被解析、存储或上传。

## Recommended setup (explicit CLI, isolated/testable) / 推荐方式（显式 CLI，可检查/卸载）

```sh
mypulse hooks install claude-code   # merges hooks into $CLAUDE_CONFIG_DIR/settings.json or ~/.claude/settings.json
mypulse hooks status                # read-only; shows managed vs foreign hooks and paths
mypulse hooks uninstall claude-code # removes only MyPulse-managed entries
```

The installer preserves existing settings and foreign hooks, writes a
`.mypulse.bak` backup before changing the file, and refuses malformed JSON. It
installs `SessionStart`, `UserPromptSubmit`, `Stop`, `SessionEnd` and
`Notification` (`permission_prompt`) hooks. Verified live against Claude Code
2.1.358. See [docs/coding-activity.md](../../docs/coding-activity.md) for the
metadata-only fields, observed/inferred state rules and passive
session-registry fallback.

推荐使用显式 CLI：`mypulse hooks install claude-code`、`status`、`uninstall`。安装器会保留原有设置与其他 hooks，写入 `.mypulse.bak` 备份，拒绝覆盖损坏的 JSON；仅安装 `SessionStart`、`UserPromptSubmit`、`Stop`、`SessionEnd` 与 `Notification(permission_prompt)`。已在 Claude Code 2.1.358 上完成真实验证。详见 [docs/coding-activity.md](../../docs/coding-activity.md)。

## Manual setup (project or user settings) / 手动配置（项目级或用户级设置）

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

1. 确认 MyPulse 守护进程正在运行（`mypulse status`），且 `mypulse` 在 `PATH` 中。
2. 将 [`settings.example.json`](settings.example.json) 中的 hooks 合并到 `.claude/settings.json`（项目级）或 `~/.claude/settings.json`（用户级）：

   ```sh
   python3 integrations/claude-code/merge_hooks.py .claude/settings.json
   ```

   该脚本是幂等的，会保留你现有的设置，并在修改文件前生成 `.bak` 备份。
3. 可选：为会话指定目标。Claude Code hooks 默认不传递目标，因此在你显式设置之前，看板会显示“未上报目标”（`objective not reported`）：

   ```sh
   # 在 hook 中使用带参数的命令，而不是裸的 `mypulse hook claude-code`：
   mypulse hook claude-code --objective "Implement execution records"
   ```

   或在会话中发送更新：

   ```sh
   mypulse session update --step "Write adapter tests"
   ```

## Event mapping / 事件映射

| Claude Code hook    | MyPulse behaviour                                              |
|---------------------|----------------------------------------------------------------|
| `SessionStart`      | `session.started` (objective unknown unless `--objective` given) |
| `UserPromptSubmit`  | observed `active` (`hook_prompt_submitted`)                     |
| `Stop` / `StopFailure` / `Interrupt` | observed `idle` (`hook_turn_stopped` / `hook_turn_interrupted`) |
| `Notification` (`permission_prompt`) / `PermissionRequest` | observed `active` with `hook_waiting_for_approval` |
| `PreToolUse` / `PostToolUse` (only if manually added) | observed `active` (`hook_tool_use`); never installed by default |
| `SessionEnd`        | observed `completed` (`hook_session_end`)                       |
| anything else       | ignored (never fails the host agent)                           |

| Claude Code hook | MyPulse 行为 |
|---|---|
| `SessionStart` | 发出 `session.started`（除非传入 `--objective`，否则目标为未知） |
| `UserPromptSubmit` | 观测到 `active`（`hook_prompt_submitted`） |
| `Stop` / `StopFailure` / `Interrupt` | 观测到 `idle`（`hook_turn_stopped` / `hook_turn_interrupted`） |
| `Notification`（`permission_prompt`）/ `PermissionRequest` | 观测到 `active`，原因 `hook_waiting_for_approval` |
| `PreToolUse` / `PostToolUse`（仅在用户手动添加时） | 观测到 `active`（`hook_tool_use`）；默认安装器不安装 |
| `SessionEnd` | 观测到 `completed`（`hook_session_end`） |
| 其他任何事件 | 忽略（绝不导致宿主智能体失败） |

Hooks always exit `0` on MyPulse errors so they never block Claude Code. Set
`MYPULSE_HOOK_STRICT=1` to make failures visible (exit 1) while debugging.

出现 MyPulse 错误时，hooks 始终以 `0` 退出，从而绝不阻塞 Claude Code。调试时可设置 `MYPULSE_HOOK_STRICT=1` 让失败显式暴露（退出码 1）。

## Notes and verification status / 说明与验证情况

* The adapter consumes the documented hook JSON shape (`hook_event_name`,
  `session_id`, `cwd`). It is covered by unit tests and the end-to-end test
  (`hook claude-code` over stdin against a real daemon).
* Hook *configuration* was not executed inside a live Claude Code CLI session
  in this environment; confirm the hook names for your installed version with
  `/hooks` in Claude Code.

* 适配器消费文档所述的 hook JSON 结构（`hook_event_name`、`session_id`、`cwd`），已有单元测试和端到端测试覆盖（通过 stdin 将 `hook claude-code` 发给真实守护进程）。
* 当前环境未在真实运行的 Claude Code CLI 会话中执行过 hook *配置*；请在 Claude Code 中用 `/hooks` 确认你所安装版本支持的 hook 名称。
