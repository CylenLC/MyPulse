# AI coding activity perception (Development line D) / AI 编程活动感知（开发线 D）

Status: implemented on branch `feat/coding-activity` (protocol v1, additive
optional `coding` metadata; no new event types). Verified live against the
locally installed **Claude Code 2.1.358** and **Codex CLI 0.159.0**.

本文档记录开发线 D 的适配器架构、工具版本兼容性、采集字段清单、隐私边界、
状态观测/推断分级、真实活体验证证据、性能对比、已知限制，以及与开发线 A
（PR #9，身份迁移 / 设备 presence）的接口兼容性检查。

---

## 1. 范围与架构 / Scope and architecture

MyPulse only observes and displays work activity. It never controls agents,
assigns tasks, executes commands or reads agent context. Development line D
adds a lightweight, extensible provider layer:

```text
Claude Code hooks ─┐
Claude Code session registry (sessions/*.json) ─┤
Codex hooks / notify ───────────────────────────┼─▶ Observation (normalized metadata)
Codex rollout metadata (first session_meta line) ┤        │
Existing Git watcher / workspace state (reused) ─┘        ▼
                                    coding aggregator (coding/mod.rs)
                                    · workspace / worktree resolution
                                    · project switch + ignore rules
                                    · observed > inferred state precedence
                                    · deterministic summary, state-change dedupe
                                                       │
                                                       ▼
                             existing WorkSession rows + session.* events (+ `coding`)
                                                       │
                              existing outbox → privacy filter → sync → server
                                                       │
                                  server projection → Dashboard (Members/Projects/Activity)
```

Code layout:

| Location | Role |
|---|---|
| `crates/mypulse-protocol/src/models.rs` | Additive `CodingSessionMeta`, `CodingTool`, `CodingActivityState`, `StateEvidence`, `Confidence`; optional `coding` on `WorkSession` and `SessionPayload` |
| `crates/mypulse-core/src/coding/mod.rs` | `ActivityProvider` trait, `Observation`, aggregator (`apply_observation`), inactivity windows, Git/file enrichment, provider switches, diagnostics, status view |
| `crates/mypulse-core/src/coding/claude_code.rs` | Claude Code hook mapping (observed) + passive `sessions/*.json` observer (inferred) |
| `crates/mypulse-core/src/coding/codex.rs` | Codex hook / legacy notify mapping (observed) + passive rollout `session_meta` observer (inferred) |
| `crates/mypulse-core/src/coding/summary.rs` | Deterministic rule-based activity descriptions (no LLM) |
| `crates/mypulse-core/src/coding/hooks.rs` | Explicit, reversible hook install/status/uninstall for Claude Code & Codex |
| `crates/mypulse-core/src/{daemon,runtime,storage,privacy,session,adapters}` | Observer task, IPC/CLI, local `coding_json` + `coding_projects` tables, privacy scrubbing, coding sessions excluded from generic stale sweeper, hook routing |
| `crates/mypulse-server/src/{db,projection,views}.rs`, `static/app.js`, `app.css` | Server migration, session coding projection/snapshot, coding-aware timeline, minimal Dashboard display |
| `scripts/verify_coding_activity.py` | Reproducible live verification harness using the real Claude Code and Codex binaries in isolated config dirs |

`ActivityProvider` is intentionally not a plugin marketplace or dynamic loader:
providers are compiled-in, listed by `mypulse providers`, and can be disabled
independently at runtime. The generic Git/file provider is not another daemon;
it reuses the existing Git watcher/workspace state to enrich open coding
sessions (changed-file counts, worktree kind, deterministic summary).

---

## 2. Tool versions and integration methods / 工具版本与集成方式

