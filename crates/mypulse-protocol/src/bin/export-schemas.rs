//! Exports versioned JSON Schema files for the Work Event Protocol.
//!
//! Usage: `mypulse-export-schemas [OUTPUT_DIR] [--check]`

use std::fs;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use mypulse_protocol::events::*;
use mypulse_protocol::models::*;
use mypulse_protocol::SCHEMA_VERSION;
use schemars::schema_for;
use serde_json::{json, Map, Value};
use uuid::Uuid;

fn schema_value<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(schema_for!(T)).expect("schema serializes")
}

fn hoist_definitions(payload_schema: &mut Value, root_defs: &mut Map<String, Value>) {
    if let Some(obj) = payload_schema.as_object_mut() {
        if let Some(Value::Object(defs)) = obj.remove("definitions") {
            for (k, v) in defs {
                root_defs.insert(k, v);
            }
        }
        obj.remove("$schema");
    }
}

fn event_schema(event_type: EventType, payload: Value, source_schema: &Value) -> Value {
    let mut root_defs = Map::new();
    let mut payload = payload;
    hoist_definitions(&mut payload, &mut root_defs);

    let mut properties = Map::new();
    properties.insert("schema_version".into(), json!({"const": SCHEMA_VERSION}));
    properties.insert(
        "event_id".into(),
        json!({"type": "string", "format": "uuid", "description": "Globally unique event id (UUID v7)"}),
    );
    properties.insert(
        "device_id".into(),
        json!({"type": "string", "format": "uuid"}),
    );
    for field in [
        "repository_id",
        "local_repository_id",
        "workspace_id",
        "session_id",
    ] {
        properties.insert(
            field.into(),
            json!({"type": ["string", "null"], "description": format!("Optional {field} context")}),
        );
    }
    properties.insert(
        "sequence".into(),
        json!({"type": "integer", "minimum": 1, "description": "Device-level monotonically increasing sequence number"}),
    );
    properties.insert(
        "occurred_at".into(),
        json!({"type": "string", "format": "date-time", "description": "Client clock time at which the event occurred"}),
    );
    properties.insert("source".into(), source_schema.clone());
    properties.insert(
        "event_type".into(),
        json!({"const": event_type.as_str(), "description": event_type.as_str()}),
    );
    properties.insert("payload".into(), payload);

    let required: Vec<&str> = [
        "schema_version",
        "event_id",
        "device_id",
        "repository_id",
        "local_repository_id",
        "workspace_id",
        "session_id",
        "sequence",
        "occurred_at",
        "source",
        "event_type",
        "payload",
    ]
    .to_vec();

    let mut doc = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "$id": format!("https://mypulse.dev/schemas/v{SCHEMA_VERSION}/events/{}.schema.json", event_type.as_str()),
        "title": format!("ActivityEvent ({event_type})"),
        "type": "object",
        "required": required,
        "properties": properties,
        "additionalProperties": false,
    });
    if !root_defs.is_empty() {
        doc.as_object_mut()
            .unwrap()
            .insert("definitions".into(), Value::Object(root_defs));
    }
    doc
}

fn all_event_schemas() -> Vec<(EventType, Value)> {
    let source = schema_value::<EventSource>();
    let mut out = Vec::new();
    macro_rules! add {
        ($ty:ty, $variant:ident) => {
            out.push((
                EventType::$variant,
                event_schema(EventType::$variant, schema_value::<$ty>(), &source),
            ));
        };
    }
    add!(DeviceHeartbeatPayload, DeviceHeartbeat);
    add!(DeviceStateSnapshotPayload, DeviceStateSnapshot);
    add!(DeviceOfflinePayload, DeviceOffline);
    add!(RepositoryDiscoveredPayload, RepositoryDiscovered);
    add!(RepositoryMigratedPayload, RepositoryMigrated);
    add!(RepositoryRemovedPayload, RepositoryRemoved);
    add!(WorktreeDiscoveredPayload, WorktreeDiscovered);
    add!(WorktreeRemovedPayload, WorktreeRemoved);
    add!(WorktreeStateChangedPayload, WorktreeStateChanged);
    add!(GitBranchChangedPayload, GitBranchChanged);
    add!(GitHeadChangedPayload, GitHeadChanged);
    add!(GitWorkspaceChangedPayload, GitWorkspaceChanged);
    add!(GitCommitCreatedPayload, GitCommitCreated);
    add!(SessionPayload, SessionStarted);
    add!(SessionPayload, SessionUpdated);
    add!(SessionPayload, SessionCompleted);
    add!(SessionPayload, SessionBlocked);
    add!(TestStartedPayload, TestStarted);
    add!(TestCompletedPayload, TestCompleted);
    add!(SummaryGeneratedPayload, SummaryGenerated);
    out
}

