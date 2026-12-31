# Client onboarding guide / 客户端接入指南

## Requirements / 环境要求

- macOS or Linux (Windows is not implemented in v0.1).
- `git` on `PATH` (the client shells out to the official Git CLI).
- Rust toolchain to build from source (`cargo build --release`), or use the
  release archive produced by CI (`mypulse`, `mypulse-daemon`, `mypulse-server`).
- A MyPulse server URL and a **one-time enrollment token** from your server
  operator (`mypulse-server member add` / `token create`). Each token registers
  one device; ask for another token for a second machine.

- macOS 或 Linux（v0.1 尚未实现 Windows 支持）。
- `PATH` 中可用的 `git`（客户端通过调用官方 Git CLI 工作）。
- 从源码构建需要 Rust 工具链（`cargo build --release`），也可使用 CI 产出的发布包（`mypulse`、`mypulse-daemon`、`mypulse-server`）。
- 一个 MyPulse 服务端地址，以及从服务端管理员处获取的**一次性注册令牌**（由 `mypulse-server member add` / `token create` 签发）。每个令牌只能注册一台设备；第二台机器需要另申请令牌。

## 1. Install binaries / 安装二进制

```sh
# From a source checkout:
cargo build --release
scripts/install.sh --prefix "$HOME/.local"      # installs mypulse + mypulse-daemon
export PATH="$HOME/.local/bin:$PATH"
```

Or from the CI release archive: extract and copy `mypulse` and
`mypulse-daemon` into a directory on `PATH`.

或使用 CI 发布包：解压后将 `mypulse` 与 `mypulse-daemon` 复制到 `PATH` 中的某个目录。

## 2. Initialize / 初始化

```sh
mypulse init --server https://pulse.example.com --token "$ENROLLMENT_TOKEN"
# or, when the server has GitHub OAuth configured:
mypulse init --server https://pulse.example.com --no-login
mypulse login            # opens the browser for GitHub sign-in
```

On a fresh install `init` also sets `sharing.default_visibility = private`: every
newly discovered repository stays on this device (no events uploaded) until you
share it. When run interactively it lists how many git repositories were found
and asks once whether to share them all; non-interactive runs default to
private unless `--share-all` is passed (use `--yes --share-all` in automation).

全新安装时，`init` 还会设置 `sharing.default_visibility = private`：每个新发现的仓库都只保留在本设备上（不上传任何事件），直到你主动共享。交互式运行时会列出发现的 Git 仓库数量，并询问一次是否全部共享；非交互式运行默认全部私有，除非传入 `--share-all`（自动化场景请使用 `--yes --share-all`）。

`init` enables home-directory auto-scan (`discovery.auto_scan_home = true`):
the daemon walks your home directory with a bounded budget (depth 6, 50k
directories, 2 s soft limit) and finds every git repository — no folder names
need to be configured. Hidden directories, `node_modules`/`target`-style
excludes, `CACHEDIR.TAG` directories and system/TCC-protected folders
(`Library`, `Applications`, `Music`, `Movies`, `Pictures`, `Public`,
`Desktop`, `Documents`, `Downloads`) are skipped. `init` then writes
`config.toml`, creates the local SQLite database and registers this device
(storing the device credential in the macOS Keychain / Linux Secret Service,
or a 0600 file fallback). It never stores credentials in `config.toml` and
never prints the device token.

`init` 会启用家目录自动扫描（`discovery.auto_scan_home = true`）：守护进程在有限预算内遍历家目录（深度 6、最多 5 万个目录、2 秒软上限），自动找到所有 Git 仓库，无需配置任何文件夹名称。隐藏目录、`node_modules`/`target` 类排除目录、包含 `CACHEDIR.TAG` 的目录，以及受系统/TCC 保护的目录（`Library`、`Applications`、`Music`、`Movies`、`Pictures`、`Public`、`Desktop`、`Documents`、`Downloads`）会被跳过。随后 `init` 会写入 `config.toml`、创建本地 SQLite 数据库并注册本设备（设备凭据存入 macOS Keychain / Linux Secret Service，或权限 0600 的兜底文件）。它绝不会把凭据写入 `config.toml`，也绝不会打印设备令牌。

Optional extra directories (external drives, or an explicit opt-in to a
skipped folder) and excludes:

可选的额外目录（外置磁盘，或显式启用某个被跳过的文件夹）与排除项：