| Tool | Installed version | Verified mechanism | Notes |
|---|---|---|---|
| Claude Code | `2.1.358 (Claude Code)` | Official hooks: `SessionStart`, `UserPromptSubmit`, `Stop`, `SessionEnd`, `Notification` (`permission_prompt`); parser also accepts `StopFailure`, `Interrupt`, `PermissionRequest`, tool hooks if user adds them | Hook stdin payload fields verified live: `session_id`, `cwd`, `hook_event_name`, `source` (SessionStart: `startup` / `resume`), `reason` (SessionEnd) |
| Claude Code (fallback) | `2.1.358` | Local session registry metadata `<CLAUDE_CONFIG_DIR>/sessions/*.json`: `pid`, `sessionId`, `cwd`, `startedAt`, `updatedAt`, `status` (`idle` / `busy`), `version` | Process liveness via `kill(pid, 0)`. Registry files only exist while a session is alive; quick `-p` sessions may finish before a scan and are covered by hooks. Registry layouts from other major versions are skipped conservatively (`unsupported_version_entries`) |
| Codex | `codex-cli 0.159.0` | Official hooks (stable feature in 0.159.0): user-level `$CODEX_HOME/hooks.json`; `SessionStart`, `UserPromptSubmit`, `Stop`, `SessionEnd` installed; parser also accepts `Interrupt`, `PermissionRequest`, tool hooks; legacy `notify` (`agent-turn-complete`) still accepted | Codex requires the user to trust non-managed hooks: `/hooks` in the TUI, or `--dangerously-bypass-hook-trust` for automation. `mypulse hooks install codex` prints this explicitly and never bypasses trust |
| Codex (fallback) | `0.159.0` | Rollout metadata `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-*.jsonl`: only the **first** `session_meta` line is read once per file (`id`, `cwd`, `timestamp`, `cli_version`, `source`); activity is inferred from file mtime | No conversation / prompt / tool / assistant lines are read. Files outside the look-back window and malformed headers are skipped safely |

No assumption is made that these paths/fields exist in every version. The
verification harness records unsupported versions and malformed entries in
observer diagnostics, skips them, and live-tested that a real tool session still
works while incompatible files are present.

---

## 3. Collected fields / 采集字段清单

Unified coding metadata (`coding` object on `session.started/updated/completed`):

| Required metadata | Protocol field | Source / notes |
|---|---|---|
| Tool type | `coding.tool` (`claude-code` \| `codex`) | Provider; also `source` |
| Local session id | `session_id` (MyPulse) + `coding.native_session_id` (tool-native UUID) | Native id is used as stable agent key (`claude-code:<id>` / `codex:<id>`) so hook/observer/restart/resume converge on one row |
| Working directory | **local only** (`cwd`) → resolved to `workspace_id`; never uploaded | Canonical path is never sent |
| Associated project | envelope `repository_id`, `local_repository_id` | Resolved through existing Git discovery/worktree registry; `local_repository_id` and `workspace_id` stay stable across remote identity migrations |
| Associated worktree | envelope `workspace_id` + `coding.is_worktree` | `true` = linked worktree, `false` = main worktree |
| Branch | joined from `workspace_id` (server `WorkState.branch`); branch name may appear in deterministic summary unless hidden by ignore rule | Not fabricated when unknown |
| Session start | `started_at` | Hook `SessionStart` time or registry/rollout timestamp |
| Last activity | `coding.last_activity_at`, `updated_at` | Hook event time or metadata-file activity |
| Session end | `ended_at` | Only explicit hook `SessionEnd` → `completed`; inferred ends use `stale` + `unknown` |
| Work state | `coding.activity_state` = `active` \| `idle` \| `completed` \| `unknown`; `state_evidence` = `observed` \| `inferred`; `state_reason`; `confidence` | Separate from MyPulse session lifecycle (`status`) and from device presence |
| Data source & confidence | `coding.activity_source` (`claude-code.hooks`, `claude-code.session-registry`, `codex.hooks`, `codex.notify`, `codex.rollout-metadata`); `coding.confidence` (`high`/`medium`/`low`); `coding.tool_version` | `tool_version` only when reported by the tool itself |
| Deterministic description | `coding.activity_summary` | Rule-generated from tool, project, branch/worktree, changed-file count and state; follows `privacy.share_summaries` switch / scrubbing |

Additional fields: `coding.recent_files_changed` (count of modified + staged +
untracked files in the worktree from the existing Git watcher; counts only,
never paths). `objective` remains the only place for a user-provided task title
(`mypulse session update --objective ...` or explicit `--objective` on hooks);
MyPulse never derives objectives from prompts, branches or filenames, and never
infers Issue/PR completion from branch names or file activity.

**Never collected by default** (not read, not stored, not uploaded): prompts,
AI conversation/assistant messages, source code, file diffs, terminal commands
and outputs, environment variables, API keys/tokens/passwords, transcript
contents, absolute paths in uploaded events, personal activity outside
authorized project workspaces.

---

## 4. State model and evidence / 状态模型与证据分级

