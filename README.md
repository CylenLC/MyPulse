# MyPulse

**Real-time engineering awareness for small teams.** MyPulse shows what each
teammate is working on — repositories, worktrees, branches, uncommitted changes,
work sessions and coding-agent activity — on one shared, push-updated dashboard,
without changing anyone's development workflow and without collecting source
code, diffs, prompts or personal activity.

**面向小型团队的实时工程动态感知工具。** MyPulse 在一块共享的、可推送更新的看板上展示每位成员正在做什么——仓库、工作树（worktree）、分支、未提交改动、工作会话以及编码智能体的活动——既不改变任何人的开发工作流，也不采集源代码、diff、提示词或个人活动。

MyPulse is independent from MyRuntime (it does not schedule or control agents
and does not modify MyRuntime). It is not a project-management system and not
employee monitoring software.

MyPulse 独立于 MyRuntime（它不调度或控制智能体，也不会修改 MyRuntime）。它既不是项目管理系统，也不是员工监控软件。

```text
Developer devices (macOS, Linux)                         Central server
┌──────────────────────────────────────────┐        ┌──────────────────────────────┐
│ mypulse CLI / Claude Code / Codex hooks  │        │ mypulse-server (reference)   │
│        │ local IPC (0600 Unix socket)     │        │  auth · ingestion · store    │
│        ▼                                  │ HTTPS  │  projection · ACL · GitHub   │
│ mypulse-daemon                            │───────▶│  SSE hub · /dashboard        │
│  discovery · watcher · sessions · privacy │  JSON  └──────────────────────────────┘
│  SQLite registry + outbox · sync engine   │  + SSE
└──────────────────────────────────────────┘
```

## Highlights / 核心特性

- **Automatic workspace discovery** — authorized roots, git-native repository
  identity (normalized remote, never directory/branch names), linked worktrees,
  multiple clones, unborn repos, detached HEAD, submodules, symlink-loop and
  permission-error safety, outside-root worktrees recognized but not shared by
  default.
- **自动发现工作区** — 支持授权根目录、基于 Git 的仓库标识（使用规范化后的远端地址，绝不用目录名或分支名）、链接的工作树、同一仓库的多个克隆、尚无提交的仓库、分离头指针（detached HEAD）、子模块、符号链接环路与权限错误的安全处理；根目录之外的工作树会被识别但默认不上报共享。

- **Low-overhead watching** — OS filesystem notifications (`notify`), relevance
  filtering, 2 s debounce, single-flight git refresh, bounded git subprocess
  concurrency and timeouts, state-diff-only events, reconciliation timers and
  overflow recovery.
- **低开销监听** — 使用操作系统文件系统通知（`notify`）、相关性过滤、2 秒防抖、同一工作区单飞（single-flight）Git 刷新、有界并发的 Git 子进程与超时控制、仅上报状态差异事件，并具备对账定时器与溢出恢复能力。

- **Unified work sessions** — human CLI sessions, Claude Code hooks, Codex
  notify, generic stdio adapter; parallel sessions; stale-session expiry; test
  result reporting; honest "objective not reported" instead of invented
  semantics; no LLM calls.
- **统一的工作会话** — 支持人工 CLI 会话、Claude Code hooks、Codex notify 以及通用 stdio 适配器；支持并行会话、过期会话自动失效、测试结果上报；未上报目标时如实显示“未上报目标”而非臆测语义；不调用任何 LLM。

- **Reliable sync** — SQLite outbox, device-monotonic sequences, UUID v7 event
  ids, at-least-once batches with idempotent server ingestion, exponential
  backoff with jitter, offline retention, heartbeats, full snapshots, late-event
  protection and pause/resume.
- **可靠同步** — SQLite 发件箱（outbox）、设备单调递增序列号、UUID v7 事件 ID、至少一次投递的批量上报配合幂等的服务端入库、带抖动的指数退避、离线保留、心跳、全量快照、迟到事件保护以及暂停/恢复。

