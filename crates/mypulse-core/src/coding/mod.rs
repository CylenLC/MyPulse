//! AI coding activity perception: lightweight, extensible activity providers
//! for Claude Code, Codex and generic Git/file activity.
//!
//! Design principles:
//! - Only work-activity **metadata** is observed. Prompts, assistant replies,
//!   source code, diffs, tool inputs/outputs, command lines, environment
//!   variables and credentials are never read, stored or uploaded.
//! - Official tool hooks are the preferred, observed source. When hooks are not
//!   available, low-intrusion local metadata observers provide inferred
//!   evidence and are labelled as such.
//! - Observations are correlated into the existing work-session registry
//!   (one row per native tool session) and emitted through the existing
//!   outbox/privacy/sync pipeline only when something actually changed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use mypulse_protocol::events::{EventBody, EventSource, SessionPayload, SessionStatus};
use mypulse_protocol::models::{
    CodingActivityState, CodingSessionMeta, CodingTool, Confidence, StateEvidence, WorkSession,
};
use mypulse_protocol::EventContext;
use serde_json::{json, Value};
use tracing::warn;

use crate::adapters::AdapterInput;
use crate::config::{AppConfig, CodingConfig, HOME_SCAN_SKIP_DIRS};
use crate::discovery::is_under;
use crate::privacy::scrub_text;
use crate::runtime::WorkspaceRuntime;
use crate::storage::{parse_source, SessionRow, WorkspaceRow};

pub mod claude_code;
pub mod codex;
pub mod hooks;
pub mod summary;

pub use summary::{build_activity_summary, changed_file_count};

/// Names accepted by the CLI and stored in configuration.
pub const PROVIDER_CLAUDE_CODE: &str = "claude-code";
pub const PROVIDER_CODEX: &str = "codex";
pub const PROVIDER_GIT_FILES: &str = "git-files";
pub const PROVIDER_NAMES: [&str; 3] = [PROVIDER_CLAUDE_CODE, PROVIDER_CODEX, PROVIDER_GIT_FILES];

pub fn provider_name_for_tool(tool: CodingTool) -> &'static str {
    match tool {
        CodingTool::ClaudeCode => PROVIDER_CLAUDE_CODE,
        CodingTool::Codex => PROVIDER_CODEX,
    }
}

pub fn provider_name_valid(name: &str) -> bool {
    PROVIDER_NAMES.contains(&name)
}

/// Resolve the Claude Code configuration directory (hooks, session registry).
pub fn claude_config_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))
        .unwrap_or_else(|| PathBuf::from(".claude"))
}

/// Resolve the Codex home directory (hooks, rollout sessions).
pub fn codex_home_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))
        .unwrap_or_else(|| PathBuf::from(".codex"))
}

/// File identity for incremental metadata caches: detects replacement
/// (rotation), truncation and same-second rewrites without re-reading content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileFingerprint {
    pub mtime_ns: u128,
    pub len: u64,
    pub ino: u64,
}

pub(crate) fn file_fingerprint(meta: &std::fs::Metadata) -> FileFingerprint {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0;
    FileFingerprint {
        mtime_ns,
        len: meta.len(),
        ino,
    }
}

/// A normalized observation produced by a provider (hook or passive observer).
#[derive(Debug, Clone)]
pub struct Observation {
    pub tool: CodingTool,
    pub native_session_id: String,
    pub cwd: PathBuf,
    pub state: CodingActivityState,
    pub evidence: StateEvidence,
    pub reason: String,
    pub confidence: Confidence,
    /// Provider channel, e.g. `claude-code.hooks`, `codex.rollout-metadata`.
    pub source: String,
    pub tool_version: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub last_activity_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    /// Explicit, user-supplied objective only (never derived from prompts).
    pub objective: Option<String>,
}

/// Read-only context passed to providers on each observation tick.
pub struct ProviderContext {
    pub now: DateTime<Utc>,
    pub poll_seconds: u64,
    pub active_window_seconds: u64,
    pub idle_after_seconds: u64,
    pub abandoned_after_seconds: u64,
    /// How far back passive observers may look for live/recent sessions.
    pub lookback_seconds: u64,
    pub claude_config_dir: PathBuf,
    pub codex_home: PathBuf,
}

/// Result of one provider collection pass.
#[derive(Debug, Default)]
pub struct ProviderReport {
    pub observations: Vec<Observation>,
    pub diagnostics: Value,
}

/// An activity provider. Providers are stateless with respect to MyPulse
/// storage: they only inspect tool metadata and return normalized observations,
/// which the aggregator correlates with workspaces and sessions.
pub trait ActivityProvider: Send {
    fn id(&self) -> &'static str;
    fn collect(&mut self, ctx: &ProviderContext) -> ProviderReport;
}

// ---------------------------------------------------------------------------
// Ignore rules
// ---------------------------------------------------------------------------