Coding state is deliberately separate from:

- **Device presence** (development line A: `working` / `idle` / `stopped` /
  `unknown` / `offline`; `DeviceView.online` is only true for working/idle and
  must not be used to mean "working").
- **MyPulse work-session lifecycle** (`active` / `blocked` / `completed` /
  `stale`).

| Coding state | Observed (tool-reported) | Inferred (local metadata / time window) |
|---|---|---|
| `active` | `SessionStart` / `UserPromptSubmit` / `Notification(permission_prompt)` / `PermissionRequest` / tool hooks (if installed); Codex `agent-turn-complete` maps to idle | Claude registry `status=busy` or fresh metadata; Codex rollout mtime within active window |
| `idle` | `Stop` / `StopFailure` / `Interrupt` (turn finished, session still exists) | Claude registry `status=idle` or inactive metadata; Codex rollout mtime older than active window; open session exceeding `coding.idle_after_seconds` |
| `completed` | `SessionEnd` (explicit end evidence) only | **Never inferred** |
| `unknown` | — | Claude registry PID exited or entry removed; Codex rollout removed or inactive beyond `coding.abandoned_after_seconds`; open session exceeding abandoned window without liveness evidence |

Precedence: observed state always wins over non-terminal inferred state.
Terminal inferred evidence (process exited / rollout removed / timeout) closes
an open observed session as `unknown` + `stale` (never `completed`). A later
observed event (e.g. `SessionStart source=resume` or new prompt after a timeout)
reactivates the same MyPulse session instead of creating a duplicate.

Fine-grained states are only exposed when the tool explicitly reports them:
`Notification(permission_prompt)` / `PermissionRequest` produce observed Active
with `state_reason=hook_waiting_for_approval`. MyPulse's default hook install
does **not** install per-tool-call hooks (`PreToolUse`/`PostToolUse`) to keep
overhead and network events low; parsing supports them if a user adds them
manually.

---

## 5. Privacy and collection control / 隐私与采集控制

- **Metadata only**: hook payloads are parsed for the whitelisted metadata
  fields above. Prompt / tool / message / transcript fields are ignored (and
  never logged). Rollout files: only the first `session_meta` line is read once
  per file (capped at 64 KiB); transcripts are never re-read.
- **Central privacy filter**: `coding.activity_summary` is scrubbed for tokens,
  emails and absolute paths and truncated; it is removed when
  `privacy.share_summaries=false`. `native_session_id`, `state_reason`,
  `activity_source`, `tool_version` are restricted to safe token characters.
  Absolute paths never leave the device. Private/outside-root workspaces are
  skipped before any session is created.
- **Per-provider switch (live, persisted)**:
  - `mypulse providers` / `mypulse providers disable <claude-code|codex|git-files>` / `enable ...`
  - Disabling stops collection immediately (no daemon restart); installed hooks
    remain in place and become no-ops (`skipped: provider_disabled`). Codex
    keeps working when Claude Code is disabled and vice versa (verified live).
- **Per-project collection switch**: `mypulse coding projects`,
  `mypulse coding project <repo> --disable|--enable`. Stored locally keyed by
  the stable `local_repository_id` so it survives remote-identity migrations
  (see §10). Disabled projects are skipped for both tools
  (`project_collection_disabled`).
- **Ignore rules**: `mypulse coding ignore --add 'project:secret-*' --add 'branch:release/*'`
  (`*` / `?`, case-insensitive; bare pattern matches project or branch). A
  matching project is not collected at all; a matching branch name is hidden
  from coding summaries. (Existing Git watcher workspace events are unaffected;
  use repository `private` visibility if branch metadata must not be shared at
  all.)
- **No silent agent config changes**: hooks are installed only by explicit
  `mypulse hooks install claude-code|codex`. It merges into JSON (preserving all
  other keys and foreign hooks), writes a `.mypulse.bak` backup before the first
  modification, tags only its own entries with `MYPULSE_MANAGED_HOOK=1`, and
  refuses to overwrite malformed JSON. `mypulse hooks status` is read-only;
  `mypulse hooks uninstall` removes only managed entries and preserves all
  other settings/hooks (unit + CLI live round-trip tested for exact JSON
  restoration). Codex additionally requires user trust via `/hooks`.

---

## 6. Transport and resource control / 事件传输与资源控制

