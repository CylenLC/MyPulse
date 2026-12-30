# Server deployment guide

The reference server (`mypulse-server`) is a single Rust binary backed by
SQLite. It needs no Redis, Kafka or external database. For production use,
put it behind a TLS-terminating reverse proxy and require authentication.

## 1. Build / install

```sh
cargo build --release
install -m 755 target/release/mypulse-server /usr/local/bin/mypulse-server
# optional client binaries for local testing:
install -m 755 target/release/mypulse target/release/mypulse-daemon ~/.local/bin/
```

## 2. Configuration (environment variables)

| Variable | Purpose | Default |
|---|---|---|
| `MYPULSE_BIND` | Listen address (`127.0.0.1:8787` recommended behind a proxy) | `127.0.0.1:8787` |
| `MYPULSE_SERVER_DB` | SQLite database path | platform data dir `/mypulse-server/mypulse.db` |
| `MYPULSE_ADMIN_TOKEN` | Enables admin API + operator auth (use a long random value) | unset (admin API disabled) |
| `MYPULSE_DASHBOARD_TOKEN` | Requires this token for dashboard/read endpoints (`Bearer` or `?token=`) | unset (open reads — trusted networks only) |
| `MYPULSE_GITHUB_WEBHOOK_SECRET` | HMAC-SHA256 secret for `/api/v1/mypulse/github/webhook` | unset (webhook disabled) |
| `MYPULSE_GITHUB_TOKEN` + `MYPULSE_GITHUB_REPOS` | Optional REST polling fallback (comma-separated `owner/name`) | unset |
| `MYPULSE_GITHUB_CLIENT_ID` + `MYPULSE_GITHUB_CLIENT_SECRET` | Enable GitHub OAuth sign-in (dashboard + `mypulse login`). Register an OAuth App with callback `https://<host>/auth/github/callback` | unset (sign-in disabled) |
| `MYPULSE_GITHUB_POLL_SECONDS` | Polling interval | `900` |
| `MYPULSE_OFFLINE_TIMEOUT_SECONDS` | Device online threshold | `180` |
| `MYPULSE_PUBLIC_URL` | Printed webhook base URL | request base URL |

Generate tokens with `openssl rand -hex 32` (or `python3 -c 'import secrets;print(secrets.token_hex(32))'`).

Example run:

```sh
export MYPULSE_SERVER_DB=/var/lib/mypulse/mypulse.db
export MYPULSE_ADMIN_TOKEN="$(cat /etc/mypulse/admin-token)"
export MYPULSE_DASHBOARD_TOKEN="$(cat /etc/mypulse/dashboard-token)"
export MYPULSE_GITHUB_WEBHOOK_SECRET="$(cat /etc/mypulse/webhook-secret)"
mypulse-server serve --bind 127.0.0.1:8787
```

## 3. Run as a service (systemd example)

```ini
# /etc/systemd/system/mypulse-server.service
[Unit]
Description=MyPulse dashboard server
After=network-online.target

[Service]
User=mypulse
Group=mypulse
StateDirectory=mypulse
Environment=MYPULSE_BIND=127.0.0.1:8787
Environment=MYPULSE_SERVER_DB=/var/lib/mypulse/mypulse.db
EnvironmentFile=/etc/mypulse/server.env
ExecStart=/usr/local/bin/mypulse-server serve
Restart=on-failure
RestartSec=3
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

`/etc/mypulse/server.env` (mode 0600): `MYPULSE_ADMIN_TOKEN=…`,
`MYPULSE_DASHBOARD_TOKEN=…`, `MYPULSE_GITHUB_WEBHOOK_SECRET=…`.

## 4. TLS reverse proxy (Caddy example)

```
pulse.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

Nginx equivalent: proxy `https://pulse.example.com` to `http://127.0.0.1:8787`
with `proxy_buffering off;` for `/api/v1/mypulse/stream` (SSE), HTTP/1.1 and a
long `proxy_read_timeout`. Do not cache `/api/v1/mypulse/*`.

## 5. Create the first members

```sh
mypulse-server member add --name "Alice" --handle alice --github alice-gh
# → member_id + one-time enrollment_token
mypulse-server member add --name "Bob" --handle bob --github bob-gh
mypulse-server token create --member alice --label laptop   # extra devices
mypulse-server device list
mypulse-server device revoke --device <uuid>                # immediate revocation
```

