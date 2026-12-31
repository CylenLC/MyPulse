# MyPulse 单机端到端验证与多用户模拟就绪评估报告

**Single-Host End-to-End Verification & Multi-User Simulation Readiness Report**

- 验证日期：2026-12-31（Asia/Shanghai）
- 代码基线：`main` @ `3cae4e6` + 本次验证修复（`crates/mypulse-core/src/discovery.rs`、`crates/mypulse-core/tests/workspace.rs`）
- 验证环境：macOS 27.3.1（Apple Silicon arm64，本机）；release 二进制（`target/release/mypulse`、`mypulse-daemon`、`mypulse-server`）；Python 3.13.12（标准库脚本）；真实 Git 2.54.0
- 隔离方式：所有进程、仓库、凭据、SQLite 数据库、日志均位于临时目录 `/tmp/mypulse-verify-*`；未触碰开发者仓库、用户 MyPulse 主目录或生产数据
- 最终结论：**CONDITIONAL READY（有条件就绪）**

> 后续更新：本报告中的 ISSUE-1、ISSUE-2、ISSUE-4 已在 `fix/identity-presence` 开发线修复，设计、协议/数据库兼容性与回滚说明见 [identity-presence.md](identity-presence.md)；A18b、正常退出即时离线等回归已通过 `verify_e2e.py --phase all`。

---

## English Executive Summary

The core single-host loop — real Git/filesystem activity → agent daemon → work events → outbox sync over HTTP → server SQLite persistence → state projection → SSE/Dashboard — passed 22 of 23 end-to-end checks with real processes, real repositories and real network traffic. The multi-instance probe (Alice + Alice second device, Bob, Charlie) passed 9 of 9 checks: three users and four devices were online simultaneously, local state/DB/socket/logs were fully isolated, Alice and Bob were correctly grouped as the same logical project with distinct workspaces/branches, Charlie's project and Alice's second device were not merged, and stopping/restarting one agent did not affect the others. Performance with shipped defaults was stable: ~12–13 MiB RSS per agent, ~8–10 MiB for the server, <0.1% CPU in the sampled active windows, 0 lost / 0 duplicate events, and ~5.2 s P50 file-change-to-dashboard latency (dominated by the shipped 2 s debounce + 3 s flush window).

One P1 defect was found and left open: changing a repository's Git remote URL at runtime updates the local identity silently but does not emit migration events, leaving the server with a stale project row and an unnamed placeholder project. One P1 defect (linked worktree sorting before its main repository being misclassified as `is_main`) was found and fixed with a regression test. A P2 limitation exists for graceful shutdown (device remains "online" until `offline_timeout`, default 180 s). Result: **CONDITIONAL READY** — start multi-user simulation now for stable remotes, or fix the remote-URL migration (ISSUE-1) first if remote changes are in scope.

---

## 1. 当前实现状态

以当前代码与实际运行结果为准（不假设早期设计已完整实现）：

| 能力 | 状态 | 代码路径 / 说明 |
|---|---|---|
| 架构：每设备本地 daemon + 集中式 Server + 内嵌 Dashboard（无 P2P/Broker/LLM 调用） | 已实现并验证 | `crates/mypulse-daemon`、`crates/mypulse-core/src/daemon.rs`、`crates/mypulse-server/src/{main,routes,views,projection,stream}.rs`、`crates/mypulse-server/static/` |
| 工作事件协议 v1：强类型信封、17 种事件体、`schema_version=1` 冻结、兼容新增 | 已实现并验证 | `crates/mypulse-protocol/src/{events,models,api,remote,time}.rs`；`schemas/v1/`（15 个协议测试通过） |
| 事件版本化机制 | 已实现 | `schema_version: 1`；JSON Schema 由 `export-schemas` 生成并在 CI/测试校验漂移（`crates/mypulse-protocol/tests/schemas.rs`）；破坏性变更需 v2 |
| 设备/成员身份 | 已实现并验证 | 成员由一次性 enrollment token 绑定（`server/src/auth.rs`）；`device_id` 为客户端本地生成 UUID（`core/src/config.rs`、`core/src/auth.rs`）；实名仅来自凭据，不信任事件体 |
| 项目身份 | 已实现（含 1 个 P1 缺陷 ISSUE-1） | 规范化远端 `host/owner/name` → `repository_id=repo_<sha256("mypulse-repository-v1:"+canonical)[:16]>`；无远端仓库使用 `local_<uuid>`（首次生成后本地持久化稳定）；`crates/mypulse-protocol/src/remote.rs`、`core/src/discovery.rs` |
| worktree 身份 | 已实现并验证（本次修复 1 个 P1 缺陷） | `workspace_id = ws_<uuid>`，按工作树路径持久化；同一仓库的多个 clone/worktree 共享 `repository_id`、worktree 独立 `workspace_id`；`core/src/discovery.rs`、`core/src/git.rs` |
| 本地发现 / 监听 / Git 状态 | 已实现并验证 | `core/src/discovery.rs`、`watcher.rs`、`git.rs`（status v2 / numstat / reflog）；防抖默认 2 s，对账 60 s/15 min |
| 隐私过滤 | 已实现并验证 | `core/src/privacy.rs`（统一清洗、相对路径校验、密钥/邮箱/绝对路径脱敏、暂停屏蔽）；仅有本地相对路径与清洗后文本上传 |
| 事件上传 / 持久化 / 离线缓存 | 已实现并验证 | SQLite outbox + 单调序列号（`core/src/storage.rs`）、同步循环/退避/心跳/快照/重连（`core/src/sync.rs`）、服务端幂等入库/事件表/投影（`server/src/projection.rs`、`db.rs`） |
| 状态聚合与实时更新 | 已实现并验证 | `server/src/views.rs`（成员/仓库/worktree/会话/重叠/摘要）、`/api/v1/mypulse/state`、SSE Hub + `stream_log` 回放（`stream.rs`）；Dashboard 原生 JS（`static/app.js`） |
| 工作会话 / Claude Code / Codex / 通用 hook | 已实现并验证（真实 Claude/Codex 进程未运行，仅 stdin/argv 路径） | `core/src/session.rs`、`core/src/adapters/*`、`cli` `session`/`test`/`hook` |
| AI 进度摘要（可选，BYO key） | 已实现，未做真实 LLM 联网验证 | `core/src/summary.rs`、`cli ai/summary/summaries` |
| GitHub Webhook（HMAC、去重、PR/Issue/Review/Push 等） | 已实现并验证（本地签名负载） | `server/src/github.rs`、`routes.rs`；真实 GitHub 投递未做 |
| GitHub REST 轮询兜底 | 部分实现 / 未验证 | `server/src/github.rs` 有实现，本环境无网络凭据，未对 `api.github.com` 实测 |
| 项目 ACL / 私有共享可见性 | 已实现并验证（既有测试 + 本次 A 阶段） | `server/src/acl.rs`、`views.rs`；Dashboard 共享开关（`app.js`） |
| 多实例本地运行（独立 home/配置/DB/socket/锁/日志） | 已实现并验证 | `--home`/`MYPULSE_HOME`（`core/src/config.rs`）；Unix socket `daemon.sock` 与排他锁 `daemon.lock` 均在各自 home 内 |
| Dashboard 中文界面与活动摘要 | 已实现并验证 | `static/index.html`、`static/app.js`；服务端生成摘要 `projection.rs`/`github.rs` 已中文化 |
| launchd / systemd 用户服务安装 | 部分实现 / 未验证 | 仅 unit/plist 渲染有测试；本机未执行真实 `mypulse install`（避免注册真实登录代理） |
| macOS Keychain / Linux Secret Service | 部分实现 / 未验证 | `file-0600` 后端实测；Keychain/secret-tool 封装未在真实环境执行 |
| Linux 构建与运行 | 未验证（仅 macOS 实测） | CI 中定义 Ubuntu job；本次未在 Linux 运行 |
| Windows 客户端 | 未实现（范围外） | 代码 `cfg(unix)` 保护 |
| 服务端数据保留任务 | 未实现（文档给出 SQL） | `docs/status.md`、`docs/deployment.md` |
| 语义级冲突检测（LLM） | 未实现（范围外） | 仅有启发式 `potential_overlap` |

