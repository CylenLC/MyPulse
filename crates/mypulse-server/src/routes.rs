//! Axum router and HTTP handlers for the MyPulse server API.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use mypulse_protocol::api::*;
use mypulse_protocol::{url_encode, MAX_BATCH_EVENTS, SCHEMA_VERSION};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::acl::{self, RevokeDeviceOutcome};
use crate::auth::{self, Viewer};
use crate::config::ServerConfig;
use crate::db::Db;
use crate::error::ApiError;
use crate::github;
use crate::projection::{self, fmt_ts, latest_stream_cursor};
use crate::stream::Hub;
use crate::views;

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Db>,
    pub hub: Hub,
    pub config: Arc<ServerConfig>,
    pub write_lock: Arc<tokio::sync::Mutex<()>>,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(root_redirect))
        .route("/healthz", get(healthz))
        .route("/auth/github/start", get(auth_github_start))
        .route("/auth/github/callback", get(auth_github_callback))
        .route("/auth/logout", post(auth_logout))
        .route("/api/v1/mypulse/auth/exchange", post(auth_exchange))
        .route("/api/v1/mypulse/me", get(get_me))
        .route("/dashboard", get(crate::dashboard::index))
        .route("/dashboard/app.js", get(crate::dashboard::script))
        .route("/dashboard/app.css", get(crate::dashboard::style))
        .route("/dashboard/tokens.css", get(crate::dashboard::tokens))
        .route(
            "/dashboard/js/flow-graph.js",
            get(crate::dashboard::flow_script),
        )
        .route(
            "/dashboard/vendor/topology-beams.js",
            get(crate::dashboard::beams_script),
        )
        .route("/dashboard/shared.js", get(crate::dashboard::shared_script))
        .route("/api/v1/mypulse/devices/register", post(register_device))
        .route("/api/v1/mypulse/events/batch", post(ingest_batch))
        .route("/api/v1/mypulse/snapshots", post(ingest_snapshot))
        .route("/api/v1/mypulse/members", get(get_members))
        .route("/api/v1/mypulse/devices", get(get_devices))
        .route("/api/v1/mypulse/devices/{device_id}", delete(delete_device))
        .route("/api/v1/mypulse/repositories", get(get_repositories))
        .route(
            "/api/v1/mypulse/repositories/{repository_id}",
            patch(update_repository_visibility),
        )
        .route("/api/v1/mypulse/worktrees", get(get_worktrees))
        .route("/api/v1/mypulse/sessions", get(get_sessions))
        .route("/api/v1/mypulse/activity", get(get_activity))
        .route("/api/v1/mypulse/summaries", get(get_summaries))
        .route("/api/v1/mypulse/overlaps", get(get_overlaps))
        .route("/api/v1/mypulse/state", get(get_state))
        .route("/api/v1/mypulse/activity-graph", get(get_activity_graph))
        .route("/api/v1/mypulse/stream", get(get_stream))
        .route("/api/v1/mypulse/github/webhook", post(github_webhook))
        .route("/api/v1/mypulse/admin/members", post(admin_create_member))
        .route(
            "/api/v1/mypulse/admin/members/{member}/tokens",
            post(admin_create_token),
        )
        .route(
            "/api/v1/mypulse/admin/projects/{repository_id}/access",
            post(admin_project_access),
        )
        .fallback(not_found)
        .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024))
        .with_state(state)
}

async fn root_redirect() -> impl IntoResponse {
    axum::response::Redirect::to("/dashboard")
}

async fn not_found() -> ApiError {
    ApiError::NotFound("not found".into())
}

async fn healthz(State(state): State<AppState>) -> Json<Value> {
    let db_ok = state
        .db
        .lock()
        .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
        .is_ok();
    Json(json!({
        "status": if db_ok { "ok" } else { "degraded" },
        "service": "mypulse-server",
        "version": mypulse_core_version(),
        "server_time": Utc::now(),
        "database": if db_ok { "ok" } else { "unavailable" },
        "github_webhook_configured": state.config.github_webhook_secret.is_some(),
        "dashboard_auth_required": state.config.dashboard_token.is_some(),
        "github_oauth_configured": state.config.oauth_configured(),
    }))
}

fn mypulse_core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Trimmed, non-empty query parameter.
fn trimmed_query<'a>(query: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    query.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

