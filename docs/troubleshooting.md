# Troubleshooting

Start with:

```sh
mypulse status
mypulse doctor
```

`mypulse doctor` checks config, home permissions, credential backend, git,
every scan root, server reachability, clock skew and whether the server accepts
the device credential. When the daemon is stopped it runs a reduced offline
check. `--json` gives machine-readable output.

## Daemon

**`another mypulse daemon is already running`**
A daemon already holds `<home>/daemon.lock`. Check `mypulse status`. If it is
wrongly considered running, stop it (`mypulse stop`) or verify no `mypulse
daemon` process exists (`ps aux | grep mypulse`). Do not delete the lock while a
daemon is alive.

**`daemon did not start within 15s`**
Read the log; its path is printed by `mypulse status --json` (`log_path`,
default `<home>/daemon.log`) or `mypulse config show`.
- `configuration not found … run mypulse init` — initialize first.
- `address already in use` / stale socket — the lock check precedes socket bind;
  a stale `daemon.sock` is removed automatically when no daemon holds the lock.
- Permission errors on `<home>` — `chmod 700 <home>`.

**`daemon is not running (cannot connect to …/daemon.sock)`**
Run `mypulse start` or `mypulse install`. The socket is created only by the
daemon; CLI session commands and hooks need it. Hook commands print a warning
and exit 0 instead of failing your agent.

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

## Sync & authentication

**Status shows `Sync: unauthenticated`**
No credentials in the credential store. Run `mypulse login --token <token>`
(ask the operator for a fresh token). After re-login the running daemon reloads
credentials automatically.

**Status shows `Sync: unauthorized`, last error "device credential rejected"**
The device was revoked (`mypulse-server device revoke`, dashboard admin, or
yours from another machine) or its token was rotated by re-registering the same
device id. Pending events stay queued locally. Get a new enrollment token and
run `mypulse login --token …`: the same device id is re-registered, the token
is rotated, and queued events flush automatically.

**Status shows `Sync: backoff` / `offline`**
`mypulse doctor` shows whether `/healthz` is reachable, latency and clock skew.
Check `server.url` in `mypulse config show`, proxy/TLS certificates, firewall.
The client backs off exponentially (1 s → 60 s cap, ±25% jitter) and recovers
automatically. `mypulse sync flush` tries to drain immediately and reports the
remaining queue and last error.

**Events are accepted but not visible**
- Check `mypulse sync status` for `rejected`/`dropped` counters.
- Check whether the device is paused (`mypulse status`).
- Verify the right server: credentials are bound to the server URL they were
  registered with; changing `server.url` requires `mypulse login` again.
- If the repository is restricted (ACL), your device token only sees it when
  granted; the dashboard/admin still sees everything.

**Clock skew warnings in doctor**
The server compares nothing security-critical against client time, but
`occurred_at` is used for late-event ordering. Fix NTP if skew exceeds 60 s.

## Discovery & watching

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

**A repository disappeared from the list**
If a root is unreadable/missing (unmounted volume), repos under it are kept
rather than removed. Otherwise deleting/moving a repository out of roots emits
`repository.removed`/`worktree.removed` and deactivates it. Re-creating it and
running `mypulse discover` re-registers it with the same repository identity
(same remote) — workspace ids are new.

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

**Large repositories**
Git commands time out after `discovery.git_timeout_seconds` (5 s) and at most
`discovery.max_concurrent_git` (3) run at once. Huge untracked trees only
affect untracked counts; excluded directories are not watched. Raise the
timeout for very large repos if state stops updating.

## Sessions & agent hooks

**`no open session found; run mypulse session start first`**
Session commands without `--session` apply to the newest open session of the
worktree containing the current directory. Start one first, pass `--session
<id|prefix>` or run from inside the right worktree.

**Hook does nothing**
- The daemon must be running; run `mypulse hook <adapter> --event …` manually
  with `MYPULSE_HOOK_STRICT=1` and JSON on stdin to see errors.
- Claude Code: confirm hooks are active with `/hooks`; command must be
  `mypulse hook claude-code` and `mypulse` on the PATH visible to Claude Code
  (GUI-launched apps may not see `~/.local/bin`; use an absolute path).
- Codex: confirm `notify` is supported and configured in your Codex version.
- Unknown hook event names are ignored by design.

**A session shows `stale`**
No report for `session.stale_seconds` (default 1800 s). For agents, ensure
heartbeat-producing hooks (e.g. `UserPromptSubmit`, `Stop`) are configured, or
run `mypulse session update` periodically. Adjust `session.stale_seconds`.

**Objective shows "objective not reported"**
Expected when the harness cannot provide semantics: pass `--objective` to the
hook command or report updates via `mypulse session update --objective …`.
MyPulse never derives objectives from prompts.

## Dashboard

**Page asks for a token / API returns 401**
The server has `MYPULSE_DASHBOARD_TOKEN` configured. Append
`?token=<dashboard-token>` to `/dashboard` (the page stores it in
sessionStorage) or configure a reverse proxy that injects the token. Device
credentials do not unlock the dashboard.

**Live updates stop / "Reconnecting…"**
The browser EventSource reconnects automatically and sends `Last-Event-ID`.
The server replays missed updates from `stream_log`, or sends a fresh `state`
frame if the cursor is too old. Check reverse-proxy buffering for
`/api/v1/mypulse/stream` and keep HTTP/1.1 with a long read timeout.

**GitHub data missing**
- Webhook secret must match `MYPULSE_GITHUB_WEBHOOK_SECRET`; invalid signatures
  return 401. Check recent deliveries in GitHub (redeliver with a new delivery
  id if needed — duplicates by id are ignored).
- Repository `owner/name` must match the canonical remote of the local clone
  (case-insensitive).
- Member attribution requires `github_login` on the member.
- The polling fallback needs `MYPULSE_GITHUB_TOKEN` + `MYPULSE_GITHUB_REPOS`.

## Server

**`admin API disabled`** — set `MYPULSE_ADMIN_TOKEN` on the server (or use
`mypulse-server` CLI commands on the host).

**Database locked / busy** — the server allows 5 s busy timeout. Avoid running
long external writes on the same file; use the CLI for admin operations.

**Reset a development server** — stop it, delete the database file, restart;
re-create members and re-login clients (`mypulse login --token …`). Client
outboxes keep pending events and flush after login.

## Getting diagnostics for a bug report

```sh
mypulse status --json
mypulse doctor --json
mypulse sync status --json
mypulse config show            # contains no secrets
tail -n 100 "<home>/daemon.log"
```

Do not paste `credentials.json`, enrollment tokens, device tokens or the server
`.env` into bug reports.