### 1.1 关键身份与数据流（基于代码核对）

- **成员身份**：`POST /api/v1/mypulse/admin/members` 或 `mypulse-server member add` 创建成员与一次性令牌；`device/register` 用令牌换取设备访问令牌（`mpd_…`，服务端只存 SHA-256）。
- **设备身份**：`mypulse init` 在首次注册前生成 `device_id` UUID 存入本地 SQLite `meta`，以后重启保持不变（本次 A12/A15/B8 实测稳定）。
- **项目身份**：`git remote get-url origin` → `normalize_remote_url`（HTTPS/SSH、大小写、`.git` 后缀、凭据统一规范化）→ `repo_<hash>`；无远端/本地路径远端 → 首次生成 `local_<uuid>` 并保存在本地注册表。**绝不以目录名或分支名作为身份**。
- **worktree 身份**：以规范化的本地路径为键生成 `ws_<uuid>`；同一仓库的 clone/worktree 共享 `repository_id`，各自拥有独立 `workspace_id`。
- **数据流**：`真实 Git/文件系统 → watcher(防抖 2s) → git 刷新 → 隐私过滤 → 本地 outbox(SQLite) → 同步循环(flush 3s/重试退避) → HTTP 批量/快照 → 服务端 events 表 + 幂等去重 → 投影表 → views/state + SSE(stream_log) → Dashboard`。

### 1.2 本次验证新增的代码修复

- **FIXED-1（P1）**：链接 worktree 目录名排序在主仓库之前时（如 `aa-wt` 与 `zb-main`），发现引擎把先遍历到的链接 worktree 当成仓库 `toplevel`，导致主仓库与链接 worktree 同时 `is_main=true`、仓库 `main_path` 指向链接 worktree、`repository.discovered` 事件引用错误主工作区。修复：分组时以 `git worktree list` 首项（主 worktree）作为 `toplevel`，`is_main` 直接采用 git 输出；回归测试 `linked_worktree_sorting_before_main_is_not_marked_main`。
- 无其他生产代码改动；脚本、测试、文档变更见第 6 节。

---

## 2. 端到端测试结果

### 2.1 测试方法与环境

- 用真实 `target/release` 二进制启动独立测试 Server（随机本地端口 + 独立 SQLite）与真实 `mypulse` Agent/daemon；通过 `mypulse` CLI 与真实 `git` 命令操作真实仓库。
- 通过 `scripts/verify_e2e.py` 编排，结果写入 `docs/verification/results/*.json`（逐项记录步骤、预期、实际、证据）。
- 为避免测试耗时过长，**仅场景/多用户阶段**使用以下测试参数（非产品默认值，已在结果 JSON 标注）：
  - `watcher.debounce_seconds=2`（保持默认）；`sync.flush_window_seconds=1`（默认 3）；`sync.heartbeat_seconds=2`（默认 60）；客户端/服务端 `offline_timeout=6s`（默认 180s）；
  - `discovery.auto_scan_home=false`（隔离根目录，不做全盘扫描）；`sharing.default_visibility=team`；
  - 性能阶段（第 4 节）**全部使用出厂默认参数**（debounce 2s / flush 3s / heartbeat 60s / offline 180s）。
- 每个场景的证据（事件 ID、状态 JSON、SSE 帧、截图、日志）见 `docs/verification/results/scenario.json`、`docs/verification/results/multi.json`、`docs/verification/screenshots/`、`docs/verification/logs/`。

### 2.2 场景结果汇总（22 PASS / 1 FAIL）

