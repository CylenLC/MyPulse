//! Project access-control and device-revocation operations shared by the HTTP
//! admin API and the `mypulse-server` operator CLI.

use chrono::{DateTime, Utc};
use mypulse_protocol::models::RepositoryVisibility;
use rusqlite::{params, Connection, OptionalExtension};

use crate::projection::fmt_ts;

/// Current sharing state of a repository: `(owner_member_id, visibility)`.
/// Returns `None` when the repository does not exist.
pub fn repository_sharing(
    conn: &Connection,
    repository_id: &str,
) -> rusqlite::Result<Option<(Option<String>, RepositoryVisibility)>> {
    conn.query_row(
        "SELECT owner_member_id, visibility FROM repositories WHERE repository_id=?1",
        params![repository_id],
        |r| {
            let owner: Option<String> = r.get(0)?;
            let visibility: String = r.get(1)?;
            Ok(Some((
                owner,
                RepositoryVisibility::parse(&visibility).unwrap_or_default(),
            )))
        },
    )
    .optional()
    .map(Option::flatten)
}

/// Change a repository's sharing visibility. `shared_at` records the last time
/// the repository was made visible to the team.
pub fn set_repository_visibility(
    conn: &Connection,
    repository_id: &str,
    visibility: RepositoryVisibility,
    now: DateTime<Utc>,
) -> rusqlite::Result<usize> {
    let now_s = fmt_ts(now);
    conn.execute(
        "UPDATE repositories
         SET visibility=?1,
             shared_at=CASE WHEN ?1='team' THEN ?2 ELSE shared_at END,
             updated_at=?2
         WHERE repository_id=?3",
        params![visibility.as_str(), now_s, repository_id],
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAccess {
    pub restricted: bool,
    pub members: Vec<String>,
}

/// Current ACL state of a repository (restricted flag + granted member ids).
pub fn project_access(conn: &Connection, repository_id: &str) -> rusqlite::Result<ProjectAccess> {
    let restricted = conn
        .query_row(
            "SELECT restricted FROM project_acl WHERE repository_id=?1",
            params![repository_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .map(|v| v != 0)
        .unwrap_or(false);
    let mut stmt = conn.prepare(
        "SELECT member_id FROM project_access WHERE repository_id=?1 ORDER BY member_id",
    )?;
    let members = stmt
        .query_map(params![repository_id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ProjectAccess {
        restricted,
        members,
    })
}

/// Restrict a repository to explicitly granted members.
pub fn restrict_project(
    conn: &Connection,
    repository_id: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 1, ?2)
         ON CONFLICT(repository_id) DO UPDATE SET restricted=1, updated_at=excluded.updated_at",
        params![repository_id, fmt_ts(now)],
    )?;
    Ok(())
}

/// Remove restrictions and all grants, making the project visible to everyone.
pub fn open_project(
    conn: &Connection,
    repository_id: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 0, ?2)
         ON CONFLICT(repository_id) DO UPDATE SET restricted=0, updated_at=excluded.updated_at",
        params![repository_id, fmt_ts(now)],
    )?;
    conn.execute(
        "DELETE FROM project_access WHERE repository_id=?1",
        params![repository_id],
    )?;
    Ok(())
}

/// Grant a member access. A new ACL row starts restricted; an existing row
/// keeps its current `restricted` flag (mirroring the API contract).
pub fn grant_project_access(
    conn: &Connection,
    repository_id: &str,
    member_id: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 1, ?2)
         ON CONFLICT(repository_id) DO UPDATE SET updated_at=excluded.updated_at",
        params![repository_id, fmt_ts(now)],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO project_access(repository_id, member_id, granted_at) VALUES(?1,?2,?3)",
        params![repository_id, member_id, fmt_ts(now)],
    )?;
    Ok(())
}

/// Revoke a member's access (the project stays restricted if it was).
pub fn revoke_project_access(
    conn: &Connection,
    repository_id: &str,
    member_id: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM project_access WHERE repository_id=?1 AND member_id=?2",
        params![repository_id, member_id],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevokeDeviceOutcome {
    Revoked { member_id: String },
    AlreadyRevoked,
    NotFound,
}

/// Revoke a device immediately. Returns the owning member on success so the
/// caller can record/publish the corresponding change. Takes `&Connection`, so
/// it can run inside a caller-owned transaction (a `Transaction` derefs to it).
pub fn revoke_device(
    conn: &Connection,
    device_id: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<RevokeDeviceOutcome> {
    let owner: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT member_id, revoked_at FROM devices WHERE device_id=?1",
            params![device_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match owner {
        None => Ok(RevokeDeviceOutcome::NotFound),
        Some((_, Some(_))) => Ok(RevokeDeviceOutcome::AlreadyRevoked),
        Some((member_id, None)) => {
            conn.execute(
                "UPDATE devices SET revoked_at=?1 WHERE device_id=?2 AND revoked_at IS NULL",
                params![fmt_ts(now), device_id],
            )?;
            Ok(RevokeDeviceOutcome::Revoked { member_id })
        }
    }
}
