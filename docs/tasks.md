# Task breakdown (dependencies & acceptance criteria) / 任务拆解（依赖关系与验收标准）

Status legend: ✅ done and verified by automated tests or real measurements ·
🟡 partial · ⬜ not implemented. Verification evidence lives in the test suite
(`cargo test --workspace`), `docs/performance-report.md` and `docs/status.md`.

状态图例：✅ 已完成并通过自动化测试或真实测量验证 · 🟡 部分完成 · ⬜ 未实现。验证依据见测试套件（`cargo test --workspace`）、`docs/performance-report.md` 与 `docs/status.md`。

## Phase 0 — Architecture & Protocol / 阶段 0——架构与协议

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P0-1 | Inspect existing dashboard / repo environment | – | Existing MyRuntime checkout located read-only; no files modified; decision recorded | ✅ (MyRuntime not modified; reference server chosen) |
| P0-2 | ADRs for architecture, protocol, outbox, privacy, server, sessions | P0-1 | 6 ADRs merged under `docs/adr/` | ✅ |
| P0-3 | `mypulse-protocol` crate: envelope, 17 event types, models, API types | P0-2 | Typed round-trip tests, wire format matches spec example, unknown types rejected | ✅ (11 unit tests) |
| P0-4 | JSON Schema + fixtures + cross-language checker | P0-3 | `export-schemas --check` clean; 17 fixtures validate in Rust and Python | ✅ |
| P0-5 | Freeze `/api/v1/mypulse/*` contract in `api.rs` + `docs/api.md` | P0-3 | Client & server compile against the same types | ✅ |

| 编号 | 任务 | 依赖 | 验收标准 | 状态 |
|---|---|---|---|---|
| P0-1 | 调研现有看板/仓库环境 | – | 以只读方式定位现有 MyRuntime 检出；不修改任何文件；记录决策 | ✅（未修改 MyRuntime；选定参考服务端方案） |
| P0-2 | 架构、协议、发件箱、隐私、服务端、会话等 ADR | P0-1 | 6 份 ADR 合并入 `docs/adr/` | ✅ |
| P0-3 | `mypulse-protocol` crate：信封、17 种事件类型、模型、API 类型 | P0-2 | 强类型往返测试、线格式与规范示例一致、未知类型被拒绝 | ✅（11 个单元测试） |
| P0-4 | JSON Schema + 样例夹具 + 跨语言校验器 | P0-3 | `export-schemas --check` 无漂移；17 个样例在 Rust 与 Python 中均校验通过 | ✅ |
| P0-5 | 在 `api.rs` 与 `docs/api.md` 中冻结 `/api/v1/mypulse/*` 契约 | P0-3 | 客户端与服务端基于同一套类型编译 | ✅ |

## Phase 1 — Local Workspace Awareness / 阶段 1——本地工作区感知

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P1-1 | Config, paths, privacy filter | P0-3 | Defaults match spec parameters; secret/path scrubbing tests | ✅ |
| P1-2 | Git CLI wrapper (probe, status v2, numstat, worktrees, reflog, stats) | P1-1 | Real-repo tests incl. unborn, detached, ahead/behind, linked worktree | ✅ |
| P1-3 | Discovery engine (roots, excludes, worktree native, clones, submodules, symlinks, unreadable dirs, outside roots) | P1-2 | Real git integration tests for every listed edge case | ✅ |
| P1-4 | SQLite registry + outbox storage | P1-1 | Sequence monotonic across reopen; coalescing; prune rules; lifecycle retention | ✅ |
| P1-5 | Watcher pipeline (notify → filter → debounce → single-flight refresh → diff → events) | P1-2, P1-3, P1-4 | Real filesystem events, burst aggregation, commit/branch detection, linked worktree common-dir watch, new-repo auto discovery | ✅ |
| P1-6 | Worktree/repository reconciliation timers | P1-5 | Add/remove worktree detected, vanished repo removed, missing root retained | ✅ |
| P1-7 | Daemon runtime + IPC + lock + status + doctor | P1-5 | Socket 0600/0700, peer uid, single instance, graceful shutdown, status/doctor JSON | ✅ |
| P1-8 | CLI commands (init/login/logout/start/stop/restart/status/doctor/discover/repositories/worktrees/sessions/config/pause/resume/sync/session/test/hook) | P1-7 | CLI exercised end-to-end in tests | ✅ |
| P1-9 | launchd / systemd user services | P1-7 | Unit/plist generation, install/uninstall without sudo | 🟡 generated & unit-rendered; live `launchctl`/`systemctl --user` install not run in this sandbox |
| P1-10 | Windows platform abstraction | – | Compiles on Windows | ⬜ deferred by spec |