| 场景 | 测试步骤（摘要） | 预期结果 | 实际结果 | 状态 | 证据 / 问题 |
|---|---|---|---|---|---|
| A0 空数据状态 | 无成员/无 Agent 时请求 `/api/v1/mypulse/state` | 空数组、HTTP 200 | members/repos/worktrees/activity 均为 `[]` | PASS | `scenario.json#A0` |
| A1 Agent 首次启动 | `init --token --device-name`→`start`→查 `/devices`、`/members` | 设备绑定 Dave、online、sync ok、device_id 一致 | device_id `01a2cafe-…`，服务端 1 设备 online=true，sync=ok | PASS | A1 evidence |
| A2 项目发现 | 根目录下真实 `demo-repo`/`other-repo`（独立 origin）→等待发现→核对 `repository_id` | 两仓库均发现且 `repository_id=repo_<hash>` | `repo_112a08f015c6d0c7` / `repo_ec24afb4aa097952` 与 SHA-256 期望一致 | PASS | A2 evidence |
| A3 文件创建 | 新建 `src/new_feature.py`（未跟踪）→等待状态 | untracked_files≥1、has_uncommitted=true、产生事件 | untracked=1，`git.workspace_changed` 事件 `01a2cafe-f1df-754b-997b-13021a4bb7b8`，延迟 3.31s | PASS（注：`changed_files` 不含未跟踪文件，见 ISSUE-3） | A3 evidence |
| A4 文件修改/去抖 | 200ms 内 4 次追加 `README.md`→等待→统计窗口事件数 | added_lines 反映最终内容，突发合并、非逐次事件 | added_lines=4，modified=1，changed_files=[README.md]，窗口新增 workspace 事件 1 条（4 次写合并），延迟 2.66s | PASS | A4 evidence |
| A5 文件删除与重命名 | `rm README.md` + `git mv src/lib.rs src/lib_renamed.rs`→等待 | changed_files 含 README.md 与 src/lib_renamed.rs，计数合理，无异常 | changed_files=[README.md, src/lib_renamed.rs]，modified=1 staged=1 untracked=1 deleted=2，worktree 仍在线 | PASS | A5 evidence |
| A6 Git staging | `git add src/new_feature.py`→等待 | staged≥1、untracked 清除、changed_files 含新文件 | staged=1，untracked=0，changed_files=[src/new_feature.py] | PASS | A6 evidence |
| A7 Git commit | `git add -A && git commit`→查 worktree/events/activity | head 更新且干净；`git.commit_created` 含 hash/文件数/增删统计；中文提交摘要 | head=`efed9398…`、clean=true；commit 事件 `01a2caff-2780-7460-be9e-f328221c82d3`（payload 含 commit_hash/files_changed/insertions/deletions）；时间线“提交 efed939（2 个文件，+6 -0）” | PASS | A7 evidence |
| A8 分支创建/切换 | `git checkout -b feat/auth`→等待 | branch=feat/auth，`git.branch_changed`，时间线“切换到分支” | branch=feat/auth；事件 `01a2caff-3311-7122-a2bc-1fc66f5c8ced`；摘要“切换分支：main → feat/auth” | PASS | A8 evidence |
| A9 worktree 创建/切换 | `git worktree add ../demo-repo-wt -b feat/dashboard`；仅在该目录新建文件→对比两个 workspace | 同 `repository_id`、不同 `workspace_id`/分支；改动只影响该 workspace | main ws=`ws_35341e…`、wt ws=`ws_…` 不同，branch=feat/dashboard，wt untracked=1，主工作区状态不变 | PASS（修复 FIXED-1 后） | A9 evidence |
| A10 多项目同时开发+会话 | other-repo 新建文件；在 demo-repo 执行 `session start --objective "验证端到端链路"` | 事件归属正确、不串扰；会话与中文时间线写入 | other 事件均属 `repo_ec24af…`；demo/wt 状态未变；session active；时间线“开始工作：验证端到端链路” | PASS | A10 evidence |
| A10b 会话完成 | `session finish --summary "验证完成"` | completed；时间线“已完成：验证完成” | completed=true，摘要存在 | PASS | A10b evidence |
| A11 空闲 / 正常退出 | 空闲等待心跳推进；`mypulse stop`；检查进程/socket/pid/在线状态 | 心跳推进；进程/socket/pid 清理；超时后 offline | 空闲 online=true 且 last_seen 前进；退出后进程消失、socket/pid 移除；offline 于 6s 超时后生效（退出瞬间仍显示 online，见 ISSUE-2） | PASS（附注 ISSUE-2：P2） | A11 evidence |
| A12 异常退出/重启 | 同 home 启动第二 daemon（锁测试）→`kill -9`→等离线→同 home 重启 | 第二实例被拒；SIGKILL 后离线（残留 socket）；重启自动清理、device_id 不变 | lock 拒绝（“another mypulse daemon is already running”）；离线 6.96s；stale socket 存在；重启成功 0.01s；device_id 一致，服务端仍 1 设备 | PASS | A12 evidence |
| A13 Server 不可用 | 停止 Server→新建文件→查 status 与本地 outbox | 不崩溃；事件留 outbox；状态 backoff/offline + last_error | state=backoff，pending_events=1，outbox 未确认行=1，last_error=`network error: connection failed` | PASS | A13 evidence |
| A14 Server 恢复/补传 | 待发事件存在时 SIGKILL Agent→同 DB/端口重启 Server→重启 Agent | pending 清空、离线改动出现在服务端、事件补传 | pending 1→0，1.12s 清空；other-repo untracked=2 生效；新事件 `01a2caff-c092-7386-ba4b-0e8517222db1` | PASS | A14 evidence |
| A15 Agent 重启/去重 | 对比重启前后 device_id/设备数；检查 events 唯一性 | 身份稳定、无重复成员/设备、无重复 event_id | device_id 不变；服务端 1 设备；重复 event_id=0，总事件 41 | PASS | A15 evidence |
| A16 Server 重启持久化 | 记录 /state 摘要→重启 Server（同 SQLite）→对比 | 游标/成员/仓库/worktree/会话/时间线/事件数完全一致 | identical=true，cursor=46，repos=2，worktrees=3，sessions=1，activity=7，events=41 | PASS | A16 evidence |
| A17 Dashboard 数据链路/刷新 | GET `/dashboard`、`app.js`、`app.css`；连续两次 `/state`；核对数据来源 | 中文页面+SSE；两次 state 一致；数据仅来自本次真实仓库/成员 | html/js/css 200；两次 cursor/activity 游标一致；成员仅 Dave Verify，仓库仅 demo-repo/other-repo（无演示预置数据） | PASS | A17 evidence；`multi_state_snapshot.json` |
| A17b SSE 实时/重连 | 建 SSE 收 `state`；改文件等 `update` 并测延迟；断开后产生 2 处改动，用 `Last-Event-ID` 重连；`since=0` | 首帧 state；update 实时推送；重连仅回放缺失 update；since=0 得新 state | 首帧 state cursor=46；live update id=48 type=git.workspace_changed，延迟 3.09s；重连回放 ids=[50,51,52]、无 state 帧；since=0 返回 state | PASS | A17b evidence |
| A18a 项目身份规则 | 两 clone（HTTPS 大小写不同 / SSH 形式）+链接 worktree +同名不同远端两仓库 +无远端仓库 →独立 Agent 发现 | 两 clone/worktree 同 `repo_<alpha>`、workspace 互异；同名不同远端不合并；无远端 `local_` 前缀 | clone 同 `repo_43dcc9057b9cd537`、3 个 workspace 互异；common 分别为 `repo_922a…`/`repo_5f79…`；local-only=`local_2e5bcd9e…` | PASS（修复 FIXED-1 后） | A18a evidence |
| A18b Git remote 变化 | 初始远端 `acme/old-name`→`git remote set-url origin acme/new-name`→`discover`→触发改动 | 本地/服务端身份整体迁移为新 `repo_<new>`，旧项目移除/更新，dashboard 仅一个新项目 | 本地行变为 `repo_590e1562…`，但 discover 发 0 个事件；服务端保留旧项目 `repo_6f553e6b…`（old-name）并新建无名占位项目 `repo_590e…`（name=`repo_590e…`，canonical_remote=null）；工作区事件挂到新 id | **FAIL** | A18b evidence；**ISSUE-1（P1）** |
| A19 资源清理 | 停止 Erin/Dave 与 Server | socket 全移除、端口关闭 | leftover=[]，health=false | PASS | scenario.json |