- Reuses existing outbox, retry, idempotency, batching, SSE and projection; **no
  new network path** and no new event type. Coding metadata rides on existing
  `session.*` events (4 events for a normal one-turn session: start → prompt →
  stop/idle → completed, both tools verified).
- Deduplication: repeated identical observations (e.g. duplicate `Stop`,
  repeated `agent-turn-complete`) are not emitted; same-state activity
  refreshes are throttled to at most once per 60 s while Active; silent
  `tool_version` enrichment is saved locally and carried by the next event
  without an extra network request.
- Observer cadence default `coding.poll_seconds = 10` (validated 2–300 s). It
  lists only small tool metadata directories (`<claude>/sessions/*.json`,
  Codex day folders under `<codex>/sessions`), reads a metadata entry only when
  its fingerprint (mtime ns + size + inode) changes, reads at most the first
  line of a rollout (≤64 KiB, once), caps files per tick (300 registry entries,
  200 rollout files, 64 observations applied/tick), and skips files older than
  the look-back window (`max(2 × abandoned, 1 h)`) so historical sessions are
  not imported.
- Rotation/truncation/duplicates/restarts: inode+mtime+size fingerprints detect
  truncation/replacement; first-line re-parse updates the native id; duplicate
  rollout files for one native session collapse to one observation/session;
  vanished files produce inferred `unknown` (`rollout_removed` /
  `registry_entry_gone`); persisted sessions are keyed by native agent key and
  recover after daemon restart without duplication.

---

## 7. CLI / 命令

```sh
mypulse providers [--json]                 # list providers, hooks, observer diagnostics, controls
mypulse providers disable|enable claude-code|codex|git-files
mypulse coding status                      # same detail incl. detected binaries/versions
mypulse coding projects                    # per-project collection switches
mypulse coding project <repo> --disable|--enable
mypulse coding ignore --add 'branch:release/*' --remove ... --clear
mypulse hooks status
mypulse hooks install claude-code|codex    # explicit merge + backup; prints next steps
mypulse hooks uninstall claude-code|codex
mypulse session update --objective "..."   # optional explicit task title (unchanged)
```

---

## 8. Protocol change note / 协议变更说明

- `schema_version` stays `1`; **no new event type** (`EventType::ALL` unchanged
  on this branch).
- Additive optional `coding` object (`CodingSessionMeta`) on `SessionPayload`
  (all `session.*` events) and `WorkSession` (snapshots, API/SSE responses).
  Absent ⇒ old behavior. Old servers ignore unknown fields; old clients ignore
  the new field. New server accepts old events without coding (tested).
- `coding.activity_state` is separate from `SessionStatus`; session lifecycle
  semantics are unchanged.
- Server SQLite: additive nullable `sessions.coding_json` column; local SQLite:
  nullable `sessions.coding_json` + `coding_projects` table (keyed by
  `local_repository_id`).
- New fixture evidence: `schemas/v1/examples/session.updated.json` includes a
  `coding` object; schemas regenerated (`export-schemas --check` clean; 18
  fixtures validated).

---

## 9. Live verification evidence / 真实活体验证

Harness: `scripts/verify_coding_activity.py` (stdlib only, isolated MyPulse
server/daemon, isolated `CLAUDE_CONFIG_DIR`/`CODEX_HOME`, real Git repos alpha
(main + linked worktree `feat/auth`) and beta, `discovery.auto_scan_home=false`).
Run:

```sh
python3 scripts/verify_coding_activity.py \
  --bin-dir target/release --output docs/verification/coding-activity --strict
```

**Environment / backends (honest boundaries):**

- Claude Code `2.1.358`: real installed binary, real hooks, real model turn via
  the developer's configured Anthropic-compatible endpoint env (copied into the
  child process only, never logged or archived).
- Codex `0.159.0`: real installed binary, real hooks (`hooks.json`, trust
  bypassed only in this isolated automation), real rollout metadata; model
  backend was a local scripted OpenAI Responses-compatible endpoint because the
  local ChatGPT plan hit its usage limit during verification. No Codex
  conversation content left the machine. (Therefore Codex model quality is not
  what was verified — hook/metadata behaviour of the real binary is.)
- Evidence: [`docs/verification/coding-activity/results.json`](verification/coding-activity/results.json),
  `daemon.log`, `server.log`, `dashboard-state.json` (15 coding sessions, both
  tools; only isolated `alpha`/`beta` repos).