```sh
mypulse config set discovery.roots /Volumes/Work/projects   # extra explicit roots only
mypulse config set discovery.auto_scan_home false           # opt out of home scan
mypulse config set discovery.max_scan_dirs 50000
mypulse config set discovery.scan_time_budget_ms 2000
mypulse config set discovery.exclude "node_modules,datasets,checkpoints,my-huge-data"
mypulse discover   # see scanned roots and directories visited
mypulse restart    # configuration changes apply after restart
```

When a scan budget is reached, discovery reports `truncated` and skips
repository removal until a complete scan succeeds.

当扫描达到预算上限时，发现结果会报告 `truncated`，并在完成一次完整扫描之前跳过仓库移除处理。

## 3. Run automatically in the background / 后台自动运行

```sh
mypulse install      # macOS: ~/Library/LaunchAgents/dev.mypulse.daemon.plist
                     # Linux: ~/.config/systemd/user/mypulse.service
mypulse status
```

`install` works without administrator rights and starts the daemon immediately.
Prefer running manually? Use `mypulse start`, `mypulse stop`, `mypulse restart`.
Only one daemon can run per user/home (enforced by an exclusive lock file).

`install` 无需管理员权限即可运行，并会立即启动守护进程。如需手动运行，可使用 `mypulse start`、`mypulse stop`、`mypulse restart`。每个用户/主目录只能运行一个守护进程（通过独占锁文件强制保证）。

## 4. Verify / 验证

```sh
mypulse status          # daemon, sync state, pending events, worktrees
mypulse doctor          # config, permissions, credentials, server, git, roots, clock skew
mypulse repositories
mypulse worktrees
```

Open the dashboard URL from your operator (e.g. `https://pulse.example.com/dashboard`).

打开管理员提供的看板地址（例如 `https://pulse.example.com/dashboard`）。

## 5. Report work sessions / 上报工作会话

```sh
cd ~/Projects/my-app
mypulse session start --objective "Implement execution records" --issue "#42"
mypulse session update --step "Implement storage API"
mypulse session block --reason "Waiting for API changes"
mypulse session update --step "Resume after API change"
mypulse test completed --framework cargo --outcome passed --passed 42 --failed 0
mypulse session finish --summary "Implementation completed"
```

- The session is associated with the git worktree containing the current
  directory (and the repository is registered automatically on first use).
- Multiple sessions can run in parallel; use `--session <id>` to target one
  explicitly, otherwise the latest open session for the current worktree is
  used.
- `mypulse sessions --all` lists live and ended sessions.

- 会话会关联到包含当前目录的 Git 工作树（首次使用时会自动注册该仓库）。
- 支持并行运行多个会话；可用 `--session <id>` 显式指定某个会话，否则默认使用当前工作树最近打开的会话。
- `mypulse sessions --all` 会列出进行中与已结束的会话。

### Coding agents / 编码智能体

- **Claude Code**: see [`integrations/claude-code/README.md`](../integrations/claude-code/README.md)
  (`mypulse hook claude-code` wired to hooks).
- **Codex**: see [`integrations/codex/README.md`](../integrations/codex/README.md)
  (`notify = ["mypulse", "hook", "codex"]`).
- **Anything else**: `mypulse hook generic` reads a JSON event from stdin.

- **Claude Code**：见 [`integrations/claude-code/README.md`](../integrations/claude-code/README.md)（将 `mypulse hook claude-code` 接入 hooks）。
- **Codex**：见 [`integrations/codex/README.md`](../integrations/codex/README.md)（`notify = ["mypulse", "hook", "codex"]`）。
- **其他工具**：`mypulse hook generic` 会从标准输入读取一条 JSON 事件。

Agent adapters only observe lifecycle, session id and working directory.
Prompts, tool calls and messages are never uploaded; objective/step remain
"not reported" unless explicitly supplied.

智能体适配器只观测生命周期、会话 ID 和工作目录。提示词、工具调用和消息永远不会被上传；除非显式提供，目标与当前步骤始终保持“未上报”。

### Sharing projects / 共享项目

Repositories are shared with the team by default. Keep a repository private
(no events are uploaded; pending events for it are removed):

仓库默认对团队共享。如需将某个仓库保持私有（不上传事件；该仓库待发送的事件会被移除）：

```sh
mypulse share                       # list repositories and their visibility
mypulse share my-app --private      # private on this device + server visibility (owner only)
mypulse share my-app --team         # share with the team again
mypulse share --all-private         # every discovered repository private
mypulse share --all-team            # share everything
mypulse config set sharing.default_visibility private   # default for new repositories
```

Fresh installs default new repositories to `private`; older config files without
a `[sharing]` section keep the legacy `team` default.

全新安装默认将新仓库设为 `private`；没有 `[sharing]` 段的旧配置文件仍沿用历史上的 `team` 默认值。

