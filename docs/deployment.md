# Server deployment guide / 服务端部署指南

The reference server (`mypulse-server`) is a single Rust binary backed by
SQLite. It needs no Redis, Kafka or external database. For production use,
put it behind a TLS-terminating reverse proxy and require authentication.

参考服务端（`mypulse-server`）是一个由 SQLite 支撑的单一 Rust 二进制程序，无需 Redis、Kafka 或外部数据库。生产环境请将其置于负责 TLS 终结的反向代理之后，并强制启用认证。

## 1. Build / install / 构建与安装

```sh
cargo build --release
install -m 755 target/release/mypulse-server /usr/local/bin/mypulse-server
# optional client binaries for local testing:
install -m 755 target/release/mypulse target/release/mypulse-daemon ~/.local/bin/
```

## 2. Configuration (environment variables) / 配置（环境变量）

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

| 变量 | 用途 | 默认值 |
|---|---|---|
| `MYPULSE_BIND` | 监听地址（置于代理后时推荐 `127.0.0.1:8787`） | `127.0.0.1:8787` |
| `MYPULSE_SERVER_DB` | SQLite 数据库路径 | 平台数据目录 `/mypulse-server/mypulse.db` |
| `MYPULSE_ADMIN_TOKEN` | 启用管理 API + 运维认证（请使用足够长的随机值） | 未设置（管理 API 关闭） |
| `MYPULSE_DASHBOARD_TOKEN` | 看板/读接口要求携带此令牌（`Bearer` 或 `?token=`） | 未设置（开放读取——仅限可信网络） |
| `MYPULSE_GITHUB_WEBHOOK_SECRET` | `/api/v1/mypulse/github/webhook` 的 HMAC-SHA256 密钥 | 未设置（webhook 关闭） |
| `MYPULSE_GITHUB_TOKEN` + `MYPULSE_GITHUB_REPOS` | 可选的 REST 轮询兜底（逗号分隔的 `owner/name`） | 未设置 |
| `MYPULSE_GITHUB_CLIENT_ID` + `MYPULSE_GITHUB_CLIENT_SECRET` | 启用 GitHub OAuth 登录（看板 + `mypulse login`）。需注册回调地址为 `https://<host>/auth/github/callback` 的 OAuth App | 未设置（登录关闭） |
| `MYPULSE_GITHUB_POLL_SECONDS` | 轮询间隔 | `900` |
| `MYPULSE_OFFLINE_TIMEOUT_SECONDS` | 设备在线判定阈值 | `180` |
| `MYPULSE_PUBLIC_URL` | 打印 webhook 基础 URL 时使用 | 请求的基础 URL |

Generate tokens with `openssl rand -hex 32` (or `python3 -c 'import secrets;print(secrets.token_hex(32))'`).

可使用 `openssl rand -hex 32`（或 `python3 -c 'import secrets;print(secrets.token_hex(32))'`）生成令牌。

Example run:

示例运行：

```sh
export MYPULSE_SERVER_DB=/var/lib/mypulse/mypulse.db
export MYPULSE_ADMIN_TOKEN="$(cat /etc/mypulse/admin-token)"
export MYPULSE_DASHBOARD_TOKEN="$(cat /etc/mypulse/dashboard-token)"
export MYPULSE_GITHUB_WEBHOOK_SECRET="$(cat /etc/mypulse/webhook-secret)"
mypulse-server serve --bind 127.0.0.1:8787
```

## 3. Run as a service (systemd example) / 作为系统服务运行（systemd 示例）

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

`/etc/mypulse/server.env`（权限 0600）：`MYPULSE_ADMIN_TOKEN=…`、`MYPULSE_DASHBOARD_TOKEN=…`、`MYPULSE_GITHUB_WEBHOOK_SECRET=…`。

## 4. TLS reverse proxy (Caddy example) / TLS 反向代理（Caddy 示例）

