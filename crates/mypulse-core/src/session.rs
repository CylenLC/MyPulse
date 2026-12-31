//! Unified Work Session Manager. Sessions are persisted locally and mirrored to
//! the outbox as lifecycle events; the daemon is the only remote writer.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use mypulse_protocol::events::*;
use mypulse_protocol::models::{TestStatus, WorkSession};
use mypulse_protocol::EventContext;

use crate::discovery::discover_target;
use crate::privacy::scrub_text;
use crate::runtime::WorkspaceRuntime;
use crate::storage::{parse_session_status, parse_source, SessionRow};
use crate::watcher::workspace_path_for;

#[derive(Debug, Clone, Default)]
pub struct StartRequest {
    pub objective: Option<String>,
    pub current_step: Option<String>,
    pub source: Option<EventSource>,
    pub agent_key: Option<String>,
    pub session_id: Option<String>,
    pub cwd: Option<PathBuf>,
    pub workspace_id: Option<String>,
    pub related_issue: Option<String>,
    pub related_pr: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateRequest {
    pub session: Option<String>,
    pub agent_key: Option<String>,
    pub cwd: Option<PathBuf>,
    pub objective: Option<String>,
    pub current_step: Option<String>,
    pub latest_summary: Option<String>,
    pub related_issue: Option<String>,
    pub related_pr: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BlockRequest {
    pub session: Option<String>,
    pub agent_key: Option<String>,
    pub cwd: Option<PathBuf>,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct FinishRequest {
    pub session: Option<String>,
    pub agent_key: Option<String>,
    pub cwd: Option<PathBuf>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TestStartRequest {
    pub session: Option<String>,
    pub agent_key: Option<String>,
    pub cwd: Option<PathBuf>,
    pub framework: Option<String>,
    pub target: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TestCompleteRequest {
    pub session: Option<String>,
    pub agent_key: Option<String>,
    pub cwd: Option<PathBuf>,
    pub framework: Option<String>,
    pub target: Option<String>,
    pub outcome: TestOutcome,
    pub passed: Option<u32>,
    pub failed: Option<u32>,
    pub skipped: Option<u32>,
    pub duration_ms: Option<u64>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SessionOutcome {
    pub session: Option<SessionRow>,
    pub event_emitted: bool,
    pub resumed: bool,
}

impl SessionOutcome {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "session": self.session.as_ref().map(|s| s.to_work_session()),
            "event_emitted": self.event_emitted,
            "resumed": self.resumed,
            "source_raw": self.session.as_ref().map(|s| s.source.clone()),
            "agent_key": self.session.as_ref().and_then(|s| s.agent_key.clone()),
            "workspace_id": self.session.as_ref().and_then(|s| s.workspace_id.clone()),
            "repository_id": self.session.as_ref().and_then(|s| s.repository_id.clone()),
            "status": self.session.as_ref().map(|s| s.status.as_str()),
            "objective": self.session.as_ref().and_then(|s| s.objective.clone()),
            "current_step": self.session.as_ref().and_then(|s| s.current_step.clone()),
            "blockers": self.session.as_ref().map(|s| s.blockers.clone()).unwrap_or_default(),
        })
    }
}

fn clean(rt: &WorkspaceRuntime, text: Option<String>) -> Option<String> {
    text.map(|t| scrub_text(&t, rt.config.privacy.max_summary_chars))
        .filter(|t| !t.is_empty())
}

fn clean_ref(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 80 && !s.contains(char::is_whitespace))
}

fn new_session_id() -> String {
    format!("sess_{}", uuid::Uuid::now_v7().simple())
}

fn ctx_for(session: &SessionRow) -> EventContext {
    EventContext {
        repository_id: session.repository_id.clone(),
        local_repository_id: session.local_repository_id.clone(),
        workspace_id: session.workspace_id.clone(),
        session_id: Some(session.session_id.clone()),
    }
}

/// Resolve the Git workspace for a working directory, running targeted
/// discovery when the repository is not yet registered.
pub async fn resolve_workspace(
    rt: &WorkspaceRuntime,
    cwd: Option<&Path>,
    workspace_id: Option<&str>,
) -> Option<crate::storage::WorkspaceRow> {
    if let Some(id) = workspace_id {
        return rt
            .store
            .get_workspace(id)
            .ok()
            .flatten()
            .filter(|w| w.is_active());
    }
    let cwd = match cwd {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir().ok()?,
    };
    if let Some(ws) = workspace_path_for(rt, &cwd) {
        return Some(ws);
    }
    let probe = rt.runner.probe_repo(&cwd).await?;
    let canon = probe.toplevel.to_string_lossy().to_string();
    if let Some(ws) = rt
        .store
        .find_workspace_by_path(&canon)
        .ok()
        .flatten()
        .filter(|w| w.is_active())
    {
        return Some(ws);
    }
    // The user explicitly started work in this repository: register it (the
    // worktree containing the working directory becomes authorized).
    let _ = discover_target(rt, &probe.toplevel, true).await;
    rt.store
        .find_workspace_by_path(&canon)
        .ok()
        .flatten()
        .filter(|w| w.is_active())
}

fn resolve_by_id(rt: &WorkspaceRuntime, needle: &str) -> Result<SessionRow> {
    if let Some(s) = rt.store.get_session(needle)? {
        return Ok(s);
    }
    let matches: Vec<SessionRow> = rt
        .store
        .list_sessions(true)?
        .into_iter()
        .filter(|s| s.session_id.starts_with(needle))
        .collect();
    match matches.len() {
        1 => Ok(matches.into_iter().next().unwrap()),
        0 => bail!("no session matches '{needle}'"),
        _ => bail!(
            "session prefix '{needle}' is ambiguous ({} matches)",
            matches.len()
        ),
    }
}

async fn resolve_open_session(
    rt: &WorkspaceRuntime,
    session: Option<&str>,
    agent_key: Option<&str>,
    cwd: Option<&Path>,
) -> Result<Option<SessionRow>> {
    if let Some(needle) = session {
        let s = resolve_by_id(rt, needle)?;
        return Ok(Some(s));
    }
    if let Some(key) = agent_key {
        if let Some(s) = rt.store.find_open_session_by_agent_key(key)? {
            return Ok(Some(s));
        }
    }
    let ws = resolve_workspace(rt, cwd, None).await;
    if let Some(ws) = &ws {
        if let Some(s) = rt
            .store
            .latest_open_session_for_workspace(&ws.workspace_id)?
        {
            return Ok(Some(s));
        }
    }
    // Fall back to the most recent open session only when no workspace could
    // be determined at all (e.g. running a session from a non-git directory).
    if ws.is_none() {
        return rt.store.latest_open_session();
    }
    Ok(None)
}

fn apply_workspace(session: &mut SessionRow, ws: &crate::storage::WorkspaceRow) {
    session.workspace_id = Some(ws.workspace_id.clone());
    session.local_repository_id = Some(ws.local_repository_id.clone());
    session.repository_id = Some(ws.repository_id.clone());
}

/// Start a new work session, or resume the open session bound to `agent_key`.
pub async fn start(rt: &WorkspaceRuntime, req: StartRequest) -> Result<SessionOutcome> {
    let now = Utc::now();
    let source = req.source.unwrap_or(EventSource::SessionCli);
    let objective = clean(rt, req.objective.clone());
    let step = clean(rt, req.current_step.clone());
    let issue = clean_ref(req.related_issue.clone());
    let pr = clean_ref(req.related_pr.clone());

    if let Some(key) = &req.agent_key {
        if let Some(mut existing) = rt.store.find_open_session_by_agent_key(key)? {
            // Resume: apply explicit semantic updates, never emit a duplicate
            // `session.started` lifecycle event.
            let mut changed = false;
            if let Some(obj) = &objective {
                if existing.objective.as_ref() != Some(obj) {
                    existing.objective = Some(obj.clone());
                    changed = true;
                }
            }
            if let Some(st) = &step {
                if existing.current_step.as_ref() != Some(st) {
                    existing.current_step = Some(st.clone());
                    changed = true;
                }
            }
            if let Some(i) = &issue {
                existing.related_issue = Some(i.clone());
                changed = true;
            }
            if let Some(p) = &pr {
                existing.related_pr = Some(p.clone());
                changed = true;
            }
            existing.last_reported_at = now;
            if changed {
                existing.updated_at = now;
                if existing.status == SessionStatus::Blocked {
                    existing.status = SessionStatus::Active;
                    existing.blockers.clear();
                }
                rt.store.save_session(&existing)?;
                let payload = SessionPayload {
                    source,
                    objective: objective.clone(),
                    current_step: step.clone(),
                    status: Some(existing.status),
                    latest_summary: None,
                    blockers: if existing.status == SessionStatus::Active {
                        Some(existing.blockers.clone())
                    } else {
                        None
                    },
                    related_issue: issue.clone(),
                    related_pr: pr.clone(),
                    coding: None,
                    updated_at: Some(now),
                    ended_at: None,
                };
                let emitted = rt
                    .emit(
                        source,
                        ctx_for(&existing),
                        EventBody::SessionUpdated(payload),
                    )?
                    .is_some();
                return Ok(SessionOutcome {
                    session: Some(existing),
                    event_emitted: emitted,
                    resumed: true,
                });
            }
            rt.store.save_session(&existing)?;
            return Ok(SessionOutcome {
                session: Some(existing),
                event_emitted: false,
                resumed: true,
            });
        }
    }

    let ws = resolve_workspace(rt, req.cwd.as_deref(), req.workspace_id.as_deref()).await;
    let session_id = req.session_id.clone().unwrap_or_else(new_session_id);
    let mut session = SessionRow {
        session_id,
        workspace_id: None,
        local_repository_id: None,
        repository_id: None,
        source: source.as_str().to_string(),
        objective: objective.clone(),
        current_step: step.clone(),
        status: SessionStatus::Active,
        latest_summary: None,
        blockers: Vec::new(),
        related_issue: issue.clone(),
        related_pr: pr.clone(),
        test_status: None,
        coding: None,
        started_at: now,
        updated_at: now,
        ended_at: None,
        last_reported_at: now,
        agent_key: req.agent_key.clone(),
    };
    if let Some(ws) = &ws {
        apply_workspace(&mut session, ws);
    }
    rt.store.save_session(&session)?;
    let payload = SessionPayload {
        source,
        objective,
        current_step: step,
        status: Some(SessionStatus::Active),
        latest_summary: None,
        blockers: None,
        related_issue: issue,
        related_pr: pr,
        coding: None,
        updated_at: Some(now),
        ended_at: None,
    };
    let emitted = rt
        .emit(
            EventSource::SessionCli,
            ctx_for(&session),
            EventBody::SessionStarted(payload),
        )?
        .is_some();
    Ok(SessionOutcome {
        session: Some(session),
        event_emitted: emitted,
        resumed: false,
    })
}

pub async fn update(rt: &WorkspaceRuntime, req: UpdateRequest) -> Result<SessionOutcome> {
    let mut session = resolve_open_session(
        rt,
        req.session.as_deref(),
        req.agent_key.as_deref(),
        req.cwd.as_deref(),
    )
    .await?
    .ok_or_else(|| anyhow!("no open session found; run `mypulse session start` first"))?;
    let now = Utc::now();
    let objective = clean(rt, req.objective);
    let step = clean(rt, req.current_step);
    let summary = clean(rt, req.latest_summary);
    let issue = clean_ref(req.related_issue);
    let pr = clean_ref(req.related_pr);
    if let Some(v) = &objective {
        session.objective = Some(v.clone());
    }
    if let Some(v) = &step {
        session.current_step = Some(v.clone());
    }
    if let Some(v) = &summary {
        session.latest_summary = Some(v.clone());
    }
    if let Some(v) = &issue {
        session.related_issue = Some(v.clone());
    }
    if let Some(v) = &pr {
        session.related_pr = Some(v.clone());
    }
    let was_blocked = session.status == SessionStatus::Blocked;
    let has_semantic = objective.is_some()
        || step.is_some()
        || summary.is_some()
        || issue.is_some()
        || pr.is_some();
    let mut emitted = false;
    if has_semantic {
        session.status = SessionStatus::Active;
        session.blockers.clear();
        session.updated_at = now;
    }
    session.last_reported_at = now;
    rt.store.save_session(&session)?;
    if has_semantic || was_blocked {
        let payload = SessionPayload {
            source: parse_source(&session.source),
            objective,
            current_step: step,
            status: Some(session.status),
            latest_summary: summary,
            blockers: if was_blocked { Some(Vec::new()) } else { None },
            related_issue: issue,
            related_pr: pr,
            coding: None,
            updated_at: Some(now),
            ended_at: None,
        };
        emitted = rt
            .emit(
                EventSource::SessionCli,
                ctx_for(&session),
                EventBody::SessionUpdated(payload),
            )?
            .is_some();
    }
    Ok(SessionOutcome {
        session: Some(session),
        event_emitted: emitted,
        resumed: false,
    })
}

pub async fn block(rt: &WorkspaceRuntime, req: BlockRequest) -> Result<SessionOutcome> {
    let mut session = resolve_open_session(
        rt,
        req.session.as_deref(),
        req.agent_key.as_deref(),
        req.cwd.as_deref(),
    )
    .await?
    .ok_or_else(|| anyhow!("no open session found; run `mypulse session start` first"))?;
    let now = Utc::now();
    let reason = clean(rt, Some(req.reason))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("blocker reason must not be empty"))?;
    session.status = SessionStatus::Blocked;
    if !session.blockers.contains(&reason) {
        session.blockers.push(reason);
        if session.blockers.len() > 5 {
            let overflow = session.blockers.len() - 5;
            session.blockers.drain(..overflow);
        }
    }
    session.updated_at = now;
    session.last_reported_at = now;
    rt.store.save_session(&session)?;
    let payload = SessionPayload {
        source: parse_source(&session.source),
        objective: None,
        current_step: None,
        status: Some(SessionStatus::Blocked),
        latest_summary: None,
        blockers: Some(session.blockers.clone()),
        related_issue: None,
        related_pr: None,
        coding: None,
        updated_at: Some(now),
        ended_at: None,
    };
    let emitted = rt
        .emit(
            EventSource::SessionCli,
            ctx_for(&session),
            EventBody::SessionBlocked(payload),
        )?
        .is_some();
    Ok(SessionOutcome {
        session: Some(session),
        event_emitted: emitted,
        resumed: false,
    })
}

pub async fn finish(rt: &WorkspaceRuntime, req: FinishRequest) -> Result<SessionOutcome> {
    let mut session = resolve_open_session(
        rt,
        req.session.as_deref(),
        req.agent_key.as_deref(),
        req.cwd.as_deref(),
    )
    .await?
    .ok_or_else(|| anyhow!("no open session found; run `mypulse session start` first"))?;
    let now = Utc::now();
    let summary = clean(rt, req.summary);
    if let Some(s) = &summary {
        session.latest_summary = Some(s.clone());
    }
    session.status = SessionStatus::Completed;
    session.ended_at = Some(now);
    session.updated_at = now;
    session.last_reported_at = now;
    // A manual finish of an AI coding session is explicit end evidence.
    if let Some(c) = session.coding.as_mut() {
        c.activity_state = Some(mypulse_protocol::models::CodingActivityState::Completed);
        c.state_evidence = Some(mypulse_protocol::models::StateEvidence::Observed);
        c.state_reason = Some("manual_finish".to_string());
        c.confidence = Some(mypulse_protocol::models::Confidence::High);
        c.activity_source = Some("session-cli.manual".to_string());
        c.last_activity_at = Some(now);
    }
    let coding = session.coding.clone();
    rt.store.save_session(&session)?;
    let payload = SessionPayload {
        source: parse_source(&session.source),
        objective: None,
        current_step: None,
        status: Some(SessionStatus::Completed),
        latest_summary: session.latest_summary.clone(),
        blockers: None,
        related_issue: None,
        related_pr: None,
        coding,
        updated_at: Some(now),
        ended_at: Some(now),
    };
    let emitted = rt
        .emit(
            EventSource::SessionCli,
            ctx_for(&session),
            EventBody::SessionCompleted(payload),
        )?
        .is_some();
    Ok(SessionOutcome {
        session: Some(session),
        event_emitted: emitted,
        resumed: false,
    })
}

enum TestTarget {
    Session(Box<SessionRow>),
    Workspace(Option<Box<crate::storage::WorkspaceRow>>),
}

async fn resolve_test_target(
    rt: &WorkspaceRuntime,
    session: Option<&str>,
    agent_key: Option<&str>,
    cwd: Option<&Path>,
) -> Result<TestTarget> {
    if let Some(s) = resolve_open_session(rt, session, agent_key, cwd).await? {
        return Ok(TestTarget::Session(Box::new(s)));
    }
    if let Some(needle) = session {
        // Explicit session id that may already be finished.
        let s = resolve_by_id(rt, needle)?;
        return Ok(TestTarget::Session(Box::new(s)));
    }
    let ws = resolve_workspace(rt, cwd, None).await.map(Box::new);
    Ok(TestTarget::Workspace(ws))
}

fn test_ctx(target: &TestTarget) -> EventContext {
    match target {
        TestTarget::Session(s) => ctx_for(s),
        TestTarget::Workspace(Some(w)) => EventContext {
            repository_id: Some(w.repository_id.clone()),
            local_repository_id: Some(w.local_repository_id.clone()),
            workspace_id: Some(w.workspace_id.clone()),
            session_id: None,
        },
        TestTarget::Workspace(None) => EventContext::default(),
    }
}

pub async fn test_started(rt: &WorkspaceRuntime, req: TestStartRequest) -> Result<SessionOutcome> {
    let target = resolve_test_target(
        rt,
        req.session.as_deref(),
        req.agent_key.as_deref(),
        req.cwd.as_deref(),
    )
    .await?;
    if let TestTarget::Session(s) = &target {
        touch_session(rt, &s.session_id)?;
    }
    let body = EventBody::TestStarted(TestStartedPayload {
        framework: clean(rt, req.framework.map(|f| scrub_text(&f, 120))),
        target: clean(rt, req.target.map(|f| scrub_text(&f, 120))),
    });
    let emitted = rt
        .emit(EventSource::TestReporter, test_ctx(&target), body)?
        .is_some();
    let session = match target {
        TestTarget::Session(s) => Some(*s),
        _ => None,
    };
    Ok(SessionOutcome {
        session,
        event_emitted: emitted,
        resumed: false,
    })
}

pub async fn test_completed(
    rt: &WorkspaceRuntime,
    req: TestCompleteRequest,
) -> Result<SessionOutcome> {
    let target = resolve_test_target(
        rt,
        req.session.as_deref(),
        req.agent_key.as_deref(),
        req.cwd.as_deref(),
    )
    .await?;
    let now = Utc::now();
    let framework = req
        .framework
        .as_deref()
        .map(|f| scrub_text(f, 120))
        .filter(|f| !f.is_empty());
    let target_name = clean(rt, req.target.clone());
    let summary = clean(rt, req.summary.clone());
    let status = TestStatus {
        outcome: req.outcome,
        framework: framework.clone(),
        passed: req.passed,
        failed: req.failed,
        skipped: req.skipped,
        duration_ms: req.duration_ms,
        summary: summary.clone(),
        reported_at: now,
    };
    let mut session_row = None;
    if let TestTarget::Session(s) = &target {
        let mut s = (**s).clone();
        s.test_status = Some(status.clone());
        s.updated_at = now;
        s.last_reported_at = now;
        rt.store.save_session(&s)?;
        session_row = Some(s);
    }
    let body = EventBody::TestCompleted(TestCompletedPayload {
        framework,
        target: target_name,
        outcome: req.outcome,
        passed: req.passed,
        failed: req.failed,
        skipped: req.skipped,
        duration_ms: req.duration_ms,
        summary,
    });
    let emitted = rt
        .emit(EventSource::TestReporter, test_ctx(&target), body)?
        .is_some();
    Ok(SessionOutcome {
        session: session_row,
        event_emitted: emitted,
        resumed: false,
    })
}

fn touch_session(rt: &WorkspaceRuntime, session_id: &str) -> Result<()> {
    if let Some(mut s) = rt.store.get_session(session_id)? {
        s.last_reported_at = Utc::now();
        rt.store.save_session(&s)?;
    }
    Ok(())
}

/// Keep an agent session alive without producing a protocol event. Privacy
/// preserving: prompts, tool calls and tool results are never read or stored.
pub fn heartbeat(
    rt: &WorkspaceRuntime,
    session: Option<&str>,
    agent_key: Option<&str>,
) -> Result<Option<SessionRow>> {
    let found = if let Some(needle) = session {
        rt.store.get_session(needle)?
    } else if let Some(key) = agent_key {
        rt.store.find_open_session_by_agent_key(key)?
    } else {
        None
    };
    if let Some(mut s) = found {
        s.last_reported_at = Utc::now();
        rt.store.save_session(&s)?;
        Ok(Some(s))
    } else {
        Ok(None)
    }
}

/// Expire open sessions that have not reported within `stale_seconds`.
/// Returns the number of sessions expired.
pub fn expire_stale_sessions(rt: &WorkspaceRuntime, now: DateTime<Utc>) -> Result<usize> {
    let threshold = chrono::Duration::seconds(rt.config.session.stale_seconds as i64);
    let mut expired = 0;
    for mut s in rt.store.list_sessions(false)? {
        let status = parse_session_status(s.status.as_str());
        if !status.is_open() {
            continue;
        }
        // AI coding sessions have their own evidence-based state machine
        // (hooks + observers + inactivity windows); never expire them here.
        if s.coding.is_some() {
            continue;
        }
        if now - s.last_reported_at < threshold {
            continue;
        }
        s.status = SessionStatus::Stale;
        s.ended_at = Some(now);
        s.updated_at = now;
        rt.store.save_session(&s)?;
        let payload = SessionPayload {
            source: parse_source(&s.source),
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Stale),
            latest_summary: None,
            blockers: None,
            related_issue: None,
            related_pr: None,
            coding: None,
            updated_at: Some(now),
            ended_at: Some(now),
        };
        let _ = rt.emit(
            EventSource::Daemon,
            ctx_for(&s),
            EventBody::SessionUpdated(payload),
        )?;
        expired += 1;
    }
    Ok(expired)
}

pub fn session_work_view(s: &SessionRow) -> WorkSession {
    s.to_work_session()
}
