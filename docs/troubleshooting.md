# Troubleshooting / 故障排查

Start with:

先执行：

```sh
mypulse status
mypulse doctor
```

`mypulse doctor` checks config, home permissions, credential backend, git,
every scan root, server reachability, clock skew and whether the server accepts
the device credential. When the daemon is stopped it runs a reduced offline
check. `--json` gives machine-readable output.

`mypulse doctor` 会检查配置、主目录权限、凭据后端、git、每个扫描根目录、服务端可达性、时钟偏差，以及服务端是否接受当前设备凭据。守护进程停止时，它会执行精简版的离线检查。`--json` 输出机器可读结果。

## Daemon / 守护进程

**`another mypulse daemon is already running`**
A daemon already holds `<home>/daemon.lock`. Check `mypulse status`. If it is
wrongly considered running, stop it (`mypulse stop`) or verify no `mypulse
daemon` process exists (`ps aux | grep mypulse`). Do not delete the lock while a
daemon is alive.

**`another mypulse daemon is already running`（已有另一个 mypulse 守护进程在运行）**
已有守护进程持有 `<home>/daemon.lock`。先查看 `mypulse status`。如果它被误判为正在运行，请执行 `mypulse stop`，或确认不存在 `mypulse daemon` 进程（`ps aux | grep mypulse`）。守护进程存活期间切勿删除锁文件。

**`daemon did not start within 15s`**
Read the log; its path is printed by `mypulse status --json` (`log_path`,
default `<home>/daemon.log`) or `mypulse config show`.
- `configuration not found … run mypulse init` — initialize first.
- `address already in use` / stale socket — the lock check precedes socket bind;
  a stale `daemon.sock` is removed automatically when no daemon holds the lock.
- Permission errors on `<home>` — `chmod 700 <home>`.

**`daemon did not start within 15s`（守护进程未在 15 秒内启动）**
请阅读日志；日志路径可通过 `mypulse status --json`（`log_path`，默认为 `<home>/daemon.log`）或 `mypulse config show` 查看。
- 出现 `configuration not found … run mypulse init`——请先执行初始化。
- 出现 `address already in use` 或残留 socket——锁检查先于 socket 绑定；当没有守护进程持有锁时，残留的 `daemon.sock` 会被自动清理。
- `<home>` 权限报错——执行 `chmod 700 <home>`。

**`daemon is not running (cannot connect to …/daemon.sock)`**
Run `mypulse start` or `mypulse install`. The socket is created only by the
daemon; CLI session commands and hooks need it. Hook commands print a warning
and exit 0 instead of failing your agent.

**`daemon is not running (cannot connect to …/daemon.sock)`（守护进程未运行）**
请执行 `mypulse start` 或 `mypulse install`。socket 仅由守护进程创建，CLI 的会话命令和 hooks 都依赖它。Hook 命令只会打印警告并以 0 退出，不会导致你的智能体失败。

**Service does not start after `mypulse install`**
- macOS: `launchctl print gui/$(id -u)/dev.mypulse.daemon`; plist at
  `~/Library/LaunchAgents/dev.mypulse.daemon.plist`; log in
  `~/Library/Application Support/MyPulse/daemon.log`.
- Linux: `systemctl --user status mypulse.service`;
  `journalctl --user -u mypulse.service`; unit at
  `~/.config/systemd/user/mypulse.service`. On servers without a user session
  bus (`systemctl --user` unavailable) use `mypulse start` or a shell profile /
  cron `@reboot mypulse start`.
- Set `MYPULSE_DAEMON_BIN` if the daemon binary is not next to `mypulse`.

**`mypulse install` 之后服务没有启动**
- macOS：`launchctl print gui/$(id -u)/dev.mypulse.daemon`；plist 位于 `~/Library/LaunchAgents/dev.mypulse.daemon.plist`；日志位于 `~/Library/Application Support/MyPulse/daemon.log`。
- Linux：`systemctl --user status mypulse.service`；`journalctl --user -u mypulse.service`；unit 文件位于 `~/.config/systemd/user/mypulse.service`。在没有用户会话总线的服务器上（`systemctl --user` 不可用），请改用 `mypulse start`，或在 shell 配置文件 / cron `@reboot mypulse start` 中启动。
- 若守护进程二进制不在 `mypulse` 同目录下，请设置 `MYPULSE_DAEMON_BIN`。

## Sync & authentication / 同步与认证

**Status shows `Sync: unauthenticated`**
No credentials in the credential store. Run `mypulse login --token <token>`
(ask the operator for a fresh token). After re-login the running daemon reloads
credentials automatically.

**状态显示 `Sync: unauthenticated`**
凭据存储中没有凭据。请执行 `mypulse login --token <token>`（向管理员索取新的令牌）。重新登录后，运行中的守护进程会自动重新加载凭据。