| 编号 | 任务 | 依赖 | 验收标准 | 状态 |
|---|---|---|---|---|
| P1-1 | 配置、路径、隐私过滤器 | P0-3 | 默认值与规范参数一致；密钥/路径清洗测试 | ✅ |
| P1-2 | Git CLI 封装（探测、status v2、numstat、worktree、reflog、统计） | P1-1 | 真实仓库测试，含空仓库、分离 HEAD、ahead/behind、链接工作树 | ✅ |
| P1-3 | 发现引擎（根目录、排除项、原生工作树、克隆、子模块、符号链接、不可读目录、根目录之外） | P1-2 | 针对每个边界场景的真实 Git 集成测试 | ✅ |
| P1-4 | SQLite 注册表 + 发件箱存储 | P1-1 | 重开后序列号保持单调；合并策略；裁剪规则；生命周期事件保留 | ✅ |
| P1-5 | 监听流水线（notify → 过滤 → 防抖 → 单飞刷新 → 差异比较 → 事件） | P1-2、P1-3、P1-4 | 真实文件系统事件、突发聚合、提交/分支检测、链接工作树公共目录监听、新仓库自动发现 | ✅ |
| P1-6 | 工作树/仓库对账定时器 | P1-5 | 能检测新增/移除工作树、移除已消失仓库、保留缺失根目录的仓库 | ✅ |
| P1-7 | 守护进程运行时 + IPC + 锁 + status + doctor | P1-5 | Socket 权限 0600/0700、对端 uid 校验、单实例、优雅关闭、status/doctor JSON 输出 | ✅ |
| P1-8 | CLI 命令（init/login/logout/start/stop/restart/status/doctor/discover/repositories/worktrees/sessions/config/pause/resume/sync/session/test/hook） | P1-7 | 测试中端到端演练全部 CLI 命令 | ✅ |
| P1-9 | launchd / systemd 用户服务 | P1-7 | 生成 unit/plist，无需 sudo 即可安装/卸载 | 🟡 已生成并有单元渲染测试；未在沙箱中执行真实的 `launchctl`/`systemctl --user` 安装 |
| P1-10 | Windows 平台抽象 | – | 可在 Windows 上编译 | ⬜ 规范中延后 |

## Phase 2 — Reliable Synchronization / 阶段 2——可靠同步

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P2-1 | Device credential storage (Keychain / Secret Service / 0600 file) | P1-7 | 0600 permissions, no secrets in config/logs, logout clears | ✅ (file backend tested; keychain/secret-tool wrappers implemented, not exercised in this environment) |
| P2-2 | Registration + device tokens + revocation | P0-5 | Single-use enrollment, token rotation, 401 after revoke, 403 cross-member | ✅ |
| P2-3 | Server SQLite migrations, event store, idempotent batch ingestion | P2-2 | Duplicates/sequence conflicts/device mismatch tests; 0 duplicate rows | ✅ |
| P2-4 | State projection with late-event protection + snapshots | P2-3 | Late events stored but ignored for state; snapshot authoritative; stale sessions | ✅ |
| P2-5 | Sync engine (snapshot, batch, flush window, backoff+jitter, heartbeat, offline, prune) | P1-4, P2-2 | Offline queueing, flush, unauthorized handling, recovery in e2e | ✅ (`sync_faults.rs`: server down/up, SIGKILL with pending events, lost ACK) |
| P2-6 | Read endpoints + SSE hub with replay/resync | P2-4 | Initial state frame, live update, `since`/Last-Event-ID replay, gap→state, ACL filtering | ✅ |
| P2-7 | Load / multi-device verification (20 members / 50 devices) | P2-6 | Duplicate persistence 0; report measured latency/throughput | ✅ (see performance report; scripted single-host load, not a real 20-person team) |