fn pretty(value: &Value) -> String {
    let mut s = serde_json::to_string_pretty(value).expect("pretty json");
    s.push('\n');
    s
}

fn generated_files() -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let event_schemas = all_event_schemas();
    let mut one_of = Vec::new();
    for (event_type, schema) in &event_schemas {
        let rel = PathBuf::from("events").join(format!("{}.schema.json", event_type.as_str()));
        files.push((rel, pretty(schema)));
        let mut inline = schema.clone();
        if let Some(obj) = inline.as_object_mut() {
            obj.remove("$schema");
            obj.remove("$id");
        }
        one_of.push(inline);
    }
    let mut combined = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "$id": format!("https://mypulse.dev/schemas/v{SCHEMA_VERSION}/activity-event.schema.json"),
        "title": "MyPulse ActivityEvent v1",
        "description": "Any protocol v1 event. Use event_type to select the payload shape.",
        "oneOf": one_of,
    });
    // Definitions inside oneOf branches that reference `#/definitions/...`
    // need to live at the document root.
    let branches = combined
        .get_mut("oneOf")
        .and_then(|v| v.as_array_mut())
        .expect("oneOf array");
    let mut hoisted: Vec<(String, Value)> = Vec::new();
    for branch in branches.iter_mut() {
        if let Some(obj) = branch.as_object_mut() {
            if let Some(Value::Object(d)) = obj.remove("definitions") {
                hoisted.extend(d);
            }
        }
    }
    if !hoisted.is_empty() {
        let obj = combined.as_object_mut().unwrap();
        let root_defs = obj
            .entry("definitions".to_string())
            .or_insert_with(|| json!({}));
        if let Some(map) = root_defs.as_object_mut() {
            for (k, v) in hoisted {
                map.entry(k).or_insert(v);
            }
        }
    }
    files.push((
        PathBuf::from("activity-event.schema.json"),
        pretty(&combined),
    ));

    // API/read-model schemas.
    let mut models_defs = Map::new();
    let mut models: Vec<(&str, Value)> = Vec::new();
    macro_rules! model {
        ($name:literal, $ty:ty) => {{
            let mut s = schema_value::<$ty>();
            hoist_definitions(&mut s, &mut models_defs);
            models.push(($name, s));
        }};
    }
    model!("DeviceStateSnapshotPayload", DeviceStateSnapshotPayload);
    model!("DashboardState", mypulse_protocol::api::DashboardState);
    model!("MembersResponse", mypulse_protocol::api::MembersResponse);
    model!(
        "RepositoriesResponse",
        mypulse_protocol::api::RepositoriesResponse
    );
    model!(
        "WorktreesResponse",
        mypulse_protocol::api::WorktreesResponse
    );
    model!("SessionsResponse", mypulse_protocol::api::SessionsResponse);
    model!("ActivityResponse", mypulse_protocol::api::ActivityResponse);
    model!("OverlapsResponse", mypulse_protocol::api::OverlapsResponse);
    model!(
        "SummariesResponse",
        mypulse_protocol::api::SummariesResponse
    );
    let mut models_props = Map::new();
    for (name, value) in models {
        models_props.insert(name.to_string(), value);
    }
    let mut models_doc = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "$id": format!("https://mypulse.dev/schemas/v{SCHEMA_VERSION}/models.schema.json"),
        "title": "MyPulse read models v1",
        "type": "object",
        "properties": models_props,
        "definitions": models_defs,
    });
    if let Some(obj) = models_doc.as_object_mut() {
        if obj
            .get("definitions")
            .and_then(|d| d.as_object())
            .map(|d| d.is_empty())
            .unwrap_or(true)
        {
            obj.remove("definitions");
        }
    }
    files.push((PathBuf::from("models.schema.json"), pretty(&models_doc)));
    files.extend(example_files());
    files
}

fn uid(n: u64) -> Uuid {
    Uuid::parse_str(&format!("01900000-0000-7000-8000-{n:012x}")).unwrap()
}

fn base_time() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-30T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn ctx(repo: bool, ws: bool, session: bool) -> EventContext {
    EventContext {
        repository_id: if repo {
            Some("repo_7c9d4f2a1b8e6c30".into())
        } else {
            None
        },
        local_repository_id: if repo {
            Some("lr_4f1c2a9b".into())
        } else {
            None
        },
        workspace_id: if ws { Some("ws_9a3e7b21".into()) } else { None },
        session_id: if session {
            Some("sess_5c2d8e41".into())
        } else {
            None
        },
    }
}