/// Trimmed, non-empty string field of a JSON object.
fn non_empty_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn read_viewer(
    state: &AppState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<Viewer, ApiError> {
    let conn = state.db.lock();
    auth::authorize_read(
        &conn,
        &state.config,
        headers,
        query.get("token").map(|s| s.as_str()),
    )
}

// ---------------------------------------------------------------------------
// Device registration and ingestion
// ---------------------------------------------------------------------------

async fn register_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RegisterDeviceRequest>,
) -> Result<Json<RegisterDeviceResponse>, ApiError> {
    let name = req.device_name.trim();
    if name.is_empty()
        || name.len() > 120
        || req.os.len() > 40
        || req.arch.len() > 40
        || req.agent_version.len() > 40
    {
        return Err(ApiError::BadRequest("invalid device descriptor".into()));
    }
    if req.device_id.is_nil() {
        return Err(ApiError::BadRequest("device_id is required".into()));
    }
    let token = auth::bearer_token(&headers)
        .ok_or_else(|| ApiError::Unauthorized("missing enrollment token".into()))?;
    let token_hash = auth::sha256_hex(&token);
    let _write = state.write_lock.lock().await;
    let now = Utc::now();
    let mut conn = state.db.lock();
    let row: Option<(String, Option<String>, String)> = conn
        .query_row(
            "SELECT e.member_id, e.consumed_at, m.id FROM enrollment_tokens e JOIN members m ON m.id=e.member_id WHERE e.token_hash=?1",
            params![token_hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((member_id, consumed_at, _)) = row else {
        return Err(ApiError::Unauthorized("invalid enrollment token".into()));
    };
    if consumed_at.is_some() {
        return Err(ApiError::Unauthorized(
            "enrollment token already used".into(),
        ));
    }
    let member = auth::member_view(&conn, &member_id)?
        .ok_or_else(|| ApiError::Internal("member missing".into()))?;
    let device_id = req.device_id;
    // Re-registering an existing device id (same member, e.g. after logout or
    // credential rotation) rotates the token; another member's device id is a
    // conflict and must never be taken over.
    let existing_owner: Option<String> = conn
        .query_row(
            "SELECT member_id FROM devices WHERE device_id=?1",
            params![device_id.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(owner) = &existing_owner {
        if owner != &member_id {
            return Err(ApiError::Conflict(
                "device_id is registered to another member".into(),
            ));
        }
    }
    let access_token = auth::new_device_token();
    let access_hash = auth::sha256_hex(&access_token);
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE enrollment_tokens SET consumed_at=?1 WHERE token_hash=?2",
        params![fmt_ts(now), token_hash],
    )?;
    if existing_owner.is_some() {
        tx.execute(
            "UPDATE devices SET name=?1, os=?2, arch=?3, agent_version=?4, token_hash=?5, revoked_at=NULL WHERE device_id=?6",
            params![name, req.os, req.arch, req.agent_version, access_hash, device_id.to_string()],
        )?;
    } else {
        tx.execute(
            "INSERT INTO devices(device_id, member_id, name, os, arch, agent_version, token_hash, created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![device_id.to_string(), member_id, name, req.os, req.arch, req.agent_version, access_hash, fmt_ts(now)],
        )?;
    }
    let update = projection::record_stream(
        &tx,
        Some(&member_id),
        None,
        StreamUpdate {
            cursor: 0,
            kind: "device".into(),
            event_type: "device.registered".into(),
            repository_id: None,
            workspace_id: None,
            session_id: None,
            member_id: Some(member_id.clone()),
            activity: None,
        },
        now,
    )?;
    tx.commit()?;
    drop(conn);
    state.hub.publish(update);
    Ok(Json(RegisterDeviceResponse {
        device_id,
        access_token,
        member,
        server_time: now,
    }))
}

async fn ingest_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<EventBatchResponse>, ApiError> {
    let body: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("invalid JSON body".into()))?;
    let raw_events = body
        .get("events")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError::BadRequest("events array is required".into()))?
        .clone();
    if raw_events.len() > MAX_BATCH_EVENTS {
        return Err(ApiError::BadRequest(format!(
            "batch too large: {} > {MAX_BATCH_EVENTS}",
            raw_events.len()
        )));
    }
    let _write = state.write_lock.lock().await;
    let now = Utc::now();
    let mut updates: Vec<StreamUpdate> = Vec::new();
    let (results, ack_sequence) = {
        let mut conn = state.db.lock();
        let device = auth::authenticate_device(&conn, &headers)?;
        let mut results: Vec<EventBatchResult> = Vec::with_capacity(raw_events.len());
        for raw in raw_events {
            let (event_id, outcome, update) =
                projection::ingest_raw_value(&mut conn, &device.member_id, &device.device_id, raw);
            if let Some(u) = update {
                updates.push(u);
            }
            results.push(EventBatchResult {
                event_id,
                status: outcome.status,
                reason: outcome.reason,
            });
        }
        let ack_sequence: i64 = conn
            .query_row(
                "SELECT last_sequence FROM devices WHERE device_id=?1",
                params![device.device_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        (results, ack_sequence as u64)
    };
    for u in updates {
        state.hub.publish(u);
    }
    Ok(Json(EventBatchResponse {
        results,
        ack_sequence,
        server_time: now,
    }))
}

async fn ingest_snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SnapshotRequest>,
) -> Result<Json<SnapshotResponse>, ApiError> {
    if req.schema_version != SCHEMA_VERSION {
        return Err(ApiError::BadRequest(format!(
            "unsupported schema_version {}",
            req.schema_version
        )));
    }
    if req.snapshot.device.name.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "snapshot.device.name is required".into(),
        ));
    }
    if req
        .snapshot
        .generation
        .is_some_and(|g| g == 0 || g > i64::MAX as u64)
    {
        return Err(ApiError::BadRequest(
            "snapshot.generation is out of range".into(),
        ));
    }
    let _write = state.write_lock.lock().await;
    let update = {
        let mut conn = state.db.lock();
        let device = auth::authenticate_device(&conn, &headers)?;
        projection::ingest_snapshot(
            &mut conn,
            &device.member_id,
            &device.device_id,
            &req.snapshot,
        )?
    };
    state.hub.publish(update);
    Ok(Json(SnapshotResponse {
        accepted: true,
        server_time: Utc::now(),
    }))
}