- **Privacy by construction** — central filter before the outbox; no source
  code, diffs, absolute paths, prompts, tool logs or secrets ever leave the
  device; independent switches for relative file paths, objectives and
  summaries; OS-native credential storage; per-project ACLs.
- **默认隐私保护（Privacy by construction）** — 在进入发件箱之前统一过滤；源代码、diff、绝对路径、提示词、工具日志或密钥永远不会离开设备；相对文件路径、目标描述与摘要各自拥有独立开关；使用操作系统原生凭据存储；支持按项目的 ACL。

- **Team Activity dashboard** — Members / Projects / Activity Timeline views,
  SSE initial state + incremental updates + reconnect replay, light/dark theme,
  explicit provenance badges (`AUTO` / `REPORTED` / `GITHUB`), potential overlap
  hints (never labelled conflicts).
- **团队动态看板（Team Activity）** — 提供成员 / 项目 / 活动时间线三个视图，支持 SSE 初始状态 + 增量更新 + 断线重连回放、明暗主题、明确的数据来源徽标（`AUTO` / `REPORTED` / `GITHUB`）以及潜在重叠提示（绝不标记为冲突）。

- **GitHub integration** — verified, deduplicated webhooks for push, PR, issue,
  PR review, check run and workflow run; optional low-frequency REST polling
  fallback; member ↔ GitHub login linking.
- **GitHub 集成** — 对 push、PR、issue、PR review、check run 和 workflow run 提供带签名校验与去重的 webhook；可选的低频 REST 轮询兜底；支持成员与 GitHub 账号的绑定。

## Repository layout / 仓库结构

```text
crates/
  mypulse-protocol/   Work Event Protocol v1, models, API types, schemas exporter
  mypulse-core/       config, privacy, git, discovery, storage, watcher,
                      session, adapters, auth, sync, ipc, service, daemon
  mypulse-daemon/     background daemon binary
  mypulse-cli/        `mypulse` CLI (+ end-to-end test)
  mypulse-server/     reference server + embedded dashboard (static/)
schemas/v1/           generated JSON Schemas + 17 fixtures
docs/                 ADRs, protocol, API, architecture, deployment, onboarding,
                      integrations, troubleshooting, tasks, performance, status
integrations/         Claude Code hooks, Codex notify, generic stdio adapter
scripts/              install/uninstall, dev-server, perf_measure, load_test
tests/cross_language/ Python validator for protocol fixtures
examples/config.toml  annotated client configuration
```

```text
crates/
  mypulse-protocol/   Work Event Protocol v1、数据模型、API 类型、Schema 导出工具
  mypulse-core/       配置、隐私过滤、git、发现、存储、监听、会话、适配器、认证、同步、IPC、服务、守护进程
  mypulse-daemon/     后台守护进程二进制
  mypulse-cli/        `mypulse` 命令行客户端（含端到端测试）
  mypulse-server/     参考服务端 + 内嵌看板资源（static/）
schemas/v1/           生成的 JSON Schema 与 20 个样例夹具
docs/                 ADR、协议、API、架构、部署、接入、集成、排障、任务、性能、状态文档
integrations/         Claude Code hooks、Codex notify、通用 stdio 适配器
scripts/              安装/卸载、开发服务器、性能测量、压测脚本
tests/cross_language/ 协议样例的 Python 校验器
examples/config.toml  带注释的客户端配置示例
```

## Quick start (local, two “devices”) / 快速开始（本机模拟两台“设备”）

```sh
cargo build --release

# 1. Start the reference server (terminal 1)
MYPULSE_ADMIN_TOKEN=dev-admin ./target/release/mypulse-server serve \
  --bind 127.0.0.1:8787 --db /tmp/mypulse-dev.db --admin-token dev-admin

# 2. Create two members and note their one-time enrollment tokens
./target/release/mypulse-server --db /tmp/mypulse-dev.db member add --name Alice --handle alice --github alice-gh
./target/release/mypulse-server --db /tmp/mypulse-dev.db member add --name Bob   --handle bob   --github bob-gh

# 3. On each “device” (separate --home and MYPULSE_CREDENTIAL_BACKEND=file for a demo)
export MYPULSE_CREDENTIAL_BACKEND=file
./target/release/mypulse --home /tmp/mp-alice init --server http://127.0.0.1:8787 \
  --roots ~/Projects --token <ALICE_TOKEN>
./target/release/mypulse --home /tmp/mp-alice start

./target/release/mypulse --home /tmp/mp-bob init --server http://127.0.0.1:8787 \
  --roots ~/Projects --token <BOB_TOKEN>
./target/release/mypulse --home /tmp/mp-bob start

# 4. Report work and open the dashboard
cd ~/Projects/some-repo
./target/release/mypulse --home /tmp/mp-alice session start --objective "Implement execution records"
# → http://127.0.0.1:8787/dashboard
```