fn build_event(
    n: u64,
    seq: u64,
    source: EventSource,
    context: EventContext,
    body: EventBody,
) -> ActivityEvent {
    let mut e = ActivityEvent::new(
        uid(0xAA),
        seq,
        source,
        base_time() + chrono::Duration::seconds(n as i64),
        context,
        body,
    );
    e.event_id = uid(n);
    e
}

/// One deterministic, protocol-valid sample event per event type. These are
/// language-neutral fixtures for cross-language implementations and tests.
fn example_files() -> Vec<(PathBuf, String)> {
    let head = "3f9c2a7d1e4b6c8d0f2a4b6c8d0e2f4a6b8c0d2e".to_string();
    let prev = "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d".to_string();
    let active_ctx = ctx(true, true, true);
    let events = vec![
        build_event(
            1,
            1001,
            EventSource::Daemon,
            EventContext::default(),
            EventBody::DeviceHeartbeat(DeviceHeartbeatPayload {
                agent_version: "0.1.0".into(),
                paused: false,
                pending_events: 3,
                online_since: base_time(),
                generation: Some(1),
                heartbeat_interval_seconds: Some(60),
            }),
        ),
        build_event(
            2,
            1002,
            EventSource::Daemon,
            EventContext::default(),
            EventBody::DeviceStateSnapshot(DeviceStateSnapshotPayload {
                device: DeviceDescriptor {
                    name: "alice-macbook".into(),
                    os: "macos".into(),
                    arch: "aarch64".into(),
                    agent_version: "0.1.0".into(),
                },
                paused: false,
                repositories: vec![RepositoryDescriptor {
                    local_repository_id: "lr_4f1c2a9b".into(),
                    repository_id: "repo_7c9d4f2a1b8e6c30".into(),
                    name: "example".into(),
                    canonical_remote: Some("github.com/acme/example".into()),
                    host: Some("github.com".into()),
                    owner: Some("acme".into()),
                    has_remote: true,
                    worktree_count: 1,
                }],
                workspaces: vec![WorktreeSnapshot {
                    workspace_id: "ws_9a3e7b21".into(),
                    local_repository_id: "lr_4f1c2a9b".into(),
                    branch: Some("feat/example".into()),
                    head_commit: Some(head.clone()),
                    detached: false,
                    is_main: true,
                    ahead: Some(1),
                    behind: Some(0),
                    modified_files: 8,
                    staged_files: 2,
                    untracked_files: 1,
                    added_lines: 128,
                    deleted_lines: 36,
                    has_uncommitted_changes: true,
                    changed_files: vec!["src/lib.rs".into()],
                    last_activity_at: Some(base_time()),
                    outside_authorized_roots: false,
                    active: true,
                }],
                sessions: vec![WorkSession {
                    session_id: "sess_5c2d8e41".into(),
                    workspace_id: Some("ws_9a3e7b21".into()),
                    repository_id: Some("repo_7c9d4f2a1b8e6c30".into()),
                    member_id: None,
                    device_id: None,
                    source: EventSource::ClaudeCode,
                    objective: Some("Implement execution records".into()),
                    current_step: Some("Implement storage API".into()),
                    status: SessionStatus::Active,
                    latest_summary: None,
                    blockers: vec![],
                    related_issue: Some("#42".into()),
                    related_pr: None,
                    test_status: None,
                    coding: None,
                    started_at: base_time(),
                    updated_at: base_time(),
                    ended_at: None,
                }],
                generated_at: base_time(),
                generation: Some(1),
            }),
        ),
        build_event(
            19,
            1019,
            EventSource::Daemon,
            EventContext::default(),
            EventBody::DeviceOffline(DeviceOfflinePayload {
                generation: 1,
                pending_events: Some(0),
            }),
        ),
        build_event(
            3,
            1003,
            EventSource::RepositoryDiscovery,
            ctx(true, false, false),
            EventBody::RepositoryDiscovered(RepositoryDiscoveredPayload {
                local_repository_id: "lr_4f1c2a9b".into(),
                name: "example".into(),
                canonical_remote: Some("github.com/acme/example".into()),
                host: Some("github.com".into()),
                owner: Some("acme".into()),
                has_remote: true,
                worktree_count: 2,
            }),
        ),
        build_event(
            20,
            1020,
            EventSource::RepositoryDiscovery,
            ctx(true, false, false),
            EventBody::RepositoryMigrated(RepositoryMigratedPayload {
                local_repository_id: "lr_4f1c2a9b".into(),
                previous_repository_id: "repo_6f553e6b1c2a9b4d".into(),
                name: "renamed-example".into(),
                canonical_remote: Some("github.com/acme/renamed-example".into()),
                host: Some("github.com".into()),
                owner: Some("acme".into()),
                has_remote: true,
                worktree_count: 2,
            }),
        ),
        build_event(
            4,
            1004,
            EventSource::RepositoryDiscovery,
            ctx(true, false, false),
            EventBody::RepositoryRemoved(RepositoryRemovedPayload {
                local_repository_id: "lr_4f1c2a9b".into(),
                reason: RemovalReason::Excluded,
            }),
        ),
        build_event(
            5,
            1005,
            EventSource::WorktreeDiscovery,
            ctx(true, true, false),
            EventBody::WorktreeDiscovered(WorktreeDiscoveredPayload {
                local_repository_id: "lr_4f1c2a9b".into(),
                branch: Some("feat/example".into()),
                head_commit: Some(head.clone()),
                detached: false,
                is_main: false,
                outside_authorized_roots: false,
            }),
        ),
        build_event(
            6,
            1006,
            EventSource::WorktreeDiscovery,
            ctx(true, true, false),
            EventBody::WorktreeRemoved(WorktreeRemovedPayload {
                local_repository_id: "lr_4f1c2a9b".into(),
                reason: RemovalReason::Deleted,
            }),
        ),
        build_event(
            7,
            1007,
            EventSource::GitWatcher,
            ctx(true, true, false),
            EventBody::WorktreeStateChanged(WorktreeStateChangedPayload {
                branch: Some("feat/example".into()),
                head_commit: Some(head.clone()),
                detached: false,
                ahead: Some(1),
                behind: Some(0),
                modified_files: 8,
                staged_files: 2,
                untracked_files: 1,
                added_lines: 128,
                deleted_lines: 36,
                has_uncommitted_changes: true,
                changed_files: vec!["src/lib.rs".into()],
                last_activity_at: Some(base_time()),
            }),
        ),
        build_event(
            8,
            1008,
            EventSource::GitWatcher,
            ctx(true, true, false),
            EventBody::GitBranchChanged(GitBranchChangedPayload {
                previous_branch: Some("main".into()),
                branch: Some("feat/example".into()),
                detached: false,
                head_commit: Some(head.clone()),
            }),
        ),
        build_event(
            9,
            1009,
            EventSource::GitWatcher,
            ctx(true, true, false),
            EventBody::GitHeadChanged(GitHeadChangedPayload {
                previous_head: Some(prev.clone()),
                head_commit: Some(head.clone()),
                branch: Some("feat/example".into()),
                detached: false,
            }),
        ),
        build_event(
            10,
            1010,
            EventSource::GitWatcher,
            ctx(true, true, false),
            EventBody::GitWorkspaceChanged(GitWorkspaceChangedPayload {
                branch: Some("feat/example".into()),
                detached: false,
                modified_files: 8,
                staged_files: 2,
                untracked_files: 1,
                added_lines: 128,
                deleted_lines: 36,
                has_uncommitted_changes: true,
                changed_files: vec!["src/lib.rs".into()],
                last_activity_at: Some(base_time()),
            }),
        ),
        build_event(
            11,
            1011,
            EventSource::GitWatcher,
            ctx(true, true, false),
            EventBody::GitCommitCreated(GitCommitCreatedPayload {
                commit_hash: head.clone(),
                parent_hash: Some(prev.clone()),
                branch: Some("feat/example".into()),
                files_changed: 3,
                insertions: 128,
                deletions: 36,
            }),
        ),
        build_event(
            12,
            1012,
            EventSource::ClaudeCode,
            active_ctx.clone(),
            EventBody::SessionStarted(SessionPayload {
                source: EventSource::ClaudeCode,
                objective: Some("Implement execution records".into()),
                current_step: None,
                status: Some(SessionStatus::Active),
                latest_summary: None,
                blockers: None,
                related_issue: Some("#42".into()),
                related_pr: None,
                coding: None,
                updated_at: Some(base_time()),
                ended_at: None,
            }),
        ),
        build_event(
            13,
            1013,
            EventSource::ClaudeCode,
            active_ctx.clone(),
            EventBody::SessionUpdated(SessionPayload {
                source: EventSource::ClaudeCode,
                objective: None,
                current_step: Some("Implement storage API".into()),
                status: Some(SessionStatus::Active),
                latest_summary: None,
                blockers: None,
                related_issue: None,
                related_pr: None,
                coding: Some(CodingSessionMeta {
                    tool: CodingTool::ClaudeCode,
                    native_session_id: Some("cc-example-1".into()),
                    activity_state: Some(CodingActivityState::Active),
                    state_evidence: Some(StateEvidence::Observed),
                    state_reason: Some("hook_prompt_submitted".into()),
                    confidence: Some(Confidence::High),
                    activity_source: Some("claude-code.hooks".into()),
                    tool_version: Some("2.1.358".into()),
                    is_worktree: Some(true),
                    recent_files_changed: Some(5),
                    activity_summary: Some(
                        "正在项目 MyPulse 的 feat/example 分支使用 Claude Code 开发（独立 worktree） · 最近修改了 5 个文件".into(),
                    ),
                    last_activity_at: Some(base_time()),
                }),
                updated_at: Some(base_time()),
                ended_at: None,
            }),
        ),
        build_event(
            14,
            1014,
            EventSource::ClaudeCode,
            active_ctx.clone(),
            EventBody::SessionBlocked(SessionPayload {
                source: EventSource::ClaudeCode,
                objective: None,
                current_step: None,
                status: Some(SessionStatus::Blocked),
                latest_summary: None,
                blockers: Some(vec!["Waiting for API changes".into()]),
                related_issue: None,
                related_pr: None,
                coding: None,
                updated_at: Some(base_time()),
                ended_at: None,
            }),
        ),
        build_event(
            15,
            1015,
            EventSource::ClaudeCode,
            active_ctx.clone(),
            EventBody::SessionCompleted(SessionPayload {
                source: EventSource::ClaudeCode,
                objective: None,
                current_step: None,
                status: Some(SessionStatus::Completed),
                latest_summary: Some("Implementation completed".into()),
                blockers: None,
                related_issue: None,
                related_pr: None,
                coding: None,
                updated_at: Some(base_time()),
                ended_at: Some(base_time()),
            }),
        ),
        build_event(
            16,
            1016,
            EventSource::TestReporter,
            active_ctx.clone(),
            EventBody::TestStarted(TestStartedPayload {
                framework: Some("cargo".into()),
                target: Some("workspace".into()),
            }),
        ),
        build_event(
            17,
            1017,
            EventSource::TestReporter,
            active_ctx.clone(),
            EventBody::TestCompleted(TestCompletedPayload {
                framework: Some("cargo".into()),
                target: Some("workspace".into()),
                outcome: TestOutcome::Passed,
                passed: Some(42),
                failed: Some(0),
                skipped: Some(1),
                duration_ms: Some(1200),
                summary: Some("all tests passed".into()),
            }),
        ),
        build_event(
            18,
            1018,
            EventSource::AiSummary,
            active_ctx,
            EventBody::SummaryGenerated(SummaryGeneratedPayload {
                summary_id: uid(0xBB),
                scope: SummaryScope::Session,
                provider: "anthropic".into(),
                model: "claude-opus-5-6".into(),
                text: "Implemented the storage API and test coverage; ready for review.".into(),
                period_start: base_time(),
                period_end: base_time() + chrono::Duration::minutes(30),
                source_event_ids: vec![uid(16), uid(17)],
            }),
        ),
    ];
    events
        .iter()
        .map(|e| {
            (
                PathBuf::from("examples").join(format!("{}.json", e.event_type().as_str())),
                pretty(&serde_json::to_value(e).expect("serialize example")),
            )
        })
        .collect()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut check = false;
    let mut out_dir = PathBuf::from("schemas/v1");
    for arg in args.by_ref() {
        if arg == "--check" {
            check = true;
        } else {
            out_dir = PathBuf::from(arg);
        }
    }
    let files = generated_files();
    let mut stale = Vec::new();
    for (rel, content) in &files {
        let path = out_dir.join(rel);
        if check {
            match fs::read_to_string(&path) {
                Ok(existing) if existing == *content => {}
                _ => stale.push(path),
            }
        } else {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create schema directory");
            }
            fs::write(&path, content).expect("write schema");
            println!("wrote {}", path.display());
        }
    }
    if check {
        if stale.is_empty() {
            println!("schemas up to date ({} files)", files.len());
        } else {
            eprintln!("stale schema files (run export-schemas):");
            for p in stale {
                eprintln!("  {}", p.display());
            }
            std::process::exit(1);
        }
    }
}