/// Case-insensitive wildcard match supporting `*` and `?`.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn rule_match(cfg: &CodingConfig, kind: &str, value: &str) -> bool {
    cfg.ignore.iter().any(|raw| {
        let rule = raw.trim();
        if rule.is_empty() {
            return false;
        }
        if let Some((rk, pat)) = rule.split_once(':') {
            let rk = rk.trim().to_ascii_lowercase();
            let pat = pat.trim();
            match rk.as_str() {
                "project" | "repo" => kind == "project" && wildcard_match(pat, value),
                "branch" => kind == "branch" && wildcard_match(pat, value),
                _ => false,
            }
        } else {
            wildcard_match(rule, value)
        }
    })
}

pub fn project_ignored(cfg: &CodingConfig, project_name: &str, repository_id: &str) -> bool {
    rule_match(cfg, "project", project_name) || rule_match(cfg, "project", repository_id)
}

pub fn branch_ignored(cfg: &CodingConfig, branch: Option<&str>) -> bool {
    branch
        .map(|b| rule_match(cfg, "branch", b))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Observation -> work session aggregation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ApplyOutcome {
    pub session: Option<WorkSession>,
    pub event_emitted: bool,
    pub created: bool,
    pub resumed: bool,
    pub skipped: Option<String>,
}

impl ApplyOutcome {
    fn skipped(reason: &str) -> Self {
        ApplyOutcome {
            session: None,
            event_emitted: false,
            created: false,
            resumed: false,
            skipped: Some(reason.to_string()),
        }
    }

    pub fn to_json(&self) -> Value {
        let s = self.session.as_ref();
        json!({
            "session": self.session,
            "event_emitted": self.event_emitted,
            "created": self.created,
            "resumed": self.resumed,
            "skipped": self.skipped,
            "source_raw": s.and_then(|w| match w.source {
                EventSource::ClaudeCode => Some("claude-code"),
                EventSource::Codex => Some("codex"),
                EventSource::SessionCli => Some("session-cli"),
                _ => None,
            }),
            "agent_key": s.and_then(|w| w.coding.as_ref()).and_then(|c| c.native_session_id.as_ref().map(|id| format!("{}:{}", c.tool.as_str(), id))),
            "workspace_id": s.and_then(|w| w.workspace_id.clone()),
            "repository_id": s.and_then(|w| w.repository_id.clone()),
            "status": s.map(|w| w.status.as_str()),
            "objective": s.and_then(|w| w.objective.clone()),
            "current_step": s.and_then(|w| w.current_step.clone()),
            "blockers": s.map(|w| w.blockers.clone()).unwrap_or_default(),
            "coding": s.and_then(|w| w.coding.clone()),
        })
    }
}

fn raw_event_source(tool: CodingTool) -> EventSource {
    match tool {
        CodingTool::ClaudeCode => EventSource::ClaudeCode,
        CodingTool::Codex => EventSource::Codex,
    }
}

fn tool_source_string(tool: CodingTool) -> &'static str {
    match tool {
        CodingTool::ClaudeCode => "claude-code",
        CodingTool::Codex => "codex",
    }
}

fn cwd_in_scan_scope(rt: &WorkspaceRuntime, cwd: &Path) -> bool {
    let cfg = &rt.config.discovery;
    if cfg.roots.iter().any(|root| is_under(cwd, root)) {
        return true;
    }
    if !cfg.auto_scan_home {
        return false;
    }
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    if !is_under(cwd, &home) {
        return false;
    }
    let rel = cwd.strip_prefix(&home).unwrap_or(cwd);
    match rel.components().next() {
        Some(std::path::Component::Normal(first)) => {
            let name = first.to_string_lossy();
            !HOME_SCAN_SKIP_DIRS.contains(&name.as_ref())
        }
        _ => true,
    }
}

/// Resolve an observed working directory to an active Git worktree. Only
/// directories inside the configured scan scope are auto-registered; other
/// directories are ignored so personal activity outside projects is never
/// collected.
pub async fn resolve_observation_workspace(
    rt: &WorkspaceRuntime,
    cwd: &Path,
) -> Option<WorkspaceRow> {
    let canon = crate::discovery::canonicalize_lenient(cwd);
    if let Some(ws) = crate::watcher::workspace_path_for(rt, &canon) {
        return Some(ws);
    }
    if !cwd_in_scan_scope(rt, &canon) {
        return None;
    }
    crate::session::resolve_workspace(rt, Some(&canon), None).await
}

fn project_name_for(rt: &WorkspaceRuntime, ws: &WorkspaceRow) -> String {
    rt.store
        .get_repository(&ws.local_repository_id)
        .ok()
        .flatten()
        .map(|r| r.name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "未知项目".to_string())
}

fn clean_objective(rt: &WorkspaceRuntime, value: Option<String>) -> Option<String> {
    value
        .map(|v| scrub_text(&v, rt.config.privacy.max_summary_chars))
        .filter(|v| !v.is_empty())
}

