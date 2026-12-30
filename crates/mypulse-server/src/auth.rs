//! Token generation, hashing, device/enrollment authentication and ACL-aware
//! viewer resolution.

use anyhow::Result;
use chrono::{DateTime, Utc};
use mypulse_protocol::models::MemberView;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::config::ServerConfig;
use crate::error::ApiError;
use crate::projection::fmt_ts;

pub fn sha256_hex(input: &str) -> String {
    let mut h = Sha256::new();
    h.update(input.as_bytes());
    hex::encode(h.finalize())
}

fn random_hex(bytes: usize) -> String {
    let mut out = String::with_capacity(bytes * 2);
    while out.len() < bytes * 2 {
        let id = Uuid::new_v4();
        out.push_str(&id.simple().to_string());
    }
    out.truncate(bytes * 2);
    out
}

pub fn new_member_id() -> String {
    format!("mem_{}", &random_hex(6))
}

/// One-time enrollment token (shown once; only its hash is stored).
pub fn new_enrollment_token() -> String {
    format!("mpe_{}", random_hex(20))
}

/// Device access token (shown once; only its hash is stored).
pub fn new_device_token() -> String {
    format!("mpd_{}", random_hex(24))
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn bearer_token(headers: &axum::http::HeaderMap) -> Option<String> {
    let raw = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let token = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))?;
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct DeviceAuth {
    pub device_id: String,
    pub member_id: String,
}

#[derive(Debug, Clone)]
pub struct Viewer {
    /// Member identity for ACL filtering; `None` with `is_admin = true` sees all.
    pub member_id: Option<String>,
    pub is_admin: bool,
}

impl Viewer {
    pub fn admin() -> Viewer {
        Viewer {
            member_id: None,
            is_admin: true,
        }
    }
    pub fn member(member_id: String) -> Viewer {
        Viewer {
            member_id: Some(member_id),
            is_admin: false,
        }
    }
}

pub fn member_view(
    conn: &Connection,
    member_id: &str,
) -> Result<Option<MemberView>, rusqlite::Error> {
    conn.query_row(
        "SELECT id, name, handle, github_login, avatar_url FROM members WHERE id=?1",
        params![member_id],
        |r| {
            Ok(MemberView {
                id: r.get(0)?,
                name: r.get(1)?,
                handle: r.get(2)?,
                github_login: r.get(3)?,
                avatar_url: r.get(4)?,
            })
        },
    )
    .optional()
}

/// Create a member plus its first one-time enrollment token. Returns
/// `(member_id, enrollment_token)`.
pub fn create_member(
    conn: &Connection,
    name: &str,
    handle: &str,
    github_login: Option<&str>,
) -> Result<(String, String), String> {
    let name = name.trim();
    let handle = handle.trim().to_ascii_lowercase();
    if name.is_empty() || handle.is_empty() {
        return Err("name and handle are required".to_string());
    }
    if handle.len() > 64 || name.len() > 120 {
        return Err("name or handle too long".to_string());
    }
    let id = new_member_id();
    let now = fmt_ts(Utc::now());
    let gh = github_login
        .map(|g| g.trim().trim_start_matches('@').to_ascii_lowercase())
        .filter(|g| !g.is_empty());
    conn.execute(
        "INSERT INTO members(id, name, handle, github_login, avatar_url, created_at) VALUES(?1,?2,?3,?4,NULL,?5)",
        params![id, name, handle, gh, now],
    )
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            format!("member handle or GitHub login already exists: {e}")
        } else {
            e.to_string()
        }
    })?;
    let (token, _) = create_enrollment_token(conn, &id, "initial").map_err(|e| e.to_string())?;
    Ok((id, token))
}

pub fn create_enrollment_token(
    conn: &Connection,
    member_id: &str,
    label: &str,
) -> Result<(String, String), rusqlite::Error> {
    let token = new_enrollment_token();
    let hash = sha256_hex(&token);
    conn.execute(
        "INSERT INTO enrollment_tokens(token_hash, member_id, label, created_at) VALUES(?1,?2,?3,?4)",
        params![hash, member_id, label, fmt_ts(Utc::now())],
    )?;
    Ok((token, hash))
}

pub fn find_member_by_handle_or_id(
    conn: &Connection,
    needle: &str,
) -> Result<Option<String>, rusqlite::Error> {
    let needle = needle.trim();
    let lower = needle.to_ascii_lowercase();
    conn.query_row(
        "SELECT id FROM members WHERE id=?1 OR handle=?2 OR lower(github_login)=?2",
        params![needle, lower],
        |r| r.get::<_, String>(0),
    )
    .optional()
}

