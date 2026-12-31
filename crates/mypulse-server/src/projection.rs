//! Event ingestion, idempotency, state projection and activity/stream records.

use chrono::{DateTime, Utc};
use mypulse_protocol::api::{ActivityItem, IngestStatus, StreamUpdate};
use mypulse_protocol::events::*;
use mypulse_protocol::models::{CodingActivityState, CodingSessionMeta, TestStatus, WorkSession};
use mypulse_protocol::parse_event;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::ApiError;

pub use mypulse_protocol::time::{fmt_ts, parse_ts, ts_us};

pub fn short_hash(hash: &str) -> String {
    hash.chars().take(7).collect()
}

// ---------------------------------------------------------------------------
// Row types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct WorkspaceDbRow {
    pub workspace_id: String,
    pub repository_id: String,
    pub local_repository_id: Option<String>,
    pub member_id: String,
    pub device_id: String,
    pub is_main: bool,
    pub branch: Option<String>,
    pub head_commit: Option<String>,
    pub detached: bool,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub modified_files: u32,
    pub staged_files: u32,
    pub untracked_files: u32,
    pub added_lines: u32,
    pub deleted_lines: u32,
    pub has_uncommitted_changes: bool,
    pub changed_files: Vec<String>,
    pub test_status: Option<TestStatus>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub last_occurred_us: i64,
    pub last_sequence: i64,
    pub active: bool,
    pub outside_authorized_roots: bool,
}

#[derive(Debug, Clone)]
pub struct SessionDbRow {
    pub session_id: String,
    pub workspace_id: Option<String>,
    pub repository_id: Option<String>,
    pub member_id: String,
    pub device_id: String,
    pub source: EventSource,
    pub objective: Option<String>,
    pub current_step: Option<String>,
    pub status: SessionStatus,
    pub latest_summary: Option<String>,
    pub blockers: Vec<String>,
    pub related_issue: Option<String>,
    pub related_pr: Option<String>,
    pub test_status: Option<TestStatus>,
    pub coding: Option<CodingSessionMeta>,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub last_occurred_us: i64,
    pub last_sequence: i64,
}

impl SessionDbRow {
    pub fn to_work_session(&self, _member_name: Option<&str>) -> WorkSession {
        WorkSession {
            session_id: self.session_id.clone(),
            workspace_id: self.workspace_id.clone(),
            repository_id: self.repository_id.clone(),
            member_id: Some(self.member_id.clone()),
            device_id: Some(self.device_id.clone()),
            source: self.source,
            objective: self.objective.clone(),
            current_step: self.current_step.clone(),
            status: self.status,
            latest_summary: self.latest_summary.clone(),
            blockers: self.blockers.clone(),
            related_issue: self.related_issue.clone(),
            related_pr: self.related_pr.clone(),
            test_status: self.test_status.clone(),
            coding: self.coding.clone(),
            started_at: self.started_at,
            updated_at: self.updated_at,
            ended_at: self.ended_at,
        }
    }
}

fn parse_source(value: &str) -> EventSource {
    match value {
        "git-watcher" => EventSource::GitWatcher,
        "repository-discovery" => EventSource::RepositoryDiscovery,
        "worktree-discovery" => EventSource::WorktreeDiscovery,
        "session-cli" => EventSource::SessionCli,
        "claude-code" => EventSource::ClaudeCode,
        "codex" => EventSource::Codex,
        "test-reporter" => EventSource::TestReporter,
        "generic-ipc" => EventSource::GenericIpc,
        "manual" => EventSource::Manual,
        "github" => EventSource::GitHub,
        _ => EventSource::Daemon,
    }
}

fn parse_session_status(value: &str) -> SessionStatus {
    match value {
        "blocked" => SessionStatus::Blocked,
        "completed" => SessionStatus::Completed,
        "stale" => SessionStatus::Stale,
        _ => SessionStatus::Active,
    }
}

pub fn get_workspace(
    conn: &Connection,
    workspace_id: &str,
) -> Result<Option<WorkspaceDbRow>, rusqlite::Error> {
    conn.query_row(
        "SELECT workspace_id, repository_id, local_repository_id, member_id, device_id, is_main, branch, head_commit, detached,
                ahead, behind, modified_files, staged_files, untracked_files, added_lines, deleted_lines, has_uncommitted_changes,
                changed_files_json, test_status_json, last_activity_at, updated_at, last_occurred_us, last_sequence, active, outside_authorized_roots
         FROM workspaces WHERE workspace_id=?1",
        params![workspace_id],
        row_to_workspace,
    )
    .optional()
}

pub fn list_workspaces(conn: &Connection) -> Result<Vec<WorkspaceDbRow>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT workspace_id, repository_id, local_repository_id, member_id, device_id, is_main, branch, head_commit, detached,
                ahead, behind, modified_files, staged_files, untracked_files, added_lines, deleted_lines, has_uncommitted_changes,
                changed_files_json, test_status_json, last_activity_at, updated_at, last_occurred_us, last_sequence, active, outside_authorized_roots
         FROM workspaces ORDER BY workspace_id",
    )?;
    let rows = stmt
        .query_map([], row_to_workspace)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn row_to_workspace(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkspaceDbRow> {
    let changed_json: String = r.get(17)?;
    let test_json: Option<String> = r.get(18)?;
    let last_activity: Option<String> = r.get(19)?;
    let updated: String = r.get(20)?;
    Ok(WorkspaceDbRow {
        workspace_id: r.get(0)?,
        repository_id: r.get(1)?,
        local_repository_id: r.get(2)?,
        member_id: r.get(3)?,
        device_id: r.get(4)?,
        is_main: r.get::<_, i64>(5)? != 0,
        branch: r.get(6)?,
        head_commit: r.get(7)?,
        detached: r.get::<_, i64>(8)? != 0,
        ahead: r.get::<_, Option<i64>>(9)?.map(|v| v as u32),
        behind: r.get::<_, Option<i64>>(10)?.map(|v| v as u32),
        modified_files: r.get::<_, i64>(11)? as u32,
        staged_files: r.get::<_, i64>(12)? as u32,
        untracked_files: r.get::<_, i64>(13)? as u32,
        added_lines: r.get::<_, i64>(14)? as u32,
        deleted_lines: r.get::<_, i64>(15)? as u32,
        has_uncommitted_changes: r.get::<_, i64>(16)? != 0,
        changed_files: serde_json::from_str(&changed_json).unwrap_or_default(),
        test_status: test_json.and_then(|j| serde_json::from_str(&j).ok()),
        last_activity_at: last_activity.and_then(|s| parse_ts(&s)),
        updated_at: parse_ts(&updated).unwrap_or_else(Utc::now),
        last_occurred_us: r.get(21)?,
        last_sequence: r.get(22)?,
        active: r.get::<_, i64>(23)? != 0,
        outside_authorized_roots: r.get::<_, i64>(24)? != 0,
    })
}

fn save_workspace(conn: &Connection, w: &WorkspaceDbRow) -> Result<(), rusqlite::Error> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT workspace_id FROM workspaces WHERE workspace_id=?1",
            params![w.workspace_id],
            |r| r.get(0),
        )
        .optional()?;
    let params_vec: [&dyn rusqlite::ToSql; 25] = [
        &w.workspace_id,
        &w.repository_id,
        &w.local_repository_id,
        &w.member_id,
        &w.device_id,
        &(w.is_main as i64),
        &w.branch,
        &w.head_commit,
        &(w.detached as i64),
        &w.ahead,
        &w.behind,
        &(w.modified_files as i64),
        &(w.staged_files as i64),
        &(w.untracked_files as i64),
        &(w.added_lines as i64),
        &(w.deleted_lines as i64),
        &(w.has_uncommitted_changes as i64),
        &serde_json::to_string(&w.changed_files).unwrap_or_else(|_| "[]".into()),
        &w.test_status
            .as_ref()
            .and_then(|t| serde_json::to_string(t).ok()),
        &w.last_activity_at.map(fmt_ts),
        &fmt_ts(w.updated_at),
        &w.last_occurred_us,
        &w.last_sequence,
        &(w.active as i64),
        &(w.outside_authorized_roots as i64),
    ];
    if exists.is_some() {
        conn.execute(
            "UPDATE workspaces SET repository_id=?2, local_repository_id=?3, member_id=?4, device_id=?5, is_main=?6, branch=?7,
                head_commit=?8, detached=?9, ahead=?10, behind=?11, modified_files=?12, staged_files=?13, untracked_files=?14,
                added_lines=?15, deleted_lines=?16, has_uncommitted_changes=?17, changed_files_json=?18, test_status_json=?19,
                last_activity_at=?20, updated_at=?21, last_occurred_us=?22, last_sequence=?23, active=?24, outside_authorized_roots=?25
             WHERE workspace_id=?1",
            &params_vec[..],
        )?;
    } else {
        conn.execute(
            "INSERT INTO workspaces(workspace_id, repository_id, local_repository_id, member_id, device_id, is_main, branch, head_commit,
                detached, ahead, behind, modified_files, staged_files, untracked_files, added_lines, deleted_lines, has_uncommitted_changes,
                changed_files_json, test_status_json, last_activity_at, updated_at, last_occurred_us, last_sequence, active, outside_authorized_roots)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)",
            &params_vec[..],
        )?;
    }
    Ok(())
}