Final archived run: **11/11 scenarios PASS, 0 FAIL, 0 BLOCKED**:

### 9.0 Token-free re-verification mode (--no-model) / 零消耗回归模式

After the PR #9 integration, the harness gained `--no-model`: tool turns are
simulated by feeding the exact hook payloads the real tools deliver
(`SessionStart` → `UserPromptSubmit` → `Stop` → `SessionEnd`, plus resume
`source=resume`) to the same `mypulse hook` entry point, so the full
hook → daemon → aggregator → outbox → server → dashboard chain is re-verified
with **zero Claude Code / Codex model tokens consumed**. Honest boundaries:

- What is verified in this mode: hook ingestion, state machine, aggregation,
  privacy, provider switches, daemon restart recovery, server projection,
  dashboard evidence, performance.
- What is NOT re-verified: that the real Claude Code / Codex binaries fire
  these hooks during real model turns (already proven by the archived
  real-tool run above and not re-run per user request to avoid token
  consumption), and abnormal-exit process detection (`BLOCKED` — requires
  killing a real tool process; covered by the archived real-tool run).

Integration re-run (post-merge, migration v6 + presence fixes):

```sh
python3 scripts/verify_coding_activity.py --no-model \
  --output docs/verification/coding-activity/no-model/results.json
```

Result: **10/11 PASS, 1 BLOCKED (`abnormal_exit`, by design), 0 FAIL** —
archived in
[`docs/verification/coding-activity/no-model/`](verification/coding-activity/no-model/results.json).
The `--no-model` mode is the recommended default for CI and repeat runs; the
real-tool run is the one-time tool-integration proof.

| Scenario | Result / evidence |
|---|---|
| Single Claude Code session | Real turn `-p "Reply with exactly: OK"` → hooks observed sequence `started(active, hook_session_start)` → `updated(active, hook_prompt_submitted)` → `updated(idle, hook_turn_stopped)` → `completed(completed, hook_session_end)`, all `observed/high`; session linked to alpha main workspace; summary `Claude Code 会话已结束 · 项目 alpha 的 main 分支`; 4 events for the turn; prompt text and absolute paths absent from server events |
| Agent restart / native resume | `claude -p --resume <session_id>` fires `SessionStart source=resume`; same MyPulse session id reused, no duplicate row; event `hook_session_resumed` observed; server keeps 1 session |
| Single Codex session | Real `codex exec` turn → same 4-state observed hook sequence; workspace alpha main; summary `Codex 会话已结束 · 项目 alpha 的 main 分支`; one session projected; prompt not uploaded |
| Simultaneous Claude + Codex | Codex turn held open by scripted endpoint delay; both sessions simultaneously `active/observed` in the same workspace with distinct MyPulse ids and native ids; neither overwrote the other; both ended `completed/observed` |
| Same tool in multiple worktrees | Two concurrent real Claude Code sessions in alpha main and linked `feat/auth` worktree → distinct `workspace_id`s, same `repository_id`, `is_worktree=false/true`, linked summary contains `feat/auth` + `独立 worktree`; server workspace join shows branch `feat/auth` |
| Multi-project switching | Real Claude Code session in beta → different `repository_id`/`workspace_id` from alpha, summary names beta |
| Normal exit | Observed `SessionEnd` → `completed` in both single-session scenarios |
| Abnormal exit (SIGKILL both tools) | Claude Code registry PID liveness detected → `unknown/inferred/process_exited`, status `stale`, ended_at set; Codex rollout inactivity → `unknown/inferred/rollout_inactivity_timeout`, status `stale`; no fake `session.completed` for either; settled after 32.6 s with test thresholds (20 s idle / 30 s abandoned) |
| Daemon restart recovery | Real Codex session active → daemon stopped/restarted → same session id/row recovered (no duplicate) while active, then `SessionEnd` hook delivered to restarted daemon → `completed/observed` on same id both locally and on server |
| Provider disable/restore + project switch | Live `providers disable claude-code` → real Claude turn still works but produces no new collected session; Codex independent session still collected; `providers enable` → Claude collected again. `coding project alpha --disable` → no new collection; re-enable → collected |
| Missing logs / incompatible versions | Registry entry `version=9.0.0` skipped (`unsupported_version_entries≥1`), malformed registry JSON and malformed rollout header skipped with diagnostics; no bogus session; real Claude session still works. Daemon with empty CLAUDE_CONFIG_DIR/CODEX_HOME: `registry_present=false`, `sessions_dir_present=false`, daemon healthy |
| Performance | See §9.1 |

