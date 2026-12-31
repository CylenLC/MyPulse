//! Local SQLite persistence: workspace registry, work sessions and the
//! transactional outbox. All writes go through one connection guarded by a
//! mutex; operations are short and never held across `.await`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use mypulse_protocol::events::{ActivityEvent, EventSource, EventType, SessionStatus};
use mypulse_protocol::models::{CodingSessionMeta, TestStatus, WorkSession, WorktreeSnapshot};
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use crate::config::restrict_file;
use crate::git::GitState;

pub use mypulse_protocol::time::fmt_ts;

/// Parse a stored timestamp, falling back to the Unix epoch when malformed.
pub fn parse_ts(value: &str) -> DateTime<Utc> {
    mypulse_protocol::time::parse_ts(value)
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap())
}

pub fn parse_session_status(value: &str) -> SessionStatus {
    match value {
        "blocked" => SessionStatus::Blocked,
        "completed" => SessionStatus::Completed,
        "stale" => SessionStatus::Stale,
        _ => SessionStatus::Active,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RepositoryRow {
    pub local_repository_id: String,
    pub repository_id: String,
    pub canonical_remote: Option<String>,
    pub host: Option<String>,
    pub owner: Option<String>,
    pub name: String,
    pub common_dir: String,
    pub main_path: String,
    pub has_remote: bool,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub removed_at: Option<DateTime<Utc>>,
}

impl RepositoryRow {
    pub fn is_active(&self) -> bool {
        self.removed_at.is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceRow {
    pub workspace_id: String,
    pub local_repository_id: String,
    pub repository_id: String,
    pub path: String,
    pub git_dir: String,
    pub common_dir: String,
    pub is_main: bool,
    pub outside_authorized_roots: bool,
    pub state: GitState,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub discovered_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub removed_at: Option<DateTime<Utc>>,
}

impl WorkspaceRow {
    pub fn is_active(&self) -> bool {
        self.removed_at.is_none()
    }

    pub fn to_snapshot(&self) -> WorktreeSnapshot {
        WorktreeSnapshot {
            workspace_id: self.workspace_id.clone(),
            local_repository_id: self.local_repository_id.clone(),
            branch: self.state.branch.clone(),
            head_commit: self.state.head_commit.clone(),
            detached: self.state.detached,
            is_main: self.is_main,
            ahead: self.state.ahead,
            behind: self.state.behind,
            modified_files: self.state.modified_files,
            staged_files: self.state.staged_files,
            untracked_files: self.state.untracked_files,
            added_lines: self.state.added_lines,
            deleted_lines: self.state.deleted_lines,
            has_uncommitted_changes: self.state.has_uncommitted_changes(),
            changed_files: self.state.changed_files.clone(),
            last_activity_at: self.last_activity_at,
            outside_authorized_roots: self.outside_authorized_roots,
            active: self.is_active(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub session_id: String,
    pub workspace_id: Option<String>,
    pub local_repository_id: Option<String>,
    pub repository_id: Option<String>,
    pub source: String,
    pub objective: Option<String>,
    pub current_step: Option<String>,
    pub status: SessionStatus,
    pub latest_summary: Option<String>,
    pub blockers: Vec<String>,
    pub related_issue: Option<String>,
    pub related_pr: Option<String>,
    pub test_status: Option<TestStatus>,
    /// Additive AI coding activity metadata (None for human/CLI sessions).
    pub coding: Option<CodingSessionMeta>,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub last_reported_at: DateTime<Utc>,
    pub agent_key: Option<String>,
}

impl SessionRow {
    pub fn to_work_session(&self) -> WorkSession {
        WorkSession {
            session_id: self.session_id.clone(),
            workspace_id: self.workspace_id.clone(),
            repository_id: self.repository_id.clone(),
            member_id: None,
            device_id: None,
            source: parse_source(&self.source),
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

pub fn parse_source(value: &str) -> EventSource {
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

#[derive(Debug, Clone, PartialEq)]
pub struct OutboxRow {
    pub id: i64,
    pub event_id: String,
    pub event_type: String,
    pub event_json: String,
    pub sequence: i64,
    pub occurred_at: String,
    pub attempts: i64,
    pub workspace_id: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutboxStats {
    pub pending: u64,
    pub acked: u64,
    pub oldest_pending_at: Option<DateTime<Utc>>,
    pub rejected: u64,
    pub expired_dropped: u64,
    pub capacity_dropped: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Inserted,
    Coalesced,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PruneReport {
    pub acked_purged: usize,
    pub expired_dropped: usize,
    pub capacity_dropped: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncStateSnapshot {
    pub last_sync_at: Option<DateTime<Utc>>,
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub state: String,
    pub next_backoff_ms: u64,
    pub ack_sequence: u64,
    pub events_sent: u64,
    pub bytes_sent: u64,
}

pub struct Store {
    conn: Mutex<Connection>,
    path: PathBuf,
}

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS local_repositories (
    local_repository_id TEXT PRIMARY KEY,
    repository_id TEXT NOT NULL,
    canonical_remote TEXT,
    remote_host TEXT,
    remote_owner TEXT,
    name TEXT NOT NULL,
    common_dir TEXT NOT NULL UNIQUE,
    main_path TEXT NOT NULL,
    has_remote INTEGER NOT NULL DEFAULT 0,
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    removed_at TEXT
);
CREATE TABLE IF NOT EXISTS workspaces (
    workspace_id TEXT PRIMARY KEY,
    local_repository_id TEXT NOT NULL,
    repository_id TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    git_dir TEXT NOT NULL,
    common_dir TEXT NOT NULL,
    is_main INTEGER NOT NULL DEFAULT 0,
    outside_authorized_roots INTEGER NOT NULL DEFAULT 0,
    branch TEXT,
    head_commit TEXT,
    detached INTEGER NOT NULL DEFAULT 0,
    ahead INTEGER,
    behind INTEGER,
    modified_files INTEGER NOT NULL DEFAULT 0,
    staged_files INTEGER NOT NULL DEFAULT 0,
    untracked_files INTEGER NOT NULL DEFAULT 0,
    added_lines INTEGER NOT NULL DEFAULT 0,
    deleted_lines INTEGER NOT NULL DEFAULT 0,
    has_uncommitted_changes INTEGER NOT NULL DEFAULT 0,
    changed_files_json TEXT NOT NULL DEFAULT '[]',
    last_activity_at TEXT,
    discovered_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    removed_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_workspaces_repo ON workspaces(local_repository_id);
CREATE TABLE IF NOT EXISTS sessions (
    session_id TEXT PRIMARY KEY,
    workspace_id TEXT,
    local_repository_id TEXT,
    repository_id TEXT,
    source TEXT NOT NULL,
    objective TEXT,
    current_step TEXT,
    status TEXT NOT NULL,
    latest_summary TEXT,
    blockers_json TEXT NOT NULL DEFAULT '[]',
    related_issue TEXT,
    related_pr TEXT,
    test_status_json TEXT,
    started_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    ended_at TEXT,
    last_reported_at TEXT NOT NULL,
    agent_key TEXT,
    coding_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_sessions_agent ON sessions(agent_key);
CREATE TABLE IF NOT EXISTS coding_projects (
    local_repository_id TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id TEXT NOT NULL UNIQUE,
    event_type TEXT NOT NULL,
    event_json TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    occurred_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    acked_at TEXT,
    workspace_id TEXT,
    session_id TEXT
);
CREATE INDEX IF NOT EXISTS idx_outbox_pending ON outbox(acked_at, id);
CREATE INDEX IF NOT EXISTS idx_outbox_type ON outbox(event_type, acked_at);
CREATE TABLE IF NOT EXISTS sync_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS repo_sharing (
    repository_id TEXT PRIMARY KEY,
    visibility TEXT NOT NULL CHECK (visibility IN ('private', 'team')),
    updated_at TEXT NOT NULL
);
"#;

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn =
            Connection::open(path).with_context(|| format!("open store {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.execute_batch(SCHEMA_V1)?;
        // Additive migration for databases created before coding activity
        // metadata existed (old rows simply have NULL coding_json).
        let has_coding: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('sessions') WHERE name='coding_json'")?
            .exists([])?;
        if !has_coding {
            conn.execute_batch("ALTER TABLE sessions ADD COLUMN coding_json TEXT;")?;
        }
        let _ = restrict_file(path);
        Ok(Store {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- meta -----------------------------------------------------------

    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        let conn = self.lock();
        Ok(conn
            .query_row("SELECT value FROM meta WHERE key=?1", params![key], |r| {
                r.get::<_, String>(0)
            })
            .optional()?)
    }

    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn device_id(&self) -> Result<Uuid> {
        if let Some(raw) = self.meta_get("device_id")? {
            if let Ok(id) = Uuid::parse_str(&raw) {
                return Ok(id);
            }
        }
        let id = Uuid::now_v7();
        self.meta_set("device_id", &id.to_string())?;
        Ok(id)
    }

    pub fn paused(&self) -> bool {
        self.meta_get("paused").ok().flatten().as_deref() == Some("1")
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.meta_set("paused", if paused { "1" } else { "0" })
    }

    pub fn online_since(&self) -> DateTime<Utc> {
        self.meta_get("online_since")
            .ok()
            .flatten()
            .map(|s| parse_ts(&s))
            .unwrap_or_else(Utc::now)
    }

    pub fn set_online_since(&self, at: DateTime<Utc>) -> Result<()> {
        self.meta_set("online_since", &fmt_ts(at))
    }

    /// Allocate the next daemon run generation. The value is persisted and
    /// strictly increasing across restarts; it is also floored by the current
    /// wall-clock millisecond so a corrupt/missing meta value or a restored
    /// older local database cannot regress below a server's stored generation.
    pub fn next_presence_generation(&self) -> Result<u64> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM meta WHERE key='presence_generation'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let stored = raw
            .as_deref()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|v| *v > 0)
            .map(|v| v as u64)
            .unwrap_or(0);
        let now_ms = Utc::now().timestamp_millis().max(1) as u64;
        let max_i64 = i64::MAX as u64;
        let next = stored.saturating_add(1).max(now_ms).clamp(1, max_i64);
        tx.execute(
            "INSERT INTO meta(key, value) VALUES('presence_generation', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![next.to_string()],
        )?;
        tx.commit()?;
        Ok(next)
    }

    /// Drop pending graceful-offline notices left over from a previous daemon
    /// run. A new run has a newer generation and its online heartbeat
    /// supersedes any stale offline notice that was never delivered.
    pub fn purge_pending_offline_notices(&self) -> Result<usize> {
        let conn = self.lock();
        let n = conn.execute(
            "DELETE FROM outbox WHERE acked_at IS NULL AND event_type = 'device.offline'",
            [],
        )?;
        Ok(n)
    }

    // ---- repository sharing ---------------------------------------------

    /// Local sharing visibility for a logical repository (`private` / `team`).
    /// `None` means the default: shared with the team.
    pub fn repo_visibility(&self, repository_id: &str) -> Result<Option<String>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT visibility FROM repo_sharing WHERE repository_id=?1",
                params![repository_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    /// Store a default sharing visibility for a repository only if no explicit
    /// choice exists yet (used when discovery first registers a repository).
    pub fn ensure_repo_visibility(&self, repository_id: &str, visibility: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR IGNORE INTO repo_sharing(repository_id, visibility, updated_at) VALUES(?1,?2,?3)",
            params![repository_id, visibility, fmt_ts(Utc::now())],
        )?;
        Ok(())
    }

    pub fn set_repo_visibility(&self, repository_id: &str, visibility: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO repo_sharing(repository_id, visibility, updated_at) VALUES(?1,?2,?3)
             ON CONFLICT(repository_id) DO UPDATE SET visibility=excluded.visibility, updated_at=excluded.updated_at",
            params![repository_id, visibility, fmt_ts(Utc::now())],
        )?;
        Ok(())
    }

    /// Carry an explicit sharing visibility across a repository identity
    /// migration without overwriting a choice already made for the new id.
    pub fn migrate_repo_visibility(
        &self,
        old_repository_id: &str,
        new_repository_id: &str,
    ) -> Result<()> {
        if old_repository_id == new_repository_id {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let old: Option<String> = tx
            .query_row(
                "SELECT visibility FROM repo_sharing WHERE repository_id=?1",
                params![old_repository_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(visibility) = old {
            tx.execute(
                "INSERT OR IGNORE INTO repo_sharing(repository_id, visibility, updated_at) VALUES(?1,?2,?3)",
                params![new_repository_id, visibility, fmt_ts(Utc::now())],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Drop pending (unacknowledged) outbox events that belong to one
    /// repository — used when a repository is switched to private so nothing
    /// queued earlier ever leaves the device. Returns the number removed.
    pub fn purge_pending_events_for_repository(&self, repository_id: &str) -> Result<usize> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let removed = tx.execute(
            "DELETE FROM outbox WHERE acked_at IS NULL AND json_extract(event_json, '$.repository_id') = ?1",
            params![repository_id],
        )?;
        tx.commit()?;
        Ok(removed)
    }

    // ---- outbox ---------------------------------------------------------

    /// Allocate the next device-level sequence number and store the event.
    /// Lifecycle events are never coalesced.
    pub fn enqueue_event(&self, event: &mut ActivityEvent) -> Result<EnqueueOutcome> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let next: i64 = tx
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key='next_sequence'",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let seq = next + 1;
        tx.execute(
            "INSERT INTO meta(key, value) VALUES('next_sequence', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![seq.to_string()],
        )?;
        event.sequence = seq as u64;
        let event_json = serde_json::to_string(event)?;
        let now = fmt_ts(Utc::now());
        let occurred = fmt_ts(event.occurred_at);
        let coalescable = matches!(
            event.event_type(),
            EventType::GitWorkspaceChanged
                | EventType::WorktreeStateChanged
                | EventType::DeviceHeartbeat
        );
        let mut outcome = EnqueueOutcome::Inserted;
        if coalescable {
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT id FROM outbox WHERE acked_at IS NULL AND attempts = 0 AND event_type = ?1
                     AND COALESCE(workspace_id, '') = COALESCE(?2, '')
                     AND COALESCE(session_id, '') = COALESCE(?3, '')
                     ORDER BY id DESC LIMIT 1",
                    params![
                        event.event_type().as_str(),
                        event.workspace_id,
                        event.session_id
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(row_id) = existing {
                tx.execute(
                    "UPDATE outbox SET event_id=?1, event_json=?2, sequence=?3, occurred_at=?4, created_at=?5 WHERE id=?6",
                    params![event.event_id.to_string(), event_json, seq, occurred, now, row_id],
                )?;
                outcome = EnqueueOutcome::Coalesced;
            }
        }
        if outcome == EnqueueOutcome::Inserted {
            tx.execute(
                "INSERT INTO outbox(event_id, event_type, event_json, sequence, occurred_at, created_at, workspace_id, session_id)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    event.event_id.to_string(),
                    event.event_type().as_str(),
                    event_json,
                    seq,
                    occurred,
                    now,
                    event.workspace_id,
                    event.session_id
                ],
            )?;
        }
        tx.commit()?;
        Ok(outcome)
    }

    pub fn pending_batch(&self, limit: usize) -> Result<Vec<OutboxRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, event_id, event_type, event_json, sequence, occurred_at, attempts, workspace_id, session_id
             FROM outbox WHERE acked_at IS NULL ORDER BY id ASC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(OutboxRow {
                    id: r.get(0)?,
                    event_id: r.get(1)?,
                    event_type: r.get(2)?,
                    event_json: r.get(3)?,
                    sequence: r.get(4)?,
                    occurred_at: r.get(5)?,
                    attempts: r.get(6)?,
                    workspace_id: r.get(7)?,
                    session_id: r.get(8)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn pending_count(&self) -> Result<u64> {
        let conn = self.lock();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM outbox WHERE acked_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }

    pub fn ack_events(&self, event_ids: &[String]) -> Result<usize> {
        if event_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let now = fmt_ts(Utc::now());
        let mut count = 0;
        for id in event_ids {
            count += tx.execute(
                "UPDATE outbox SET acked_at=?1, last_error=NULL WHERE event_id=?2 AND acked_at IS NULL",
                params![now, id],
            )?;
        }
        tx.commit()?;
        Ok(count)
    }

    /// Record a permanent server rejection (dead-letter): the event is marked
    /// acked so it no longer blocks the queue, but the reason is kept.
    pub fn mark_rejected(&self, event_ids: &[String], reason: &str) -> Result<()> {
        if event_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let now = fmt_ts(Utc::now());
        for id in event_ids {
            tx.execute(
                "UPDATE outbox SET acked_at=?1, last_error=?2, attempts=attempts+1 WHERE event_id=?3 AND acked_at IS NULL",
                params![now, format!("rejected: {reason}"), id],
            )?;
        }
        let rejected: i64 = tx
            .query_row(
                "SELECT CAST(COALESCE((SELECT value FROM meta WHERE key='rejected_events'), '0') AS INTEGER)",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        tx.execute(
            "INSERT INTO meta(key, value) VALUES('rejected_events', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![(rejected + event_ids.len() as i64).to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_attempt(&self, event_ids: &[String], error: &str) -> Result<()> {
        if event_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for id in event_ids {
            tx.execute(
                "UPDATE outbox SET attempts=attempts+1, last_error=?1 WHERE event_id=?2 AND acked_at IS NULL",
                params![error, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn outbox_stats(&self) -> Result<OutboxStats> {
        let conn = self.lock();
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM outbox WHERE acked_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        let acked: i64 = conn.query_row(
            "SELECT COUNT(*) FROM outbox WHERE acked_at IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        let oldest: Option<String> = conn
            .query_row(
                "SELECT occurred_at FROM outbox WHERE acked_at IS NULL ORDER BY id ASC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let meta_int = |key: &str| -> u64 {
            conn.query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key=?1",
                params![key],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0) as u64
        };
        Ok(OutboxStats {
            pending: pending as u64,
            acked: acked as u64,
            oldest_pending_at: oldest.map(|s| parse_ts(&s)),
            rejected: meta_int("rejected_events"),
            expired_dropped: meta_int("outbox_expired_dropped"),
            capacity_dropped: meta_int("outbox_capacity_dropped"),
        })
    }

    /// Purge acknowledged rows older than the retention window, drop pending
    /// rows past retention, then enforce the queue capacity limit by dropping
    /// the oldest coalescable rows first. Lifecycle events are only dropped
    /// as a last resort.
    pub fn prune_outbox(&self, retention_days: u64, max_pending: usize) -> Result<PruneReport> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let now = Utc::now();
        let retention_secs = (retention_days as i64).saturating_mul(86_400);
        let cutoff = fmt_ts(now - chrono::Duration::seconds(retention_secs));

        let acked_purged = tx.execute(
            "DELETE FROM outbox WHERE acked_at IS NOT NULL AND acked_at < ?1",
            params![cutoff],
        )?;
        let expired_dropped = tx.execute(
            "DELETE FROM outbox WHERE acked_at IS NULL AND occurred_at < ?1",
            params![cutoff],
        )?;

        let pending: i64 = tx.query_row(
            "SELECT COUNT(*) FROM outbox WHERE acked_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        let mut excess = (pending - max_pending as i64).max(0);
        let mut capacity_dropped = 0usize;
        if excess > 0 {
            // Prefer dropping unsent (attempts = 0) non-lifecycle events from
            // oldest to newest. Lifecycle events are never coalesced away.
            let lifecycle: Vec<&str> = EventType::ALL
                .iter()
                .filter(|t| t.is_lifecycle())
                .map(|t| t.as_str())
                .collect();
            let placeholders: Vec<String> = (0..lifecycle.len())
                .map(|i| format!("?{}", i + 1))
                .collect();
            let sql = format!(
                "SELECT id FROM outbox WHERE acked_at IS NULL AND attempts = 0 AND event_type NOT IN ({})
                 ORDER BY id ASC",
                placeholders.join(",")
            );
            let mut sql_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
            for l in &lifecycle {
                sql_params.push(Box::new(l.to_string()));
            }
            let refs: Vec<&dyn rusqlite::ToSql> = sql_params.iter().map(|b| b.as_ref()).collect();
            let ids: Vec<i64> = tx
                .prepare(&sql)?
                .query_map(refs.as_slice(), |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for id in ids.into_iter().take(excess as usize) {
                let n = tx.execute(
                    "DELETE FROM outbox WHERE id=?1 AND acked_at IS NULL",
                    params![id],
                )?;
                capacity_dropped += n;
                excess -= n as i64;
            }
        }
        if excess > 0 {
            let ids: Vec<i64> = tx
                .prepare("SELECT id FROM outbox WHERE acked_at IS NULL ORDER BY id ASC LIMIT ?1")?
                .query_map(params![excess], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for id in ids {
                let n = tx.execute(
                    "DELETE FROM outbox WHERE id=?1 AND acked_at IS NULL",
                    params![id],
                )?;
                capacity_dropped += n;
            }
        }
        let bump = |key: &str, delta: usize| -> Result<()> {
            if delta == 0 {
                return Ok(());
            }
            let prev: i64 = tx
                .query_row(
                    "SELECT CAST(COALESCE((SELECT value FROM meta WHERE key=?1), '0') AS INTEGER)",
                    params![key],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            tx.execute(
                "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, (prev + delta as i64).to_string()],
            )?;
            Ok(())
        };
        bump("outbox_expired_dropped", expired_dropped)?;
        bump("outbox_capacity_dropped", capacity_dropped)?;
        tx.commit()?;
        Ok(PruneReport {
            acked_purged,
            expired_dropped,
            capacity_dropped,
        })
    }

    // ---- sync state -----------------------------------------------------

    pub fn sync_get(&self, key: &str) -> Result<Option<String>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT value FROM sync_state WHERE key=?1",
                params![key],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    pub fn sync_set(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO sync_state(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn sync_snapshot(&self) -> SyncStateSnapshot {
        let get = |k: &str| self.sync_get(k).ok().flatten();
        SyncStateSnapshot {
            last_sync_at: get("last_sync_at").map(|s| parse_ts(&s)),
            last_attempt_at: get("last_attempt_at").map(|s| parse_ts(&s)),
            last_error: get("last_error"),
            state: get("state").unwrap_or_else(|| "idle".to_string()),
            next_backoff_ms: get("next_backoff_ms")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            ack_sequence: get("ack_sequence")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            events_sent: get("events_sent").and_then(|s| s.parse().ok()).unwrap_or(0),
            bytes_sent: get("bytes_sent").and_then(|s| s.parse().ok()).unwrap_or(0),
        }
    }

    // ---- repositories ---------------------------------------------------

    pub fn find_repository_by_common_dir(&self, common_dir: &str) -> Result<Option<RepositoryRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT local_repository_id, repository_id, canonical_remote, remote_host, remote_owner, name, common_dir, main_path, has_remote, first_seen_at, last_seen_at, removed_at FROM local_repositories WHERE common_dir=?1",
                params![common_dir],
                row_to_repository,
            )
            .optional()?)
    }

    pub fn get_repository(&self, local_repository_id: &str) -> Result<Option<RepositoryRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT local_repository_id, repository_id, canonical_remote, remote_host, remote_owner, name, common_dir, main_path, has_remote, first_seen_at, last_seen_at, removed_at FROM local_repositories WHERE local_repository_id=?1",
                params![local_repository_id],
                row_to_repository,
            )
            .optional()?)
    }

    pub fn upsert_repository(&self, repo: &RepositoryRow) -> Result<bool> {
        let conn = self.lock();
        let existing: Option<String> = conn
            .query_row(
                "SELECT local_repository_id FROM local_repositories WHERE local_repository_id=?1 OR common_dir=?2",
                params![repo.local_repository_id, repo.common_dir],
                |r| r.get(0),
            )
            .optional()?;
        let inserted = existing.is_none();
        conn.execute(
            "INSERT INTO local_repositories(local_repository_id, repository_id, canonical_remote, remote_host, remote_owner, name, common_dir, main_path, has_remote, first_seen_at, last_seen_at, removed_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(local_repository_id) DO UPDATE SET
               repository_id=excluded.repository_id,
               canonical_remote=excluded.canonical_remote,
               remote_host=excluded.remote_host,
               remote_owner=excluded.remote_owner,
               name=excluded.name,
               common_dir=excluded.common_dir,
               main_path=excluded.main_path,
               has_remote=excluded.has_remote,
               last_seen_at=excluded.last_seen_at,
               removed_at=excluded.removed_at",
            params![
                repo.local_repository_id,
                repo.repository_id,
                repo.canonical_remote,
                repo.host,
                repo.owner,
                repo.name,
                repo.common_dir,
                repo.main_path,
                repo.has_remote as i64,
                fmt_ts(repo.first_seen_at),
                fmt_ts(repo.last_seen_at),
                repo.removed_at.map(fmt_ts),
            ],
        )?;
        Ok(inserted)
    }

    pub fn list_repositories(&self, include_removed: bool) -> Result<Vec<RepositoryRow>> {
        let conn = self.lock();
        let sql = if include_removed {
            "SELECT local_repository_id, repository_id, canonical_remote, remote_host, remote_owner, name, common_dir, main_path, has_remote, first_seen_at, last_seen_at, removed_at FROM local_repositories ORDER BY name, local_repository_id"
        } else {
            "SELECT local_repository_id, repository_id, canonical_remote, remote_host, remote_owner, name, common_dir, main_path, has_remote, first_seen_at, last_seen_at, removed_at FROM local_repositories WHERE removed_at IS NULL ORDER BY name, local_repository_id"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt
            .query_map([], row_to_repository)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Resolve a repository selector (name, id, local id or local path) to a
    /// single active repository, rejecting unknown or ambiguous selectors.
    pub fn find_repository(&self, selector: &str) -> Result<RepositoryRow> {
        let selector = selector.trim();
        if selector.is_empty() {
            bail!("repository name or id is required");
        }
        let repos = self.list_repositories(false)?;
        let selector_lower = selector.to_ascii_lowercase();
        let mut matches: Vec<&RepositoryRow> = repos
            .iter()
            .filter(|r| {
                r.local_repository_id == selector
                    || r.repository_id == selector
                    || r.name == selector
                    || r.name.to_ascii_lowercase() == selector_lower
                    || r.main_path == selector
            })
            .collect();
        if matches.is_empty() {
            bail!("no repository matches '{selector}'");
        }
        if matches.len() > 1 {
            let first = matches[0].repository_id.clone();
            if matches.iter().all(|r| r.repository_id == first) {
                matches.truncate(1);
            } else {
                let names: Vec<String> = matches.iter().map(|r| r.name.clone()).collect();
                bail!(
                    "repository selector '{selector}' is ambiguous: {}",
                    names.join(", ")
                );
            }
        }
        Ok(matches[0].clone())
    }

    pub fn mark_repository_removed(
        &self,
        local_repository_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE local_repositories SET removed_at=?1 WHERE local_repository_id=?2 AND removed_at IS NULL",
            params![fmt_ts(at), local_repository_id],
        )?;
        Ok(n > 0)
    }

    // ---- workspaces -----------------------------------------------------

    pub fn find_workspace_by_path(&self, path: &str) -> Result<Option<WorkspaceRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                &format!("{WORKSPACE_SELECT} WHERE path=?1"),
                params![path],
                row_to_workspace,
            )
            .optional()?)
    }

    pub fn get_workspace(&self, workspace_id: &str) -> Result<Option<WorkspaceRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                &format!("{WORKSPACE_SELECT} WHERE workspace_id=?1"),
                params![workspace_id],
                row_to_workspace,
            )
            .optional()?)
    }

    pub fn list_workspaces(&self, include_removed: bool) -> Result<Vec<WorkspaceRow>> {
        let conn = self.lock();
        let sql = if include_removed {
            format!("{WORKSPACE_SELECT} ORDER BY path")
        } else {
            format!("{WORKSPACE_SELECT} WHERE removed_at IS NULL ORDER BY path")
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], row_to_workspace)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn upsert_workspace(&self, ws: &WorkspaceRow) -> Result<bool> {
        let conn = self.lock();
        let existing: Option<String> = conn
            .query_row(
                "SELECT workspace_id FROM workspaces WHERE workspace_id=?1 OR path=?2",
                params![ws.workspace_id, ws.path],
                |r| r.get(0),
            )
            .optional()?;
        let inserted = existing.is_none();
        conn.execute(
            "INSERT INTO workspaces(workspace_id, local_repository_id, repository_id, path, git_dir, common_dir, is_main, outside_authorized_roots,
                branch, head_commit, detached, ahead, behind, modified_files, staged_files, untracked_files, added_lines, deleted_lines,
                has_uncommitted_changes, changed_files_json, last_activity_at, discovered_at, updated_at, removed_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24)
             ON CONFLICT(workspace_id) DO UPDATE SET
               local_repository_id=excluded.local_repository_id,
               repository_id=excluded.repository_id,
               path=excluded.path,
               git_dir=excluded.git_dir,
               common_dir=excluded.common_dir,
               is_main=excluded.is_main,
               outside_authorized_roots=excluded.outside_authorized_roots,
               branch=excluded.branch,
               head_commit=excluded.head_commit,
               detached=excluded.detached,
               ahead=excluded.ahead,
               behind=excluded.behind,
               modified_files=excluded.modified_files,
               staged_files=excluded.staged_files,
               untracked_files=excluded.untracked_files,
               added_lines=excluded.added_lines,
               deleted_lines=excluded.deleted_lines,
               has_uncommitted_changes=excluded.has_uncommitted_changes,
               changed_files_json=excluded.changed_files_json,
               last_activity_at=excluded.last_activity_at,
               updated_at=excluded.updated_at,
               removed_at=excluded.removed_at",
            params![
                ws.workspace_id,
                ws.local_repository_id,
                ws.repository_id,
                ws.path,
                ws.git_dir,
                ws.common_dir,
                ws.is_main as i64,
                ws.outside_authorized_roots as i64,
                ws.state.branch,
                ws.state.head_commit,
                ws.state.detached as i64,
                ws.state.ahead,
                ws.state.behind,
                ws.state.modified_files as i64,
                ws.state.staged_files as i64,
                ws.state.untracked_files as i64,
                ws.state.added_lines as i64,
                ws.state.deleted_lines as i64,
                ws.state.has_uncommitted_changes() as i64,
                serde_json::to_string(&ws.state.changed_files)?,
                ws.last_activity_at.map(fmt_ts),
                fmt_ts(ws.discovered_at),
                fmt_ts(ws.updated_at),
                ws.removed_at.map(fmt_ts),
            ],
        )?;
        Ok(inserted)
    }

    pub fn update_workspace_state(
        &self,
        workspace_id: &str,
        state: &GitState,
        last_activity_at: Option<DateTime<Utc>>,
        updated_at: DateTime<Utc>,
    ) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE workspaces SET branch=?1, head_commit=?2, detached=?3, ahead=?4, behind=?5,
                modified_files=?6, staged_files=?7, untracked_files=?8, added_lines=?9, deleted_lines=?10,
                has_uncommitted_changes=?11, changed_files_json=?12, last_activity_at=?13, updated_at=?14
             WHERE workspace_id=?15",
            params![
                state.branch,
                state.head_commit,
                state.detached as i64,
                state.ahead,
                state.behind,
                state.modified_files as i64,
                state.staged_files as i64,
                state.untracked_files as i64,
                state.added_lines as i64,
                state.deleted_lines as i64,
                state.has_uncommitted_changes() as i64,
                serde_json::to_string(&state.changed_files)?,
                last_activity_at.map(fmt_ts),
                fmt_ts(updated_at),
                workspace_id,
            ],
        )?;
        Ok(())
    }

    pub fn mark_workspace_removed(&self, workspace_id: &str, at: DateTime<Utc>) -> Result<bool> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE workspaces SET removed_at=?1 WHERE workspace_id=?2 AND removed_at IS NULL",
            params![fmt_ts(at), workspace_id],
        )?;
        Ok(n > 0)
    }

    // ---- sessions -------------------------------------------------------

    pub fn save_session(&self, s: &SessionRow) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO sessions(session_id, workspace_id, local_repository_id, repository_id, source, objective, current_step, status,
                latest_summary, blockers_json, related_issue, related_pr, test_status_json, started_at, updated_at, ended_at, last_reported_at, agent_key, coding_json)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)
             ON CONFLICT(session_id) DO UPDATE SET
               workspace_id=excluded.workspace_id,
               local_repository_id=excluded.local_repository_id,
               repository_id=excluded.repository_id,
               source=excluded.source,
               objective=excluded.objective,
               current_step=excluded.current_step,
               status=excluded.status,
               latest_summary=excluded.latest_summary,
               blockers_json=excluded.blockers_json,
               related_issue=excluded.related_issue,
               related_pr=excluded.related_pr,
               test_status_json=excluded.test_status_json,
               started_at=excluded.started_at,
               updated_at=excluded.updated_at,
               ended_at=excluded.ended_at,
               last_reported_at=excluded.last_reported_at,
               agent_key=excluded.agent_key,
               coding_json=excluded.coding_json",
            params![
                s.session_id,
                s.workspace_id,
                s.local_repository_id,
                s.repository_id,
                s.source,
                s.objective,
                s.current_step,
                s.status.as_str(),
                s.latest_summary,
                serde_json::to_string(&s.blockers)?,
                s.related_issue,
                s.related_pr,
                s.test_status.as_ref().map(serde_json::to_string).transpose()?,
                fmt_ts(s.started_at),
                fmt_ts(s.updated_at),
                s.ended_at.map(fmt_ts),
                fmt_ts(s.last_reported_at),
                s.agent_key,
                s.coding.as_ref().map(serde_json::to_string).transpose()?,
            ],
        )?;
        Ok(())
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                &format!("{SESSION_SELECT} WHERE session_id=?1"),
                params![session_id],
                row_to_session,
            )
            .optional()?)
    }

    pub fn list_sessions(&self, include_ended: bool) -> Result<Vec<SessionRow>> {
        let conn = self.lock();
        let sql = if include_ended {
            format!("{SESSION_SELECT} ORDER BY started_at DESC")
        } else {
            format!(
                "{SESSION_SELECT} WHERE status IN ('active','blocked') ORDER BY started_at DESC"
            )
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], row_to_session)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn find_open_session_by_agent_key(&self, agent_key: &str) -> Result<Option<SessionRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                &format!("{SESSION_SELECT} WHERE agent_key=?1 AND status IN ('active','blocked') ORDER BY started_at DESC LIMIT 1"),
                params![agent_key],
                row_to_session,
            )
            .optional()?)
    }

    pub fn latest_open_session_for_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<Option<SessionRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                &format!("{SESSION_SELECT} WHERE workspace_id=?1 AND status IN ('active','blocked') ORDER BY updated_at DESC LIMIT 1"),
                params![workspace_id],
                row_to_session,
            )
            .optional()?)
    }

    /// Find the most recent session bound to a coding-tool agent key,
    /// regardless of whether it is still open. Used to resume a native coding
    /// session without creating a duplicate MyPulse session.
    pub fn find_session_by_agent_key(&self, agent_key: &str) -> Result<Option<SessionRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                &format!("{SESSION_SELECT} WHERE agent_key=?1 ORDER BY started_at DESC LIMIT 1"),
                params![agent_key],
                row_to_session,
            )
            .optional()?)
    }

    /// Per-project coding-activity collection switch (default: enabled).
    ///
    /// Keyed by the stable `local_repository_id` (clone identity) rather than
    /// the logical `repository_id`, so the switch survives remote identity
    /// migrations where only `repository_id` changes.
    pub fn coding_project_enabled(&self, local_repository_id: &str) -> Result<bool> {
        let conn = self.lock();
        let v: Option<i64> = conn
            .query_row(
                "SELECT enabled FROM coding_projects WHERE local_repository_id=?1",
                params![local_repository_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(v.map(|x| x != 0).unwrap_or(true))
    }

    pub fn set_coding_project_enabled(
        &self,
        local_repository_id: &str,
        enabled: bool,
    ) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO coding_projects(local_repository_id, enabled, updated_at) VALUES(?1,?2,?3)
             ON CONFLICT(local_repository_id) DO UPDATE SET enabled=excluded.enabled, updated_at=excluded.updated_at",
            params![local_repository_id, enabled as i64, fmt_ts(Utc::now())],
        )?;
        Ok(())
    }

    pub fn list_coding_project_controls(&self) -> Result<Vec<(String, bool)>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT local_repository_id, enabled FROM coding_projects ORDER BY local_repository_id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn latest_open_session(&self) -> Result<Option<SessionRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                &format!("{SESSION_SELECT} WHERE status IN ('active','blocked') ORDER BY updated_at DESC LIMIT 1"),
                [],
                row_to_session,
            )
            .optional()?)
    }
}