**Status shows `Sync: unauthorized`, last error "device credential rejected"**
The device was revoked (`mypulse-server device revoke`, dashboard admin, or
yours from another machine) or its token was rotated by re-registering the same
device id. Pending events stay queued locally. Get a new enrollment token and
run `mypulse login --token …`: the same device id is re-registered, the token
is rotated, and queued events flush automatically.

**状态显示 `Sync: unauthorized`，最近错误为 “device credential rejected”**
设备已被吊销（通过 `mypulse-server device revoke`、看板管理操作，或你在另一台机器上的操作），或者因重新注册相同设备 ID 而轮换了令牌。待发送事件会保留在本地队列中。请获取新的注册令牌并执行 `mypulse login --token …`：同一设备 ID 会重新注册、令牌被轮换，队列中的事件随后自动刷出。

**Status shows `Sync: backoff` / `offline`**
`mypulse doctor` shows whether `/healthz` is reachable, latency and clock skew.
Check `server.url` in `mypulse config show`, proxy/TLS certificates, firewall.
The client backs off exponentially (1 s → 60 s cap, ±25% jitter) and recovers
automatically. `mypulse sync flush` tries to drain immediately and reports the
remaining queue and last error.

**状态显示 `Sync: backoff` / `offline`**
`mypulse doctor` 会显示 `/healthz` 是否可达、延迟与时钟偏差。请检查 `mypulse config show` 中的 `server.url`、代理/TLS 证书以及防火墙。客户端采用指数退避（1 秒 → 上限 60 秒，±25% 抖动）并会自动恢复。`mypulse sync flush` 会立即尝试清空队列，并报告剩余队列与最近一次错误。

**Events are accepted but not visible**
- Check `mypulse sync status` for `rejected`/`dropped` counters.
- Check whether the device is paused (`mypulse status`).
- Verify the right server: credentials are bound to the server URL they were
  registered with; changing `server.url` requires `mypulse login` again.
- If the repository is restricted (ACL), your device token only sees it when
  granted; the dashboard/admin still sees everything.

**事件已接受但看不到**
- 检查 `mypulse sync status` 中的 `rejected`/`dropped` 计数。
- 检查设备是否处于暂停状态（`mypulse status`）。
- 确认连接的是正确的服务端：凭据与注册时的服务端 URL 绑定；修改 `server.url` 后需要重新执行 `mypulse login`。
- 若仓库设置了 ACL 限制，只有被授权的设备令牌才能看到它；看板/管理员仍可见全部内容。

**Clock skew warnings in doctor**
The server compares nothing security-critical against client time, but
`occurred_at` is used for late-event ordering. Fix NTP if skew exceeds 60 s.

**doctor 报时钟偏差警告**
服务端不会用客户端时间做任何安全关键判断，但 `occurred_at` 用于迟到事件排序。偏差超过 60 秒时请修复 NTP。

## Discovery & watching / 发现与监听

**No repositories listed**
- `mypulse config get discovery.roots`; roots must exist and be readable and
  must not be `/`, `$HOME` or an ancestor of `$HOME`.
- `mypulse discover` runs a scan immediately; `--json` shows `errors` and
  `roots_failed`.
- Excluded directory names (`node_modules`, `.venv`, `datasets`, `outputs`,
  `target`, …) are skipped. Remove an entry from `discovery.exclude` if needed.
- A repository is recognized by a `.git` directory or `.git` file. Submodules
  are intentionally not registered as independent repositories.
- Linked worktrees outside authorized roots are shown by `mypulse worktrees`
  with `[not-shared(outside-roots)]`; enable `discovery.share_outside_roots`.

**没有列出任何仓库**
- 运行 `mypulse config get discovery.roots`；根目录必须存在且可读，且不能是 `/`、`$HOME` 或 `$HOME` 的祖先目录。
- `mypulse discover` 会立即执行扫描；`--json` 会显示 `errors` 与 `roots_failed`。
- 名称命中排除列表的目录（`node_modules`、`.venv`、`datasets`、`outputs`、`target` 等）会被跳过；必要时从 `discovery.exclude` 中移除相应条目。
- 仓库通过 `.git` 目录或 `.git` 文件来识别。子模块有意不注册为独立仓库。
- 位于授权根目录之外的链接工作树会在 `mypulse worktrees` 中显示为 `[not-shared(outside-roots)]`；可启用 `discovery.share_outside_roots`。

**A repository disappeared from the list**
If a root is unreadable/missing (unmounted volume), repos under it are kept
rather than removed. Otherwise deleting/moving a repository out of roots emits
`repository.removed`/`worktree.removed` and deactivates it. Re-creating it and
running `mypulse discover` re-registers it with the same repository identity
(same remote) — workspace ids are new.