For real machines use `mypulse init` without `--home` (platform data dir) and
`mypulse login`/`mypulse install`; see [docs/client-onboarding.md](docs/client-onboarding.md).
Server deployment and TLS/ACL/GitHub setup: [docs/deployment.md](docs/deployment.md).

在真实机器上使用时，请不带 `--home` 运行 `mypulse init`（使用平台数据目录），并配合 `mypulse login` / `mypulse install`；详见 [docs/client-onboarding.md](docs/client-onboarding.md)。服务端部署以及 TLS/ACL/GitHub 配置见 [docs/deployment.md](docs/deployment.md)。

## Desktop client (macOS, Tauri 2) / 桌面客户端

A native macOS client with a Token Monitor–derived glass design language lives in
`crates/mypulse-desktop` (Tauri 2 + WKWebView, `NSVisualEffectView` HUD material,
native traffic lights, menu-bar tray, first-run onboarding, notifications and
launchd helpers). The agent stays an independent background process; the desktop
never embeds collection and proxies all server traffic (including SSE) through
Rust so the dashboard token never reaches the webview.

- Research & design system: [docs/design/token-monitor-reference.md](docs/design/token-monitor-reference.md) · [docs/design/mypulse-desktop-design-system.md](docs/design/mypulse-desktop-design-system.md)
- Architecture, build & limits: [docs/desktop-client.md](docs/desktop-client.md)
- Verification, screenshots, performance: [docs/desktop-verification.md](docs/desktop-verification.md) · [docs/design/screenshots](docs/design/screenshots) · [comparison](docs/design/comparison/token-monitor-vs-mypulse-dark.png)
- PR #9 (identity migration / device presence) compatibility: [docs/desktop-presence-compatibility.md](docs/desktop-presence-compatibility.md)
- Notices: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)

```bash
# Requirements: macOS 13+, Rust 1.97+ (Tauri 2.13 dependency MSRV), Xcode CLT
cargo +1.97.0 build -p mypulse-desktop
cargo +1.97.0 test -p mypulse-desktop
# Run against the demo team (after scripts/demo-team.sh):
MYPULSE_HOME=$PWD/.demo-team/alice MYPULSE_DESKTOP_DIR=/tmp/mypulse-desktop   MYPULSE_DAEMON_BIN=$PWD/target/release/mypulse-daemon ./target/debug/mypulse-desktop
# Bundle .app / .dmg:
(cd crates/mypulse-desktop && RUSTUP_TOOLCHAIN=1.97.0 npx --yes @tauri-apps/cli@2 build --bundles app,dmg)
```

![Token Monitor × MyPulse](docs/design/comparison/token-monitor-vs-mypulse-dark.png)

## CLI overview / CLI 概览

```text
mypulse init | login | logout | install | uninstall | start | stop | restart
        status | doctor | discover | repositories | worktrees | sessions
        share [<repo> --private|--team]
        ai [status|enable|disable|set-key|clear-key]
        summary [--session ID] | summaries [--repo NAME]
        config [show|path|get|set] | pause | resume
        sync status | sync flush
        session start|update|block|finish
        test started|completed
        hook <claude-code|codex|generic> [JSON]
```

All commands accept `--json`; `mypulse --home DIR` overrides the home directory
(or set `MYPULSE_HOME`). Configuration lives in `config.toml` (see
[`examples/config.toml`](examples/config.toml)); credentials live in the macOS
Keychain, Linux Secret Service, or a 0600 fallback file.