fn build_meta(
    prev: Option<&CodingSessionMeta>,
    obs: &Observation,
    ws: &WorkspaceRow,
    project: &str,
    branch_hidden: bool,
    cfg: &CodingConfig,
) -> (CodingSessionMeta, bool) {
    let mut meta = prev.cloned().unwrap_or(CodingSessionMeta {
        tool: obs.tool,
        native_session_id: None,
        activity_state: None,
        state_evidence: None,
        state_reason: None,
        confidence: None,
        activity_source: None,
        tool_version: None,
        is_worktree: None,
        recent_files_changed: None,
        activity_summary: None,
        last_activity_at: None,
    });
    meta.tool = obs.tool;
    if meta.native_session_id.is_none() {
        meta.native_session_id = Some(obs.native_session_id.clone());
    }
    if let Some(v) = &obs.tool_version {
        if !v.trim().is_empty() {
            meta.tool_version = Some(v.trim().to_string());
        }
    }

    let prev_state = meta.activity_state;
    let prev_evidence = meta.state_evidence;
    let prev_open = matches!(
        prev_state,
        Some(CodingActivityState::Active) | Some(CodingActivityState::Idle)
    );
    let apply_state = match obs.evidence {
        // Direct tool-reported events always win.
        StateEvidence::Observed => true,
        // Inferred observations fill gaps, never override an observed state
        // unless they carry terminal evidence (process exited / timed out).
        StateEvidence::Inferred => match prev_state {
            None => true,
            Some(_) if prev_evidence != Some(StateEvidence::Observed) => true,
            Some(_) if prev_evidence == Some(StateEvidence::Observed) => {
                prev_open
                    && matches!(
                        obs.state,
                        CodingActivityState::Completed | CodingActivityState::Unknown
                    )
            }
            _ => false,
        },
    };
    if apply_state {
        meta.activity_state = Some(obs.state);
        meta.state_evidence = Some(obs.evidence);
        meta.state_reason = Some(obs.reason.clone());
        meta.confidence = Some(obs.confidence);
        meta.activity_source = Some(obs.source.clone());
    }
    // Only advance last-activity time for applied observations (or direct
    // tool events); inferred background noise must not refresh an observed
    // idle/completed session.
    if apply_state || obs.evidence == StateEvidence::Observed {
        let prev_last = meta.last_activity_at;
        let last = prev_last
            .map(|p| p.max(obs.last_activity_at))
            .unwrap_or(obs.last_activity_at);
        meta.last_activity_at = Some(last);
    } else if meta.last_activity_at.is_none() {
        meta.last_activity_at = Some(obs.last_activity_at);
    }

    let is_worktree = Some(!ws.is_main);
    meta.is_worktree = is_worktree;
    let recent = changed_file_count(ws);
    meta.recent_files_changed = if recent > 0 { Some(recent) } else { None };
    let effective_state = meta.activity_state.unwrap_or(CodingActivityState::Unknown);
    meta.activity_summary = Some(build_activity_summary(
        obs.tool,
        effective_state,
        project,
        ws.state.branch.as_deref(),
        branch_hidden,
        is_worktree,
        recent,
    ));
    let _ = cfg;
    (meta, apply_state)
}

fn meta_changed(a: Option<&CodingSessionMeta>, b: &CodingSessionMeta) -> bool {
    match a {
        None => true,
        Some(a) => {
            a.tool != b.tool
                || a.native_session_id != b.native_session_id
                || a.activity_state != b.activity_state
                || a.state_evidence != b.state_evidence
                || a.state_reason != b.state_reason
                || a.confidence != b.confidence
                || a.activity_source != b.activity_source
                || a.is_worktree != b.is_worktree
                || a.recent_files_changed != b.recent_files_changed
                || a.activity_summary != b.activity_summary
        }
    }
}

/// True when the observation only enriches tool-version metadata and does not
/// change any user-visible state (saved locally, no network event emitted).
fn only_tool_version_enriched(prev: Option<&CodingSessionMeta>, next: &CodingSessionMeta) -> bool {
    match prev {
        None => false,
        Some(prev) => {
            !meta_changed(Some(prev), next)
                && prev.tool_version.is_none()
                && next.tool_version.is_some()
        }
    }
}

fn last_activity_changed(a: Option<&CodingSessionMeta>, b: &CodingSessionMeta) -> bool {
    a.and_then(|m| m.last_activity_at) != b.last_activity_at
}

fn payload_for(session: &SessionRow, meta: &CodingSessionMeta) -> SessionPayload {
    SessionPayload {
        source: parse_source(&session.source),
        objective: session.objective.clone(),
        current_step: None,
        status: Some(session.status),
        latest_summary: None,
        blockers: None,
        related_issue: None,
        related_pr: None,
        coding: Some(meta.clone()),
        updated_at: Some(session.updated_at),
        ended_at: session.ended_at,
    }
}

fn ctx_for(session: &SessionRow) -> EventContext {
    EventContext {
        repository_id: session.repository_id.clone(),
        local_repository_id: session.local_repository_id.clone(),
        workspace_id: session.workspace_id.clone(),
        session_id: Some(session.session_id.clone()),
    }
}

