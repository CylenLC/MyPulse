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
    let token = bearer_token(headers)
        .ok_or_else(|| ApiError::Unauthorized("missing bearer token".into()))?;
    authenticate_device_token(conn, &token)
        .ok_or_else(|| ApiError::Unauthorized("invalid or revoked device credential".into()))
}

/// Look up an active device by raw access token.
pub fn authenticate_device_token(conn: &Connection, token: &str) -> Option<DeviceAuth> {
    let hash = sha256_hex(token);
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT device_id, member_id, revoked_at FROM devices WHERE token_hash=?1",
            params![hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()
        .flatten();
    match row {
        Some((device_id, member_id, None)) => Some(DeviceAuth {
            device_id,
            member_id,
        }),
        _ => None,
    }
}

/// Authenticate a device bearer token (strict, returns explicit error).
pub fn authenticate_device_strict(
    conn: &Connection,
    headers: &axum::http::HeaderMap,
) -> Result<DeviceAuth, ApiError> {
    let token = bearer_token(headers)
        .ok_or_else(|| ApiError::Unauthorized("missing bearer token".into()))?;
    let hash = sha256_hex(&token);
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT device_id, member_id, revoked_at FROM devices WHERE token_hash=?1",
            params![hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    match row {
        Some((device_id, member_id, None)) => Ok(DeviceAuth {
            device_id,
            member_id,
        }),
        Some(_) => Err(ApiError::Unauthorized("device credential revoked".into())),
        None => Err(ApiError::Unauthorized("invalid device credential".into())),
    }
}

pub fn is_admin_token(config: &ServerConfig, headers: &axum::http::HeaderMap) -> bool {
    match (&config.admin_token, bearer_token(headers)) {
        (Some(expected), Some(provided)) => constant_time_eq(expected, &provided),
        _ => false,
    }
}

/// Authorize a read endpoint (dashboard, API and SSE).
pub fn authorize_read(
    conn: &Connection,
    config: &ServerConfig,
    headers: &axum::http::HeaderMap,
    query_token: Option<&str>,
) -> Result<Viewer, ApiError> {
    let provided = bearer_token(headers);
    if let Some(dashboard_token) = &config.dashboard_token {
        if let Some(t) = provided.as_deref().or(query_token) {
            if constant_time_eq(t, dashboard_token) {
                return Ok(Viewer::admin());
            }
        }
    }
    if let Some(t) = provided.as_deref() {
        if let Some(admin) = &config.admin_token {
            if constant_time_eq(t, admin) {
                return Ok(Viewer::admin());
            }
        }
    }
    // Fall back to device credentials when presented.
    if provided.is_some() {
        if let Ok(auth) = authenticate_device(conn, headers) {
            return Ok(Viewer::member(auth.member_id));
        }
        return Err(ApiError::Unauthorized("invalid credential".into()));
    }
    if let Some(t) = query_token {
        if let Some(dashboard_token) = &config.dashboard_token {
            if constant_time_eq(t, dashboard_token) {
                return Ok(Viewer::admin());
            }
        }
        if let Some(admin) = &config.admin_token {
            if constant_time_eq(t, admin) {
                return Ok(Viewer::admin());
            }
        }
        if let Some(auth) = authenticate_device_token(conn, t) {
            return Ok(Viewer::member(auth.member_id));
        }
        return Err(ApiError::Unauthorized("invalid credential".into()));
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
    if is_admin_token(config, headers) {
        return Ok(());
    }
    if let Some(t) = bearer_token(headers) {
        if let Some(dashboard) = &config.dashboard_token {
            if constant_time_eq(&t, dashboard) {
                return Ok(());
            }
        }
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
