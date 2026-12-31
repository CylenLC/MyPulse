# Implementation status, verification boundaries and known issues / 实现状态、验证边界与已知问题

Version: v0.1.0 (protocol v1). Last updated: 2026-12-31.

版本：v0.1.0（协议 v1）。最后更新：2026-12-31。

This document distinguishes **implemented and verified** (automated tests or
real local measurements), **implemented but not verified in this environment**,
and **not implemented**. Nothing in this repository was validated against a
real team of 20 people or a live GitHub installation. Development line D did run
live verification against the locally installed Claude Code 2.1.358 and Codex
CLI 0.159.0 (see `docs/coding-activity.md`; Codex model backend was a local
scripted endpoint because the local ChatGPT quota was exhausted).

本文档区分三类状态：**已实现并已验证**（自动化测试或本地真实测量）、**已实现但未在当前环境验证**、**未实现**。本仓库中的任何内容都尚未针对 20 人的真实团队或真实运行的 GitHub 环境进行验证；开发线 D 已使用本地真实安装的 Claude Code 2.1.358 与 Codex CLI 0.159.0 完成活体验证（Codex 因本机 ChatGPT 额度耗尽使用本地脚本化模型端点，详见 `docs/coding-activity.md`）。

## Implemented and verified / 已实现并已验证

| Area | Evidence |
|---|---|
| Work Event Protocol v1 (20 event types, typed envelope, models, API types, remote normalization) | `mypulse-protocol` tests: wire format, round-trip, validation, remote canonicalization; generated JSON Schemas + 20 fixtures; Python cross-language validator (`tests/cross_language/validate_samples.py`) |
| Workspace discovery (authorized roots, `.git` dir/file, clones, linked worktrees, detached HEAD, unborn repo, submodule exclusion, excludes, symlink loop, unreadable dir, outside-root worktrees, missing root retention, removal events) | real-git integration tests in `crates/mypulse-core/tests/workspace.rs` |
| Git state (branch/head/detached/ahead-behind/status v2/numstat/commit stats/reflog-based local commit detection) | unit + integration tests on real repos |
| Watcher pipeline (notify, filtering, debounce, burst aggregation, single-flight, branch/commit/file events, linked worktree common-dir watch, new repo auto-discovery, overflow rescan path) | real filesystem integration tests |
| Worktree/repository reconciliation (add/remove worktree, state_changed ahead/behind, missing repo) | integration tests |
| Privacy filter (central scrubbing, switches, relative-path validation, pause suppression) | unit + integration tests; e2e asserts no absolute paths/tokens/prompts uploaded |
| SQLite local registry + outbox (monotonic sequence across reopen, coalescing excluding lifecycle, retention + capacity pruning, dead-letter) | unit tests |
| Daemon runtime, lock file, private socket + peer-uid check, IPC methods, status/doctor (offline & online), graceful shutdown | IPC unit test, e2e (`doctor` all-ok, status, start/stop, double-start via lock) |
| CLI commands (init, login, logout, start, stop, restart, status, doctor, discover, repositories, worktrees, sessions, config show/get/set, pause, resume, sync status/flush, session, test, hook) | e2e test drives all of them except `install`/`uninstall` |
| Device registration, single-use enrollment, token hashing, token rotation on re-register, revocation (admin/self/sibling, cross-member forbidden) | server API tests + e2e |
| Idempotent batch ingestion (duplicates, sequence conflicts, device mismatch, per-item validation, batch limit, ack_sequence) | server API tests |
| Late-event protection & snapshot authority (state ordering, stale sessions, workspace deactivation) | server API tests |
| SSE (state frame, live updates, replay via `since` and `Last-Event-ID`, `since=0`, gap→state path code, ACL-filtered frame) | server API tests + e2e live update |
| Project ACL (`restrict`/`open`/`grant`/`revoke`, filtered read endpoints and SSE) | server API tests + e2e |
| Potential overlap detection (changed files, normalized issue, same branch, related branch, default branch ignored, cross-member vs same-member) | server API tests + e2e |
| GitHub webhook (HMAC-SHA256, delivery dedupe, push / pull_request / issues / pull_request_review / check_run / workflow_run, member attribution, repo linking) | server API tests with locally signed payloads + e2e |
| Sync engine (snapshot, batch, flush, exponential backoff+jitter, heartbeat, pause/resume snapshot, unauthorized queue retention, credential reload) | e2e (revocation/flush paths), `sync_faults` tests (server down → queue → recovery, SIGKILL with pending events, lost ACK redelivery) + unit tests for jitter |
| Session manager & adapters (parallel sessions, resume without duplicate started, block/resume, finish, test status, stale expiry, Claude Code hooks via stdin, Codex notify payload, generic adapter) | integration tests + e2e |
| AI coding activity perception (Claude Code 2.1.358 hooks + session registry observer, Codex 0.159.0 hooks + rollout metadata observer, reused Git/file provider; per-provider/per-project switches, ignore rules, explicit reversible hook install, deterministic summaries, `coding` metadata projection & minimal Dashboard display) | unit/integration tests (`coding_activity` 9 tests, hooks tests, privacy/protocol/server projection tests) + live verification harness `scripts/verify_coding_activity.py` (11/11 PASS; real Claude Code model turn; real Codex binary + hooks with local scripted model endpoint due quota exhaustion); evidence in `docs/verification/coding-activity/`; details and PR #9 compatibility notes in `docs/coding-activity.md` |
| Team Activity dashboard (Members/Projects/Activity, provenance badges, overlap notices, light/dark theme, SSE, 401 token prompt) | static asset HTTP tests, CSP assertions, dataset/SSE e2e assertions, `node --check`; **no automated browser rendering test** |
| Reference server CLI (serve, member add/list, token create, device list/revoke, project restrict/open/grant/revoke/list) | used in manual and scripted runs; HTTP admin equivalents tested |
| Performance harness | `scripts/perf_measure.sh`, `scripts/load_test.py`, results in `docs/performance-report.md` |

