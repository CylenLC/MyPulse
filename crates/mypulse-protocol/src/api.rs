//! Frozen HTTP API contract between MyPulse clients and the dashboard server
//! (`/api/v1/mypulse/*`).

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::events::{ActivityEvent, DeviceStateSnapshotPayload, EventSource, SummaryScope};
use crate::models::{DeviceView, MemberView, RepositoryView, WorkSession, WorkspaceState};

// ---------------------------------------------------------------------------
// Device registration & events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RegisterDeviceRequest {
    /// Client-generated stable device id (UUID v7, persisted in the local
    /// registry before login so offline events already carry the right id).
    pub device_id: Uuid,
    pub device_name: String,
    pub os: String,
    pub arch: String,
    pub agent_version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RegisterDeviceResponse {
    pub device_id: Uuid,
    /// Device credential. Returned exactly once; the server stores only its hash.
    pub access_token: String,
    pub member: MemberView,
    pub server_time: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventBatchRequest {
    pub events: Vec<ActivityEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IngestStatus {
    Accepted,
    Duplicate,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventBatchResult {
    pub event_id: Uuid,
    pub status: IngestStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventBatchResponse {
    pub results: Vec<EventBatchResult>,
    /// Highest contiguous-safe sequence the server has persisted for the device.
    pub ack_sequence: u64,
    pub server_time: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotRequest {
    pub schema_version: u8,
    pub snapshot: DeviceStateSnapshotPayload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotResponse {
    pub accepted: bool,
    pub server_time: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Read models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MembersResponse {
    pub server_time: DateTime<Utc>,
    pub members: Vec<MemberSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemberSummary {
    pub member: MemberView,
    pub devices: Vec<DeviceView>,
    pub online: bool,
    pub worktrees: Vec<WorkspaceState>,
    pub sessions: Vec<WorkSession>,
    #[serde(default)]
    pub recent_activity: Vec<ActivityItem>,
    pub last_updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DevicesResponse {
    pub server_time: DateTime<Utc>,
    pub devices: Vec<DeviceView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoriesResponse {
    pub server_time: DateTime<Utc>,
    pub repositories: Vec<RepositoryView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreesResponse {
    pub server_time: DateTime<Utc>,
    pub worktrees: Vec<WorkspaceState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionsResponse {
    pub server_time: DateTime<Utc>,
    pub sessions: Vec<WorkSession>,
}

/// One entry in the human-facing activity timeline. Merges protocol events and
/// GitHub activity. Raw file saves, heartbeats and tool calls never appear.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActivityItem {
    /// Monotonic server-side cursor for SSE resume (`since`).
    pub cursor: i64,
    pub kind: String,
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<EventSource>,
    pub occurred_at: DateTime<Utc>,
    pub summary: String,
    #[serde(default)]
    pub detail: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActivityResponse {
    pub server_time: DateTime<Utc>,
    pub cursor: i64,
    pub items: Vec<ActivityItem>,
}

/// Potential (not confirmed) development overlap between two workspaces or
/// sessions working on the same repository.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OverlapItem {
    pub repository_id: String,
    pub repository_name: String,
    pub kind: String,
    pub left: OverlapSide,
    pub right: OverlapSide,
    pub reasons: Vec<OverlapReason>,
    /// Always `"potential_overlap"`; never a confirmed merge conflict.
    pub classification: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OverlapSide {
    pub member_id: String,
    pub member_name: String,
    pub device_id: String,
    pub workspace_id: String,
    pub branch: Option<String>,
    pub session_id: Option<String>,
    pub objective: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OverlapReason {
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OverlapsResponse {
    pub server_time: DateTime<Utc>,
    pub overlaps: Vec<OverlapItem>,
}

/// AI-generated progress summary as exposed by the server API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SummaryView {
    pub summary_id: String,
    pub member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub scope: SummaryScope,
    pub provider: String,
    pub model: String,
    pub text: String,
    pub period_start: DateTime<Utc>,
    pub period_end: DateTime<Utc>,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SummariesResponse {
    pub server_time: DateTime<Utc>,
    pub summaries: Vec<SummaryView>,
}

/// Full dashboard state, returned by `GET /api/v1/mypulse/state` and as the
/// first SSE frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DashboardState {
    pub server_time: DateTime<Utc>,
    pub cursor: i64,
    pub members: Vec<MemberSummary>,
    pub repositories: Vec<RepositoryView>,
    pub worktrees: Vec<WorkspaceState>,
    pub sessions: Vec<WorkSession>,
    pub overlaps: Vec<OverlapItem>,
    pub activity: Vec<ActivityItem>,
    #[serde(default)]
    pub summaries: Vec<SummaryView>,
    /// Server-built activity graph (`Developer → Device → Repository →
    /// Coding Session`), ACL-filtered for the viewer. Present since protocol
    /// v1.2; older clients ignore it via `#[serde(default)]` semantics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<crate::graph::ActivityGraphResponse>,
}

/// SSE incremental frame payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StreamUpdate {
    pub cursor: i64,
    pub kind: String,
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<ActivityItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorResponse {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_contract_roundtrips() {
        let req = RegisterDeviceRequest {
            device_id: Uuid::now_v7(),
            device_name: "macbook".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            agent_version: "0.1.0".into(),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            serde_json::from_str::<RegisterDeviceRequest>(&json).unwrap(),
            req
        );
        let status: IngestStatus = serde_json::from_str("\"duplicate\"").unwrap();
        assert_eq!(status, IngestStatus::Duplicate);
    }
}