pub fn get_session(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<SessionDbRow>, rusqlite::Error> {
    conn.query_row(
        "SELECT session_id, workspace_id, repository_id, member_id, device_id, source, objective, current_step, status, latest_summary,
                blockers_json, related_issue, related_pr, test_status_json, started_at, updated_at, ended_at, last_occurred_us, last_sequence, coding_json
         FROM sessions WHERE session_id=?1",
        params![session_id],
        row_to_session,
    )
    .optional()
}

pub fn list_sessions(conn: &Connection) -> Result<Vec<SessionDbRow>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT session_id, workspace_id, repository_id, member_id, device_id, source, objective, current_step, status, latest_summary,
                blockers_json, related_issue, related_pr, test_status_json, started_at, updated_at, ended_at, last_occurred_us, last_sequence, coding_json
         FROM sessions ORDER BY updated_at DESC, session_id",
    )?;
    let rows = stmt
        .query_map([], row_to_session)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn row_to_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionDbRow> {
    let source: String = r.get(5)?;
    let status: String = r.get(8)?;
    let blockers_json: String = r.get(10)?;
    let test_json: Option<String> = r.get(13)?;
    let started: String = r.get(14)?;
    let updated: String = r.get(15)?;
    let ended: Option<String> = r.get(16)?;
    let coding_json: Option<String> = r.get(19)?;
    Ok(SessionDbRow {
        session_id: r.get(0)?,
        workspace_id: r.get(1)?,
        repository_id: r.get(2)?,
        member_id: r.get(3)?,
        device_id: r.get(4)?,
        source: parse_source(&source),
        objective: r.get(6)?,
        current_step: r.get(7)?,
        status: parse_session_status(&status),
        latest_summary: r.get(9)?,
        blockers: serde_json::from_str(&blockers_json).unwrap_or_default(),
        related_issue: r.get(11)?,
        related_pr: r.get(12)?,
        test_status: test_json.and_then(|j| serde_json::from_str(&j).ok()),
        coding: coding_json.and_then(|j| serde_json::from_str::<CodingSessionMeta>(&j).ok()),
        started_at: parse_ts(&started).unwrap_or_else(Utc::now),
        updated_at: parse_ts(&updated).unwrap_or_else(Utc::now),
        ended_at: ended.and_then(|s| parse_ts(&s)),
        last_occurred_us: r.get(17)?,
        last_sequence: r.get(18)?,
    })
}

fn save_session(conn: &Connection, s: &SessionDbRow) -> Result<(), rusqlite::Error> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT session_id FROM sessions WHERE session_id=?1",
            params![s.session_id],
            |r| r.get(0),
        )
        .optional()?;
    let args: [&dyn rusqlite::ToSql; 20] = [
        &s.session_id,
        &s.workspace_id,
        &s.repository_id,
        &s.member_id,
        &s.device_id,
        &s.source.as_str(),
        &s.objective,
        &s.current_step,
        &s.status.as_str(),
        &s.latest_summary,
        &serde_json::to_string(&s.blockers).unwrap_or_else(|_| "[]".into()),
        &s.related_issue,
        &s.related_pr,
        &s.test_status
            .as_ref()
            .and_then(|t| serde_json::to_string(t).ok()),
        &fmt_ts(s.started_at),
        &fmt_ts(s.updated_at),
        &s.ended_at.map(fmt_ts),
        &s.last_occurred_us,
        &s.last_sequence,
        &s.coding
            .as_ref()
            .and_then(|c| serde_json::to_string(c).ok()),
    ];
    if exists.is_some() {
        conn.execute(
            "UPDATE sessions SET workspace_id=?2, repository_id=?3, member_id=?4, device_id=?5, source=?6, objective=?7, current_step=?8,
                status=?9, latest_summary=?10, blockers_json=?11, related_issue=?12, related_pr=?13, test_status_json=?14, started_at=?15,
                updated_at=?16, ended_at=?17, last_occurred_us=?18, last_sequence=?19, coding_json=?20
             WHERE session_id=?1",
            &args[..],
        )?;
    } else {
        conn.execute(
            "INSERT INTO sessions(session_id, workspace_id, repository_id, member_id, device_id, source, objective, current_step, status,
                latest_summary, blockers_json, related_issue, related_pr, test_status_json, started_at, updated_at, ended_at, last_occurred_us, last_sequence, coding_json)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
            &args[..],
        )?;
    }
    Ok(())
}

/// Set the repository owner to the first member who reports it (never overwrites).
fn claim_repository_owner(
    conn: &Connection,
    repository_id: &str,
    member_id: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE repositories SET owner_member_id=?1 WHERE repository_id=?2 AND owner_member_id IS NULL",
        params![member_id, repository_id],
    )?;
    Ok(())
}

/// True when the repository exists, is `private`, and is not owned by `member_id`.
fn repository_private_to_other(
    conn: &Connection,
    repository_id: &str,
    member_id: &str,
) -> Result<bool, rusqlite::Error> {
    let Some((owner, visibility)) = crate::acl::repository_sharing(conn, repository_id)? else {
        return Ok(false);
    };
    Ok(
        visibility == mypulse_protocol::models::RepositoryVisibility::Private
            && owner.as_deref() != Some(member_id),
    )
}

fn ensure_repository(
    conn: &Connection,
    repository_id: &str,
    name: Option<&str>,
    now: DateTime<Utc>,
) -> Result<String, rusqlite::Error> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT name FROM repositories WHERE repository_id=?1",
            params![repository_id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(existing_name) = existing {
        if let Some(n) = name {
            if !n.is_empty() && n != existing_name {
                conn.execute(
                    "UPDATE repositories SET name=?1, updated_at=?2 WHERE repository_id=?3",
                    params![n, fmt_ts(now), repository_id],
                )?;
            }
        }
    } else {
        conn.execute(
            "INSERT INTO repositories(repository_id, name, canonical_remote, host, owner, has_remote, first_seen_at, updated_at)
             VALUES(?1, ?2, NULL, NULL, NULL, 0, ?3, ?3)",
            params![repository_id, name.unwrap_or(repository_id), fmt_ts(now)],
        )?;
    }
    Ok(repository_id.to_string())
}

// ---------------------------------------------------------------------------
// Ordering helpers (late events never overwrite newer projected state)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Order {
    us: i64,
    seq: i64,
}

impl Order {
    fn of(event: &ActivityEvent) -> Order {
        Order {
            us: ts_us(event.occurred_at),
            seq: event.sequence as i64,
        }
    }
    fn newer_than(self, us: i64, seq: i64) -> bool {
        (self.us, self.seq) >= (us, seq)
    }
}