/// Correlate one observation with a workspace and a persisted work session.
pub async fn apply_observation(rt: &WorkspaceRuntime, obs: Observation) -> ApplyOutcome {
    let cfg = &rt.config.coding;
    if !cfg.enabled {
        return ApplyOutcome::skipped("coding_disabled");
    }
    let provider = provider_name_for_tool(obs.tool);
    if !rt.coding_provider_enabled(provider) {
        return ApplyOutcome::skipped("provider_disabled");
    }
    let Some(ws) = resolve_observation_workspace(rt, &obs.cwd).await else {
        return ApplyOutcome::skipped("no_workspace");
    };
    if !ws.is_active() {
        return ApplyOutcome::skipped("workspace_inactive");
    }
    // Repositories that are private on this device (or worktrees outside the
    // authorized roots) are never collected for coding activity.
    if !rt.shares_workspace(&ws) {
        return ApplyOutcome::skipped("workspace_not_shared");
    }
    if !rt
        .store
        .coding_project_enabled(&ws.local_repository_id)
        .unwrap_or(false)
    {
        return ApplyOutcome::skipped("project_collection_disabled");
    }
    let project = project_name_for(rt, &ws);
    if project_ignored(cfg, &project, &ws.repository_id) {
        return ApplyOutcome::skipped("project_ignored");
    }
    let branch_hidden = branch_ignored(cfg, ws.state.branch.as_deref());

    let agent_key = format!("{}:{}", tool_source_string(obs.tool), obs.native_session_id);
    let existing = rt
        .store
        .find_session_by_agent_key(&agent_key)
        .ok()
        .flatten();
    let now = Utc::now();
    let mut created = false;
    let mut session = match existing {
        Some(s) => s,
        None => {
            created = true;
            SessionRow {
                session_id: format!("sess_{}", uuid::Uuid::now_v7().simple()),
                workspace_id: None,
                local_repository_id: None,
                repository_id: None,
                source: raw_event_source(obs.tool).as_str().to_string(),
                objective: None,
                current_step: None,
                status: SessionStatus::Active,
                latest_summary: None,
                blockers: Vec::new(),
                related_issue: None,
                related_pr: None,
                test_status: None,
                coding: None,
                started_at: obs.started_at.unwrap_or(now),
                updated_at: now,
                ended_at: None,
                last_reported_at: now,
                agent_key: Some(agent_key.clone()),
            }
        }
    };
    let prev_meta = session.coding.clone();
    let prev_ended_at = session.ended_at;
    let was_closed = !session.status.is_open() || session.ended_at.is_some();
    let prev_status = session.status;

    // Keep the session bound to the worktree it currently runs in and refresh
    // its repository identity on every observation. `workspace_id` and
    // `local_repository_id` are stable across remote-identity migrations, while
    // `repository_id` may change; re-syncing here keeps AI activity attached to
    // the current logical project.
    if session.workspace_id.as_deref() != Some(ws.workspace_id.as_str())
        || session.local_repository_id.as_deref() != Some(ws.local_repository_id.as_str())
        || session.repository_id.as_deref() != Some(ws.repository_id.as_str())
    {
        session.workspace_id = Some(ws.workspace_id.clone());
        session.local_repository_id = Some(ws.local_repository_id.clone());
        session.repository_id = Some(ws.repository_id.clone());
    }
    if let Some(obj) = clean_objective(rt, obs.objective.clone()) {
        session.objective = Some(obj);
    }

    let (meta, state_applied) =
        build_meta(prev_meta.as_ref(), &obs, &ws, &project, branch_hidden, cfg);
    let effective_state = meta.activity_state.unwrap_or(CodingActivityState::Unknown);
    let mut status = session.status;
    let mut ended_at = session.ended_at;
    if state_applied {
        match effective_state {
            CodingActivityState::Completed => {
                status = SessionStatus::Completed;
                ended_at = Some(obs.ended_at.unwrap_or(now));
            }
            CodingActivityState::Unknown => {
                if obs.ended_at.is_some() {
                    // No explicit end evidence: the tool process vanished or
                    // went silent. `stale` + coding state `unknown` is honest.
                    status = SessionStatus::Stale;
                    ended_at = obs.ended_at;
                } else if status.is_open() {
                    status = SessionStatus::Active;
                    ended_at = None;
                }
            }
            CodingActivityState::Active | CodingActivityState::Idle => {
                // Open session (idle sessions stay open; the tool still exists).
                if status == SessionStatus::Completed
                    || status == SessionStatus::Stale
                    || ended_at.is_some()
                {
                    status = SessionStatus::Active;
                    ended_at = None;
                }
            }
        }
    }
    session.status = status;
    session.ended_at = ended_at;
    session.coding = Some(meta.clone());

    let status_changed = status != prev_status || ended_at != prev_ended_at;
    let significant = created || meta_changed(prev_meta.as_ref(), &meta) || status_changed;
    if !significant && only_tool_version_enriched(prev_meta.as_ref(), &meta) {
        // Silent metadata enrichment (e.g. tool_version discovered by the
        // passive observer); persisted locally, carried by the next event.
        let _ = rt.store.save_session(&session);
        return ApplyOutcome {
            session: Some(session.to_work_session()),
            event_emitted: false,
            created,
            resumed: !created,
            skipped: None,
        };
    }
    // Same-state activity observations are coalesced: at most one freshness
    // update per minute while active, never one event per tool call/token.
    let refresh_due = !significant
        && effective_state == CodingActivityState::Active
        && last_activity_changed(prev_meta.as_ref(), &meta)
        && now.signed_duration_since(session.updated_at).num_seconds() >= 60;
    if !significant && !refresh_due {
        return ApplyOutcome {
            session: Some(session.to_work_session()),
            event_emitted: false,
            created,
            resumed: !created,
            skipped: None,
        };
    }
    session.updated_at = now;
    session.last_reported_at = now;
    if let Err(e) = rt.store.save_session(&session) {
        warn!("failed to persist coding session: {e}");
        return ApplyOutcome::skipped("store_error");
    }

    let payload = payload_for(&session, &meta);
    let body = if created {
        EventBody::SessionStarted(payload)
    } else if status == SessionStatus::Completed && prev_status != SessionStatus::Completed {
        EventBody::SessionCompleted(payload)
    } else {
        EventBody::SessionUpdated(payload)
    };
    let emitted = rt
        .emit(raw_event_source(obs.tool), ctx_for(&session), body)
        .ok()
        .flatten()
        .is_some();
    ApplyOutcome {
        session: Some(session.to_work_session()),
        event_emitted: emitted,
        created,
        resumed: !created && was_closed,
        skipped: None,
    }
}

