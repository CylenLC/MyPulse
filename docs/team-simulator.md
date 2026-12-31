# Lightweight real-team activity simulator (developer tool) / 轻量级真实团队活动模拟工具（开发工具）

`scripts/simulate_team.py` runs a small, realistic, continuously active team
against an **isolated** MyPulse test environment so the Web Dashboard, desktop
client and collaboration features can be developed against real multi-user
data. Every simulated user is a real member enrollment, every device is a real
`mypulse` agent daemon with its own `--home`, and every event is produced by
real filesystem + Git + CLI operations — the simulator never writes to the
server database and never fabricates protocol events.

`scripts/simulate_team.py` 在一个**完全隔离**的 MyPulse 测试环境中持续运行一个小规模、真实活跃的团队，为 Web Dashboard、桌面客户端及协作功能开发提供真实多人数据。每个模拟用户都是真实成员注册，每台设备都是带独立 `--home` 的真实 `mypulse` Agent 守护进程，所有事件均由真实文件系统 + Git + CLI 操作产生——模拟器不直接写入 Server 数据库，也不伪造协议事件。

This is a developer tool, not a product: no new Rust crate, no simulator
platform, no graphical Simulation Console. It reuses the proven single-host
verification approach (real release binaries, real git repositories, real
HTTP/SSE) and is intentionally a single Python file plus one small helper
module.

这是一个开发工具而非产品：不新建 Rust crate、不建设复杂模拟平台、不提供图形化 Simulation Console。它复用已验证的单机验证方式（真实 release 二进制、真实 Git 仓库、真实 HTTP/SSE），刻意保持为一个 Python 脚本 + 一个小型公共辅助模块。

---

## 1. Quick start / 快速开始

```sh
# from the repository root (release binaries required: cargo build --release)
python3 scripts/simulate_team.py run --users 5 --projects 3      # default collaborative team
python3 scripts/simulate_team.py run --users 10 --speed 5 --seed 42
python3 scripts/simulate_team.py run --scenario collaborative --speed 2 --duration 600
python3 scripts/simulate_team.py run --scenario identity-presence --speed 3 --duration 60
python3 scripts/simulate_team.py status                          # live status / pids / state counts
python3 scripts/simulate_team.py stop                            # graceful stop, keeps env + logs
python3 scripts/simulate_team.py clean                           # stop + remove simulator-owned directory
```

`run` stays in the foreground, prints the Dashboard URL, environment path,
user/device/project counts, running processes and log paths, then prints a
status line every 15 s (configurable). Stop it with `Ctrl+C` or
`simulate_team.py stop` from another terminal; use `--duration SECONDS` for a
timed run. After a normal stop the environment (repos, homes, server DB, logs,
`state.json`) is **kept** for troubleshooting; `clean` verifies the simulator
marker and removes only that directory.

`run` 前台运行，启动后打印 Dashboard 地址、测试环境路径、用户/设备/项目数量、运行进程与日志路径，并每 15 秒输出一行状态（可配置）。可用 `Ctrl+C` 或另一终端执行 `simulate_team.py stop` 停止；`--duration SECONDS` 支持定时运行。正常停止后会**保留**测试环境（仓库、home、Server 数据库、日志、`state.json`）便于排查，`clean` 在校验模拟器标记后仅删除该目录。

Default layout (all under `--workdir`, default `<repo>/.team-sim`, gitignored):

```text
.team-sim/
  .team-sim-marker          # simulator ownership marker (used by clean/reset/run guards)
  state.json                # 0600: status, orchestrator/server/agent pids, live modes, config, admin token (local test only)
  config.json               # effective team model (users/devices/projects/branches/worktrees)
  servers/server.db         # isolated server SQLite (+wal/shm), servers/server.pid
  homes/<device>/           # per-device agent --home: config.toml, credentials.json, mypulse.db, daemon.sock/pid, daemon.log
  repos/<user>/<device>/    # authorized root per device: <project> clones + <project>-wt-<slug> linked worktrees
  seeds/<project>/          # local seed repositories (cloned to devices; never contacted as remotes)
  logs/actions.jsonl        # append-only logical action log (seed-reproducible)
  logs/server.log, logs/orchestrator.log
```

---

## 2. CLI reference / CLI 参考

| Command | Key options | Purpose |
|---|---|---|
| `run` | `--scenario collaborative\|identity-presence`, `--config FILE`, `--users N` (5), `--projects M` (3), `--devices-per-user N` (auto mixed 1–2), `--speed X` (1.0), `--seed S` (42), `--duration SEC` (0 = until stopped), `--workdir DIR`, `--port P`, `--server-url URL --admin-token T`, `--allow-remote-server`, `--no-server-faults`, `--bin-dir DIR`, `--status-interval SEC` (15), `--hour-seconds S` (20) | Start an isolated team environment and run the behaviour model. `identity-presence` is a fixed 2-user/3-device probe team for the five device presence states and remote identity migration |
| `status` | `--workdir DIR`, `--json` | Show dashboard URL, config, server/agent liveness, modes, RSS, log paths and live server state counts (members/devices online, repos, worktrees, sessions, overlaps, events, duplicates) |
| `stop` | `--workdir DIR`, `--bin-dir DIR` | Graceful stop via `stop.request` handshake; if the orchestrator is gone (abnormal exit) it safely stops recorded child processes instead. Keeps files/logs |
| `clean` | `--workdir DIR`, `--bin-dir DIR` | Stop (if needed) and remove the workdir **only** if it carries a valid `.team-sim-marker`; refuses foreign non-empty directories |

Safety guard rails in CLI / CLI 内置安全限制:

- `--workdir` must either be new/empty or a valid simulator directory; a
  non-empty foreign directory is refused. Existing stale simulator state is
  recovered (leftover children stopped) before reuse.
