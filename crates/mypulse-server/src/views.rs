//! Read models: members, devices, repositories, worktrees, sessions,
//! activity timeline, potential-overlap detection and dashboard state.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mypulse_protocol::api::*;
use mypulse_protocol::events::SummaryScope;
use mypulse_protocol::models::*;
use mypulse_protocol::EventSource;
use rusqlite::{params, Connection, OptionalExtension};

use crate::auth::Viewer;
use crate::projection::{list_sessions, list_workspaces, parse_ts, SessionDbRow, WorkspaceDbRow};

// ---------------------------------------------------------------------------
// ACL visibility
// ---------------------------------------------------------------------------

/// A `private` repository is visible only to its owner; `team` to everyone.
fn shared_with(member_id: &str, visibility: RepositoryVisibility, owner: Option<&str>) -> bool {
    visibility != RepositoryVisibility::Private || owner == Some(member_id)
}

/// Legacy per-project ACL (deprecated, kept for compatibility).
fn legacy_acl_visible(conn: &Connection, member_id: &str, repository_id: &str) -> bool {
    let restricted: Option<i64> = conn
        .query_row(
            "SELECT restricted FROM project_acl WHERE repository_id=?1",
            params![repository_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    if restricted.unwrap_or(0) == 0 {
        return true;
    }
    conn.query_row(
        "SELECT 1 FROM project_access WHERE repository_id=?1 AND member_id=?2",
        params![repository_id, member_id],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

pub fn repo_visible(conn: &Connection, viewer: &Viewer, repository_id: &str) -> bool {
    if viewer.is_admin {
        return true;
    }
    let Some(member_id) = &viewer.member_id else {
        return false;
    };
    // Sharing visibility: a `private` repository is visible only to its owner.
    if let Some((owner, visibility)) = crate::acl::repository_sharing(conn, repository_id)
        .ok()
        .flatten()
    {
        if !shared_with(member_id, visibility, owner.as_deref()) {
            return false;
        }
    }
    legacy_acl_visible(conn, member_id, repository_id)
}

fn member_names(conn: &Connection) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT id, name FROM members") {
        if let Ok(rows) =
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        {
            for row in rows.flatten() {
                map.insert(row.0, row.1);
            }
        }
    }
    map
}

fn repo_names(conn: &Connection) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT repository_id, name FROM repositories") {
        if let Ok(rows) =
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        {
            for row in rows.flatten() {
                map.insert(row.0, row.1);
            }
        }
    }
    map
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn derive_presence(
    revoked_at: Option<&str>,
    presence_state: Option<&str>,
    heartbeat_at: Option<&str>,
    last_seen: Option<&str>,
    heartbeat_interval_seconds: Option<i64>,
    has_open_session: bool,
    now: DateTime<Utc>,
    offline_timeout: u64,
) -> DevicePresence {
    if revoked_at.is_some() {
        return DevicePresence::Offline;
    }
    if presence_state == Some("stopped") {
        return DevicePresence::Stopped;
    }
    let reference = heartbeat_at.or(last_seen);
    let Some(last) = reference else {
        return DevicePresence::Offline;
    };
    let Ok(parsed) = DateTime::parse_from_rfc3339(last) else {
        return DevicePresence::Offline;
    };
    let age = now
        .signed_duration_since(parsed.with_timezone(&Utc))
        .num_seconds()
        .max(0);
    let timeout = if offline_timeout == 0 {
        180
    } else {
        offline_timeout
    } as i64;
    if age > timeout {
        return DevicePresence::Offline;
    }
    let heartbeat = heartbeat_interval_seconds
        .map(|v| v.max(1))
        .unwrap_or_else(|| (timeout / 3).max(1));
    let unknown_after = (heartbeat + heartbeat / 2).max(heartbeat + 1);
    if age > unknown_after {
        return DevicePresence::Unknown;
    }
    if has_open_session {
        DevicePresence::Working
    } else {
        DevicePresence::Idle
    }
}

pub fn build_devices(
    conn: &Connection,
    now: DateTime<Utc>,
    offline_timeout: u64,
) -> Vec<DeviceView> {
    let mut out = Vec::new();
    let mut working_devices: HashSet<String> = HashSet::new();
    // A device is "working" when its user has an open work session (plain
    // sessions, `coding_json IS NULL`) or an AI coding session that is
    // explicitly active. Idle / completed / unknown AI coding sessions do NOT
    // make a device `working`: device presence and AI tool session state are
    // independent dimensions (see docs/identity-presence.md and
    // docs/coding-activity.md).
    if let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT device_id FROM sessions
         WHERE status IN ('active', 'blocked')
           AND (coding_json IS NULL
                OR (json_valid(coding_json) = 1
                    AND json_extract(coding_json, '$.activity_state') = 'active'))",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for id in rows.flatten() {
                working_devices.insert(id);
            }
        }
    }
    let Ok(mut stmt) = conn.prepare(
        "SELECT device_id, member_id, name, os, arch, agent_version, paused, created_at, last_seen_at, last_sequence, revoked_at, pending_events, online_since,
                presence_state, presence_heartbeat_at, heartbeat_interval_seconds
         FROM devices ORDER BY created_at, device_id",
    ) else {
        return out;
    };
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, i64>(6)? != 0,
            r.get::<_, String>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, i64>(9)? as u64,
            r.get::<_, Option<String>>(10)?,
            r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
            r.get::<_, Option<String>>(12)?,
            r.get::<_, Option<String>>(13)?,
            r.get::<_, Option<String>>(14)?,
            r.get::<_, Option<i64>>(15)?,
        ))
    });
    if let Ok(rows) = rows {
        for row in rows.flatten() {
            let (
                device_id,
                member_id,
                name,
                os,
                arch,
                agent_version,
                paused,
                first_seen,
                last_seen,
                last_sequence,
                revoked_at,
                pending_events,
                online_since,
                presence_state,
                presence_heartbeat_at,
                heartbeat_interval_seconds,
            ) = row;
            let first_seen_at = parse_ts(&first_seen).unwrap_or(now);
            let last_seen_at = last_seen.as_deref().and_then(parse_ts);
            let presence = derive_presence(
                revoked_at.as_deref(),
                presence_state.as_deref(),
                presence_heartbeat_at.as_deref(),
                last_seen.as_deref(),
                heartbeat_interval_seconds,
                working_devices.contains(&device_id),
                now,
                offline_timeout,
            );
            out.push(DeviceView {
                device_id,
                member_id,
                name,
                os,
                arch,
                agent_version,
                hostname_hash: None,
                online: presence.is_online(),
                presence,
                paused,
                first_seen_at,
                last_seen_at,
                last_sequence,
                revoked_at: revoked_at.as_deref().and_then(parse_ts),
                pending_events,
                online_since: online_since.as_deref().and_then(parse_ts),
            });
        }
    }
    out
}