/// Enrich open coding sessions with workspace activity (file changes) and
/// apply inactivity-window inference. Only changes are emitted.
pub async fn refresh_open_sessions(rt: &WorkspaceRuntime, now: DateTime<Utc>) {
    let cfg = &rt.config.coding;
    if !cfg.enabled {
        return;
    }
    let git_files_enabled = rt.coding_provider_enabled(PROVIDER_GIT_FILES);
    let sessions = match rt.store.list_sessions(false) {
        Ok(s) => s,
        Err(_) => return,
    };
    for mut session in sessions {
        let Some(prev) = session.coding.clone() else {
            continue; // not a coding session
        };
        if !rt.coding_provider_enabled(provider_name_for_tool(prev.tool)) {
            // No further evidence can ever arrive for this provider. Closed
            // sessions keep their last honest state, but an open session must
            // not stay "active" forever: mark it unknown/stale exactly once,
            // with an explicit reason.
            let state = prev.activity_state.unwrap_or(CodingActivityState::Unknown);
            let still_open = session.status.is_open() && session.ended_at.is_none();
            if still_open && state != CodingActivityState::Unknown {
                let meta = CodingSessionMeta {
                    activity_state: Some(CodingActivityState::Unknown),
                    state_evidence: Some(StateEvidence::Inferred),
                    state_reason: Some("provider_disabled".to_string()),
                    confidence: Some(Confidence::Low),
                    // Drop the previous summary: it still describes an
                    // actively-developing session, which is no longer known.
                    activity_summary: None,
                    ..prev.clone()
                };
                session.status = SessionStatus::Stale;
                session.ended_at = Some(now);
                session.updated_at = now;
                session.coding = Some(meta.clone());
                if rt.store.save_session(&session).is_ok() {
                    let body = EventBody::SessionUpdated(payload_for(&session, &meta));
                    let _ = rt.emit(raw_event_source(meta.tool), ctx_for(&session), body);
                }
            }
            continue;
        }
        let mut meta = prev.clone();
        let ws = session
            .workspace_id
            .as_ref()
            .and_then(|id| rt.store.get_workspace(id).ok().flatten());

        if let Some(ws) = ws.as_ref().filter(|w| w.is_active()) {
            if !rt.shares_workspace(ws) {
                continue;
            }
            if !rt
                .store
                .coding_project_enabled(&ws.local_repository_id)
                .unwrap_or(false)
            {
                continue;
            }
            let project = project_name_for(rt, ws);
            if project_ignored(cfg, &project, &ws.repository_id) {
                continue;
            }
            if git_files_enabled {
                let branch_hidden = branch_ignored(cfg, ws.state.branch.as_deref());
                let recent = changed_file_count(ws);
                meta.is_worktree = Some(!ws.is_main);
                meta.recent_files_changed = if recent > 0 { Some(recent) } else { None };
                meta.activity_summary = Some(build_activity_summary(
                    meta.tool,
                    meta.activity_state.unwrap_or(CodingActivityState::Unknown),
                    &project,
                    ws.state.branch.as_deref(),
                    branch_hidden,
                    meta.is_worktree,
                    recent,
                ));
            }
        }

        // Inactivity-window inference applies to still-open sessions.
        // Identity re-association after a remote-identity migration: keep
        // workspace_id/local_repository_id stable, refresh repository_id and
        // emit an update so server projection follows the migrated project.
        let mut reassociated = false;
        if let Some(ws) = ws.as_ref() {
            if session.workspace_id.as_deref() != Some(ws.workspace_id.as_str())
                || session.local_repository_id.as_deref() != Some(ws.local_repository_id.as_str())
                || session.repository_id.as_deref() != Some(ws.repository_id.as_str())
            {
                session.workspace_id = Some(ws.workspace_id.clone());
                session.local_repository_id = Some(ws.local_repository_id.clone());
                session.repository_id = Some(ws.repository_id.clone());
                reassociated = true;
            }
        }

        let last = meta.last_activity_at.unwrap_or(session.updated_at);
        let elapsed = now.signed_duration_since(last).num_seconds().max(0) as u64;
        let state = meta.activity_state.unwrap_or(CodingActivityState::Unknown);
        let mut status = session.status;
        let mut ended_at = session.ended_at;
        if matches!(
            state,
            CodingActivityState::Active | CodingActivityState::Idle
        ) && elapsed > cfg.abandoned_after_seconds
            && cfg.abandoned_after_seconds > 0
        {
            meta.activity_state = Some(CodingActivityState::Unknown);
            meta.state_evidence = Some(StateEvidence::Inferred);
            meta.state_reason = Some("inactivity_timeout".to_string());
            meta.confidence = Some(Confidence::Low);
            meta.last_activity_at = Some(last);
            status = SessionStatus::Stale;
            ended_at = Some(last);
            if let Some(ws) = ws.as_ref() {
                let project = project_name_for(rt, ws);
                let branch_hidden = branch_ignored(cfg, ws.state.branch.as_deref());
                let recent = changed_file_count(ws);
                meta.activity_summary = Some(build_activity_summary(
                    meta.tool,
                    CodingActivityState::Unknown,
                    &project,
                    ws.state.branch.as_deref(),
                    branch_hidden,
                    meta.is_worktree,
                    recent,
                ));
            }
        } else if state == CodingActivityState::Active
            && elapsed > cfg.idle_after_seconds
            && cfg.idle_after_seconds > 0
        {
            meta.activity_state = Some(CodingActivityState::Idle);
            meta.state_evidence = Some(StateEvidence::Inferred);
            meta.state_reason = Some("inactivity_timeout".to_string());
            meta.confidence = Some(Confidence::Low);
            meta.last_activity_at = Some(last);
            if let Some(ws) = ws.as_ref() {
                let project = project_name_for(rt, ws);
                let branch_hidden = branch_ignored(cfg, ws.state.branch.as_deref());
                let recent = changed_file_count(ws);
                meta.activity_summary = Some(build_activity_summary(
                    meta.tool,
                    CodingActivityState::Idle,
                    &project,
                    ws.state.branch.as_deref(),
                    branch_hidden,
                    meta.is_worktree,
                    recent,
                ));
            }
        }

        let status_changed = status != session.status || ended_at != session.ended_at;
        if !meta_changed(Some(&prev), &meta) && !status_changed && !reassociated {
            continue;
        }
        session.status = status;
        session.ended_at = ended_at;
        session.coding = Some(meta.clone());
        session.updated_at = now;
        session.last_reported_at = now;
        if let Err(e) = rt.store.save_session(&session) {
            warn!("failed to persist refreshed coding session: {e}");
            continue;
        }
        let body = EventBody::SessionUpdated(payload_for(&session, &meta));
        let _ = rt.emit(raw_event_source(meta.tool), ctx_for(&session), body);
    }
}