### 2.3 关键证据摘要

- SSE 实时帧（A17b，`scenario.json`）：
  `{"cursor":48,"kind":"git","event_type":"git.workspace_changed","repository_id":"repo_112a08f015c6d0c7","workspace_id":"ws_35341e7cd94b41cabdede2a1627ebf19","member_id":"mem_9890f4cb8985"}`，延迟 3.089s（flush=1s 测试参数）。
- 关键事件 ID：文件创建 `01a2cafe-f1df-754b-997b-13021a4bb7b8`、commit `01a2caff-2780-7460-be9e-f328221c82d3`、branch `01a2caff-3311-7122-a2bc-1fc66f5c8ced`、Server 恢复补传 `01a2caff-c092-7386-ba4b-0e8517222db1`。
- 关键页面截图（真实 Dashboard 渲染，多用户验证环境重启后截取）：
  - `docs/verification/screenshots/multi_user_members.png`
  - `docs/verification/screenshots/multi_user_projects.png`（中文界面、潜在重叠提示、三项目、workspace/分支）
  - `docs/verification/screenshots/multi_user_activity.png`
- 网络请求样例（可用 curl 复现）：`GET /healthz`、`POST /api/v1/mypulse/admin/members`、`GET /api/v1/mypulse/state`、`GET /api/v1/mypulse/stream`（`event: state` / `event: update`）、`GET /dashboard`、`/dashboard/app.js`、`/dashboard/app.css`。
- 日志：`docs/verification/logs/server-scenario.log`、`server-multi.log`、`daemon-scenario-dave.log`、`daemon-multi-alice_a1.log`。

---

## 3. 多用户模拟就绪矩阵

### 3.1 多实例要求逐项评估（B 阶段 9/9 PASS）

| 检查项 | 当前支持 | 验证证据 | 阻塞 / 必要修改 |
|---|---|---|---|
| 用户身份（不同实例不同 user/member_id） | 支持 | B1：3 成员 `Alice/Bob/Charlie` 独立 `mem_…`；Alice 两台设备共享同一 `member_id=mem_46ec9960d971` | 无 |
| 设备身份（不同 device_id） | 支持 | B1/B2：4 个设备 ID 全不同（`01a2cb00-5d54…`、`…5d9c…`、`…5e1f…`、`…5e7a…`） | 无 |
| 认证凭证（独立凭证） | 支持 | B2：4 个 home 各自 `credentials.json`；服务端设备令牌哈希独立；无 401/403 | 无 |
| 配置文件（独立 config 路径） | 支持 | `--home` 覆盖；B2：4 个 `config.toml` 路径互异 | 无 |
| 工作目录（独立扫描范围） | 支持 | B2：`local_repos` 分别为 `[alpha]/[alpha-notes]/[alpha]/[beta]`；`auto_scan_home=false` 防止全盘扫描 | 无 |
| 本地数据库（不共享/不污染） | 支持 | B2：`db_path` 4 个不同路径、4 个不同 inode | 无 |
| 缓存目录（独立队列/离线缓存） | 支持 | 每 home 独立 `mypulse.db` outbox；A13/A14 验证离线队列；B7 Bob 停机不影响其余实例 | 无 |
| 日志目录（独立可查） | 支持 | 每 home `daemon.log`；B2 路径互异；证据日志已归档 | 无 |
| 进程锁（不会全局冲突） | 支持 | 锁为 `<home>/daemon.lock`；A12 同 home 第二实例被拒；B1 4 实例并行启动无冲突 | 无 |
| 网络端口（无固定端口冲突） | 支持 | Agent 仅使用各自 home 内 Unix socket `daemon.sock`；B2 `lsof -a -p PID -iTCP -sTCP:LISTEN` 全部为空；仅 Server 绑定一个配置端口 | 无 |
| 身份持久化（重启稳定） | 支持 | A12/A15/B8：重启后 `device_id` 不变，服务端无重复设备/成员 | 无 |
| Headless 运行 | 支持 | 所有 4 个 daemon 均为无界面进程运行通过全部场景 | 无 |
| 进程生命周期（独立启停/清理） | 支持 | B7 停止 Bob 其余三实例继续工作；B9 全部停止后 socket 清理、无存活进程、端口关闭 | 无 |
| Server 多用户支持 | 支持 | B1/B3/B4/B5/B6：3 成员 4 设备、同仓库跨成员共享与隔离正确 | 无 |
| Dashboard 多用户支持 | 支持 | B6 + 截图：3 成员在线、3 项目、4 会话、潜在重叠提示；SSE 实时更新（A17b） | 无 |
| 测试环境隔离 | 支持 | 全部数据位于 `/tmp/mypulse-verify-*`；脚本默认结束后清理；未污染真实仓库/MyPulse 主目录 | 无 |

