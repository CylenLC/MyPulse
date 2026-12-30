//! Axum router and HTTP handlers for the MyPulse server API.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use mypulse_protocol::api::*;
use mypulse_protocol::events::*;
use mypulse_protocol::models::DeviceDescriptor;
use mypulse_protocol::{WorktreeSnapshot, MAX_BATCH_EVENTS, SCHEMA_VERSION};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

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
        .route("/dashboard", get(crate::dashboard::index))
        .route("/dashboard/app.js", get(crate::dashboard::script))
        .route("/dashboard/app.css", get(crate::dashboard::style))
        .route("/api/v1/mypulse/devices/register", post(register_device))
        .route("/api/v1/mypulse/events/batch", post(ingest_batch))
        .route("/api/v1/mypulse/snapshots", post(ingest_snapshot))
        .route("/api/v1/mypulse/members", get(get_members))
        .route("/api/v1/mypulse/devices", get(get_devices))
        .route("/api/v1/mypulse/devices/{device_id}", delete(delete_device))
        .route("/api/v1/mypulse/repositories", get(get_repositories))
        .route("/api/v1/mypulse/worktrees", get(get_worktrees))
        .route("/api/v1/mypulse/sessions", get(get_sessions))
        .route("/api/v1/mypulse/activity", get(get_activity))
        .route("/api/v1/mypulse/overlaps", get(get_overlaps))
        .route("/api/v1/mypulse/state", get(get_state))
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
    }))
}

fn mypulse_core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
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
        let target_member: Option<String> = tx
            .query_row(
                "SELECT member_id FROM devices WHERE device_id=?1",
                params![device_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(member_id) = target_member else {
            return Err(ApiError::NotFound("device not found".into()));
        };
        let n = tx.execute(
            "UPDATE devices SET revoked_at=?1 WHERE device_id=?2 AND revoked_at IS NULL",
            params![fmt_ts(now), device_id],
        )?;
        if n == 0 {
            return Err(ApiError::NotFound("device already revoked".into()));
        }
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
                    let max = latest_stream_cursor(&conn).unwrap_or(0);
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
                            let _ = max;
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
    let restricted_now = |conn: &rusqlite::Connection| -> Result<bool, ApiError> {
        Ok(conn
            .query_row(
                "SELECT restricted FROM project_acl WHERE repository_id=?1",
                params![repository_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0)
            != 0)
    };
    match action {
        "restrict" => {
            conn.execute(
                "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 1, ?2)
                 ON CONFLICT(repository_id) DO UPDATE SET restricted=1, updated_at=excluded.updated_at",
                params![repository_id, fmt_ts(now)],
            )?;
        }
        "open" | "unrestrict" => {
            conn.execute(
                "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 0, ?2)
                 ON CONFLICT(repository_id) DO UPDATE SET restricted=0, updated_at=excluded.updated_at",
                params![repository_id, fmt_ts(now)],
            )?;
            conn.execute(
                "DELETE FROM project_access WHERE repository_id=?1",
                params![repository_id],
            )?;
        }
        "grant" | "revoke" => {
            let member_ref =
                member_ref.ok_or_else(|| ApiError::BadRequest("member is required".into()))?;
            let member_id = auth::find_member_by_handle_or_id(&conn, member_ref)?
                .ok_or_else(|| ApiError::NotFound("member not found".into()))?;
            conn.execute(
                "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 1, ?2)
                 ON CONFLICT(repository_id) DO UPDATE SET updated_at=excluded.updated_at",
                params![repository_id, fmt_ts(now)],
            )?;
            if action == "grant" {
                conn.execute(
                    "INSERT OR IGNORE INTO project_access(repository_id, member_id, granted_at) VALUES(?1,?2,?3)",
                    params![repository_id, member_id, fmt_ts(now)],
                )?;
            } else {
                conn.execute(
                    "DELETE FROM project_access WHERE repository_id=?1 AND member_id=?2",
                    params![repository_id, member_id],
                )?;
            }
        }
        other => return Err(ApiError::BadRequest(format!("unknown action '{other}'"))),
    }
    let members: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT member_id FROM project_access WHERE repository_id=?1 ORDER BY member_id",
        )?;
        let rows = stmt.query_map(params![repository_id], |r| r.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    Ok(Json(json!({
        "repository_id": repository_id,
        "restricted": restricted_now(&conn)?,
        "members": members,
    })))
}

#[allow(dead_code)]
fn _unused(_: WorkspaceStateAlias, _: WorktreeSnapshot, _: DeviceDescriptor, _: HashSet<String>) {}

#[allow(dead_code)]
type WorkspaceStateAlias = mypulse_protocol::WorkspaceState;

#[allow(dead_code)]
fn _unused_event(_: &ActivityEvent) -> Option<EventType> {
    None
}

/// Convert an axum `Response` helper for tests.
pub fn ok_response(body: Json<Value>) -> Response {
    body.into_response()
}