pub fn build_members(
    conn: &Connection,
    viewer: &Viewer,
    now: DateTime<Utc>,
    offline_timeout: u64,
) -> Vec<MemberSummary> {
    let devices = build_devices(conn, now, offline_timeout);
    let workspaces = build_worktrees(conn, viewer);
    let sessions = build_sessions(conn, viewer);
    let activity = build_activity(conn, viewer, None, 200, true).0;
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, name, handle, github_login, avatar_url FROM members ORDER BY name, id",
    ) else {
        return out;
    };
    let rows = stmt.query_map([], |r| {
        Ok(MemberView {
            id: r.get(0)?,
            name: r.get(1)?,
            handle: r.get(2)?,
            github_login: r.get(3)?,
            avatar_url: r.get(4)?,
        })
    });
    let Ok(rows) = rows else { return out };
    for m in rows.flatten() {
        let member_devices: Vec<DeviceView> = devices
            .iter()
            .filter(|d| d.member_id == m.id)
            .cloned()
            .collect();
        let online = member_devices.iter().any(|d| d.online);
        let member_ws: Vec<WorkspaceState> = workspaces
            .iter()
            .filter(|w| w.member_id == m.id)
            .cloned()
            .collect();
        let member_sessions: Vec<WorkSession> = sessions
            .iter()
            .filter(|s| s.member_id.as_deref() == Some(m.id.as_str()))
            .cloned()
            .collect();
        let recent: Vec<ActivityItem> = activity
            .iter()
            .filter(|a| a.member_id.as_deref() == Some(m.id.as_str()))
            .rev()
            .take(5)
            .cloned()
            .collect();
        let mut last_updated: Option<DateTime<Utc>> = None;
        let mut bump = |t: Option<DateTime<Utc>>| {
            if let Some(t) = t {
                if last_updated.map(|cur| t > cur).unwrap_or(true) {
                    last_updated = Some(t);
                }
            }
        };
        for d in &member_devices {
            bump(d.last_seen_at);
        }
        for w in &member_ws {
            bump(Some(w.updated_at));
            bump(w.last_activity_at);
        }
        for s in &member_sessions {
            bump(Some(s.updated_at));
        }
        last_updated = last_updated.or(Some(now));
        out.push(MemberSummary {
            member: m,
            devices: member_devices,
            online,
            worktrees: member_ws,
            sessions: member_sessions,
            recent_activity: recent,
            last_updated_at: last_updated,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Worktrees and sessions
// ---------------------------------------------------------------------------

fn open_sessions_for(workspace_id: &str, sessions: &[SessionDbRow]) -> Vec<WorkSession> {
    sessions
        .iter()
        .filter(|s| s.workspace_id.as_deref() == Some(workspace_id) && s.status.is_open())
        .map(|s| s.to_work_session(None))
        .collect()
}

fn workspace_to_state(
    w: &WorkspaceDbRow,
    members: &HashMap<String, String>,
    repos: &HashMap<String, String>,
    sessions: &[SessionDbRow],
) -> WorkspaceState {
    WorkspaceState {
        workspace_id: w.workspace_id.clone(),
        repository_id: w.repository_id.clone(),
        local_repository_id: w.local_repository_id.clone().unwrap_or_default(),
        member_id: w.member_id.clone(),
        device_id: w.device_id.clone(),
        member_name: members
            .get(&w.member_id)
            .cloned()
            .unwrap_or_else(|| w.member_id.clone()),
        repository_name: repos
            .get(&w.repository_id)
            .cloned()
            .unwrap_or_else(|| w.repository_id.clone()),
        branch: w.branch.clone(),
        head_commit: w.head_commit.clone(),
        detached: w.detached,
        is_main: w.is_main,
        ahead: w.ahead,
        behind: w.behind,
        modified_files: w.modified_files,
        staged_files: w.staged_files,
        untracked_files: w.untracked_files,
        added_lines: w.added_lines,
        deleted_lines: w.deleted_lines,
        has_uncommitted_changes: w.has_uncommitted_changes,
        changed_files: w.changed_files.clone(),
        last_activity_at: w.last_activity_at,
        updated_at: w.updated_at,
        last_sequence: w.last_sequence as u64,
        active: w.active,
        open_sessions: open_sessions_for(&w.workspace_id, sessions),
    }
}

pub fn build_worktrees(conn: &Connection, viewer: &Viewer) -> Vec<WorkspaceState> {
    let members = member_names(conn);
    let repos = repo_names(conn);
    let sessions = list_sessions(conn).unwrap_or_default();
    let mut out = Vec::new();
    for w in list_workspaces(conn).unwrap_or_default() {
        if !w.active {
            continue;
        }
        if !repo_visible(conn, viewer, &w.repository_id) {
            continue;
        }
        out.push(workspace_to_state(&w, &members, &repos, &sessions));
    }
    out.sort_by(|a, b| {
        (&a.repository_name, &a.member_name, &a.workspace_id).cmp(&(
            &b.repository_name,
            &b.member_name,
            &b.workspace_id,
        ))
    });
    out
}

pub fn build_sessions(conn: &Connection, viewer: &Viewer) -> Vec<WorkSession> {
    list_sessions(conn)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| match &s.repository_id {
            Some(r) => repo_visible(conn, viewer, r),
            None => true,
        })
        .map(|s| s.to_work_session(None))
        .collect()
}

// ---------------------------------------------------------------------------
// Repositories
// ---------------------------------------------------------------------------

pub fn build_repositories(conn: &Connection, viewer: &Viewer) -> Vec<RepositoryView> {
    let members = member_names(conn);
    let workspaces = list_workspaces(conn).unwrap_or_default();
    let sessions = list_sessions(conn).unwrap_or_default();
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT repository_id, name, canonical_remote, host, owner, has_remote, first_seen_at, updated_at, visibility, owner_member_id
         FROM repositories WHERE lifecycle = 'active' ORDER BY lower(name), repository_id",
    ) else {
        return out;
    };
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, i64>(5)? != 0,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, Option<String>>(9)?,
        ))
    });
    let Ok(rows) = rows else { return out };
    for row in rows.flatten() {
        let (
            repository_id,
            name,
            canonical_remote,
            host,
            owner,
            has_remote,
            first_seen,
            updated,
            visibility,
            owner_member_id,
        ) = row;
        let visibility = RepositoryVisibility::parse(&visibility).unwrap_or_default();
        let visible = viewer.is_admin
            || viewer.member_id.as_deref().is_some_and(|member_id| {
                shared_with(member_id, visibility, owner_member_id.as_deref())
                    && legacy_acl_visible(conn, member_id, &repository_id)
            });
        if !visible {
            continue;
        }
        let active_ws: Vec<&WorkspaceDbRow> = workspaces
            .iter()
            .filter(|w| w.active && w.repository_id == repository_id)
            .collect();
        // Never surface a meaningless auto-created placeholder (no metadata and
        // no active workspace). Real GitHub-only projects keep metadata and
        // remain visible.
        if canonical_remote.is_none() && !has_remote && name == repository_id {
            continue;
        }
        let mut active_members: Vec<String> = active_ws
            .iter()
            .filter_map(|w| members.get(&w.member_id).cloned())
            .collect();
        active_members.sort();
        active_members.dedup();
        let open_sessions = sessions
            .iter()
            .filter(|s| {
                s.repository_id.as_deref() == Some(repository_id.as_str()) && s.status.is_open()
            })
            .count() as u32;
        let issues = github_issues(conn, &repository_id);
        let pull_requests = github_pulls(conn, &repository_id);
        let ci_status = github_ci(conn, &repository_id);
        out.push(RepositoryView {
            repository_id,
            name,
            canonical_remote,
            host,
            owner,
            has_remote,
            first_seen_at: parse_ts(&first_seen).unwrap_or_else(Utc::now),
            updated_at: parse_ts(&updated).unwrap_or_else(Utc::now),
            visibility,
            owner_member_id,
            active_members,
            active_workspaces: active_ws.len() as u32,
            open_sessions,
            issues,
            pull_requests,
            ci_status,
        });
    }
    out
}