### 9.1 Performance comparison / 性能对比

Measured on the live daemon (release binaries, default `coding.poll_seconds=10`,
idle isolated workspaces, 20 s sample windows per configuration, idle CPU time
/ wall time via macOS libproc). **Baseline / 对照组 = coding providers
disabled; treatment / 实验组 = coding providers enabled.** Delta is always
`treatment − baseline`（正值 = 启用 AI 采集后增加）. Raw numbers come from the
archived run in `docs/verification/coding-activity/results.json`
(`scenarios.performance.evidence`, `idle_with_coding_providers_*`).

| Metric | Treatment: providers **enabled** | Baseline: providers **disabled** | Delta (enabled − disabled) |
|---|---|---|---|
| Final archived run: daemon RSS avg | 13.14 MiB | 11.63 MiB | **+1.51 MiB** |
| Final archived run: idle CPU | 0.0015 % | 0.0011 % | +0.0004 pp |
| Across development runs: RSS delta | — | — | +0.37 to +2.64 MiB |
| Across development runs: idle CPU | 0.001–0.141 % | 0.001–0.089 % | ≤ +0.13 pp |
| Hook callback (`mypulse hook claude-code`, spawn + IPC + parse, 20 samples) | avg 10.11 ms, p50 9.97 ms, p95 11.89 ms | — | earlier runs: avg 8.1–22.3 ms |
| Events emitted per normal one-turn real session | 4 (Claude), 4 (Codex) | — | no per-token/per-tool-call events |
| Default hooks installed | 5 Claude events (4 lifecycle + Notification permission_prompt), 4 Codex events | — | no PreToolUse/PostToolUse hooks |

- **Idle CPU** is the daemon's CPU time over the 20 s window as a percentage
  of wall time, daemon otherwise idle. Active-turn CPU was not measured
  separately; hook callbacks are synchronous few-ms operations per lifecycle
  event (4 per turn), not per token.
- **Network upload overhead**（估算）: each coding event is one batched
  activity event; the `session.started`/`session.updated` JSON envelopes with
  coding metadata are ~0.6–1.2 KiB on the wire (see
  `schemas/v1/examples/session.*.json`). At 4 events per turn this is a few
  KiB per AI turn, and identical-state refreshes are coalesced to at most one
  event per minute per session.
- **Concurrency**: measurements above are single-daemon, idle workspaces.
  Multiple concurrent AI sessions share the same observer tick
  (`coding.poll_seconds=10`); per-session cost is one row update + at most one
  coalesced event per minute, not one polling loop per session.
- Small-sample caveat: these are single-run, idle-machine numbers on one
  macOS arm64 machine; they establish order of magnitude only, not tight
  bounds.

CPU deltas at idle are near measurement noise; both configurations stayed well
under the 0.5 % idle target. Hook callback overhead is a few milliseconds per
turn lifecycle event (4 per turn), not per token or per tool call.

---

## 10. Compatibility with development line A (PR #9) / 与 PR #9 的接口兼容性检查

Checked against `origin/pr-9-readonly` (`fix/identity-presence`, **OPEN at
check time**, not merged) and `docs/identity-presence.md`. No PR #9 code was
copied or merged before merge.

### Compatible as-is

- `schema_version` remains 1; PR #9 adds only optional fields/events
  (`repository.migrated`, `device.offline`, `generation`,
  `DeviceView.presence`, `lifecycle`/`merged_into`). Our additive `coding`
  metadata (no new event type, no change to existing fields) composes with it.
- Event count: PR #9 increases `EventType::ALL` to 20; our branch does not count
  event types, and our new test `session_payload_coding_extension_is_backward_compatible`
  is independent. Schema/fixture drift will be resolved by re-running
  `export-schemas` after merging both (our `session.updated` fixture adds
  `coding`; PR #9 adds 2 fixtures → expected 20 events).
- Device presence vs AI coding state: our Dashboard `AI 编码` aggregate is
  computed from `session.coding.activity_state` only; it never uses
  `DeviceView.online` or member `online` to mean "working". Device/member
  presence labels remain PR #9's responsibility (we will keep PR #9's
  `presenceLabel` / `memberPresenceLabel` in `app.js` when resolving the
  textual conflict in `renderMembers`).
