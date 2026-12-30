# ADR-0005: Standalone reference server and embedded Team Activity dashboard

- Status: Accepted
- Date: 2026-12-30

## Context

The existing lab dashboard (MyRuntime, Python/Starlette, SQLite) is a separate
repository and must not be modified for v0.1; its source was inspected only for
visual language and conventions (dark navy header `#112b42`, teal accent
`#56ddc0`, dense tables, read-only monitoring views, security headers). The
requirements say to implement an independent minimal reference server and
standard API when the existing backend is not accessible, without blocking
client development.

## Decision

- Ship `mypulse-server`, a Rust/Axum + SQLite reference server that implements
  the frozen API, projection, SSE hub, GitHub webhooks and serves the dashboard
  from embedded static assets. `axum`, `rusqlite`, and `reqwest` reuse mature
  infrastructure; no new message broker or cache is introduced.
- SQLite schema migrations are versioned (`schema_migrations`).
- The dashboard is a dependency-free vanilla HTML/CSS/JS app (`/dashboard`)
  served with strict CSP. It shares the MyRuntime palette/typography spirit but
  adds light/dark themes, dense member/project/activity views, explicit
  provenance badges (`AUTO` / `REPORTED` / `GITHUB` / `UNKNOWN`) and inline
  "Potential overlap" notices.
- Data flow: SSE sends a full `state` frame on connect, then `update` frames
  (`StreamUpdate`, including timeline items). Every update is durably logged in
  `stream_log`; reconnects with `Last-Event-ID`/`since` replay missed updates or
  fall back to a fresh `state` when the log no longer covers the cursor.
- GitHub integration is server-side only: webhook with HMAC-SHA256 verification
  and delivery-id dedupe, plus an optional REST polling fallback for
  deployments that cannot receive public webhooks.
- Integration path for the lab dashboard: mount the same path prefix/routes and
  reuse the `mypulse-protocol` types and the SQL schema; no client change is
  expected because the API is frozen.
- Authentication: device tokens for ingestion; optional `dashboard_token` for
  reads; optional `admin_token` for admin APIs. When `dashboard_token` is unset
  the reference server permits unauthenticated reads, which is only appropriate
  for loopback or trusted private networks.

## Consequences

- A complete, testable end-to-end product exists in one repository.
- The reference server duplicates whatever auth/UI shell the lab dashboard has;
  integrating it later is a routing + auth adapter task rather than a protocol
  change.
