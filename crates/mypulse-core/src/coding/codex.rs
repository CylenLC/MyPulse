//! Codex activity provider.
//!
//! Sources (verified against codex-cli 0.159.0):
//! 1. Official Codex hooks (`$CODEX_HOME/hooks.json` or inline `[hooks]`):
//!    `SessionStart`, `UserPromptSubmit`, `Stop`, `SessionEnd`, `Interrupt`,
//!    `PermissionRequest`. These are **observed** evidence. Codex requires the
//!    user to trust newly installed non-managed hooks (via `/hooks` or
//!    `--dangerously-bypass-hook-trust` for automation).
//! 2. Legacy `notify` payload (`agent-turn-complete`), still accepted.
//! 3. Rollout metadata files under `$CODEX_HOME/sessions/YYYY/MM/DD/*.jsonl`:
//!    only the first `session_meta` line is read once per file (id, cwd,
//!    timestamp, cli_version, source); activity is inferred from file mtime.
//!    No conversation, prompt, tool or assistant content is ever read.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike, Local, TimeZone, Utc};
use mypulse_protocol::models::{CodingActivityState, CodingTool, Confidence, StateEvidence};
use serde_json::{json, Value};

use super::{
    file_fingerprint, ActivityProvider, FileFingerprint, Observation, ProviderContext,
    ProviderReport,
};
use crate::adapters::{payload_str, AdapterInput};

fn system_time_to_utc(t: SystemTime) -> DateTime<Utc> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| DateTime::<Utc>::from_timestamp(d.as_secs() as i64, d.subsec_nanos()))
        .unwrap_or_else(Utc::now)
}

/// Map an official Codex hook payload (or legacy notify payload) to a
/// normalized observation. Message and prompt fields are never read.
pub fn observation_from_hook(
    input: &AdapterInput,
    objective: Option<String>,
    now: DateTime<Utc>,
) -> Option<Observation> {
    let payload = &input.payload;
    let event = input.event_name.clone().or_else(|| {
        payload_str(payload, &["hook_event_name", "type", "event"]).map(String::from)
    })?;
    let session_id = payload_str(payload, &["session_id", "thread-id", "thread_id"])?.to_string();
    let cwd = payload_str(payload, &["cwd"])
        .map(PathBuf::from)
        .or_else(|| input.cwd.clone())?;
    let mut source = "codex.hooks";
    let (state, reason) = match event.as_str() {
        "SessionStart" | "session.start" | "thread.started" => {
            let source_kind = payload_str(payload, &["source"]).unwrap_or("startup");
            let reason = if source_kind == "resume" {
                "hook_session_resumed"
            } else if source_kind == "compact" {
                "hook_session_compacted"
            } else {
                "hook_session_start"
            };
            (CodingActivityState::Active, reason)
        }
        "UserPromptSubmit" => (CodingActivityState::Active, "hook_prompt_submitted"),
        "Stop" => (CodingActivityState::Idle, "hook_turn_stopped"),
        "Interrupt" => (CodingActivityState::Idle, "hook_turn_interrupted"),
        "SessionEnd" | "session.end" | "session.finish" => {
            (CodingActivityState::Completed, "hook_session_end")
        }
        "PermissionRequest" => (CodingActivityState::Active, "hook_waiting_for_approval"),
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => {
            (CodingActivityState::Active, "hook_tool_use")
        }
        "agent-turn-complete" => {
            source = "codex.notify";
            (CodingActivityState::Idle, "notify_turn_complete")
        }
        "agent-turn-failed" => {
            source = "codex.notify";
            (CodingActivityState::Idle, "notify_turn_failed")
        }
        _ => return None,
    };
    Some(Observation {
        tool: CodingTool::Codex,
        native_session_id: session_id,
        cwd,
        state,
        evidence: StateEvidence::Observed,
        reason: reason.to_string(),
        confidence: Confidence::High,
        source: source.to_string(),
        tool_version: payload_str(payload, &["codex_version", "cli_version", "version"])
            .map(String::from),
        started_at: if matches!(
            event.as_str(),
            "SessionStart" | "session.start" | "thread.started"
        ) {
            Some(now)
        } else {
            None
        },
        last_activity_at: now,
        ended_at: if state == CodingActivityState::Completed {
            Some(now)
        } else {
            None
        },
        objective,
    })
}

#[derive(Debug, Clone)]
struct RolloutHeader {
    session_id: String,
    cwd: PathBuf,
    started_at: Option<DateTime<Utc>>,
    cli_version: Option<String>,
    source: Option<String>,
}