// ---------------------------------------------------------------------------
// Hook entry point
// ---------------------------------------------------------------------------

/// Translate a Claude Code / Codex hook payload into a coding observation and
/// apply it. Never parses prompt/tool/message fields.
pub async fn handle_hook(
    rt: &WorkspaceRuntime,
    adapter: &str,
    input: &AdapterInput,
) -> Result<Vec<Value>, String> {
    let objective = clean_objective(rt, input.objective.clone());
    let obs = match adapter {
        "claude-code" | "claude" => {
            claude_code::observation_from_hook(input, objective, Utc::now())
        }
        "codex" => codex::observation_from_hook(input, objective, Utc::now()),
        other => return Err(format!("unsupported coding hook adapter '{other}'")),
    };
    let Some(obs) = obs else {
        return Ok(Vec::new());
    };
    let outcome = apply_observation(rt, obs).await;
    Ok(vec![outcome.to_json()])
}

// ---------------------------------------------------------------------------
// Observer loop
// ---------------------------------------------------------------------------

/// Provider shared state kept by the runtime for status reporting.
pub fn provider_config_enabled(cfg: &AppConfig, name: &str) -> bool {
    if !cfg.coding.enabled {
        return false;
    }
    match name {
        PROVIDER_CLAUDE_CODE => cfg.coding.providers.claude_code.enabled,
        PROVIDER_CODEX => cfg.coding.providers.codex.enabled,
        PROVIDER_GIT_FILES => cfg.coding.providers.git_files.enabled,
        _ => false,
    }
}

fn provider_context(rt: &WorkspaceRuntime, now: DateTime<Utc>) -> ProviderContext {
    let cfg = &rt.config.coding;
    let lookback = cfg.abandoned_after_seconds.saturating_mul(2).max(3600);
    ProviderContext {
        now,
        poll_seconds: cfg.poll_seconds,
        active_window_seconds: cfg.active_window_seconds,
        idle_after_seconds: cfg.idle_after_seconds,
        abandoned_after_seconds: cfg.abandoned_after_seconds,
        lookback_seconds: lookback,
        claude_config_dir: claude_config_dir(),
        codex_home: codex_home_dir(),
    }
}