/// Authenticate a device bearer token.
pub fn authenticate_device(
    conn: &Connection,
    headers: &axum::http::HeaderMap,
) -> Result<DeviceAuth, ApiError> {
    authenticate_device_strict(conn, headers).map_err(|e| match e {
        ApiError::Internal(detail) => ApiError::Internal(detail),
        _ => ApiError::Unauthorized("invalid or revoked device credential".into()),
    })
}

/// Look up an active device by raw access token.
pub fn authenticate_device_token(conn: &Connection, token: &str) -> Option<DeviceAuth> {
    match lookup_device_token(conn, token) {
        Ok(DeviceTokenLookup::Active(auth)) => Some(auth),
        _ => None,
    }
}

enum DeviceTokenLookup {
    Active(DeviceAuth),
    Revoked,
    Missing,
}

fn lookup_device_token(
    conn: &Connection,
    token: &str,
) -> Result<DeviceTokenLookup, rusqlite::Error> {
    let hash = sha256_hex(token);
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT device_id, member_id, revoked_at FROM devices WHERE token_hash=?1",
            params![hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(match row {
        Some((device_id, member_id, None)) => DeviceTokenLookup::Active(DeviceAuth {
            device_id,
            member_id,
        }),
        Some(_) => DeviceTokenLookup::Revoked,
        None => DeviceTokenLookup::Missing,
    })
}

/// Authenticate a device bearer token (strict, returns explicit error).
pub fn authenticate_device_strict(
    conn: &Connection,
    headers: &axum::http::HeaderMap,
) -> Result<DeviceAuth, ApiError> {
    let token = bearer_token(headers)
        .ok_or_else(|| ApiError::Unauthorized("missing bearer token".into()))?;
    match lookup_device_token(conn, &token).map_err(|e| ApiError::Internal(e.to_string()))? {
        DeviceTokenLookup::Active(auth) => Ok(auth),
        DeviceTokenLookup::Revoked => {
            Err(ApiError::Unauthorized("device credential revoked".into()))
        }
        DeviceTokenLookup::Missing => {
            Err(ApiError::Unauthorized("invalid device credential".into()))
        }
    }
}

pub fn is_admin_token(config: &ServerConfig, headers: &axum::http::HeaderMap) -> bool {
    match (&config.admin_token, bearer_token(headers)) {
        (Some(expected), Some(provided)) => constant_time_eq(expected, &provided),
        _ => false,
    }
}

/// Match a raw token against the configured dashboard and admin tokens.
fn admin_viewer_for_token(config: &ServerConfig, token: &str) -> Option<Viewer> {
    if let Some(dashboard_token) = &config.dashboard_token {
        if constant_time_eq(token, dashboard_token) {
            return Some(Viewer::admin());
        }
    }
    if let Some(admin) = &config.admin_token {
        if constant_time_eq(token, admin) {
            return Some(Viewer::admin());
        }
    }
    None
}

/// True when the request carries the dashboard or admin bearer token.
fn is_privileged_request(config: &ServerConfig, headers: &axum::http::HeaderMap) -> bool {
    bearer_token(headers)
        .as_deref()
        .and_then(|t| admin_viewer_for_token(config, t))
        .is_some()
}

/// Authorize a read endpoint (dashboard, API and SSE).
pub fn authorize_read(
    conn: &Connection,
    config: &ServerConfig,
    headers: &axum::http::HeaderMap,
    query_token: Option<&str>,
) -> Result<Viewer, ApiError> {
    let provided = bearer_token(headers);
    if let Some(t) = provided.as_deref() {
        if let Some(viewer) = admin_viewer_for_token(config, t) {
            return Ok(viewer);
        }
    }
    // Browser session cookie (GitHub OAuth sign-in).
    if let Some(member_id) = session_member(conn, headers) {
        return Ok(Viewer::member(member_id));
    }
    // Query tokens (SSE) are checked for admin privileges after the cookie,
    // matching the historical authorization order.
    if let Some(t) = provided.as_deref().or(query_token) {
        if provided.is_none() {
            if let Some(viewer) = admin_viewer_for_token(config, t) {
                return Ok(viewer);
            }
        }
        return authenticate_device_token(conn, t)
            .map(|auth| Viewer::member(auth.member_id))
            .ok_or_else(|| ApiError::Unauthorized("invalid credential".into()));
    }
    if config.dashboard_token.is_some() {
        return Err(ApiError::Unauthorized("dashboard token required".into()));
    }
    // Open reference mode (loopback / trusted network).
    Ok(Viewer::admin())
}

/// Authorize device revocation: admin, the device itself, or a sibling device
/// of the same member.
pub fn authorize_device_revoke(
    conn: &Connection,
    config: &ServerConfig,
    headers: &axum::http::HeaderMap,
    target_device: &str,
) -> Result<(), ApiError> {
    if is_privileged_request(config, headers) {
        return Ok(());
    }
    let auth = authenticate_device(conn, headers)?;
    let target_member: Option<String> = conn
        .query_row(
            "SELECT member_id FROM devices WHERE device_id=?1",
            params![target_device],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    match target_member {
        Some(m) if m == auth.member_id => Ok(()),
        Some(_) => Err(ApiError::Forbidden(
            "cannot revoke another member's device".into(),
        )),
        None => Err(ApiError::NotFound("device not found".into())),
    }
}

const ONLINE_WINDOW_DEFAULT: i64 = 180;

pub fn is_online(
    last_seen: Option<&str>,
    revoked_at: Option<&str>,
    now: DateTime<Utc>,
    timeout_secs: u64,
) -> bool {
    if revoked_at.is_some() {
        return false;
    }
    let Some(last) = last_seen else { return false };
    let Ok(parsed) = DateTime::parse_from_rfc3339(last) else {
        return false;
    };
    let delta = now
        .signed_duration_since(parsed.with_timezone(&Utc))
        .num_seconds();
    let timeout = if timeout_secs == 0 {
        ONLINE_WINDOW_DEFAULT as u64
    } else {
        timeout_secs
    };
    delta <= timeout as i64
}

// ---------------------------------------------------------------------------
// Browser sessions, GitHub OAuth state and one-time desktop login codes
// ---------------------------------------------------------------------------

pub const SESSION_COOKIE: &str = "mypulse_session";
pub const SESSION_TTL_DAYS: i64 = 30;

fn new_opaque_token(prefix: &str) -> String {
    format!("{prefix}_{}", random_hex(24))
}

/// Read a cookie value from the `Cookie` header(s).
pub fn cookie_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    for value in headers.get_all(axum::http::header::COOKIE).iter() {
        let Ok(text) = value.to_str() else { continue };
        for part in text.split(';') {
            let part = part.trim();
            if let Some((k, v)) = part.split_once('=') {
                if k.trim() == name && !v.is_empty() {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

/// Resolve a browser session cookie to a member id.
pub fn session_member(conn: &Connection, headers: &axum::http::HeaderMap) -> Option<String> {
    let token = cookie_value(headers, SESSION_COOKIE)?;
    session_member_by_token(conn, &token, Utc::now())
}

/// Resolve a raw session token to a member id, expiring stale sessions.
pub fn session_member_by_token(
    conn: &Connection,
    token: &str,
    now: DateTime<Utc>,
) -> Option<String> {
    let hash = sha256_hex(token);
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT member_id, expires_at FROM auth_sessions WHERE session_hash=?1",
            params![hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten();
    let (member_id, expires_at) = row?;
    let Ok(exp) = DateTime::parse_from_rfc3339(&expires_at) else {
        return None;
    };
    if exp.with_timezone(&Utc) <= now {
        let _ = conn.execute(
            "DELETE FROM auth_sessions WHERE session_hash=?1",
            params![hash],
        );
        return None;
    }
    let _ = conn.execute(
        "UPDATE auth_sessions SET last_seen_at=?1 WHERE session_hash=?2",
        params![fmt_ts(now), hash],
    );
    Some(member_id)
}

/// Create a browser session; returns the raw cookie token (stored hashed).
pub fn create_session(
    conn: &Connection,
    member_id: &str,
    ttl_days: i64,
    now: DateTime<Utc>,
) -> rusqlite::Result<String> {
    let token = new_opaque_token("mps");
    let hash = sha256_hex(&token);
    let expires = now + chrono::Duration::days(ttl_days.max(1));
    conn.execute(
        "INSERT INTO auth_sessions(session_hash, member_id, created_at, expires_at, last_seen_at) VALUES(?1,?2,?3,?4,?3)",
        params![hash, member_id, fmt_ts(now), fmt_ts(expires)],
    )?;
    Ok(token)
}

pub fn delete_session(conn: &Connection, token: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM auth_sessions WHERE session_hash=?1",
        params![sha256_hex(token)],
    )
}

/// Remember an OAuth `state` value for 10 minutes with an optional redirect URI.
pub fn create_oauth_state(
    conn: &Connection,
    redirect_uri: Option<&str>,
    now: DateTime<Utc>,
) -> rusqlite::Result<String> {
    let state = new_opaque_token("mpst");
    let expires = now + chrono::Duration::minutes(10);
    conn.execute(
        "INSERT INTO oauth_states(state, redirect_uri, created_at, expires_at) VALUES(?1,?2,?3,?4)",
        params![state, redirect_uri, fmt_ts(now), fmt_ts(expires)],
    )?;
    Ok(state)
}

/// Validate and consume an OAuth state. Outer `None` means unknown, expired
/// or already used; `Some(redirect_uri)` is the stored desktop redirect.
pub fn consume_oauth_state(
    conn: &Connection,
    state: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<Option<Option<String>>> {
    let row: Option<(Option<String>, String, Option<String>)> = conn
        .query_row(
            "SELECT redirect_uri, expires_at, consumed_at FROM oauth_states WHERE state=?1",
            params![state],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((redirect_uri, expires_at, consumed_at)) = row else {
        return Ok(None);
    };
    if consumed_at.is_some() {
        return Ok(None);
    }
    let Ok(exp) = DateTime::parse_from_rfc3339(&expires_at) else {
        return Ok(None);
    };
    if exp.with_timezone(&Utc) <= now {
        return Ok(None);
    }
    conn.execute(
        "UPDATE oauth_states SET consumed_at=?1 WHERE state=?2",
        params![fmt_ts(now), state],
    )?;
    Ok(Some(redirect_uri))
}

/// One-time code handed to the desktop app over its loopback redirect.
pub fn create_login_code(
    conn: &Connection,
    member_id: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<String> {
    let code = new_opaque_token("mplc");
    let expires = now + chrono::Duration::minutes(2);
    conn.execute(
        "INSERT INTO login_codes(code_hash, member_id, created_at, expires_at) VALUES(?1,?2,?3,?4)",
        params![sha256_hex(&code), member_id, fmt_ts(now), fmt_ts(expires)],
    )?;
    Ok(code)
}

/// Consume a one-time desktop login code, returning the member id.
pub fn consume_login_code(
    conn: &Connection,
    code: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<Option<String>> {
    let hash = sha256_hex(code);
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT member_id, expires_at, consumed_at FROM login_codes WHERE code_hash=?1",
            params![hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((member_id, expires_at, consumed_at)) = row else {
        return Ok(None);
    };
    if consumed_at.is_some() {
        return Ok(None);
    }
    let Ok(exp) = DateTime::parse_from_rfc3339(&expires_at) else {
        return Ok(None);
    };
    if exp.with_timezone(&Utc) <= now {
        return Ok(None);
    }
    conn.execute(
        "UPDATE login_codes SET consumed_at=?1 WHERE code_hash=?2",
        params![fmt_ts(now), hash],
    )?;
    Ok(Some(member_id))
}

/// Find or create a member for a GitHub login (self-service sign-up).
pub fn upsert_github_member(
    conn: &Connection,
    login: &str,
    name: Option<&str>,
    avatar_url: Option<&str>,
) -> Result<MemberView, String> {
    let login = login.trim().trim_start_matches('@').to_ascii_lowercase();
    if login.is_empty() {
        return Err("empty GitHub login".into());
    }
    let display = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| login.clone());
    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM members WHERE lower(github_login)=?1",
            params![login],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let id = match existing {
        Some(id) => {
            conn.execute(
                "UPDATE members SET avatar_url=COALESCE(?1, avatar_url) WHERE id=?2",
                params![avatar_url, id],
            )
            .map_err(|e| e.to_string())?;
            id
        }
        None => {
            let base: String = login
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(48)
                .collect();
            let base = if base.is_empty() {
                "user".to_string()
            } else {
                base
            };
            let mut handle = base.clone();
            let mut n = 1;
            loop {
                let taken: Option<String> = conn
                    .query_row(
                        "SELECT id FROM members WHERE handle=?1",
                        params![handle],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if taken.is_none() {
                    break;
                }
                n += 1;
                handle = format!("{base}-{n}");
            }
            let id = new_member_id();
            conn.execute(
                "INSERT INTO members(id, name, handle, github_login, avatar_url, created_at) VALUES(?1,?2,?3,?4,?5,?6)",
                params![id, display, handle, login, avatar_url, fmt_ts(Utc::now())],
            )
            .map_err(|e| e.to_string())?;
            id
        }
    };
    member_view(conn, &id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "member missing after upsert".to_string())
}