```
pulse.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

Nginx equivalent: proxy `https://pulse.example.com` to `http://127.0.0.1:8787`
with `proxy_buffering off;` for `/api/v1/mypulse/stream` (SSE), HTTP/1.1 and a
long `proxy_read_timeout`. Do not cache `/api/v1/mypulse/*`.

Nginx 等价配置：将 `https://pulse.example.com` 代理到 `http://127.0.0.1:8787`；针对 `/api/v1/mypulse/stream`（SSE）设置 `proxy_buffering off;`，使用 HTTP/1.1 并配置较长的 `proxy_read_timeout`。不要缓存 `/api/v1/mypulse/*`。

## 5. Create the first members / 创建首批成员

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

自动化场景可使用等价的管理 HTTP API（携带管理员令牌调用 `POST /api/v1/mypulse/admin/members`）。注册令牌仅可使用一次且只展示一次，服务端仅保存其 SHA-256 哈希。

## 6. Project access control / 项目访问控制

By default every repository is visible to all team members holding a device
credential. To isolate a project:

默认情况下，所有持有设备凭据的团队成员都能看到全部仓库。如需隔离某个项目：

```sh
mypulse-server project restrict --repo repo_7c9d4f2a1b8e6c30
mypulse-server project grant --repo repo_7c9d4f2a1b8e6c30 --member alice
mypulse-server project open --repo repo_7c9d4f2a1b8e6c30
```

Restricted repositories are filtered from device-token reads (`/repositories`,
`/worktrees`, `/sessions`, `/activity`, `/overlaps`, `/state`) and from SSE
updates for non-granted members. The admin/dashboard view (operator/dashboard
token) sees all projects.

受限仓库会从设备令牌的读接口（`/repositories`、`/worktrees`、`/sessions`、`/activity`、`/overlaps`、`/state`）以及面向未授权成员的 SSE 更新中被过滤掉。管理员/看板视图（运维/看板令牌）可见所有项目。

## 7. GitHub integration / GitHub 集成

### Webhook (preferred) / Webhook（推荐）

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

1. 创建 GitHub App（或仓库 webhook），订阅事件：**Push**、**Pull request**、**Issues**、**Pull request review**、**Check run**、**Workflow run**。
2. 将 webhook URL 设置为 `https://pulse.example.com/api/v1/mypulse/github/webhook`，密钥设置为 `MYPULSE_GITHUB_WEBHOOK_SECRET`。
3. 将成员与 GitHub 登录名绑定（`member add --github` 或管理 API），以便 push/PR/issue/review 活动能归属到对应成员。
4. 服务端会校验 `X-Hub-Signature-256`，按 `X-GitHub-Delivery` 去重，将 `owner/name` 关联到与客户端从 git 远端派生的相同 `repository_id`，并把有意义的 PR/issue/push 事件追加到时间线。Check run 和 workflow run 会更新项目的 CI 徽标。

### Low-frequency REST polling (fallback when public webhooks are impossible) / 低频 REST 轮询（无法接收公网 webhook 时的兜底）

Set `MYPULSE_GITHUB_TOKEN` (read-only token) and `MYPULSE_GITHUB_REPOS=owner/repo,…`.
Every `MYPULSE_GITHUB_POLL_SECONDS` (default 900 s) the server refreshes open
PRs, open issues and the latest Actions run. Clients never poll GitHub.
This path is covered by parsing/merge code paths but was **not** exercised
against live GitHub API in this environment (no network credentials); verify in
your deployment.

设置 `MYPULSE_GITHUB_TOKEN`（只读令牌）和 `MYPULSE_GITHUB_REPOS=owner/repo,…`。服务端每 `MYPULSE_GITHUB_POLL_SECONDS` 秒（默认 900 秒）刷新开放的 PR、开放的 issue 以及最新的 Actions 运行。客户端永不轮询 GitHub。该路径已有解析/合并相关代码覆盖，但当前环境**未**对接真实 GitHub API 进行验证（无网络凭据）；请在你的部署环境中自行验证。