| 领域 | 验证依据 |
|---|---|
| 工作事件协议 v1（20 种事件类型、强类型信封、数据模型、API 类型、远端地址规范化） | `mypulse-protocol` 测试：线格式、往返编解码、校验、远端地址规范化；生成的 JSON Schema + 20 个样例；Python 跨语言校验器（`tests/cross_language/validate_samples.py`） |
| 工作区发现（授权根目录、`.git` 目录/文件、克隆、链接工作树、分离 HEAD、尚无提交的仓库、子模块排除、排除目录、符号链接环路、不可读目录、根目录外工作树、缺失根目录保留、移除事件） | `crates/mypulse-core/tests/workspace.rs` 中基于真实 Git 的集成测试 |
| Git 状态（分支/HEAD/分离状态/ahead-behind/status v2/numstat/提交统计/基于 reflog 的本地提交识别） | 基于真实仓库的单元测试 + 集成测试 |
| 监听流水线（notify、过滤、防抖、突发聚合、单飞、分支/提交/文件事件、链接工作树公共目录监听、新仓库自动发现、溢出重扫路径） | 真实文件系统集成测试 |
| 工作树/仓库对账（新增/移除工作树、state_changed 的 ahead/behind、缺失仓库） | 集成测试 |
| 隐私过滤（统一清洗、各开关、相对路径校验、暂停屏蔽） | 单元测试 + 集成测试；e2e 断言不会上传绝对路径/令牌/提示词 |
| SQLite 本地注册表 + 发件箱（重开后序列号保持单调、合并不影响生命周期事件、保留与容量裁剪、死信） | 单元测试 |
| 守护进程运行时、锁文件、私有 socket + 对端 uid 校验、IPC 方法、status/doctor（离线与在线）、优雅关闭 | IPC 单元测试、e2e（`doctor` 全部通过、status、启停、通过锁防止重复启动） |
| CLI 命令（init、login、logout、start、stop、restart、status、doctor、discover、repositories、worktrees、sessions、config show/get/set、pause、resume、sync status/flush、session、test、hook） | e2e 测试覆盖除 `install`/`uninstall` 之外的全部命令 |
| 设备注册、一次性注册令牌、令牌哈希存储、重新注册时轮换令牌、吊销（管理员/自身/同成员设备，跨成员禁止） | 服务端 API 测试 + e2e |
| 幂等批量入库（重复、序列冲突、设备不匹配、逐条校验、批次上限、ack_sequence） | 服务端 API 测试 |
| 迟到事件保护与快照权威性（状态排序、过期会话、工作区停用） | 服务端 API 测试 |
| SSE（state 帧、实时更新、通过 `since` 与 `Last-Event-ID` 回放、`since=0`、空洞→全量 state 路径代码、按 ACL 过滤的帧） | 服务端 API 测试 + e2e 实时更新 |
| 项目 ACL（`restrict`/`open`/`grant`/`revoke`、过滤读接口与 SSE） | 服务端 API 测试 + e2e |
| 潜在重叠检测（变更文件、规范化 issue、同分支、相关分支、忽略默认分支、跨成员与同成员场景） | 服务端 API 测试 + e2e |
| GitHub webhook（HMAC-SHA256、投递去重、push / pull_request / issues / pull_request_review / check_run / workflow_run、成员归属、仓库关联） | 使用本地签名负载的服务端 API 测试 + e2e |
| 同步引擎（快照、批次、刷出、指数退避+抖动、心跳、暂停/恢复快照、unauthorized 时保留队列、凭据热加载） | e2e（吊销/刷出路径）、`sync_faults` 测试（服务端停机→排队→恢复、存在待发事件时 SIGKILL、ACK 丢失重投）+ 抖动单元测试 |
| 会话管理器与适配器（并行会话、恢复时不重复 started、阻塞/恢复、结束、测试状态、过期失效、经 stdin 的 Claude Code hooks、Codex notify 负载、通用适配器） | 集成测试 + e2e |
| AI 编程活动感知（Claude Code 2.1.358 hooks + 会话注册表观察器、Codex 0.159.0 hooks + rollout 元数据观察器、复用 Git/文件 Provider；按 Provider/按项目采集开关、忽略规则、显式可逆 hooks 安装、确定性摘要、`coding` 元数据投影与 Dashboard 最小展示） | 单元/集成测试（`coding_activity` 9 项、hooks 测试、隐私/协议/服务端投影测试）+ 活体验证脚本 `scripts/verify_coding_activity.py`（11/11 通过；Claude Code 真实模型回合；Codex 真实二进制与 hooks、因额度耗尽使用本地脚本化模型端点）；证据位于 `docs/verification/coding-activity/`；详见 `docs/coding-activity.md`（含与 PR #9 兼容性说明） |
| 团队动态看板（成员/项目/活动视图、来源徽标、重叠提示、明暗主题、SSE、401 令牌输入弹窗） | 静态资源 HTTP 测试、CSP 断言、数据集/SSE e2e 断言、`node --check`；**无自动化浏览器渲染测试** |
| 参考服务端 CLI（serve、member add/list、token create、device list/revoke、project restrict/open/grant/revoke/list） | 在手动与脚本化运行中使用；HTTP 管理接口等价物已测试 |
| 性能测试工具 | `scripts/perf_measure.sh`、`scripts/load_test.py`，结果见 `docs/performance-report.md` |

