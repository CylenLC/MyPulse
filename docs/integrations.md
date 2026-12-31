# Coding-agent & tool integrations / 编码智能体与工具集成

All integrations funnel through the local daemon's IPC. An agent never opens
its own remote connection, and prompts, tool calls, tool outputs and assistant
messages are never read or uploaded.

所有集成都经由本地守护进程的 IPC 处理。智能体从不自行建立远端连接，提示词、工具调用、工具输出和助手消息也绝不会被读取或上传。

| Harness | Adapter | Mechanism | Files |
|---|---|---|---|
| Claude Code | `claude-code` | Official hooks installed explicitly via `mypulse hooks install claude-code` (merged into `settings.json`, backup kept); hook JSON on stdin; passive `sessions/*.json` metadata observer as inferred fallback | [`integrations/claude-code/`](../integrations/claude-code/) |
| Codex | `codex` | Official hooks installed explicitly via `mypulse hooks install codex` into `$CODEX_HOME/hooks.json` (trust via `/hooks`); legacy `notify = ["mypulse", "hook", "codex"]` still accepted; passive rollout `session_meta` metadata observer as inferred fallback | [`integrations/codex/`](../integrations/codex/) |
| Any CLI / tool | `generic` | JSON on stdin or positional argument | [`integrations/generic/`](../integrations/generic/) |
| Human | CLI | `mypulse session …`, `mypulse test …` | see below |

| 宿主工具 | 适配器 | 接入机制 | 文件 |
|---|---|---|---|
| Claude Code | `claude-code` | 通过 `mypulse hooks install claude-code` 显式安装官方 hooks（合并写入 `settings.json` 并保留备份）；hook JSON 通过标准输入传入；另以本地 `sessions/*.json` 元数据观察器作为推断兜底 | [`integrations/claude-code/`](../integrations/claude-code/) |
| Codex | `codex` | 通过 `mypulse hooks install codex` 显式安装官方 hooks 到 `$CODEX_HOME/hooks.json`（需在 `/hooks` 信任）；仍兼容旧版 `notify = ["mypulse", "hook", "codex"]`；另以 rollout `session_meta` 元数据观察器作为推断兜底 | [`integrations/codex/`](../integrations/codex/) |
| 任意 CLI / 工具 | `generic` | 通过标准输入或位置参数传入 JSON | [`integrations/generic/`](../integrations/generic/) |
| 人工操作 | CLI | `mypulse session …`、`mypulse test …` | 见下文 |

## Common behaviour / 通用行为

- Session identity: `agent_key` = `claude-code:<session_id>` or
  `codex:<thread-id>`. The first event creates a MyPulse session bound to the
  git worktree containing `cwd`; later events resume/heartbeat it (no duplicate
  `session.started`).
- AI coding sessions (Claude Code / Codex) are aggregated by the coding layer:
  observed tool hooks take precedence over inferred metadata observers, and
  state is exposed as `coding.activity_state` + `coding.state_evidence`
  (`observed` / `inferred`). They are driven by hooks plus inactivity windows
  and are never expired by the generic stale-session sweeper. See
  [docs/coding-activity.md](coding-activity.md).
- Non-coding sessions with no report for `session.stale_seconds` (default
  1800 s) are marked `stale` by the daemon, covering agents that crash without
  `SessionEnd`.
- Owner semantics: objectives/steps/summaries come only from explicit
  `--objective`, explicit `mypulse session update`, or fields the harness
  actually supplies. Otherwise the dashboard shows "objective not reported".
  MyPulse never fabricates semantic state.
- Hook commands always exit 0 on MyPulse errors to avoid breaking the host
  agent (`MYPULSE_HOOK_STRICT=1` to debug).

