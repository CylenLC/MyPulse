//! SQLite storage and versioned migrations for the reference server.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result};
use rusqlite::Connection;

pub struct Db {
    conn: Mutex<Connection>,
    path: PathBuf,
}

const MIGRATION_V1: &str = r#"
CREATE TABLE members (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    handle TEXT NOT NULL UNIQUE,
    github_login TEXT UNIQUE,
    avatar_url TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE enrollment_tokens (
    token_hash TEXT PRIMARY KEY,
    member_id TEXT NOT NULL,
    label TEXT,
    created_at TEXT NOT NULL,
    consumed_at TEXT
);
CREATE TABLE devices (
    device_id TEXT PRIMARY KEY,
    member_id TEXT NOT NULL,
    name TEXT NOT NULL,
    os TEXT NOT NULL,
    arch TEXT NOT NULL,
    agent_version TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    last_seen_at TEXT,
    last_sequence INTEGER NOT NULL DEFAULT 0,
    paused INTEGER NOT NULL DEFAULT 0,
    pending_events INTEGER,
    online_since TEXT,
    revoked_at TEXT
);
CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id TEXT UNIQUE NOT NULL,
    member_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    device_sequence INTEGER NOT NULL,
    occurred_at TEXT NOT NULL,
    occurred_us INTEGER NOT NULL,
    received_at TEXT NOT NULL,
    repository_id TEXT,
    local_repository_id TEXT,
    workspace_id TEXT,
    session_id TEXT,
    source TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    UNIQUE(device_id, device_sequence)
);
CREATE INDEX idx_events_type ON events(event_type, seq);
CREATE INDEX idx_events_repo ON events(repository_id, seq);
CREATE TABLE repositories (
    repository_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    canonical_remote TEXT,
    host TEXT,
    owner TEXT,
    has_remote INTEGER NOT NULL DEFAULT 0,
    first_seen_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE repo_local (
    device_id TEXT NOT NULL,
    local_repository_id TEXT NOT NULL,
    repository_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(device_id, local_repository_id)
);
CREATE TABLE workspaces (
    workspace_id TEXT PRIMARY KEY,
    repository_id TEXT NOT NULL,
    local_repository_id TEXT,
    member_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    is_main INTEGER NOT NULL DEFAULT 0,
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
    test_status_json TEXT,
    last_activity_at TEXT,
    updated_at TEXT NOT NULL,
    last_occurred_us INTEGER NOT NULL DEFAULT 0,
    last_sequence INTEGER NOT NULL DEFAULT 0,
    active INTEGER NOT NULL DEFAULT 1,
    outside_authorized_roots INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_workspaces_repo ON workspaces(repository_id, active);
CREATE INDEX idx_workspaces_device ON workspaces(device_id);
CREATE TABLE sessions (
    session_id TEXT PRIMARY KEY,
    workspace_id TEXT,
    repository_id TEXT,
    member_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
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
    last_occurred_us INTEGER NOT NULL DEFAULT 0,
    last_sequence INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_sessions_member ON sessions(member_id, status);
CREATE TABLE project_acl (
    repository_id TEXT PRIMARY KEY,
    restricted INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);
CREATE TABLE project_access (
    repository_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    granted_at TEXT NOT NULL,
    PRIMARY KEY(repository_id, member_id)
);
CREATE TABLE github_deliveries (
    delivery_id TEXT PRIMARY KEY,
    event TEXT NOT NULL,
    received_at TEXT NOT NULL
);
CREATE TABLE github_issues (
    repository_id TEXT NOT NULL,
    number INTEGER NOT NULL,
    title TEXT NOT NULL,
    state TEXT NOT NULL,
    url TEXT,
    author_login TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(repository_id, number)
);
CREATE TABLE github_pulls (
    repository_id TEXT NOT NULL,
    number INTEGER NOT NULL,
    title TEXT NOT NULL,
    state TEXT NOT NULL,
    draft INTEGER NOT NULL DEFAULT 0,
    head_ref TEXT,
    base_ref TEXT,
    merged INTEGER NOT NULL DEFAULT 0,
    url TEXT,
    author_login TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(repository_id, number)
);
CREATE TABLE github_ci (
    repository_id TEXT PRIMARY KEY,
    status TEXT NOT NULL,
    conclusion TEXT,
    name TEXT,
    url TEXT,
    updated_at TEXT NOT NULL
);
CREATE TABLE activity (
    cursor INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    event_id TEXT,
    member_id TEXT,
    repository_id TEXT,
    workspace_id TEXT,
    session_id TEXT,
    event_type TEXT NOT NULL,
    source TEXT,
    summary TEXT NOT NULL,
    detail_json TEXT NOT NULL DEFAULT '{}',
    occurred_at TEXT NOT NULL,
    occurred_us INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX idx_activity_occurred ON activity(occurred_us, cursor);
CREATE TABLE stream_log (
    cursor INTEGER PRIMARY KEY AUTOINCREMENT,
    member_id TEXT,
    repository_id TEXT,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#;

/// v2: repository sharing visibility. `private` repositories are visible only
/// to their owner (`owner_member_id`) and admins; `team` repositories remain
/// visible to every member. Existing repositories default to `team` so the
/// migration is behaviour-preserving.
const MIGRATION_V2: &str = r#"
ALTER TABLE repositories ADD COLUMN owner_member_id TEXT;
ALTER TABLE repositories ADD COLUMN visibility TEXT NOT NULL DEFAULT 'team'
    CHECK (visibility IN ('private', 'team'));
ALTER TABLE repositories ADD COLUMN shared_at TEXT;
UPDATE repositories SET owner_member_id = (
    SELECT rl.member_id FROM repo_local rl
    WHERE rl.repository_id = repositories.repository_id
    ORDER BY rl.updated_at ASC, rl.device_id ASC
    LIMIT 1
) WHERE owner_member_id IS NULL;
"#;

/// v3: human sign-in via GitHub OAuth — browser sessions, OAuth state and
/// one-time desktop login codes. Only token hashes are stored.
const MIGRATION_V3: &str = r#"
CREATE TABLE auth_sessions (
    session_hash TEXT PRIMARY KEY,
    member_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    last_seen_at TEXT
);
CREATE INDEX idx_auth_sessions_member ON auth_sessions(member_id);
CREATE TABLE oauth_states (
    state TEXT PRIMARY KEY,
    redirect_uri TEXT,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    consumed_at TEXT
);
CREATE TABLE login_codes (
    code_hash TEXT PRIMARY KEY,
    member_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    consumed_at TEXT
);
"#;

/// v4: AI progress summaries uploaded by clients as `summary.generated`
/// events (already scrubbed on the device; no API keys are stored server-side).
const MIGRATION_V4: &str = r#"
CREATE TABLE summaries (
    summary_id TEXT PRIMARY KEY,
    event_id TEXT,
    member_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    repository_id TEXT,
    workspace_id TEXT,
    session_id TEXT,
    scope TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    text TEXT NOT NULL,
    period_start TEXT,
    period_end TEXT,
    source_event_ids_json TEXT NOT NULL DEFAULT '[]',
    occurred_at TEXT NOT NULL,
    occurred_us INTEGER NOT NULL,
    received_at TEXT NOT NULL
);
CREATE INDEX idx_summaries_repo ON summaries(repository_id, occurred_us);
CREATE INDEX idx_summaries_member ON summaries(member_id, occurred_us);
"#;

/// v5: repository lifecycle/identity migrations and device presence state.
/// Additive only: existing rows keep working with defaults (`active`,
/// zero presence generation, legacy heartbeat fallback).
const MIGRATION_V5: &str = r#"
ALTER TABLE repositories ADD COLUMN lifecycle TEXT NOT NULL DEFAULT 'active'
    CHECK (lifecycle IN ('active', 'historical', 'orphan'));
ALTER TABLE repositories ADD COLUMN merged_into TEXT;
ALTER TABLE repo_local ADD COLUMN updated_us INTEGER NOT NULL DEFAULT 0;
ALTER TABLE repo_local ADD COLUMN updated_sequence INTEGER NOT NULL DEFAULT 0;
ALTER TABLE devices ADD COLUMN presence_generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE devices ADD COLUMN presence_state TEXT;
ALTER TABLE devices ADD COLUMN presence_heartbeat_at TEXT;
ALTER TABLE devices ADD COLUMN presence_event_us INTEGER NOT NULL DEFAULT 0;
ALTER TABLE devices ADD COLUMN presence_sequence INTEGER NOT NULL DEFAULT 0;
ALTER TABLE devices ADD COLUMN heartbeat_interval_seconds INTEGER;

-- Backfill lifecycle for pre-v5 rows: repositories with no active workspace
-- but durable local history become historical (and are hidden from the
-- current project list), completely unreferenced rows become orphan. Rows
-- with GitHub-only data stay active. Existing active workspaces stay active.
UPDATE repositories SET lifecycle = 'historical'
WHERE lifecycle = 'active'
  AND NOT EXISTS (
      SELECT 1 FROM workspaces w
      WHERE w.repository_id = repositories.repository_id AND w.active = 1
  )
  AND NOT EXISTS (SELECT 1 FROM github_issues g WHERE g.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM github_pulls g WHERE g.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM github_ci g WHERE g.repository_id = repositories.repository_id)
  AND (
      EXISTS (SELECT 1 FROM workspaces w WHERE w.repository_id = repositories.repository_id)
      OR EXISTS (SELECT 1 FROM events e WHERE e.repository_id = repositories.repository_id)
      OR EXISTS (SELECT 1 FROM activity a WHERE a.repository_id = repositories.repository_id)
      OR EXISTS (SELECT 1 FROM sessions s WHERE s.repository_id = repositories.repository_id)
      OR EXISTS (SELECT 1 FROM summaries s WHERE s.repository_id = repositories.repository_id)
      OR EXISTS (SELECT 1 FROM repo_local rl WHERE rl.repository_id = repositories.repository_id)
  );

UPDATE repositories SET lifecycle = 'orphan'
WHERE lifecycle = 'active'
  AND NOT EXISTS (SELECT 1 FROM workspaces w WHERE w.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM events e WHERE e.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM activity a WHERE a.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM summaries s WHERE s.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM repo_local rl WHERE rl.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM github_issues g WHERE g.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM github_pulls g WHERE g.repository_id = repositories.repository_id)
  AND NOT EXISTS (SELECT 1 FROM github_ci g WHERE g.repository_id = repositories.repository_id);
"#;

/// v6: additive AI coding activity metadata on sessions (JSON, nullable).
const MIGRATION_V6: &str = r#"
ALTER TABLE sessions ADD COLUMN coding_json TEXT;
"#;

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create database directory {}", parent.display()))?;
        }
        let mut conn = Connection::open(path)
            .with_context(|| format!("open server database {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Db {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);",
    )?;
    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let migrations: [(i64, &str); 6] = [
        (1, MIGRATION_V1),
        (2, MIGRATION_V2),
        (3, MIGRATION_V3),
        (4, MIGRATION_V4),
        (5, MIGRATION_V5),
        (6, MIGRATION_V6),
    ];
    for (version, sql) in migrations {
        if current >= version {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES(?1, ?2)",
            rusqlite::params![version, crate::projection::fmt_ts(chrono::Utc::now())],
        )?;
        tx.commit()?;
    }
    Ok(())
}

/// Insert a helper row for tests: raw connection access is intentionally
/// limited to the crate.
pub fn open_in_memory_for_tests() -> Result<Db> {
    let conn = Connection::open_in_memory()?;
    // Use a temp file instead: WAL is not available for in-memory DBs and the
    // server always runs against a file.
    drop(conn);
    let tmp = std::env::temp_dir().join(format!("mypulse-test-{}.db", uuid::Uuid::new_v4()));
    Db::open(&tmp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "mypulse-migration-{tag}-{}.db",
            uuid::Uuid::new_v4()
        ))
    }

    #[test]
    fn fresh_db_applies_all_migrations() {
        let path = temp_db_path("fresh");
        let db = Db::open(&path).unwrap();
        let conn = db.lock();
        let version: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(version, 6);
        let cols: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('repositories')")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for col in ["owner_member_id", "visibility", "shared_at"] {
            assert!(cols.iter().any(|c| c == col), "missing {col}");
        }
        for table in ["auth_sessions", "oauth_states", "login_codes", "summaries"] {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    rusqlite::params![table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(exists, 1, "missing table {table}");
        }
        drop(conn);
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn v1_db_upgrades_and_backfills_owner() {
        let path = temp_db_path("upgrade");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);",
            )
            .unwrap();
            conn.execute_batch(MIGRATION_V1).unwrap();
            conn.execute(
                "INSERT INTO schema_migrations(version, applied_at) VALUES(1, '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO repositories(repository_id, name, has_remote, first_seen_at, updated_at)
                 VALUES('repo_a', 'alpha', 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO repositories(repository_id, name, has_remote, first_seen_at, updated_at)
                 VALUES('repo_b', 'beta', 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
            // Two members reported repo_a; the earlier reporter becomes owner.
            conn.execute_batch(
                "INSERT INTO repo_local(device_id, local_repository_id, repository_id, member_id, updated_at)
                 VALUES('dev_b', 'lr1', 'repo_a', 'mem_bob', '2026-01-02T00:00:00Z'),
                       ('dev_a', 'lr2', 'repo_a', 'mem_alice', '2026-01-01T00:00:00Z');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        {
            let conn = db.lock();
            let version: i64 = conn
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(version, 6);
            let rows: Vec<(String, Option<String>, String)> = conn
                .prepare("SELECT repository_id, owner_member_id, visibility FROM repositories ORDER BY repository_id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert_eq!(
                rows,
                vec![
                    ("repo_a".into(), Some("mem_alice".into()), "team".into()),
                    ("repo_b".into(), None, "team".into()),
                ]
            );
        }
        drop(db);
        // Re-opening an already migrated database is a no-op.
        let db = Db::open(&path).unwrap();
        let versions: i64 = db
            .lock()
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(versions, 6);
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn v4_db_upgrades_backfills_lifecycle_and_presence_defaults() {
        let path = temp_db_path("v4-upgrade");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);",
            )
            .unwrap();
            for sql in [MIGRATION_V1, MIGRATION_V2, MIGRATION_V3, MIGRATION_V4] {
                conn.execute_batch(sql).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO schema_migrations(version, applied_at) VALUES
                    (1,'2026-01-01T00:00:00Z'),(2,'2026-01-01T00:00:00Z'),
                    (3,'2026-01-01T00:00:00Z'),(4,'2026-01-01T00:00:00Z');
                 INSERT INTO members(id,name,handle,created_at) VALUES('mem_1','Alice','alice','2026-01-01T00:00:00Z');
                 INSERT INTO devices(device_id,member_id,name,os,arch,agent_version,token_hash,created_at,last_seen_at)
                    VALUES('dev_1','mem_1','dev','macos','aarch64','0.1.0','hash_1','2026-01-01T00:00:00Z','2026-01-02T00:00:00Z');
                 INSERT INTO repositories(repository_id,name,canonical_remote,host,owner,has_remote,first_seen_at,updated_at,owner_member_id,visibility)
                    VALUES
                    ('repo_active','active-repo','github.com/acme/active','github.com','acme',1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','mem_1','team'),
                    ('repo_ghost','old-name','github.com/acme/old-name','github.com','acme',1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','mem_1','private'),
                    ('repo_orphan','orphan-repo',NULL,NULL,NULL,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z',NULL,'team'),
                    ('repo_github','gh-only','github.com/acme/gh-only','github.com','acme',1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','mem_1','team');
                 INSERT INTO workspaces(workspace_id,repository_id,local_repository_id,member_id,device_id,branch,updated_at,last_occurred_us,last_sequence,active)
                    VALUES('ws_active','repo_active','lr_1','mem_1','dev_1','main','2026-01-01T00:00:00Z',1,1,1);
                 INSERT INTO events(event_id,member_id,device_id,event_type,device_sequence,occurred_at,occurred_us,received_at,repository_id,source,payload_json)
                    VALUES('ev_ghost','mem_1','dev_1','repository.discovered',1,'2026-01-01T00:00:00Z',1,'2026-01-01T00:00:00Z','repo_ghost','repository-discovery','{}');
                 INSERT INTO repo_local(device_id,local_repository_id,repository_id,member_id,updated_at)
                    VALUES('dev_1','lr_ghost','repo_ghost','mem_1','2026-01-01T00:00:00Z');
                 INSERT INTO github_issues(repository_id,number,title,state,updated_at)
                    VALUES('repo_github',1,'Issue','open','2026-01-01T00:00:00Z');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        {
            let conn = db.lock();
            let version: i64 = conn
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(version, 6);
            let lifecycles: Vec<(String, String)> = conn
                .prepare("SELECT repository_id, lifecycle FROM repositories ORDER BY repository_id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert_eq!(
                lifecycles,
                vec![
                    ("repo_active".into(), "active".into()),
                    ("repo_ghost".into(), "historical".into()),
                    ("repo_github".into(), "active".into()),
                    ("repo_orphan".into(), "orphan".into()),
                ]
            );
            let device: (i64, Option<String>, Option<i64>) = conn
                .query_row(
                    "SELECT presence_generation, presence_state, heartbeat_interval_seconds
                     FROM devices WHERE device_id='dev_1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(device, (0, None, None));
        }
        drop(db);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    /// A real v5 database (as produced by a server running line A's binary)
    /// must upgrade to v6 additively: coding_json is appended, existing
    /// lifecycle / presence / session rows survive untouched, and re-opening
    /// is a no-op.
    #[test]
    fn v5_db_upgrades_to_v6_preserving_lifecycle_presence_and_sessions() {
        let path = temp_db_path("v5-to-v6");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);",
            )
            .unwrap();
            for sql in [
                MIGRATION_V1,
                MIGRATION_V2,
                MIGRATION_V3,
                MIGRATION_V4,
                MIGRATION_V5,
            ] {
                conn.execute_batch(sql).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO schema_migrations(version, applied_at) VALUES
                    (1,'2026-01-01T00:00:00Z'),(2,'2026-01-01T00:00:00Z'),
                    (3,'2026-01-01T00:00:00Z'),(4,'2026-01-01T00:00:00Z'),
                    (5,'2026-01-01T00:00:00Z');
                 INSERT INTO members(id,name,handle,created_at) VALUES('mem_1','Alice','alice','2026-01-01T00:00:00Z');
                 INSERT INTO devices(device_id,member_id,name,os,arch,agent_version,token_hash,created_at,last_seen_at,
                        presence_generation,presence_state,presence_heartbeat_at,heartbeat_interval_seconds)
                    VALUES('dev_1','mem_1','dev','macos','aarch64','0.1.0','hash_1','2026-01-01T00:00:00Z','2026-01-02T00:00:00Z',
                        3,'online','2026-01-02T00:00:00Z',15);
                 INSERT INTO repositories(repository_id,name,canonical_remote,host,owner,has_remote,first_seen_at,updated_at,owner_member_id,visibility,lifecycle)
                    VALUES('repo_x','x','github.com/acme/x','github.com','acme',1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','mem_1','private','active');
                 INSERT INTO workspaces(workspace_id,repository_id,local_repository_id,member_id,device_id,branch,updated_at,last_occurred_us,last_sequence,active)
                    VALUES('ws_x','repo_x','lr_x','mem_1','dev_1','main','2026-01-01T00:00:00Z',1,1,1);
                 INSERT INTO sessions(session_id,workspace_id,repository_id,member_id,device_id,source,objective,status,
                        started_at,updated_at,last_occurred_us,last_sequence)
                    VALUES('sess_x','ws_x','repo_x','mem_1','dev_1','session-cli','refactor auth','active',
                        '2026-01-01T00:00:00Z','2026-01-01T01:00:00Z',10,3);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        {
            let conn = db.lock();
            let version: i64 = conn
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(version, 6);
            // coding_json appended, NULL for pre-existing rows.
            let coding_col: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name='coding_json'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(coding_col, 1);
            let (coding_json, objective): (Option<String>, String) = conn
                .query_row(
                    "SELECT coding_json, objective FROM sessions WHERE session_id='sess_x'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(coding_json, None);
            assert_eq!(objective, "refactor auth");
            // A v6 server can write coding metadata into the new column.
            conn.execute(
                "UPDATE sessions SET coding_json=?1 WHERE session_id='sess_x'",
                rusqlite::params![r#"{"tool":"claude-code","activity_state":"active","state_evidence":"observed"}"#],
            )
            .unwrap();
            // Lifecycle and presence state from v5 survive untouched.
            let lifecycle: String = conn
                .query_row(
                    "SELECT lifecycle FROM repositories WHERE repository_id='repo_x'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(lifecycle, "active");
            let device: (i64, Option<String>, Option<i64>) = conn
                .query_row(
                    "SELECT presence_generation, presence_state, heartbeat_interval_seconds
                     FROM devices WHERE device_id='dev_1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(device, (3, Some("online".into()), Some(15)));
        }
        drop(db);
        // Re-opening an already migrated v6 database is a no-op.
        let db = Db::open(&path).unwrap();
        let (rows, version): (i64, i64) = db
            .lock()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM schema_migrations), (SELECT MAX(version) FROM schema_migrations)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((rows, version), (6, 6));
        drop(db);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
}