### 3.2 隐式单实例假设检查

| 潜在假设 | 结论 | 依据 |
|---|---|---|
| 硬编码 HOME 路径或全局配置路径 | 未发现 | `core/src/config.rs` 通过 `--home`/`MYPULSE_HOME` 解析 home，所有文件派生自 home；`MYPULSE_CREDENTIAL_BACKEND=file` 仅影响凭据后端选择 |
| 使用操作系统用户名作为唯一用户身份 | 未发现 | 成员身份由服务端 `members.handle/id` 与凭据确定，与 OS 用户无关；同机可运行多个不同成员实例 |
| 使用机器硬件信息作为不可覆盖设备身份 | 未发现 | `device_id` 为本地生成 UUID，`--device-name` 可覆盖显示名；同机 4 实例设备 ID 各异 |
| 全局共享 SQLite 数据库 | 未发现 | 本地 `mypulse.db` 位于各 home；服务端单 DB 按 `member_id/device_id` 隔离（单机服务端为设计选择） |
| 全局共享 PID 文件或进程锁 | 未发现 | `daemon.pid`/`daemon.lock` 位于各 home；A12/B1 验证 |
| 固定扫描整个用户目录 | 已规避/可配置 | `init` 默认 `auto_scan_home=true`（真实用户便利），但 `config set discovery.auto_scan_home false` + 显式 `--roots` 可完全限定扫描范围；本验证全部禁用自动扫描 |
| 服务端或前端默认只有一个用户 | 未发现 | `/state`、`/members`、Dashboard 均多成员（B1/B6 实测 3 成员 4 设备） |
| 使用项目名称或本地绝对路径作为全局项目唯一标识 | 未发现 | 身份基于规范化远端 hash；同名 `common` 不合并（A18a）；无远端才用随机 `local_<uuid>`；路径不出本地（隐私） |

### 3.3 最小三用户探测结果（B1–B9）

| 验证点 | 结果 | 状态 | 关键证据 |
|---|---|---|---|
| B1 三个用户 + Alice 第二设备同时在线 | 3 成员 online、4 设备 online；Alice 两设备同 member_id | PASS | `multi.json#B1` |
| B2 本地状态/配置/DB/队列/日志/端口隔离 | 4 套路径/inode/设备 ID 互异；loacl_repos 隔离；无 TCP 监听；home 0700/socket 0600 | PASS | `multi.json#B2` |
| B3 Alice/Bob 同一逻辑项目不同开发者 | 共享 `repo_43dcc9057b9cd537`，workspace 不同、分支 feat/auth 与 feat/dashboard | PASS | `multi.json#B3` |
| B4 分支/worktree/事件不混淆 | 4 实例并发改动后 changed_files 精确归属；alice/bob 同 `src/shared.py`、charlie `src/beta.py`、a2 `README.md` | PASS | `multi.json#B4` |
| B5 Charlie 项目不合并；第二设备独立项目 | beta=`repo_de27…`、notes=`repo_6fba…`、alpha=`repo_43dc…` 三者独立；Notes 归属 Alice | PASS | `multi.json#B5` |
| B6 Dashboard 同时展示三用户活动 + 潜在重叠 | 4 会话全部上报且归属正确；alpha 上 Alice/Bob `potential_overlap`（changed_files + related_branch）；页面可访问 | PASS | `multi.json#B6`、`multi_state_snapshot.json`、截图 |
| B7 停止 Bob 不影响其他实例 | Bob 退出；Alice/Charlie/A2 sync=ok 且继续同步新改动；Bob 设备 offline，其余保持 online | PASS | `multi.json#B7` |
| B8 重启 Bob 身份稳定 | device_id 相同；成员仍 3、设备仍 4；Bob branch=feat/dashboard 状态保留 | PASS | `multi.json#B8` |
| B9 多实例停止清理 | 无残留 socket/存活进程，端口关闭 | PASS | `multi.json#B9` |

---

## 4. 性能基线

### 4.1 环境与采样方法

- 机器：Apple M1 Pro / 10 核 / 16 GiB / macOS 27.3.1 arm64；release 二进制；所有进程同机（回环网络，无 TLS）。
- 采样：通过 macOS `libproc`（`proc_pidinfo(PROC_PIDTASKINFO)`）读取每个进程 `resident_size`（RSS）与 `total_user+total_system`（CPU 时间，纳秒）；窗口内每 0.5s 采一次 RSS，CPU% = ΔCPU时间 / 墙钟时间 × 100；`ps` 在沙箱中不可用，故未用 `ps`。
- 负载：**出厂默认参数**（debounce=2s、flush=3s、heartbeat=60s、offline_timeout=180s）；仅设置 `auto_scan_home=false` 与 `sharing.default_visibility=team` 隔离发现范围。
  - 空闲窗口 65s（覆盖一个 60s 心跳周期），期间无文件改动、无会话。
  - 活跃场景：向每个 Agent 的 README.md 追加一行真实文件修改；单 Agent 5 轮（5 次变更）；三 Agent 3 轮并行（9 次变更）。延迟测量：t0=写入文件；文件→Server 状态 = 50ms 轮询 `/api/v1/mypulse/state` 至目标 workspace `changed_files` 含 `README.md` 且 `added_lines` 达到预期；文件→SSE/Dashboard = 已连接 SSE 客户端收到匹配 `workspace_id` 的 `update` 帧的时间（Dashboard 前端在收到 update 后还有 250ms 防抖 + `/state` 拉取，见 `app.js`，该前端渲染环节未在浏览器内计时）。
- 三 Agent 为独立成员/独立 home/独立仓库（每 Agent 1 仓库 1 workspace），同一测试 Server。

