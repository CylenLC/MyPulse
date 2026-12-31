# Codex integration / Codex 集成

## Official hooks (recommended, verified on codex-cli 0.159.0) / 官方 hooks（推荐，已在 0.159.0 验证）

```sh
mypulse hooks install codex   # merges into $CODEX_HOME/hooks.json, preserves foreign hooks, writes .mypulse.bak
mypulse hooks status
mypulse hooks uninstall codex
```

Codex requires non-managed hooks to be trusted: start `codex`, open `/hooks`
and trust the MyPulse hook (or use `--dangerously-bypass-hook-trust` only in
automation). The installer never bypasses trust. Installed events:
`SessionStart`, `UserPromptSubmit`, `Stop`, `SessionEnd`. On top of hooks, a
passive observer reads only the first `session_meta` line of recent
`~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` files to infer activity when
hooks are unavailable. See [docs/coding-activity.md](../../docs/coding-activity.md).

推荐使用官方 hooks：`mypulse hooks install codex`（合并写入 `$CODEX_HOME/hooks.json`，保留其他 hooks，生成 `.mypulse.bak` 备份），随后在 `codex` 中打开 `/hooks` 信任 MyPulse hook（自动化场景才使用 `--dangerously-bypass-hook-trust`）。除 hooks 外，被动观察器仅读取近期 rollout 文件首行 `session_meta` 以在无 hooks 时推断活动状态。

## Legacy notify setup / 旧版 notify 方式

MyPulse ships a `codex` adapter. Codex `notify` invocations append a JSON
payload as the final argv element, e.g.:

MyPulse 提供 `codex` 适配器。Codex 的 `notify` 调用会把一段 JSON 负载作为最后一个 argv 参数附加在命令末尾，例如：

```json
{"type":"agent-turn-complete","thread-id":"...","turn-id":"...","cwd":"/path/to/repo",
 "input-messages":["..."],"last-assistant-message":"..."}
```

## Setup / 配置

Add to `~/.codex/config.toml` (see [`config.example.toml`](config.example.toml)):

在 `~/.codex/config.toml` 中添加（见 [`config.example.toml`](config.example.toml)）：

```toml
notify = ["mypulse", "hook", "codex"]
```

Create a MyPulse session per thread lazily: the first `agent-turn-complete`
notification for a `thread-id` starts a session bound to the repository of
`cwd`; later notifications for the same thread resume it (heartbeat) without
emitting duplicate `session.started` events.

按线程延迟创建 MyPulse 会话：某个 `thread-id` 的首条 `agent-turn-complete` 通知会启动一个绑定到 `cwd` 所在仓库的会话；后续同一线程的通知只会恢复会话（发送心跳），不会重复发出 `session.started`。

## Event mapping / 事件映射

| Codex payload / hook name | MyPulse behaviour |
|---|---|
| `agent-turn-complete`, `SessionStart`, `session.start`, `thread.started` | `session.started` or resume/heartbeat |
| `SessionEnd`, `session.end`, `session.finish` | observed `completed` (`hook_session_end`) |
| `UserPromptSubmit` | observed `active` (`hook_prompt_submitted`) |
| `Stop` / `Interrupt` | observed `idle` (`hook_turn_stopped` / `hook_turn_interrupted`) |
| `agent-turn-complete` (legacy notify) | observed `idle` (`notify_turn_complete`, source `codex.notify`) |
| `agent-turn-failed` (legacy notify) | observed `idle` (`notify_turn_failed`) |
| `PreToolUse` / `PostToolUse` (only if manually added) | observed `active` (`hook_tool_use`) |
| anything else | ignored |

| Codex 负载 / hook 名称 | MyPulse 行为 |
|---|---|
| `agent-turn-complete`、`SessionStart`、`session.start`、`thread.started` | 发出 `session.started`，或恢复会话/发送心跳 |
| `SessionEnd`、`session.end`、`session.finish` | 观测到 `completed`（`hook_session_end`） |
| `UserPromptSubmit` | 观测到 `active`（`hook_prompt_submitted`） |
| `Stop` / `Interrupt` | 观测到 `idle`（`hook_turn_stopped` / `hook_turn_interrupted`） |
| `agent-turn-complete`（旧版 notify） | 观测到 `idle`（`notify_turn_complete`，来源 `codex.notify`） |
| `agent-turn-failed`（旧版 notify） | 观测到 `idle`（`notify_turn_failed`） |
| `PreToolUse` / `PostToolUse`（仅在手动添加时） | 观测到 `active`（`hook_tool_use`） |
| 其他任何内容 | 忽略 |

## Privacy / 隐私

`input-messages`, `last-assistant-message`, prompt text and tool calls are
**never** read by the adapter. The session objective is `unknown` unless you
pass it explicitly:

适配器**永远不会**读取 `input-messages`、`last-assistant-message`、提示词文本与工具调用。除非显式传入，否则会话目标为 `unknown`：

```toml
notify = ["mypulse", "hook", "codex", "--objective", "Refactor the parser"]
```

(Codex appends its JSON payload after the configured arguments, which the CLI
accepts as the positional payload.)

（Codex 会把它的 JSON 负载附加在已配置的参数之后，CLI 会将其作为位置参数负载接收。）

## Verification status / 验证情况

* The adapter's payload parsing and session lifecycle are covered by unit tests
  and the end-to-end test.
* The exact `notify` payload shape varies between Codex versions; the adapter
  tolerates both the `notify` JSON format and hook-style fields
  (`hook_event_name`, `session_id`, `cwd`). It was not exercised against a live
  Codex installation in this environment. Check your Codex version's notify
  documentation if fields differ; unknown shapes are ignored, never uploaded.

* 适配器的负载解析与会话生命周期已有单元测试与端到端测试覆盖。
* `notify` 负载的具体结构在不同 Codex 版本之间可能不同；适配器同时兼容 `notify` JSON 格式与 hook 风格字段（`hook_event_name`、`session_id`、`cwd`）。当前环境未针对真实安装的 Codex 进行演练。若字段有差异，请查阅你所使用 Codex 版本的 notify 文档；未知结构会被忽略，绝不会上传。