**仓库从列表中消失**
如果根目录不可读或不存在（例如卷未挂载），其下的仓库会被保留而不会被移除。否则，将仓库删除或移出根目录会发出 `repository.removed`/`worktree.removed` 并将其停用。重新创建该仓库并执行 `mypulse discover` 后，会以相同的仓库标识（同一远端）重新注册——但工作区 ID 是新的。

**File changes are not detected**
- Watcher requires the worktree to be shared (not outside roots with
  `share_outside_roots = false`).
- Debounce is 2 s by default; bursts are aggregated.
- The watcher ignores `.git/objects`, `.git/logs`, lock files and excluded
  dirs; it watches `.git/HEAD`, `index`, `packed-refs`, `refs/**`, and linked
  worktree metadata.
- macOS may require granting your terminal/`launchd` agent access to
  "Files and Folders"/"Full Disk Access" only for protected directories.
- `mypulse discover` and the 60 s worktree reconciliation are compensating
  paths; check the daemon log for `git state refresh failed` (e.g. git timeout).
- Many repos can hit Linux inotify limits (`fs.inotify.max_user_watches`);
  raise it or reduce `watcher.max_watched_workspaces`.

**检测不到文件变更**
- 监听器要求工作树处于共享状态（根目录之外且 `share_outside_roots = false` 的工作树不会被监听）。
- 默认防抖为 2 秒，突发变更会被合并处理。
- 监听器会忽略 `.git/objects`、`.git/logs`、锁文件以及被排除的目录；它会监听 `.git/HEAD`、`index`、`packed-refs`、`refs/**` 以及链接工作树的元数据。
- 在 macOS 上，仅对受保护目录需要给终端/`launchd` 代理授予“文件与文件夹”或“完全磁盘访问权限”。
- `mypulse discover` 与每 60 秒一次的工作树对账是补偿路径；可在守护进程日志中查找 `git state refresh failed`（例如 git 超时）。
- 仓库数量较多时可能触及 Linux inotify 上限（`fs.inotify.max_user_watches`）；请调高该上限或减少 `watcher.max_watched_workspaces`。

**Large repositories**
Git commands time out after `discovery.git_timeout_seconds` (5 s) and at most
`discovery.max_concurrent_git` (3) run at once. Huge untracked trees only
affect untracked counts; excluded directories are not watched. Raise the
timeout for very large repos if state stops updating.

**大型仓库**
Git 命令超过 `discovery.git_timeout_seconds`（5 秒）会超时，同时最多运行 `discovery.max_concurrent_git`（3）个。大量未跟踪文件只会影响未跟踪计数；被排除的目录不会被监听。若状态停止更新，可为超大仓库调高超时时间。

## Sessions & agent hooks / 会话与智能体 hooks

**`no open session found; run mypulse session start first`**
Session commands without `--session` apply to the newest open session of the
worktree containing the current directory. Start one first, pass `--session
<id|prefix>` or run from inside the right worktree.

**`no open session found; run mypulse session start first`（未找到打开的会话）**
不带 `--session` 的会话命令会作用于当前目录所在工作树中最新打开的会话。请先启动一个会话、传入 `--session <id|prefix>`，或在正确的工作树内执行命令。

**Hook does nothing**
- The daemon must be running; run `mypulse hook <adapter> --event …` manually
  with `MYPULSE_HOOK_STRICT=1` and JSON on stdin to see errors.
- Claude Code: confirm hooks are active with `/hooks`; command must be
  `mypulse hook claude-code` and `mypulse` on the PATH visible to Claude Code
  (GUI-launched apps may not see `~/.local/bin`; use an absolute path).
- Codex: confirm `notify` is supported and configured in your Codex version.
- Unknown hook event names are ignored by design.

**Hook 没有产生任何效果**
- 守护进程必须正在运行；可在设置 `MYPULSE_HOOK_STRICT=1` 的情况下手动执行 `mypulse hook <adapter> --event …` 并通过标准输入传入 JSON 以查看错误。
- Claude Code：用 `/hooks` 确认 hooks 已生效；命令必须是 `mypulse hook claude-code`，且 `mypulse` 位于 Claude Code 可见的 PATH 中（通过图形界面启动的应用可能看不到 `~/.local/bin`，请使用绝对路径）。
- Codex：确认所用 Codex 版本支持并已正确配置 `notify`。
- 未知的 hook 事件名按设计会被忽略。

**A session shows `stale`**
No report for `session.stale_seconds` (default 1800 s). For agents, ensure
heartbeat-producing hooks (e.g. `UserPromptSubmit`, `Stop`) are configured, or
run `mypulse session update` periodically. Adjust `session.stale_seconds`.