fn github_issues(conn: &Connection, repository_id: &str) -> Vec<GitHubIssueRef> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT number, title, state, url, author_login, updated_at FROM github_issues WHERE repository_id=?1 ORDER BY updated_at DESC LIMIT 10",
    ) else {
        return out;
    };
    if let Ok(rows) = stmt.query_map(params![repository_id], |r| {
        Ok((
            r.get::<_, i64>(0)? as u64,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, String>(5)?,
        ))
    }) {
        for (number, title, state, url, author_login, updated_at) in rows.flatten() {
            out.push(GitHubIssueRef {
                number,
                title,
                state,
                url,
                author_login,
                updated_at: parse_ts(&updated_at).unwrap_or_else(Utc::now),
            });
        }
    }
    out
}

fn github_pulls(conn: &Connection, repository_id: &str) -> Vec<GitHubPullRef> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT number, title, state, draft, head_ref, base_ref, merged, url, author_login, updated_at FROM github_pulls WHERE repository_id=?1 ORDER BY updated_at DESC LIMIT 10",
    ) else {
        return out;
    };
    if let Ok(rows) = stmt.query_map(params![repository_id], |r| {
        Ok((
            r.get::<_, i64>(0)? as u64,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)? != 0,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, i64>(6)? != 0,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, String>(9)?,
        ))
    }) {
        for (
            number,
            title,
            state,
            draft,
            head_ref,
            base_ref,
            merged,
            url,
            author_login,
            updated_at,
        ) in rows.flatten()
        {
            out.push(GitHubPullRef {
                number,
                title,
                state,
                draft,
                head_ref,
                base_ref,
                merged,
                url,
                author_login,
                updated_at: parse_ts(&updated_at).unwrap_or_else(Utc::now),
            });
        }
    }
    out
}

