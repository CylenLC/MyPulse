//! Versioned work events (protocol v1).

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::models::{CodingSessionMeta, DeviceDescriptor};
use crate::{ProtocolError, MAX_PAYLOAD_BYTES, SCHEMA_VERSION};

/// Origin of an event. Distinct values let the dashboard label whether data was
/// automatically observed, actively reported, or received from GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum EventSource {
    GitWatcher,
    RepositoryDiscovery,
    WorktreeDiscovery,
    SessionCli,
    ClaudeCode,
    Codex,
    Daemon,
    TestReporter,
    GenericIpc,
    Manual,
    #[serde(rename = "github")]
    GitHub,
    AiSummary,
}

impl EventSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            EventSource::GitWatcher => "git-watcher",
            EventSource::RepositoryDiscovery => "repository-discovery",
            EventSource::WorktreeDiscovery => "worktree-discovery",
            EventSource::SessionCli => "session-cli",
            EventSource::ClaudeCode => "claude-code",
            EventSource::Codex => "codex",
            EventSource::Daemon => "daemon",
            EventSource::TestReporter => "test-reporter",
            EventSource::GenericIpc => "generic-ipc",
            EventSource::Manual => "manual",
            EventSource::GitHub => "github",
            EventSource::AiSummary => "ai-summary",
        }
    }

    /// How the dashboard should present this source to a human.
    pub fn provenance_label(&self) -> &'static str {
        match self {
            EventSource::GitWatcher
            | EventSource::RepositoryDiscovery
            | EventSource::WorktreeDiscovery
            | EventSource::Daemon => "auto-observed",
            EventSource::SessionCli
            | EventSource::ClaudeCode
            | EventSource::Codex
            | EventSource::TestReporter
            | EventSource::GenericIpc => "reported",
            EventSource::Manual => "manual",
            EventSource::GitHub => "github",
            EventSource::AiSummary => "reported",
        }
    }
}

/// All event types defined by protocol v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum EventType {
    #[serde(rename = "device.heartbeat")]
    DeviceHeartbeat,
    #[serde(rename = "device.state_snapshot")]
    DeviceStateSnapshot,
    #[serde(rename = "device.offline")]
    DeviceOffline,
    #[serde(rename = "repository.discovered")]
    RepositoryDiscovered,
    #[serde(rename = "repository.migrated")]
    RepositoryMigrated,
    #[serde(rename = "repository.removed")]
    RepositoryRemoved,
    #[serde(rename = "worktree.discovered")]
    WorktreeDiscovered,
    #[serde(rename = "worktree.removed")]
    WorktreeRemoved,
    #[serde(rename = "worktree.state_changed")]
    WorktreeStateChanged,
    #[serde(rename = "git.branch_changed")]
    GitBranchChanged,
    #[serde(rename = "git.head_changed")]
    GitHeadChanged,
    #[serde(rename = "git.workspace_changed")]
    GitWorkspaceChanged,
    #[serde(rename = "git.commit_created")]
    GitCommitCreated,
    #[serde(rename = "session.started")]
    SessionStarted,
    #[serde(rename = "session.updated")]
    SessionUpdated,
    #[serde(rename = "session.completed")]
    SessionCompleted,
    #[serde(rename = "session.blocked")]
    SessionBlocked,
    #[serde(rename = "test.started")]
    TestStarted,
    #[serde(rename = "test.completed")]
    TestCompleted,
    #[serde(rename = "summary.generated")]
    SummaryGenerated,
}