| 编号 | 任务 | 依赖 | 验收标准 | 状态 |
|---|---|---|---|---|
| P2-1 | 设备凭据存储（Keychain / Secret Service / 0600 文件） | P1-7 | 权限 0600，配置/日志中无密钥，登出即清除 | ✅（文件后端已测试；keychain/secret-tool 封装已实现，但当前环境未实际演练） |
| P2-2 | 注册 + 设备令牌 + 吊销 | P0-5 | 一次性注册、令牌轮换、吊销后返回 401、跨成员返回 403 | ✅ |
| P2-3 | 服务端 SQLite 迁移、事件存储、幂等批量入库 | P2-2 | 重复/序列冲突/设备不匹配测试；重复行数为 0 | ✅ |
| P2-4 | 带迟到事件保护的状态投影 + 快照 | P2-3 | 迟到事件入库但不影响状态；快照具权威性；过期会话处理 | ✅ |
| P2-5 | 同步引擎（快照、批次、刷出窗口、退避+抖动、心跳、离线、裁剪） | P1-4、P2-2 | 离线排队、刷出、未授权处理、e2e 中的恢复流程 | ✅（`sync_faults.rs`：服务端停/启、存在待发事件时 SIGKILL、ACK 丢失） |
| P2-6 | 读接口 + 支持回放/重同步的 SSE 中心 | P2-4 | 初始 state 帧、实时更新、`since`/Last-Event-ID 回放、空洞→全量 state、ACL 过滤 | ✅ |
| P2-7 | 负载 / 多设备验证（20 成员 / 50 设备） | P2-6 | 重复持久化为 0；报告实测延迟/吞吐 | ✅（见性能报告；为脚本化单机压测，并非 20 人真实团队） |

## Phase 3 — Work Session Awareness / 阶段 3——工作会话感知

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P3-1 | Session Manager (start/update/block/finish, parallel sessions, auto workspace, stale sweeper) | P1-8 | Lifecycle events, parallel sessions, stale expiry, pause behaviour tests | ✅ |
| P3-2 | CLI `mypulse session …` + `mypulse test …` | P3-1 | Commands work from real repo dirs; e2e coverage | ✅ |
| P3-3 | Generic IPC/hook adapter | P3-1 | event mapping tests | ✅ |
| P3-4 | Claude Code adapter + hook config & merge script | P3-1 | Unit + e2e stdin hook; prompt text never uploaded | ✅ (not run inside a live Claude Code process) |
| P3-5 | Codex adapter + notify config | P3-1 | Payload parsing tests incl. ignored message fields; e2e turn events | ✅ (not run inside a live Codex process) |

| 编号 | 任务 | 依赖 | 验收标准 | 状态 |
|---|---|---|---|---|
| P3-1 | 会话管理器（start/update/block/finish、并行会话、自动关联工作区、过期清理） | P1-8 | 生命周期事件、并行会话、过期失效、暂停行为测试 | ✅ |
| P3-2 | CLI `mypulse session …` 与 `mypulse test …` | P3-1 | 命令可在真实仓库目录中工作；有 e2e 覆盖 | ✅ |
| P3-3 | 通用 IPC/hook 适配器 | P3-1 | 事件映射测试 | ✅ |
| P3-4 | Claude Code 适配器 + hook 配置与合并脚本 | P3-1 | 单元测试 + e2e stdin hook；提示词文本永不上传 | ✅（未在真实 Claude Code 进程内运行） |
| P3-5 | Codex 适配器 + notify 配置 | P3-1 | 负载解析测试（含被忽略的消息字段）；e2e 回合事件 | ✅（未在真实 Codex 进程内运行） |

## Phase 4 — Team Collaboration / 阶段 4——团队协作

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P4-1 | GitHub webhook verification, dedupe, event mapping, member/repo linking | P2-4 | HMAC tests, 6 event types, duplicates, attribution | ✅ |
| P4-2 | GitHub REST compensation poller | P4-1 | Configured, parses PRs/issues/runs | 🟡 implemented; not exercised against live GitHub API |
| P4-3 | Team Activity dashboard (Members / Projects / Activity, SSE, light/dark, provenance badges) | P2-6 | Served with CSP; assets tested; JS syntax checked; data endpoints e2e-tested | ✅ (no automated browser rendering test) |
| P4-4 | Project ACLs + filtered reads/SSE | P2-3 | Restricted repo hidden from non-granted device tokens & streams | ✅ |
| P4-5 | Potential overlap detection | P2-4, P4-4 | changed files / issue / same & related branch; default branch ignored; labeled potential | ✅ |
| P4-6 | Real two-member end-to-end scenario | P1–P4 | Two homes/daemons, real repos & worktrees, CLI + hooks, watcher, overlap, webhook, ACL, SSE, revoke | ✅ (`mypulse-cli/tests/e2e.rs`) |