- 会话标识：`agent_key` = `claude-code:<session_id>` 或 `codex:<thread-id>`。首个事件会创建一个绑定到包含 `cwd` 的 Git 工作树的 MyPulse 会话；后续事件会恢复该会话或发送心跳（不会重复发出 `session.started`）。
- AI 编程会话（Claude Code / Codex）由 coding 聚合层处理：官方 hooks 观测优先于本地元数据推断，状态以 `coding.activity_state` 与 `coding.state_evidence`（`observed` / `inferred`）表示；由 hooks 与无活动时间窗口驱动，不经过通用 stale 会话清理器。详见 [docs/coding-activity.md](coding-activity.md)。
- 非编程会话超过 `session.stale_seconds`（默认 1800 秒）没有上报时会被守护进程标记为 `stale`，从而覆盖未触发 `SessionEnd` 就崩溃的智能体。
- 语义归属：目标/步骤/摘要只来自显式的 `--objective`、显式的 `mypulse session update`，或宿主工具实际提供的字段。否则看板显示“未上报目标”。MyPulse 绝不编造语义状态。
- 发生 MyPulse 内部错误时，hook 命令始终以 0 退出，以免破坏宿主智能体的运行（调试时可设置 `MYPULSE_HOOK_STRICT=1`）。

## Claude Code example / Claude Code 示例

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

幂等合并配置：

```sh
python3 integrations/claude-code/merge_hooks.py .claude/settings.json
# or set an objective explicitly:
python3 integrations/claude-code/merge_hooks.py .claude/settings.json --objective "Implement execution records"
```

Then set the step from inside the session when useful:

之后可在会话内按需更新当前步骤：

```sh
mypulse session update --step "Write adapter tests"
```

## Codex example / Codex 示例

```toml
# ~/.codex/config.toml
notify = ["mypulse", "hook", "codex"]
```

Codex appends its notification JSON (`type: "agent-turn-complete"`,
`thread-id`, `turn-id`, `cwd`, `input-messages`, `last-assistant-message`) as
the final argument. The adapter reads only `type`, `thread-id` and `cwd`.

Codex 会把通知 JSON（`type: "agent-turn-complete"`、`thread-id`、`turn-id`、`cwd`、`input-messages`、`last-assistant-message`）作为最后一个参数附加在命令后面。适配器只读取 `type`、`thread-id` 和 `cwd`。

## Generic example / 通用示例

```sh
echo '{"event":"session.start","objective":"Build feature X"}' | mypulse hook generic
echo '{"event":"session.update","step":"Add tests"}' | mypulse hook generic
echo '{"event":"session.block","reason":"Waiting for API changes"}' | mypulse hook generic
echo '{"event":"session.finish","summary":"Implementation completed"}' | mypulse hook generic
```

## Test results / 测试结果

```sh
mypulse test started --framework pytest --target tests/unit
mypulse test completed --framework pytest --target tests/unit \
  --outcome passed --passed 120 --failed 0 --skipped 2 --duration-ms 4200 \
  --summary "unit suite green"
```

`test.completed` is attached to the active session (if any) and its worktree,
shown on the timeline as "Tests passed: 120 passed, 0 failed, 2 skipped" and
as a badge on the member's session.

`test.completed` 会附加到当前活跃会话（如有）及其工作树上，在时间线中显示为“测试通过：120 通过，0 失败，2 跳过”，并在成员会话上显示为徽标。

## Verification status / 验证情况

Unit tests and the end-to-end test exercise the adapters' payload parsing,
translation, session resume, heartbeat, finish, stale expiry and privacy
behaviour through the real CLI and daemon. In addition,
`scripts/verify_coding_activity.py` ran live against the locally installed
**Claude Code 2.1.358** (real model turn via the configured endpoint) and
**Codex CLI 0.159.0** (real binary + real hooks against a local scripted
Responses-compatible endpoint because the local ChatGPT quota was exhausted).
See [docs/coding-activity.md](coding-activity.md) for evidence, boundaries and
the PR #9 compatibility notes.

单元测试和端到端测试已通过真实的 CLI 与守护进程验证了各适配器的负载解析、转换、会话恢复、心跳、结束、过期失效以及隐私行为。此外，`scripts/verify_coding_activity.py` 已对本地真实安装的 **Claude Code 2.1.358**（通过已配置模型端点完成真实回合）与 **Codex CLI 0.159.0**（真实二进制与真实 hooks，模型端点为本地脚本化的 Responses 兼容服务，因本机 ChatGPT 额度耗尽）完成活体验证。证据、边界与 PR #9 兼容性说明见 [docs/coding-activity.md](coding-activity.md)。