/// Run one observer tick (exposed for tests). Returns a diagnostics object.
pub async fn observer_tick(
    rt: &WorkspaceRuntime,
    providers: &mut [Box<dyn ActivityProvider>],
) -> Value {
    let now = Utc::now();
    let ctx = provider_context(rt, now);
    let max_per_tick = 64usize;
    let mut applied = 0usize;
    let mut emitted = 0usize;
    let mut skipped = 0usize;
    let mut provider_diags: HashMap<String, Value> = HashMap::new();
    let mut provider_observations: HashMap<String, usize> = HashMap::new();

    for provider in providers.iter_mut() {
        let id = provider.id();
        if !rt.coding_provider_enabled(id) {
            provider_diags.insert(
                id.to_string(),
                json!({"enabled": false, "note": "provider disabled"}),
            );
            continue;
        }
        let report = provider.collect(&ctx);
        let count = report.observations.len();
        provider_observations.insert(id.to_string(), count);
        provider_diags.insert(id.to_string(), report.diagnostics);
        for obs in report.observations {
            if applied >= max_per_tick {
                skipped += 1;
                continue;
            }
            applied += 1;
            let outcome = apply_observation(rt, obs).await;
            if outcome.event_emitted {
                emitted += 1;
            }
        }
    }

    refresh_open_sessions(rt, Utc::now()).await;

    let diag = json!({
        "last_tick_at": now,
        "providers": provider_diags,
        "observations": provider_observations,
        "applied": applied,
        "emitted": emitted,
        "deferred": skipped,
        "git_files": {
            "enabled": rt.coding_provider_enabled(PROVIDER_GIT_FILES),
            "note": "reuses existing git watcher/workspace state to enrich coding sessions"
        }
    });
    rt.set_coding_diag(diag.clone());
    diag
}

