//! Activity Graph contract: a server-trusted, ACL-filtered projection of the
//! team as a four-layer topology
//! `Developer → Device → Repository → Coding Session`.
//!
//! Branch and worktree information is attached to nodes/edges as attributes —
//! it never adds extra topology layers. Everything in a graph response is
//! derived from the same visibility-filtered views as the rest of the read
//! API, so private repositories, branches and sessions never surface through
//! nodes, edges or aggregate counts.
//!
//! Node and edge ids are stable across revisions: clients reconcile DOM by id
//! so incremental updates never reshuffle unrelated layout.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One node of the activity graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GraphNode {
    /// Stable id, prefixed by kind: `member:<id>`, `device:<id>`,
    /// `repo:<repository_id>`, `session:<session_id>`.
    pub id: String,
    pub kind: GraphNodeKind,
    /// Human label (member name, device name, repository name).
    pub label: String,
    /// Secondary line (handle, os/arch, branch…). Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sublabel: Option<String>,
    /// Presence or session status string. Members/devices carry one of
    /// `working | idle | stopped | unknown | offline`; sessions carry
    /// `active | blocked | completed | stale`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Reporting tool for session nodes (`claude-code`, `codex`,
    /// `session-cli`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// How much the server trusts this node's state:
    /// `observed` (recent first-hand event), `inferred` (derived from older
    /// data, e.g. a workspace without recent activity) or `stale`
    /// (explicitly expired, e.g. a session marked stale).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<GraphConfidence>,
    /// Kind-specific attributes. Only fields the viewer may see are present.
    /// Session nodes carry `member_id`, `device_id`, `repository_id`,
    /// `workspace_id`, `branch` and `updated_at`; repository nodes carry
    /// `active_members` and `open_sessions` counts (over visible data only).
    #[serde(default)]
    pub detail: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphNodeKind {
    Member,
    Device,
    Repository,
    Session,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphConfidence {
    /// Confirmed by a recent first-hand event (heartbeat, session update,
    /// workspace activity within the freshness window).
    Observed,
    /// Derived but not recently confirmed (e.g. workspace still flagged
    /// active, yet no file/git activity inside the freshness window).
    Inferred,
    /// Explicitly expired by the server (session marked stale) or silent far
    /// past the timeout.
    Stale,
}

/// One directed edge between adjacent layers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GraphEdge {
    /// Stable id: `edge:<from_id>:<to_id>[:<workspace_id>]`. The workspace id
    /// suffix keeps multiple clones of one repository on the same device
    /// distinct.
    pub id: String,
    /// `edge:member:<id>:device:<id>`, `edge:device:…:repo:…`,
    /// `edge:repo:…:session:…`.
    pub from: String,
    pub to: String,
    /// `owns` (member → device), `workspace` (device → repository),
    /// `runs` (repository → session).
    pub kind: GraphEdgeKind,
    /// True only when something is really happening right now: the device is
    /// `working`, the workspace has fresh activity or open sessions, the
    /// session is `active`/`blocked`. A `workspace` edge to a repository
    /// without AI sessions still renders, but is never animated.
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<GraphConfidence>,
    /// Edge attributes. `workspace` edges carry `workspace_id`, `branch`,
    /// `has_uncommitted_changes`, `last_activity_at`; `runs` edges carry the
    /// session's `source`.
    #[serde(default)]
    pub detail: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphEdgeKind {
    Owns,
    Workspace,
    Runs,
}

/// Full graph snapshot. `revision` equals the server stream cursor that
/// produced it, so clients can dedupe and resume after reconnects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActivityGraphResponse {
    pub revision: i64,
    pub generated_at: DateTime<Utc>,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_contract_roundtrips() {
        let graph = ActivityGraphResponse {
            revision: 42,
            generated_at: DateTime::parse_from_rfc3339("2026-12-31T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            nodes: vec![GraphNode {
                id: "member:m1".into(),
                kind: GraphNodeKind::Member,
                label: "You".into(),
                sublabel: Some("@you".into()),
                status: Some("working".into()),
                source: None,
                confidence: Some(GraphConfidence::Observed),
                detail: serde_json::json!({"open_sessions": 1}),
            }],
            edges: vec![GraphEdge {
                id: "edge:member:m1:device:d1".into(),
                from: "member:m1".into(),
                to: "device:d1".into(),
                kind: GraphEdgeKind::Owns,
                active: true,
                confidence: Some(GraphConfidence::Observed),
                detail: serde_json::Value::Null,
            }],
        };
        let json = serde_json::to_string(&graph).unwrap();
        let back: ActivityGraphResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back, graph);
    }

    #[test]
    fn node_kind_confidence_serialization() {
        assert_eq!(
            serde_json::to_string(&GraphNodeKind::Repository).unwrap(),
            "\"repository\""
        );
        assert_eq!(
            serde_json::to_string(&GraphConfidence::Observed).unwrap(),
            "\"observed\""
        );
        assert_eq!(
            serde_json::to_string(&GraphEdgeKind::Workspace).unwrap(),
            "\"workspace\""
        );
    }
}