| 编号 | 任务 | 依赖 | 验收标准 | 状态 |
|---|---|---|---|---|
| P4-1 | GitHub webhook 验签、去重、事件映射、成员/仓库关联 | P2-4 | HMAC 测试、6 种事件类型、重复投递、归属判断 | ✅ |
| P4-2 | GitHub REST 补偿轮询器 | P4-1 | 可配置，能解析 PR/issue/运行记录 | 🟡 已实现；未对真实 GitHub API 演练 |
| P4-3 | 团队动态看板（成员 / 项目 / 活动、SSE、明暗主题、来源徽标） | P2-6 | 带 CSP 提供；静态资源已测试；JS 语法已检查；数据接口有 e2e 测试 | ✅（无自动化浏览器渲染测试） |
| P4-4 | 项目 ACL + 过滤后的读接口/SSE | P2-3 | 受限仓库对未授权设备令牌与流不可见 | ✅ |
| P4-5 | 潜在重叠检测 | P2-4、P4-4 | 变更文件 / issue / 同分支与相关分支；忽略默认分支；仅标记为潜在重叠 | ✅ |
| P4-6 | 双成员真实端到端场景 | P1–P4 | 两个 home/守护进程、真实仓库与工作树、CLI + hooks、监听、重叠、webhook、ACL、SSE、吊销 | ✅（`mypulse-cli/tests/e2e.rs`） |

## Phase 5 — Release Validation / 阶段 5——发布验证

| ID | Task | Depends on | Acceptance criteria | Status |
|---|---|---|---|---|
| P5-1 | Unit + integration + e2e + fault-injection tests | P0–P4 | `cargo test --workspace` green | ✅ (75 tests incl. offline/crash/lost-ACK) |
| P5-2 | Performance measurement harness + report | P2, P3 | Recorded environment, method and real numbers | ✅ (`scripts/perf_measure.sh`, `scripts/load_test.py`, report) |
| P5-3 | CI (fmt, clippy -D warnings, schema check, tests, release matrix, artifacts) | P5-1 | `.github/workflows/ci.yml` | ✅ configured; not executed on GitHub runners from this environment |
| P5-4 | Install/uninstall scripts, example config, docs suite | P1-8 | scripts syntax-checked; docs cover deploy/onboarding/integrations/troubleshooting | ✅ |
| P5-5 | Cross-platform release binaries (macOS + Linux) | P5-3 | Built on CI matrix and attached to tag releases | 🟡 macOS built locally; Linux build only via CI definition (not run here) |
| P5-6 | Security review / live multi-user pilot | all | Two real users on two machines | ⬜ requires real deployment and users |

| 编号 | 任务 | 依赖 | 验收标准 | 状态 |
|---|---|---|---|---|
| P5-1 | 单元 + 集成 + e2e + 故障注入测试 | P0–P4 | `cargo test --workspace` 全部通过 | ✅（75 个测试，含离线/崩溃/ACK 丢失） |
| P5-2 | 性能测量工具 + 报告 | P2、P3 | 记录环境、方法与真实数据 | ✅（`scripts/perf_measure.sh`、`scripts/load_test.py`、性能报告） |
| P5-3 | CI（fmt、clippy -D warnings、Schema 校验、测试、发布矩阵、产物） | P5-1 | `.github/workflows/ci.yml` | ✅ 已配置；当前环境未在 GitHub Runner 上执行 |
| P5-4 | 安装/卸载脚本、示例配置、完整文档 | P1-8 | 脚本通过语法检查；文档覆盖部署/接入/集成/排障 | ✅ |
| P5-5 | 跨平台发布二进制（macOS + Linux） | P5-3 | 在 CI 矩阵中构建并附加到 tag 发布 | 🟡 macOS 已在本地构建；Linux 仅通过 CI 定义构建（此处未运行） |
| P5-6 | 安全评审 / 真实多用户试点 | 全部 | 两名真实用户在两台机器上使用 | ⬜ 需要真实部署与用户 |