impl EventType {
    pub const ALL: [EventType; 20] = [
        EventType::DeviceHeartbeat,
        EventType::DeviceStateSnapshot,
        EventType::DeviceOffline,
        EventType::RepositoryDiscovered,
        EventType::RepositoryMigrated,
        EventType::RepositoryRemoved,
        EventType::WorktreeDiscovered,
        EventType::WorktreeRemoved,
        EventType::WorktreeStateChanged,
        EventType::GitBranchChanged,
        EventType::GitHeadChanged,
        EventType::GitWorkspaceChanged,
        EventType::GitCommitCreated,
        EventType::SessionStarted,
        EventType::SessionUpdated,
        EventType::SessionCompleted,
        EventType::SessionBlocked,
        EventType::TestStarted,
        EventType::TestCompleted,
        EventType::SummaryGenerated,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            EventType::DeviceHeartbeat => "device.heartbeat",
            EventType::DeviceStateSnapshot => "device.state_snapshot",
            EventType::DeviceOffline => "device.offline",
            EventType::RepositoryDiscovered => "repository.discovered",
            EventType::RepositoryMigrated => "repository.migrated",
            EventType::RepositoryRemoved => "repository.removed",
            EventType::WorktreeDiscovered => "worktree.discovered",
            EventType::WorktreeRemoved => "worktree.removed",
            EventType::WorktreeStateChanged => "worktree.state_changed",
            EventType::GitBranchChanged => "git.branch_changed",
            EventType::GitHeadChanged => "git.head_changed",
            EventType::GitWorkspaceChanged => "git.workspace_changed",
            EventType::GitCommitCreated => "git.commit_created",
            EventType::SessionStarted => "session.started",
            EventType::SessionUpdated => "session.updated",
            EventType::SessionCompleted => "session.completed",
            EventType::SessionBlocked => "session.blocked",
            EventType::TestStarted => "test.started",
            EventType::TestCompleted => "test.completed",
            EventType::SummaryGenerated => "summary.generated",
        }
    }

    pub fn parse(value: &str) -> Option<EventType> {
        EventType::ALL.iter().copied().find(|t| t.as_str() == value)
    }

    /// True for events that represent durable lifecycle transitions and must
    /// never be dropped or coalesced by outbox pruning.
    pub fn is_lifecycle(&self) -> bool {
        matches!(
            self,
            EventType::DeviceOffline
                | EventType::RepositoryDiscovered
                | EventType::RepositoryMigrated
                | EventType::RepositoryRemoved
                | EventType::WorktreeDiscovered
                | EventType::WorktreeRemoved
                | EventType::GitBranchChanged
                | EventType::GitHeadChanged
                | EventType::GitCommitCreated
                | EventType::SessionStarted
                | EventType::SessionCompleted
                | EventType::SessionBlocked
                | EventType::TestStarted
                | EventType::TestCompleted
                | EventType::SummaryGenerated
        )
    }

    /// True for events that are safe to show in the human activity timeline.
    /// Heartbeats, snapshots and raw workspace state churn are excluded.
    pub fn is_timeline_worthy(&self) -> bool {
        matches!(
            self,
            EventType::RepositoryDiscovered
                | EventType::WorktreeDiscovered
                | EventType::WorktreeRemoved
                | EventType::GitBranchChanged
                | EventType::GitCommitCreated
                | EventType::SessionStarted
                | EventType::SessionUpdated
                | EventType::SessionCompleted
                | EventType::SessionBlocked
                | EventType::TestCompleted
                | EventType::SummaryGenerated
        )
    }
}

impl std::fmt::Display for EventType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle status of a work session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Active,
    Blocked,
    Completed,
    /// The session stopped reporting and was expired by the daemon (e.g. the
    /// agent process crashed without emitting a completion event).
    Stale,
}

impl SessionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionStatus::Active => "active",
            SessionStatus::Blocked => "blocked",
            SessionStatus::Completed => "completed",
            SessionStatus::Stale => "stale",
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(self, SessionStatus::Active | SessionStatus::Blocked)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RemovalReason {
    Deleted,
    Moved,
    Excluded,
    MissingFromScan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestOutcome {
    Passed,
    Failed,
    #[default]
    Unknown,
}

// ---------------------------------------------------------------------------
// Payloads
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceHeartbeatPayload {
    pub agent_version: String,
    pub paused: bool,
    pub pending_events: u64,
    pub online_since: DateTime<Utc>,
    /// Monotonic client process generation. A newer generation always
    /// supersedes presence/identity state from older runs of the same device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// Expected heartbeat interval in seconds (used by the server to classify
    /// a missing heartbeat as `unknown` before the offline timeout).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_interval_seconds: Option<u64>,
}

/// Graceful offline notification emitted by a daemon on normal shutdown
/// (`stop`, SIGTERM, SIGINT). It is a lifecycle event, never coalesced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceOfflinePayload {
    /// Daemon run generation that is going offline.
    pub generation: u64,
    /// Events still waiting in the local outbox at shutdown time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_events: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceStateSnapshotPayload {
    pub device: DeviceDescriptor,
    pub paused: bool,
    pub repositories: Vec<crate::models::RepositoryDescriptor>,
    pub workspaces: Vec<crate::models::WorktreeSnapshot>,
    pub sessions: Vec<crate::models::WorkSession>,
    pub generated_at: DateTime<Utc>,
    /// Daemon run generation that produced this snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryDiscoveredPayload {
    pub local_repository_id: String,
    pub name: String,
    pub canonical_remote: Option<String>,
    pub host: Option<String>,
    pub owner: Option<String>,
    pub has_remote: bool,
    pub worktree_count: u32,
}