- `--server-url` defaults to refused unless loopback (`127.0.0.1`/`localhost`)
  and requires `--admin-token`; non-loopback needs an explicit
  `--allow-remote-server`. By default the simulator only spawns its own server
  on `127.0.0.1:<free port>` with a random admin token; production servers are
  never contacted.
- Agent Unix sockets (`homes/<device>/daemon.sock`) must fit `SUN_LEN` (~104
  bytes on macOS); `run` fails early with a clear message if `--workdir` is too
  long.
- `clean` refuses `/`, `$HOME`, the repository root and any directory without
  the marker.

---

## 3. Default collaborative scenario / 默认协作场景

`--scenario collaborative` with `--users 5 --projects 3` (defaults) uses a
hand-written roster with real collaboration relationships:

- **5 users**: Alice Chen, Bob Li, Carol Wang, Dave Zhang, Erin Liu
- **7 devices / agents**: Alice has `macbook` + `linux`; Carol has `macbook` +
  `studio`; Bob, Dave, Erin have one device each
- **3 projects** with fixed fake remotes (`https://github.com/mypulse-sim/<name>.git`):
  `atlas` (Python service), `orbit` (TypeScript dashboard), `relay` (Go SDK)
- **Multi-project users**: Alice (`atlas`, `orbit`), Bob (`atlas`, `relay`),
  Carol (`atlas`, `relay`)
- **Multi-device user aggregation**: Alice works on `orbit` from both devices
  (`feat/dashboard` and `docs/onboarding`); Carol works on `relay` from
  `carol-studio` while `carol-macbook` works on `atlas`
- **Same project, multiple users, different branches**:
  - `atlas`: Alice `feat/auth`, Bob `feat/storage`, Carol `fix/sync`
  - `orbit`: Alice `feat/dashboard` + `docs/onboarding`, Dave `feat/filters`
  - `relay`: Bob `feat/client`, Carol `docs/api-guide`, Erin `fix/timeout`
- **Linked worktrees per project at startup** (total 12 workspaces / 22 for
  the 10-user team):
  - `atlas`: Carol/MacBook `atlas-wt-cache` (`feat/cache`)
  - `orbit`: Dave/MacBook `orbit-wt-export` (`feat/export-csv`)
  - `relay`: Bob/MacBook `relay-wt-backoff` (`feat/backoff`)
- **Per-user profiles** differ in activity multiplier, pace, idle length,
  virtual work-hour window/phase, preferred project and offline probability;
  users switch between working, idle and offline (break or off-hours) over
  time. Work-window phases are staggered across users so off-hours windows
  mostly do not line up (measured 10-user 32-minute soak: avg 9.2/14 devices
  online, max 14, min 2 when breaks and off-hours briefly overlap; avg 5.9
  devices `working`).

`--users N --projects M` for other sizes deterministically generates a team
from the same pools (first five users/projects keep the roster above when
`M == 3` and `N >= 5`, extra users `frank`..`judy` are generated with the
seed; each project always gets ≥ 2 members and distinct branches). Example:
`--users 10 --projects 3` → 10 users, 14 devices, 3 projects, 22 initial
workspaces (4 users with 2 devices: alice, carol, grace, ivan).

`--users N --projects M` 其他规模会基于同一用户/项目池确定性生成（`M == 3` 且 `N >= 5` 时保留前 5 位用户/项目，其余按 seed 生成），每个项目至少 2 名成员且分支互不相同。例如 `--users 10 --projects 3` 生成 10 用户、14 台设备、3 个项目、22 个初始工作区（alice/carol/grace/ivan 各 2 台设备）。

---

## 4. Behaviour model / 开发行为模拟

Every device runs an independent actor thread with its own seeded RNG and its
own **logical clock** (`speed` maps logical seconds to wall time: `speed=5`
runs 5× faster). A work cycle follows:

```text
idle → editing → (staging) → (committing) → idle
```