/// Daemon task: periodically observe enabled providers and reconcile session
/// state. Runs one tick immediately so restarts recover live sessions.
pub async fn run_observer(
    rt: Arc<WorkspaceRuntime>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut providers: Vec<Box<dyn ActivityProvider>> = vec![
        Box::new(claude_code::ClaudeObserver::new()),
        Box::new(codex::CodexObserver::new()),
    ];
    let poll = rt.config.coding.poll_seconds.max(2);
    let mut tick = tokio::time::interval(Duration::from_secs(poll));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if *shutdown.borrow() { break; }
                observer_tick(&rt, &mut providers).await;
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() { break; }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Status reporting
// ---------------------------------------------------------------------------

/// Build a read-only status view for `mypulse coding status` / IPC.
pub fn coding_status(rt: &WorkspaceRuntime, paths: &crate::config::AppPaths) -> Value {
    let cfg = &rt.config;
    let hooks = hooks::status_all();
    let diag = rt.coding_diag();
    let mut providers = Vec::new();
    for (name, tool, mode) in [
        (
            PROVIDER_CLAUDE_CODE,
            Some(CodingTool::ClaudeCode),
            "official hooks (observed) + local session registry metadata (inferred)",
        ),
        (
            PROVIDER_CODEX,
            Some(CodingTool::Codex),
            "official hooks (observed) + rollout metadata files (inferred)",
        ),
        (
            PROVIDER_GIT_FILES,
            None,
            "existing git watcher / workspace state (reused, inferred correlation)",
        ),
    ] {
        let config_enabled = provider_config_enabled(cfg, name);
        let enabled = rt.coding_provider_enabled(name);
        let observer = diag
            .get("providers")
            .and_then(|p| p.get(name))
            .cloned()
            .unwrap_or(Value::Null);
        let hook_info = match tool {
            Some(CodingTool::ClaudeCode) => hooks["claude"].clone(),
            Some(CodingTool::Codex) => hooks["codex"].clone(),
            None => Value::Null,
        };
        providers.push(json!({
            "name": name,
            "tool": tool.map(|t| t.as_str()),
            "enabled": enabled,
            "config_enabled": config_enabled,
            "mode": mode,
            "hooks": hook_info,
            "observer": observer,
            "tool_version": diag.get("tools").and_then(|t| t.get(name)).cloned().unwrap_or(Value::Null),
        }));
    }
    let repos = rt.store.list_repositories(false).unwrap_or_default();
    let controls: Vec<Value> = repos
        .iter()
        .map(|r| {
            let enabled = rt
                .store
                .coding_project_enabled(&r.local_repository_id)
                .unwrap_or(true);
            json!({
                "repository_id": r.repository_id,
                "local_repository_id": r.local_repository_id,
                "name": r.name,
                "local_path": r.main_path,
                "coding_enabled": enabled,
            })
        })
        .collect();
    json!({
        "enabled": cfg.coding.enabled,
        "config": {
            "poll_seconds": cfg.coding.poll_seconds,
            "active_window_seconds": cfg.coding.active_window_seconds,
            "idle_after_seconds": cfg.coding.idle_after_seconds,
            "abandoned_after_seconds": cfg.coding.abandoned_after_seconds,
            "ignore": cfg.coding.ignore,
        },
        "providers": providers,
        "projects": controls,
        "observer": diag,
        "paths": {
            "home": paths.home,
            "claude_config_dir": claude_config_dir(),
            "codex_home": codex_home_dir(),
        },
        "privacy": {
            "collects": ["session metadata", "tool name", "working directory (local only)", "project/worktree/branch association", "observed/estimated state", "changed-file counts"],
            "never_collects": ["prompts", "AI conversation messages", "source code", "file diffs", "terminal commands or output", "environment variables", "API keys/tokens/credentials", "absolute paths in uploaded events"],
            "local_only": ["working directory path", "native session transcript reference"]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_and_ignore_rules() {
        assert!(wildcard_match("feat/*", "feat/auth"));
        assert!(wildcard_match("proj?ct", "Project"));
        assert!(!wildcard_match("feat/*", "fix/auth"));
        let cfg = CodingConfig {
            ignore: vec![
                "project:secret-*".into(),
                "branch:release/*".into(),
                "private-repo".into(),
            ],
            ..Default::default()
        };
        assert!(project_ignored(&cfg, "Secret-Lab", "repo_1"));
        assert!(!project_ignored(&cfg, "MyPulse", "repo_2"));
        assert!(project_ignored(&cfg, "private-repo", "repo_3"));
        assert!(branch_ignored(&cfg, Some("release/1.0")));
        assert!(!branch_ignored(&cfg, Some("feat/auth")));
        assert!(!branch_ignored(&cfg, None));
    }

    #[test]
    fn inferred_never_overrides_observed_open_state() {
        let cfg = CodingConfig::default();
        let ws = WorkspaceRow {
            workspace_id: "ws1".into(),
            local_repository_id: "lr1".into(),
            repository_id: "repo1".into(),
            path: "/tmp/repo".into(),
            git_dir: "/tmp/repo/.git".into(),
            common_dir: "/tmp/repo/.git".into(),
            is_main: false,
            outside_authorized_roots: false,
            state: crate::git::GitState {
                branch: Some("feat/x".into()),
                head_commit: None,
                detached: false,
                ahead: None,
                behind: None,
                upstream: None,
                modified_files: 2,
                staged_files: 1,
                untracked_files: 0,
                added_lines: 0,
                deleted_lines: 0,
                changed_files: vec![],
            },
            last_activity_at: None,
            discovered_at: Utc::now(),
            updated_at: Utc::now(),
            removed_at: None,
        };
        let now = Utc::now();
        let observed_idle = Observation {
            tool: CodingTool::ClaudeCode,
            native_session_id: "s1".into(),
            cwd: "/tmp/repo".into(),
            state: CodingActivityState::Idle,
            evidence: StateEvidence::Observed,
            reason: "hook_turn_stopped".into(),
            confidence: Confidence::High,
            source: "claude-code.hooks".into(),
            tool_version: None,
            started_at: None,
            last_activity_at: now,
            ended_at: None,
            objective: None,
        };
        let (meta, applied) = build_meta(None, &observed_idle, &ws, "MyPulse", false, &cfg);
        assert!(applied);
        assert_eq!(meta.activity_state, Some(CodingActivityState::Idle));
        assert_eq!(meta.state_evidence, Some(StateEvidence::Observed));
        assert_eq!(meta.recent_files_changed, Some(3));
        assert_eq!(meta.is_worktree, Some(true));
        assert!(meta
            .activity_summary
            .as_deref()
            .unwrap()
            .contains("独立 worktree"));
        assert!(meta
            .activity_summary
            .as_deref()
            .unwrap()
            .contains("最近修改了 3 个文件"));

        let inferred_active = Observation {
            state: CodingActivityState::Active,
            evidence: StateEvidence::Inferred,
            reason: "rollout_recent_activity".into(),
            confidence: Confidence::Low,
            source: "codex.rollout-metadata".into(),
            ..observed_idle.clone()
        };
        let (meta2, applied2) =
            build_meta(Some(&meta), &inferred_active, &ws, "MyPulse", false, &cfg);
        assert!(!applied2);
        assert_eq!(meta2.activity_state, Some(CodingActivityState::Idle));
        assert_eq!(meta2.state_evidence, Some(StateEvidence::Observed));

        let inferred_exit = Observation {
            state: CodingActivityState::Unknown,
            evidence: StateEvidence::Inferred,
            reason: "process_exited".into(),
            ended_at: Some(now),
            ..inferred_active
        };
        let (meta3, applied3) =
            build_meta(Some(&meta2), &inferred_exit, &ws, "MyPulse", false, &cfg);
        assert!(applied3);
        assert_eq!(meta3.activity_state, Some(CodingActivityState::Unknown));
        assert_eq!(meta3.state_evidence, Some(StateEvidence::Inferred));
    }
}
