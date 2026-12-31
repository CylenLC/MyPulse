# Generic CLI / IPC integration / 通用 CLI / IPC 集成

Any tool that can spawn a command can report work-session events through the
generic adapter. It reads a JSON object from stdin (or as the last argument):

任何能够执行命令的工具都可以通过通用适配器上报工作会话事件。它从标准输入（或作为最后一个参数）读取一个 JSON 对象：

```sh
echo '{"event":"session.start","objective":"Build feature X","step":"Write parser"}' \
  | mypulse hook generic
echo '{"event":"session.update","step":"Add tests","summary":"Parser implemented"}' \
  | mypulse hook generic
echo '{"event":"session.block","reason":"Waiting for API changes"}' \
  | mypulse hook generic
echo '{"event":"session.finish","summary":"Implementation completed"}' \
  | mypulse hook generic
```

Fields: `event` (`session.start`, `session.update`, `session.block`,
`session.finish`/`session.complete`, `heartbeat`), optional `session_id`
(MyPulse session id or prefix), `agent_key`, `cwd`, `objective`, `step`,
`summary`, `reason`.

字段：`event`（`session.start`、`session.update`、`session.block`、`session.finish`/`session.complete`、`heartbeat`），可选 `session_id`（MyPulse 会话 ID 或前缀）、`agent_key`、`cwd`、`objective`、`step`、`summary`、`reason`。

## Direct CLI equivalents / 等价的直接 CLI 命令

```sh
mypulse session start --objective "Implement execution records"
mypulse session update --step "Implement storage API"
mypulse session block --reason "Waiting for API changes"
mypulse session finish --summary "Implementation completed"
mypulse test started --framework cargo --target workspace
mypulse test completed --framework cargo --outcome passed --passed 42 --failed 0 --skipped 1
```

All commands run in the current directory by default and are associated with the
git worktree that contains it (the repository is registered automatically on
first use). Use `--session <id>` to address a specific session when several run
in parallel; otherwise the most recently updated open session of the current
worktree is used.

所有命令默认在当前目录运行，并关联到包含该目录的 Git 工作树（首次使用时会自动注册仓库）。当多个会话并行运行时，可用 `--session <id>` 指定目标会话；否则使用当前工作树中最近更新的开放会话。

## Local IPC / 本地 IPC

The CLI and all adapters speak newline-delimited JSON over a Unix domain socket
in the MyPulse home (`daemon.sock`, mode 0600, directory 0700). Only the same
user can connect; see `docs/api.md` for the request/response envelope.

CLI 与所有适配器都通过 MyPulse 主目录下的 Unix 域套接字（`daemon.sock`，权限 0600，所在目录 0700）交换以换行分隔的 JSON。只有同一用户才能连接；请求/响应信封格式见 `docs/api.md`。