/// Decide whether an incoming presence transition (heartbeat/snapshot/offline)
/// supersedes the device's stored presence. A strictly newer daemon generation
/// always wins; the same generation is ordered by `(occurred_at, sequence)`;
/// a stale generation or an old event from the same generation is ignored.
fn presence_accepts(
    conn: &Connection,
    device_id: &str,
    generation: Option<u64>,
    ord: Order,
) -> Result<bool, rusqlite::Error> {
    let row: Option<(i64, Option<String>, i64, i64)> = conn
        .query_row(
            "SELECT presence_generation, presence_state, presence_event_us, presence_sequence
             FROM devices WHERE device_id=?1",
            params![device_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((stored_gen, stored_state, stored_us, stored_seq)) = row else {
        return Ok(false);
    };
    let stored_gen = stored_gen.max(0) as u64;
    match generation {
        Some(g) if g > stored_gen => Ok(true),
        Some(g) if g == stored_gen => {
            if stored_gen == 0 && stored_state.is_none() {
                Ok(true)
            } else {
                Ok(ord.newer_than(stored_us, stored_seq))
            }
        }
        Some(_) => Ok(false),
        // Legacy clients without a generation use the event ordering tuple.
        None => Ok(ord.newer_than(stored_us, stored_seq)),
    }
}

/// Does this repository row have any durable reference (history or current)?
fn repository_has_references(
    conn: &Connection,
    repository_id: &str,
) -> Result<bool, rusqlite::Error> {
    let exists: i64 = conn.query_row(
        "SELECT CASE WHEN
            EXISTS(SELECT 1 FROM events WHERE repository_id=?1)
            OR EXISTS(SELECT 1 FROM activity WHERE repository_id=?1)
            OR EXISTS(SELECT 1 FROM sessions WHERE repository_id=?1)
            OR EXISTS(SELECT 1 FROM summaries WHERE repository_id=?1)
            OR EXISTS(SELECT 1 FROM repo_local WHERE repository_id=?1)
            OR EXISTS(SELECT 1 FROM workspaces WHERE repository_id=?1)
            OR EXISTS(SELECT 1 FROM github_issues WHERE repository_id=?1)
            OR EXISTS(SELECT 1 FROM github_pulls WHERE repository_id=?1)
            OR EXISTS(SELECT 1 FROM github_ci WHERE repository_id=?1)
         THEN 1 ELSE 0 END",
        params![repository_id],
        |r| r.get(0),
    )?;
    Ok(exists != 0)
}

/// Classify a repository row as `active` (has at least one active workspace),
/// `historical` (no active workspace but still referenced by history) or
/// `orphan` (no references at all). Historical/orphan rows are never deleted
/// here so historical events and ACLs keep resolving.
fn refresh_repository_lifecycle(
    conn: &Connection,
    repository_id: &str,
) -> Result<(), rusqlite::Error> {
    let active: i64 = conn.query_row(
        "SELECT COUNT(*) FROM workspaces WHERE repository_id=?1 AND active=1",
        params![repository_id],
        |r| r.get(0),
    )?;
    let lifecycle = if active > 0 {
        "active"
    } else if repository_has_references(conn, repository_id)? {
        "historical"
    } else {
        "orphan"
    };
    conn.execute(
        "UPDATE repositories SET lifecycle=?1 WHERE repository_id=?2 AND lifecycle <> ?1",
        params![lifecycle, repository_id],
    )?;
    Ok(())
}

/// Resolve the repository id currently valid for an event. Once a clone has a
/// newer identity mapping (discovery/migration), late events from the same
/// clone that still carry the old id are applied to the mapped identity so a
/// delayed event can never revert the workspace to the old project.
fn effective_repository_id(
    conn: &Connection,
    event: &ActivityEvent,
    fallback: &str,
) -> Result<String, rusqlite::Error> {
    let Some(local_id) = event.local_repository_id.as_deref() else {
        return Ok(fallback.to_string());
    };
    let mapping: Option<(String, i64, i64)> = conn
        .query_row(
            "SELECT repository_id, updated_us, updated_sequence
             FROM repo_local WHERE device_id=?1 AND local_repository_id=?2",
            params![event.device_id.to_string(), local_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((mapped, _updated_us, _updated_seq)) = mapping else {
        return Ok(fallback.to_string());
    };
    // The clone-level identity mapping (updated by discovery/migration) is
    // authoritative for workspace/session state; a stale event carrying the
    // old repository id can never revert the clone to the old project.
    let _ = fallback;
    Ok(mapped)
}

#[derive(Debug, Clone)]
struct RepoAclInfo {
    owner_member_id: Option<String>,
    visibility: Option<String>,
    shared_at: Option<String>,
    canonical_remote: Option<String>,
}

fn fetch_repo_acl(
    conn: &Connection,
    repository_id: &str,
) -> Result<Option<RepoAclInfo>, rusqlite::Error> {
    conn.query_row(
        "SELECT owner_member_id, visibility, shared_at, canonical_remote
         FROM repositories WHERE repository_id=?1",
        params![repository_id],
        |r| {
            Ok(RepoAclInfo {
                owner_member_id: r.get(0)?,
                visibility: r.get(1)?,
                shared_at: r.get(2)?,
                canonical_remote: r.get(3)?,
            })
        },
    )
    .optional()
}

/// A migration/re-point must never widen visibility of a private repository.
/// Moving a private source is allowed only when the target is absent, is
/// private for the same owner, or has no active workspaces and belongs to the
/// same owner (or is an unowned metadata placeholder) so that its ACL can be
/// replaced with the source's private ACL.
fn migration_acl_allowed(
    conn: &Connection,
    old_repository_id: &str,
    new_repository_id: &str,
    member_id: &str,
) -> Result<bool, rusqlite::Error> {
    let Some(old) = fetch_repo_acl(conn, old_repository_id)? else {
        return Ok(true);
    };
    if old.visibility.as_deref() != Some("private") {
        return Ok(true);
    }
    let old_owner = old.owner_member_id.as_deref().unwrap_or(member_id);
    if old_owner != member_id {
        return Ok(false);
    }
    let Some(new) = fetch_repo_acl(conn, new_repository_id)? else {
        return Ok(true);
    };
    if new.visibility.as_deref() == Some("private")
        && new.owner_member_id.as_deref() == Some(old_owner)
    {
        return Ok(true);
    }
    let active_workspaces: i64 = conn.query_row(
        "SELECT COUNT(*) FROM workspaces WHERE repository_id=?1 AND active=1",
        params![new_repository_id],
        |r| r.get(0),
    )?;
    if active_workspaces == 0 {
        if new.owner_member_id.as_deref() == Some(old_owner) {
            return Ok(true);
        }
        if new.owner_member_id.is_none() && new.canonical_remote.is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Re-point all workspaces/sessions of one local clone from the old logical
/// repository id to the new one and archive the old project row when it has no
/// remaining active workspaces. Historical event/activity rows keep their
/// original repository_id; the old repository row is retained as `historical`.
fn repoint_clone_identity(
    tx: &Connection,
    device_id: &str,
    local_repository_id: &str,
    old_repository_id: &str,
    new_repository_id: &str,
) -> Result<(), rusqlite::Error> {
    tx.execute(
        "UPDATE workspaces SET repository_id=?1 WHERE device_id=?2 AND local_repository_id=?3",
        params![new_repository_id, device_id, local_repository_id],
    )?;
    tx.execute(
        "UPDATE sessions SET repository_id=?1 WHERE workspace_id IN (
            SELECT workspace_id FROM workspaces WHERE device_id=?2 AND local_repository_id=?3
         )",
        params![new_repository_id, device_id, local_repository_id],
    )?;
    if !old_repository_id.is_empty() && old_repository_id != new_repository_id {
        tx.execute(
            "UPDATE repositories SET merged_into=?1 WHERE repository_id=?2",
            params![new_repository_id, old_repository_id],
        )?;
        refresh_repository_lifecycle(tx, old_repository_id)?;
    }
    refresh_repository_lifecycle(tx, new_repository_id)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Activity / stream helpers
// ---------------------------------------------------------------------------

pub struct ActivityDraft {
    pub kind: &'static str,
    pub summary: String,
    pub detail: Value,
}

#[allow(clippy::too_many_arguments)]
pub fn record_activity(
    conn: &Connection,
    draft: &ActivityDraft,
    event_id: Option<&str>,
    member_id: Option<&str>,
    repository_id: Option<&str>,
    workspace_id: Option<&str>,
    session_id: Option<&str>,
    event_type: &str,
    source: Option<&str>,
    occurred_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
) -> Result<ActivityItem, rusqlite::Error> {
    conn.execute(
        "INSERT INTO activity(kind, event_id, member_id, repository_id, workspace_id, session_id, event_type, source, summary, detail_json, occurred_at, occurred_us, created_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            draft.kind,
            event_id,
            member_id,
            repository_id,
            workspace_id,
            session_id,
            event_type,
            source,
            draft.summary,
            draft.detail.to_string(),
            fmt_ts(occurred_at),
            ts_us(occurred_at),
            fmt_ts(created_at),
        ],
    )?;
    let cursor = conn.last_insert_rowid();
    Ok(ActivityItem {
        cursor,
        kind: draft.kind.to_string(),
        event_type: event_type.to_string(),
        member_id: member_id.map(String::from),
        member_name: None,
        repository_id: repository_id.map(String::from),
        repository_name: None,
        workspace_id: workspace_id.map(String::from),
        session_id: session_id.map(String::from),
        source: source.map(parse_source),
        occurred_at,
        summary: draft.summary.clone(),
        detail: draft.detail.clone(),
    })
}

pub fn record_stream(
    conn: &Connection,
    member_id: Option<&str>,
    repository_id: Option<&str>,
    mut update: StreamUpdate,
    now: DateTime<Utc>,
) -> Result<StreamUpdate, rusqlite::Error> {
    conn.execute(
        "INSERT INTO stream_log(member_id, repository_id, event_type, payload_json, created_at) VALUES(?1,?2,?3,'{}',?4)",
        params![member_id, repository_id, update.event_type, fmt_ts(now)],
    )?;
    let cursor = conn.last_insert_rowid();
    update.cursor = cursor;
    conn.execute(
        "UPDATE stream_log SET payload_json=?1 WHERE cursor=?2",
        params![
            serde_json::to_string(&update).unwrap_or_else(|_| "{}".into()),
            cursor
        ],
    )?;
    Ok(update)
}

pub fn latest_stream_cursor(conn: &Connection) -> Result<i64, rusqlite::Error> {
    conn.query_row("SELECT COALESCE(MAX(cursor), 0) FROM stream_log", [], |r| {
        r.get(0)
    })
}

fn event_kind(event_type: EventType) -> &'static str {
    match event_type {
        EventType::DeviceHeartbeat | EventType::DeviceStateSnapshot | EventType::DeviceOffline => {
            "device"
        }
        EventType::RepositoryDiscovered
        | EventType::RepositoryMigrated
        | EventType::RepositoryRemoved => "repository",
        EventType::WorktreeDiscovered
        | EventType::WorktreeRemoved
        | EventType::WorktreeStateChanged => "worktree",
        EventType::GitBranchChanged
        | EventType::GitHeadChanged
        | EventType::GitWorkspaceChanged
        | EventType::GitCommitCreated => "git",
        EventType::SessionStarted
        | EventType::SessionUpdated
        | EventType::SessionCompleted
        | EventType::SessionBlocked => "session",
        EventType::TestStarted | EventType::TestCompleted => "test",
        EventType::SummaryGenerated => "summary",
    }
}

fn coding_detail(c: &CodingSessionMeta) -> Value {
    serde_json::to_value(c).unwrap_or_else(|_| json!({}))
}

fn describe_session_activity(
    event_type: EventType,
    p: &SessionPayload,
    occurred_at: DateTime<Utc>,
    prev_coding_state: Option<CodingActivityState>,
) -> Option<ActivityDraft> {
    let coding = p.coding.as_ref();
    let coding_state_changed = coding.and_then(|c| c.activity_state) != prev_coding_state;
    match event_type {
        EventType::SessionStarted => {
            let summary = match (
                coding.and_then(|c| c.activity_summary.clone()),
                &p.objective,
            ) {
                (Some(text), _) => format!("开始 AI 编码：{text}"),
                (None, Some(obj)) => format!("开始工作：{obj}"),
                (None, None) => match coding {
                    Some(c) => format!("使用 {} 开始会话", c.tool.display_name()),
                    None => "开始工作（未上报目标）".to_string(),
                },
            };
            let mut detail =
                json!({"objective": p.objective, "status": p.status, "source": p.source.as_str()});
            if let Some(c) = coding {
                detail["coding"] = coding_detail(c);
            }
            Some(ActivityDraft {
                kind: "session",
                summary,
                detail,
            })
        }
        EventType::SessionUpdated => {
            let mut detail = json!({"objective": p.objective, "current_step": p.current_step, "latest_summary": p.latest_summary});
            if let Some(c) = coding {
                detail["coding"] = coding_detail(c);
            }
            if p.status == Some(SessionStatus::Stale) && coding.is_none() {
                return Some(ActivityDraft {
                    kind: "session",
                    summary: "会话已过期（近期无活动）".to_string(),
                    detail: json!({"status": "stale"}),
                });
            }
            if let Some(step) = &p.current_step {
                return Some(ActivityDraft {
                    kind: "session",
                    summary: format!("步骤：{step}"),
                    detail,
                });
            }
            if let Some(summary) = &p.latest_summary {
                return Some(ActivityDraft {
                    kind: "session",
                    summary: format!("摘要：{summary}"),
                    detail,
                });
            }
            if let (Some(obj), None) = (&p.objective, coding) {
                return Some(ActivityDraft {
                    kind: "session",
                    summary: format!("目标：{obj}"),
                    detail,
                });
            }
            // Coding-only update: only produce a timeline entry when the
            // coding state actually transitioned (file-count refreshes while
            // active stay out of the human timeline).
            if let Some(c) = coding {
                if coding_state_changed || p.status == Some(SessionStatus::Stale) {
                    let summary = c.activity_summary.clone().unwrap_or_else(|| {
                        format!(
                            "{} 会话状态：{}",
                            c.tool.display_name(),
                            c.activity_state.map(|s| s.as_str()).unwrap_or("unknown")
                        )
                    });
                    return Some(ActivityDraft {
                        kind: "session",
                        summary,
                        detail,
                    });
                }
            }
            None
        }
        EventType::SessionBlocked => {
            let reasons = p.blockers.clone().unwrap_or_default();
            let summary = if reasons.is_empty() {
                "受阻".to_string()
            } else {
                format!("受阻：{}", reasons.join("；"))
            };
            let mut detail = json!({"blockers": reasons});
            if let Some(c) = coding {
                detail["coding"] = coding_detail(c);
            }
            Some(ActivityDraft {
                kind: "session",
                summary,
                detail,
            })
        }
        EventType::SessionCompleted => {
            let summary = match (
                coding.and_then(|c| c.activity_summary.clone()),
                &p.latest_summary,
            ) {
                (Some(text), _) => text,
                (None, Some(s)) => format!("已完成：{s}"),
                (None, None) => "已完成工作".to_string(),
            };
            let mut detail = json!({"latest_summary": p.latest_summary});
            if let Some(c) = coding {
                detail["coding"] = coding_detail(c);
            }
            Some(ActivityDraft {
                kind: "session",
                summary,
                detail,
            })
        }
        _ => {
            let _ = occurred_at;
            None
        }
    }
}

fn describe_activity(
    event: &ActivityEvent,
    prev_coding_state: Option<CodingActivityState>,
) -> Option<ActivityDraft> {
    match &event.body {
        EventBody::WorktreeDiscovered(p) => Some(ActivityDraft {
            kind: "worktree",
            summary: match &p.branch {
                Some(b) => format!("创建工作树，分支 {b}"),
                None => "创建工作树（分离 HEAD）".to_string(),
            },
            detail: json!({"branch": p.branch, "detached": p.detached, "is_main": p.is_main}),
        }),
        EventBody::WorktreeRemoved(_) => Some(ActivityDraft {
            kind: "worktree",
            summary: "移除工作树".to_string(),
            detail: json!({}),
        }),
        EventBody::GitBranchChanged(p) => {
            let summary = if p.detached {
                format!(
                    "分离 HEAD 位于 {}",
                    p.head_commit
                        .as_deref()
                        .map(short_hash)
                        .unwrap_or_else(|| "?".into())
                )
            } else if let Some(branch) = &p.branch {
                match &p.previous_branch {
                    Some(prev) if prev != branch => format!("切换分支：{prev} → {branch}"),
                    _ => format!("切换到分支 {branch}"),
                }
            } else {
                return None;
            };
            Some(ActivityDraft {
                kind: "branch",
                summary,
                detail: json!({"previous_branch": p.previous_branch, "branch": p.branch, "detached": p.detached}),
            })
        }
        EventBody::GitCommitCreated(p) => Some(ActivityDraft {
            kind: "commit",
            summary: format!(
                "提交 {}（{} 个文件，+{} -{}）",
                short_hash(&p.commit_hash),
                p.files_changed,
                p.insertions,
                p.deletions
            ),
            detail: json!({"commit_hash": p.commit_hash, "branch": p.branch, "files_changed": p.files_changed, "insertions": p.insertions, "deletions": p.deletions}),
        }),
        EventBody::SessionStarted(p) => describe_session_activity(
            EventType::SessionStarted,
            p,
            event.occurred_at,
            prev_coding_state,
        ),
        EventBody::SessionUpdated(p) => describe_session_activity(
            EventType::SessionUpdated,
            p,
            event.occurred_at,
            prev_coding_state,
        ),
        EventBody::SessionBlocked(p) => describe_session_activity(
            EventType::SessionBlocked,
            p,
            event.occurred_at,
            prev_coding_state,
        ),
        EventBody::SessionCompleted(p) => describe_session_activity(
            EventType::SessionCompleted,
            p,
            event.occurred_at,
            prev_coding_state,
        ),
        EventBody::SummaryGenerated(p) => {
            let compact: String = p.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let preview: String = if compact.chars().count() > 140 {
                format!("{}…", compact.chars().take(139).collect::<String>())
            } else {
                compact
            };
            Some(ActivityDraft {
                kind: "summary",
                summary: format!("分享 AI 摘要：{preview}"),
                detail: json!({
                    "summary_id": p.summary_id,
                    "scope": p.scope,
                    "provider": p.provider,
                    "model": p.model,
                }),
            })
        }
        EventBody::TestCompleted(p) => {
            let outcome_label = match p.outcome {
                TestOutcome::Passed => "通过",
                TestOutcome::Failed => "失败",
                TestOutcome::Unknown => "完成（结果未知）",
            };
            let mut parts: Vec<String> = Vec::new();
            if let Some(n) = p.passed {
                parts.push(format!("{n} 通过"));
            }
            if let Some(n) = p.failed {
                parts.push(format!("{n} 失败"));
            }
            if let Some(n) = p.skipped {
                parts.push(format!("{n} 跳过"));
            }
            let counts = if parts.is_empty() {
                String::new()
            } else {
                format!("：{}", parts.join("，"))
            };
            Some(ActivityDraft {
                kind: "test",
                summary: format!("测试{outcome_label}{counts}"),
                detail: json!({"outcome": p.outcome, "framework": p.framework, "passed": p.passed, "failed": p.failed, "skipped": p.skipped, "duration_ms": p.duration_ms}),
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Event ingestion
// ---------------------------------------------------------------------------

pub struct IngestOutcome {
    pub status: IngestStatus,
    pub reason: Option<String>,
}

pub fn ingest_event(
    conn: &mut Connection,
    member_id: &str,
    device_id: &str,
    event: &ActivityEvent,
) -> Result<(IngestOutcome, Option<StreamUpdate>), ApiError> {
    let now = Utc::now();
    let tx = conn.transaction()?;

    // Idempotency by event_id.
    let existing: Option<(String, String)> = tx
        .query_row(
            "SELECT device_id, event_type FROM events WHERE event_id=?1",
            params![event.event_id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((existing_device, _)) = existing {
        if existing_device == device_id {
            return Ok((
                IngestOutcome {
                    status: IngestStatus::Duplicate,
                    reason: None,
                },
                None,
            ));
        }
        return Ok((
            IngestOutcome {
                status: IngestStatus::Rejected,
                reason: Some("event_id belongs to another device".into()),
            },
            None,
        ));
    }
    // Device sequence uniqueness: a different event must not reuse a sequence.
    let seq_taken: Option<String> = tx
        .query_row(
            "SELECT event_id FROM events WHERE device_id=?1 AND device_sequence=?2",
            params![device_id, event.sequence as i64],
            |r| r.get(0),
        )
        .optional()?;
    if seq_taken.is_some() {
        return Ok((
            IngestOutcome {
                status: IngestStatus::Rejected,
                reason: Some("sequence_conflict".into()),
            },
            None,
        ));
    }
    if event.device_id.to_string() != device_id {
        return Ok((
            IngestOutcome {
                status: IngestStatus::Rejected,
                reason: Some("device_mismatch".into()),
            },
            None,
        ));
    }
    // A private repository only accepts events from its owner.
    if let Some(repo_id) = &event.repository_id {
        if repository_private_to_other(&tx, repo_id, member_id)? {
            return Ok((
                IngestOutcome {
                    status: IngestStatus::Rejected,
                    reason: Some("repository_private".into()),
                },
                None,
            ));
        }
    }
    if let EventBody::RepositoryMigrated(p) = &event.body {
        if repository_private_to_other(&tx, &p.previous_repository_id, member_id)? {
            return Ok((
                IngestOutcome {
                    status: IngestStatus::Rejected,
                    reason: Some("repository_private".into()),
                },
                None,
            ));
        }
    }
    let event_type = event.event_type();
    let payload_json = serde_json::to_string(&event.body).unwrap_or_else(|_| "{}".into());
    tx.execute(
        "INSERT INTO events(event_id, member_id, device_id, event_type, device_sequence, occurred_at, occurred_us, received_at, repository_id, local_repository_id, workspace_id, session_id, source, payload_json)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![
            event.event_id.to_string(),
            member_id,
            device_id,
            event_type.as_str(),
            event.sequence as i64,
            fmt_ts(event.occurred_at),
            ts_us(event.occurred_at),
            fmt_ts(now),
            event.repository_id,
            event.local_repository_id,
            event.workspace_id,
            event.session_id,
            event.source.as_str(),
            payload_json,
        ],
    )?;
    let is_presence_event = matches!(
        event.body,
        EventBody::DeviceHeartbeat(_)
            | EventBody::DeviceOffline(_)
            | EventBody::DeviceStateSnapshot(_)
    );
    if is_presence_event {
        // Presence handlers update last_seen_at only when the event is
        // accepted for the current generation/ordering.
        tx.execute(
            "UPDATE devices SET last_sequence=MAX(last_sequence, ?1) WHERE device_id=?2",
            params![event.sequence as i64, device_id],
        )?;
    } else {
        tx.execute(
            "UPDATE devices SET last_seen_at=?1, last_sequence=MAX(last_sequence, ?2) WHERE device_id=?3",
            params![fmt_ts(now), event.sequence as i64, device_id],
        )?;
    }

    let draft = apply_event_tx(&tx, member_id, device_id, event, now)?;

    // Trusted repository attribution for activity/timeline items and stream
    // updates on session events: resolve through the projected workspace
    // bound to the event, then through the device's clone mapping; only fall
    // back to the client-supplied repository id when the server has no
    // projected identity yet. Otherwise AI coding metadata (branch names,
    // summaries) could be attached to a wider-visible project by claiming a
    // repository id in the event envelope.
    let is_session_event = matches!(
        event.body,
        EventBody::SessionStarted(_)
            | EventBody::SessionUpdated(_)
            | EventBody::SessionBlocked(_)
            | EventBody::SessionCompleted(_)
    );
    let activity_repo_id = if is_session_event {
        event
            .workspace_id
            .as_deref()
            .and_then(|ws| get_workspace(&tx, ws).ok().flatten())
            .map(|w| w.repository_id)
            .or_else(|| {
                event.local_repository_id.as_deref().and_then(|local| {
                    tx.query_row(
                        "SELECT repository_id FROM repo_local WHERE device_id=?1 AND local_repository_id=?2",
                        params![device_id, local],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                })
            })
            .or_else(|| event.repository_id.clone())
    } else {
        event.repository_id.clone()
    };

    let mut activity: Option<ActivityItem> = None;
    if let Some(d) = &draft {
        activity = Some(record_activity(
            &tx,
            d,
            Some(&event.event_id.to_string()),
            Some(member_id),
            activity_repo_id.as_deref(),
            event.workspace_id.as_deref(),
            event.session_id.as_deref(),
            event_type.as_str(),
            Some(event.source.as_str()),
            event.occurred_at,
            now,
        )?);
    }
    let update = record_stream(
        &tx,
        Some(member_id),
        activity_repo_id.as_deref(),
        StreamUpdate {
            cursor: 0,
            kind: event_kind(event_type).to_string(),
            event_type: event_type.as_str().to_string(),
            repository_id: activity_repo_id.clone(),
            workspace_id: event.workspace_id.clone(),
            session_id: event.session_id.clone(),
            member_id: Some(member_id.to_string()),
            activity,
        },
        now,
    )?;
    tx.commit()?;
    Ok((
        IngestOutcome {
            status: IngestStatus::Accepted,
            reason: None,
        },
        Some(update),
    ))
}

/// Parse and ingest a raw JSON event value (used by the batch endpoint so a
/// single malformed event does not fail the whole batch).
pub fn ingest_raw_value(
    conn: &mut Connection,
    member_id: &str,
    device_id: &str,
    raw: Value,
) -> (Uuid, IngestOutcome, Option<StreamUpdate>) {
    let fallback_id = raw
        .get("event_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .unwrap_or_else(Uuid::nil);
    let event = match parse_event(raw) {
        Ok(e) => e,
        Err(e) => {
            return (
                fallback_id,
                IngestOutcome {
                    status: IngestStatus::Rejected,
                    reason: Some(e),
                },
                None,
            )
        }
    };
    let id = event.event_id;
    match ingest_event(conn, member_id, device_id, &event) {
        Ok((outcome, update)) => (id, outcome, update),
        Err(e) => (
            id,
            IngestOutcome {
                status: IngestStatus::Rejected,
                reason: Some(format!("ingest error: {}", e.message())),
            },
            None,
        ),
    }
}

fn apply_event_tx(
    tx: &Transaction<'_>,
    member_id: &str,
    device_id: &str,
    event: &ActivityEvent,
    now: DateTime<Utc>,
) -> Result<Option<ActivityDraft>, rusqlite::Error> {
    let ord = Order::of(event);
    let now_s = fmt_ts(now);
    let prev_coding_state = match (&event.body, &event.session_id) {
        (
            EventBody::SessionStarted(_)
            | EventBody::SessionUpdated(_)
            | EventBody::SessionBlocked(_)
            | EventBody::SessionCompleted(_),
            Some(sid),
        ) => get_session(tx, sid)?
            .and_then(|r| r.coding)
            .and_then(|c| c.activity_state),
        _ => None,
    };
    let draft = describe_activity(event, prev_coding_state);
    let result = match &event.body {
        EventBody::DeviceHeartbeat(p) => {
            if presence_accepts(tx, device_id, p.generation, ord)? {
                let generation = p.generation.unwrap_or(0) as i64;
                tx.execute(
                    "UPDATE devices SET paused=?1, pending_events=?2, online_since=?3, last_seen_at=?4,
                        presence_state='online',
                        presence_generation=CASE WHEN ?5 > 0 THEN ?5 ELSE presence_generation END,
                        presence_heartbeat_at=?4,
                        heartbeat_interval_seconds=COALESCE(?6, heartbeat_interval_seconds),
                        presence_event_us=?7, presence_sequence=?8
                     WHERE device_id=?9",
                    params![
                        p.paused as i64,
                        p.pending_events as i64,
                        fmt_ts(p.online_since),
                        now_s,
                        generation,
                        p.heartbeat_interval_seconds.map(|v| v as i64),
                        ord.us,
                        ord.seq,
                        device_id
                    ],
                )?;
            }
            Ok(None)
        }
        EventBody::DeviceOffline(p) => {
            if presence_accepts(tx, device_id, Some(p.generation), ord)? {
                tx.execute(
                    "UPDATE devices SET presence_state='stopped', presence_generation=?1,
                        presence_event_us=?2, presence_sequence=?3, last_seen_at=?4
                     WHERE device_id=?5",
                    params![p.generation as i64, ord.us, ord.seq, now_s, device_id],
                )?;
            }
            Ok(None)
        }
        EventBody::DeviceStateSnapshot(p) => {
            apply_snapshot_tx(tx, member_id, device_id, p, ord, now)?;
            Ok(None)
        }
        EventBody::RepositoryDiscovered(p) => {
            let repo_id = event.repository_id.clone().unwrap_or_else(|| {
                p.canonical_remote
                    .clone()
                    .unwrap_or_else(|| format!("local_{}", p.local_repository_id))
            });
            let mapping: Option<(String, i64, i64)> = tx
                .query_row(
                    "SELECT repository_id, updated_us, updated_sequence FROM repo_local
                     WHERE device_id=?1 AND local_repository_id=?2",
                    params![device_id, p.local_repository_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let stale_mapping = mapping
                .as_ref()
                .is_some_and(|(_, us, seq)| !ord.newer_than(*us, *seq));
            if stale_mapping {
                // A newer discovery/migration already established this
                // clone's identity; this is a delayed older discovery event.
                return Ok(None);
            }
            let existing: Option<(i64, Option<String>)> = tx
                .query_row(
                    "SELECT 1, canonical_remote FROM repositories WHERE repository_id=?1",
                    params![repo_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let permissive_owner = (existing.is_none()).then_some(member_id);
            if existing.is_none() {
                tx.execute(
                    "INSERT INTO repositories(repository_id, name, canonical_remote, host, owner, has_remote, first_seen_at, updated_at, owner_member_id, lifecycle)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'active')",
                    params![
                        repo_id,
                        p.name,
                        p.canonical_remote,
                        p.host,
                        p.owner,
                        p.has_remote as i64,
                        fmt_ts(event.occurred_at),
                        now_s,
                        permissive_owner,
                    ],
                )?;
            } else {
                tx.execute(
                    "UPDATE repositories SET name=?1, canonical_remote=COALESCE(?2, canonical_remote), host=COALESCE(?3, host),
                        owner=COALESCE(?4, owner), has_remote=?5, updated_at=?6, lifecycle='active', merged_into=NULL WHERE repository_id=?7",
                    params![p.name, p.canonical_remote, p.host, p.owner, p.has_remote as i64, now_s, repo_id],
                )?;
            }
            let previous = mapping.as_ref().map(|(id, _, _)| id.clone());
            tx.execute(
                "INSERT INTO repo_local(device_id, local_repository_id, repository_id, member_id, updated_at, updated_us, updated_sequence)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(device_id, local_repository_id) DO UPDATE SET
                    repository_id=excluded.repository_id, member_id=excluded.member_id,
                    updated_at=excluded.updated_at, updated_us=excluded.updated_us,
                    updated_sequence=excluded.updated_sequence",
                params![
                    device_id,
                    p.local_repository_id,
                    repo_id,
                    member_id,
                    now_s,
                    ord.us,
                    ord.seq
                ],
            )?;
            let _ = previous;
            Ok(draft)
        }
        EventBody::RepositoryMigrated(p) => {
            let new_id = event.repository_id.clone().unwrap_or_else(|| {
                p.canonical_remote
                    .clone()
                    .unwrap_or_else(|| format!("local_{}", p.local_repository_id))
            });
            let mapping: Option<(String, i64, i64)> = tx
                .query_row(
                    "SELECT repository_id, updated_us, updated_sequence FROM repo_local
                     WHERE device_id=?1 AND local_repository_id=?2",
                    params![device_id, p.local_repository_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if mapping
                .as_ref()
                .is_some_and(|(_, us, seq)| !ord.newer_than(*us, *seq))
            {
                // Delayed older migration cannot override newer identity.
                return Ok(None);
            }
            let previous_actual = mapping
                .as_ref()
                .map(|(id, _, _)| id.clone())
                .filter(|id| id != &new_id)
                .unwrap_or_else(|| p.previous_repository_id.clone());
            if !migration_acl_allowed(tx, &previous_actual, &new_id, member_id)? {
                // Refuse to widen a private repository into an existing project
                // with broader visibility / another owner. Leave the clone on
                // its old identity mapping so subsequent events stay protected.
                return Ok(None);
            }
            let old_acl = fetch_repo_acl(tx, &previous_actual)?;
            let old_is_private = old_acl
                .as_ref()
                .is_some_and(|m| m.visibility.as_deref() == Some("private"));
            let existing_new: Option<(Option<String>, Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT canonical_remote, owner_member_id, visibility FROM repositories WHERE repository_id=?1",
                    params![new_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if existing_new.is_none() {
                let owner_member = old_acl
                    .as_ref()
                    .and_then(|m| m.owner_member_id.clone())
                    .unwrap_or_else(|| member_id.to_string());
                let visibility = old_acl
                    .as_ref()
                    .and_then(|m| m.visibility.clone())
                    .unwrap_or_else(|| "team".to_string());
                let shared_at = old_acl.as_ref().and_then(|m| m.shared_at.clone());
                tx.execute(
                    "INSERT INTO repositories(repository_id, name, canonical_remote, host, owner, has_remote, first_seen_at, updated_at,
                        owner_member_id, visibility, shared_at, lifecycle, merged_into)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'active',NULL)",
                    params![
                        new_id,
                        p.name,
                        p.canonical_remote,
                        p.host,
                        p.owner,
                        p.has_remote as i64,
                        fmt_ts(event.occurred_at),
                        now_s,
                        owner_member,
                        visibility,
                        shared_at,
                    ],
                )?;
            } else {
                let (was_placeholder, had_owner) = existing_new
                    .as_ref()
                    .map(|(canon, owner, _)| (canon.is_none(), owner.is_none()))
                    .unwrap_or((true, true));
                tx.execute(
                    "UPDATE repositories SET name=?1, canonical_remote=COALESCE(?2, canonical_remote),
                        host=COALESCE(?3, host), owner=COALESCE(?4, owner), has_remote=?5,
                        updated_at=?6, lifecycle='active', merged_into=NULL WHERE repository_id=?7",
                    params![
                        p.name,
                        p.canonical_remote,
                        p.host,
                        p.owner,
                        p.has_remote as i64,
                        now_s,
                        new_id
                    ],
                )?;
                if let Some(old_acl) = &old_acl {
                    if was_placeholder || old_is_private {
                        tx.execute(
                            "UPDATE repositories SET owner_member_id=?1, visibility=?2, shared_at=?3 WHERE repository_id=?4",
                            params![
                                old_acl
                                    .owner_member_id
                                    .as_deref()
                                    .unwrap_or(member_id),
                                old_acl.visibility.as_deref().unwrap_or("team"),
                                old_acl.shared_at,
                                new_id
                            ],
                        )?;
                    } else if had_owner {
                        tx.execute(
                            "UPDATE repositories SET owner_member_id=?1 WHERE repository_id=?2 AND owner_member_id IS NULL",
                            params![
                                old_acl
                                    .owner_member_id
                                    .as_deref()
                                    .unwrap_or(member_id),
                                new_id
                            ],
                        )?;
                    }
                } else if had_owner {
                    tx.execute(
                        "UPDATE repositories SET owner_member_id=?1 WHERE repository_id=?2 AND owner_member_id IS NULL",
                        params![member_id, new_id],
                    )?;
                }
            }
            tx.execute(
                "INSERT INTO repo_local(device_id, local_repository_id, repository_id, member_id, updated_at, updated_us, updated_sequence)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(device_id, local_repository_id) DO UPDATE SET
                    repository_id=excluded.repository_id, member_id=excluded.member_id,
                    updated_at=excluded.updated_at, updated_us=excluded.updated_us,
                    updated_sequence=excluded.updated_sequence",
                params![
                    device_id,
                    p.local_repository_id,
                    new_id,
                    member_id,
                    now_s,
                    ord.us,
                    ord.seq
                ],
            )?;
            repoint_clone_identity(
                tx,
                device_id,
                &p.local_repository_id,
                &previous_actual,
                &new_id,
            )?;
            Ok(None)
        }
        EventBody::RepositoryRemoved(p) => {
            let mapping: Option<(String, i64, i64)> = tx
                .query_row(
                    "SELECT repository_id, updated_us, updated_sequence FROM repo_local
                     WHERE device_id=?1 AND local_repository_id=?2",
                    params![device_id, p.local_repository_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if mapping
                .as_ref()
                .is_some_and(|(_, us, seq)| !ord.newer_than(*us, *seq))
            {
                // A delayed removal older than the clone's latest identity
                // transition must not deactivate the migrated workspaces.
                return Ok(None);
            }
            let repo_id = mapping.as_ref().map(|(id, _, _)| id.clone());
            // Keep the repo_local row as an ordering tombstone so late older
            // migration/discovery events cannot revive/revert this clone.
            tx.execute(
                "UPDATE repo_local SET updated_at=?1, updated_us=?2, updated_sequence=?3
                 WHERE device_id=?4 AND local_repository_id=?5",
                params![now_s, ord.us, ord.seq, device_id, p.local_repository_id],
            )?;
            for mut w in list_workspaces(tx)? {
                if w.device_id == device_id
                    && w.local_repository_id.as_deref() == Some(p.local_repository_id.as_str())
                    && ord.newer_than(w.last_occurred_us, w.last_sequence)
                {
                    w.active = false;
                    w.updated_at = now;
                    w.last_occurred_us = ord.us;
                    w.last_sequence = ord.seq;
                    save_workspace(tx, &w)?;
                }
            }
            if let Some(repo_id) = repo_id {
                refresh_repository_lifecycle(tx, &repo_id)?;
            }
            Ok(draft)
        }
        EventBody::WorktreeDiscovered(p) => {
            let Some(ws_id) = event.workspace_id.clone() else {
                return Ok(None);
            };
            let fallback_repo = event
                .repository_id
                .clone()
                .unwrap_or_else(|| "local_unknown".into());
            let repo_id = effective_repository_id(tx, event, &fallback_repo)?;
            ensure_repository(tx, &repo_id, None, now)?;
            let existed = get_workspace(tx, &ws_id)?;
            let was_active = existed.as_ref().map(|w| w.active).unwrap_or(false);
            let mut row = load_or_placeholder_workspace(
                tx, &ws_id, &repo_id, event, member_id, device_id, now,
            )?;
            if ord.newer_than(row.last_occurred_us, row.last_sequence) {
                row.repository_id = repo_id;
                if let Some(lr) = &event.local_repository_id {
                    row.local_repository_id = Some(lr.clone());
                }
                row.branch = p.branch.clone();
                row.head_commit = p.head_commit.clone();
                row.detached = p.detached;
                row.is_main = p.is_main;
                row.outside_authorized_roots = p.outside_authorized_roots;
                row.active = true;
                row.updated_at = now;
                row.last_occurred_us = ord.us;
                row.last_sequence = ord.seq;
                save_workspace(tx, &row)?;
                refresh_repository_lifecycle(tx, &row.repository_id)?;
            }
            if was_active {
                Ok(None)
            } else {
                Ok(draft)
            }
        }
        EventBody::WorktreeRemoved(p) => {
            let _ = p;
            let Some(ws_id) = event.workspace_id.clone() else {
                return Ok(None);
            };
            let Some(mut row) = get_workspace(tx, &ws_id)? else {
                return Ok(None);
            };
            if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
                return Ok(None);
            }
            if !row.active {
                return Ok(None);
            }
            row.active = false;
            row.updated_at = now;
            row.last_occurred_us = ord.us;
            row.last_sequence = ord.seq;
            save_workspace(tx, &row)?;
            refresh_repository_lifecycle(tx, &row.repository_id)?;
            Ok(draft)
        }
        EventBody::WorktreeStateChanged(p) => {
            let Some(ws_id) = event.workspace_id.clone() else {
                return Ok(None);
            };
            let fallback_repo = event
                .repository_id
                .clone()
                .unwrap_or_else(|| "local_unknown".into());
            let repo_id = effective_repository_id(tx, event, &fallback_repo)?;
            ensure_repository(tx, &repo_id, None, now)?;
            let mut row = load_or_placeholder_workspace(
                tx, &ws_id, &repo_id, event, member_id, device_id, now,
            )?;
            if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
                return Ok(None);
            }
            if let Some(lr) = &event.local_repository_id {
                row.local_repository_id = Some(lr.clone());
            }
            row.repository_id = repo_id;
            row.branch = p.branch.clone();
            row.head_commit = p.head_commit.clone();
            row.detached = p.detached;
            row.ahead = p.ahead;
            row.behind = p.behind;
            row.modified_files = p.modified_files;
            row.staged_files = p.staged_files;
            row.untracked_files = p.untracked_files;
            row.added_lines = p.added_lines;
            row.deleted_lines = p.deleted_lines;
            row.has_uncommitted_changes = p.has_uncommitted_changes;
            row.changed_files = p.changed_files.clone();
            row.last_activity_at = p.last_activity_at.or(Some(event.occurred_at));
            row.active = true;
            row.updated_at = now;
            row.last_occurred_us = ord.us;
            row.last_sequence = ord.seq;
            save_workspace(tx, &row)?;
            refresh_repository_lifecycle(tx, &row.repository_id)?;
            Ok(None)
        }
        EventBody::GitWorkspaceChanged(p) => {
            let Some(ws_id) = event.workspace_id.clone() else {
                return Ok(None);
            };
            let fallback_repo = event
                .repository_id
                .clone()
                .unwrap_or_else(|| "local_unknown".into());
            let repo_id = effective_repository_id(tx, event, &fallback_repo)?;
            ensure_repository(tx, &repo_id, None, now)?;
            let mut row = load_or_placeholder_workspace(
                tx, &ws_id, &repo_id, event, member_id, device_id, now,
            )?;
            if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
                return Ok(None);
            }
            if let Some(lr) = &event.local_repository_id {
                row.local_repository_id = Some(lr.clone());
            }
            row.repository_id = repo_id;
            row.branch = p.branch.clone();
            row.detached = p.detached;
            row.modified_files = p.modified_files;
            row.staged_files = p.staged_files;
            row.untracked_files = p.untracked_files;
            row.added_lines = p.added_lines;
            row.deleted_lines = p.deleted_lines;
            row.has_uncommitted_changes = p.has_uncommitted_changes;
            row.changed_files = p.changed_files.clone();
            row.last_activity_at = p.last_activity_at.or(Some(event.occurred_at));
            row.active = true;
            row.updated_at = now;
            row.last_occurred_us = ord.us;
            row.last_sequence = ord.seq;
            save_workspace(tx, &row)?;
            refresh_repository_lifecycle(tx, &row.repository_id)?;
            Ok(None)
        }
        EventBody::GitBranchChanged(p) => {
            let Some(ws_id) = event.workspace_id.clone() else {
                return Ok(None);
            };
            let fallback_repo = event
                .repository_id
                .clone()
                .unwrap_or_else(|| "local_unknown".into());
            let repo_id = effective_repository_id(tx, event, &fallback_repo)?;
            ensure_repository(tx, &repo_id, None, now)?;
            let mut row = load_or_placeholder_workspace(
                tx, &ws_id, &repo_id, event, member_id, device_id, now,
            )?;
            if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
                return Ok(None);
            }
            row.repository_id = repo_id;
            row.branch = p.branch.clone();
            row.detached = p.detached;
            if p.head_commit.is_some() {
                row.head_commit = p.head_commit.clone();
            }
            row.active = true;
            row.updated_at = now;
            row.last_occurred_us = ord.us;
            row.last_sequence = ord.seq;
            save_workspace(tx, &row)?;
            refresh_repository_lifecycle(tx, &row.repository_id)?;
            Ok(draft)
        }
        EventBody::GitHeadChanged(p) => {
            let Some(ws_id) = event.workspace_id.clone() else {
                return Ok(None);
            };
            let fallback_repo = event
                .repository_id
                .clone()
                .unwrap_or_else(|| "local_unknown".into());
            let repo_id = effective_repository_id(tx, event, &fallback_repo)?;
            ensure_repository(tx, &repo_id, None, now)?;
            let mut row = load_or_placeholder_workspace(
                tx, &ws_id, &repo_id, event, member_id, device_id, now,
            )?;
            if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
                return Ok(None);
            }
            row.repository_id = repo_id;
            row.head_commit = p.head_commit.clone();
            row.branch = p.branch.clone();
            row.detached = p.detached;
            row.active = true;
            row.updated_at = now;
            row.last_occurred_us = ord.us;
            row.last_sequence = ord.seq;
            save_workspace(tx, &row)?;
            refresh_repository_lifecycle(tx, &row.repository_id)?;
            Ok(None)
        }
        EventBody::GitCommitCreated(p) => {
            let Some(ws_id) = event.workspace_id.clone() else {
                return Ok(None);
            };
            let fallback_repo = event
                .repository_id
                .clone()
                .unwrap_or_else(|| "local_unknown".into());
            let repo_id = effective_repository_id(tx, event, &fallback_repo)?;
            ensure_repository(tx, &repo_id, None, now)?;
            let mut row = load_or_placeholder_workspace(
                tx, &ws_id, &repo_id, event, member_id, device_id, now,
            )?;
            if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
                return Ok(None);
            }
            row.repository_id = repo_id;
            row.head_commit = Some(p.commit_hash.clone());
            if p.branch.is_some() {
                row.branch = p.branch.clone();
                row.detached = false;
            }
            row.active = true;
            row.updated_at = now;
            row.last_occurred_us = ord.us;
            row.last_sequence = ord.seq;
            save_workspace(tx, &row)?;
            refresh_repository_lifecycle(tx, &row.repository_id)?;
            Ok(draft)
        }
        EventBody::SessionStarted(p)
        | EventBody::SessionUpdated(p)
        | EventBody::SessionBlocked(p)
        | EventBody::SessionCompleted(p) => {
            let Some(sid) = event.session_id.clone() else {
                return Ok(None);
            };
            // Resolve the repository through the projected workspace when the
            // event is bound to one: the workspace's repository is the
            // server-trusted clone identity (discovery/migration already
            // passed the private-visibility checks). Only fall back to the
            // clone mapping / client-supplied repository id when no projected
            // workspace exists yet. This mirrors the snapshot path and keeps
            // AI coding metadata (branch, summary) from being attached to a
            // wider-visible project.
            let effective_repo = match event
                .workspace_id
                .as_deref()
                .and_then(|ws| get_workspace(tx, ws).ok().flatten())
            {
                Some(w) => Some(w.repository_id),
                None => match event.repository_id.as_deref() {
                    Some(r) => Some(effective_repository_id(tx, event, r)?),
                    None => None,
                },
            };
            let existing = get_session(tx, &sid)?;
            let mut row = match existing {
                Some(r) => r,
                None => SessionDbRow {
                    session_id: sid.clone(),
                    workspace_id: event.workspace_id.clone(),
                    repository_id: effective_repo.clone(),
                    member_id: member_id.to_string(),
                    device_id: device_id.to_string(),
                    source: p.source,
                    objective: None,
                    current_step: None,
                    status: SessionStatus::Active,
                    latest_summary: None,
                    blockers: Vec::new(),
                    related_issue: None,
                    related_pr: None,
                    test_status: None,
                    coding: p.coding.clone(),
                    started_at: event.occurred_at,
                    updated_at: event.occurred_at,
                    ended_at: None,
                    last_occurred_us: 0,
                    last_sequence: 0,
                },
            };
            if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
                return Ok(None);
            }
            row.workspace_id = row.workspace_id.or_else(|| event.workspace_id.clone());
            row.repository_id = effective_repo.clone().or(row.repository_id);
            row.source = p.source;
            if p.coding.is_some() {
                row.coding = p.coding.clone();
            }
            if p.objective.is_some() {
                row.objective = p.objective.clone();
            }
            if p.current_step.is_some() {
                row.current_step = p.current_step.clone();
            }
            if p.latest_summary.is_some() {
                row.latest_summary = p.latest_summary.clone();
            }
            if let Some(b) = &p.blockers {
                row.blockers = b.clone();
            }
            if p.related_issue.is_some() {
                row.related_issue = p.related_issue.clone();
            }
            if p.related_pr.is_some() {
                row.related_pr = p.related_pr.clone();
            }
            match &event.body {
                EventBody::SessionStarted(_) => {
                    row.status = p.status.unwrap_or(SessionStatus::Active);
                    row.started_at = event.occurred_at;
                    row.updated_at = p.updated_at.unwrap_or(event.occurred_at);
                    if let Some(e) = p.ended_at {
                        row.ended_at = Some(e);
                    }
                }
                EventBody::SessionUpdated(_) => {
                    row.status = p.status.unwrap_or(SessionStatus::Active);
                    row.updated_at = p.updated_at.unwrap_or(event.occurred_at);
                    if let Some(e) = p.ended_at {
                        row.ended_at = Some(e);
                    }
                }
                EventBody::SessionBlocked(_) => {
                    row.status = SessionStatus::Blocked;
                    row.updated_at = p.updated_at.unwrap_or(event.occurred_at);
                }
                EventBody::SessionCompleted(_) => {
                    row.status = SessionStatus::Completed;
                    row.ended_at = Some(p.ended_at.unwrap_or(event.occurred_at));
                    row.updated_at = p.updated_at.unwrap_or(event.occurred_at);
                }
                _ => {}
            }
            row.last_occurred_us = ord.us;
            row.last_sequence = ord.seq;
            save_session(tx, &row)?;
            Ok(draft)
        }
        EventBody::TestStarted(_) => Ok(None),
        EventBody::TestCompleted(p) => {
            let status = TestStatus {
                outcome: p.outcome,
                framework: p.framework.clone(),
                passed: p.passed,
                failed: p.failed,
                skipped: p.skipped,
                duration_ms: p.duration_ms,
                summary: p.summary.clone(),
                reported_at: event.occurred_at,
            };
            if let Some(sid) = &event.session_id {
                if let Some(mut s) = get_session(tx, sid)? {
                    if ord.newer_than(s.last_occurred_us, s.last_sequence) {
                        s.test_status = Some(status.clone());
                        s.last_occurred_us = ord.us;
                        s.last_sequence = ord.seq;
                        save_session(tx, &s)?;
                    }
                }
            }
            if let Some(wid) = &event.workspace_id {
                if let Some(mut w) = get_workspace(tx, wid)? {
                    if ord.newer_than(w.last_occurred_us, w.last_sequence) {
                        w.test_status = Some(status);
                        w.last_occurred_us = ord.us;
                        w.last_sequence = ord.seq;
                        save_workspace(tx, &w)?;
                    }
                }
            }
            Ok(draft)
        }
        EventBody::SummaryGenerated(p) => {
            let source_ids =
                serde_json::to_string(&p.source_event_ids).unwrap_or_else(|_| "[]".to_string());
            tx.execute(
                "INSERT INTO summaries(summary_id, event_id, member_id, device_id, repository_id, workspace_id, session_id, scope, provider, model, text, period_start, period_end, source_event_ids_json, occurred_at, occurred_us, received_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
                 ON CONFLICT(summary_id) DO UPDATE SET
                    text=excluded.text, provider=excluded.provider, model=excluded.model,
                    period_start=excluded.period_start, period_end=excluded.period_end,
                    source_event_ids_json=excluded.source_event_ids_json,
                    occurred_at=excluded.occurred_at, occurred_us=excluded.occurred_us,
                    received_at=excluded.received_at",
                params![
                    p.summary_id.to_string(),
                    event.event_id.to_string(),
                    member_id,
                    device_id,
                    event.repository_id,
                    event.workspace_id,
                    event.session_id,
                    p.scope.as_str(),
                    p.provider,
                    p.model,
                    p.text,
                    fmt_ts(p.period_start),
                    fmt_ts(p.period_end),
                    source_ids,
                    fmt_ts(event.occurred_at),
                    ord.us,
                    now_s,
                ],
            )?;
            Ok(draft)
        }
    };
    if result.is_ok() {
        if let Some(repo_id) = event.repository_id.as_deref() {
            claim_repository_owner(tx, repo_id, member_id)?;
        }
    }
    result
}

fn load_or_placeholder_workspace(
    tx: &Connection,
    ws_id: &str,
    repo_id: &str,
    event: &ActivityEvent,
    member_id: &str,
    device_id: &str,
    now: DateTime<Utc>,
) -> Result<WorkspaceDbRow, rusqlite::Error> {
    if let Some(row) = get_workspace(tx, ws_id)? {
        return Ok(row);
    }
    Ok(WorkspaceDbRow {
        workspace_id: ws_id.to_string(),
        repository_id: repo_id.to_string(),
        local_repository_id: event.local_repository_id.clone(),
        member_id: member_id.to_string(),
        device_id: device_id.to_string(),
        is_main: false,
        branch: None,
        head_commit: None,
        detached: false,
        ahead: None,
        behind: None,
        modified_files: 0,
        staged_files: 0,
        untracked_files: 0,
        added_lines: 0,
        deleted_lines: 0,
        has_uncommitted_changes: false,
        changed_files: Vec::new(),
        test_status: None,
        last_activity_at: None,
        updated_at: now,
        last_occurred_us: 0,
        last_sequence: 0,
        active: true,
        outside_authorized_roots: false,
    })
}

// ---------------------------------------------------------------------------
// Snapshot projection
// ---------------------------------------------------------------------------

fn apply_snapshot_tx(
    tx: &Connection,
    member_id: &str,
    device_id: &str,
    snap: &DeviceStateSnapshotPayload,
    ord: Order,
    now: DateTime<Utc>,
) -> Result<(), rusqlite::Error> {
    let now_s = fmt_ts(now);
    // Stale snapshots from an older daemon generation / older ordering must
    // never revive a stopped device or revert newer projected state.
    if !presence_accepts(tx, device_id, snap.generation, ord)? {
        return Ok(());
    }
    let generation = snap.generation.unwrap_or(0) as i64;
    tx.execute(
        "UPDATE devices SET name=?1, os=?2, arch=?3, agent_version=?4, paused=?5, last_seen_at=?6,
            online_since=COALESCE(?7, online_since), presence_state='online',
            presence_generation=CASE WHEN ?8 > 0 THEN ?8 ELSE presence_generation END,
            presence_heartbeat_at=?6, presence_event_us=?9, presence_sequence=?10
         WHERE device_id=?11",
        params![
            snap.device.name,
            snap.device.os,
            snap.device.arch,
            snap.device.agent_version,
            snap.paused as i64,
            now_s,
            fmt_ts(snap.generated_at),
            generation,
            ord.us,
            ord.seq,
            device_id,
        ],
    )?;
    let mut local_to_repo: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for repo in &snap.repositories {
        // Private repositories owned by another member are not projected.
        if repository_private_to_other(tx, &repo.repository_id, member_id)? {
            continue;
        }
        let mapping: Option<(String, i64, i64)> = tx
            .query_row(
                "SELECT repository_id, updated_us, updated_sequence FROM repo_local
                 WHERE device_id=?1 AND local_repository_id=?2",
                params![device_id, repo.local_repository_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let mapping_fresh = mapping
            .as_ref()
            .map(|(_, us, seq)| ord.newer_than(*us, *seq))
            .unwrap_or(true);
        if !mapping_fresh {
            continue;
        }
        let previous_id = mapping.as_ref().map(|(id, _, _)| id.clone());
        let mut old_acl_for_copy: Option<RepoAclInfo> = None;
        if let Some(old_id) = previous_id.as_ref() {
            if old_id != &repo.repository_id {
                if !migration_acl_allowed(tx, old_id, &repo.repository_id, member_id)? {
                    // Keep the clone on its old protected identity; the
                    // workspace loop falls back to repo_local and stays private.
                    continue;
                }
                if let Some(acl) = fetch_repo_acl(tx, old_id)? {
                    if acl.visibility.as_deref() == Some("private") {
                        old_acl_for_copy = Some(acl);
                    }
                }
            }
        }
        local_to_repo.insert(repo.local_repository_id.clone(), repo.repository_id.clone());
        let existing: Option<String> = tx
            .query_row(
                "SELECT name FROM repositories WHERE repository_id=?1",
                params![repo.repository_id],
                |r| r.get(0),
            )
            .optional()?;
        if existing.is_none() {
            let owner_member = old_acl_for_copy
                .as_ref()
                .and_then(|m| m.owner_member_id.clone())
                .unwrap_or_else(|| member_id.to_string());
            let visibility = old_acl_for_copy
                .as_ref()
                .and_then(|m| m.visibility.clone())
                .unwrap_or_else(|| "team".to_string());
            let shared_at = old_acl_for_copy.as_ref().and_then(|m| m.shared_at.clone());
            tx.execute(
                "INSERT INTO repositories(repository_id, name, canonical_remote, host, owner, has_remote, first_seen_at, updated_at, owner_member_id, visibility, shared_at, lifecycle)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'active')",
                params![
                    repo.repository_id,
                    repo.name,
                    repo.canonical_remote,
                    repo.host,
                    repo.owner,
                    repo.has_remote as i64,
                    fmt_ts(snap.generated_at),
                    now_s,
                    owner_member,
                    visibility,
                    shared_at,
                ],
            )?;
        } else {
            tx.execute(
                "UPDATE repositories SET name=?1, canonical_remote=COALESCE(?2, canonical_remote), host=COALESCE(?3, host),
                    owner=COALESCE(?4, owner), has_remote=?5, updated_at=?6, lifecycle='active', merged_into=NULL WHERE repository_id=?7",
                params![repo.name, repo.canonical_remote, repo.host, repo.owner, repo.has_remote as i64, now_s, repo.repository_id],
            )?;
            if let Some(acl) = &old_acl_for_copy {
                tx.execute(
                    "UPDATE repositories SET owner_member_id=?1, visibility=?2, shared_at=?3 WHERE repository_id=?4",
                    params![
                        acl.owner_member_id.as_deref().unwrap_or(member_id),
                        acl.visibility.as_deref().unwrap_or("private"),
                        acl.shared_at,
                        repo.repository_id
                    ],
                )?;
            } else {
                claim_repository_owner(tx, &repo.repository_id, member_id)?;
            }
        }
        tx.execute(
            "INSERT INTO repo_local(device_id, local_repository_id, repository_id, member_id, updated_at, updated_us, updated_sequence)
             VALUES(?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(device_id, local_repository_id) DO UPDATE SET
                repository_id=excluded.repository_id, member_id=excluded.member_id,
                updated_at=excluded.updated_at, updated_us=excluded.updated_us,
                updated_sequence=excluded.updated_sequence",
            params![
                device_id,
                repo.local_repository_id,
                repo.repository_id,
                member_id,
                now_s,
                ord.us,
                ord.seq
            ],
        )?;
        if let Some(old_id) = previous_id {
            if old_id != repo.repository_id {
                repoint_clone_identity(
                    tx,
                    device_id,
                    &repo.local_repository_id,
                    &old_id,
                    &repo.repository_id,
                )?;
            }
        }
    }

    let mut seen_ws: std::collections::HashSet<String> = std::collections::HashSet::new();
    for ws in &snap.workspaces {
        let Some(repo_id) = local_to_repo.get(&ws.local_repository_id).cloned().or_else(|| {
            tx.query_row(
                "SELECT repository_id FROM repo_local WHERE device_id=?1 AND local_repository_id=?2",
                params![device_id, ws.local_repository_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
        }) else {
            continue;
        };
        ensure_repository(tx, &repo_id, None, now)?;
        seen_ws.insert(ws.workspace_id.clone());
        let mut row = match get_workspace(tx, &ws.workspace_id)? {
            Some(r) => r,
            None => WorkspaceDbRow {
                workspace_id: ws.workspace_id.clone(),
                repository_id: repo_id.clone(),
                local_repository_id: Some(ws.local_repository_id.clone()),
                member_id: member_id.to_string(),
                device_id: device_id.to_string(),
                active: true,
                updated_at: now,
                ..Default::default()
            },
        };
        if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
            continue;
        }
        row.repository_id = repo_id;
        row.local_repository_id = Some(ws.local_repository_id.clone());
        row.member_id = member_id.to_string();
        row.device_id = device_id.to_string();
        row.is_main = ws.is_main;
        row.branch = ws.branch.clone();
        row.head_commit = ws.head_commit.clone();
        row.detached = ws.detached;
        row.ahead = ws.ahead;
        row.behind = ws.behind;
        row.modified_files = ws.modified_files;
        row.staged_files = ws.staged_files;
        row.untracked_files = ws.untracked_files;
        row.added_lines = ws.added_lines;
        row.deleted_lines = ws.deleted_lines;
        row.has_uncommitted_changes = ws.has_uncommitted_changes;
        row.changed_files = ws.changed_files.clone();
        row.last_activity_at = ws.last_activity_at;
        row.outside_authorized_roots = ws.outside_authorized_roots;
        row.active = ws.active;
        row.updated_at = now;
        row.last_occurred_us = ord.us;
        row.last_sequence = ord.seq;
        save_workspace(tx, &row)?;
    }
    // The snapshot is authoritative for this device: workspaces not listed are
    // inactive, unless a newer event has already been applied.
    let mut deactivated_repos: std::collections::HashSet<String> = std::collections::HashSet::new();
    for mut w in list_workspaces(tx)? {
        if w.device_id == device_id
            && w.active
            && !seen_ws.contains(&w.workspace_id)
            && ord.newer_than(w.last_occurred_us, w.last_sequence)
        {
            deactivated_repos.insert(w.repository_id.clone());
            w.active = false;
            w.updated_at = now;
            w.last_occurred_us = ord.us;
            w.last_sequence = ord.seq;
            save_workspace(tx, &w)?;
        }
    }

    let mut seen_sessions: std::collections::HashSet<String> = std::collections::HashSet::new();
    for s in &snap.sessions {
        // Resolve the session's repository through its projected workspace so
        // a snapshot cannot attach a session to a broader-visible project when
        // the workspace itself stayed on a protected old identity.
        let effective_repo = match &s.workspace_id {
            Some(ws_id) => match get_workspace(tx, ws_id)? {
                Some(w) => Some(w.repository_id),
                None => continue,
            },
            None => s.repository_id.clone(),
        };
        if let Some(repo_id) = &effective_repo {
            if repository_private_to_other(tx, repo_id, member_id)? {
                continue;
            }
        }
        seen_sessions.insert(s.session_id.clone());
        let mut row = match get_session(tx, &s.session_id)? {
            Some(r) => r,
            None => SessionDbRow {
                session_id: s.session_id.clone(),
                workspace_id: s.workspace_id.clone(),
                repository_id: effective_repo.clone(),
                member_id: member_id.to_string(),
                device_id: device_id.to_string(),
                source: s.source,
                objective: None,
                current_step: None,
                status: s.status,
                latest_summary: None,
                blockers: Vec::new(),
                related_issue: None,
                related_pr: None,
                test_status: None,
                coding: s.coding.clone(),
                started_at: s.started_at,
                updated_at: s.updated_at,
                ended_at: None,
                last_occurred_us: 0,
                last_sequence: 0,
            },
        };
        if !ord.newer_than(row.last_occurred_us, row.last_sequence) {
            continue;
        }
        row.workspace_id = s.workspace_id.clone();
        row.repository_id = effective_repo.clone();
        row.member_id = member_id.to_string();
        row.device_id = device_id.to_string();
        row.source = s.source;
        row.objective = s.objective.clone();
        row.current_step = s.current_step.clone();
        row.status = s.status;
        row.latest_summary = s.latest_summary.clone();
        row.blockers = s.blockers.clone();
        row.related_issue = s.related_issue.clone();
        row.related_pr = s.related_pr.clone();
        if s.test_status.is_some() {
            row.test_status = s.test_status.clone();
        }
        if s.coding.is_some() {
            row.coding = s.coding.clone();
        }
        row.started_at = s.started_at;
        row.updated_at = s.updated_at;
        row.ended_at = s.ended_at;
        row.last_occurred_us = ord.us;
        row.last_sequence = ord.seq;
        save_session(tx, &row)?;
    }
    // Open sessions of this device that are missing from the snapshot expired
    // while the client was offline or paused.
    for mut s in list_sessions(tx)? {
        if s.device_id == device_id
            && s.status.is_open()
            && !seen_sessions.contains(&s.session_id)
            && ord.newer_than(s.last_occurred_us, s.last_sequence)
        {
            s.status = SessionStatus::Stale;
            s.ended_at = Some(now);
            s.updated_at = now;
            s.last_occurred_us = ord.us;
            s.last_sequence = ord.seq;
            save_session(tx, &s)?;
        }
    }
    // Reclassify repositories that lost their last workspace via the snapshot.
    // Private repositories may be intentionally absent from snapshots (they are
    // not uploaded), so keep their project row active for the owner.
    for repo_id in deactivated_repos {
        let visibility: Option<String> = tx
            .query_row(
                "SELECT visibility FROM repositories WHERE repository_id=?1",
                params![repo_id],
                |r| r.get(0),
            )
            .optional()?;
        if visibility.as_deref() != Some("private") {
            refresh_repository_lifecycle(tx, &repo_id)?;
        }
    }
    Ok(())
}

/// Ingest a full device snapshot posted to `/api/v1/mypulse/snapshots`.
pub fn ingest_snapshot(
    conn: &mut Connection,
    member_id: &str,
    device_id: &str,
    snap: &DeviceStateSnapshotPayload,
) -> Result<StreamUpdate, ApiError> {
    let now = Utc::now();
    let tx = conn.transaction()?;
    // Snapshot ordering key uses its generation time and the maximum sequence
    // so it acts as the device's authoritative view at that instant.
    let ord = Order {
        us: ts_us(snap.generated_at),
        seq: i64::MAX,
    };
    apply_snapshot_tx(&tx, member_id, device_id, snap, ord, now)?;
    let update = record_stream(
        &tx,
        Some(member_id),
        None,
        StreamUpdate {
            cursor: 0,
            kind: "snapshot".to_string(),
            event_type: "device.state_snapshot".to_string(),
            repository_id: None,
            workspace_id: None,
            session_id: None,
            member_id: Some(member_id.to_string()),
            activity: None,
        },
        now,
    )?;
    tx.commit()?;
    Ok(update)
}