Equivalent admin HTTP API (`POST /api/v1/mypulse/admin/members` with the admin
token) is available for automation. Enrollment tokens are single-use and shown
once; only their SHA-256 hash is stored.

## 6. Project access control

By default every repository is visible to all team members holding a device
credential. To isolate a project:

```sh
mypulse-server project restrict --repo repo_7c9d4f2a1b8e6c30
mypulse-server project grant --repo repo_7c9d4f2a1b8e6c30 --member alice
mypulse-server project open --repo repo_7c9d4f2a1b8e6c30
```

Restricted repositories are filtered from device-token reads (`/repositories`,
`/worktrees`, `/sessions`, `/activity`, `/overlaps`, `/state`) and from SSE
updates for non-granted members. The admin/dashboard view (operator/dashboard
token) sees all projects.

## 7. GitHub integration

### Webhook (preferred)

1. Create a GitHub App (or repository webhook) with events: **Push**, **Pull
   request**, **Issues**, **Pull request review**, **Check run**, **Workflow
   run**.
2. Set the webhook URL to `https://pulse.example.com/api/v1/mypulse/github/webhook`
   and the secret to `MYPULSE_GITHUB_WEBHOOK_SECRET`.
3. Link members to GitHub logins (`member add --github` or the admin API) so
   push/PR/issue/review activity is attributed to them.
4. The server verifies `X-Hub-Signature-256`, deduplicates by
   `X-GitHub-Delivery`, links `owner/name` to the same `repository_id` clients
   derive from git remotes, and appends meaningful PR/issue/push events to the
   timeline. Check runs and workflow runs update the project CI badge.

### Low-frequency REST polling (fallback when public webhooks are impossible)

Set `MYPULSE_GITHUB_TOKEN` (read-only token) and `MYPULSE_GITHUB_REPOS=owner/repo,…`.
Every `MYPULSE_GITHUB_POLL_SECONDS` (default 900 s) the server refreshes open
PRs, open issues and the latest Actions run. Clients never poll GitHub.
This path is covered by parsing/merge code paths but was **not** exercised
against live GitHub API in this environment (no network credentials); verify in
your deployment.

## 8. Operations

- **Backup**: SQLite in WAL mode; use `sqlite3 mypulse.db ".backup backup.db"`
  or stop the service and copy `mypulse.db*`.
- **Retention**: `events`, `activity` and `stream_log` grow with activity. For
  v0.1 prune manually (e.g. `DELETE FROM events WHERE occurred_at < date('now','-90 day')`),
  or leave as-is for typical team volumes; see `docs/status.md`.
- **Health**: `curl https://pulse.example.com/healthz`.
- **Upgrades**: replace the binary and restart; migrations run automatically
  (`schema_migrations`).
- **Security checklist**: HTTPS only, `MYPULSE_DASHBOARD_TOKEN` set, admin
  token long/random, database file readable only by the service account
  (`chmod 600`), reverse proxy access logs do not contain `?token=` (the
  dashboard passes `?token=` only when EventSource cannot send headers — prefer
  a proxy that supports header injection or restrict logs), outbound firewall
  allows the server to reach `api.github.com` only if polling is enabled.

## 9. Integrating into the existing lab dashboard

The reference server is intentionally small: the API contract lives in
`crates/mypulse-protocol`, the SQL schema in `crates/mypulse-server/src/db.rs`,
and all read models in `views.rs`. To mount MyPulse inside the existing
dashboard backend:

1. Create the tables from the v1 migration in the existing database (adapt
   types if not SQLite) and reuse the `mypulse-protocol` definitions.
2. Mount the `/api/v1/mypulse/*` routes behind the existing authentication,
   mapping the logged-in user to `members.id` and reuse the existing admin
   role for admin endpoints. Replace the device-token auth only if the existing
   backend provides an equivalent portable credential; otherwise keep device
   tokens as-is (clients depend on them).
3. Serve `/dashboard` assets from the existing frontend shell or iframe-less
   route; the page only needs `/api/v1/mypulse/state` and `/stream`.
4. Keep the existing MyRuntime pages untouched.