### 4.2 单 Agent vs 三 Agent 对比（实测值，2026-12-31）

| 指标 | 单 Agent（1 成员 1 设备） | 三 Agent（3 成员 3 设备） | 说明 |
|---|---|---|---|
| 空闲窗口时长 / 样本 | 65.0s（24 个 RSS 样本/进程） | 65.0s（24 个 RSS 样本/进程） | 每 Agent 恰好发送 1 次默认心跳 |
| Agent 空闲 RSS（平均） | 11.83 MiB（max 14.4 MiB） | 11.90 / 12.74 / 12.08 MiB（max ≈14.5 MiB） | libproc RSS |
| Server 空闲 RSS（平均） | 8.30 MiB | 9.48 MiB | 含 1/3 个设备的空闲连接 |
| Agent 空闲 CPU | 0.0027% | 0.0020% / 0.0022% / 0.0023% | 65s 窗口内接近 0 |
| Server 空闲 CPU | 0.0001% | 0.0002% | 低负载 |
| 空闲同步流量（每 Agent / 65s） | 442 B（1 事件：device.heartbeat） | 每 Agent 442 B（合计 3 事件） | 约 24.5 KB/小时/Agent |
| 空闲服务端 DB 增量 | 32,960 B | 98,880 B | 心跳写入（含 WAL） |
| Agent 活跃 RSS（平均） | 12.71 MiB | 12.57 / 12.56 / 12.62 MiB | 活跃窗口 28.21s / 16.86s |
| Server 活跃 RSS（平均） | 9.49 MiB | 9.77 MiB | |
| Agent 活跃 CPU | 0.0133% | 0.0120% / 0.0125% / 0.0128% | 每 Agent 3–5 次小文件修改 |
| Server 活跃 CPU | 0.0486% | 0.0878% | |
| 文件改动次数（样本数） | 5 | 9 | 全部为真实文件写入 |
| 事件生成/发送 → Server 接收 | 5 → 5 | 9 → 9 | 按 `sync.events_sent` 增量与服务端 `events` 表增行核对 |
| 事件丢失 / 重复持久化 | 0 / 0 | 0 / 0 | 结束时 `pending_events=0`、rejected/expired/capacity dropped 均 0；全表 `event_id` 唯一 |
| 文件→Server 状态延迟（s） | n=5，P50=5.203，P95=5.377，max=5.377 | n=9，P50=5.203，P95=5.284，max=5.284 | 默认 debounce 2s + flush 3s 主导 |
| 文件→SSE update 延迟（s） | n=5，P50=5.162，P95=5.348，max=5.348 | n=9，P50=5.149，P95=5.243，max=5.243 | 比轮询约早 40–130ms |
| 活跃同步流量（总/每事件） | 3,335 B / 3335 B（5 事件，667 B/事件） | 6,003 B / 6003 B（9 事件，667 B/事件） | 按 Agent `sync.bytes_sent` 增量 |
| Agent DB 运行期增量（含 WAL/SHM） | +424,360 B（最终落盘 98,304 B） | 每个 +259,560 B（最终各 98,304 B） | SQLite WAL 运行期波动，退出后 checkpoint 为 ~96KB |
| Server DB 活跃增量（含 WAL） | +238,960 B（最终 794,976 B） | +416,120 B（最终 1,462,416 B） | 含事件、投影、stream_log、WAL |
| 日志大小 | Agent 626 B | 每 Agent 625 B | 无异常报错 |
| 退出后清理 | 无残留 socket/进程，端口关闭 | 无残留 socket/进程，端口关闭 | cleanup 字段全部为空/false |

补充：在场景阶段（debounce=2s、flush=1s 测试参数）实测文件创建→Server 状态 3.31s，文件→SSE 实时帧 3.09s（A17b），与 flush=1s 的预期一致；默认 flush=3s 时 P95 约 5.2–5.4s，略高于 5s 目标（与 `docs/performance-report.md` 结论一致，可用 `mypulse config set sync.flush_window_seconds 2` 降至 ~4.2s）。

### 4.3 资源与轮询健康度观察

- 未见高频无效轮询/重复扫描/事件风暴：每 5/9 次文件修改仅产生 5/9 条工作区事件（防抖合并有效，A4 4 次写仅 1 条事件）；空闲 CPU < 0.003%，内存 ~12–15 MiB/Agent、~8–10 MiB Server，三 Agent 相对单 Agent 近线性增长且无异常攀升。
- 心跳每个 60s 一次/设备（默认），空闲 65s 仅 442 B/Agent；活跃约 667 B/事件；符合预期。
- Agent DB 运行期 WAL 增长较明显（一次活跃窗口 +0.26–0.42 MB），但退出后主库仅 ~96KB；长时运行需依赖 WAL checkpoint/清理策略（当前未做自动 VACUUM/保留清理，属既有设计，可后续观察）。

---

## 5. 问题与修复记录

