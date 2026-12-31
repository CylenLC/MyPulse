# ADR-0004: Privacy by construction / ADR-0004：默认隐私保护（Privacy by construction）

- Status: Accepted / 状态：已采纳
- Date: 2026-12-30 / 日期：2026-12-30

## Context / 背景

MyPulse observes developer machines. It must never become an employee
monitoring tool, leak source code/secrets, or export absolute paths. Privacy
cannot be a later patch on event producers.

MyPulse 会观测开发者机器。它绝不能沦为员工监控工具，不能泄露源代码/密钥，也不能导出绝对路径。隐私不能作为事后补丁加在事件生产方身上。

## Decision / 决策

- **Central filter**: every event body passes through
  `mypulse_core::privacy::filter_body` inside `WorkspaceRuntime::emit` before it
  enters the outbox. Producers cannot bypass it.
- **Never shared**: source code, diffs, absolute paths, environment variables,
  credentials, terminal commands, agent prompt text, tool calls/outputs, full
  agent conversations. Git remote URLs are normalized and credentials stripped
  (`mypulse_protocol::remote`); absolute paths exist only in the local registry.
- **Configurable switches**: `privacy.share_file_paths` (relative paths only,
  validated to reject absolute paths, `..` escapes and drive letters),
  `privacy.share_objectives`, `privacy.share_summaries`.
- **Scrubbing**: free-form objective/step/summary/blocker/test text is redacted
  for known token prefixes (`sk-`, `ghp_`, `AKIA`, `Bearer`, JWT `eyJ`, …),
  `key=value` secrets, URL credentials, email addresses and absolute paths,
  then truncated to `max_summary_chars`.
- **Pause**: `mypulse pause` stops both event collection and syncing; resuming
  sends a fresh snapshot so the server converges without replaying suppressed
  events.
- **Scan authorization**: roots must be explicitly configured (`mypulse init`
  proposes detected defaults and asks for confirmation); filesystem root, the
  home directory itself and its ancestors are refused. Worktrees outside
  authorized roots are recognized locally but shared only when
  `discovery.share_outside_roots = true`.
- **Transport & storage**: device tokens are stored hashed (SHA-256) server
  side; client credentials live in the OS credential store (macOS Keychain /
  Linux Secret Service) or a 0600 file fallback and are never written to config
  or logs. Local IPC socket is 0600 in a 0700 directory with peer-uid checks.
  HTTPS is expected outside loopback; the reference server also supports an
  optional dashboard read token and per-project ACLs.
- **Server ACLs**: restricting a repository limits it to granted members for
  device-authenticated reads and SSE updates; `project_acl` + `project_access`.
- **No surveillance signals**: no keyboard, mouse, screen or app tracking; no
  productivity scoring; online devices and dirty files are presented as distinct
  states, never as "working".

- **统一过滤器**：每个事件体在进入发件箱之前，都会在 `WorkspaceRuntime::emit` 内部经过 `mypulse_core::privacy::filter_body` 处理，生产方无法绕过。
- **永不共享**：源代码、diff、绝对路径、环境变量、凭据、终端命令、智能体提示词文本、工具调用/输出、完整的智能体会话。Git 远端 URL 会被规范化并剥离凭据（`mypulse_protocol::remote`）；绝对路径仅存在于本地注册表。
- **可配置开关**：`privacy.share_file_paths`（仅相对路径，校验并拒绝绝对路径、`..` 越级与盘符）、`privacy.share_objectives`、`privacy.share_summaries`。
- **文本清洗**：自由文本的目标/步骤/摘要/阻塞项/测试信息会针对已知令牌前缀（`sk-`、`ghp_`、`AKIA`、`Bearer`、JWT `eyJ` 等）、`key=value` 密钥、URL 凭据、邮箱地址与绝对路径进行脱敏，随后截断至 `max_summary_chars`。
- **暂停**：`mypulse pause` 同时停止事件采集与同步；恢复时发送一份全新快照，让服务端收敛且不回放被抑制的事件。
- **扫描授权**：根目录必须显式配置（`mypulse init` 会给出检测到的默认值并请求确认）；文件系统根目录、家目录本身及其祖先目录都会被拒绝。授权根目录之外的工作树只在本地识别，仅当 `discovery.share_outside_roots = true` 时才共享。
- **传输与存储**：服务端仅保存设备令牌的哈希（SHA-256）；客户端凭据保存在操作系统凭据库（macOS Keychain / Linux Secret Service）或权限 0600 的兜底文件中，绝不写入配置或日志。本地 IPC socket 权限 0600、所在目录 0700，并校验对端 uid。回环之外要求使用 HTTPS；参考服务端还支持可选的看板只读令牌与按项目 ACL。
- **服务端 ACL**：对仓库设置限制后，设备认证的读取与 SSE 更新仅限被授权成员可见；由 `project_acl` + `project_access` 实现。
- **无监视信号**：不追踪键盘、鼠标、屏幕或应用使用；不做生产力评分；在线设备与存在未提交改动的文件呈现为彼此独立的状态，绝不表述为“正在工作”。

## Consequences / 影响

- Some semantic data is intentionally absent ("objective not reported") instead
  of being inferred or uploaded from prompts.
- Operators must configure `dashboard_token` and HTTPS for non-loopback
  deployments (documented in `docs/deployment.md`).

- 部分语义数据被有意留空（显示“未上报目标”），而不是通过推断或上传提示词来填充。
- 非回环部署时，运维必须配置 `dashboard_token` 与 HTTPS（详见 `docs/deployment.md`）。