fn github_ci(conn: &Connection, repository_id: &str) -> Option<CiStatus> {
    conn.query_row(
        "SELECT status, conclusion, name, url, updated_at FROM github_ci WHERE repository_id=?1",
        params![repository_id],
        |r| {
            Ok(CiStatus {
                status: r.get(0)?,
                conclusion: r.get(1)?,
                name: r.get(2)?,
                url: r.get(3)?,
                updated_at: parse_ts(&r.get::<_, String>(4)?).unwrap_or_else(Utc::now),
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

// ---------------------------------------------------------------------------
// Activity timeline
// ---------------------------------------------------------------------------

fn activity_visible(conn: &Connection, viewer: &Viewer, repository_id: Option<&str>) -> bool {
    match repository_id {
        Some(r) => repo_visible(conn, viewer, r),
        None => true,
    }
}

fn row_to_activity_item(
    r: &rusqlite::Row<'_>,
    members: &HashMap<String, String>,
    repos: &HashMap<String, String>,
) -> rusqlite::Result<ActivityItem> {
    let cursor: i64 = r.get(0)?;
    let kind: String = r.get(1)?;
    let member_id: Option<String> = r.get(2)?;
    let repository_id: Option<String> = r.get(3)?;
    let workspace_id: Option<String> = r.get(4)?;
    let session_id: Option<String> = r.get(5)?;
    let event_type: String = r.get(6)?;
    let source: Option<String> = r.get(7)?;
    let summary: String = r.get(8)?;
    let detail_json: String = r.get(9)?;
    let occurred_at: String = r.get(10)?;
    Ok(ActivityItem {
        cursor,
        kind,
        event_type,
        member_name: member_id.as_ref().and_then(|id| members.get(id).cloned()),
        member_id,
        repository_name: repository_id.as_ref().and_then(|id| repos.get(id).cloned()),
        repository_id,
        workspace_id,
        session_id,
        source: source.as_deref().map(|s| match s {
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
            "ai-summary" => EventSource::AiSummary,
            _ => EventSource::Daemon,
        }),
        occurred_at: parse_ts(&occurred_at).unwrap_or_else(Utc::now),
        summary,
        detail: serde_json::from_str(&detail_json).unwrap_or(serde_json::Value::Null),
    })
}

/// Query the activity timeline. `after = Some(cursor)` returns items strictly
/// after that cursor; `tail = true` with `after = None` returns the latest
/// `limit` items (still ordered oldest → newest).
pub fn build_activity(
    conn: &Connection,
    viewer: &Viewer,
    after: Option<i64>,
    limit: usize,
    tail: bool,
) -> (Vec<ActivityItem>, i64) {
    let members = member_names(conn);
    let repos = repo_names(conn);
    let limit = limit.clamp(1, 500);
    let mut items: Vec<ActivityItem> = Vec::new();
    match after {
        Some(after_cursor) => {
            let Ok(mut stmt) = conn.prepare(
                "SELECT cursor, kind, member_id, repository_id, workspace_id, session_id, event_type, source, summary, detail_json, occurred_at
                 FROM activity WHERE cursor > ?1 ORDER BY cursor ASC LIMIT ?2",
            ) else {
                return (items, after_cursor);
            };
            if let Ok(rows) = stmt.query_map(params![after_cursor, limit as i64], |r| {
                row_to_activity_item(r, &members, &repos)
            }) {
                for item in rows.flatten() {
                    if activity_visible(conn, viewer, item.repository_id.as_deref()) {
                        items.push(item);
                    }
                }
            };
        }
        None => {
            // Fetch extra rows so ACL filtering still fills `limit` when possible.
            let fetch = (limit * 4).min(2000) as i64;
            let Ok(mut stmt) = conn.prepare(
                "SELECT cursor, kind, member_id, repository_id, workspace_id, session_id, event_type, source, summary, detail_json, occurred_at
                 FROM activity ORDER BY cursor DESC LIMIT ?1",
            ) else {
                return (items, 0);
            };
            if let Ok(rows) = stmt.query_map(params![fetch], |r| {
                row_to_activity_item(r, &members, &repos)
            }) {
                for item in rows.flatten() {
                    if items.len() >= limit {
                        break;
                    }
                    if activity_visible(conn, viewer, item.repository_id.as_deref()) {
                        items.push(item);
                    }
                }
            };
            if tail {
                items.truncate(limit);
                items.reverse();
            } else {
                items.reverse();
            }
        }
    }
    let cursor = items
        .last()
        .map(|a| a.cursor)
        .unwrap_or_else(|| after.unwrap_or(0));
    (items, cursor)
}

// ---------------------------------------------------------------------------
// Potential overlap detection
// ---------------------------------------------------------------------------

fn normalize_issue(value: &str) -> String {
    let v = value.trim().to_ascii_lowercase();
    let v = v.trim_start_matches('#');
    let v = v.trim_start_matches('0');
    if v.is_empty() {
        "0".to_string()
    } else {
        v.to_string()
    }
}

fn is_default_branch(branch: &str) -> bool {
    matches!(
        branch.to_ascii_lowercase().as_str(),
        "main" | "master" | "develop" | "trunk" | "dev"
    )
}

pub fn build_overlaps(conn: &Connection, viewer: &Viewer) -> Vec<OverlapItem> {
    let members = member_names(conn);
    let repos = repo_names(conn);
    let workspaces: Vec<WorkspaceDbRow> = list_workspaces(conn)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.active && repo_visible(conn, viewer, &w.repository_id))
        .collect();
    let sessions = list_sessions(conn).unwrap_or_default();
    let open_sessions: Vec<&SessionDbRow> =
        sessions.iter().filter(|s| s.status.is_open()).collect();

    let mut by_repo: HashMap<String, Vec<&WorkspaceDbRow>> = HashMap::new();
    for w in &workspaces {
        by_repo.entry(w.repository_id.clone()).or_default().push(w);
    }
    let mut out = Vec::new();
    let mut repo_ids: Vec<String> = by_repo.keys().cloned().collect();
    repo_ids.sort();
    for repo_id in repo_ids {
        let mut list = by_repo.get(&repo_id).cloned().unwrap_or_default();
        list.sort_by(|a, b| a.workspace_id.cmp(&b.workspace_id));
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                let left = list[i];
                let right = list[j];
                if left.workspace_id == right.workspace_id {
                    continue;
                }
                let mut reasons: Vec<OverlapReason> = Vec::new();
                // 1. Overlapping relative changed-file paths.
                let left_files: HashSet<&String> = left.changed_files.iter().collect();
                let mut common: Vec<String> = right
                    .changed_files
                    .iter()
                    .filter(|f| left_files.contains(f))
                    .cloned()
                    .collect();
                common.sort();
                common.dedup();
                if !common.is_empty() {
                    let shown: Vec<String> = common.iter().take(5).cloned().collect();
                    reasons.push(OverlapReason {
                        kind: "changed_files".to_string(),
                        detail: if common.len() > shown.len() {
                            format!(
                                "{}（另有 {} 个）",
                                shown.join(", "),
                                common.len() - shown.len()
                            )
                        } else {
                            shown.join(", ")
                        },
                    });
                }
                // 2. Same related issue across open sessions of each workspace.
                let left_sessions: Vec<&&SessionDbRow> = open_sessions
                    .iter()
                    .filter(|s| s.workspace_id.as_deref() == Some(left.workspace_id.as_str()))
                    .collect();
                let right_sessions: Vec<&&SessionDbRow> = open_sessions
                    .iter()
                    .filter(|s| s.workspace_id.as_deref() == Some(right.workspace_id.as_str()))
                    .collect();
                let mut shared_issues: Vec<String> = Vec::new();
                for ls in &left_sessions {
                    if let Some(li) = &ls.related_issue {
                        for rs in &right_sessions {
                            if let Some(ri) = &rs.related_issue {
                                if normalize_issue(li) == normalize_issue(ri)
                                    && !shared_issues.contains(li)
                                {
                                    shared_issues.push(li.clone());
                                }
                            }
                        }
                    }
                }
                if !shared_issues.is_empty() {
                    reasons.push(OverlapReason {
                        kind: "related_issue".to_string(),
                        detail: shared_issues.join(", "),
                    });
                }
                // 3. Same or related development branch.
                if let (Some(lb), Some(rb)) = (&left.branch, &right.branch) {
                    if lb == rb && !is_default_branch(lb) {
                        reasons.push(OverlapReason {
                            kind: "same_branch".to_string(),
                            detail: lb.clone(),
                        });
                    } else if lb != rb {
                        if let (Some(lp), Some(rp)) = (lb.split('/').next(), rb.split('/').next()) {
                            let has_slash = lb.contains('/') && rb.contains('/');
                            if has_slash && lp == rp && lp.len() >= 2 {
                                reasons.push(OverlapReason {
                                    kind: "related_branch".to_string(),
                                    detail: format!("{lp}/*"),
                                });
                            }
                        }
                    }
                }
                if reasons.is_empty() {
                    continue;
                }
                let mk_side = |w: &WorkspaceDbRow, sessions: &[&&SessionDbRow]| OverlapSide {
                    member_id: w.member_id.clone(),
                    member_name: members
                        .get(&w.member_id)
                        .cloned()
                        .unwrap_or_else(|| w.member_id.clone()),
                    device_id: w.device_id.clone(),
                    workspace_id: w.workspace_id.clone(),
                    branch: w.branch.clone(),
                    session_id: sessions.first().map(|s| s.session_id.clone()),
                    objective: sessions.iter().find_map(|s| s.objective.clone()),
                };
                out.push(OverlapItem {
                    repository_id: repo_id.clone(),
                    repository_name: repos
                        .get(&repo_id)
                        .cloned()
                        .unwrap_or_else(|| repo_id.clone()),
                    kind: if left.member_id != right.member_id {
                        "cross_member".to_string()
                    } else {
                        "same_member".to_string()
                    },
                    left: mk_side(left, &left_sessions),
                    right: mk_side(right, &right_sessions),
                    reasons,
                    classification: "potential_overlap".to_string(),
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Dashboard state
// ---------------------------------------------------------------------------

pub fn build_dashboard_state(
    conn: &Connection,
    viewer: &Viewer,
    now: DateTime<Utc>,
    offline_timeout: u64,
) -> DashboardState {
    let cursor = crate::projection::latest_stream_cursor(conn).unwrap_or(0);
    let members = build_members(conn, viewer, now, offline_timeout);
    let repositories = build_repositories(conn, viewer);
    let worktrees = build_worktrees(conn, viewer);
    let sessions = build_sessions(conn, viewer);
    let overlaps = build_overlaps(conn, viewer);
    let activity = build_activity(conn, viewer, None, 50, true).0;
    let summaries = build_summaries(conn, viewer, &SummaryFilter::default());
    DashboardState {
        server_time: now,
        cursor,
        members,
        repositories,
        worktrees,
        sessions,
        overlaps,
        activity,
        summaries,
    }
}

// ---------------------------------------------------------------------------
// AI progress summaries
// ---------------------------------------------------------------------------

/// Filters accepted by `GET /api/v1/mypulse/summaries` and the dashboard state.
#[derive(Debug, Clone, Default)]
pub struct SummaryFilter {
    pub repository_id: Option<String>,
    pub member_id: Option<String>,
    pub scope: Option<String>,
    /// Only summaries strictly older than this microsecond timestamp.
    pub before_us: Option<i64>,
    pub limit: usize,
}

const DEFAULT_SUMMARY_LIMIT: usize = 50;
const MAX_SUMMARY_LIMIT: usize = 200;

impl SummaryFilter {
    pub fn limit_or_default(&self) -> usize {
        if self.limit == 0 {
            DEFAULT_SUMMARY_LIMIT
        } else {
            self.limit.min(MAX_SUMMARY_LIMIT)
        }
    }
}

/// Summaries visible to `viewer`, newest first. A summary attached to a
/// private repository is visible only to its owner and admins.
pub fn build_summaries(
    conn: &Connection,
    viewer: &Viewer,
    filter: &SummaryFilter,
) -> Vec<SummaryView> {
    let members = member_names(conn);
    let repos = repo_names(conn);
    let limit = filter.limit_or_default() as i64;
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT summary_id, member_id, repository_id, workspace_id, session_id, scope, provider, model, text,
                period_start, period_end, occurred_at
         FROM summaries
         WHERE (?1 IS NULL OR repository_id = ?1)
           AND (?2 IS NULL OR member_id = ?2)
           AND (?3 IS NULL OR scope = ?3)
           AND (?4 IS NULL OR occurred_us < ?4)
         ORDER BY occurred_us DESC, summary_id DESC
         LIMIT ?5",
    ) else {
        return out;
    };
    let rows = stmt.query_map(
        params![
            filter.repository_id,
            filter.member_id,
            filter.scope,
            filter.before_us,
            limit
        ],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<String>>(10)?,
                r.get::<_, String>(11)?,
            ))
        },
    );
    let Ok(rows) = rows else { return out };
    let mut visibility: HashMap<String, bool> = HashMap::new();
    for row in rows.flatten() {
        let (
            summary_id,
            member_id,
            repository_id,
            workspace_id,
            session_id,
            scope,
            provider,
            model,
            text,
            period_start,
            period_end,
            occurred_at,
        ) = row;
        if let Some(repo_id) = &repository_id {
            let visible = *visibility
                .entry(repo_id.clone())
                .or_insert_with(|| repo_visible(conn, viewer, repo_id));
            if !visible {
                continue;
            }
        }
        out.push(SummaryView {
            summary_id,
            member_name: members.get(&member_id).cloned(),
            member_id,
            repository_name: repository_id
                .as_deref()
                .and_then(|id| repos.get(id).cloned()),
            repository_id,
            workspace_id,
            session_id,
            scope: SummaryScope::parse(&scope).unwrap_or(SummaryScope::Session),
            provider,
            model,
            text,
            period_start: parse_ts(period_start.as_deref().unwrap_or("")).unwrap_or_else(Utc::now),
            period_end: parse_ts(period_end.as_deref().unwrap_or("")).unwrap_or_else(Utc::now),
            occurred_at: parse_ts(&occurred_at).unwrap_or_else(Utc::now),
        });
    }
    out
}