所有命令均支持 `--json`；`mypulse --home DIR` 可覆盖主目录（也可设置环境变量 `MYPULSE_HOME`）。配置保存在 `config.toml`（见 [`examples/config.toml`](examples/config.toml)）；凭据保存在 macOS Keychain、Linux Secret Service，或权限为 0600 的兜底文件中。

## Protocol & API / 协议与 API

- Protocol: [docs/protocol.md](docs/protocol.md), JSON Schemas and fixtures in
  [`schemas/v1/`](schemas/v1), cross-language validator in
  `tests/cross_language/validate_samples.py`.
- HTTP API & SSE: [docs/api.md](docs/api.md), frozen types in
  `crates/mypulse-protocol/src/api.rs`.
- Design decisions: [docs/adr/](docs/adr).

- 协议：[docs/protocol.md](docs/protocol.md)，JSON Schema 与样例夹具位于 [`schemas/v1/`](schemas/v1)，跨语言校验器位于 `tests/cross_language/validate_samples.py`。
- HTTP API 与 SSE：[docs/api.md](docs/api.md)，冻结的数据类型位于 `crates/mypulse-protocol/src/api.rs`。
- 设计决策：[docs/adr/](docs/adr)。

## Testing / 测试

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -q -p mypulse-protocol --bin export-schemas -- schemas/v1 --check
python3 tests/cross_language/validate_samples.py
python3 -m unittest discover -s tests/team_simulator -v   # team simulator (real-binary tests skip if not built)
```

The suite includes real-Git integration tests (discovery, worktrees, watcher,
reconciliation, privacy, sessions, adapters), server API tests (auth,
idempotency, late events, snapshots, ACL, SSE replay, GitHub webhooks,
overlaps) and a full end-to-end test with a real server, two daemons, real
repositories and CLI commands (`crates/mypulse-cli/tests/e2e.rs`).

测试套件包含基于真实 Git 的集成测试（发现、工作树、监听、对账、隐私、会话、适配器）、服务端 API 测试（认证、幂等、迟到事件、快照、ACL、SSE 回放、GitHub webhook、重叠检测），以及使用真实服务端、两个守护进程、真实仓库和 CLI 命令的完整端到端测试（`crates/mypulse-cli/tests/e2e.rs`）。

## Documentation / 文档

- [Architecture](docs/architecture.md) / [架构](docs/architecture.md)
- [Protocol v1](docs/protocol.md) / [协议 v1](docs/protocol.md) · [API reference](docs/api.md) / [API 参考](docs/api.md)
- [Server deployment](docs/deployment.md) / [服务端部署](docs/deployment.md) · [Client onboarding](docs/client-onboarding.md) / [客户端接入](docs/client-onboarding.md)
- [Integrations (Claude Code, Codex, generic)](docs/integrations.md) / [集成（Claude Code、Codex、通用适配器）](docs/integrations.md)
- [Troubleshooting](docs/troubleshooting.md) / [故障排查](docs/troubleshooting.md)
- [Team activity simulator (lightweight dev tool)](docs/team-simulator.md) / [团队活动模拟器（轻量开发工具）](docs/team-simulator.md)
- [Task breakdown](docs/tasks.md) / [任务拆解](docs/tasks.md) · [Performance report](docs/performance-report.md) / [性能报告](docs/performance-report.md) · [Implementation status & known issues](docs/status.md) / [实现状态与已知问题](docs/status.md)
- [ADRs](docs/adr/) / [架构决策记录](docs/adr/)

## Status / 当前状态

v0.1.0 implementation status, verification boundaries and known limitations are
tracked in [docs/status.md](docs/status.md). Measured performance numbers and
their methodology are in [docs/performance-report.md](docs/performance-report.md);
targets are not presented as achieved results.

v0.1.0 的实现状态、验证边界与已知限制记录在 [docs/status.md](docs/status.md)。实测性能数据及其测量方法见 [docs/performance-report.md](docs/performance-report.md)；目标值不会被表述为已达成结果。