// ---------------------------------------------------------------------------
// Read endpoints
// ---------------------------------------------------------------------------

async fn get_members(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<MembersResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let conn = state.db.lock();
    let members = views::build_members(&conn, &viewer, now, state.config.offline_timeout_seconds);
    Ok(Json(MembersResponse {
        server_time: now,
        members,
    }))
}

async fn get_devices(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<DevicesResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let conn = state.db.lock();
    let mut devices = views::build_devices(&conn, now, state.config.offline_timeout_seconds);
    if !viewer.is_admin {
        if let Some(mid) = &viewer.member_id {
            devices.retain(|d| &d.member_id == mid);
        } else {
            devices.clear();
        }
    }
    Ok(Json(DevicesResponse {
        server_time: now,
        devices,
    }))
}

async fn get_repositories(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<RepositoriesResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let conn = state.db.lock();
    let repositories = views::build_repositories(&conn, &viewer);
    Ok(Json(RepositoriesResponse {
        server_time: now,
        repositories,
    }))
}

/// `PATCH /api/v1/mypulse/repositories/{repository_id}` — change a
/// repository's sharing visibility (`private` or `team`). Only the repository
/// owner (or an admin/dashboard credential) may change it.
async fn update_repository_visibility(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Path(repository_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    use mypulse_protocol::models::RepositoryVisibility;

    let viewer = read_viewer(&state, &headers, &query)?;
    let visibility = body
        .get("visibility")
        .and_then(|v| v.as_str())
        .and_then(RepositoryVisibility::parse)
        .ok_or_else(|| ApiError::BadRequest("visibility must be 'private' or 'team'".into()))?;
    let _write = state.write_lock.lock().await;
    let now = Utc::now();
    let conn = state.db.lock();
    let Some((owner_member_id, _current)) = acl::repository_sharing(&conn, &repository_id)? else {
        return Err(ApiError::NotFound("repository not found".into()));
    };
    if !viewer.is_admin && viewer.member_id.as_deref() != owner_member_id.as_deref() {
        return Err(ApiError::Forbidden(
            "only the repository owner can change sharing".into(),
        ));
    }
    acl::set_repository_visibility(&conn, &repository_id, visibility, now)?;
    let update = projection::record_stream(
        &conn,
        viewer.member_id.as_deref(),
        Some(&repository_id),
        StreamUpdate {
            cursor: 0,
            kind: "repository".into(),
            event_type: "repository.visibility_changed".into(),
            repository_id: Some(repository_id.clone()),
            workspace_id: None,
            session_id: None,
            member_id: viewer.member_id.clone(),
            activity: None,
        },
        now,
    )?;
    drop(conn);
    state.hub.publish(update);
    Ok(Json(json!({
        "repository_id": repository_id,
        "visibility": visibility.as_str(),
        "owner_member_id": owner_member_id,
    })))
}

async fn get_worktrees(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<WorktreesResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let conn = state.db.lock();
    let worktrees = views::build_worktrees(&conn, &viewer);
    Ok(Json(WorktreesResponse {
        server_time: now,
        worktrees,
    }))
}

async fn get_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<SessionsResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let conn = state.db.lock();
    let sessions = views::build_sessions(&conn, &viewer);
    Ok(Json(SessionsResponse {
        server_time: now,
        sessions,
    }))
}