fn parse_rollout_header(line: &str) -> Result<RolloutHeader, String> {
    let value: Value = serde_json::from_str(line).map_err(|e| format!("invalid json: {e}"))?;
    let ty = value.get("type").and_then(|v| v.as_str());
    let payload = value
        .get("payload")
        .filter(|p| p.is_object())
        .unwrap_or(&value);
    let payload_ty = payload.get("type").and_then(|v| v.as_str());
    if ty != Some("session_meta") && payload_ty != Some("session_meta") {
        return Err("first line is not session_meta".to_string());
    }
    let session_id = payload
        .get("id")
        .and_then(|v| v.as_str())
        .or_else(|| payload.get("session_id").and_then(|v| v.as_str()))
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing session id".to_string())?
        .to_string();
    let cwd = payload
        .get("cwd")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing cwd".to_string())?;
    let started_at = payload
        .get("timestamp")
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc))
        .or_else(|| {
            value
                .get("timestamp")
                .and_then(|v| v.as_str())
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc))
        });
    Ok(RolloutHeader {
        session_id,
        cwd: PathBuf::from(cwd),
        started_at,
        cli_version: payload
            .get("cli_version")
            .and_then(|v| v.as_str())
            .map(String::from),
        source: payload
            .get("source")
            .or_else(|| payload.get("originator"))
            .and_then(|v| v.as_str())
            .map(String::from),
    })
}

fn read_first_line(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open error: {e}"))?;
    // Cap the read so a malformed/huge first line can never cause large I/O.
    let mut reader = BufReader::new(file.take(64 * 1024));
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("read error: {e}"))?;
    if line.trim().is_empty() {
        return Err("empty file".to_string());
    }
    Ok(line)
}

/// Candidate date directories (local and UTC today/yesterday) under
/// `$CODEX_HOME/sessions`.
fn candidate_dirs(sessions_dir: &Path, now: DateTime<Utc>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |y: i32, m: u32, d: u32| {
        let p = sessions_dir
            .join(format!("{y:04}"))
            .join(format!("{m:02}"))
            .join(format!("{d:02}"));
        if !out.contains(&p) && p.is_dir() {
            out.push(p);
        }
    };
    let local = now.with_timezone(&Local);
    let utc = now;
    let dates = [
        (local.year(), local.month(), local.day()),
        (utc.year(), utc.month(), utc.day()),
    ];
    for (y, m, d) in dates {
        push(y, m, d);
        // Previous day in the same timezone.
        if let Some(prev) = Local
            .with_ymd_and_hms(y, m, d, 12, 0, 0)
            .single()
            .and_then(|dt| dt.checked_sub_days(chrono::Days::new(1)))
        {
            push(prev.year(), prev.month(), prev.day());
        }
        if let Some(prev) = Utc
            .with_ymd_and_hms(y, m, d, 12, 0, 0)
            .single()
            .and_then(|dt| dt.checked_sub_days(chrono::Days::new(1)))
        {
            push(prev.year(), prev.month(), prev.day());
        }
    }
    out
}

/// Passive observer for Codex rollout metadata files.
pub struct CodexObserver {
    cache: HashMap<PathBuf, (FileFingerprint, Result<RolloutHeader, String>)>,
}

impl Default for CodexObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexObserver {
    pub fn new() -> Self {
        CodexObserver {
            cache: HashMap::new(),
        }
    }
}