const WORKSPACE_SELECT: &str = "SELECT workspace_id, local_repository_id, repository_id, path, git_dir, common_dir, is_main, outside_authorized_roots, \
    branch, head_commit, detached, ahead, behind, modified_files, staged_files, untracked_files, added_lines, deleted_lines, \
    has_uncommitted_changes, changed_files_json, last_activity_at, discovered_at, updated_at, removed_at FROM workspaces";

const SESSION_SELECT: &str = "SELECT session_id, workspace_id, local_repository_id, repository_id, source, objective, current_step, status, \
    latest_summary, blockers_json, related_issue, related_pr, test_status_json, started_at, updated_at, ended_at, last_reported_at, agent_key, coding_json FROM sessions";

fn row_to_repository(r: &Row<'_>) -> rusqlite::Result<RepositoryRow> {
    let first: String = r.get(9)?;
    let last: String = r.get(10)?;
    let removed: Option<String> = r.get(11)?;
    Ok(RepositoryRow {
        local_repository_id: r.get(0)?,
        repository_id: r.get(1)?,
        canonical_remote: r.get(2)?,
        host: r.get(3)?,
        owner: r.get(4)?,
        name: r.get(5)?,
        common_dir: r.get(6)?,
        main_path: r.get(7)?,
        has_remote: r.get::<_, i64>(8)? != 0,
        first_seen_at: parse_ts(&first),
        last_seen_at: parse_ts(&last),
        removed_at: removed.map(|s| parse_ts(&s)),
    })
}

