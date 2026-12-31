//! Claude Code activity provider.
//!
//! Sources (verified against Claude Code 2.1.358):
//! 1. Official Claude Code hooks (configured explicitly in `settings.json`):
//!    `SessionStart`, `UserPromptSubmit`, `Stop`, `SessionEnd` and
//!    `Notification` (`permission_prompt`). These are **observed** evidence.
//! 2. Local session registry metadata under `<config>/sessions/*.json`
//!    (`pid`, `sessionId`, `cwd`, `startedAt`, `updatedAt`, `status`,
//!    `version`). This is a low-intrusion fallback producing **inferred**
//!    evidence (and process-exit detection via PID liveness).
//!
//! Only metadata fields are read. Prompt text, tool inputs/outputs, assistant
//! messages and transcript contents are never read, stored or uploaded.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use mypulse_protocol::models::{CodingActivityState, CodingTool, Confidence, StateEvidence};
use serde_json::{json, Value};

use super::{
    file_fingerprint, ActivityProvider, FileFingerprint, Observation, ProviderContext,
    ProviderReport,
};
use crate::adapters::{payload_str, AdapterInput};

/// Highest Claude Code major version whose session registry layout has been
/// verified for passive observation. Unknown/newer majors are skipped rather
/// than guessed.
pub const VERIFIED_REGISTRY_MAJOR: u64 = 2;

fn ms_to_utc(ms: u64) -> Option<DateTime<Utc>> {
    if ms == 0 {
        return None;
    }
    DateTime::<Utc>::from_timestamp_millis(ms as i64)
}

fn system_time_to_utc(t: SystemTime) -> DateTime<Utc> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| DateTime::<Utc>::from_timestamp(d.as_secs() as i64, d.subsec_nanos()))
        .unwrap_or_else(Utc::now)
}

