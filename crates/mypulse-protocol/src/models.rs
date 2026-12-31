//! Core entities of the Work Event Protocol. These types are used both on the
//! wire (snapshots and API responses) and in the local registry.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::events::{EventSource, SessionStatus, TestOutcome};

/// AI coding tool that produced a coding session.
///
/// Added as an additive, optional extension on session payloads/snapshots in
/// protocol v1. Older clients and servers ignore the `coding` object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CodingTool {
    ClaudeCode,
    Codex,
}

impl CodingTool {
    pub fn as_str(&self) -> &'static str {
        match self {
            CodingTool::ClaudeCode => "claude-code",
            CodingTool::Codex => "codex",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            CodingTool::ClaudeCode => "Claude Code",
            CodingTool::Codex => "Codex",
        }
    }

    pub fn parse(value: &str) -> Option<CodingTool> {
        match value {
            "claude-code" => Some(CodingTool::ClaudeCode),
            "codex" => Some(CodingTool::Codex),
            _ => None,
        }
    }
}

/// Coarse state of an AI coding tool session. Deliberately separate from the
/// MyPulse work-session lifecycle (`WorkSession.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CodingActivityState {
    /// Recent observable work activity exists.
    Active,
    /// The session exists but has had no recent activity.
    Idle,
    /// There is explicit evidence that the session ended.
    Completed,
    /// The state cannot be determined reliably.
    Unknown,
}

impl CodingActivityState {
    pub fn as_str(&self) -> &'static str {
        match self {
            CodingActivityState::Active => "active",
            CodingActivityState::Idle => "idle",
            CodingActivityState::Completed => "completed",
            CodingActivityState::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(CodingActivityState::Active),
            "idle" => Some(CodingActivityState::Idle),
            "completed" => Some(CodingActivityState::Completed),
            "unknown" => Some(CodingActivityState::Unknown),
            _ => None,
        }
    }
}

/// How a state was obtained: directly reported by the tool (`observed`) or
/// derived from local metadata, process state or time windows (`inferred`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StateEvidence {
    Observed,
    Inferred,
}

impl StateEvidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            StateEvidence::Observed => "observed",
            StateEvidence::Inferred => "inferred",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl Confidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            Confidence::High => "high",
            Confidence::Medium => "medium",
            Confidence::Low => "low",
        }
    }
}

/// Privacy-preserving metadata about an AI coding activity session. Only
/// metadata is represented here: no prompts, messages, source code, diffs,
/// command lines, environment variables or absolute paths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CodingSessionMeta {
    pub tool: CodingTool,
    /// Identifier assigned by the coding tool itself (Claude Code session id
    /// or Codex thread id). Opaque; never a prompt or title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_state: Option<CodingActivityState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_evidence: Option<StateEvidence>,
    /// Short machine-readable reason for the current state, e.g.
    /// `hook_prompt_submitted`, `hook_turn_stopped`, `hook_session_end`,
    /// `process_exited`, `inactivity_timeout`, `provider_disabled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<Confidence>,
    /// Provider channel that produced the observation, e.g.
    /// `claude-code.hooks`, `claude-code.session-registry`, `codex.hooks`,
    /// `codex.rollout-metadata`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_source: Option<String>,
    /// Version of the observed coding tool, only when the tool itself reported
    /// it (hook payload, session registry or rollout metadata).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_version: Option<String>,
    /// Whether the session runs in a linked worktree (`false` = main worktree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_worktree: Option<bool>,
    /// Number of files currently modified/staged/untracked in the associated
    /// worktree (from the existing Git watcher). Counts only, never paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_files_changed: Option<u32>,
    /// Deterministic, rule-generated activity description. Never an LLM
    /// summary and never derived from prompts or source code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_summary: Option<String>,
    /// Last observed activity time of the coding session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<DateTime<Utc>>,
}

/// Member as exposed by the server API. `github_login` links GitHub activity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemberView {
    pub id: String,
    pub name: String,
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}

/// Device descriptor reported by a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceDescriptor {
    pub name: String,
    pub os: String,
    pub arch: String,
    pub agent_version: String,
}

/// Fine-grained device presence. `online` is true only for `working`/`idle`;
/// online does not imply that the member is actively working.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DevicePresence {
    /// Online and has at least one open work session.
    Working,
    /// Online but no open work session.
    Idle,
    /// Gracefully shut down (explicit offline notification).
    Stopped,
    /// Heartbeat overdue after a connection interruption; not yet timed out.
    Unknown,
    /// Offline after heartbeat timeout, never seen or revoked.
    #[default]
    Offline,
}