fn row_to_workspace(r: &Row<'_>) -> rusqlite::Result<WorkspaceRow> {
    let changed_json: String = r.get(19)?;
    let changed_files: Vec<String> = serde_json::from_str(&changed_json).unwrap_or_default();
    let discovered: String = r.get(21)?;
    let updated: String = r.get(22)?;
    let removed: Option<String> = r.get(23)?;
    Ok(WorkspaceRow {
        workspace_id: r.get(0)?,
        local_repository_id: r.get(1)?,
        repository_id: r.get(2)?,
        path: r.get(3)?,
        git_dir: r.get(4)?,
        common_dir: r.get(5)?,
        is_main: r.get::<_, i64>(6)? != 0,
        outside_authorized_roots: r.get::<_, i64>(7)? != 0,
        state: GitState {
            branch: r.get(8)?,
            head_commit: r.get(9)?,
            detached: r.get::<_, i64>(10)? != 0,
            ahead: r.get::<_, Option<i64>>(11)?.map(|v| v as u32),
            behind: r.get::<_, Option<i64>>(12)?.map(|v| v as u32),
            upstream: None,
            modified_files: r.get::<_, i64>(13)? as u32,
            staged_files: r.get::<_, i64>(14)? as u32,
            untracked_files: r.get::<_, i64>(15)? as u32,
            added_lines: r.get::<_, i64>(16)? as u32,
            deleted_lines: r.get::<_, i64>(17)? as u32,
            changed_files,
        },
        last_activity_at: r.get::<_, Option<String>>(20)?.map(|s| parse_ts(&s)),
        discovered_at: parse_ts(&discovered),
        updated_at: parse_ts(&updated),
        removed_at: removed.map(|s| parse_ts(&s)),
    })
}

