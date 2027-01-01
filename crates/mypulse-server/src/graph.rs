//! Server-built Activity Graph (`Developer → Device → Repository → Coding
//! Session`).
//!
//! Everything here is derived from the same visibility-filtered view builders
//! the rest of the read API uses (`views::build_*`), so the graph can never
//! expose data the viewer cannot see: private repositories, restricted
//! branches and inaccessible sessions do not become nodes, edges or counts.
//!
//! Confidence rules (why the UI may soften a claim):
//! - `observed` — confirmed by a first-hand event inside the freshness window
//!   (device presence heartbeats, session updates, workspace file/git
//!   activity).
//! - `inferred` — still plausible but not recently confirmed (a workspace
//!   flagged active with no fresh activity, an open session nobody has
//!   updated lately).
//! - `stale` — explicitly expired by the server (session status `stale`, a
//!   device past its offline timeout).
//!
//! A `workspace` edge to a repository without any AI session is still
//! rendered (plain git work), but `active` is false unless its activity is
//! fresh, so it never pulses. Project membership alone is never interpreted
//! as "this member is developing right now".

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mypulse_protocol::graph::{
    ActivityGraphResponse, GraphConfidence, GraphEdge, GraphEdgeKind, GraphNode, GraphNodeKind,
};
use rusqlite::Connection;

use crate::auth::Viewer;
use crate::views;

/// Freshness window for "observed" state, in seconds. Derived from the device
/// offline timeout so operators tune one knob.
fn freshness_secs(offline_timeout: u64) -> i64 {
    let t = if offline_timeout == 0 {
        180
    } else {
        offline_timeout
    } as i64;
    t.max(30)
}

fn age_secs(now: DateTime<Utc>, at: Option<DateTime<Utc>>) -> Option<i64> {
    at.map(|t| now.signed_duration_since(t).num_seconds().max(0))
}

fn observed_within(now: DateTime<Utc>, at: Option<DateTime<Utc>>, window: i64) -> bool {
    age_secs(now, at).is_some_and(|a| a <= window)
}

fn member_status(devices: &[&mypulse_protocol::models::DeviceView]) -> &'static str {
    // Priority mirrors the dashboard's member aggregation:
    // working > idle > unknown > stopped > offline.
    if devices
        .iter()
        .any(|d| d.presence == mypulse_protocol::models::DevicePresence::Working)
    {
        "working"
    } else if devices.iter().any(|d| d.online) {
        "idle"
    } else if devices
        .iter()
        .any(|d| d.presence == mypulse_protocol::models::DevicePresence::Unknown)
    {
        "unknown"
    } else if devices
        .iter()
        .any(|d| d.presence == mypulse_protocol::models::DevicePresence::Stopped)
    {
        "stopped"
    } else {
        "offline"
    }
}

fn device_confidence(
    device: &mypulse_protocol::models::DeviceView,
    now: DateTime<Utc>,
    window: i64,
) -> GraphConfidence {
    use mypulse_protocol::models::DevicePresence::*;
    match device.presence {
        Working | Idle | Stopped => GraphConfidence::Observed,
        Unknown => GraphConfidence::Inferred,
        Offline => {
            if device.revoked_at.is_some() || !observed_within(now, device.last_seen_at, window) {
                GraphConfidence::Stale
            } else {
                GraphConfidence::Inferred
            }
        }
    }
}