impl DevicePresence {
    pub fn is_online(self) -> bool {
        matches!(self, DevicePresence::Working | DevicePresence::Idle)
    }
}

/// Device as exposed by the server API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceView {
    pub device_id: String,
    pub member_id: String,
    pub name: String,
    pub os: String,
    pub arch: String,
    pub agent_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname_hash: Option<String>,
    pub online: bool,
    /// Distinguishes working / idle / stopped / unknown / offline.
    #[serde(default)]
    pub presence: DevicePresence,
    pub paused: bool,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub last_sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_events: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online_since: Option<DateTime<Utc>>,
}

/// Sharing visibility of a logical repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryVisibility {
    /// Only the owning member (and admins) can see this repository's data.
    Private,
    /// Visible to every member of the team.
    #[default]
    Team,
}

impl RepositoryVisibility {
    pub fn as_str(self) -> &'static str {
        match self {
            RepositoryVisibility::Private => "private",
            RepositoryVisibility::Team => "team",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "private" => Some(RepositoryVisibility::Private),
            "team" => Some(RepositoryVisibility::Team),
            _ => None,
        }
    }
}

/// A logical repository, shared across members and clones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryView {
    /// Canonical repository id (`repo_<hash>` or `local_<uuid>`).
    pub repository_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_remote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub has_remote: bool,
    pub first_seen_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Sharing visibility (`private` or `team`).
    #[serde(default)]
    pub visibility: RepositoryVisibility,
    /// Member who first reported this repository (its owner for visibility).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_member_id: Option<String>,
    #[serde(default)]
    pub active_members: Vec<String>,
    #[serde(default)]
    pub active_workspaces: u32,
    #[serde(default)]
    pub open_sessions: u32,
    #[serde(default)]
    pub issues: Vec<GitHubIssueRef>,
    #[serde(default)]
    pub pull_requests: Vec<GitHubPullRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_status: Option<CiStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryDescriptor {
    pub local_repository_id: String,
    /// Stable logical repository id shared across clones and members.
    pub repository_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_remote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub has_remote: bool,
    pub worktree_count: u32,
}

/// A local clone registered on a device (local-only entity, never sent with
/// its absolute path).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LocalRepository {
    pub local_repository_id: String,
    pub repository_id: String,
    pub canonical_remote: Option<String>,
    pub name: String,
    pub root_path: String,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
}

/// Snapshot of one worktree as reported by a client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeSnapshot {
    pub workspace_id: String,
    pub local_repository_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
    pub detached: bool,
    pub is_main: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<u32>,
    pub modified_files: u32,
    pub staged_files: u32,
    pub untracked_files: u32,
    pub added_lines: u32,
    pub deleted_lines: u32,
    pub has_uncommitted_changes: bool,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<DateTime<Utc>>,
    pub outside_authorized_roots: bool,
    pub active: bool,
}

/// Projected state of one worktree on the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceState {
    pub workspace_id: String,
    pub repository_id: String,
    pub local_repository_id: String,
    pub member_id: String,
    pub device_id: String,
    pub member_name: String,
    pub repository_name: String,
    pub branch: Option<String>,
    pub head_commit: Option<String>,
    pub detached: bool,
    pub is_main: bool,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub modified_files: u32,
    pub staged_files: u32,
    pub untracked_files: u32,
    pub added_lines: u32,
    pub deleted_lines: u32,
    pub has_uncommitted_changes: bool,
    pub changed_files: Vec<String>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub last_sequence: u64,
    pub active: bool,
    pub open_sessions: Vec<WorkSession>,
}

/// A work session as exposed in API responses and snapshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkSession {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub source: EventSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_step: Option<String>,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_summary: Option<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_issue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_pr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_status: Option<TestStatus>,
    /// Additive AI coding activity metadata (absent for human/CLI sessions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding: Option<CodingSessionMeta>,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TestStatus {
    pub outcome: TestOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub reported_at: DateTime<Utc>,
}

/// GitHub issue summary linked to a repository.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GitHubIssueRef {
    pub number: u64,
    pub title: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// GitHub pull request summary linked to a repository.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GitHubPullRef {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub head_ref: Option<String>,
    pub base_ref: Option<String>,
    pub merged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CiStatus {
    pub status: String,
    pub conclusion: Option<String>,
    pub name: Option<String>,
    pub url: Option<String>,
    pub updated_at: DateTime<Utc>,
}