## 8. Operations / 运维

- **Backup**: SQLite in WAL mode; use `sqlite3 mypulse.db ".backup backup.db"`
  or stop the service and copy `mypulse.db*`.
- **Retention**: `events`, `activity` and `stream_log` grow with activity. For
  v0.1 prune manually (e.g. `DELETE FROM events WHERE occurred_at < date('now','-90 day')`),
  or leave as-is for typical team volumes; see `docs/status.md`.
- **Health**: `curl https://pulse.example.com/healthz`.
- **Upgrades**: replace the binary and restart; migrations run automatically
  (`schema_migrations`). Before upgrading take a backup
  (`sqlite3 server.db ".backup server-pre-v5.db"`); migrations are additive-only.
  To roll back, stop the server and restore the pre-upgrade database backup
  (see `docs/identity-presence.md` for v5 details).
- **Security checklist**: HTTPS only, `MYPULSE_DASHBOARD_TOKEN` set, admin
  token long/random, database file readable only by the service account
  (`chmod 600`), reverse proxy access logs do not contain `?token=` (the
  dashboard passes `?token=` only when EventSource cannot send headers — prefer
  a proxy that supports header injection or restrict logs), outbound firewall
  allows the server to reach `api.github.com` only if polling is enabled.

- **备份**：SQLite 使用 WAL 模式；可使用 `sqlite3 mypulse.db ".backup backup.db"`，或停止服务后复制 `mypulse.db*`。
- **数据保留**：`events`、`activity` 和 `stream_log` 会随活动增长。v0.1 需要手动清理（例如 `DELETE FROM events WHERE occurred_at < date('now','-90 day')`），或按典型团队规模保留现状；详见 `docs/status.md`。
- **健康检查**：`curl https://pulse.example.com/healthz`。
- **升级**：替换二进制并重启；数据库迁移会自动执行（`schema_migrations`）。升级前请备份（`sqlite3 server.db ".backup server-pre-v5.db"`）；迁移仅新增列。回滚时停止服务端并恢复升级前数据库备份（v5 细节见 `docs/identity-presence.md`）。
- **安全检查清单**：仅启用 HTTPS；设置 `MYPULSE_DASHBOARD_TOKEN`；管理员令牌足够长且随机；数据库文件仅服务账号可读（`chmod 600`）；反向代理访问日志中不包含 `?token=`（看板仅在 EventSource 无法设置请求头时才通过 `?token=` 传参——优先选择支持请求头注入的代理，或限制日志记录）；仅当启用轮询时才在出站防火墙放行服务端访问 `api.github.com`。

## 9. Integrating into the existing lab dashboard / 集成到现有实验室看板

The reference server is intentionally small: the API contract lives in
`crates/mypulse-protocol`, the SQL schema in `crates/mypulse-server/src/db.rs`,
and all read models in `views.rs`. To mount MyPulse inside the existing
dashboard backend:

参考服务端刻意保持精简：API 契约位于 `crates/mypulse-protocol`，SQL Schema 位于 `crates/mypulse-server/src/db.rs`，全部读模型位于 `views.rs`。若要把 MyPulse 挂载到现有看板后端中：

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

1. 在现有数据库中按 v1 迁移创建相关表（若不是 SQLite 需适配字段类型），并复用 `mypulse-protocol` 中的定义。
2. 将 `/api/v1/mypulse/*` 路由挂载到现有认证体系之后，把已登录用户映射到 `members.id`，管理接口复用现有的管理员角色。仅当现有后端提供等价的便携凭据机制时才替换设备令牌认证，否则请保留设备令牌（客户端依赖它）。
3. 通过现有前端外壳或无 iframe 的路由提供 `/dashboard` 静态资源；页面只需要 `/api/v1/mypulse/state` 和 `/stream`。
4. 保持现有 MyRuntime 页面不变。