async fn get_activity(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<ActivityResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let after: Option<i64> = match query.get("after") {
        Some(v) => Some(
            v.parse::<i64>()
                .map_err(|_| ApiError::BadRequest("invalid after cursor".into()))?,
        ),
        None => None,
    };
    let limit: usize = match query.get("limit") {
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| ApiError::BadRequest("invalid limit".into()))?
            .clamp(1, 500),
        None => 100,
    };
    let conn = state.db.lock();
    let (items, cursor) = views::build_activity(&conn, &viewer, after, limit, false);
    Ok(Json(ActivityResponse {
        server_time: now,
        cursor: latest_stream_cursor(&conn).unwrap_or(cursor),
        items,
    }))
}

async fn get_summaries(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<SummariesResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let before_us = match trimmed_query(&query, "before") {
        Some(raw) => Some(
            chrono::DateTime::parse_from_rfc3339(raw)
                .map_err(|_| ApiError::BadRequest("before must be an RFC 3339 timestamp".into()))?
                .timestamp_micros(),
        ),
        None => None,
    };
    let scope = trimmed_query(&query, "scope").map(str::to_string);
    if let Some(s) = &scope {
        if mypulse_protocol::events::SummaryScope::parse(s).is_none() {
            return Err(ApiError::BadRequest(
                "scope must be 'session', 'daily' or 'weekly'".into(),
            ));
        }
    }
    let filter = views::SummaryFilter {
        repository_id: trimmed_query(&query, "repository_id").map(str::to_string),
        member_id: trimmed_query(&query, "member_id").map(str::to_string),
        scope,
        before_us,
        limit: query
            .get("limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0),
    };
    let conn = state.db.lock();
    let summaries = views::build_summaries(&conn, &viewer, &filter);
    Ok(Json(SummariesResponse {
        server_time: now,
        summaries,
    }))
}

async fn get_overlaps(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<OverlapsResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let conn = state.db.lock();
    let overlaps = views::build_overlaps(&conn, &viewer);
    Ok(Json(OverlapsResponse {
        server_time: now,
        overlaps,
    }))
}

async fn get_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<DashboardState>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let conn = state.db.lock();
    let state_view =
        views::build_dashboard_state(&conn, &viewer, now, state.config.offline_timeout_seconds);
    Ok(Json(state_view))
}

/// `GET /api/v1/mypulse/activity-graph` — standalone graph snapshot for the
/// live flow view. Same ACL-filtered projection as the embedded copy in
/// `DashboardState.graph`; `revision` is the stream cursor.
async fn get_activity_graph(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<mypulse_protocol::graph::ActivityGraphResponse>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let now = Utc::now();
    let conn = state.db.lock();
    let revision = crate::projection::latest_stream_cursor(&conn).unwrap_or(0);
    let graph = crate::graph::build_activity_graph(
        &conn,
        &viewer,
        now,
        state.config.offline_timeout_seconds,
        revision,
    );
    Ok(Json(graph))
}

async fn delete_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _write = state.write_lock.lock().await;
    let now = Utc::now();
    let update = {
        let mut conn = state.db.lock();
        auth::authorize_device_revoke(&conn, &state.config, &headers, &device_id)?;
        let tx = conn.transaction()?;
        let member_id = match acl::revoke_device(&tx, &device_id, now)? {
            RevokeDeviceOutcome::Revoked { member_id } => member_id,
            RevokeDeviceOutcome::NotFound => {
                return Err(ApiError::NotFound("device not found".into()))
            }
            RevokeDeviceOutcome::AlreadyRevoked => {
                return Err(ApiError::NotFound("device already revoked".into()))
            }
        };
        let update = projection::record_stream(
            &tx,
            Some(&member_id),
            None,
            StreamUpdate {
                cursor: 0,
                kind: "device".into(),
                event_type: "device.revoked".into(),
                repository_id: None,
                workspace_id: None,
                session_id: None,
                member_id: Some(member_id.clone()),
                activity: None,
            },
            now,
        )?;
        tx.commit()?;
        update
    };
    state.hub.publish(update);
    Ok(Json(json!({"revoked": true, "device_id": device_id})))
}