fn row_to_session(r: &Row<'_>) -> rusqlite::Result<SessionRow> {
    let blockers_json: String = r.get(9)?;
    let blockers: Vec<String> = serde_json::from_str(&blockers_json).unwrap_or_default();
    let test_json: Option<String> = r.get(12)?;
    let test_status: Option<TestStatus> =
        test_json.and_then(|j| serde_json::from_str::<TestStatus>(&j).ok());
    let started: String = r.get(13)?;
    let updated: String = r.get(14)?;
    let ended: Option<String> = r.get(15)?;
    let reported: String = r.get(16)?;
    let status: String = r.get(7)?;
    let coding_json: Option<String> = r.get(18)?;
    Ok(SessionRow {
        session_id: r.get(0)?,
        workspace_id: r.get(1)?,
        local_repository_id: r.get(2)?,
        repository_id: r.get(3)?,
        source: r.get(4)?,
        objective: r.get(5)?,
        current_step: r.get(6)?,
        status: parse_session_status(&status),
        latest_summary: r.get(8)?,
        blockers,
        related_issue: r.get(10)?,
        related_pr: r.get(11)?,
        test_status,
        coding: coding_json.and_then(|j| serde_json::from_str::<CodingSessionMeta>(&j).ok()),
        started_at: parse_ts(&started),
        updated_at: parse_ts(&updated),
        ended_at: ended.map(|s| parse_ts(&s)),
        last_reported_at: parse_ts(&reported),
        agent_key: r.get(17)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mypulse_protocol::events::*;
    use mypulse_protocol::EventContext;

    fn test_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("test.db")).unwrap();
        (dir, store)
    }

    fn heartbeat(device: Uuid, paused: bool) -> ActivityEvent {
        let mut e = ActivityEvent::new(
            device,
            0,
            EventSource::Daemon,
            Utc::now(),
            EventContext::default(),
            EventBody::DeviceHeartbeat(DeviceHeartbeatPayload {
                agent_version: "0.1.0".into(),
                paused,
                pending_events: 0,
                online_since: Utc::now(),
                generation: Some(1),
                heartbeat_interval_seconds: Some(60),
            }),
        );
        e.event_id = Uuid::now_v7();
        e
    }

    fn workspace_event(device: Uuid, ws: &str, modified: u32) -> ActivityEvent {
        ActivityEvent::new(
            device,
            0,
            EventSource::GitWatcher,
            Utc::now(),
            EventContext {
                repository_id: Some("repo_1".into()),
                workspace_id: Some(ws.into()),
                ..Default::default()
            },
            EventBody::GitWorkspaceChanged(GitWorkspaceChangedPayload {
                branch: Some("main".into()),
                detached: false,
                modified_files: modified,
                staged_files: 0,
                untracked_files: 0,
                added_lines: 0,
                deleted_lines: 0,
                has_uncommitted_changes: modified > 0,
                changed_files: vec![],
                last_activity_at: None,
            }),
        )
    }

    #[test]
    fn sequence_is_monotonic_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let device = Uuid::now_v7();
        {
            let store = Store::open(&path).unwrap();
            let mut a = workspace_event(device, "ws1", 1);
            let mut b = workspace_event(device, "ws2", 1);
            store.enqueue_event(&mut a).unwrap();
            store.enqueue_event(&mut b).unwrap();
            assert_eq!(a.sequence, 1);
            assert_eq!(b.sequence, 2);
        }
        let store = Store::open(&path).unwrap();
        let mut c = workspace_event(device, "ws3", 1);
        store.enqueue_event(&mut c).unwrap();
        assert_eq!(c.sequence, 3);
        assert_eq!(store.pending_count().unwrap(), 3);
    }

    #[test]
    fn coalesces_only_unsent_workspace_events() {
        let (_dir, store) = test_store();
        let device = Uuid::now_v7();
        let mut a = workspace_event(device, "ws1", 1);
        store.enqueue_event(&mut a).unwrap();
        let mut b = workspace_event(device, "ws1", 5);
        let outcome = store.enqueue_event(&mut b).unwrap();
        assert_eq!(outcome, EnqueueOutcome::Coalesced);
        assert_eq!(store.pending_count().unwrap(), 1);
        let batch = store.pending_batch(10).unwrap();
        assert_eq!(batch.len(), 1);
        assert!(batch[0].event_json.contains("\"modified_files\":5"));
        assert_eq!(batch[0].sequence, 2);

        // Once attempted, the row is never coalesced.
        store
            .record_attempt(&[b.event_id.to_string()], "network")
            .unwrap();
        let mut c = workspace_event(device, "ws1", 9);
        assert_eq!(
            store.enqueue_event(&mut c).unwrap(),
            EnqueueOutcome::Inserted
        );
        assert_eq!(store.pending_count().unwrap(), 2);
    }

    #[test]
    fn coalesces_heartbeats_and_keeps_lifecycle_events() {
        let (_dir, store) = test_store();
        let device = Uuid::now_v7();
        let mut h1 = heartbeat(device, false);
        let mut h2 = heartbeat(device, false);
        store.enqueue_event(&mut h1).unwrap();
        store.enqueue_event(&mut h2).unwrap();
        assert_eq!(store.pending_count().unwrap(), 1);

        let mut s1 = ActivityEvent::new(
            device,
            0,
            EventSource::SessionCli,
            Utc::now(),
            EventContext {
                session_id: Some("s1".into()),
                ..Default::default()
            },
            EventBody::SessionBlocked(SessionPayload {
                source: EventSource::SessionCli,
                objective: None,
                current_step: None,
                status: Some(SessionStatus::Blocked),
                latest_summary: None,
                blockers: Some(vec!["waiting".into()]),
                related_issue: None,
                related_pr: None,
                coding: None,
                updated_at: None,
                ended_at: None,
            }),
        );
        let mut s2 = ActivityEvent::new(
            device,
            0,
            EventSource::SessionCli,
            Utc::now(),
            EventContext {
                session_id: Some("s1".into()),
                ..Default::default()
            },
            EventBody::SessionBlocked(SessionPayload {
                source: EventSource::SessionCli,
                objective: None,
                current_step: None,
                status: Some(SessionStatus::Blocked),
                latest_summary: None,
                blockers: Some(vec!["still".into()]),
                related_issue: None,
                related_pr: None,
                coding: None,
                updated_at: None,
                ended_at: None,
            }),
        );
        store.enqueue_event(&mut s1).unwrap();
        store.enqueue_event(&mut s2).unwrap();
        assert_eq!(store.pending_count().unwrap(), 3);
    }

    #[test]
    fn ack_and_prune_respect_retention_and_capacity() {
        let (_dir, store) = test_store();
        let device = Uuid::now_v7();
        let mut ev = workspace_event(device, "ws1", 1);
        store.enqueue_event(&mut ev).unwrap();
        store.ack_events(&[ev.event_id.to_string()]).unwrap();
        assert_eq!(store.pending_count().unwrap(), 0);
        assert_eq!(store.outbox_stats().unwrap().acked, 1);

        // Insert many pending workspace events for distinct workspaces.
        for i in 0..10 {
            let mut e = workspace_event(device, &format!("ws{i}"), 1);
            store.enqueue_event(&mut e).unwrap();
        }
        assert_eq!(store.pending_count().unwrap(), 10);
        let report = store.prune_outbox(7, 4).unwrap();
        assert_eq!(report.capacity_dropped, 6);
        assert_eq!(store.pending_count().unwrap(), 4);
        // Acked row is retained (not older than retention).
        assert_eq!(store.outbox_stats().unwrap().acked, 1);
    }

    #[test]
    fn prune_keeps_lifecycle_over_churn() {
        let (_dir, store) = test_store();
        let device = Uuid::now_v7();
        let mut started = ActivityEvent::new(
            device,
            0,
            EventSource::SessionCli,
            Utc::now(),
            EventContext {
                session_id: Some("sess".into()),
                ..Default::default()
            },
            EventBody::SessionStarted(SessionPayload {
                source: EventSource::SessionCli,
                objective: Some("x".into()),
                current_step: None,
                status: Some(SessionStatus::Active),
                latest_summary: None,
                blockers: None,
                related_issue: None,
                related_pr: None,
                coding: None,
                updated_at: None,
                ended_at: None,
            }),
        );
        store.enqueue_event(&mut started).unwrap();
        for i in 0..5 {
            let mut e = workspace_event(device, &format!("ws{i}"), 1);
            store.enqueue_event(&mut e).unwrap();
        }
        let report = store.prune_outbox(7, 2).unwrap();
        assert_eq!(report.capacity_dropped, 4);
        let batch = store.pending_batch(10).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].event_type, "session.started");
    }

    #[test]
    fn repository_and_workspace_registry_roundtrip() {
        let (_dir, store) = test_store();
        let now = now_micros();
        let repo = RepositoryRow {
            local_repository_id: "lr1".into(),
            repository_id: "repo_x".into(),
            canonical_remote: Some("github.com/o/r".into()),
            host: Some("github.com".into()),
            owner: Some("o".into()),
            name: "r".into(),
            common_dir: "/tmp/r/.git".into(),
            main_path: "/tmp/r".into(),
            has_remote: true,
            first_seen_at: now,
            last_seen_at: now,
            removed_at: None,
        };
        assert!(store.upsert_repository(&repo).unwrap());
        assert!(!store.upsert_repository(&repo).unwrap());
        assert_eq!(
            store
                .find_repository_by_common_dir("/tmp/r/.git")
                .unwrap()
                .unwrap()
                .repository_id,
            "repo_x"
        );
        let ws = WorkspaceRow {
            workspace_id: "ws1".into(),
            local_repository_id: "lr1".into(),
            repository_id: "repo_x".into(),
            path: "/tmp/r".into(),
            git_dir: "/tmp/r/.git".into(),
            common_dir: "/tmp/r/.git".into(),
            is_main: true,
            outside_authorized_roots: false,
            state: GitState {
                branch: Some("main".into()),
                modified_files: 2,
                changed_files: vec!["a.rs".into()],
                ..Default::default()
            },
            last_activity_at: Some(now),
            discovered_at: now,
            updated_at: now,
            removed_at: None,
        };
        assert!(store.upsert_workspace(&ws).unwrap());
        let got = store.get_workspace("ws1").unwrap().unwrap();
        assert_eq!(got.state.changed_files, vec!["a.rs"]);
        assert!(got.discovered_at == now);
        store.mark_workspace_removed("ws1", now).unwrap();
        assert!(store.list_workspaces(false).unwrap().is_empty());
        assert_eq!(store.list_workspaces(true).unwrap().len(), 1);
    }

    /// Storage serializes timestamps at microsecond precision (`fmt_ts`), so
    /// normalize the clock reading before a roundtrip equality check —
    /// `Utc::now()` has nanosecond resolution on Linux and would never match.
    fn now_micros() -> DateTime<Utc> {
        parse_ts(&fmt_ts(Utc::now()))
    }

    #[test]
    fn session_roundtrip() {
        let (_dir, store) = test_store();
        let now = now_micros();
        let s = SessionRow {
            session_id: "s1".into(),
            workspace_id: Some("ws1".into()),
            local_repository_id: Some("lr1".into()),
            repository_id: Some("repo_x".into()),
            source: "claude-code".into(),
            objective: Some("obj".into()),
            current_step: Some("step".into()),
            status: SessionStatus::Active,
            latest_summary: None,
            blockers: vec![],
            related_issue: Some("#1".into()),
            related_pr: None,
            test_status: Some(TestStatus {
                outcome: TestOutcome::Passed,
                framework: Some("cargo".into()),
                passed: Some(3),
                failed: Some(0),
                skipped: None,
                duration_ms: Some(100),
                summary: None,
                reported_at: now,
            }),
            coding: None,
            started_at: now,
            updated_at: now,
            ended_at: None,
            last_reported_at: now,
            agent_key: Some("claude-code:abc".into()),
        };
        store.save_session(&s).unwrap();
        let got = store.get_session("s1").unwrap().unwrap();
        assert_eq!(got, s);
        assert_eq!(
            store
                .find_open_session_by_agent_key("claude-code:abc")
                .unwrap()
                .unwrap()
                .session_id,
            "s1"
        );
        assert_eq!(
            store
                .latest_open_session_for_workspace("ws1")
                .unwrap()
                .unwrap()
                .session_id,
            "s1"
        );
        let ws = got.to_work_session();
        assert_eq!(ws.session_id, "s1");
        assert_eq!(ws.test_status.unwrap().passed, Some(3));
    }
    #[test]
    fn presence_generation_is_monotonic_and_recovers_from_corruption() {
        let (_dir, store) = test_store();
        let first = store.next_presence_generation().unwrap();
        let second = store.next_presence_generation().unwrap();
        assert!(second > first);
        // A regressed/old value (e.g. restored backup) still advances above
        // the current wall-clock floor instead of going backwards.
        store.meta_set("presence_generation", "5").unwrap();
        let restored = store.next_presence_generation().unwrap();
        assert!(restored > 1_600_000_000_000, "generation={restored}");
        // Corrupt/overflow values must recover to a valid increasing value.
        store
            .meta_set("presence_generation", "not-a-number")
            .unwrap();
        let corrupt = store.next_presence_generation().unwrap();
        assert!(corrupt > 1_600_000_000_000, "generation={corrupt}");
        store
            .meta_set("presence_generation", "999999999999999999999999")
            .unwrap();
        let huge = store.next_presence_generation().unwrap();
        assert!(huge > 1_600_000_000_000 && huge <= i64::MAX as u64);
    }
}