impl ActivityProvider for CodexObserver {
    fn id(&self) -> &'static str {
        super::PROVIDER_CODEX
    }

    fn collect(&mut self, ctx: &ProviderContext) -> ProviderReport {
        let sessions_dir = ctx.codex_home.join("sessions");
        let mut report = ProviderReport::default();
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        let mut files_seen = 0usize;
        let mut unreadable = 0usize;
        let mut versions: Vec<String> = Vec::new();
        let mut sources: Vec<String> = Vec::new();
        let mut by_session: HashMap<String, (DateTime<Utc>, Observation)> = HashMap::new();
        let cutoff = ctx.now - chrono::Duration::seconds(ctx.lookback_seconds as i64);

        if sessions_dir.is_dir() {
            let mut files: Vec<(PathBuf, SystemTime, FileFingerprint)> = Vec::new();
            for dir in candidate_dirs(&sessions_dir, ctx.now) {
                let Ok(read) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in read.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                        continue;
                    }
                    let Ok(meta) = entry.metadata() else {
                        continue;
                    };
                    if !meta.is_file() {
                        continue;
                    }
                    let mtime = meta.modified().unwrap_or(SystemTime::now());
                    if system_time_to_utc(mtime) < cutoff {
                        continue;
                    }
                    files.push((path, mtime, file_fingerprint(&meta)));
                }
            }
            files.sort_by_key(|(_, mtime, _)| std::cmp::Reverse(*mtime));
            files.truncate(200);
            for (path, mtime, fp) in files {
                seen_paths.insert(path.clone());
                files_seen += 1;
                let cached = self
                    .cache
                    .get(&path)
                    .filter(|(f, _)| *f == fp)
                    .map(|(_, h)| h.clone());
                let header = match cached {
                    Some(h) => h,
                    None => {
                        // Rotation/truncation/same-second rewrite: any change of
                        // inode, size or mtime invalidates the cached header.
                        let res = read_first_line(&path).and_then(|l| parse_rollout_header(&l));
                        self.cache.insert(path.clone(), (fp, res.clone()));
                        res
                    }
                };
                let header = match header {
                    Ok(h) => h,
                    Err(_) => {
                        unreadable += 1;
                        continue;
                    }
                };
                if let Some(v) = &header.cli_version {
                    if !versions.contains(v) {
                        versions.push(v.clone());
                    }
                }
                if let Some(s) = &header.source {
                    if !sources.contains(s) {
                        sources.push(s.clone());
                    }
                }
                let last_activity = system_time_to_utc(mtime);
                let age = ctx.now.signed_duration_since(last_activity).num_seconds();
                let (state, reason, confidence, ended_at) = if age
                    <= ctx.active_window_seconds as i64
                {
                    (
                        CodingActivityState::Active,
                        "rollout_recent_activity",
                        Confidence::Medium,
                        None,
                    )
                } else if age <= ctx.abandoned_after_seconds.max(ctx.idle_after_seconds) as i64 {
                    (
                        CodingActivityState::Idle,
                        "rollout_inactive",
                        Confidence::Low,
                        None,
                    )
                } else {
                    (
                        CodingActivityState::Unknown,
                        "rollout_inactivity_timeout",
                        Confidence::Low,
                        Some(last_activity),
                    )
                };
                let obs = Observation {
                    tool: CodingTool::Codex,
                    native_session_id: header.session_id.clone(),
                    cwd: header.cwd.clone(),
                    state,
                    evidence: StateEvidence::Inferred,
                    reason: reason.to_string(),
                    confidence,
                    source: "codex.rollout-metadata".to_string(),
                    tool_version: header.cli_version.clone(),
                    started_at: header.started_at,
                    last_activity_at: last_activity,
                    ended_at,
                    objective: None,
                };
                match by_session.get(&header.session_id) {
                    Some((prev_last, _)) if *prev_last >= last_activity => {}
                    _ => {
                        by_session.insert(header.session_id.clone(), (last_activity, obs));
                    }
                }
            }
        }

        // Files that vanished since the previous tick (deleted/archived).
        let vanished: Vec<PathBuf> = self
            .cache
            .keys()
            .filter(|p| !seen_paths.contains(*p))
            .cloned()
            .collect();
        for path in vanished {
            if path.exists() {
                // Still exists but aged out of the lookback window; drop from
                // cache silently.
                self.cache.remove(&path);
                continue;
            }
            if let Some((_, Ok(header))) = self.cache.remove(&path) {
                let last_activity = chrono::Utc::now();
                let obs = Observation {
                    tool: CodingTool::Codex,
                    native_session_id: header.session_id.clone(),
                    cwd: header.cwd.clone(),
                    state: CodingActivityState::Unknown,
                    evidence: StateEvidence::Inferred,
                    reason: "rollout_removed".to_string(),
                    confidence: Confidence::Low,
                    source: "codex.rollout-metadata".to_string(),
                    tool_version: header.cli_version.clone(),
                    started_at: header.started_at,
                    last_activity_at: last_activity,
                    ended_at: Some(last_activity),
                    objective: None,
                };
                by_session
                    .entry(header.session_id.clone())
                    .or_insert((last_activity, obs));
            }
        }

        report.observations = by_session.into_values().map(|(_, o)| o).collect();
        report.observations.sort_by(|a, b| {
            b.last_activity_at
                .cmp(&a.last_activity_at)
                .then_with(|| a.native_session_id.cmp(&b.native_session_id))
        });
        report.diagnostics = json!({
            "channel": "rollout-metadata",
            "sessions_dir": sessions_dir,
            "sessions_dir_present": sessions_dir.is_dir(),
            "files_seen": files_seen,
            "sessions_observed": report.observations.len(),
            "unreadable_headers": unreadable,
            "versions_seen": versions,
            "sources_seen": sources,
            "note": "reads only the first session_meta line once per file; activity inferred from file mtime",
        });
        report
    }
}