/// Map an official Claude Code hook payload to a normalized observation.
/// Unknown events are ignored; prompt/tool fields are never read.
pub fn observation_from_hook(
    input: &AdapterInput,
    objective: Option<String>,
    now: DateTime<Utc>,
) -> Option<Observation> {
    let payload = &input.payload;
    let event = input
        .event_name
        .clone()
        .or_else(|| payload_str(payload, &["hook_event_name"]).map(String::from))?;
    let session_id = payload_str(payload, &["session_id"])?.to_string();
    let cwd = payload_str(payload, &["cwd"])
        .map(PathBuf::from)
        .or_else(|| input.cwd.clone())?;
    let (state, reason) = match event.as_str() {
        "SessionStart" => {
            let source = payload_str(payload, &["source"]).unwrap_or("startup");
            let reason = if source == "resume" {
                "hook_session_resumed"
            } else if source == "compact" {
                "hook_session_compacted"
            } else {
                "hook_session_start"
            };
            (CodingActivityState::Active, reason)
        }
        "UserPromptSubmit" => (CodingActivityState::Active, "hook_prompt_submitted"),
        "Stop" | "StopFailure" => (CodingActivityState::Idle, "hook_turn_stopped"),
        "Interrupt" => (CodingActivityState::Idle, "hook_turn_interrupted"),
        "SessionEnd" => (CodingActivityState::Completed, "hook_session_end"),
        "Notification" | "PermissionRequest" => {
            let kind = payload
                .get("notification_type")
                .and_then(|v| v.as_str())
                .or_else(|| payload.get("notificationType").and_then(|v| v.as_str()));
            let waiting = matches!(
                kind,
                Some("permission_prompt")
                    | Some("agent_needs_input")
                    | Some("agent_needs_approval")
                    | Some("elicitation_dialog")
            ) || (kind.is_none() && event == "PermissionRequest");
            if waiting {
                (CodingActivityState::Active, "hook_waiting_for_approval")
            } else {
                return None;
            }
        }
        // Only active if the user explicitly configured tool-level hooks;
        // MyPulse's installer never installs these by default.
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => {
            (CodingActivityState::Active, "hook_tool_use")
        }
        _ => return None,
    };
    let tool_version = payload_str(
        payload,
        &["claude_code_version", "version", "model_version"],
    )
    .map(String::from);
    Some(Observation {
        tool: CodingTool::ClaudeCode,
        native_session_id: session_id,
        cwd,
        state,
        evidence: StateEvidence::Observed,
        reason: reason.to_string(),
        confidence: Confidence::High,
        source: "claude-code.hooks".to_string(),
        tool_version,
        started_at: if event == "SessionStart" {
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
struct RegistryEntry {
    pid: u32,
    session_id: String,
    cwd: PathBuf,
    started_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
    status: Option<String>,
    version: Option<String>,
    mtime: SystemTime,
}

fn parse_registry_entry(raw: &str, mtime: SystemTime) -> Result<RegistryEntry, String> {
    let value: Value = serde_json::from_str(raw).map_err(|e| format!("invalid json: {e}"))?;
    let pid = value
        .get("pid")
        .and_then(|v| v.as_u64())
        .filter(|p| *p > 0 && *p <= u32::MAX as u64)
        .ok_or_else(|| "missing pid".to_string())? as u32;
    let session_id = value
        .get("sessionId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing sessionId".to_string())?
        .to_string();
    let cwd = value
        .get("cwd")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing cwd".to_string())?;
    let version = value
        .get("version")
        .and_then(|v| v.as_str())
        .map(String::from);
    if let Some(v) = &version {
        let major = v.split('.').next().and_then(|s| s.parse::<u64>().ok());
        if major != Some(VERIFIED_REGISTRY_MAJOR) {
            return Err(format!("unsupported_version:{v}"));
        }
    }
    Ok(RegistryEntry {
        pid: pid as u32,
        session_id,
        cwd: PathBuf::from(cwd),
        started_at: value
            .get("startedAt")
            .and_then(|v| v.as_u64())
            .and_then(ms_to_utc),
        updated_at: value
            .get("updatedAt")
            .and_then(|v| v.as_u64())
            .and_then(ms_to_utc),
        status: value
            .get("status")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty()),
        version,
        mtime,
    })
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: kill(pid, 0) performs only an existence/permission check.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    // Liveness is not observable on unsupported platforms; treat as alive so
    // state falls back to status/time-window inference instead of guessing.
    true
}

/// Passive observer for Claude Code's session registry.
pub struct ClaudeObserver {
    cache: HashMap<PathBuf, (FileFingerprint, Result<RegistryEntry, String>)>,
}

impl Default for ClaudeObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeObserver {
    pub fn new() -> Self {
        ClaudeObserver {
            cache: HashMap::new(),
        }
    }
}

impl ActivityProvider for ClaudeObserver {
    fn id(&self) -> &'static str {
        super::PROVIDER_CLAUDE_CODE
    }

    fn collect(&mut self, ctx: &ProviderContext) -> ProviderReport {
        let registry_dir = ctx.claude_config_dir.join("sessions");
        let mut report = ProviderReport::default();
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        let mut entries_seen = 0usize;
        let mut unreadable = 0usize;
        let mut unsupported = 0usize;
        let mut versions: Vec<String> = Vec::new();
        let mut skip_keys: Vec<PathBuf> = Vec::new();
        let mut by_session: HashMap<String, (DateTime<Utc>, Observation)> = HashMap::new();

        if registry_dir.is_dir() {
            let lookback = chrono::Duration::seconds(ctx.lookback_seconds as i64);
            let cutoff = ctx.now - lookback;
            if let Ok(read) = std::fs::read_dir(&registry_dir) {
                let mut files: Vec<(PathBuf, SystemTime, FileFingerprint)> = Vec::new();
                for entry in read.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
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
                files.sort_by_key(|(p, _, _)| p.clone());
                files.truncate(300);
                for (path, mtime, fp) in files {
                    seen_paths.insert(path.clone());
                    entries_seen += 1;
                    let cached = self
                        .cache
                        .get(&path)
                        .filter(|(f, _)| *f == fp)
                        .map(|(_, e)| e.clone());
                    let parsed = match cached {
                        Some(e) => e,
                        None => {
                            let res = if fp.len > 128 * 1024 {
                                Err("registry entry too large".to_string())
                            } else {
                                std::fs::read_to_string(&path)
                                    .map_err(|e| format!("read error: {e}"))
                                    .and_then(|raw| parse_registry_entry(&raw, mtime))
                            };
                            if let Ok(entry) = &res {
                                if let Some(v) = &entry.version {
                                    if !versions.contains(v) {
                                        versions.push(v.clone());
                                    }
                                }
                            }
                            let cacheable = res.clone();
                            self.cache.insert(path.clone(), (fp, cacheable));
                            res
                        }
                    };
                    let entry = match parsed {
                        Ok(e) => e,
                        Err(e) => {
                            if e.starts_with("unsupported_version") {
                                unsupported += 1;
                            } else {
                                unreadable += 1;
                            }
                            continue;
                        }
                    };
                    let alive = pid_alive(entry.pid);
                    let last_activity = entry
                        .updated_at
                        .unwrap_or_else(|| system_time_to_utc(entry.mtime));
                    let age = ctx.now.signed_duration_since(last_activity).num_seconds();
                    let (state, reason, confidence, ended_at) = if !alive {
                        (
                            CodingActivityState::Unknown,
                            "process_exited",
                            Confidence::High,
                            Some(last_activity),
                        )
                    } else {
                        match entry.status.as_deref() {
                            Some("idle") => (
                                CodingActivityState::Idle,
                                "registry_status_idle",
                                Confidence::Medium,
                                None,
                            ),
                            Some("busy") | Some("running") | Some("working") | Some("active") => (
                                CodingActivityState::Active,
                                "registry_status_busy",
                                Confidence::Medium,
                                None,
                            ),
                            Some("waiting") | Some("waiting_for_approval") => (
                                CodingActivityState::Active,
                                "registry_waiting",
                                Confidence::Medium,
                                None,
                            ),
                            _ => {
                                if age <= ctx.active_window_seconds as i64 {
                                    (
                                        CodingActivityState::Active,
                                        "registry_recent_metadata",
                                        Confidence::Low,
                                        None,
                                    )
                                } else {
                                    (
                                        CodingActivityState::Idle,
                                        "registry_status_unknown_inactive",
                                        Confidence::Low,
                                        None,
                                    )
                                }
                            }
                        }
                    };
                    let obs = Observation {
                        tool: CodingTool::ClaudeCode,
                        native_session_id: entry.session_id.clone(),
                        cwd: entry.cwd.clone(),
                        state,
                        evidence: StateEvidence::Inferred,
                        reason: reason.to_string(),
                        confidence,
                        source: "claude-code.session-registry".to_string(),
                        tool_version: entry.version.clone(),
                        started_at: entry.started_at,
                        last_activity_at: last_activity,
                        ended_at,
                        objective: None,
                    };
                    match by_session.get(&entry.session_id) {
                        Some((prev_last, _)) if *prev_last >= last_activity => {}
                        _ => {
                            by_session.insert(entry.session_id.clone(), (last_activity, obs));
                        }
                    }
                }
            }
        }

        // Registry entries that disappeared since the previous tick: the
        // Claude Code process cleaned up its session file. Without a SessionEnd
        // hook this is inferred end evidence (state unknown, not completed).
        for path in self.cache.keys() {
            if !seen_paths.contains(path) {
                skip_keys.push(path.clone());
            }
        }
        for path in skip_keys {
            if let Some((_, Ok(entry))) = self.cache.remove(&path) {
                let last_activity = entry
                    .updated_at
                    .unwrap_or_else(|| system_time_to_utc(entry.mtime));
                let obs = Observation {
                    tool: CodingTool::ClaudeCode,
                    native_session_id: entry.session_id.clone(),
                    cwd: entry.cwd.clone(),
                    state: CodingActivityState::Unknown,
                    evidence: StateEvidence::Inferred,
                    reason: "registry_entry_gone".to_string(),
                    confidence: Confidence::Medium,
                    source: "claude-code.session-registry".to_string(),
                    tool_version: entry.version.clone(),
                    started_at: entry.started_at,
                    last_activity_at: last_activity,
                    ended_at: Some(last_activity),
                    objective: None,
                };
                by_session
                    .entry(entry.session_id.clone())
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
            "channel": "session-registry",
            "registry_dir": registry_dir,
            "registry_present": registry_dir.is_dir(),
            "entries_seen": entries_seen,
            "entries_observed": report.observations.len(),
            "unreadable_entries": unreadable,
            "unsupported_version_entries": unsupported,
            "versions_seen": versions,
        });
        report
    }
}

/// Check whether a directory looks like a Claude Code config dir (used by
/// diagnostics only; never modifies anything).
pub fn config_dir_present(dir: &Path) -> bool {
    dir.join("settings.json").is_file() || dir.join("sessions").is_dir()
}