- **File operations** (real filesystem): create new source/docs files, modify
  existing files, short-burst writes (3–5 appends within 40–90 ms, coalesced by
  the agent's 1 s debounce), delete tracked/untracked scratch files, rename
  tracked files with `git mv` (or `os.rename` for untracked files).
- **Git operations**: `git add -A` / `git add -A -- <file>` staging,
  `git commit` with generated conventional messages, branch create (`git
  checkout -b`) and switch, linked worktree add (`git worktree add -b
  <project>-wt-<slug>`) and remove (`git worktree remove --force` + branch
  delete).
- **Multi-user shared files**: each project has "hot" relative paths (e.g.
  `src/atlas/shared.py`, `src/shared/utils.ts`, `internal/retry/retry.go`,
  `README.md`) that all project members modify with higher probability, and
  generated branches keep shared prefixes (`feat/*`, `fix/*`, …), so the
  Dashboard shows real potential overlaps (`changed_files`, `related_branch`).
- **Project / workspace switching**: actors pick among their clones/worktrees
  with a weight for their preferred project and current workspace; a
  `switch_project` action is logged when they move.
- **Work sessions**: real `mypulse session start --objective ...` and
  `mypulse session finish --summary ...` CLI calls in the workspace directory
  (Chinese objectives/summaries), producing session timeline items.
- **Agent lifecycle**: agents are started at launch; a device can take a long
  offline break (25–45 logical seconds, agent gracefully stopped then
  restarted) or leave its virtual work-hours window (off-hours: agent stopped
  until the window reopens). Users also have short idle gaps every cycle. On a
  server/agent build with device presence (`presence` in `/devices`), a
  graceful `mypulse stop` sends `device.offline` so the device becomes
  `stopped` immediately; restarting increments the presence `generation`.
- **Server pause/resume**: a controller thread stops the managed test server
  for 5–9 logical seconds (at least 2.5 s wall) after a 35–55 logical-second
  warm-up and then again every ~120–200 logical seconds. Agents keep working,
  queue events in their local outbox and catch up after the server returns.
  Disable with `--no-server-faults` (also skipped for external servers and for
  the `identity-presence` probe scenario, where the server must stay available
  to observe `stopped` deterministically).
- **Scripted probes (custom configs / `identity-presence`)**: optional
  per-device probes at logical times can start/finish sessions, gracefully
  stop the agent, crash it (SIGKILL + restart after a real-time downtime), or
  change a clone's `origin` remote to trigger repository identity migration.
  See §4.1 / §5.
- **No synchronized lock-step**: every user/device has its own RNG stream,
  pace, idle, work phase and project preference, so events from different users
  interleave naturally.

**Not simulated / 不模拟**: pushes to remotes, GitHub webhooks/issues/PRs, LLM
summaries, real Claude Code/Codex processes, source-code content realism
(files are small deterministic placeholders).

### 4.1 Device presence & repository identity migration / 设备状态与仓库身份迁移

The simulator consumes the additive identity/presence interfaces documented in
`docs/identity-presence.md` (protocol remains `schema_version = 1`):

- **Five presence states** are read from `DeviceView.presence` (member
  `devices[].presence` in `/api/v1/mypulse/state` and `/api/v1/mypulse/devices`):
  - `working` — agent online and the device has an open (`active`/`blocked`)
    work session (simulator: real `mypulse session start`).
  - `idle` — agent online, heartbeats fresh, no open session (simulator:
    session finished / no session yet).
  - `stopped` — graceful agent shutdown (`device.offline` sent by new daemon on
    `mypulse stop`; simulator: graceful-stop probe and offline/off-hours breaks).
  - `unknown` — heartbeat overdue (`> 1.5 × heartbeat_interval_seconds`, with
    integer-second age semantics) but not yet past `offline_timeout`.
  - `offline` — past `offline_timeout` (6 s in the isolated test server), never
    seen or revoked. Simulator: SIGKILL crash probe without `device.offline`.
- The simulator counts **`devices_working` strictly as `presence == working`**
  and never derives "working" from `online`; `online` (true only for
  `working`/`idle`) is reported separately as `devices_online`.
- **Remote identity migration** is exercised by the `remote_migrate` probe:
  `git remote set-url origin <new_remote>` on one clone followed by the real
  `mypulse discover --json` CLI and a post-migration edit/stage/commit. On a
  capable build this must produce `repository.migrated`
  (`previous_repository_id` → new `repository_id`, re-emitted
  `worktree.discovered`), keep `workspace_id` and `local_repository_id`
  stable, re-point workspace/session/commit events to the new repository id,
  archive the old project row (`lifecycle='historical'`, `merged_into=<new>`),
  and remove the old/placeholder rows from the current `repositories` list.

**Built-in `identity-presence` scenario** (2 users, 3 devices, 2 projects;
server pauses disabled for determinism):

| Logical time | Device | Probe | What it demonstrates |
|---|---|---|---|
| 2.0 | alice-macbook | `session_start` on `atlas` | `working` (device has open session) |
| 8.0 | alice-linux | `remote_migrate` solo project `relay` → `https://github.com/mypulse-labs/relay-ng.git` | `repository.migrated`, stable workspace/local ids, old project archived, only `atlas` + `relay-ng` in current list |
| 20.0 | alice-macbook | `session_finish` | `idle` (online, no open session) |
| 32.0 | alice-macbook | `graceful_stop` (5.5 s real downtime) | `stopped` (explicit `device.offline`), then online after restart |
| 56.0 | alice-macbook | `crash` (SIGKILL, 12.5 s real downtime, then restart) | `unknown` → `offline` via heartbeat timeout, then `idle` after restart with a new generation |

`alice-linux` and `bob-macbook` keep doing normal randomised work in the
meantime (and must stay `working`/`idle`, never `stopped`/`unknown`/`offline`).
Because the probe timings are logical, running with `--speed 3` keeps the whole
sequence under ~45 s wall time; crash/graceful down-times are in real seconds
so the presence thresholds remain observable at any speed.

**Capability detection / fallback**: after initial discovery the simulator
inspects `GET /api/v1/mypulse/devices` for a `presence` field and records
`capabilities` in `state.json` and status JSON. Older binaries (without the
additive protocol) still work with `collaborative`: `status` prints
`presence: not exposed by this server build` and reports `online` only.
`identity-presence` fails fast with a clear message if the binaries lack
presence/migration support. Status JSON fields: `presence_supported`,
`presence` (counts per state), `devices_working`, `devices_online`,
`migration_events`, `offline_events`, `repositories_historical` (DB-backed
counts when the server is simulator-managed).

### Reproducibility / 可复现性

- Roster generation and every actor's action stream are deterministic
  functions of `--seed` (per-actor RNG seeds are `sha256(seed, "actor",
  device-name)`; controller RNG is `sha256(seed, "controller")`).
- Each actor advances a logical clock only by planned waits, so its logical
  action sequence does not depend on wall-clock scheduling or subprocess
  latency. Real-time cutoffs (`--duration`) can truncate only the tail; two
  runs with the same seed therefore produce identical per-actor prefixes.
- `logs/actions.jsonl` records every logical action (`actor`, `action`,
  `logical_t`, deterministic `detail`, plus a separate `meta` object with
  volatile data such as the short commit hash). `per_actor_sequence()` and
  `common_prefix_len()` in `simulate_team.py` implement the comparison used by
  the tests.
- Wall-clock timing (how many actions fit in `--duration` seconds), commit
  hashes/timestamps, server port, member/device UUIDs and event IDs are not
  expected to be identical; the seeded logical behaviour sequence is.

---

## 5. Configuration / 配置

- **Counts & scale**: `--users`, `--projects` (1–10 from the built-in project
  pool), `--devices-per-user` (exact N devices for everyone; default "auto":
  even-indexed users get a second device), `--seed`, `--speed`, `--duration`.
- **Environment**: `--workdir`, `--port`, `--server-url` + `--admin-token`,
  `--bin-dir`, `--status-interval`, `--hour-seconds` (logical seconds per
  simulated work-day hour, default 20 → 8-minute virtual day at speed 1).
- **Custom team model**: `--config FILE` (JSON) defines project membership,
  per-device branches and linked worktrees, user profiles and devices. See
  [`examples/team-sim.example.json`](../examples/team-sim.example.json).

```json
{
  "name": "tiny-collab",
  "seed": 7,
  "projects": [
    {"name": "atlas", "template": "python", "remote": "https://github.com/mypulse-sim/atlas.git",
     "worktrees": [{"device": "alice-macbook", "project": "atlas", "branch": "feat/export", "slug": "export"}]},
    {"name": "orbit", "template": "typescript"}
  ],
  "users": [
    {"handle": "alice", "name": "Alice Chen", "activity": 1.1, "pace": [3.0, 7.0], "idle": [1.5, 4.5],
     "work_hours": [6, 23], "work_phase": 0.5, "preferred_project": "atlas", "offline_prob": 0.05,
     "devices": [
       {"label": "macbook", "projects": [{"project": "atlas", "branch": "feat/auth"},
                                          {"project": "orbit", "branch": "feat/board"}]},
       {"label": "linux", "projects": [{"project": "orbit", "branch": "docs/guide"}]}
     ]}
  ]
}
```

Field notes / 字段说明:

- `projects[].template`: `python` | `typescript` | `go` (seed file trees,
  editable/removable file pools and creation directories). `remote` must be a
  fixed `https://`/`http://`/`git@` URL (only stored in `.git/config`; never
  contacted). `themes` optional; `worktrees[]` references a device that has a
  checkout of that project.
- `users[].devices[].projects[]`: string shorthand (`"atlas"`) or
  `{"project": "...", "branch": "..."}`. A device cannot list the same project
  twice — use a worktree for a second branch. `work_hours` is `[start, end]`
  in virtual hours (`0 <= start < end <= 24`, length 1–23.5 h);
  `work_phase` (0.05–0.95) chooses where in the window the user starts at
  logical time 0.
- `--config` cannot be combined with `--users/--projects/--devices-per-user`;
  `--seed` overrides the file's seed; `--speed`/`--duration` come from CLI
  flags (defaults 1.0 / 0).
- `probes` (optional list): scripted per-device actions executed at logical
  seconds `at` (sorted by time) — `session_start` (`project`, optional `theme`,
  `objective`), `session_finish` (`project`, optional `summary`),
  `graceful_stop` / `crash` (`downtime_real` in wall seconds) and
  `remote_migrate` (`project`, `new_remote` URL that must differ from the
  project's configured remote). Probes are validated like the rest of the
  model and logged to `actions.jsonl`:

```json
"probes": [
  {"device": "alice-macbook", "at": 5, "action": "graceful_stop", "downtime_real": 5.5},
  {"device": "alice-macbook", "at": 20, "action": "crash", "downtime_real": 12.5},
  {"device": "alice-linux", "at": 10, "action": "remote_migrate", "project": "relay",
   "new_remote": "https://github.com/mypulse-labs/relay-ng.git"}
]
```
- Invalid models fail fast with a descriptive error before any process starts.

---

## 6. Isolation & safety / 隔离与安全

- **Isolated by construction**: every process, repo, home, credential, SQLite
  database and log lives under `--workdir`; the repo working tree is never
  modified (only `.team-sim/` default dir, gitignored). Agents run with
  `MYPULSE_CREDENTIAL_BACKEND=file`, `discovery.auto_scan_home=false`,
  `sharing.default_visibility=team`, and roots limited to their own
  `repos/<user>/<device>` directory. `MYPULSE_*` environment variables from the
  developer shell are stripped; git runs with `GIT_CONFIG_GLOBAL=/dev/null`,
  `GIT_CONFIG_NOSYSTEM=1`, `GIT_TERMINAL_PROMPT=0`.
- **No real identities / remotes**: members are created through the test
  server admin API with fake names/handles; git commits use
  `<name> <handle@sim.invalid>`; clones are made from local seed repos and
  their `origin` is set to a fixed fake `https://github.com/mypulse-sim/...`
  URL. The actor git helper never executes `push/pull/fetch`; no network
  remote is ever contacted.
- **Test-only timings**: the isolated server sets
  `MYPULSE_OFFLINE_TIMEOUT_SECONDS=6`; agents set `watcher.debounce_seconds=1`,
  `sync.flush_window_seconds=1`, `sync.heartbeat_seconds=2`,
  `sync.offline_timeout_seconds=6` so dashboard updates and offline states are
  observable in a short demo. These are isolated test configs, not product
  defaults.
- **Clean shutdown**: `SIGINT`/`SIGTERM` and the `stop` handshake set a stop
  event; actors exit their logical sleeps immediately, all daemons are stopped
  through real `mypulse stop`, stale pids are verified (`proc_pidpath` basename
  check) before any signal, and the managed server is terminated. `stop`
  verifies no agent daemon or server remains.
- **Abnormal-exit recovery**: the managed server is started in its own session
  (like the verification harness) and daemons detach themselves, so a
  hard-killed orchestrator leaves them running. `state.json` records every
  pid/home; `status` reports `STALE`, `stop` safely stops only simulator-owned
  processes (verified by executable name and paths inside the workdir), and
  `clean` removes the directory only after they are gone. A later `run` on the
  same workdir also performs this recovery automatically.
- **Marker-protected `clean`**: `clean` refuses any directory without a valid
  `.team-sim-marker` (`{"tool": "mypulse-team-simulator"}`), and refuses `/`,
  `$HOME`, or the repo root.

---

## 7. Resource consumption / 资源消耗

Measured on the development machine (Apple M1 Pro / 10 cores / 16 GiB / macOS
arm64, release binaries, all processes loopback on one host). The 10-user
column comes from the 32-minute soak against PR #9 identity/presence binaries;
aggregate metrics are in
[`docs/team-simulator/soak-10users.json`](team-simulator/soak-10users.json)
(raw 5 s monitor samples were trimmed from the committed artifact; CPU/RSS
figures below were measured on that instrumented first soak only).

| Metric | 5 users / 7 agents default (`--seed 42 --speed 1.5`) | 10 users / 14 agents soak (`--seed 42 --speed 1`, 32 min) |
|---|---|---|
| Agent daemon RSS | ~12.0–13.6 MiB each | avg 13.9 MiB, max 15.4 MiB per daemon; 14-daemon sum avg 123.3 MiB, max 190.2 MiB |
| Server RSS | ~10 MiB | avg 13.7 MiB, max 18.1 MiB |
| Simulator orchestrator | ~20–25 MiB (Python) | Python process, not part of the agent/server RSS samples |
| CPU | idle agent daemons < 0.1 % each; git subprocess bursts during edits | daemon CPU avg 0.001 % each (0.01 % total; actual work is in git/CLI subprocesses + orchestrator) |
| Disk | ~7 MiB env after ~2 min | 79 MiB on disk after 32 min (`du`: repos 25, homes 29, servers 22, logs 3, seeds 0.5 MiB); server DB incl. WAL max 21.9 MiB |
| Workload | ~250–450 server events in ~60 s | 11,158 logical actions, 1,399 commits, up to 17,115 events, 120 intentional offline stops (all resumed), 12 server pause/resume cycles, 0 action errors, 0 duplicate event IDs |
| Device presence (avg of 381 running samples) | — | online 9.2/14 (min 2, max 14): `working` 5.9, `idle` 3.3, `stopped` 4.4, `unknown` 0.0, `offline` 0.3 |
| Unexpected process exits | 0 | 0 (24 raw monitor flags all correlated to intentional `agent_stop` or shutdown within ±1.5 s; `state.json` is flushed every 1.5 s) |

Notes / 说明:

- RSS is sampled with macOS `libproc` (`proc_pidinfo`), same as
  `scripts/verify_e2e.py`.
- `--speed` mainly increases CPU and disk churn (more Git commits/events per
  wall second); memory is dominated by the number of agent daemons (~13–14 MiB
  per device + ~10–18 MiB for the server).
- Workspace disk usage equals `du -sh <workdir>`; each environment keeps its
  own SQLite DBs/logs until `clean`. The 11k-action soak produced a 79 MiB
  environment, removed completely by `clean`.
- The 5-user column is from a live `--speed 1.5` demo run; numbers vary with
  speed, duration and how many devices are in offline breaks / off-hours.

---

## 8. Verification, tests & acceptance evidence / 验证、测试与验收证据

Automated tests (`tests/team_simulator/test_simulate_team.py`, stdlib
`unittest`):

```sh
python3 -m unittest discover -s tests/team_simulator -v
# unit-only (no binaries needed):
MYPULSE_SIM_SKIP_INTEGRATION=1 python3 -m unittest discover -s tests/team_simulator -v
```

- **Unit tests (14)**: default 5-user roster (7 devices, multi-project users,
  multi-device users, ≥ 2 members and distinct branches per project, initial
  worktree per project), 10-user generation & seed determinism, device-count
  override, custom config loading/validation (11 invalid cases), probe
  validation (8 invalid cases) & `identity-presence` model, work-window math,
  action-log signature helpers, marker/reset guards, `clean` refusal on
  foreign directories, `run` refusal on foreign workdir / non-loopback
  `--server-url` / `identity-presence` count overrides.
- **Integration tests (3)** with real release binaries:
  - `run --users 5 --projects 3 --speed 5` started as a subprocess → live
    `status --json` shows 5 members, 7 devices, 3 repositories, no unexpected
    down agents, real events and duplicate-free DB; `stop` via handshake
    (`graceful=True`) leaves zero daemons/server; env kept; `clean` removes it.
  - Seed reproducibility (`--seed 7 --users 2 --projects 1` twice → per-actor
    action sequences match as full common prefixes) and abnormal-exit recovery
    (`SIGKILL` orchestrator → `status` stale → `stop` cleans leftover children
    and server → `clean`).
  - `identity-presence` probe scenario (auto-skips when the binaries lack the
    additive presence protocol): polls `/devices` and `/state` and asserts all
    five presence states for `alice-macbook` (including `unknown` → `offline`
    → recovered `idle` after the crash restart), `online == (presence in
    working/idle)`, other devices never leaving working/idle, remote migration
    of `relay` → `relay-ng` with stable `workspace_id`/`local_repository_id`,
    `repository.migrated` payload, old repository `lifecycle=historical` +
    `merged_into`, post-migration commits mapped to the new id,
    `device.offline` + heartbeat `generation` events, and `status` presence
    fields (`devices_working == presence.working`).
- **Regression**: `scripts/verify_e2e.py` was not modified by line B. After
  PR #9 merged into `main` (`2b1fd57`), `origin/main` was merged into
  `feat/team-simulator` and release binaries were rebuilt; running
  `python3 scripts/verify_e2e.py --phase all --no-build` on the merged tree
  passes **34/34 PASS** (A/B/C all phases, 0 FAIL).
- **PR #9 compatibility**: before merge, all 17 tests passed against binaries
  built from PR #9 (`35cefec`); after merging `origin/main` (`2b1fd57`,
  including `c70c82b`/`6b1e94a`/`236dd79`) and rebuilding, all **17/17 tests
  pass** (14 unit + 3 integration, including the presence/migration probe
  test). Details and remaining risks are in §11.
- **Soak**: 10 users / 14 real agents, seed 42, speed 1, 32 minutes continuous
  (1920 s wall; monitor sampled 1916 s / 381 running samples) against PR #9
  identity/presence binaries with the final tuned work-window phases. Result:
  **0 unexpected process exits, 0 action errors, 0 duplicate event IDs**, 11,158
  actions / 1,399 commits / 17,115 events, 120 intentional offline stops all
  resumed, 12 server pause/resume cycles; avg 9.2/14 devices online (max 14,
  min 2) with 5.9 `working` on average (`presence == working`). All 24 raw
  monitor liveness flags fall within ±1.5 s of an intentional `agent_stop` or
  graceful shutdown (snapshot lag) — listed in the JSON artifact. Raw metrics:
  [`docs/team-simulator/soak-10users.json`](team-simulator/soak-10users.json).
  A second 30.4-minute soak against the final merged-main binaries (after
  `origin/main` was merged into `feat/team-simulator`) confirmed the same
  behavior: 10,985 actions / **0 errors** / 16,775 events / 0 duplicate event
  IDs, avg 9.3/14 devices online (see `merged_main_soak` in the JSON).
- **Screenshots** (actual Dashboard rendered from a live default run,
  captured with the existing headless-Chrome verification helper `scripts/capture_dashboard.py`):
  - [`screenshots/team_sim_members.png`](team-simulator/screenshots/team_sim_members.png)
    — Members view: 5 users, 7 devices online, Alice & Carol with two devices,
    worktrees/branches, active sessions, uncommitted changes.
  - [`screenshots/team_sim_projects.png`](team-simulator/screenshots/team_sim_projects.png)
    — Projects view: 3 projects with multi-member aggregation, branches,
    worktrees and cross-member potential overlaps.
  - [`screenshots/team_sim_activity.png`](team-simulator/screenshots/team_sim_activity.png)
    — Activity timeline: real commits, sessions, worktree creation across
    users.

### Acceptance checklist mapping / 验收标准对照

| Requirement | Evidence |
|---|---|
| One command starts ≥ 5 real agents | `run --users 5 --projects 3` starts 7 daemons (integration test + screenshots) |
| ≥ 10 simulated users continuous | `--users 10` soak: 10 members, 14 daemons, 32 min (`soak-10users.json`) |
| Dashboard continuously shows multi-user activity | screenshots + soak stats (activity/cursor/events keep increasing; SSE-backed dashboard) |
| Same project multi-user & multi-device aggregation | default roster (`atlas` 3 members / `orbit` Alice 2 devices + Dave / `relay` 3 members) verified in state + DB + screenshots |
| Fixed seed reproduces logical behaviour | integration test compares per-actor sequences across two runs; unit tests for deterministic roster |
| ≥ 30 min continuous, no unexpected exits | 32 min soak (10 users / 14 agents, PR #9 binaries), monitor checks `status --json` every 5 s; 0 unexplained exits (flags correlated to intentional stops/shutdown), 0 errors, 0 duplicates; plus 30.4 min soak on final merged-main binaries (0 errors / 0 duplicates, no unexpected exits before external interrupt) |
| No leftover agent child processes after normal stop | `stop`/`shutdown` checks; integration test asserts zero daemons & server gone |
| Isolated from real user env | workdir-only processes/repos/homes/creds/DB; loopback-only server; env sanitization; marker-protected clean |
| No regression to `verify_e2e.py` | file untouched; `--phase multi --no-build` → 9/9 PASS |

---

## 9. Supported scenarios & known limitations / 支持场景与已知限制

**Supported / 支持**

- Built-in `collaborative` scenario with configurable users (1→12+), projects
  (1–10), auto or fixed devices-per-user, speed, seed, duration. Users
  participate in one or more projects, some use two devices, and work-window
  phases are staggered for steady availability.
- Built-in `identity-presence` probe scenario (fixed 2 users / 3 devices /
  2 projects): covers all five device presence states (`working`, `idle`,
  `stopped`, `unknown`, `offline`), crash → restart recovery, and a clean
  remote identity migration on a solo project; scheduled server pauses are
  disabled for determinism.
- Custom JSON team model with explicit membership, branches and linked
  worktrees per device/project, plus optional scripted `probes`
  (`session_start`, `session_finish`, `graceful_stop`, `crash`,
  `remote_migrate`).
- Attaching to an existing loopback test server via
  `--server-url http://127.0.0.1:<port> --admin-token <test-admin>` (the
  simulator then manages only its own members/agents/repos and never stops the
  external server; scheduled server pauses are skipped).
- Scheduled server pause/resume faults, agent offline breaks, off-hours
  agent stop/start, worktree churn, branch churn, session lifecycle, graceful
  stop (`stopped`) and SIGKILL crash (`unknown` → `offline` → recovered)
  presence transitions.

**Known limitations / 已知限制**

- **Protocol capabilities**: the presence and migration coverage requires
  Agent/Server binaries with the additive identity/presence protocol
  (`docs/identity-presence.md`, `schema_version` still 1). The simulator
  detects `presence` at runtime; on older server builds `status` falls back to
  `online`-only output and `identity-presence` fails fast with a clear
  message. The default `collaborative` scenario still uses fixed remotes;
  remote migration is opt-in via `identity-presence` or custom `probes`.
- **Migration scope**: only the clone whose `origin` changes migrates; other
  clones of the same logical project keep the old remote and keep the old
  project active. The `identity-presence` scenario therefore migrates a solo
  project. ACL-conflict rejection paths (private → existing team repo) and
  migrate-away-and-back cycles are covered by PR #9 server tests, not by the
  simulator probes.
- **Presence timing is real time**: `stopped` appears immediately only when
  the daemon can deliver `device.offline` (server reachable; bounded ≤1.2 s
  wait). If the server is paused while an agent stops, presence falls back to
  `unknown`/`offline` by heartbeat timeout. `unknown` requires heartbeat age
  `> 1.5 × heartbeat_interval_seconds` (integer seconds, so age ≥ 4 s with the
  test heartbeat of 2 s) and `offline` requires age > test `offline_timeout`
  (6 s). Probe crash / graceful downtimes are specified in real seconds
  (12.5 s / 5.5 s) so they remain observable at high `--speed`.
- **Worktree removal visibility**: after `git worktree remove`, the agent's
  workspace is deactivated by its reconciliation cycle (default 60 s); the
  Dashboard may briefly list the removed worktree until then. This is existing
  agent behaviour, not a simulator defect.
- **Virtual work-hours / speed**: off-hours stop and resume agents at the
  window boundary at cycle granularity (an actor may finish its current cycle
  first). `hour_seconds` defaults to 20 logical seconds per virtual hour
  (8-minute virtual day at speed 1). Off-hours periods and explicit offline
  breaks can occasionally overlap across users, briefly lowering the number
  of online devices.
- **Test-only timing parameters**: debounce 1 s, flush 1 s, heartbeat 2 s,
  offline timeout 6 s; these differ from shipped defaults (2 s / 3 s / 60 s /
  180 s) for demo responsiveness and are set only in isolated agent homes.
  With shipped defaults a crash probe would need a downtime longer than 180 s
  to reach `offline`.
- **Process metrics/identity** use macOS `libproc`; on Linux the helper falls
  back to "not available" for RSS and refuses signals to unverified pids, so
  stop/clean may be more conservative there (the verification report already
  notes Linux is unvalidated for this project).
- **Scale**: designed for one host and roughly 1–20 agents (memory ~12–14 MiB
  per agent). There is no distributed mode; for larger teams use
  `scripts/load_test.py` or a real multi-host deployment.
- **No content realism**: generated source files are small placeholders; no
  build/test/lint commands are run and no LLM/GitHub activity is simulated.
- **Only two built-in scenarios** (`collaborative`, `identity-presence`);
  custom teams and probe schedules are expressed via `--config`.
- **External server mode**: the simulator cannot pause/resume or stop the
  external server and cannot read its DB for migration/lifecycle counts; API
  presence stats still work. Use the default managed mode for full checks.
- When `stop` is issued while the managed server is paused by the fault
  controller, shutdown handles the stopped server safely; the pause is logged.

---

## 10. Reused verification capabilities & file map / 复用的验证能力与文件说明

| New file | Role |
|---|---|
| `scripts/simulate_team.py` | CLI (`run/status/stop/clean`), team model/roster generator + config validation + probes, project templates, deterministic behaviour model (actor threads), capability detection, controller (server pause/resume), state persistence, recovery/clean logic |
| `scripts/mypulse_harness.py` | Small dependency-free helper module extracted from the patterns proven in `scripts/verify_e2e.py`: `proc_info`/`proc_pidpath`/pid identity checks (libproc), sanitized envs (`clean_env`/`git_env`), `http_req`, `wait_for`, `free_port`, real-git repo helpers (`new_repo`/`clone_repo`/`git`), `Server` and `Agent` process wrappers (`--home`, init/config/start/stop/status/repos/worktrees), `SSEClient` |
| `tests/team_simulator/test_simulate_team.py` | 14 unit tests + 3 real-binary integration tests (stdlib `unittest`; presence/migration test auto-skips on older binaries) |
| `examples/team-sim.example.json` | Example custom team config |
| `docs/team-simulator.md` | This guide |
| `docs/team-simulator/screenshots/*.png` | Live Dashboard screenshots (members / projects / activity) captured against PR #9 binaries with presence labels |
| `docs/team-simulator/soak-10users.json` | Aggregate summary of the 10-user 32-minute soak (instrumented, PR #9 binaries) + `merged_main_soak` record for the 30.4-minute merged-binary validation; raw 5 s monitor samples trimmed to keep the PR lean |
| `.gitignore` | ignores `/.team-sim/` |

**Reused capabilities from verification / 复用现有验证基础设施**:

- Same isolated temp/workdir pattern with real release binaries
  (`mypulse`, `mypulse-daemon`, `mypulse-server`), real git repos/clones/
  worktrees and real HTTP/SSE checks.
- Same per-device `--home` isolation, `MYPULSE_CREDENTIAL_BACKEND=file`,
  `auto_scan_home=false`, random free port, random admin token, member +
  one-time token enrollment (including second-device tokens for the same
  member), agent config keys and `offline_timeout` test override.
- Same process liveness approach (macOS `libproc` because `ps` is not always
  permitted), `wait_for` polling, SSE client and cleanup conventions.
- `scripts/verify_e2e.py` and `scripts/capture_dashboard.py` (now on `main`
  after PR #9 merged) are reused as-is for regression verification and
  screenshot capture; `verify_e2e.py` was not rewritten.
  `scripts/mypulse_harness.py` is the small common helper module for the
  simulator; `verify_e2e.py` can optionally import the same helpers in a
  follow-up to avoid duplication.

**Issues / follow-ups recorded for other lines / 记录给其他开发线的问题**:

- No new core defect was required to be fixed for this work; no core identity
  model, protocol, DB schema, server code or desktop code was modified.
- `ISSUE-1` (remote change identity migration) and `ISSUE-2` (graceful stop
  presence) are addressed by PR #9; line B validates them via the
  `identity-presence` scenario against PR #9 binaries while keeping
  `collaborative` on fixed remotes for compatibility with older builds.
- `ISSUE-3` (untracked files not listed in `changed_files`) still applies:
  brand-new files appear as `untracked_files` counts until staged/committed;
  created files become visible in changed files once committed.
- `ISSUE-4` (historical repository rows): the current `/repositories` list now
  only returns active repositories with real metadata; historical rows remain
  resolvable in the DB for timeline names and ACL.

---

## 11. Compatibility with identity, presence & migration (PR #9) / 与最新公共接口的兼容性

Checked against PR #9 (`fix/identity-presence`, `docs/identity-presence.md`);
`schema_version` remains 1 and all additions are backward compatible.

| Public interface change | Simulator usage / impact | Adjustment made |
|---|---|---|
| New events `repository.migrated`, `device.offline` | Not fabricated; produced by real `git remote set-url` + `mypulse discover` and real `mypulse stop` / SIGKILL; inspected read-only from server DB for stats & tests | Added probes `remote_migrate`, `graceful_stop`, `crash`; stats `migration_events`, `offline_events` |
| Heartbeat / snapshot `generation` | Verified latest heartbeat payload carries `generation`; restart after crash/graceful stop exercises a new generation | Test asserts `generation` in heartbeat payload and recovery after crash |
| `DeviceView.presence` (`working` / `idle` / `stopped` / `unknown` / `offline`) | Present on `/devices` and `/state` member devices; drives all presence metrics | `collect_stats` counts each state; `devices_working` is strictly `presence == working`; `status` prints presence breakdown |
| `DeviceView.online` now true only for `working`/`idle` | `devices_online` keeps its meaning (online, not necessarily working); tests assert `online == (presence in working/idle)` | Status/docs explicitly separate `online` from `working`; never derive working from online |
| `repositories.lifecycle` / `merged_into`; active-only current list | Tests verify `/state.repositories` drops the old repo after migration and that the old row is `historical` with `merged_into=<new>`; new row `active` | Identity-presence assertions on API + DB; stats `repositories_historical` (tolerant of older schema) |
| SQLite migration v5 | Server DB is created fresh by the managed server; simulator only reads it read-only for stats/tests | No simulator writes to the server DB; lifecycle/migration queries guarded for older DBs |
| Stable `workspace_id` / `local_repository_id` during migration | Verified before/after migration via `/state` and `workspaces` table | Test asserts both IDs unchanged while `repository_id` changes |
| Graceful stop notifies Server (`device.offline`, ≤1.2 s bounded) | `Agent.stop()` timeout (15 s) covers the bounded notification wait; offline/off-hours breaks now show `stopped` immediately | Probe scenario keeps server available (server pauses disabled) so `stopped` is deterministic |
| Gateway schema/SDK unchanged (CLI/IPC/`--home` etc.) | No changes needed | — |

**No core identity model, protocol, SQLite schema, server code or desktop code
was modified by line B.** Only `scripts/simulate_team.py`, the test suite,
example/docs/screenshots and `.gitignore` were changed.

**Merge status & remaining integration risks / 合并状态与剩余集成风险**

- PR #9 merged into `main` as `2b1fd57` (including the later server-side
  hardening commits `c70c82b`, `6b1e94a`, `236dd79`). `origin/main` was merged
  into `feat/team-simulator`, release binaries were rebuilt, and on the merged
  tree:
  - `python3 -m unittest discover -s tests/team_simulator -v` → **17/17 OK**
    (including `identity-presence` presence/migration probe test);
  - `python3 scripts/verify_e2e.py --phase all --no-build` → **34/34 PASS**.
- Remaining integration risks:
  - Presence timing depends on isolated test timings (heartbeat 2 s, offline
    timeout 6 s). With shipped defaults (60 s / 180 s) probe downtimes would
    need to be longer to observe `unknown` / `offline`.
  - Migration ACL-rejection paths (private → existing team project),
    migrate-away-and-back cycles and partial multi-clone migrations are
    covered by server/core tests in PR #9, not by simulator probes; the
    simulator migrates a solo project once.
  - Desktop (line C) and coding-activity (line D) must consume `presence`,
    `workspace_id` and `local_repository_id` in their own code; the simulator
    only provides the real multi-state/migration data stream and tests for
    them.
  - Soak evidence was collected against PR #9 binaries built from `35cefec`
    (public interface identical to merged `2b1fd57`); the merged binaries were
    additionally validated by the full test suite + `verify_e2e.py --phase all`
    (34/34) **and by a 30.4-minute merged-binary soak** (10 users / 14 agents,
    seed 42, 10,985 actions / 0 errors / 16,775 events / 0 duplicate event IDs,
    avg 9.3/14 devices online; recorded in `merged_main_soak` inside
    [`soak-10users.json`](team-simulator/soak-10users.json)). That soak reached
    30.4 of 32 planned minutes and was ended by an external operator interrupt
    (not a simulator crash); with no monitor attached for that run, the
    instrumented CPU/RSS numbers above come from the first soak. Note: the
    merged API intentionally does not expose `lifecycle`/`merged_into` over
    `/repositories` (the endpoint filters `lifecycle='active'`); repository
    migration state is verified via the SQLite DB and `repository.migrated`
    events, as the integration test does.