// ---------------------------------------------------------------------------
// SSE stream
// ---------------------------------------------------------------------------

fn update_visible(db: &Db, viewer: &Viewer, update: &StreamUpdate) -> bool {
    match &update.repository_id {
        None => true,
        Some(repo) => {
            if viewer.is_admin {
                true
            } else {
                let conn = db.lock();
                views::repo_visible(&conn, viewer, repo)
            }
        }
    }
}

async fn send_sse(tx: &mpsc::Sender<Result<Event, Infallible>>, event: Event) -> bool {
    tx.send(Ok(event)).await.is_ok()
}

async fn get_stream(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<impl IntoResponse, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let since: Option<i64> = query
        .get("since")
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| {
            headers
                .get("last-event-id")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<i64>().ok())
        });
    // Subscribe before taking the initial snapshot so no live update is lost.
    let mut live = state.hub.subscribe();
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(512);
    let state_clone = state.clone();
    tokio::spawn(async move {
        let mut last_sent: i64 = 0;

        let send_state =
            |state: &AppState, viewer: &Viewer, last_sent: &mut i64| -> Option<Event> {
                let now = Utc::now();
                let conn = state.db.lock();
                let snapshot = views::build_dashboard_state(
                    &conn,
                    viewer,
                    now,
                    state.config.offline_timeout_seconds,
                );
                *last_sent = snapshot.cursor;
                Event::default()
                    .event("state")
                    .id(snapshot.cursor.to_string())
                    .json_data(&snapshot)
                    .ok()
            };

        let mut need_state = true;
        if let Some(s) = since {
            if s > 0 {
                // Try to replay missed updates from the durable stream log.
                let replay: Option<Vec<StreamUpdate>> = {
                    let conn = state_clone.db.lock();
                    let min: Option<i64> = conn
                        .query_row("SELECT MIN(cursor) FROM stream_log", [], |r| r.get(0))
                        .optional()
                        .unwrap_or(None);
                    match min {
                        Some(min_c) if s >= min_c - 1 => {
                            let mut stmt = conn
                                .prepare("SELECT payload_json FROM stream_log WHERE cursor > ?1 ORDER BY cursor ASC LIMIT 5000")
                                .ok();
                            let mut items = Vec::new();
                            if let Some(stmt) = stmt.as_mut() {
                                if let Ok(rows) =
                                    stmt.query_map(params![s], |r| r.get::<_, String>(0))
                                {
                                    for payload in rows.flatten() {
                                        if let Ok(u) =
                                            serde_json::from_str::<StreamUpdate>(&payload)
                                        {
                                            items.push(u);
                                        }
                                    }
                                }
                            }
                            Some(items)
                        }
                        // Gap: nothing retained (or empty log). If the log is
                        // empty and the client has cursor 0 we already handled
                        // s > 0 above; otherwise resync with a full state.
                        _ => None,
                    }
                };
                match replay {
                    Some(items) => {
                        need_state = false;
                        last_sent = s;
                        for u in items {
                            if !update_visible(&state_clone.db, &viewer, &u) {
                                continue;
                            }
                            if let Ok(ev) = Event::default()
                                .event("update")
                                .id(u.cursor.to_string())
                                .json_data(&u)
                            {
                                if !send_sse(&tx, ev).await {
                                    return;
                                }
                            }
                            last_sent = u.cursor;
                        }
                    }
                    None => need_state = true,
                }
            }
        }
        if need_state {
            match send_state(&state_clone, &viewer, &mut last_sent) {
                Some(ev) => {
                    if !send_sse(&tx, ev).await {
                        return;
                    }
                }
                None => return,
            }
        }

        loop {
            tokio::select! {
                _ = tx.closed() => break,
                res = live.recv() => {
                    match res {
                        Ok(u) => {
                            if u.cursor <= last_sent {
                                continue;
                            }
                            if !update_visible(&state_clone.db, &viewer, &u) {
                                continue;
                            }
                            if let Ok(ev) = Event::default().event("update").id(u.cursor.to_string()).json_data(&u) {
                                if !send_sse(&tx, ev).await {
                                    return;
                                }
                            }
                            last_sent = u.cursor;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            match send_state(&state_clone, &viewer, &mut last_sent) {
                                Some(ev) => {
                                    if !send_sse(&tx, ev).await {
                                        return;
                                    }
                                }
                                None => return,
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });
    Ok(Sse::new(ReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    ))
}

// ---------------------------------------------------------------------------
// GitHub webhook
// ---------------------------------------------------------------------------

async fn github_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Some(secret) = state.config.github_webhook_secret.clone() else {
        return Err(ApiError::NotFound(
            "github webhook integration is not configured".into(),
        ));
    };
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::Unauthorized("missing X-Hub-Signature-256".into()))?;
    if !github::verify_signature(&secret, &body, signature) {
        return Err(ApiError::Unauthorized("invalid webhook signature".into()));
    }
    let event = headers
        .get("x-github-event")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let delivery = headers
        .get("x-github-delivery")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("invalid webhook JSON".into()))?;
    let _write = state.write_lock.lock().await;
    let outcome = {
        let mut conn = state.db.lock();
        github::handle_webhook(&mut conn, delivery.as_deref(), &event, &payload)?
    };
    if let Some(u) = outcome.update {
        state.hub.publish(u);
    }
    Ok(Json(json!({
        "duplicate": outcome.duplicate,
        "handled": outcome.handled,
    })))
}

// ---------------------------------------------------------------------------
// Admin endpoints
// ---------------------------------------------------------------------------

fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    if state.config.admin_token.is_none() {
        return Err(ApiError::Forbidden(
            "admin API disabled (set MYPULSE_ADMIN_TOKEN on the server)".into(),
        ));
    }
    if auth::is_admin_token(&state.config, headers) {
        Ok(())
    } else {
        Err(ApiError::Unauthorized("admin token required".into()))
    }
}

async fn admin_create_member(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require_admin(&state, &headers)?;
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let handle = body
        .get("handle")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let github = body.get("github_login").and_then(|v| v.as_str());
    let conn = state.db.lock();
    let (member_id, token) =
        auth::create_member(&conn, &name, &handle, github).map_err(ApiError::BadRequest)?;
    let member = auth::member_view(&conn, &member_id)?
        .ok_or_else(|| ApiError::Internal("member missing".into()))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "member": member,
            "member_id": member_id,
            "enrollment_token": token,
            "note": "the enrollment token is shown once and can register one device",
        })),
    ))
}