| 编号 | 优先级 | 标题 | 根因 | 影响 | 修改文件 / 回归测试 | 状态与风险 |
|---|---|---|---|---|---|---|
| FIXED-1 | P1 | 链接 worktree 目录名排序在主仓库前时被误判为主工作区（两者 `is_main=true`、`main_path` 错误） | `discovery.rs` 按 common dir 分组时把“最先遍历到的候选目录”当作 `toplevel`；`is_main` 又用 `idx==0` 或路径等于该 toplevel 判断，导致先遍历到链接 worktree 时全部错位 | 项目身份仍正确聚合，但主/链接工作区标记与 `main_path`、`repository.discovered.workspace_id` 错位；Dashboard 主工作树标签/共享主路径错误 | `crates/mypulse-core/src/discovery.rs`（分组 toplevel 取 `git worktree list` 首项；`is_main=wt.is_main`）；回归测试 `crates/mypulse-core/tests/workspace.rs::linked_worktree_sorting_before_main_is_not_marked_main` | **已修复**；`cargo test -p mypulse-core --test workspace` 15/15 通过；风险低（仅修正判定数据源） |
| ISSUE-1 | P1 | 修改/新增 Git remote 后项目身份迁移不完整：服务端保留旧项目并出现无名占位项目 | 本地 `discovery` 重新计算 `repository_id` 并更新行，但仅 `repo_inserted/removed` 才发 `repository.discovered`；既有 worktree 也不重发 `worktree.discovered`。服务端在收到新 `repository_id` 的工作区事件时通过 `ensure_repository` 建占位行（name=repository_id、canonical_remote=null）；旧 repository 行永不清理 | 运行中改 remote（SSH↔HTTPS 重写不会变 canonical，但改 owner/name 或先本地后加远端会触发）会拆分历史状态，Dashboard 出现旧空项目 + `repo_<hash>` 占位项目，团队/ACL/可见性归属错乱 | 证据 `scenario.json#A18b`：本地 `repo_6f55…`(`old-name`)→`repo_590e…`(`new-name`)，discover `repositories_added=0/removed=0/events_emitted=0`；服务端同时存在 `('repo_6f55…','old-name','github.com/acme/old-name')` 与 `('repo_590e…','repo_590e…',null)`。**建议修复**：discovery 检测 existing.repository_id != 新 id 时按序发 `repository.removed`(旧) + `repository.discovered`(新) + 对全部已有 worktree 重发 `worktree.discovered`(新)；服务端在 `RepositoryDiscovered` 发现同一 `(device_id, local_repository_id)` 迁移时清理无引用的旧 repository 行（`projection.rs`/`views.rs`），并补 API 回归测试 | **开放**；中等风险（需事件顺序/迟到事件语义测试，涉及 `discovery.rs` + 服务端投影/`views.rs`），按任务原则先记录方案不擅自大改 |
| ISSUE-2 | P2 | 优雅 `mypulse stop` 后 Dashboard 仍显示设备在线直至 `offline_timeout` 到期 | 在线状态仅由 `last_seen_at` 与超时判定；daemon 关闭时只清本地 socket/pid，不通知服务端（协议无 device.offline/shutdown 事件，也无 presence 接口） | 正常退出的设备/成员在默认 180s 内仍显示在线，造成“空闲/离线”误读；不影响事件完整性 | 证据 `scenario.json#A11`（退出瞬间 `online=true`，6s 测试超时后转 offline）；`A12` 异常退出同理依赖超时。**建议**：增加可选 `device.shutdown`/`device.presence` 事件或 `POST /devices/{id}/offline` 端点（协议兼容新增），或在 daemon 关闭前尽量 flush 一条“going offline”心跳并让服务端按 `paused/offline` 标记；至少缩短默认超时/前端提示“最后活跃” | **开放**；P2 不阻塞模拟；需协议/服务端小改动与测试 |
| ISSUE-3 | P2 | `changed_files` 仅包含已跟踪改动，新建未跟踪文件只计 `untracked_files`，看板不展示未跟踪文件名 | `core/src/git.rs` status 解析对 `??` 仅 `untracked_files += 1`（既有单元测试断言该行为） | 新建文件场景只能看到数量，无法从相对路径判断具体新文件（影响潜在重叠中的 `changed_files` 提示完整性，但 issue/branch 原因不受影响） | 证据 `scenario.json#A3/A5/A9` 等；数据以 `untracked_files` 表达且 `has_uncommitted_changes=true`。**建议**：产品/隐私确认后，可将未跟踪文件相对路径（受 `privacy.share_file_paths` 控制并同样校验）并入 `changed_files`，或明确写入协议文档 | **开放（设计限制）**；P2，非阻塞 |
| ISSUE-4 | P3 | 服务端 `repositories` 列表永不移除历史 repository 行（即使所有工作区已停用/迁移） | `build_repositories` 遍历全部 `repositories` 表行（`views.rs`）；`RepositoryRemoved` 只反激活 workspace 与删 `repo_local` | 移除仓库或 ISSUE-1 迁移后旧项目以 0 工作区“幽灵项目”留在 Dashboard | 与 ISSUE-1 一并处理更合适（筛选无可归属工作区且无 GitHub 数据的仓库，或迁移时清理）；证据 `A18b` 旧 `old-name` 行残留 | **开放**；P3 体验问题 |

---

## 6. 可复现测试工具

### 6.1 新增/保留文件

| 路径 | 作用 |
|---|---|
| `scripts/verify_e2e.py` | 主验证编排器（仅 Python 标准库）：`--phase scenario|multi|perf|all`、`--output result.json`、`--workdir DIR`、`--no-build`、`--keep`、`--strict`。自动创建隔离临时目录、启动/停止真实 Server/Agent、执行真实 Git 操作与 HTTP/SSE 断言、输出逐项结果 JSON；默认执行完删除临时目录（`--keep` 保留证据）。 |
| `scripts/capture_dashboard.py` | 无头 Chrome（CDP，标准库 WebSocket 客户端）截取 Dashboard 各标签页截图；解决 SSE 长连接导致 `chrome --screenshot` 卡死问题。参数 `--url`、`--out-dir`、`--tabs members,projects,activity`。 |
| `docs/verification/results/scenario.json` | A 阶段逐项结果与证据（状态、事件 ID、state/SSE 片段）。 |
| `docs/verification/results/multi.json` | B 阶段（三用户+第二设备）逐项结果与证据。 |
| `docs/verification/results/perf.json` | C 阶段（单/三 Agent）原始采样、延迟样本、流量、DB、清理数据。 |
| `docs/verification/results/all.json` | `--phase all` 一次完整运行的合并结果（33 PASS / 1 FAIL，与分阶段结果一致）。 |
| `docs/verification/multi_state_snapshot.json` | 三用户验证环境 `/api/v1/mypulse/state` 真实响应快照（脱敏：不含 token）。 |
| `docs/verification/screenshots/*.png` | 三用户验证环境的成员/项目/活动三视图中文界面截图。 |
| `docs/verification/logs/*.log` | Server 与 Agent 运行日志样本。 |
| `crates/mypulse-core/tests/workspace.rs::linked_worktree_sorting_before_main_is_not_marked_main` | FIXED-1 回归测试。 |

### 6.2 一键运行