Only the repository owner (the member who first reported it) or an admin can
change the server-side visibility; the local switch always applies immediately.

只有仓库所有者（首个上报该仓库的成员）或管理员可以修改服务端的可见性；本地开关始终立即生效。

### AI progress summaries (optional, bring your own API key) / AI 进展摘要（可选，使用自己的 API 密钥）

AI summaries are generated on your device with your own model API key and
uploaded as a `summary.generated` event. The key is stored in a 0600 file in
the MyPulse home (or `MYPULSE_AI_API_KEY`), never in `config.toml` and never
sent to the MyPulse server. Only scrubbed metadata (objective, step, branch,
relative changed-file paths, test outcome) goes to the model provider; the
generated text is scrubbed again before upload.

AI 摘要使用你自己的模型 API 密钥在本设备上生成，并以 `summary.generated` 事件上传。密钥保存在 MyPulse 主目录下权限为 0600 的文件中（或通过 `MYPULSE_AI_API_KEY` 提供），绝不写入 `config.toml`，也绝不发送给 MyPulse 服务端。仅有清洗后的元数据（目标、步骤、分支、相对变更文件路径、测试结果）会发送给模型提供商；生成的文本在上传前还会再清洗一次。

```sh
mypulse ai set-key                # paste the key for ai.provider (anthropic | openai)
mypulse config set ai.provider anthropic   # default; openai = OpenAI-compatible
mypulse ai enable                 # generate a summary when a session finishes
mypulse restart                   # config changes apply after restart
mypulse summary                   # generate a summary now for the latest session
mypulse summaries                 # list shared summaries from the server
mypulse ai status                 # enabled, provider, model, key source
```

## 6. Privacy controls / 隐私控制

```sh
mypulse config get privacy.share_file_paths     # default true (relative paths only)
mypulse config set privacy.share_file_paths false
mypulse config set privacy.share_objectives false
mypulse config set privacy.share_summaries false
mypulse config set discovery.share_outside_roots true   # share linked worktrees outside roots
mypulse restart

mypulse pause    # stop collecting and syncing immediately
mypulse resume   # resume; a fresh snapshot reconciles state
mypulse logout   # revoke this device on the server and delete local credentials
```

Never uploaded: file contents, diffs, absolute paths, environment variables,
tokens, terminal commands, prompts, tool logs, screen/keyboard/mouse data.
Free-form summaries and objectives are scrubbed for secret-like tokens, emails,
URL credentials and absolute paths. Linked worktrees outside your authorized
roots are listed locally but not shared or watched unless `share_outside_roots`
is enabled.

永不上传的内容：文件内容、diff、绝对路径、环境变量、令牌、终端命令、提示词、工具日志、屏幕/键盘/鼠标数据。自由文本的摘要与目标会针对疑似密钥、邮箱、URL 凭据和绝对路径进行清洗。位于授权根目录之外的链接工作树只会在本地列出，除非启用 `share_outside_roots`，否则不会共享也不会监听。

## 7. Troubleshooting quick reference / 故障排查速查

| Symptom | Check |
|---|---|
| `daemon is not running` | `mypulse start`; inspect log path from `mypulse status --json` (`log_path`) |
| Sync `unauthorized` | device was revoked or token rotated: get a new token and `mypulse login --token …` |
| Sync `offline`/`backoff` | `mypulse doctor`, check server URL/proxy/TLS |
| No repositories | `mypulse config get discovery.roots`, `mypulse discover`, `mypulse doctor` |
| Dashboard asks for token | append `?token=<dashboard-token>` or enter it in the prompt |

| 现象 | 排查 |
|---|---|
| 提示 `daemon is not running` | 执行 `mypulse start`；通过 `mypulse status --json` 中的 `log_path` 查看日志 |
| 同步状态为 `unauthorized` | 设备已被吊销或令牌已轮换：获取新令牌后执行 `mypulse login --token …` |
| 同步状态为 `offline`/`backoff` | 执行 `mypulse doctor`，检查服务端地址/代理/TLS |
| 没有发现仓库 | 检查 `mypulse config get discovery.roots`，运行 `mypulse discover`、`mypulse doctor` |
| 看板要求输入令牌 | 在地址后追加 `?token=<dashboard-token>`，或在提示框中输入 |

Full guide: [`docs/troubleshooting.md`](troubleshooting.md).

完整指南：[`docs/troubleshooting.md`](troubleshooting.md)。

## 8. Uninstall / 卸载

```sh
scripts/uninstall.sh            # stops/removes the service and binaries
scripts/uninstall.sh --purge    # also deletes local database, config and logs
```