async fn admin_create_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(member): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&state, &headers)?;
    let label = body
        .get("label")
        .and_then(|v| v.as_str())
        .unwrap_or("additional-device");
    let conn = state.db.lock();
    let member_id = auth::find_member_by_handle_or_id(&conn, &member)?
        .ok_or_else(|| ApiError::NotFound("member not found".into()))?;
    let (token, _) = auth::create_enrollment_token(&conn, &member_id, label)?;
    Ok(Json(json!({
        "member_id": member_id,
        "enrollment_token": token,
        "note": "shown once; register one device",
    })))
}

async fn admin_project_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(repository_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&state, &headers)?;
    let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let member_ref = body.get("member").and_then(|v| v.as_str());
    let _write = state.write_lock.lock().await;
    let conn = state.db.lock();
    let now = Utc::now();
    match action {
        "restrict" => acl::restrict_project(&conn, &repository_id, now)?,
        "open" | "unrestrict" => acl::open_project(&conn, &repository_id, now)?,
        "grant" | "revoke" => {
            let member_ref =
                member_ref.ok_or_else(|| ApiError::BadRequest("member is required".into()))?;
            let member_id = auth::find_member_by_handle_or_id(&conn, member_ref)?
                .ok_or_else(|| ApiError::NotFound("member not found".into()))?;
            if action == "grant" {
                acl::grant_project_access(&conn, &repository_id, &member_id, now)?;
            } else {
                acl::revoke_project_access(&conn, &repository_id, &member_id)?;
            }
        }
        other => return Err(ApiError::BadRequest(format!("unknown action '{other}'"))),
    }
    let access = acl::project_access(&conn, &repository_id)?;
    Ok(Json(json!({
        "repository_id": repository_id,
        "restricted": access.restricted,
        "members": access.members,
    })))
}

// ---------------------------------------------------------------------------
// GitHub OAuth sign-in, browser sessions and desktop login codes
// ---------------------------------------------------------------------------

/// Base URL for this server as seen by the browser (public_url or Host header).
fn request_base_url(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(public) = &state.config.public_url {
        return public.trim_end_matches('/').to_string();
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| !h.trim().is_empty())
        .unwrap_or("127.0.0.1:8787");
    format!("http://{host}")
}