```sh
# 1) 构建（脚本默认会执行 cargo build --release；已有构建可加 --no-build）
cargo build --release

# 2) 全部阶段（约 5 分钟；自动清理临时环境）
python3 scripts/verify_e2e.py --phase all --output /tmp/mypulse-verify-result.json

# 分阶段运行并保留现场
python3 scripts/verify_e2e.py --phase scenario --no-build --keep --workdir /tmp/mypulse-verify-scen --output /tmp/mypulse-verify-scen/result.json
python3 scripts/verify_e2e.py --phase multi    --no-build --keep --workdir /tmp/mypulse-verify-multi --output /tmp/mypulse-verify-multi/result.json
python3 scripts/verify_e2e.py --phase perf     --no-build --keep --workdir /tmp/mypulse-verify-perf  --output /tmp/mypulse-verify-perf/result.json

# 3) 验证运行期间对真实 Dashboard 截图（Chrome 无头）
python3 scripts/capture_dashboard.py --url http://127.0.0.1:<port>/dashboard \
  --out-dir docs/verification/screenshots --prefix multi_user --tabs members,projects,activity
```

说明：`verify_e2e.py` 的 `scenario`/`multi` 阶段自动设置测试专用时序（`flush_window=1s`、`heartbeat=2s`、`offline_timeout=6s`、`auto_scan_home=false`、`sharing.default_visibility=team`）并在结果 JSON 记录；`perf` 阶段保持出厂默认参数仅隔离扫描根。脚本不触碰工作区外文件，默认结束时杀掉所有子进程并删除临时目录。

---

## 7. 最终就绪结论

### 结论：**CONDITIONAL READY（有条件就绪）**

**判断依据：**

1. **核心单机链路完整可用**：真实 Git 操作（创建/修改/删除/重命名/暂存/提交/分支/worktree/多仓库）经 Agent 感知、事件生成、HTTP 上报、Server 幂等持久化、状态投影到 Dashboard SSE/状态接口，18 个场景需求全部可运行，A 阶段 22/23 项 PASS；空数据、离线、异常、Server 重启、Agent 崩溃与重连补传、刷新一致性均有实测证据。
2. **多实例能力完全满足轻量级多用户模拟**：同一台 macOS 机上同时运行 4 个真实 Agent（Alice 两设备 + Bob + Charlie），各自独立配置/数据库/socket/日志/锁且无固定端口；三成员归属、同项目跨成员识别、不同项目/第二设备不串扰、独立启停与身份持久化 B1–B9 全部 PASS；16 项就绪矩阵全部支持（见 §3）。
3. **性能基线健康**：默认参数下三 Agent 对单 Agent 近线性增长，RSS ~12–15 MiB/Agent、Server ~8–10 MiB，空闲 CPU <0.003%、活跃 CPU <0.1%，0 丢失/0 重复，P95 延迟约 5.24–5.38s（由 2s 防抖 + 3s 刷出窗口决定，与既有性能报告一致；如需 <5s 可将 flush 调为 2s）。
4. **仍有 1 项 P1 缺陷需在对应场景前修复**：ISSUE-1（运行中修改/新增 Git remote 后项目身份迁移不完整，产生旧项目残留 + 无名占位项目）。标准多用户模拟若使用固定远端（常见）可直接开始；若测试脚本会修改 remote URL 或覆盖“先本地仓库后添加远端”的流程，需先完成 ISSUE-1 修复。
5. **其余为不阻塞的 P2/P3 改进**：ISSUE-2（正常退出后设备延迟离线显示，默认 180s）、ISSUE-3（未跟踪文件不进入 changed_files）、ISSUE-4（历史仓库行残留/幽灵项目）。

**剩余阻塞项：** 无阻断核心链路或多实例启动的阻塞项；唯一 P1 前置项为 **ISSUE-1**（若模拟流程包含 remote 变更）。

**建议 Issue 划分与依赖关系：**

| Issue | 优先级 | 内容 | 依赖 | 说明 |
|---|---|---|---|---|
| ISSUE-1 | P1 | remote 变更/新增时的项目身份迁移（客户端事件序列 + 服务端清理旧 repository 行） | 无 | 若多用户模拟涉及 remote 变更则必须先修；改动集中在 `discovery.rs`、`projection.rs`、`views.rs`，需补 `workspace.rs` + `api.rs` 回归测试 |
| ISSUE-2 | P2 | Agent 优雅退出时及时标记离线（新增兼容事件/端点或缩短超时） | 无（可并行） | 影响 Dashboard 在线状态准确性；协议需兼容新增 |
| ISSUE-3 | P2 | 未跟踪文件相对路径是否纳入 `changed_files` | 无（产品/隐私决策） | 与 `privacy.share_file_paths` 开关联动，补 `git.rs`/协议文档测试 |
| ISSUE-4 | P3 | 清理/隐藏无工作区的历史 repository 行 | 建议随 ISSUE-1 一起 | Dashboard 体验 |
| SIM-1 | — | 轻量级多用户 Simulator / 场景编排器 | 仅当包含 remote 变更时依赖 ISSUE-1 | 可直接复用 `scripts/verify_e2e.py` 的进程/API/SSE 辅助与 `--home` 隔离；先支持稳定远端的 Alice/Bob/Charlie 场景 |

**下一阶段开发顺序建议：**

1. 修复 ISSUE-1 并补回归测试（若模拟包含 remote 变更，此项为门禁；否则可与 SIM-1 并行）。
2. 基于本验证的隔离模式（每成员/设备独立 `--home`、独立 roots、`MYPULSE_CREDENTIAL_BACKEND=file`、`auto_scan_home=false`）开发轻量级 Simulator 编排，优先覆盖 B1–B8 场景并加入持续断言（在线数、项目归属、事件无重复/丢失、Dashboard 状态）。
3. 并行推进 ISSUE-2（正常退出离线语义）与 ISSUE-3（未跟踪文件路径）产品决策。
4. 在真实用户会话中验证 `mypulse install`（launchd/systemd）、Keychain/Secret Service、Linux 构建，以及真实 GitHub API / Claude Code / Codex 进程（当前环境未验证项）。
5. 真实多人跨机 HTTPS 小规模试点（2–3 人），核对长时运行 DB/WAL 增长与离线恢复。