- Stable identity: `workspace_id` and `local_repository_id` are unchanged by
  PR #9 migrations. We already keyed the per-project coding collection switch
  by **`local_repository_id`** (not `repository_id`), and refresh
  `session.repository_id` from the current workspace row on every observation /
  observer tick, so AI activity keeps its association and follows the migrated
  logical project. Verified by new test
  `identity_migration_keeps_coding_session_and_project_switch` (simulates a
  remote-identity migration: workspace/local ids stay, repository_id re-points,
  project switch still applies, emitted event carries the new repository_id).

### Required adjustments after PR #9 merges (blocking / must do)

1. **SQLite migration number collision (v5)** — both branches add server
   migration **v5** (`PR #9`: repositories/repo_local/devices columns; ours:
   `sessions.coding_json`). Migration runner tracks only `MAX(version)`, so two
   `(5, …)` entries would silently skip one migration. After merging main,
   renumber our coding migration to **v6** (`MIGRATION_V6`) and keep PR #9's v5
   unchanged; update db tests to expect max version 6 and assert both PR #9
   columns and `sessions.coding_json` exist. Do **not** merge both as "v5".
2. **Device presence `working` must not be forced by an idle AI coding
   session** — PR #9 defines `working` as online + any open (`active`/`blocked`)
   work session. Our coding sessions remain `active` while the AI tool is open
   but `coding.activity_state = idle` (e.g. after `Stop`, waiting for input).
   After merge, adjust server presence derivation (`views.rs` device presence)
   so `has_open_session` for presence counts only non-coding open sessions or
   coding sessions whose `coding.activity_state == Active` (and keep timeline /
   project lists showing idle coding sessions). Add a regression test:
   device with only an idle coding session → `presence == idle`, not `working`;
   active coding session (hook prompt/tool activity) → `working`.
   Until then, treat "AI coding idle" and "device presence working" as
   potentially conflated under PR #9's current server code.
3. **Server dashboard merge conflict** — PR #9 edits `renderMembers` presence
   pill/device line (`app.js`); our branch edits the same region to add the
   `AI 编码` aggregate pill and coding session list. Resolve by keeping PR #9's
   presence text (`presenceLabel`, `memberPresenceLabel`, device presence) and
   adding our coding pills/sections alongside; verify `node --check`.
4. **Schema regeneration** — after merge, run `export-schemas -- schemas/v1`
   (20 events, optional coding fields) and `validate_samples.py`.
5. **Local/server storage merge** — keep PR #9's `meta.presence_generation`
   and offline cleanup in `storage.rs`/`daemon.rs`/`runtime.rs` alongside our
   `coding_json`, `coding_projects`, `coding_diag`, and coding observer task in
   daemon startup/shutdown; re-run full workspace tests + `verify_coding_activity.py`
   (idle/abnormal timings tolerate PR #9's ≤1.2 s graceful stop wait).

### Remaining integration risks

- If PR #9 is not merged before this branch, this branch's standalone server
  migration is v5; it must be renumbered when rebased onto PR #9 (do not merge
  both v5s). If our branch landed first, PR #9's v5 would need renumbering
  instead — coordinate merge order.
- Presence semantics with idle/stale coding sessions depend on adjustment (2);
  without it a member with only an idle AI tool session could show as `working`.
- `repository.migrated` server-side session re-pointing is implemented by PR #9;
  our client-side re-association is best-effort on the next observer tick/hook.
  A session idle longer than the observer cadence could briefly carry the old
  `repository_id` in its local row (workspace_id/local_repository_id stay
  stable, and the server resolves identity via the clone mapping, so association
  is not lost).
- Local `coding_projects` table keyed by `local_repository_id` is intentionally
  device-local and does not migrate across machines; a fresh clone starts with
  collection enabled unless configured otherwise.

### 10.1 Stable interface for downstream lines (B / C / E) / 下游开发线接口

For the desktop client (line C), simulator (line B) and any later consumers,
read AI coding state **only** through these stable surfaces; do not parse
logs, DB internals or hook files:

1. **`SessionPayload.coding`** (protocol v1, additive, optional) —
   `CodingSessionMeta` with `tool` (`claude-code` | `codex`), `tool_version`,
   `native_session_id`, `activity_state` (`active` | `idle` | `completed` |
   `unknown`), `state_evidence` (`observed` | `inferred`), `confidence`,
   `state_reason`, `is_worktree`, `recent_files_changed`, `activity_summary`,
   `last_activity_at`. Field-level details in §3; semantics in §4.