Test count (this machine, macOS arm64, after integrating main incl. PR #9):
**131 automated tests** via
`cargo test --workspace` (protocol 16, core unit 46, core integration 31,
server unit 6, server API 27, CLI/daemon end-to-end / init / OAuth /
fault-injection 5) — all green; `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo fmt --check` clean. Raw performance artifacts are stored in
`docs/perf-results/`; coding-activity live evidence is stored in
`docs/verification/coding-activity/` (real-tool run) and
`docs/verification/coding-activity/no-model/` (token-free re-run).
Identity migration, repository lifecycle
and device presence changes are documented in `docs/identity-presence.md`; the
end-to-end verification harness is `scripts/verify_e2e.py`.

测试数量（本机，macOS arm64，集成 main 含 PR #9 后）：通过 `cargo test --workspace` 运行共 **131 个自动化测试**（协议 16、core 单元 46、core 集成 31、server 单元 6、server API 27、CLI/daemon 端到端 / init / OAuth / 故障注入 5），全部通过；`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo fmt --check` 均无告警。原始性能测试产物保存在 `docs/perf-results/`；编码活动活体证据保存在 `docs/verification/coding-activity/`（真实工具运行）与 `docs/verification/coding-activity/no-model/`（零 token 回归）。项目身份迁移、仓库生命周期和设备在线状态变更见 `docs/identity-presence.md`；端到端验证脚本为 `scripts/verify_e2e.py`。

## Development lines / 开发线状态

| Line | Scope | Status | Notes |
|---|---|---|---|
| A | Project identity migration, repository lifecycle, device presence (ISSUE-1/2/4) | **COMPLETE** | PR #9, merge commit `2b1fd57` (2026-12-31). Design, protocol/DB compatibility and rollback: `docs/identity-presence.md`. Non-blocking risks tracked as issues #11–#15. |
| B | Tauri / Simulator | pending | Must rebase on `main` ≥ `2b1fd57`. |
| C | Desktop client (Tauri UI) | pending | Must rebase on `main` ≥ `2b1fd57`; consume the stable coding interface documented in `docs/coding-activity.md` §10.1. |
| D | AI coding activity perception (Claude Code & Codex) | **COMPLETE (this PR)** | PR #16 on `feat/coding-activity`, integrated with main ≥ `2b1fd57` (server DB migration v6, presence semantics respected). Design & report: `docs/coding-activity.md`; live evidence: `docs/verification/coding-activity/`. |

**Interface changes for lines B/C/D (from line A, PR #9)** / **开发线 A 对 B/C/D 的接口变更**：

1. Protocol (`schema_version=1`, additive only): new lifecycle events
   `repository.migrated` and `device.offline`; optional fields
   `DeviceHeartbeatPayload.{generation, heartbeat_interval_seconds}`,
   `DeviceStateSnapshotPayload.generation`; 20 event types with regenerated
   JSON schemas/fixtures.
2. Semantic tightening: `DeviceView.online` is `true` only for
   `presence == working|idle`. To detect "actively working", check
   `presence == working` — do **not** use `online`.
3. Server DB: migration **v5** (additive columns: `repositories.lifecycle` /
   `merged_into`, `repo_local.updated_us/updated_sequence`,
   `devices.presence_*`). Existing rows default to `active` / legacy presence
   fallback; rollback instructions in `docs/identity-presence.md` and
   `docs/deployment.md`. (This PR adds migration **v6** for the nullable
   `sessions.coding_json` column; see `docs/coding-activity.md`.)
4. `GET /repositories` now returns only current active projects with real
   metadata; historical/orphan rows stay in the DB for history/ACL resolution.
5. Repository lifecycle events (`repository.migrated`, `device.offline`) are
   never coalesced in the outbox; a graceful `mypulse stop` may take up to
   ~1.2 s longer when the server is reachable.

**Interface additions for lines B/C/D (from this PR, line D)** / **开发线 D 对 B/C/E 的接口变更**：

1. Protocol (`schema_version=1`, additive only): optional `coding` object on
   session payloads / `WorkSession` (`CodingSessionMeta`): tool,
   native_session_id, activity_state (`active|idle|completed|unknown`),
   state_evidence (`observed|inferred`), confidence, activity_source,
   tool_version, worktree flag, recent_files_changed, activity_summary,
   last_activity_at. No new event types; regenerated JSON schemas/fixtures
   include the optional field.
2. Semantic contract: device presence (`DeviceView.presence`) and AI session
   state (`coding.activity_state`) are independent dimensions — an idle AI
   session does not make a device `working`. Dashboard and desktop clients
   should render both dimensions separately.
3. Server DB: migration **v6** (nullable `sessions.coding_json`); additive
   only, no backfill required. Rollback: drop the column or restore the
   previous binary (v5 databases open unchanged).
4. Dashboard: minimal AI session rendering (tool badge, session count,
   observed/inferred evidence badge, last activity, stale marking) keyed off
   `coding` fields — stable contract for line C's Tauri windows.

所有开发线 B/C/D/E 在开始前请同步最新 main（含本 PR）并阅读 `docs/identity-presence.md` 与 `docs/coding-activity.md`。

## Implemented but not verified in this environment / 已实现但未在当前环境验证

- **launchd / systemd user service installation** — unit/plist rendering is
  unit-tested; `mypulse install` was not executed against a live
  launchd/systemd session here (it would register a real login agent on this
  machine). Use `mypulse start` as the tested fallback.
- **macOS Keychain / Linux Secret Service credential backends** — wrappers use
  the standard `security` / `secret-tool` CLIs and are selected automatically;
  only the `file-0600` backend is exercised by tests (`MYPULSE_CREDENTIAL_BACKEND=file`).
  Keychain CLI passes the secret as an argument (briefly visible to the same
  user's process list).
- **Linux build and tests** — code is `cfg(unix)` cross-platform and CI
  defines an Ubuntu job, but only macOS was executed locally.
- **Live GitHub API polling fallback** — implemented (PRs, issues, latest
  Actions run) and shares the webhook mapping code tested with fixtures, but
  never called against `api.github.com` (no credentials in this environment).
- **Live Claude Code / Codex processes** — now covered for development line D
  by `scripts/verify_coding_activity.py` against the locally installed Claude
  Code 2.1.358 (real model turn) and Codex CLI 0.159.0 (real binary, hooks and
  rollout metadata; model backend was a local scripted OpenAI Responses endpoint
  because the local ChatGPT plan quota was exhausted). A live Codex turn against
  a real model endpoint remains to be re-checked when quota is available; see
  the known limitations in `docs/coding-activity.md`.
- **Browser rendering of the dashboard** — HTML/CSS/JS are served and asserted
  over HTTP; JS syntax is checked and all data/SSE endpoints are tested, but no
  headless browser screenshot/interaction test was run.
- **CI workflow on GitHub runners** — `.github/workflows/ci.yml` is written
  but was not executed on GitHub from this environment.
- **Real multi-machine pilot** — the two-member scenario ran as two separate
  `--home` "devices" with two real daemon processes on one host (loopback HTTP).

- **launchd / systemd 用户服务安装** — unit/plist 的生成已有单元测试，但当前环境未在真实的 launchd/systemd 会话中执行过 `mypulse install`（它会在本机注册真实的登录代理）。请以已测试通过的 `mypulse start` 作为替代方案。
- **macOS Keychain / Linux Secret Service 凭据后端** — 封装层调用标准的 `security` / `secret-tool` 命令并自动选择；但测试只覆盖了 `file-0600` 后端（`MYPULSE_CREDENTIAL_BACKEND=file`）。Keychain CLI 会把密钥作为命令行参数传入（同一用户可通过进程列表短暂看到）。
- **Linux 构建与测试** — 代码通过 `cfg(unix)` 保持跨平台，CI 中也定义了 Ubuntu 任务，但本地只执行过 macOS。
- **真实 GitHub API 轮询兜底** — 已实现（PR、issue、最新 Actions 运行）并复用已用样例验证的 webhook 映射代码，但从未调用过 `api.github.com`（当前环境无凭据）。
- **真实 Claude Code / Codex 进程（开发线 D 更新）** — `scripts/verify_coding_activity.py` 已对本地真实安装的 Claude Code 2.1.358（真实模型回合）与 Codex CLI 0.159.0（真实二进制、hooks 与 rollout 元数据；因本机 ChatGPT 套餐额度耗尽，模型端点为本地脚本化 OpenAI Responses 服务）完成活体验证。待额度恢复后仍需补测一次使用真实模型端点的 Codex 回合；已知限制见 `docs/coding-activity.md`。
- **看板的浏览器渲染** — HTML/CSS/JS 已通过 HTTP 提供并断言，JS 语法已检查，所有数据/SSE 接口均已测试，但未执行无头浏览器的截图/交互测试。
- **GitHub Runner 上的 CI 工作流** — 已编写 `.github/workflows/ci.yml`，但当前环境未在 GitHub 上实际执行。
- **真实多机试点** — 双成员场景是在同一台主机上以两个独立 `--home` 的“设备”和两个真实守护进程运行（回环 HTTP）。

## Not implemented (v0.1 scope boundaries) / 未实现（v0.1 范围边界）

- Windows client support (deferred by specification; platform-specific code is
  guarded by `cfg(unix)`).
- Agent scheduling/remote control, code sync, P2P, blockchain, chat, AI daily
  reports, GitLab/GitCode, productivity scoring (explicitly out of scope).
- Automatic updates and graphical installer.
- Server-side data retention job (manual SQL documented; `stream_log` replay is
  capped at 5,000 updates, then falls back to a fresh `state` frame).
- Multi-tenant teams (single team per server; project-level ACLs only).
- Semantic (LLM-based) conflict detection (explicitly out of scope; overlaps
  are heuristic potential-overlap hints only).
- Dashboard live-update granularity: timeline items append in place from SSE;
  member/project panels are re-fetched via `/state` on a 250 ms debounce and
  re-rendered only when their data hash changes (push-driven, not polled).
  DOM is patched per section, not per entity.

- Windows 客户端支持（规范中延后；平台相关代码由 `cfg(unix)` 保护）。
- 智能体调度/远程控制、代码同步、P2P、区块链、聊天、AI 日报、GitLab/GitCode、生产力评分（明确超出范围）。
- 自动更新与图形化安装程序。
- 服务端数据保留任务（仅提供手动 SQL 说明；`stream_log` 回放上限为 5,000 条更新，超过后回退为发送新的 `state` 帧）。
- 多租户团队（每个服务端仅支持一个团队；仅有项目级 ACL）。
- 语义级（基于 LLM）冲突检测（明确超出范围；重叠仅是基于启发式的潜在重叠提示）。
- 看板实时更新的粒度：时间线条目通过 SSE 原地追加；成员/项目面板在 250 毫秒防抖后重新请求 `/state`，仅当数据哈希变化时才重新渲染（推送驱动而非轮询）。DOM 按区块打补丁，而非按实体。

## Known issues / limitations / 已知问题与限制

1. **Reconciliation cost scales with workspaces** — every 60 s each repo runs
   `git worktree list` and each worktree a `git status` (numstat only when
   tracked changes exist). On 25 idle workspaces idle CPU measured 0.420%
   (60 s run including one reconciliation cycle; 0.141% in a 21 s tick-free
   window) on an M1 Pro — under the 0.5% target but with a narrow margin.
   Very large numbers of workspaces are bounded by
   `watcher.max_watched_workspaces` (default 200) for watching, but
   reconciliation still walks all active workspaces.
2. **`daemon.log` growth** — `mypulse start` redirects daemon output to
   `<home>/daemon.log` with no rotation. Use launchd/systemd or periodic
   truncation.
3. **Keychain argv exposure** — see above; acceptable for a per-user token but
   worth replacing with stdin-based storage in a future release.
4. **Dashboard token in URL** — when `MYPULSE_DASHBOARD_TOKEN` is enabled,
   EventSource cannot set headers, so the page passes `?token=`. Avoid logging
   query strings at your reverse proxy or inject the header there.
5. **Dashboard is open when no token is configured** — intended for loopback /
   trusted networks only; set `MYPULSE_DASHBOARD_TOKEN` for shared deployments.
6. **Project ACL scope** — restricted projects are hidden from device-token
   reads and SSE updates for non-granted members; the admin/dashboard view
   (operator or dashboard token) intentionally sees all projects. Member names,
   devices, and sessions without a repository are team-visible.
7. **Overlap detection depends on shared relative file paths** — disabling
   `privacy.share_file_paths` removes the file-overlap reason (issue/branch
   reasons still work). Paths are only compared as exact relative strings.
8. **History ordering** — the timeline is ordered by server receive cursor;
   `occurred_at` is displayed and used for last-write-wins state within a
   device. Large clock skew between devices does not corrupt projection but can
   make timeline timestamps look out of order.
9. **Snapshots include only open sessions** — a session finished while the
   client was paused/offline appears as `stale` on the server after resume
   rather than `completed` (and a "Session expired" timeline entry is recorded
   only for events, not snapshots). No duplicate or lost state otherwise.
10. **Restart required for config edits** — `mypulse config set` does not hot
    reload the daemon; run `mypulse restart` (pause/resume does apply live).
11. **`mypulse init` non-interactive** — without `--yes` and without a TTY it
    proceeds with detected roots instead of failing; pass `--roots` or `--yes`
    explicitly in automation.
12. **SQLite single-writer server** — one connection behind a mutex and a
    global ingest lock; sufficient for team scale (see load test) but not
    horizontally scalable.
13. **Sequence gaps** — crashes between sequence allocation and insert, and
    in-place coalescing, leave gaps in device sequences. `ack_sequence` is the
    highest persisted sequence, not a contiguous watermark.
14. **Hook failures are silent by default** — by design hooks exit 0; use
    `MYPULSE_HOOK_STRICT=1` while setting them up.

1. **对账开销随工作区数量线性增长** — 每 60 秒每个仓库执行一次 `git worktree list`，每个工作树执行一次 `git status`（仅当存在受跟踪改动时才执行 numstat）。在 M1 Pro 上，25 个空闲工作区实测空闲 CPU 为 0.420%（60 秒运行包含一次对账周期；21 秒无定时任务窗口内为 0.141%）——低于 0.5% 目标但余量较小。工作区数量极大时，监听范围受 `watcher.max_watched_workspaces`（默认 200）限制，但对账仍会遍历所有活跃工作区。
2. **`daemon.log` 持续增长** — `mypulse start` 会把守护进程输出重定向到 `<home>/daemon.log`，且不做轮转。请使用 launchd/systemd 或定期截断。
3. **Keychain 命令行参数暴露** — 见上文；对按用户颁发的令牌尚可接受，但建议后续版本改为通过 stdin 写入。
4. **看板令牌出现在 URL 中** — 启用 `MYPULSE_DASHBOARD_TOKEN` 后，由于 EventSource 无法设置请求头，页面会通过 `?token=` 传参。请在反向代理上避免记录查询字符串，或在代理层注入该请求头。
5. **未配置令牌时看板完全开放** — 仅适用于回环/可信网络；共享部署请务必设置 `MYPULSE_DASHBOARD_TOKEN`。
6. **项目 ACL 范围** — 受限项目对未授权成员的设备令牌读接口和 SSE 更新均不可见；管理员/看板视图（运维或看板令牌）有意可见所有项目。成员姓名、设备以及不关联仓库的会话对团队可见。
7. **重叠检测依赖共享的相对文件路径** — 关闭 `privacy.share_file_paths` 后不再产生文件重叠原因（issue/分支原因仍然有效）。路径仅按精确的相对路径字符串比较。
8. **历史顺序** — 时间线按服务端接收游标排序；`occurred_at` 用于展示，并在单台设备内用于后写胜出的状态判定。设备间较大的时钟偏差不会破坏投影，但可能让时间线时间戳看起来乱序。
9. **快照仅包含开放会话** — 在客户端暂停/离线期间结束的会话，恢复后会在服务端显示为 `stale` 而非 `completed`（并且“会话已过期”时间线条目只对事件记录，不对快照记录）。除此之外不会重复或丢失状态。
10. **修改配置需要重启** — `mypulse config set` 不会热加载守护进程；请执行 `mypulse restart`（暂停/恢复则会实时生效）。
11. **`mypulse init` 非交互模式** — 在既没有 `--yes` 也没有 TTY 时，它会直接采用检测到的根目录而不是失败退出；自动化场景请显式传入 `--roots` 或 `--yes`。
12. **SQLite 服务端单写入者** — 互斥锁保护单个连接并配有全局入库锁；足以支撑团队规模（见压测），但不具备水平扩展能力。
13. **序列号空洞** — 在分配序列号与写入之间发生崩溃，以及原地合并，都会在设备序列中留下空洞。`ack_sequence` 是已持久化的最大序列号，并非连续的确认水位线。
14. **Hook 默认静默失败** — 按设计 hooks 始终以 0 退出；配置调试时可设置 `MYPULSE_HOOK_STRICT=1`。

## Next steps / 后续计划

1. Run the full suite and CI on Linux/macOS runners; fix any platform drift.
2. Live pilot with two real users on separate machines over HTTPS; measure a
   real working day's traffic and latency.
3. Verify `mypulse install` on real launchd/systemd user sessions; exercise the
   Keychain and Secret Service backends.
4. Confirm Claude Code hook names and Codex `notify` payload against current
   releases; adjust adapters if fields changed.
5. Configure a GitHub App in a test org and verify webhook delivery plus the
   polling fallback with a real token.
6. Integrate the reference server module into the existing lab dashboard
   (auth adapter + route mounting) per ADR-0005 / `docs/deployment.md` §9.
7. Add server-side retention job and log rotation; optionally switch Keychain
   secret input to stdin.

1. 在 Linux/macOS 的 Runner 上运行完整测试套件与 CI，修复任何平台差异。
2. 由两名真实用户在不同机器上通过 HTTPS 开展试点，测量真实工作日的流量与延迟。
3. 在真实的 launchd/systemd 用户会话中验证 `mypulse install`，并实际测试 Keychain 与 Secret Service 后端。
4. 对照当前版本确认 Claude Code 的 hook 名称与 Codex 的 `notify` 负载，字段有变化时调整适配器。
5. 在测试组织中配置 GitHub App，用真实令牌验证 webhook 投递与轮询兜底。
6. 按 ADR-0005 / `docs/deployment.md` 第 9 节，将参考服务端模块集成到现有实验室看板中（认证适配 + 路由挂载）。
7. 增加服务端数据保留任务与日志轮转；可选将 Keychain 密钥输入改为 stdin。