**会话显示 `stale`**
超过 `session.stale_seconds`（默认 1800 秒）没有上报。对于智能体，请确保配置了会产生心跳的 hooks（如 `UserPromptSubmit`、`Stop`），或定期执行 `mypulse session update`。也可以调整 `session.stale_seconds`。

**Objective shows "objective not reported"**
Expected when the harness cannot provide semantics: pass `--objective` to the
hook command or report updates via `mypulse session update --objective …`.
MyPulse never derives objectives from prompts.

**目标显示 “objective not reported”（未上报目标）**
当宿主工具无法提供语义信息时这是预期行为：可在 hook 命令中传入 `--objective`，或通过 `mypulse session update --objective …` 上报更新。MyPulse 绝不从提示词推断目标。

## Dashboard / 看板

**Page asks for a token / API returns 401**
The server has `MYPULSE_DASHBOARD_TOKEN` configured. Append
`?token=<dashboard-token>` to `/dashboard` (the page stores it in
sessionStorage) or configure a reverse proxy that injects the token. Device
credentials do not unlock the dashboard.

**页面要求输入令牌 / API 返回 401**
服务端配置了 `MYPULSE_DASHBOARD_TOKEN`。请在 `/dashboard` 后附加 `?token=<dashboard-token>`（页面会把它存入 sessionStorage），或配置一个自动注入令牌的反向代理。设备凭据无法解锁看板。

**Live updates stop / "Reconnecting…"**
The browser EventSource reconnects automatically and sends `Last-Event-ID`.
The server replays missed updates from `stream_log`, or sends a fresh `state`
frame if the cursor is too old. Check reverse-proxy buffering for
`/api/v1/mypulse/stream` and keep HTTP/1.1 with a long read timeout.

**实时更新中断 / 显示“重新连接中…”**
浏览器 EventSource 会自动重连并发送 `Last-Event-ID`。服务端会从 `stream_log` 回放错过的更新；若游标过旧，则发送一帧新的 `state`。请检查反向代理对 `/api/v1/mypulse/stream` 的缓冲设置，并保持 HTTP/1.1 与较长的读超时。

**GitHub data missing**
- Webhook secret must match `MYPULSE_GITHUB_WEBHOOK_SECRET`; invalid signatures
  return 401. Check recent deliveries in GitHub (redeliver with a new delivery
  id if needed — duplicates by id are ignored).
- Repository `owner/name` must match the canonical remote of the local clone
  (case-insensitive).
- Member attribution requires `github_login` on the member.
- The polling fallback needs `MYPULSE_GITHUB_TOKEN` + `MYPULSE_GITHUB_REPOS`.

**缺少 GitHub 数据**
- Webhook 密钥必须与 `MYPULSE_GITHUB_WEBHOOK_SECRET` 一致；签名无效会返回 401。请在 GitHub 中检查最近的投递记录（必要时重新投递；相同 delivery id 的重复投递会被忽略）。
- 仓库的 `owner/name` 必须与本地克隆的规范远端一致（大小写不敏感）。
- 归属到成员需要该成员配置了 `github_login`。
- 轮询兜底需要配置 `MYPULSE_GITHUB_TOKEN` + `MYPULSE_GITHUB_REPOS`。

## Server / 服务端

**`admin API disabled`** — set `MYPULSE_ADMIN_TOKEN` on the server (or use
`mypulse-server` CLI commands on the host).

**`admin API disabled`（管理 API 已禁用）** — 在服务端设置 `MYPULSE_ADMIN_TOKEN`（或在主机上使用 `mypulse-server` CLI 命令）。

**Database locked / busy** — the server allows 5 s busy timeout. Avoid running
long external writes on the same file; use the CLI for admin operations.

**数据库被锁定 / 繁忙** — 服务端的 busy 超时为 5 秒。避免对同一文件执行长时间的外部写入；管理操作请使用 CLI。

**Reset a development server** — stop it, delete the database file, restart;
re-create members and re-login clients (`mypulse login --token …`). Client
outboxes keep pending events and flush after login.

**重置开发环境服务端** — 停止服务、删除数据库文件、重新启动；重新创建成员并让客户端重新登录（`mypulse login --token …`）。客户端发件箱会保留待发送事件，登录后自动刷出。

## Getting diagnostics for a bug report / 为缺陷报告收集诊断信息

```sh
mypulse status --json
mypulse doctor --json
mypulse sync status --json
mypulse config show            # contains no secrets
tail -n 100 "<home>/daemon.log"
```

Do not paste `credentials.json`, enrollment tokens, device tokens or the server
`.env` into bug reports.

请勿将 `credentials.json`、注册令牌、设备令牌或服务端 `.env` 粘贴到缺陷报告中。