2. **Absence is meaningful**: `coding: null` = a plain (non-AI) session.
   Unknown fields must be tolerated (forward compatibility) — new optional
   keys may appear without a schema_version bump.
3. **Never infer work from `online`** (line A semantics): a device counts as
   "actively working" only when a session with `status ∈ {active, blocked}`
   **and no idle/completed coding state** exists — see §4 and the
   `device_presence_*` server tests. Idle-only AI sessions yield
   `presence == idle`.
4. **Dashboard reference implementation**: `renderCodingSession`,
   `codingStatePill` and `evidenceBadge` in
   `crates/mypulse-server/static/app.js` are the minimal-display reference;
   line C's Tauri UI may reuse the same field mapping without depending on
   DOM structure.
5. **Collection consent surface**: per-project toggles are keyed by
   `local_repository_id` (device-local); providers are toggled via
   `mypulse coding provider <tool> <on|off>` (§7). Downstream UIs should
   surface these, not reimplement them.

---

## 11. Known limitations / 已知限制

- **Codex abnormal exit without hooks**: rollout metadata has no PID. Without
  hooks, a killed Codex process looks like inactivity; it becomes `idle` then
  `unknown` (never `completed`) only after configured windows
  (`idle_after_seconds`, `abandoned_after_seconds`). With hooks, normal exits
  are observed via `SessionEnd`; a crash still falls back to the inactivity
  window (verified live: ~32.5 s with test thresholds 20 s/30 s).
- **Claude Code quick `-p` sessions**: registry files may exist only briefly;
  passive-only coverage of quick sessions can miss them, so hooks are the
  reliable path (observed evidence). Without hooks, a missing registry entry is
  not reported as completed.
- **Long-idle open sessions**: an observed `idle` session older than
  `abandoned_after_seconds` (default 1800 s) is closed as `unknown/stale`
  (inferred); a later tool event for the same native id reactivates the same
  session row. No false `completed` is ever emitted.
- **Version gating**: Claude registry observation only accepts major version 2
  (verified 2.1.358); other majors are skipped with diagnostics. Codex rollout
  parser tolerates unknown fields but assumes the verified `session_meta` first
  line; incompatible layouts are counted as `unreadable_headers` and skipped.
- **No historical backfill**: passive observers only look at live/recent
  metadata (look-back window), intentionally not importing old personal
  sessions.
- **Codex hook trust**: non-managed Codex hooks do not run until trusted via
  `/hooks` (or automation flag); `hooks install` cannot and must not bypass it.
- **Provider disable vs hooks**: disabling a provider leaves installed hooks in
  place (they become no-ops); uninstall explicitly removes them. Hooks still
  spawn the CLI per lifecycle event (~9 ms median measured) even when disabled.
- **Ignore-rule scope**: `branch:<glob>` hides the branch from coding summaries,
  but existing workspace/git events may still carry the branch name (unchanged
  core behavior); use repository private visibility for strict branch privacy.
  `project:<glob>` skips coding collection entirely.
- **Deterministic summaries only**: no LLM call, no prompt/source inspection; a
  user-supplied task title is the only free-form objective. `activity_summary`
  follows `privacy.share_summaries` and may be absent when summaries are off.
- **Dashboard**: live-verified via HTTP state + manual browser rendering during
  verification; the repository still has no automated browser rendering test
  (only `node --check` and state/API/SSE tests).
- **Codex live model backend**: local ChatGPT quota was exhausted during
  verification, so Codex turn completion was driven by a local scripted
  Responses-compatible endpoint while keeping the real `codex` binary, hooks and
  rollout metadata. Re-verify a real Codex model turn once quota is available.
- **First-release tools**: only Claude Code and Codex providers are implemented
  (plus reused Git/file provider); no dynamic plugin marketplace.

---

## 12. Reproduce / 复现

```sh
# automated tests
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -q -p mypulse-protocol --bin export-schemas -- schemas/v1 --check
python3 tests/cross_language/validate_samples.py

# live verification (real binaries, isolated configs, takes ~2.5 min)
cargo build --release
python3 scripts/verify_coding_activity.py \
  --bin-dir target/release --output docs/verification/coding-activity --strict
```