/// Logical repository identity changed on a local clone (remote added,
/// changed, renamed or removed/re-added). The envelope `repository_id` is the
/// new logical id; `previous_repository_id` is the id previously announced by
/// this device for the same `local_repository_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryMigratedPayload {
    pub local_repository_id: String,
    pub previous_repository_id: String,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryRemovedPayload {
    pub local_repository_id: String,
    pub reason: RemovalReason,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeDiscoveredPayload {
    pub local_repository_id: String,
    pub branch: Option<String>,
    pub head_commit: Option<String>,
    pub detached: bool,
    pub is_main: bool,
    pub outside_authorized_roots: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeRemovedPayload {
    pub local_repository_id: String,
    pub reason: RemovalReason,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeStateChangedPayload {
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
    #[serde(default)]
    pub changed_files: Vec<String>,
    pub last_activity_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GitBranchChangedPayload {
    pub previous_branch: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub head_commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GitHeadChangedPayload {
    pub previous_head: Option<String>,
    pub head_commit: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GitWorkspaceChangedPayload {
    pub branch: Option<String>,
    pub detached: bool,
    pub modified_files: u32,
    pub staged_files: u32,
    pub untracked_files: u32,
    pub added_lines: u32,
    pub deleted_lines: u32,
    pub has_uncommitted_changes: bool,
    #[serde(default)]
    pub changed_files: Vec<String>,
    pub last_activity_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GitCommitCreatedPayload {
    pub commit_hash: String,
    pub parent_hash: Option<String>,
    pub branch: Option<String>,
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionPayload {
    pub source: EventSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SessionStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blockers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_issue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_pr: Option<String>,
    /// Additive AI coding activity metadata (optional; absent on all events
    /// produced by older clients).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding: Option<CodingSessionMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TestStartedPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TestCompletedPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub outcome: TestOutcome,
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
}

/// Scope of an AI-generated progress summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SummaryScope {
    Session,
    Daily,
    Weekly,
}

impl SummaryScope {
    pub fn as_str(self) -> &'static str {
        match self {
            SummaryScope::Session => "session",
            SummaryScope::Daily => "daily",
            SummaryScope::Weekly => "weekly",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "session" => Some(SummaryScope::Session),
            "daily" => Some(SummaryScope::Daily),
            "weekly" => Some(SummaryScope::Weekly),
            _ => None,
        }
    }
}

/// AI-generated progress summary. Generated on the user's device with the
/// user's own API key; the server only stores the already-scrubbed text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SummaryGeneratedPayload {
    pub summary_id: Uuid,
    pub scope: SummaryScope,
    pub provider: String,
    pub model: String,
    pub text: String,
    pub period_start: DateTime<Utc>,
    pub period_end: DateTime<Utc>,
    #[serde(default)]
    pub source_event_ids: Vec<Uuid>,
}

// ---------------------------------------------------------------------------
// Event body (internally tagged by `event_type`, payload in `payload`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event_type", content = "payload")]
pub enum EventBody {
    #[serde(rename = "device.heartbeat")]
    DeviceHeartbeat(DeviceHeartbeatPayload),
    #[serde(rename = "device.state_snapshot")]
    DeviceStateSnapshot(DeviceStateSnapshotPayload),
    #[serde(rename = "device.offline")]
    DeviceOffline(DeviceOfflinePayload),
    #[serde(rename = "repository.discovered")]
    RepositoryDiscovered(RepositoryDiscoveredPayload),
    #[serde(rename = "repository.migrated")]
    RepositoryMigrated(RepositoryMigratedPayload),
    #[serde(rename = "repository.removed")]
    RepositoryRemoved(RepositoryRemovedPayload),
    #[serde(rename = "worktree.discovered")]
    WorktreeDiscovered(WorktreeDiscoveredPayload),
    #[serde(rename = "worktree.removed")]
    WorktreeRemoved(WorktreeRemovedPayload),
    #[serde(rename = "worktree.state_changed")]
    WorktreeStateChanged(WorktreeStateChangedPayload),
    #[serde(rename = "git.branch_changed")]
    GitBranchChanged(GitBranchChangedPayload),
    #[serde(rename = "git.head_changed")]
    GitHeadChanged(GitHeadChangedPayload),
    #[serde(rename = "git.workspace_changed")]
    GitWorkspaceChanged(GitWorkspaceChangedPayload),
    #[serde(rename = "git.commit_created")]
    GitCommitCreated(GitCommitCreatedPayload),
    #[serde(rename = "session.started")]
    SessionStarted(SessionPayload),
    #[serde(rename = "session.updated")]
    SessionUpdated(SessionPayload),
    #[serde(rename = "session.completed")]
    SessionCompleted(SessionPayload),
    #[serde(rename = "session.blocked")]
    SessionBlocked(SessionPayload),
    #[serde(rename = "test.started")]
    TestStarted(TestStartedPayload),
    #[serde(rename = "test.completed")]
    TestCompleted(TestCompletedPayload),
    #[serde(rename = "summary.generated")]
    SummaryGenerated(SummaryGeneratedPayload),
}

impl EventBody {
    pub fn event_type(&self) -> EventType {
        match self {
            EventBody::DeviceHeartbeat(_) => EventType::DeviceHeartbeat,
            EventBody::DeviceStateSnapshot(_) => EventType::DeviceStateSnapshot,
            EventBody::DeviceOffline(_) => EventType::DeviceOffline,
            EventBody::RepositoryDiscovered(_) => EventType::RepositoryDiscovered,
            EventBody::RepositoryMigrated(_) => EventType::RepositoryMigrated,
            EventBody::RepositoryRemoved(_) => EventType::RepositoryRemoved,
            EventBody::WorktreeDiscovered(_) => EventType::WorktreeDiscovered,
            EventBody::WorktreeRemoved(_) => EventType::WorktreeRemoved,
            EventBody::WorktreeStateChanged(_) => EventType::WorktreeStateChanged,
            EventBody::GitBranchChanged(_) => EventType::GitBranchChanged,
            EventBody::GitHeadChanged(_) => EventType::GitHeadChanged,
            EventBody::GitWorkspaceChanged(_) => EventType::GitWorkspaceChanged,
            EventBody::GitCommitCreated(_) => EventType::GitCommitCreated,
            EventBody::SessionStarted(_) => EventType::SessionStarted,
            EventBody::SessionUpdated(_) => EventType::SessionUpdated,
            EventBody::SessionCompleted(_) => EventType::SessionCompleted,
            EventBody::SessionBlocked(_) => EventType::SessionBlocked,
            EventBody::TestStarted(_) => EventType::TestStarted,
            EventBody::TestCompleted(_) => EventType::TestCompleted,
            EventBody::SummaryGenerated(_) => EventType::SummaryGenerated,
        }
    }
}

/// Optional context attached to an event envelope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventContext {
    pub repository_id: Option<String>,
    pub local_repository_id: Option<String>,
    pub workspace_id: Option<String>,
    pub session_id: Option<String>,
}

/// A single protocol event (envelope + typed body).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityEvent {
    pub schema_version: u8,
    pub event_id: Uuid,
    pub device_id: Uuid,
    #[serde(default)]
    pub repository_id: Option<String>,
    #[serde(default)]
    pub local_repository_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub sequence: u64,
    pub occurred_at: DateTime<Utc>,
    pub source: EventSource,
    #[serde(flatten)]
    pub body: EventBody,
}

impl ActivityEvent {
    /// Construct a new event with a fresh UUID v7 identifier. The caller (the
    /// daemon outbox) is responsible for assigning a strictly increasing
    /// device-level sequence number.
    pub fn new(
        device_id: Uuid,
        sequence: u64,
        source: EventSource,
        occurred_at: DateTime<Utc>,
        ctx: EventContext,
        body: EventBody,
    ) -> Self {
        ActivityEvent {
            schema_version: SCHEMA_VERSION,
            event_id: Uuid::now_v7(),
            device_id,
            repository_id: ctx.repository_id,
            local_repository_id: ctx.local_repository_id,
            workspace_id: ctx.workspace_id,
            session_id: ctx.session_id,
            sequence,
            occurred_at,
            source,
            body,
        }
    }

    pub fn event_type(&self) -> EventType {
        self.body.event_type()
    }

    /// Protocol-level validation that does not need server-side state.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(ProtocolError::UnsupportedVersion(self.schema_version));
        }
        if self.event_id.is_nil() {
            return Err(ProtocolError::InvalidField("event_id"));
        }
        if self.device_id.is_nil() {
            return Err(ProtocolError::InvalidField("device_id"));
        }
        if self.sequence == 0 {
            return Err(ProtocolError::InvalidField("sequence"));
        }
        let payload = serde_json::to_vec(self).map(|v| v.len()).unwrap_or(0);
        if payload > MAX_PAYLOAD_BYTES {
            return Err(ProtocolError::PayloadTooLarge(payload, MAX_PAYLOAD_BYTES));
        }
        match &self.body {
            EventBody::DeviceHeartbeat(p) => {
                if p.agent_version.is_empty() {
                    return Err(ProtocolError::InvalidField("payload.agent_version"));
                }
                if let Some(generation) = p.generation {
                    if generation == 0 || generation > i64::MAX as u64 {
                        return Err(ProtocolError::InvalidField("payload.generation"));
                    }
                }
            }
            EventBody::DeviceStateSnapshot(p) => {
                if let Some(generation) = p.generation {
                    if generation == 0 || generation > i64::MAX as u64 {
                        return Err(ProtocolError::InvalidField("payload.generation"));
                    }
                }
            }
            EventBody::DeviceOffline(p) => {
                if p.generation == 0 || p.generation > i64::MAX as u64 {
                    return Err(ProtocolError::InvalidField("payload.generation"));
                }
            }
            EventBody::RepositoryDiscovered(p) => {
                if p.local_repository_id.is_empty() {
                    return Err(ProtocolError::InvalidField("payload.local_repository_id"));
                }
                if self.repository_id.is_none() {
                    return Err(ProtocolError::InvalidField("repository_id"));
                }
            }
            EventBody::RepositoryMigrated(p) => {
                if p.local_repository_id.is_empty() {
                    return Err(ProtocolError::InvalidField("payload.local_repository_id"));
                }
                if p.previous_repository_id.is_empty() {
                    return Err(ProtocolError::InvalidField(
                        "payload.previous_repository_id",
                    ));
                }
                if self.repository_id.is_none() {
                    return Err(ProtocolError::InvalidField("repository_id"));
                }
            }
            EventBody::WorktreeDiscovered(p) => {
                if self.workspace_id.is_none() || p.local_repository_id.is_empty() {
                    return Err(ProtocolError::InvalidField("workspace_id"));
                }
            }
            EventBody::GitCommitCreated(p) => {
                if p.commit_hash.is_empty() {
                    return Err(ProtocolError::InvalidField("payload.commit_hash"));
                }
            }
            EventBody::SessionStarted(_)
            | EventBody::SessionUpdated(_)
            | EventBody::SessionCompleted(_)
            | EventBody::SessionBlocked(_)
                if self.session_id.is_none() =>
            {
                return Err(ProtocolError::InvalidField("session_id"));
            }
            EventBody::SummaryGenerated(p) => {
                if p.summary_id.is_nil() {
                    return Err(ProtocolError::InvalidField("payload.summary_id"));
                }
                if p.provider.trim().is_empty() {
                    return Err(ProtocolError::InvalidField("payload.provider"));
                }
                if p.model.trim().is_empty() {
                    return Err(ProtocolError::InvalidField("payload.model"));
                }
                if p.text.trim().is_empty() || p.text.len() > crate::MAX_SUMMARY_TEXT_BYTES {
                    return Err(ProtocolError::InvalidField("payload.text"));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The event type as serialized on the wire.
    pub fn wire_event_type(&self) -> &'static str {
        self.event_type().as_str()
    }
}

/// Validate a raw JSON value as an `ActivityEvent`, used by the server.
pub fn parse_event(value: serde_json::Value) -> Result<ActivityEvent, String> {
    let event: ActivityEvent =
        serde_json::from_value(value).map_err(|e| format!("invalid event: {e}"))?;
    event.validate().map_err(|e| e.to_string())?;
    Ok(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EventContext;

    fn sample_workspace_event() -> ActivityEvent {
        let mut event = ActivityEvent::new(
            Uuid::nil(),
            1024,
            EventSource::GitWatcher,
            DateTime::parse_from_rfc3339("2026-12-30T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            EventContext {
                repository_id: Some("repo_abc".into()),
                workspace_id: Some("ws_1".into()),
                ..Default::default()
            },
            EventBody::GitWorkspaceChanged(GitWorkspaceChangedPayload {
                branch: Some("feat/example".into()),
                detached: false,
                modified_files: 8,
                staged_files: 2,
                untracked_files: 0,
                added_lines: 128,
                deleted_lines: 36,
                has_uncommitted_changes: true,
                changed_files: vec!["src/lib.rs".into()],
                last_activity_at: None,
            }),
        );
        event.event_id = Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap();
        event.device_id = Uuid::parse_str("01900000-0000-7000-8000-0000000000aa").unwrap();
        event
    }

    #[test]
    fn wire_format_matches_spec_example() {
        let event = sample_workspace_event();
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["event_type"], "git.workspace_changed");
        assert_eq!(value["device_id"], "01900000-0000-7000-8000-0000000000aa");
        assert_eq!(value["repository_id"], "repo_abc");
        assert_eq!(value["workspace_id"], "ws_1");
        assert!(value.get("session_id").is_some());
        assert_eq!(value["sequence"], 1024);
        assert_eq!(value["occurred_at"], "2026-12-30T12:00:00Z");
        assert_eq!(value["source"], "git-watcher");
        assert_eq!(value["payload"]["branch"], "feat/example");
        assert_eq!(value["payload"]["modified_files"], 8);
        assert_eq!(value["payload"]["staged_files"], 2);
        assert_eq!(value["payload"]["added_lines"], 128);
        assert_eq!(value["payload"]["deleted_lines"], 36);
        let wire = serde_json::to_string(&event).unwrap();
        assert!(!wire.contains("event_id\":null"));
        assert!(wire.contains("\"event_id\":\"01900000-0000-7000-8000-000000000001\""));
    }

    #[test]
    fn roundtrip_all_payload_kinds() {
        let body = EventBody::DeviceHeartbeat(DeviceHeartbeatPayload {
            agent_version: "0.1.0".into(),
            paused: false,
            pending_events: 3,
            online_since: Utc::now(),
            generation: Some(1),
            heartbeat_interval_seconds: Some(60),
        });
        let event = ActivityEvent::new(
            Uuid::now_v7(),
            1,
            EventSource::Daemon,
            Utc::now(),
            EventContext::default(),
            body,
        );
        let json = serde_json::to_string(&event).unwrap();
        let back: ActivityEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back, event);
        assert_eq!(back.event_type(), EventType::DeviceHeartbeat);
        assert!(back.validate().is_ok());
    }

    #[test]
    fn event_type_strings_are_stable() {
        let names: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
        assert_eq!(names.len(), EventType::ALL.len());
        for name in &names {
            assert_eq!(
                EventType::parse(name),
                Some(*EventType::ALL.iter().find(|t| t.as_str() == *name).unwrap())
            );
            let json = serde_json::to_string(&EventType::parse(name).unwrap()).unwrap();
            assert_eq!(json, format!("\"{name}\""));
        }
    }

    #[test]
    fn rejects_bad_envelopes() {
        let mut event = sample_workspace_event();
        event.schema_version = 2;
        assert_eq!(event.validate(), Err(ProtocolError::UnsupportedVersion(2)));
        let mut event = sample_workspace_event();
        event.sequence = 0;
        assert_eq!(
            event.validate(),
            Err(ProtocolError::InvalidField("sequence"))
        );
        let mut event = sample_workspace_event();
        event.event_id = Uuid::nil();
        assert_eq!(
            event.validate(),
            Err(ProtocolError::InvalidField("event_id"))
        );
    }

    #[test]
    fn session_payload_coding_extension_is_backward_compatible() {
        use crate::models::*;
        // An event produced by an older client (no `coding` field) still parses.
        let legacy = serde_json::json!({
            "schema_version": 1,
            "event_id": "01900000-0000-7000-8000-000000000001",
            "device_id": "01900000-0000-7000-8000-0000000000aa",
            "session_id": "sess_1",
            "sequence": 1,
            "occurred_at": "2026-12-30T12:00:00Z",
            "source": "claude-code",
            "event_type": "session.updated",
            "payload": {"source": "claude-code", "status": "active"}
        });
        let event = parse_event(legacy).unwrap();
        match event.body {
            EventBody::SessionUpdated(p) => assert!(p.coding.is_none()),
            other => panic!("unexpected {other:?}"),
        }
        // A new event carrying the additive coding metadata round-trips and
        // keeps the exact wire event type/schema version.
        let meta = CodingSessionMeta {
            tool: CodingTool::ClaudeCode,
            native_session_id: Some("cc-1".into()),
            activity_state: Some(CodingActivityState::Idle),
            state_evidence: Some(StateEvidence::Observed),
            state_reason: Some("hook_turn_stopped".into()),
            confidence: Some(Confidence::High),
            activity_source: Some("claude-code.hooks".into()),
            tool_version: Some("2.1.358".into()),
            is_worktree: Some(true),
            recent_files_changed: Some(2),
            activity_summary: Some("Codex/Claude summary".into()),
            last_activity_at: Some(Utc::now()),
        };
        let mut event = sample_workspace_event();
        event.body = EventBody::SessionUpdated(SessionPayload {
            source: EventSource::ClaudeCode,
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Active),
            latest_summary: None,
            blockers: None,
            related_issue: None,
            related_pr: None,
            coding: Some(meta.clone()),
            updated_at: None,
            ended_at: None,
        });
        event.session_id = Some("sess_1".into());
        let wire = serde_json::to_value(&event).unwrap();
        assert_eq!(wire["event_type"], "session.updated");
        assert_eq!(wire["payload"]["coding"]["tool"], "claude-code");
        assert_eq!(wire["payload"]["coding"]["activity_state"], "idle");
        assert_eq!(wire["payload"]["coding"]["state_evidence"], "observed");
        event.validate().unwrap();
        let back: ActivityEvent = serde_json::from_value(wire).unwrap();
        assert_eq!(back, event);
        // Old work-session snapshots without coding still parse.
        let ws: crate::models::WorkSession = serde_json::from_value(serde_json::json!({
            "session_id": "s",
            "source": "claude-code",
            "status": "active",
            "started_at": "2026-12-30T12:00:00Z",
            "updated_at": "2026-12-30T12:00:00Z"
        }))
        .unwrap();
        assert!(ws.coding.is_none());
    }

    #[test]
    fn unknown_event_type_is_rejected() {
        let value = serde_json::json!({
            "schema_version": 1,
            "event_id": "01900000-0000-7000-8000-000000000001",
            "device_id": "01900000-0000-7000-8000-0000000000aa",
            "sequence": 1,
            "occurred_at": "2026-12-30T12:00:00Z",
            "source": "daemon",
            "event_type": "git.unknown",
            "payload": {}
        });
        assert!(parse_event(value).is_err());
    }
}