/// Allow same-origin redirects and desktop loopback `http://<loopback>:<port>/callback`.
fn allowed_redirect_uri(state: &AppState, base: &str, uri: &str) -> bool {
    for prefix in [state.config.public_url.as_deref(), Some(base)] {
        let Some(p) = prefix
            .map(|p| p.trim_end_matches('/'))
            .filter(|p| !p.is_empty())
        else {
            continue;
        };
        if uri == p || uri.starts_with(&format!("{p}/")) {
            return true;
        }
    }
    let Some(rest) = uri.strip_prefix("http://") else {
        return false;
    };
    let (host_port, path) = match rest.split_once('/') {
        Some((h, p)) => (h, p),
        None => return false,
    };
    let host_ok = ["127.0.0.1:", "localhost:", "[::1]:"]
        .iter()
        .any(|p| host_port.starts_with(p));
    if !host_ok {
        return false;
    }
    let port = host_port.rsplit(':').next().unwrap_or("");
    if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    path == "callback" || path.starts_with("callback?")
}

fn session_cookie_header(token: &str, max_age_secs: i64, secure: bool) -> String {
    format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}{}",
        auth::SESSION_COOKIE,
        if secure { "; Secure" } else { "" }
    )
}

/// `GET /auth/github/start[?redirect_uri=...]` — begin GitHub OAuth sign-in.
async fn auth_github_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<axum::response::Response, ApiError> {
    if !state.config.oauth_configured() {
        return Err(ApiError::BadRequest(
            "GitHub OAuth is not configured (set MYPULSE_GITHUB_CLIENT_ID and MYPULSE_GITHUB_CLIENT_SECRET)".into(),
        ));
    }
    let client_id = state.config.github_client_id.as_deref().unwrap_or_default();
    let base = request_base_url(&state, &headers);
    let requested_redirect = trimmed_query(&query, "redirect_uri");
    if let Some(uri) = requested_redirect {
        if !allowed_redirect_uri(&state, &base, uri) {
            return Err(ApiError::BadRequest("redirect_uri is not allowed".into()));
        }
    }
    let now = Utc::now();
    let oauth_state = {
        let conn = state.db.lock();
        auth::create_oauth_state(&conn, requested_redirect, now)?
    };
    let callback = format!("{base}/auth/github/callback");
    let authorize = &state.config.github_oauth_authorize_url;
    let sep = if authorize.contains('?') { '&' } else { '?' };
    let url = format!(
        "{authorize}{sep}client_id={}&redirect_uri={}&scope={}&state={}",
        url_encode(client_id),
        url_encode(&callback),
        url_encode("read:user user:email"),
        url_encode(&oauth_state),
    );
    Ok(axum::response::Redirect::to(&url).into_response())
}