/// Build the graph for `viewer`. `revision` is the stream cursor the snapshot
/// belongs to; clients dedupe and resume by it.
pub fn build_activity_graph(
    conn: &Connection,
    viewer: &Viewer,
    now: DateTime<Utc>,
    offline_timeout: u64,
    revision: i64,
) -> ActivityGraphResponse {
    let window = freshness_secs(offline_timeout);
    let devices = views::build_devices(conn, now, offline_timeout);
    let worktrees = views::build_worktrees(conn, viewer);
    let sessions = views::build_sessions(conn, viewer);
    let repositories = views::build_repositories(conn, viewer);

    let mut nodes: Vec<GraphNode> = Vec::new();
    let mut edges: Vec<GraphEdge> = Vec::new();

    // Layer 1 — members (the whole team; presence from their devices).
    let member_rows: Vec<(String, String, Option<String>)> = {
        let mut out = Vec::new();
        if let Ok(mut stmt) = conn.prepare("SELECT id, name, handle FROM members ORDER BY name, id")
        {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            }) {
                for row in rows.flatten() {
                    out.push(row);
                }
            }
        }
        out
    };
    let mut devices_by_member: HashMap<String, Vec<&mypulse_protocol::models::DeviceView>> =
        HashMap::new();
    for d in &devices {
        devices_by_member
            .entry(d.member_id.clone())
            .or_default()
            .push(d);
    }
    // Members with at least one visible repository/workspace/session so a
    // member invisible everywhere still never shows up through the graph.
    let mut visible_member_ids: HashSet<String> = HashSet::new();
    for w in &worktrees {
        visible_member_ids.insert(w.member_id.clone());
    }
    for s in &sessions {
        if let Some(m) = &s.member_id {
            visible_member_ids.insert(m.clone());
        }
    }
    for d in &devices {
        visible_member_ids.insert(d.member_id.clone());
    }

    for (id, name, handle) in &member_rows {
        if !viewer.is_admin
            && viewer.member_id.as_deref().is_some_and(|v| v != id)
            && !visible_member_ids.contains(id)
        {
            continue;
        }
        // A member with zero devices and no visible work still only appears
        // when they are the viewer themselves or an admin asked for it —
        // otherwise an offline roster would leak membership to outsiders.
        let devices = devices_by_member.get(id).cloned().unwrap_or_default();
        let status = member_status(&devices);
        let has_any = !devices.is_empty() || visible_member_ids.contains(id);
        if !has_any && viewer.member_id.as_deref() != Some(id.as_str()) && !viewer.is_admin {
            continue;
        }
        nodes.push(GraphNode {
            id: format!("member:{id}"),
            kind: GraphNodeKind::Member,
            label: name.clone(),
            sublabel: handle.as_ref().map(|h| format!("@{h}")),
            status: Some(status.to_string()),
            source: None,
            confidence: devices
                .iter()
                .map(|d| device_confidence(d, now, window))
                .min_by_key(|c| match c {
                    GraphConfidence::Stale => 0,
                    GraphConfidence::Inferred => 1,
                    GraphConfidence::Observed => 2,
                })
                .or(Some(GraphConfidence::Stale)),
            detail: serde_json::json!({
                "devices": devices.len(),
                "open_sessions": sessions.iter()
                    .filter(|s| s.member_id.as_deref() == Some(id.as_str())
                        && s.status.is_open())
                    .count(),
            }),
        });
        // Layer 2 — devices owned by this member.
        for d in &devices {
            let working = d.presence == mypulse_protocol::models::DevicePresence::Working;
            let conf = device_confidence(d, now, window);
            nodes.push(GraphNode {
                id: format!("device:{}", d.device_id),
                kind: GraphNodeKind::Device,
                label: d.name.clone(),
                sublabel: Some(format!("{}/{}", d.os, d.arch)),
                status: Some(
                    match d.presence {
                        mypulse_protocol::models::DevicePresence::Working => "working",
                        mypulse_protocol::models::DevicePresence::Idle => "idle",
                        mypulse_protocol::models::DevicePresence::Stopped => "stopped",
                        mypulse_protocol::models::DevicePresence::Unknown => "unknown",
                        mypulse_protocol::models::DevicePresence::Offline => "offline",
                    }
                    .to_string(),
                ),
                source: None,
                confidence: Some(conf),
                detail: serde_json::json!({
                    "member_id": d.member_id,
                    "paused": d.paused,
                    "last_seen_at": d.last_seen_at,
                }),
            });
            edges.push(GraphEdge {
                id: format!("edge:member:{id}:device:{}", d.device_id),
                from: format!("member:{id}"),
                to: format!("device:{}", d.device_id),
                kind: GraphEdgeKind::Owns,
                active: working,
                confidence: Some(conf),
                detail: serde_json::Value::Null,
            });
        }
    }

    // Layer 3 — repositories (viewer-filtered by build_repositories).
    let mut repo_node_ids: HashMap<String, String> = HashMap::new();
    for r in &repositories {
        let node_id = format!("repo:{}", r.repository_id);
        repo_node_ids.insert(r.repository_id.clone(), node_id.clone());
        let fresh_ws = worktrees.iter().any(|w| {
            w.repository_id == r.repository_id && observed_within(now, w.last_activity_at, window)
        });
        let conf = if r.open_sessions > 0 || fresh_ws {
            GraphConfidence::Observed
        } else if r.active_workspaces > 0 {
            GraphConfidence::Inferred
        } else {
            GraphConfidence::Stale
        };
        nodes.push(GraphNode {
            id: node_id,
            kind: GraphNodeKind::Repository,
            label: r.name.clone(),
            sublabel: r.owner.clone(),
            status: None,
            source: None,
            confidence: Some(conf),
            detail: serde_json::json!({
                "has_remote": r.has_remote,
                "active_members": r.active_members.len(),
                "active_workspaces": r.active_workspaces,
                "open_sessions": r.open_sessions,
            }),
        });
    }

    // Layer 2 → 3 — workspace edges (device → repository), one per worktree.
    let open_sessions_by_workspace: HashMap<&str, usize> = sessions
        .iter()
        .filter(|s| s.status.is_open())
        .filter_map(|s| s.workspace_id.as_deref().map(|w| (w, 0)))
        .fold(HashMap::new(), |mut m, (w, _)| {
            *m.entry(w).or_insert(0) += 1;
            m
        });
    for w in &worktrees {
        let Some(repo_node) = repo_node_ids.get(&w.repository_id) else {
            continue;
        };
        let device_node = format!("device:{}", w.device_id);
        // Only connect through a device node that exists in this graph (the
        // device might belong to a member filtered out above).
        if !nodes.iter().any(|n| n.id == device_node) {
            continue;
        }
        let fresh = observed_within(now, w.last_activity_at, window);
        let open = open_sessions_by_workspace
            .get(w.workspace_id.as_str())
            .copied()
            .unwrap_or(0);
        let (active, conf) = if fresh || open > 0 {
            (true, GraphConfidence::Observed)
        } else if w.active {
            (false, GraphConfidence::Inferred)
        } else {
            (false, GraphConfidence::Stale)
        };
        edges.push(GraphEdge {
            id: format!("edge:device:{}:{repo_node}:{}", w.device_id, w.workspace_id),
            from: device_node,
            to: repo_node.clone(),
            kind: GraphEdgeKind::Workspace,
            active,
            confidence: Some(conf),
            detail: serde_json::json!({
                "workspace_id": w.workspace_id,
                "branch": w.branch,
                "has_uncommitted_changes": w.has_uncommitted_changes,
                "modified_files": w.modified_files,
                "last_activity_at": w.last_activity_at,
                "open_sessions": open,
            }),
        });
    }

    // Layer 4 — coding sessions (viewer-filtered by build_sessions).
    for s in &sessions {
        let Some(repo_id) = s.repository_id.as_deref() else {
            continue;
        };
        let Some(repo_node) = repo_node_ids.get(repo_id) else {
            continue;
        };
        let fresh = observed_within(now, Some(s.updated_at), window);
        let status_open = s.status.is_open();
        let conf = if s.status == mypulse_protocol::events::SessionStatus::Stale {
            GraphConfidence::Stale
        } else if fresh {
            GraphConfidence::Observed
        } else {
            GraphConfidence::Inferred
        };
        nodes.push(GraphNode {
            id: format!("session:{}", s.session_id),
            kind: GraphNodeKind::Session,
            label: s.objective.clone().unwrap_or_else(|| "未上报目标".into()),
            sublabel: s.current_step.clone(),
            status: Some(s.status.as_str().to_string()),
            source: Some(s.source.as_str().to_string()),
            confidence: Some(conf),
            detail: serde_json::json!({
                "member_id": s.member_id,
                "device_id": s.device_id,
                "repository_id": s.repository_id,
                "workspace_id": s.workspace_id,
                "branch": worktrees.iter().find(|w| Some(&w.workspace_id) == s.workspace_id.as_ref()).and_then(|w| w.branch.clone()),
                "started_at": s.started_at,
                "updated_at": s.updated_at,
                "related_issue": s.related_issue,
                "related_pr": s.related_pr,
            }),
        });
        edges.push(GraphEdge {
            id: format!("edge:{repo_node}:session:{}", s.session_id),
            from: repo_node.clone(),
            to: format!("session:{}", s.session_id),
            kind: GraphEdgeKind::Runs,
            // An open session that nobody has updated recently is not
            // "actively working" — never animate it.
            active: status_open && fresh,
            confidence: Some(conf),
            detail: serde_json::json!({ "source": s.source.as_str() }),
        });
    }

    ActivityGraphResponse {
        revision,
        generated_at: now,
        nodes,
        edges,
    }
}