/// `GET /auth/github/callback` — finish OAuth, create/refresh the member, set
/// the session cookie and (for desktop) redirect to the loopback callback with
/// a one-time login code.
async fn auth_github_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<axum::response::Response, ApiError> {
    if !state.config.oauth_configured() {
        return Err(ApiError::BadRequest(
            "GitHub OAuth is not configured".into(),
        ));
    }
    let client_id = state.config.github_client_id.as_deref().unwrap_or_default();
    let client_secret = state
        .config
        .github_client_secret
        .as_deref()
        .unwrap_or_default();
    if let Some(err) = query.get("error") {
        return Err(ApiError::BadRequest(format!(
            "GitHub authorization failed: {err}"
        )));
    }
    let oauth_state = trimmed_query(&query, "state")
        .ok_or_else(|| ApiError::BadRequest("missing OAuth state".into()))?;
    let code = trimmed_query(&query, "code")
        .ok_or_else(|| ApiError::BadRequest("missing OAuth code".into()))?;
    let now = Utc::now();
    let redirect_uri = {
        let conn = state.db.lock();
        auth::consume_oauth_state(&conn, oauth_state, now)?
            .ok_or_else(|| ApiError::BadRequest("invalid or expired OAuth state".into()))?
    };
    let base = request_base_url(&state, &headers);
    let callback_url = format!("{base}/auth/github/callback");
    let client = reqwest::Client::builder()
        .user_agent(format!("mypulse-server/{}", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| ApiError::Internal(format!("HTTP client: {e}")))?;

    let token_resp = client
        .post(&state.config.github_oauth_token_url)
        .header("Accept", "application/json")
        .form(&[
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("code", code),
            ("redirect_uri", callback_url.as_str()),
        ])
        .send()
        .await
        .map_err(|e| ApiError::BadRequest(format!("GitHub token exchange failed: {e}")))?;
    if !token_resp.status().is_success() {
        return Err(ApiError::BadRequest(format!(
            "GitHub token exchange failed (HTTP {})",
            token_resp.status().as_u16()
        )));
    }
    let token_json: Value = token_resp
        .json()
        .await
        .map_err(|_| ApiError::BadRequest("invalid GitHub token response".into()))?;
    let access_token = token_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::BadRequest("GitHub did not return an access token".into()))?
        .to_string();

    let user_resp = client
        .get(&state.config.github_oauth_user_url)
        .header("Accept", "application/json")
        .bearer_auth(&access_token)
        .send()
        .await
        .map_err(|e| ApiError::BadRequest(format!("GitHub user lookup failed: {e}")))?;
    if !user_resp.status().is_success() {
        return Err(ApiError::BadRequest(format!(
            "GitHub user lookup failed (HTTP {})",
            user_resp.status().as_u16()
        )));
    }
    let user: Value = user_resp
        .json()
        .await
        .map_err(|_| ApiError::BadRequest("invalid GitHub user response".into()))?;
    let login = non_empty_str(&user, "login")
        .ok_or_else(|| ApiError::BadRequest("GitHub user has no login".into()))?;
    let name = user.get("name").and_then(|v| v.as_str());
    let avatar = user.get("avatar_url").and_then(|v| v.as_str());

    let (session_token, login_code) = {
        let conn = state.db.lock();
        let member =
            auth::upsert_github_member(&conn, login, name, avatar).map_err(ApiError::Internal)?;
        let session_token = auth::create_session(&conn, &member.id, auth::SESSION_TTL_DAYS, now)?;
        let login_code = match &redirect_uri {
            Some(_) => Some(auth::create_login_code(&conn, &member.id, now)?),
            None => None,
        };
        (session_token, login_code)
    };

    let secure = base.starts_with("https://");
    let cookie = session_cookie_header(&session_token, auth::SESSION_TTL_DAYS * 86_400, secure);
    let target = match (&redirect_uri, &login_code) {
        (Some(uri), Some(code)) => {
            let sep = if uri.contains('?') { '&' } else { '?' };
            format!("{uri}{sep}code={}", url_encode(code))
        }
        _ => "/dashboard".to_string(),
    };
    let mut resp = axum::response::Redirect::to(&target).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| ApiError::Internal("cookie header".into()))?,
    );
    Ok(resp)
}

/// `POST /auth/logout` — delete the browser session and clear the cookie.
async fn auth_logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<axum::response::Response, ApiError> {
    if let Some(token) = auth::cookie_value(&headers, auth::SESSION_COOKIE) {
        let conn = state.db.lock();
        let _ = auth::delete_session(&conn, &token)?;
    }
    let mut resp = Json(json!({"ok": true})).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&session_cookie_header("", 0, false))
            .map_err(|_| ApiError::Internal("cookie header".into()))?,
    );
    Ok(resp)
}

/// `POST /api/v1/mypulse/auth/exchange` — trade a one-time desktop login code
/// for an enrollment token that registers one device.
async fn auth_exchange(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let code = non_empty_str(&body, "code")
        .ok_or_else(|| ApiError::BadRequest("code is required".into()))?;
    let _write = state.write_lock.lock().await;
    let now = Utc::now();
    let conn = state.db.lock();
    let member_id = auth::consume_login_code(&conn, code, now)?
        .ok_or_else(|| ApiError::Unauthorized("invalid or expired login code".into()))?;
    let member = auth::member_view(&conn, &member_id)?
        .ok_or_else(|| ApiError::Unauthorized("member not found".into()))?;
    let (enrollment_token, _) = auth::create_enrollment_token(&conn, &member_id, "oauth-login")?;
    Ok(Json(json!({
        "enrollment_token": enrollment_token,
        "member": member,
    })))
}

/// `GET /api/v1/mypulse/me` — identity of the current viewer.
async fn get_me(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let viewer = read_viewer(&state, &headers, &query)?;
    let conn = state.db.lock();
    let member = match &viewer.member_id {
        Some(id) => auth::member_view(&conn, id)?.map(|m| json!(m)),
        None => None,
    };
    Ok(Json(json!({
        "member": member,
        "is_admin": viewer.is_admin,
        "github_oauth_configured": state.config.oauth_configured(),
    })))
}
