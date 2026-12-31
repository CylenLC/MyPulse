//! Server API integration tests: auth, idempotent ingestion, late-event
//! protection, snapshots, ACL filtering, SSE, GitHub webhooks and overlaps.

use std::time::Duration;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use mypulse_protocol::api::*;
use mypulse_protocol::events::*;
use mypulse_protocol::models::*;
use mypulse_protocol::{EventContext, SCHEMA_VERSION};
use mypulse_server::config::ServerConfig;
use mypulse_server::RunningServer;
use mypulse_test_support::{query_value, start_mock_github};
use reqwest::StatusCode;
use serde_json::{json, Value};
use sha2::Sha256;
use tempfile::TempDir;
use uuid::Uuid;

struct TestServer {
    _tmp: TempDir,
    server: RunningServer,
    http: reqwest::Client,
    admin_token: String,
    webhook_secret: String,
}

impl TestServer {
    fn url(&self, path: &str) -> String {
        format!("{}{}", self.server.base_url(), path)
    }
}

async fn start_server() -> TestServer {
    start_server_with(None).await
}

async fn start_server_with(dashboard_token: Option<&str>) -> TestServer {
    let tmp = tempfile::tempdir().unwrap();
    let admin_token = "admin-secret-token".to_string();
    let webhook_secret = "webhook-secret".to_string();
    let config = ServerConfig {
        bind: "127.0.0.1:0".to_string(),
        db_path: tmp.path().join("server.db"),
        admin_token: Some(admin_token.clone()),
        dashboard_token: dashboard_token.map(String::from),
        github_webhook_secret: Some(webhook_secret.clone()),
        github_token: None,
        github_repos: Vec::new(),
        github_poll_seconds: 900,
        offline_timeout_seconds: 180,
        public_url: None,
        ..ServerConfig::default()
    };
    let server = mypulse_server::start(config).await.unwrap();
    TestServer {
        _tmp: tmp,
        server,
        http: reqwest::Client::new(),
        admin_token,
        webhook_secret,
    }
}

struct MemberDevice {
    member_id: String,
    device_id: Uuid,
    token: String,
}

async fn create_member(
    s: &TestServer,
    name: &str,
    handle: &str,
    github: Option<&str>,
) -> (String, String) {
    let mut body = json!({"name": name, "handle": handle});
    if let Some(g) = github {
        body["github_login"] = json!(g);
    }
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/members"))
        .bearer_auth(&s.admin_token)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "{}",
        resp.text().await.unwrap()
    );
    let v: Value = resp.json().await.unwrap();
    (
        v["member_id"].as_str().unwrap().to_string(),
        v["enrollment_token"].as_str().unwrap().to_string(),
    )
}

async fn register_device(
    s: &TestServer,
    enrollment_token: &str,
    device_name: &str,
) -> RegisterDeviceResponse {
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/devices/register"))
        .bearer_auth(enrollment_token)
        .json(&RegisterDeviceRequest {
            device_id: Uuid::now_v7(),
            device_name: device_name.to_string(),
            os: "macos".into(),
            arch: "aarch64".into(),
            agent_version: "0.1.0".into(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "{}",
        resp.text().await.unwrap()
    );
    resp.json().await.unwrap()
}

async fn new_member_device(
    s: &TestServer,
    name: &str,
    handle: &str,
    github: Option<&str>,
    device: &str,
) -> MemberDevice {
    let (member_id, token) = create_member(s, name, handle, github).await;
    let reg = register_device(s, &token, device).await;
    let _ = name;
    MemberDevice {
        member_id,
        device_id: reg.device_id,
        token: reg.access_token,
    }
}

async fn post_batch(s: &TestServer, token: &str, events: &[ActivityEvent]) -> (StatusCode, Value) {
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/events/batch"))
        .bearer_auth(token)
        .json(&EventBatchRequest {
            events: events.to_vec(),
        })
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    (status, body)
}

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + secs, 0).unwrap()
}

fn ctx(repo: Option<&str>, ws: Option<&str>, session: Option<&str>) -> EventContext {
    EventContext {
        repository_id: repo.map(String::from),
        local_repository_id: Some("lr_local".into()),
        workspace_id: ws.map(String::from),
        session_id: session.map(String::from),
    }
}

fn make_event(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    source: EventSource,
    context: EventContext,
    body: EventBody,
) -> ActivityEvent {
    let mut e = ActivityEvent::new(device, seq, source, occurred, context, body);
    e.event_id = Uuid::now_v7();
    e
}

fn repo_discovered(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    repo: &str,
    local: &str,
    name: &str,
) -> ActivityEvent {
    make_event(
        device,
        seq,
        occurred,
        EventSource::RepositoryDiscovery,
        EventContext {
            repository_id: Some(repo.into()),
            local_repository_id: Some(local.into()),
            workspace_id: None,
            session_id: None,
        },
        EventBody::RepositoryDiscovered(RepositoryDiscoveredPayload {
            local_repository_id: local.into(),
            name: name.into(),
            canonical_remote: Some(format!("github.com/acme/{name}")),
            host: Some("github.com".into()),
            owner: Some("acme".into()),
            has_remote: true,
            worktree_count: 1,
        }),
    )
}

fn worktree_discovered(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    repo: &str,
    ws: &str,
    branch: &str,
) -> ActivityEvent {
    make_event(
        device,
        seq,
        occurred,
        EventSource::WorktreeDiscovery,
        ctx(Some(repo), Some(ws), None),
        EventBody::WorktreeDiscovered(WorktreeDiscoveredPayload {
            local_repository_id: "lr_local".into(),
            branch: Some(branch.into()),
            head_commit: Some("1111111111111111111111111111111111111111".into()),
            detached: false,
            is_main: true,
            outside_authorized_roots: false,
        }),
    )
}

fn workspace_changed(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    repo: &str,
    ws: &str,
    modified: u32,
    files: &[&str],
) -> ActivityEvent {
    make_event(
        device,
        seq,
        occurred,
        EventSource::GitWatcher,
        ctx(Some(repo), Some(ws), None),
        EventBody::GitWorkspaceChanged(GitWorkspaceChangedPayload {
            branch: Some(
                match ws {
                    "ws_a" => "feat/auth",
                    "ws_b" => "feat/auth-v2",
                    _ => "feat/x",
                }
                .into(),
            ),
            detached: false,
            modified_files: modified,
            staged_files: 1,
            untracked_files: 0,
            added_lines: 10,
            deleted_lines: 2,
            has_uncommitted_changes: true,
            changed_files: files.iter().map(|s| s.to_string()).collect(),
            last_activity_at: Some(occurred),
        }),
    )
}

fn session_payload(
    objective: Option<&str>,
    step: Option<&str>,
    status: Option<SessionStatus>,
) -> SessionPayload {
    SessionPayload {
        source: EventSource::ClaudeCode,
        objective: objective.map(String::from),
        current_step: step.map(String::from),
        status,
        latest_summary: None,
        blockers: None,
        related_issue: None,
        related_pr: None,
        coding: None,
        updated_at: None,
        ended_at: None,
    }
}

fn session_started(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    repo: &str,
    ws: &str,
    session: &str,
    objective: Option<&str>,
) -> ActivityEvent {
    make_event(
        device,
        seq,
        occurred,
        EventSource::ClaudeCode,
        ctx(Some(repo), Some(ws), Some(session)),
        EventBody::SessionStarted(session_payload(
            objective,
            None,
            Some(SessionStatus::Active),
        )),
    )
}

async fn get_json(s: &TestServer, path: &str, token: Option<&str>) -> (StatusCode, Value) {
    let mut req = s.http.get(s.url(path));
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let resp = req.send().await.unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    (status, body)
}

// ---------------------------------------------------------------------------
// Registration & auth
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registration_auth_and_revocation() {
    let s = start_server().await;
    let (status, body) = get_json(&s, "/healthz", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["github_webhook_configured"], true);

    let (_, token) = create_member(&s, "Alice", "alice", Some("alice-gh")).await;
    // Enrollment token works exactly once.
    let reg = register_device(&s, &token, "alice-mbp").await;
    assert!(reg.access_token.starts_with("mpd_"));
    assert_eq!(reg.member.handle, "alice");
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/devices/register"))
        .bearer_auth(&token)
        .json(&RegisterDeviceRequest {
            device_id: Uuid::now_v7(),
            device_name: "x".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            agent_version: "0.1.0".into(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // A second device for the same member needs a fresh token.
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/members/alice/tokens"))
        .bearer_auth(&s.admin_token)
        .json(&json!({"label": "second"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = resp.json().await.unwrap();
    let reg2 = register_device(&s, v["enrollment_token"].as_str().unwrap(), "alice-linux").await;
    assert_ne!(reg2.device_id, reg.device_id);

    // Admin API rejects missing/incorrect admin token.
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/members"))
        .json(&json!({"name": "Eve", "handle": "eve"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Batch requires a valid device credential.
    let (status, _) = post_batch(&s, "mpd_bogus", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = post_batch(&s, &reg.access_token, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"].as_array().unwrap().len(), 0);

    // Devices endpoint lists both devices.
    let (status, devices) = get_json(&s, "/api/v1/mypulse/devices", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(devices["devices"].as_array().unwrap().len(), 2);

    // Revoke the first device with its own token (logout-style).
    let resp = s
        .http
        .delete(s.url(&format!("/api/v1/mypulse/devices/{}", reg.device_id)))
        .bearer_auth(&reg.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (status, _) = post_batch(&s, &reg.access_token, &[]).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "revoked device token must be rejected"
    );

    // Another member cannot revoke Alice's second device.
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let resp = s
        .http
        .delete(s.url(&format!("/api/v1/mypulse/devices/{}", reg2.device_id)))
        .bearer_auth(&bob.token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    // Admin can.
    let resp = s
        .http
        .delete(s.url(&format!("/api/v1/mypulse/devices/{}", reg2.device_id)))
        .bearer_auth(&s.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn dashboard_token_protects_reads() {
    let s = start_server_with(Some("read-token")).await;
    let (status, _) = get_json(&s, "/api/v1/mypulse/state", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = get_json(&s, "/api/v1/mypulse/members", Some("wrong")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = get_json(&s, "/api/v1/mypulse/members", Some("read-token")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = get_json(&s, "/api/v1/mypulse/state?token=read-token", None).await;
    assert_eq!(status, StatusCode::OK);
    // Dashboard assets themselves stay reachable so the token prompt can render.
    let resp = s.http.get(s.url("/dashboard")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

// ---------------------------------------------------------------------------
// Ingestion semantics
// ---------------------------------------------------------------------------

#[tokio::test]
async fn batch_ingestion_is_idempotent_and_validates() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let e1 = repo_discovered(dev, 1, at(1), "repo_a", "lr_local", "alpha");
    let e2 = worktree_discovered(dev, 2, at(2), "repo_a", "ws_1", "main");
    let (status, body) = post_batch(&s, &m.token, &[e1.clone(), e2.clone()]).await;
    assert_eq!(status, StatusCode::OK);
    let results = body["results"].as_array().unwrap();
    assert_eq!(results[0]["status"], "accepted");
    assert_eq!(results[1]["status"], "accepted");
    assert_eq!(body["ack_sequence"], 2);

    // Exact redelivery is acknowledged as duplicate and changes nothing.
    let (_, body) = post_batch(&s, &m.token, &[e1.clone(), e2.clone()]).await;
    let results = body["results"].as_array().unwrap();
    assert_eq!(results[0]["status"], "duplicate");
    assert_eq!(results[1]["status"], "duplicate");

    // Same sequence with a different event id is rejected (conflict).
    let mut conflicting = workspace_changed(dev, 2, at(3), "repo_a", "ws_1", 1, &[]);
    conflicting.event_id = Uuid::now_v7();
    let (_, body) = post_batch(&s, &m.token, &[conflicting]).await;
    assert_eq!(body["results"][0]["status"], "rejected");
    assert!(body["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("sequence_conflict"));

    // Event claiming another device id is rejected.
    let mut foreign = workspace_changed(Uuid::now_v7(), 3, at(4), "repo_a", "ws_1", 1, &[]);
    foreign.event_id = Uuid::now_v7();
    let (_, body) = post_batch(&s, &m.token, &[foreign]).await;
    assert_eq!(body["results"][0]["status"], "rejected");
    assert!(body["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("device_mismatch"));

    // Malformed event in a batch yields a per-item rejection, not a batch failure.
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/events/batch"))
        .bearer_auth(&m.token)
        .json(&json!({"events": [{"event_id": "01900000-0000-7000-8000-000000000001", "event_type": "git.unknown", "payload": {}}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["results"][0]["status"], "rejected");

    // Batch size limit.
    let many: Vec<Value> = (0..101)
        .map(|i| {
            serde_json::to_value(workspace_changed(
                dev,
                100 + i,
                at(10 + i as i64),
                "repo_a",
                "ws_1",
                1,
                &[],
            ))
            .unwrap()
        })
        .collect();
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/events/batch"))
        .bearer_auth(&m.token)
        .json(&json!({"events": many}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // Exactly one workspace state row exists despite duplicates/conflicts.
    let (_, wt) = get_json(&s, "/api/v1/mypulse/worktrees", None).await;
    assert_eq!(wt["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(wt["worktrees"][0]["branch"], "main");
}

#[tokio::test]
async fn late_events_do_not_overwrite_current_state() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let newer = workspace_changed(dev, 5, at(100), "repo_a", "ws_1", 7, &["src/new.rs"]);
    let older = workspace_changed(dev, 2, at(50), "repo_a", "ws_1", 1, &["src/old.rs"]);
    // Deliver the newer event first (e.g. the older one was delayed in transit).
    let (_, body) = post_batch(&s, &m.token, std::slice::from_ref(&newer)).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let (_, body) = post_batch(&s, &m.token, std::slice::from_ref(&older)).await;
    assert_eq!(
        body["results"][0]["status"], "accepted",
        "late event is still stored historically"
    );

    let (_, wt) = get_json(&s, "/api/v1/mypulse/worktrees", None).await;
    let w = &wt["worktrees"][0];
    assert_eq!(
        w["modified_files"], 7,
        "late event must not overwrite newer state"
    );
    assert_eq!(w["changed_files"], json!(["src/new.rs"]));

    // Session transition: completed (newer) then a late update (older) is ignored.
    let started = session_started(
        dev,
        6,
        at(101),
        "repo_a",
        "ws_1",
        "sess_1",
        Some("Implement storage"),
    );
    let completed = make_event(
        dev,
        7,
        at(120),
        EventSource::SessionCli,
        ctx(Some("repo_a"), Some("ws_1"), Some("sess_1")),
        EventBody::SessionCompleted(SessionPayload {
            source: EventSource::SessionCli,
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Completed),
            latest_summary: Some("Done".into()),
            blockers: None,
            related_issue: None,
            related_pr: None,
            coding: None,
            updated_at: None,
            ended_at: Some(at(120)),
        }),
    );
    let late_update = make_event(
        dev,
        8,
        at(110),
        EventSource::SessionCli,
        ctx(Some("repo_a"), Some("ws_1"), Some("sess_1")),
        EventBody::SessionUpdated(session_payload(
            None,
            Some("stale step"),
            Some(SessionStatus::Active),
        )),
    );
    let (_, body) = post_batch(&s, &m.token, &[started, completed]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, body) = post_batch(&s, &m.token, &[late_update]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let (_, sessions) = get_json(&s, "/api/v1/mypulse/sessions", None).await;
    let sess = &sessions["sessions"][0];
    assert_eq!(sess["status"], "completed");
    assert_eq!(sess["current_step"], Value::Null);
    assert_eq!(sess["latest_summary"], "Done");

    // History is still complete: all events are persisted.
    let db = s.server.state.db.lock();
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 5);
}

#[tokio::test]
async fn test_results_and_activity_timeline_filtering() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let mut events = vec![
        repo_discovered(dev, 1, at(1), "repo_a", "lr_local", "alpha"),
        worktree_discovered(dev, 2, at(2), "repo_a", "ws_1", "main"),
        session_started(
            dev,
            3,
            at(3),
            "repo_a",
            "ws_1",
            "sess_1",
            Some("Implement execution records"),
        ),
        workspace_changed(dev, 4, at(4), "repo_a", "ws_1", 3, &["src/lib.rs"]),
    ];
    let mut heartbeat = make_event(
        dev,
        5,
        at(5),
        EventSource::Daemon,
        EventContext::default(),
        EventBody::DeviceHeartbeat(DeviceHeartbeatPayload {
            agent_version: "0.1.0".into(),
            paused: false,
            pending_events: 0,
            online_since: at(0),
            generation: None,
            heartbeat_interval_seconds: None,
        }),
    );
    heartbeat.event_id = Uuid::now_v7();
    events.push(heartbeat);
    events.push(make_event(
        dev,
        6,
        at(6),
        EventSource::SessionCli,
        ctx(Some("repo_a"), Some("ws_1"), Some("sess_1")),
        EventBody::SessionUpdated(session_payload(
            None,
            Some("Implement storage API"),
            Some(SessionStatus::Active),
        )),
    ));
    events.push(make_event(
        dev,
        7,
        at(7),
        EventSource::SessionCli,
        ctx(Some("repo_a"), Some("ws_1"), Some("sess_1")),
        EventBody::SessionBlocked(SessionPayload {
            source: EventSource::SessionCli,
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Blocked),
            latest_summary: None,
            blockers: Some(vec!["Waiting for API changes".into()]),
            related_issue: None,
            related_pr: None,
            coding: None,
            updated_at: None,
            ended_at: None,
        }),
    ));
    events.push(make_event(
        dev,
        8,
        at(8),
        EventSource::TestReporter,
        ctx(Some("repo_a"), Some("ws_1"), Some("sess_1")),
        EventBody::TestCompleted(TestCompletedPayload {
            framework: Some("cargo".into()),
            target: Some("workspace".into()),
            outcome: TestOutcome::Passed,
            passed: Some(42),
            failed: Some(0),
            skipped: Some(1),
            duration_ms: Some(1200),
            summary: None,
        }),
    ));
    events.push(make_event(
        dev,
        9,
        at(9),
        EventSource::GitWatcher,
        ctx(Some("repo_a"), Some("ws_1"), None),
        EventBody::GitCommitCreated(GitCommitCreatedPayload {
            commit_hash: "abcdef1234567890abcdef1234567890abcdef12".into(),
            parent_hash: None,
            branch: Some("main".into()),
            files_changed: 3,
            insertions: 40,
            deletions: 5,
        }),
    ));
    let (_, body) = post_batch(&s, &m.token, &events).await;
    assert!(
        body["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "accepted"),
        "{body}"
    );

    let (status, activity) = get_json(&s, "/api/v1/mypulse/activity", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = activity["items"].as_array().unwrap();
    let types: Vec<&str> = items
        .iter()
        .map(|i| i["event_type"].as_str().unwrap())
        .collect();
    // Timeline-worthy events only: no workspace_changed, no heartbeat, no raw state.
    assert!(!types.contains(&"git.workspace_changed"));
    assert!(!types.contains(&"device.heartbeat"));
    assert!(types.contains(&"session.started"));
    assert!(types.contains(&"session.updated"));
    assert!(types.contains(&"session.blocked"));
    assert!(types.contains(&"test.completed"));
    assert!(types.contains(&"git.commit_created"));
    assert!(types.contains(&"worktree.discovered"));
    let started = items
        .iter()
        .find(|i| i["event_type"] == "session.started")
        .unwrap();
    assert_eq!(started["summary"], "开始工作：Implement execution records");
    assert_eq!(started["source"], "claude-code");
    assert_eq!(started["member_name"], "Alice");
    let blocked = items
        .iter()
        .find(|i| i["event_type"] == "session.blocked")
        .unwrap();
    assert!(blocked["summary"]
        .as_str()
        .unwrap()
        .contains("Waiting for API changes"));
    let test = items
        .iter()
        .find(|i| i["event_type"] == "test.completed")
        .unwrap();
    assert_eq!(test["summary"], "测试通过：42 通过，0 失败，1 跳过");

    // Test status projected onto the session.
    let (_, sessions) = get_json(&s, "/api/v1/mypulse/sessions", None).await;
    assert_eq!(sessions["sessions"][0]["test_status"]["outcome"], "passed");

    // Cursor pagination only returns newer items.
    let last_cursor = activity["items"].as_array().unwrap().last().unwrap()["cursor"]
        .as_i64()
        .unwrap();
    let (_, page) = get_json(
        &s,
        &format!("/api/v1/mypulse/activity?after={last_cursor}"),
        None,
    )
    .await;
    assert!(page["items"].as_array().unwrap().is_empty());

    // Non-paused heartbeat marks the device online; a stale last_seen does not.
    let (_, members) = get_json(&s, "/api/v1/mypulse/members", None).await;
    let member = &members["members"][0];
    assert_eq!(member["online"], true);
    assert_eq!(member["devices"][0]["online"], true);
    assert_eq!(member["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(member["sessions"].as_array().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// Snapshots
// ---------------------------------------------------------------------------

#[tokio::test]
async fn snapshot_sets_authoritative_device_state() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let snapshot = DeviceStateSnapshotPayload {
        device: DeviceDescriptor {
            name: "alice-mbp".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            agent_version: "0.1.0".into(),
        },
        paused: false,
        repositories: vec![RepositoryDescriptor {
            local_repository_id: "lr_1".into(),
            repository_id: "repo_snap".into(),
            name: "alpha".into(),
            canonical_remote: Some("github.com/acme/alpha".into()),
            host: Some("github.com".into()),
            owner: Some("acme".into()),
            has_remote: true,
            worktree_count: 2,
        }],
        workspaces: vec![WorktreeSnapshot {
            workspace_id: "ws_1".into(),
            local_repository_id: "lr_1".into(),
            branch: Some("main".into()),
            head_commit: Some("2222222222222222222222222222222222222222".into()),
            detached: false,
            is_main: true,
            ahead: Some(2),
            behind: Some(0),
            modified_files: 2,
            staged_files: 0,
            untracked_files: 1,
            added_lines: 12,
            deleted_lines: 1,
            has_uncommitted_changes: true,
            changed_files: vec!["src/a.rs".into()],
            last_activity_at: Some(at(200)),
            outside_authorized_roots: false,
            active: true,
        }],
        sessions: vec![WorkSession {
            session_id: "sess_1".into(),
            workspace_id: Some("ws_1".into()),
            repository_id: Some("repo_snap".into()),
            member_id: None,
            device_id: None,
            source: EventSource::SessionCli,
            objective: Some("Snapshot objective".into()),
            current_step: Some("Step 1".into()),
            status: SessionStatus::Active,
            latest_summary: None,
            blockers: vec![],
            related_issue: None,
            related_pr: None,
            test_status: None,
            coding: None,
            started_at: at(150),
            updated_at: at(200),
            ended_at: None,
        }],
        generated_at: at(300),
        generation: None,
    };
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/snapshots"))
        .bearer_auth(&m.token)
        .json(&SnapshotRequest {
            schema_version: SCHEMA_VERSION,
            snapshot: snapshot.clone(),
        })
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", None).await;
    assert_eq!(state["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(state["worktrees"][0]["workspace_id"], "ws_1");
    assert_eq!(state["worktrees"][0]["modified_files"], 2);
    assert_eq!(state["worktrees"][0]["member_name"], "Alice");
    assert_eq!(state["repositories"][0]["name"], "alpha");
    assert_eq!(state["sessions"][0]["objective"], "Snapshot objective");

    // Events newer than the snapshot still apply after it.
    let newer = workspace_changed(dev, 1, at(400), "repo_snap", "ws_1", 9, &["src/b.rs"]);
    let (_, body) = post_batch(&s, &m.token, &[newer]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let (_, wt) = get_json(&s, "/api/v1/mypulse/worktrees", None).await;
    assert_eq!(wt["worktrees"][0]["modified_files"], 9);

    // A later snapshot missing the workspace/session deactivates and expires them.
    let mut snap2 = snapshot.clone();
    snap2.workspaces.clear();
    snap2.sessions.clear();
    snap2.generated_at = at(500);
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/snapshots"))
        .bearer_auth(&m.token)
        .json(&SnapshotRequest {
            schema_version: SCHEMA_VERSION,
            snapshot: snap2,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", None).await;
    assert!(
        state["worktrees"].as_array().unwrap().is_empty(),
        "workspace should be inactive after authoritative snapshot"
    );
    assert_eq!(state["sessions"][0]["status"], "stale");
    // The snapshot endpoint counts as recent contact, so the device is online.
    assert_eq!(state["members"][0]["online"], true);
}

// ---------------------------------------------------------------------------
// Project access control
// ---------------------------------------------------------------------------

#[tokio::test]
async fn project_acl_filters_device_reads() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-dev").await;
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let bd = bob.device_id;
    let events = vec![
        repo_discovered(bd, 1, at(1), "repo_public", "lr_local", "public-repo"),
        worktree_discovered(bd, 2, at(2), "repo_public", "ws_pub", "main"),
        repo_discovered(bd, 3, at(3), "repo_secret", "lr_local", "secret-repo"),
        worktree_discovered(bd, 4, at(4), "repo_secret", "ws_sec", "feat/secret"),
        workspace_changed(
            bd,
            5,
            at(5),
            "repo_secret",
            "ws_sec",
            4,
            &["secret/file.rs"],
        ),
        session_started(
            bd,
            6,
            at(6),
            "repo_secret",
            "ws_sec",
            "sess_sec",
            Some("Secret objective"),
        ),
    ];
    let (_, body) = post_batch(&s, &bob.token, &events).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    // Restrict repo_secret and grant only Alice.
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/projects/repo_secret/access"))
        .bearer_auth(&s.admin_token)
        .json(&json!({"action": "restrict"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/projects/repo_secret/access"))
        .bearer_auth(&s.admin_token)
        .json(&json!({"action": "grant", "member": "alice"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["restricted"], true);
    assert_eq!(v["members"][0], alice.member_id);

    // Bob's device token: no secret repo in any read endpoint.
    for path in [
        "/api/v1/mypulse/repositories",
        "/api/v1/mypulse/worktrees",
        "/api/v1/mypulse/sessions",
        "/api/v1/mypulse/activity",
        "/api/v1/mypulse/overlaps",
        "/api/v1/mypulse/state",
    ] {
        let (status, body) = get_json(&s, path, Some(&bob.token)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let text = body.to_string();
        assert!(
            !text.contains("secret-repo")
                && !text.contains("repo_secret")
                && !text.contains("Secret objective"),
            "leak in {path}: {text}"
        );
    }
    let (_, bob_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&bob.token)).await;
    assert_eq!(bob_repos["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(bob_repos["repositories"][0]["repository_id"], "repo_public");

    // Alice (granted) sees it; admin/dashboard token/open mode sees everything.
    let (_, alice_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&alice.token)).await;
    assert_eq!(alice_repos["repositories"].as_array().unwrap().len(), 2);
    let (_, admin_state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    assert_eq!(admin_state["repositories"].as_array().unwrap().len(), 2);
    assert_eq!(admin_state["sessions"].as_array().unwrap().len(), 1);

    // Revoking Alice's access hides it again.
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/projects/repo_secret/access"))
        .bearer_auth(&s.admin_token)
        .json(&json!({"action": "revoke", "member": "alice"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, alice_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&alice.token)).await;
    assert_eq!(alice_repos["repositories"].as_array().unwrap().len(), 1);

    // Opening the project restores visibility for everyone.
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/projects/repo_secret/access"))
        .bearer_auth(&s.admin_token)
        .json(&json!({"action": "open"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, bob_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&bob.token)).await;
    assert_eq!(bob_repos["repositories"].as_array().unwrap().len(), 2);
}

// ---------------------------------------------------------------------------
// Potential overlap detection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn potential_overlap_detection_flags_real_signals_only() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-dev").await;
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let ad = alice.device_id;
    let bd = bob.device_id;

    let mut alice_events = vec![
        repo_discovered(ad, 1, at(1), "repo_shared", "lr_local", "shared"),
        worktree_discovered(ad, 2, at(2), "repo_shared", "ws_a", "feat/auth"),
        workspace_changed(
            ad,
            3,
            at(3),
            "repo_shared",
            "ws_a",
            2,
            &["src/auth/login.rs", "src/lib.rs"],
        ),
        session_started(
            ad,
            4,
            at(4),
            "repo_shared",
            "ws_a",
            "sess_a",
            Some("Implement login"),
        ),
    ];
    alice_events.push(make_event(
        ad,
        5,
        at(5),
        EventSource::SessionCli,
        ctx(Some("repo_shared"), Some("ws_a"), Some("sess_a")),
        EventBody::SessionUpdated(SessionPayload {
            source: EventSource::SessionCli,
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Active),
            latest_summary: None,
            blockers: None,
            related_issue: Some("#42".into()),
            related_pr: None,
            coding: None,
            updated_at: None,
            ended_at: None,
        }),
    ));
    let mut bob_events = vec![
        repo_discovered(bd, 1, at(1), "repo_shared", "lr_local", "shared"),
        worktree_discovered(bd, 2, at(2), "repo_shared", "ws_b", "feat/auth-v2"),
        workspace_changed(
            bd,
            3,
            at(3),
            "repo_shared",
            "ws_b",
            1,
            &["src/auth/login.rs", "src/other.rs"],
        ),
        session_started(
            bd,
            4,
            at(4),
            "repo_shared",
            "ws_b",
            "sess_b",
            Some("Refactor login"),
        ),
    ];
    bob_events.push(make_event(
        bd,
        5,
        at(5),
        EventSource::SessionCli,
        ctx(Some("repo_shared"), Some("ws_b"), Some("sess_b")),
        EventBody::SessionUpdated(SessionPayload {
            source: EventSource::SessionCli,
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Active),
            latest_summary: None,
            blockers: None,
            related_issue: Some("#042".into()),
            related_pr: None,
            coding: None,
            updated_at: None,
            ended_at: None,
        }),
    ));
    let (_, body) = post_batch(&s, &alice.token, &alice_events).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, body) = post_batch(&s, &bob.token, &bob_events).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    let (status, overlaps) = get_json(&s, "/api/v1/mypulse/overlaps", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = overlaps["overlaps"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{overlaps}");
    let o = &items[0];
    assert_eq!(o["classification"], "potential_overlap");
    assert_eq!(o["kind"], "cross_member");
    assert_eq!(o["repository_id"], "repo_shared");
    let reason_kinds: Vec<&str> = o["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    assert!(reason_kinds.contains(&"changed_files"));
    assert!(reason_kinds.contains(&"related_issue"));
    assert!(reason_kinds.contains(&"related_branch"));
    assert!(!reason_kinds.contains(&"same_branch"));
    let files_reason = o["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "changed_files")
        .unwrap();
    assert_eq!(files_reason["detail"], "src/auth/login.rs");

    // Identical work on the default branch is not flagged; same branch on
    // different worktrees is flagged as same_branch.
    let carol = new_member_device(&s, "Carol", "carol", None, "carol-dev").await;
    let dave = new_member_device(&s, "Dave", "dave", None, "dave-dev").await;
    let (_, body) = post_batch(
        &s,
        &carol.token,
        &[
            repo_discovered(carol.device_id, 1, at(10), "repo_two", "lr_local", "two"),
            worktree_discovered(carol.device_id, 2, at(11), "repo_two", "ws_c", "main"),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, body) = post_batch(
        &s,
        &dave.token,
        &[
            repo_discovered(dave.device_id, 1, at(10), "repo_two", "lr_local", "two"),
            worktree_discovered(dave.device_id, 2, at(11), "repo_two", "ws_d", "main"),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, overlaps2) = get_json(&s, "/api/v1/mypulse/overlaps", None).await;
    assert!(!overlaps2["overlaps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| o["repository_id"] == "repo_two"));

    let (_, body) = post_batch(
        &s,
        &dave.token,
        &[worktree_discovered(
            dave.device_id,
            3,
            at(12),
            "repo_two",
            "ws_d",
            "feat/same",
        )],
    )
    .await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let (_, body) = post_batch(
        &s,
        &carol.token,
        &[worktree_discovered(
            carol.device_id,
            3,
            at(13),
            "repo_two",
            "ws_c",
            "feat/same",
        )],
    )
    .await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let (_, overlaps3) = get_json(&s, "/api/v1/mypulse/overlaps", None).await;
    let same = overlaps3["overlaps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["repository_id"] == "repo_two")
        .expect("same branch overlap");
    assert!(same["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["kind"] == "same_branch"));
}

// ---------------------------------------------------------------------------
// GitHub webhooks
// ---------------------------------------------------------------------------

fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

async fn post_webhook(
    s: &TestServer,
    event: &str,
    delivery: &str,
    payload: &Value,
) -> (StatusCode, Value) {
    let body = serde_json::to_vec(payload).unwrap();
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/github/webhook"))
        .header("x-github-event", event)
        .header("x-github-delivery", delivery)
        .header("x-hub-signature-256", sign(&s.webhook_secret, &body))
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    (status, v)
}

#[tokio::test]
async fn github_webhook_verification_mapping_and_dedupe() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", Some("alice-gh"), "alice-dev").await;
    let _ = &alice;

    // Bad signature rejected.
    let payload = json!({"zen": "hello"});
    let body = serde_json::to_vec(&payload).unwrap();
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/github/webhook"))
        .header("x-github-event", "ping")
        .header("x-hub-signature-256", "sha256=deadbeef")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let repo = json!({"full_name": "Acme/Alpha", "name": "Alpha", "owner": {"login": "Acme"}});

    // push
    let (status, v) = post_webhook(
        &s,
        "push",
        "delivery-1",
        &json!({
            "ref": "refs/heads/feat/x",
            "before": "0000000000000000000000000000000000000000",
            "after": "1111111111111111111111111111111111111111",
            "commits": [{"id": "111", "timestamp": "2026-12-30T10:00:00Z"}],
            "repository": repo,
            "sender": {"login": "alice-gh"}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["handled"], true);
    assert_eq!(v["duplicate"], false);

    // Duplicate delivery id is ignored.
    let (status, v) = post_webhook(&s, "push", "delivery-1", &json!({"repository": repo})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["duplicate"], true);

    // pull_request opened then merged
    let pr_payload = |action: &str, merged: bool| {
        json!({
            "action": action,
            "number": 7,
            "pull_request": {
                "number": 7, "title": "Add auth", "state": if action == "closed" { "closed" } else { "open" },
                "merged": merged, "draft": false, "head": {"ref": "feat/x"}, "base": {"ref": "main"},
                "html_url": "https://github.com/acme/alpha/pull/7", "user": {"login": "alice-gh"},
                "updated_at": "2026-12-30T10:05:00Z"
            },
            "repository": repo,
            "sender": {"login": "alice-gh"}
        })
    };
    let (_, v) = post_webhook(
        &s,
        "pull_request",
        "delivery-2",
        &pr_payload("opened", false),
    )
    .await;
    assert_eq!(v["handled"], true);
    let (_, v) = post_webhook(
        &s,
        "pull_request",
        "delivery-3",
        &pr_payload("closed", true),
    )
    .await;
    assert_eq!(v["handled"], true);

    // issues opened
    let (_, v) = post_webhook(
        &s,
        "issues",
        "delivery-4",
        &json!({
            "action": "opened",
            "issue": {"number": 12, "title": "Login fails", "state": "open", "html_url": "https://github.com/acme/alpha/issues/12", "user": {"login": "alice-gh"}, "updated_at": "2026-12-30T10:06:00Z"},
            "repository": repo
        }),
    )
    .await;
    assert_eq!(v["handled"], true);

    // pull_request_review submitted
    let (_, v) = post_webhook(
        &s,
        "pull_request_review",
        "delivery-5",
        &json!({
            "action": "submitted",
            "review": {"state": "approved", "user": {"login": "alice-gh"}, "submitted_at": "2026-12-30T10:07:00Z", "html_url": "https://github.com/acme/alpha/pull/7#review"},
            "pull_request": {"number": 7, "title": "Add auth"},
            "repository": repo
        }),
    )
    .await;
    assert_eq!(v["handled"], true);

    // check_run failure then workflow_run success (newer wins)
    let (_, _) = post_webhook(
        &s,
        "check_run",
        "delivery-6",
        &json!({
            "action": "completed",
            "check_run": {"name": "unit-tests", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/acme/alpha/runs/1", "completed_at": "2026-12-30T10:08:00Z", "started_at": "2026-12-30T10:07:30Z"},
            "repository": repo
        }),
    )
    .await;
    let (_, _) = post_webhook(
        &s,
        "workflow_run",
        "delivery-7",
        &json!({
            "action": "completed",
            "workflow_run": {"name": "CI", "status": "completed", "conclusion": "success", "html_url": "https://github.com/acme/alpha/actions/runs/2", "updated_at": "2026-12-30T10:09:00Z", "run_started_at": "2026-12-30T10:08:30Z"},
            "repository": repo
        }),
    )
    .await;

    // Unknown delivery for a payload without repository is ignored.
    let (status, v) = post_webhook(&s, "ping", "delivery-8", &json!({"zen": "keep it"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["handled"], false);

    let (status, repos) = get_json(&s, "/api/v1/mypulse/repositories", None).await;
    assert_eq!(status, StatusCode::OK);
    let list = repos["repositories"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    let r = &list[0];
    assert_eq!(r["canonical_remote"], "github.com/acme/alpha");
    assert_eq!(r["name"], "alpha");
    assert_eq!(r["pull_requests"].as_array().unwrap().len(), 1);
    assert_eq!(r["pull_requests"][0]["merged"], true);
    assert_eq!(r["pull_requests"][0]["head_ref"], "feat/x");
    assert_eq!(r["issues"].as_array().unwrap().len(), 1);
    assert_eq!(r["issues"][0]["number"], 12);
    assert_eq!(r["ci_status"]["conclusion"], "success");
    assert_eq!(r["ci_status"]["name"], "CI");

    // Activity timeline contains GitHub-sourced entries attributed to the linked member.
    let (_, activity) = get_json(&s, "/api/v1/mypulse/activity", None).await;
    let items = activity["items"].as_array().unwrap();
    let summaries: Vec<&str> = items
        .iter()
        .map(|i| i["summary"].as_str().unwrap())
        .collect();
    assert!(summaries.iter().any(|s| s.contains("合并 PR #7")));
    assert!(summaries
        .iter()
        .any(|s| s.contains("向 feat/x 推送了 1 个提交")));
    assert!(summaries.iter().any(|s| s.contains("打开 Issue #12")));
    assert!(summaries.iter().any(|s| s.contains("评审 PR #7")));
    let pushed = items
        .iter()
        .find(|i| i["summary"].as_str().unwrap().contains("推送"))
        .unwrap();
    assert_eq!(pushed["source"], "github");
    assert_eq!(pushed["member_name"], "Alice");
    let merged = items
        .iter()
        .find(|i| i["summary"].as_str().unwrap().contains("合并 PR"))
        .unwrap();
    assert_eq!(merged["member_name"], "Alice");
}

// ---------------------------------------------------------------------------
// SSE stream
// ---------------------------------------------------------------------------

struct SseReader {
    resp: reqwest::Response,
    buffer: String,
}

impl SseReader {
    fn new(resp: reqwest::Response) -> SseReader {
        SseReader {
            resp,
            buffer: String::new(),
        }
    }

    async fn next_frame(&mut self, timeout: Duration) -> Option<(String, String)> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(idx) = self.buffer.find("\n\n") {
                let frame: String = self.buffer.drain(..idx + 2).collect();
                let mut event = String::new();
                let mut data = String::new();
                for line in frame.lines() {
                    if let Some(v) = line.strip_prefix("event:") {
                        event = v.trim().to_string();
                    } else if let Some(v) = line.strip_prefix("data:") {
                        data.push_str(v.trim());
                    }
                }
                if !event.is_empty() || !data.is_empty() {
                    return Some((event, data));
                }
                continue;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match tokio::time::timeout(remaining, self.resp.chunk()).await {
                Ok(Ok(Some(bytes))) => self.buffer.push_str(&String::from_utf8_lossy(&bytes)),
                _ => return None,
            }
        }
    }
}

#[tokio::test]
async fn sse_initial_state_incremental_and_resume() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;

    let resp = s
        .http
        .get(s.url("/api/v1/mypulse/stream"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ctype = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(ctype.starts_with("text/event-stream"), "{ctype}");
    let mut reader = SseReader::new(resp);

    // 1. Initial full state frame.
    let (event, data) = reader
        .next_frame(Duration::from_secs(5))
        .await
        .expect("initial state frame");
    assert_eq!(event, "state");
    let state: DashboardState = serde_json::from_str(&data).unwrap();
    let initial_cursor = state.cursor;

    // 2. Incremental update frame after an event batch.
    let (_, body) = post_batch(
        &s,
        &m.token,
        &[
            repo_discovered(dev, 1, at(1), "repo_a", "lr_local", "alpha"),
            session_started(dev, 2, at(2), "repo_a", "ws_1", "sess_1", Some("Live work")),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let mut saw_update = false;
    let mut last_cursor = initial_cursor;
    for _ in 0..4 {
        let Some((event, data)) = reader.next_frame(Duration::from_secs(5)).await else {
            break;
        };
        if event == "update" {
            let u: StreamUpdate = serde_json::from_str(&data).unwrap();
            assert!(u.cursor > last_cursor);
            last_cursor = u.cursor;
            if u.event_type == "session.started" {
                let activity = u
                    .activity
                    .expect("activity attached to timeline-worthy update");
                assert_eq!(activity.summary, "开始工作：Live work");
                saw_update = true;
                break;
            }
        }
    }
    assert!(saw_update, "expected incremental session.started update");
    drop(reader);

    // 3. An event that arrives while disconnected...
    let (_, _) = post_batch(
        &s,
        &m.token,
        &[workspace_changed(dev, 3, at(3), "repo_a", "ws_1", 4, &[])],
    )
    .await;

    // 4. ...is replayed when reconnecting with ?since=<last cursor>.
    let resp = s
        .http
        .get(s.url(&format!("/api/v1/mypulse/stream?since={last_cursor}")))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut reader = SseReader::new(resp);
    let (event, data) = reader
        .next_frame(Duration::from_secs(5))
        .await
        .expect("replayed frame");
    assert_eq!(
        event, "update",
        "since should replay missed updates without resending state"
    );
    let replayed: StreamUpdate = serde_json::from_str(&data).unwrap();
    assert_eq!(replayed.event_type, "git.workspace_changed");
    assert!(replayed.cursor > last_cursor);
    drop(reader);

    // 5. Reconnect with old cursor via Last-Event-ID header (EventSource behavior).
    let resp = s
        .http
        .get(s.url("/api/v1/mypulse/stream"))
        .header("last-event-id", initial_cursor.to_string())
        .send()
        .await
        .unwrap();
    let mut reader = SseReader::new(resp);
    let (event, _) = reader
        .next_frame(Duration::from_secs(5))
        .await
        .expect("replay via Last-Event-ID");
    assert_eq!(event, "update");
    drop(reader);

    // 6. since=0 behaves like a fresh connection (full state).
    let resp = s
        .http
        .get(s.url("/api/v1/mypulse/stream?since=0"))
        .send()
        .await
        .unwrap();
    let mut reader = SseReader::new(resp);
    let (event, data) = reader
        .next_frame(Duration::from_secs(5))
        .await
        .expect("state for since=0");
    assert_eq!(event, "state");
    let st: DashboardState = serde_json::from_str(&data).unwrap();
    assert_eq!(st.worktrees.len(), 1);
    drop(reader);

    // 7. Member with restricted project must not receive hidden updates on the stream.
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/projects/repo_a/access"))
        .bearer_auth(&s.admin_token)
        .json(&json!({"action": "restrict"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = s
        .http
        .get(s.url(&format!("/api/v1/mypulse/stream?token={}", bob.token)))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut reader = SseReader::new(resp);
    let (event, data) = reader.next_frame(Duration::from_secs(5)).await.unwrap();
    assert_eq!(event, "state");
    let bob_state: DashboardState = serde_json::from_str(&data).unwrap();
    assert!(
        bob_state.repositories.is_empty()
            && bob_state.worktrees.is_empty()
            && bob_state.activity.is_empty()
    );
    // An update for the hidden repo must not be delivered.
    let (_, _) = post_batch(
        &s,
        &m.token,
        &[workspace_changed(dev, 4, at(4), "repo_a", "ws_1", 5, &[])],
    )
    .await;
    let leaked = reader.next_frame(Duration::from_millis(600)).await;
    assert!(
        leaked.is_none() || !leaked.unwrap().1.contains("repo_a"),
        "hidden project update leaked to Bob"
    );
}

// ---------------------------------------------------------------------------
// Dashboard assets
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dashboard_assets_and_health() {
    let s = start_server().await;
    let resp = s.http.get(s.url("/dashboard")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let csp = resp
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("default-src 'none'"));
    assert!(csp.contains("script-src 'self'"));
    let html = resp.text().await.unwrap();
    assert!(html.contains("团队动态"));
    assert!(html.contains("/dashboard/app.js"));
    assert!(
        !html.contains("<script>"),
        "no inline scripts allowed by CSP"
    );

    let resp = s.http.get(s.url("/dashboard/app.js")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("javascript"));
    let js = resp.text().await.unwrap();
    assert!(js.contains("EventSource"));
    assert!(js.contains("/api/v1/mypulse/stream"));

    let resp = s
        .http
        .get(s.url("/dashboard/app.css"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/css"));
    let css = resp.text().await.unwrap();
    assert!(
        css.contains(".view[hidden]"),
        "switching tabs relies on .view[hidden] overriding .view display"
    );

    let resp = s
        .http
        .get(s.url("/api/v1/mypulse/nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(resp.json::<Value>().await.unwrap()["error"], "not_found");
}

// ---------------------------------------------------------------------------
// Multi-member projection sanity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_members_same_repo_aggregate_in_members_view() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-mbp").await;
    let alice2 = {
        let resp = s
            .http
            .post(s.url("/api/v1/mypulse/admin/members/alice/tokens"))
            .bearer_auth(&s.admin_token)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        let v: Value = resp.json().await.unwrap();
        register_device(&s, v["enrollment_token"].as_str().unwrap(), "alice-linux").await
    };
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-mbp").await;

    let (_, body) = post_batch(
        &s,
        &alice.token,
        &[
            repo_discovered(alice.device_id, 1, at(1), "repo_shared", "lr_a1", "shared"),
            worktree_discovered(
                alice.device_id,
                2,
                at(2),
                "repo_shared",
                "ws_a1",
                "feat/one",
            ),
            session_started(
                alice.device_id,
                3,
                at(3),
                "repo_shared",
                "ws_a1",
                "sess_a1",
                Some("Task A"),
            ),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, body) = post_batch(
        &s,
        &alice2.access_token,
        &[
            repo_discovered(alice2.device_id, 1, at(1), "repo_shared", "lr_a2", "shared"),
            worktree_discovered(
                alice2.device_id,
                2,
                at(2),
                "repo_shared",
                "ws_a2",
                "feat/two",
            ),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, body) = post_batch(
        &s,
        &bob.token,
        &[
            repo_discovered(bob.device_id, 1, at(1), "repo_shared", "lr_b", "shared"),
            worktree_discovered(bob.device_id, 2, at(2), "repo_shared", "ws_b", "feat/three"),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    let (_, state) = get_json(&s, "/api/v1/mypulse/state", None).await;
    // One logical repository, three worktrees (one member has two devices), two members.
    assert_eq!(state["repositories"].as_array().unwrap().len(), 1);
    let repo = &state["repositories"][0];
    assert_eq!(repo["active_workspaces"], 3);
    assert_eq!(repo["active_members"], json!(["Alice", "Bob"]));
    assert_eq!(repo["open_sessions"], 1);
    assert_eq!(state["worktrees"].as_array().unwrap().len(), 3);
    assert_eq!(state["members"].as_array().unwrap().len(), 2);
    let alice_summary = state["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["member"]["handle"] == "alice")
        .unwrap();
    assert_eq!(alice_summary["devices"].as_array().unwrap().len(), 2);
    assert_eq!(alice_summary["worktrees"].as_array().unwrap().len(), 2);
    assert_eq!(alice_summary["sessions"].as_array().unwrap().len(), 1);
    // Three distinct worktree branches => related_branch overlaps only (feat/*),
    // never merged into a single member's state.
    let bob_summary = state["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["member"]["handle"] == "bob")
        .unwrap();
    assert_eq!(bob_summary["worktrees"].as_array().unwrap().len(), 1);
    let offsets: Vec<i64> = state["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["last_sequence"].as_i64().unwrap())
        .collect();
    assert!(offsets.iter().all(|s| *s > 0));
}

// ---------------------------------------------------------------------------
// Repository visibility (migration v2)
// ---------------------------------------------------------------------------

async fn patch_visibility(
    s: &TestServer,
    token: &str,
    repo: &str,
    visibility: &str,
) -> (StatusCode, Value) {
    let resp = s
        .http
        .patch(s.url(&format!("/api/v1/mypulse/repositories/{repo}")))
        .bearer_auth(token)
        .json(&json!({ "visibility": visibility }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    (status, body)
}

#[tokio::test]
async fn repository_visibility_private_is_owner_only() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-dev").await;
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let bd = bob.device_id;
    let events = vec![
        repo_discovered(bd, 1, at(1), "repo_team", "lr_team", "team-repo"),
        worktree_discovered(bd, 2, at(2), "repo_team", "ws_team", "main"),
        session_started(
            bd,
            3,
            at(3),
            "repo_team",
            "ws_team",
            "sess_team",
            Some("Team objective"),
        ),
        repo_discovered(bd, 4, at(4), "repo_hidden", "lr_hidden", "hidden-repo"),
        worktree_discovered(bd, 5, at(5), "repo_hidden", "ws_hidden", "feat/secret"),
        session_started(
            bd,
            6,
            at(6),
            "repo_hidden",
            "ws_hidden",
            "sess_hidden",
            Some("Hidden objective"),
        ),
    ];
    let (_, body) = post_batch(&s, &bob.token, &events).await;
    assert!(
        body["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "accepted"),
        "{body}"
    );

    // New repositories are team-visible and owned by the first reporter.
    let (_, admin_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&s.admin_token)).await;
    let repos = admin_repos["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 2);
    for repo in repos {
        assert_eq!(repo["visibility"], "team");
        assert_eq!(repo["owner_member_id"], bob.member_id.as_str());
    }

    // Only the owner (Bob) may change visibility.
    let (status, _) = patch_visibility(&s, &alice.token, "repo_hidden", "private").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = patch_visibility(&s, &alice.token, "repo_team", "private").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = patch_visibility(&s, &bob.token, "repo_hidden", "private").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["visibility"], "private");
    assert_eq!(body["owner_member_id"], bob.member_id.as_str());

    // Bob still sees his private repository; Alice sees only the team one.
    let (_, bob_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&bob.token)).await;
    let bob_repos = bob_repos["repositories"].as_array().unwrap();
    assert_eq!(bob_repos.len(), 2);
    let hidden = bob_repos
        .iter()
        .find(|r| r["repository_id"] == "repo_hidden")
        .unwrap();
    assert_eq!(hidden["visibility"], "private");
    for path in [
        "/api/v1/mypulse/repositories",
        "/api/v1/mypulse/worktrees",
        "/api/v1/mypulse/sessions",
        "/api/v1/mypulse/activity",
        "/api/v1/mypulse/overlaps",
        "/api/v1/mypulse/state",
    ] {
        let (status, body) = get_json(&s, path, Some(&alice.token)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let text = body.to_string();
        assert!(
            !text.contains("hidden-repo")
                && !text.contains("repo_hidden")
                && !text.contains("Hidden objective"),
            "leak in {path}: {text}"
        );
    }
    let (_, alice_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&alice.token)).await;
    assert_eq!(alice_repos["repositories"].as_array().unwrap().len(), 1);

    // Alice can neither flip it back nor ingest events for it.
    let (status, _) = patch_visibility(&s, &alice.token, "repo_hidden", "team").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let ad = alice.device_id;
    let sneaky = vec![
        workspace_changed(ad, 1, at(7), "repo_hidden", "ws_sneak", 3, &["x.rs"]),
        session_started(
            ad,
            2,
            at(8),
            "repo_hidden",
            "ws_sneak",
            "sess_sneak",
            Some("Sneaky objective"),
        ),
    ];
    let (_, body) = post_batch(&s, &alice.token, &sneaky).await;
    let results = body["results"].as_array().unwrap();
    assert_eq!(results[0]["status"], "rejected");
    assert_eq!(results[0]["reason"], "repository_private");
    assert_eq!(results[1]["status"], "rejected");
    assert_eq!(results[1]["reason"], "repository_private");

    // Snapshots from another member cannot project into a private repository.
    let snapshot = DeviceStateSnapshotPayload {
        device: DeviceDescriptor {
            name: "alice-mbp".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            agent_version: "0.1.0".into(),
        },
        paused: false,
        repositories: vec![RepositoryDescriptor {
            local_repository_id: "lr_hidden".into(),
            repository_id: "repo_hidden".into(),
            name: "hidden-repo".into(),
            canonical_remote: Some("github.com/acme/hidden-repo".into()),
            host: Some("github.com".into()),
            owner: Some("acme".into()),
            has_remote: true,
            worktree_count: 1,
        }],
        workspaces: vec![WorktreeSnapshot {
            workspace_id: "ws_sneak_snap".into(),
            local_repository_id: "lr_hidden".into(),
            branch: Some("feat/sneak".into()),
            head_commit: None,
            detached: false,
            is_main: true,
            ahead: None,
            behind: None,
            modified_files: 1,
            staged_files: 0,
            untracked_files: 0,
            added_lines: 1,
            deleted_lines: 0,
            has_uncommitted_changes: true,
            changed_files: vec![],
            last_activity_at: Some(at(9)),
            outside_authorized_roots: false,
            active: true,
        }],
        sessions: vec![WorkSession {
            session_id: "sess_sneak_snap".into(),
            workspace_id: Some("ws_sneak_snap".into()),
            repository_id: Some("repo_hidden".into()),
            member_id: None,
            device_id: None,
            source: EventSource::SessionCli,
            objective: Some("Sneaky snapshot".into()),
            current_step: None,
            status: SessionStatus::Active,
            latest_summary: None,
            blockers: vec![],
            related_issue: None,
            related_pr: None,
            test_status: None,
            coding: None,
            started_at: at(9),
            updated_at: at(9),
            ended_at: None,
        }],
        generated_at: at(10),
        generation: None,
    };
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/snapshots"))
        .bearer_auth(&alice.token)
        .json(&SnapshotRequest {
            schema_version: SCHEMA_VERSION,
            snapshot,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    let state_text = state.to_string();
    assert!(
        !state_text.contains("ws_sneak_snap")
            && !state_text.contains("sess_sneak_snap")
            && !state_text.contains("Sneaky snapshot"),
        "private repo snapshot leaked: {state_text}"
    );
    assert_eq!(state["worktrees"].as_array().unwrap().len(), 2);
    assert_eq!(state["sessions"].as_array().unwrap().len(), 2);

    // Admin can share it back to the team; Alice sees it again.
    let (status, body) = patch_visibility(&s, &s.admin_token, "repo_hidden", "team").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["visibility"], "team");
    let (_, alice_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&alice.token)).await;
    assert_eq!(alice_repos["repositories"].as_array().unwrap().len(), 2);

    // Validation and missing repositories.
    let (status, _) = patch_visibility(&s, &bob.token, "repo_hidden", "public").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = patch_visibility(&s, &s.admin_token, "repo_missing", "private").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// GitHub OAuth sign-in, browser sessions and desktop login codes
// ---------------------------------------------------------------------------

async fn start_oauth_server(dashboard_token: Option<&str>, mock_base: &str) -> TestServer {
    let tmp = tempfile::tempdir().unwrap();
    let admin_token = "admin-secret-token".to_string();
    let config = ServerConfig {
        bind: "127.0.0.1:0".to_string(),
        db_path: tmp.path().join("server.db"),
        admin_token: Some(admin_token.clone()),
        dashboard_token: dashboard_token.map(String::from),
        github_webhook_secret: None,
        github_client_id: Some("cid".into()),
        github_client_secret: Some("csecret".into()),
        github_oauth_authorize_url: format!("{mock_base}/login/oauth/authorize"),
        github_oauth_token_url: format!("{mock_base}/login/oauth/access_token"),
        github_oauth_user_url: format!("{mock_base}/user"),
        ..ServerConfig::default()
    };
    let server = mypulse_server::start(config).await.unwrap();
    TestServer {
        _tmp: tmp,
        server,
        http: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        admin_token,
        webhook_secret: "webhook-secret".to_string(),
    }
}

fn cookie_from(resp: &reqwest::Response) -> String {
    resp.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("mypulse_session="))
        .expect("session cookie")
        .to_string()
}

#[tokio::test]
async fn github_oauth_login_session_and_desktop_exchange() {
    let mock_base = start_mock_github().await;
    let s = start_oauth_server(Some("dash-token"), &mock_base).await;

    // healthz advertises OAuth availability.
    let (_, health) = get_json(&s, "/healthz", None).await;
    assert_eq!(health["github_oauth_configured"], true);

    // --- Desktop flow: loopback redirect_uri -> one-time login code ---
    let loopback = "http://127.0.0.1:9123/callback";
    let start = s
        .http
        .get(s.url("/auth/github/start?redirect_uri=http%3A%2F%2F127.0.0.1%3A9123%2Fcallback"))
        .send()
        .await
        .unwrap();
    assert!(start.status().is_redirection(), "{}", start.status());
    let location = start.headers()["location"].to_str().unwrap().to_string();
    assert!(
        location.starts_with(&format!("{mock_base}/login/oauth/authorize?client_id=cid&")),
        "{location}"
    );
    assert!(
        location.contains("scope=read%3Auser%20user%3Aemail"),
        "{location}"
    );
    let state = query_value(&location, "state").expect("state");
    assert!(location.contains("redirect_uri="), "{location}");

    // GitHub redirects back to the server callback.
    let cb = s
        .http
        .get(s.url(&format!(
            "/auth/github/callback?code=good-code&state={state}"
        )))
        .send()
        .await
        .unwrap();
    assert!(cb.status().is_redirection(), "{}", cb.status());
    let cb_loc = cb.headers()["location"].to_str().unwrap().to_string();
    assert!(
        cb_loc.starts_with("http://127.0.0.1:9123/callback?code="),
        "{cb_loc}"
    );
    let login_code = query_value(&cb_loc, "code").expect("login code");
    let set_cookie = cookie_from(&cb);
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax"));

    // Replaying the same state is rejected.
    let replay = s
        .http
        .get(s.url(&format!(
            "/auth/github/callback?code=good-code&state={state}"
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    // Exchange the login code for an enrollment token (single use).
    let ex = s
        .http
        .post(s.url("/api/v1/mypulse/auth/exchange"))
        .json(&json!({"code": login_code}))
        .send()
        .await
        .unwrap();
    assert_eq!(ex.status(), StatusCode::OK);
    let ex_body: Value = ex.json().await.unwrap();
    let enrollment_token = ex_body["enrollment_token"]
        .as_str()
        .expect("enrollment token")
        .to_string();
    assert!(enrollment_token.starts_with("mpe_"));
    assert_eq!(ex_body["member"]["github_login"], "octocat");
    assert_eq!(ex_body["member"]["name"], "Octo Cat");
    let ex2 = s
        .http
        .post(s.url("/api/v1/mypulse/auth/exchange"))
        .json(&json!({"code": login_code}))
        .send()
        .await
        .unwrap();
    assert_eq!(ex2.status(), StatusCode::UNAUTHORIZED);

    // The enrollment token registers a device for the same member.
    let reg = register_device(&s, &enrollment_token, "octo-dev").await;
    assert_eq!(reg.member.id, ex_body["member"]["id"].as_str().unwrap());
    assert_eq!(reg.member.handle, "octocat");

    // --- Dashboard flow: no redirect_uri -> cookie session -> /dashboard ---
    let start2 = s
        .http
        .get(s.url("/auth/github/start"))
        .send()
        .await
        .unwrap();
    assert!(start2.status().is_redirection());
    let loc2 = start2.headers()["location"].to_str().unwrap().to_string();
    let state2 = query_value(&loc2, "state").expect("state2");
    let cb2 = s
        .http
        .get(s.url(&format!(
            "/auth/github/callback?code=good-code&state={state2}"
        )))
        .send()
        .await
        .unwrap();
    assert!(cb2.status().is_redirection());
    assert_eq!(cb2.headers()["location"], "/dashboard");
    let cookie2 = cookie_from(&cb2);
    let session_cookie = cookie2.split(';').next().unwrap().to_string();

    // Session cookie authenticates reads as that member (not admin).
    let me = s
        .http
        .get(s.url("/api/v1/mypulse/me"))
        .header("cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), StatusCode::OK);
    let me_body: Value = me.json().await.unwrap();
    assert_eq!(me_body["member"]["github_login"], "octocat");
    assert_eq!(me_body["is_admin"], false);
    assert_eq!(me_body["github_oauth_configured"], true);
    let state_resp = s
        .http
        .get(s.url("/api/v1/mypulse/state"))
        .header("cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(state_resp.status(), StatusCode::OK);
    // Without a cookie or token, the dashboard token is still required.
    let anon = s
        .http
        .get(s.url("/api/v1/mypulse/state"))
        .send()
        .await
        .unwrap();
    assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

    // Logging in again reuses the member (no duplicate account).
    let (_, members) = get_json(&s, "/api/v1/mypulse/members", Some(&s.admin_token)).await;
    assert_eq!(members["members"].as_array().unwrap().len(), 1);

    // Logout clears the session.
    let logout = s
        .http
        .post(s.url("/auth/logout"))
        .header("cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::OK);
    let cleared = cookie_from(&logout);
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    let me_after = s
        .http
        .get(s.url("/api/v1/mypulse/me"))
        .header("cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me_after.status(), StatusCode::UNAUTHORIZED);

    // Invalid inputs.
    let evil = s
        .http
        .get(s.url("/auth/github/start?redirect_uri=http%3A%2F%2Fevil.example%2Fcallback"))
        .send()
        .await
        .unwrap();
    assert_eq!(evil.status(), StatusCode::BAD_REQUEST);
    let bad_state = s
        .http
        .get(s.url("/auth/github/callback?code=good-code&state=nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_state.status(), StatusCode::BAD_REQUEST);
    // A state with a bad GitHub code fails without creating a session.
    let start3 = s
        .http
        .get(s.url("/auth/github/start"))
        .send()
        .await
        .unwrap();
    let state3 = query_value(start3.headers()["location"].to_str().unwrap(), "state").unwrap();
    let bad_code = s
        .http
        .get(s.url(&format!(
            "/auth/github/callback?code=bad-code&state={state3}"
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_code.status(), StatusCode::BAD_REQUEST);

    let _ = loopback;
}

#[tokio::test]
async fn github_oauth_disabled_when_not_configured() {
    let s = start_server().await;
    let (_, health) = get_json(&s, "/healthz", None).await;
    assert_eq!(health["github_oauth_configured"], false);
    let start = s
        .http
        .get(s.url("/auth/github/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::BAD_REQUEST);
    let ex = s
        .http
        .post(s.url("/api/v1/mypulse/auth/exchange"))
        .json(&json!({"code": "nope"}))
        .send()
        .await
        .unwrap();
    assert_eq!(ex.status(), StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------------------
// AI progress summaries (summary.generated)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn summary_generated(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    repo: &str,
    ws: &str,
    session: &str,
    text: &str,
) -> ActivityEvent {
    make_event(
        device,
        seq,
        occurred,
        EventSource::AiSummary,
        ctx(Some(repo), Some(ws), Some(session)),
        EventBody::SummaryGenerated(SummaryGeneratedPayload {
            summary_id: Uuid::now_v7(),
            scope: SummaryScope::Session,
            provider: "anthropic".into(),
            model: "claude-opus-5-6".into(),
            text: text.into(),
            period_start: at(0),
            period_end: at(10),
            source_event_ids: vec![],
        }),
    )
}

#[tokio::test]
async fn summaries_ingest_read_filter_and_visibility() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-dev").await;
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let bd = bob.device_id;
    let events = vec![
        repo_discovered(bd, 1, at(1), "repo_team", "lr_team", "team-repo"),
        worktree_discovered(bd, 2, at(2), "repo_team", "ws_team", "main"),
        session_started(
            bd,
            3,
            at(3),
            "repo_team",
            "ws_team",
            "sess_team",
            Some("Team objective"),
        ),
        summary_generated(
            bd,
            4,
            at(4),
            "repo_team",
            "ws_team",
            "sess_team",
            "Finished the team API and added tests.",
        ),
        repo_discovered(bd, 5, at(5), "repo_hidden", "lr_hidden", "hidden-repo"),
        worktree_discovered(bd, 6, at(6), "repo_hidden", "ws_hidden", "feat/secret"),
        session_started(
            bd,
            7,
            at(7),
            "repo_hidden",
            "ws_hidden",
            "sess_hidden",
            Some("Hidden objective"),
        ),
        summary_generated(
            bd,
            8,
            at(8),
            "repo_hidden",
            "ws_hidden",
            "sess_hidden",
            "Secret roadmap progress.",
        ),
    ];
    let (_, body) = post_batch(&s, &bob.token, &events).await;
    assert!(
        body["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "accepted"),
        "{body}"
    );

    // Read endpoint: newest first, with member/repository names.
    let (status, list) = get_json(&s, "/api/v1/mypulse/summaries", Some(&s.admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    let items = list["summaries"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["text"], "Secret roadmap progress.");
    assert_eq!(items[0]["member_name"], "Bob");
    assert_eq!(items[0]["repository_name"], "hidden-repo");
    assert_eq!(items[0]["scope"], "session");
    assert_eq!(items[0]["provider"], "anthropic");
    assert_eq!(items[0]["model"], "claude-opus-5-6");
    assert_eq!(items[1]["repository_name"], "team-repo");
    assert_eq!(items[1]["session_id"], "sess_team");

    // Filters and validation.
    let (_, filtered) = get_json(
        &s,
        "/api/v1/mypulse/summaries?repository_id=repo_team",
        Some(&s.admin_token),
    )
    .await;
    assert_eq!(filtered["summaries"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["summaries"][0]["repository_id"], "repo_team");
    let (_, limited) = get_json(
        &s,
        "/api/v1/mypulse/summaries?limit=1",
        Some(&s.admin_token),
    )
    .await;
    assert_eq!(limited["summaries"].as_array().unwrap().len(), 1);
    let (_, by_member) = get_json(
        &s,
        &format!("/api/v1/mypulse/summaries?member_id={}", bob.member_id),
        Some(&s.admin_token),
    )
    .await;
    assert_eq!(by_member["summaries"].as_array().unwrap().len(), 2);
    let (status, _) = get_json(
        &s,
        "/api/v1/mypulse/summaries?scope=monthly",
        Some(&s.admin_token),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = get_json(
        &s,
        "/api/v1/mypulse/summaries?before=yesterday",
        Some(&s.admin_token),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Dashboard state includes summaries for admins.
    let (_, admin_state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    assert_eq!(admin_state["summaries"].as_array().unwrap().len(), 2);

    // Timeline activity carries a summary entry.
    let (_, activity) = get_json(&s, "/api/v1/mypulse/activity", Some(&s.admin_token)).await;
    assert!(activity["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["kind"] == "summary" && a["source"] == "ai-summary"));

    // Switching the repository to private hides its summary from other members.
    let (status, _) = patch_visibility(&s, &bob.token, "repo_hidden", "private").await;
    assert_eq!(status, StatusCode::OK);
    let (_, alice_list) = get_json(&s, "/api/v1/mypulse/summaries", Some(&alice.token)).await;
    let alice_items = alice_list["summaries"].as_array().unwrap();
    assert_eq!(alice_items.len(), 1);
    assert_eq!(alice_items[0]["repository_id"], "repo_team");
    let (_, alice_state) = get_json(&s, "/api/v1/mypulse/state", Some(&alice.token)).await;
    assert_eq!(alice_state["summaries"].as_array().unwrap().len(), 1);
    let (_, bob_list) = get_json(&s, "/api/v1/mypulse/summaries", Some(&bob.token)).await;
    assert_eq!(bob_list["summaries"].as_array().unwrap().len(), 2);

    // Another member cannot inject a summary into the private repository.
    let sneaky = summary_generated(
        alice.device_id,
        1,
        at(9),
        "repo_hidden",
        "ws_hidden",
        "sess_hidden",
        "Sneaky summary",
    );
    let (_, body) = post_batch(&s, &alice.token, &[sneaky]).await;
    assert_eq!(body["results"][0]["status"], "rejected");
    assert_eq!(body["results"][0]["reason"], "repository_private");

    // Invalid payloads are rejected per item.
    let mut empty = summary_generated(
        bd,
        9,
        at(10),
        "repo_team",
        "ws_team",
        "sess_team",
        "placeholder",
    );
    if let EventBody::SummaryGenerated(p) = &mut empty.body {
        p.text = "   ".into();
    }
    let (_, body) = post_batch(&s, &bob.token, &[empty]).await;
    assert_eq!(body["results"][0]["status"], "rejected");
}

#[tokio::test]
async fn coding_activity_metadata_is_projected_and_timeline_explains_state() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let repo_ev = repo_discovered(dev, 1, at(10), "repo_code", "lr_local", "mypulse");
    let wt_ev = worktree_discovered(dev, 2, at(11), "repo_code", "ws_1", "feat/auth");
    let meta_active = CodingSessionMeta {
        tool: CodingTool::ClaudeCode,
        native_session_id: Some("cc-native-1".into()),
        activity_state: Some(CodingActivityState::Active),
        state_evidence: Some(StateEvidence::Observed),
        state_reason: Some("hook_prompt_submitted".into()),
        confidence: Some(Confidence::High),
        activity_source: Some("claude-code.hooks".into()),
        tool_version: Some("2.1.358".into()),
        is_worktree: Some(true),
        recent_files_changed: Some(3),
        activity_summary: Some(
            "正在项目 mypulse 的 feat/auth 分支使用 Claude Code 开发（独立 worktree） · 最近修改了 3 个文件"
                .into(),
        ),
        last_activity_at: Some(at(100)),
    };
    let mut payload = session_payload(
        Some("Implement coding activity"),
        None,
        Some(SessionStatus::Active),
    );
    payload.source = EventSource::ClaudeCode;
    payload.coding = Some(meta_active.clone());
    payload.updated_at = Some(at(100));
    let started = make_event(
        dev,
        3,
        at(100),
        EventSource::ClaudeCode,
        ctx(Some("repo_code"), Some("ws_1"), Some("sess_code_1")),
        EventBody::SessionStarted(payload),
    );
    let (status, body) = post_batch(&s, &m.token, &[repo_ev, wt_ev, started]).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, state) = get_json(&s, "/api/v1/mypulse/state", None).await;
    assert_eq!(status, StatusCode::OK);
    let session = state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["session_id"] == "sess_code_1")
        .expect("coding session in dashboard state");
    assert_eq!(session["coding"]["tool"], "claude-code");
    assert_eq!(session["coding"]["native_session_id"], "cc-native-1");
    assert_eq!(session["coding"]["activity_state"], "active");
    assert_eq!(session["coding"]["state_evidence"], "observed");
    assert_eq!(session["coding"]["state_reason"], "hook_prompt_submitted");
    assert_eq!(session["coding"]["confidence"], "high");
    assert_eq!(session["coding"]["is_worktree"], true);
    assert_eq!(session["coding"]["recent_files_changed"], 3);
    assert_eq!(session["workspace_id"], "ws_1");

    // Transition to inferred idle (e.g. local metadata observer) — the
    // timeline explains the state and preserves observed/inferred distinction.
    let meta_idle = CodingSessionMeta {
        activity_state: Some(CodingActivityState::Idle),
        state_evidence: Some(StateEvidence::Inferred),
        state_reason: Some("registry_status_idle".into()),
        confidence: Some(Confidence::Medium),
        activity_source: Some("claude-code.session-registry".into()),
        activity_summary: Some(
            "Claude Code 会话空闲 · 项目 mypulse 的 feat/auth 分支（独立 worktree）".into(),
        ),
        last_activity_at: Some(at(120)),
        ..meta_active.clone()
    };
    let mut update_payload = session_payload(None, None, Some(SessionStatus::Active));
    update_payload.source = EventSource::ClaudeCode;
    update_payload.coding = Some(meta_idle.clone());
    update_payload.updated_at = Some(at(120));
    let idle = make_event(
        dev,
        4,
        at(120),
        EventSource::ClaudeCode,
        ctx(Some("repo_code"), Some("ws_1"), Some("sess_code_1")),
        EventBody::SessionUpdated(update_payload),
    );
    let (_, body) = post_batch(&s, &m.token, &[idle]).await;
    assert_eq!(body["results"][0]["status"], "accepted");

    // A coding-only update with the same state (file-count refresh) must not
    // add timeline noise.
    let mut refresh_payload = session_payload(None, None, Some(SessionStatus::Active));
    refresh_payload.source = EventSource::ClaudeCode;
    refresh_payload.coding = Some(CodingSessionMeta {
        recent_files_changed: Some(4),
        activity_summary: Some(
            "Claude Code 会话空闲 · 项目 mypulse 的 feat/auth 分支（独立 worktree） · 最近修改了 4 个文件".into(),
        ),
        ..meta_idle.clone()
    });
    refresh_payload.updated_at = Some(at(130));
    let refresh = make_event(
        dev,
        5,
        at(130),
        EventSource::ClaudeCode,
        ctx(Some("repo_code"), Some("ws_1"), Some("sess_code_1")),
        EventBody::SessionUpdated(refresh_payload),
    );
    let (_, body) = post_batch(&s, &m.token, &[refresh]).await;
    assert_eq!(body["results"][0]["status"], "accepted");

    let (status, state) = get_json(&s, "/api/v1/mypulse/state", None).await;
    assert_eq!(status, StatusCode::OK);
    let session = state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["session_id"] == "sess_code_1")
        .unwrap();
    assert_eq!(session["coding"]["activity_state"], "idle");
    assert_eq!(session["coding"]["state_evidence"], "inferred");
    assert_eq!(session["coding"]["recent_files_changed"], 4);

    let (_, activity) = get_json(&s, "/api/v1/mypulse/activity", None).await;
    let items = activity["items"].as_array().unwrap();
    let start_item = items
        .iter()
        .find(|a| a["event_type"] == "session.started" && a["session_id"] == "sess_code_1")
        .expect("coding session started item");
    assert!(start_item["summary"]
        .as_str()
        .unwrap()
        .starts_with("开始 AI 编码："));
    assert_eq!(start_item["detail"]["coding"]["tool"], "claude-code");
    let idle_items: Vec<_> = items
        .iter()
        .filter(|a| a["event_type"] == "session.updated" && a["session_id"] == "sess_code_1")
        .collect();
    assert_eq!(
        idle_items.len(),
        1,
        "state transition yields one timeline entry"
    );
    assert!(idle_items[0]["summary"]
        .as_str()
        .unwrap()
        .contains("会话空闲"));
    assert_eq!(
        idle_items[0]["detail"]["coding"]["state_evidence"],
        "inferred"
    );
}

// ---------------------------------------------------------------------------
// Device presence × AI coding session state
// ---------------------------------------------------------------------------

fn coding_meta(
    state: CodingActivityState,
    evidence: StateEvidence,
    reason: &str,
    last_activity: DateTime<Utc>,
) -> CodingSessionMeta {
    CodingSessionMeta {
        tool: CodingTool::ClaudeCode,
        native_session_id: None,
        activity_state: Some(state),
        state_evidence: Some(evidence),
        state_reason: Some(reason.into()),
        confidence: Some(Confidence::High),
        activity_source: Some("claude-code.hooks".into()),
        tool_version: None,
        is_worktree: None,
        recent_files_changed: None,
        activity_summary: None,
        last_activity_at: Some(last_activity),
    }
}

#[allow(clippy::too_many_arguments)]
fn coding_session_event(
    dev: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    session_id: &str,
    body_kind: &str,
    state: CodingActivityState,
    evidence: StateEvidence,
    reason: &str,
) -> ActivityEvent {
    let mut payload = session_payload(None, None, Some(SessionStatus::Active));
    payload.source = EventSource::ClaudeCode;
    payload.coding = Some(coding_meta(state, evidence, reason, occurred));
    payload.updated_at = Some(occurred);
    let body = if body_kind == "started" {
        EventBody::SessionStarted(payload)
    } else {
        EventBody::SessionUpdated(payload)
    };
    make_event(
        dev,
        seq,
        occurred,
        EventSource::ClaudeCode,
        ctx(Some("repo_p"), Some("ws_p"), Some(session_id)),
        body,
    )
}

async fn presence_of(s: &TestServer, token: &str, dev: Uuid) -> String {
    let d = device_by_id(s, token, dev).await;
    d["presence"].as_str().unwrap_or("?").to_string()
}

#[tokio::test]
async fn device_presence_distinguishes_ai_coding_states_from_user_work() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;

    // Device online via daemon heartbeat; no work yet.
    let hb = heartbeat_event(dev, 1, at(10), 1, 30);
    let (_, body) = post_batch(&s, &m.token, &[hb]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    assert_eq!(presence_of(&s, &m.token, dev).await, "idle");

    // 1. Only an active AI session -> working.
    let active = coding_session_event(
        dev,
        2,
        at(20),
        "sess_ai_1",
        "started",
        CodingActivityState::Active,
        StateEvidence::Observed,
        "hook_prompt_submitted",
    );
    let (_, body) = post_batch(&s, &m.token, &[active]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "working");

    // 2. Only an idle AI session -> idle (AI idle does NOT mean the user works).
    let idle = coding_session_event(
        dev,
        3,
        at(30),
        "sess_ai_1",
        "updated",
        CodingActivityState::Idle,
        StateEvidence::Inferred,
        "registry_status_idle",
    );
    let (_, body) = post_batch(&s, &m.token, &[idle]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "idle");

    // 3. AI idle but the user is working (plain, non-coding session) -> working.
    let user_work = session_started(
        dev,
        4,
        at(40),
        "repo_p",
        "ws_p",
        "sess_user",
        Some("manual fixes"),
    );
    let (_, body) = post_batch(&s, &m.token, &[user_work]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "working");
    // ... and back to idle once the user's session completes.
    let mut done = session_payload(None, None, Some(SessionStatus::Completed));
    done.source = EventSource::ClaudeCode;
    done.updated_at = Some(at(45));
    done.ended_at = Some(at(45));
    let user_done = make_event(
        dev,
        5,
        at(45),
        EventSource::ClaudeCode,
        ctx(Some("repo_p"), Some("ws_p"), Some("sess_user")),
        EventBody::SessionCompleted(done),
    );
    let (_, body) = post_batch(&s, &m.token, &[user_done]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "idle");

    // 4. Multiple AI sessions: at least one active -> working.
    let second_active = coding_session_event(
        dev,
        6,
        at(50),
        "sess_ai_2",
        "started",
        CodingActivityState::Active,
        StateEvidence::Observed,
        "hook_prompt_submitted",
    );
    let (_, body) = post_batch(&s, &m.token, &[second_active]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "working");
    // Both sessions idle again -> idle.
    let second_idle = coding_session_event(
        dev,
        7,
        at(55),
        "sess_ai_2",
        "updated",
        CodingActivityState::Idle,
        StateEvidence::Observed,
        "hook_turn_stopped",
    );
    let (_, body) = post_batch(&s, &m.token, &[second_idle]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "idle");

    // 5. All AI sessions completed, no other work -> idle. Completed is only
    //    produced from explicit end evidence (hook_session_end).
    let completed = coding_session_event(
        dev,
        8,
        at(60),
        "sess_ai_2",
        "updated",
        CodingActivityState::Completed,
        StateEvidence::Observed,
        "hook_session_end",
    );
    let (_, body) = post_batch(&s, &m.token, &[completed]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "idle");

    // 6. stopped / offline devices are never overridden by session activity.
    let bye = offline_event(dev, 9, at(70), 1);
    let (_, body) = post_batch(&s, &m.token, &[bye]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "stopped");
    // Even a fresh active AI session must not resurrect a stopped device.
    let after_stop = coding_session_event(
        dev,
        10,
        at(80),
        "sess_ai_3",
        "started",
        CodingActivityState::Active,
        StateEvidence::Observed,
        "hook_prompt_submitted",
    );
    let (_, body) = post_batch(&s, &m.token, &[after_stop]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");
    assert_eq!(presence_of(&s, &m.token, dev).await, "stopped");
}

// ---------------------------------------------------------------------------
// Repository identity migration & lifecycle
// ---------------------------------------------------------------------------

fn repo_migrated(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    new_repo: &str,
    old_repo: &str,
    name: &str,
) -> ActivityEvent {
    make_event(
        device,
        seq,
        occurred,
        EventSource::RepositoryDiscovery,
        EventContext {
            repository_id: Some(new_repo.into()),
            local_repository_id: Some("lr_local".into()),
            workspace_id: None,
            session_id: None,
        },
        EventBody::RepositoryMigrated(RepositoryMigratedPayload {
            local_repository_id: "lr_local".into(),
            previous_repository_id: old_repo.into(),
            name: name.into(),
            canonical_remote: Some(format!("github.com/acme/{name}")),
            host: Some("github.com".into()),
            owner: Some("acme".into()),
            has_remote: true,
            worktree_count: 1,
        }),
    )
}

#[tokio::test]
async fn repository_migration_repoints_workspaces_and_keeps_history() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let old_events = vec![
        repo_discovered(dev, 1, at(1), "repo_old", "lr_local", "old-name"),
        worktree_discovered(dev, 2, at(2), "repo_old", "ws_1", "main"),
        workspace_changed(dev, 3, at(3), "repo_old", "ws_1", 2, &["src/a.rs"]),
        session_started(
            dev,
            4,
            at(4),
            "repo_old",
            "ws_1",
            "sess_1",
            Some("Historical objective"),
        ),
    ];
    let (_, body) = post_batch(&s, &m.token, &old_events).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    let migration = repo_migrated(dev, 5, at(5), "repo_new", "repo_old", "new-name");
    let wt_new = worktree_discovered(dev, 6, at(6), "repo_new", "ws_1", "main");
    let (_, body) = post_batch(&s, &m.token, &[migration.clone(), wt_new]).await;
    assert!(
        body["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "accepted"),
        "{body}"
    );

    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    let repos = state["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 1, "only the new project is current: {repos:?}");
    assert_eq!(repos[0]["repository_id"], "repo_new");
    assert_eq!(repos[0]["name"], "new-name");
    assert_eq!(repos[0]["canonical_remote"], "github.com/acme/new-name");
    assert_eq!(state["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(state["worktrees"][0]["workspace_id"], "ws_1");
    assert_eq!(state["worktrees"][0]["repository_id"], "repo_new");
    assert_eq!(state["sessions"][0]["repository_id"], "repo_new");

    // Historical activity is retained and still resolves the original repo.
    let act = state["activity"].as_array().unwrap();
    let old_session = act
        .iter()
        .find(|a| a["summary"].as_str() == Some("开始工作：Historical objective"))
        .expect("historical session activity retained");
    assert_eq!(old_session["repository_id"], "repo_old");
    assert_eq!(old_session["repository_name"], "old-name");

    // Old repository row is retained as historical (not deleted), new is active.
    {
        let conn = s.server.state.db.lock();
        let old: (String, Option<String>) = conn
            .query_row(
                "SELECT lifecycle, merged_into FROM repositories WHERE repository_id='repo_old'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            old,
            ("historical".to_string(), Some("repo_new".to_string()))
        );
        let new_lifecycle: String = conn
            .query_row(
                "SELECT lifecycle FROM repositories WHERE repository_id='repo_new'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(new_lifecycle, "active");
        let event_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(event_count, 6);
    }

    // Duplicate migration is idempotent.
    let (_, body) = post_batch(&s, &m.token, std::slice::from_ref(&migration)).await;
    assert_eq!(body["results"][0]["status"], "duplicate");
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    assert_eq!(state["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(state["worktrees"][0]["repository_id"], "repo_new");

    // Delayed old-identity events (older ordering) stay on the mapped new
    // identity and must not resurrect the old project.
    let delayed_change = workspace_changed(dev, 10, at(7), "repo_old", "ws_1", 5, &["src/late.rs"]);
    let mut delayed_discovered =
        repo_discovered(dev, 11, at(1), "repo_old", "lr_local", "old-name");
    delayed_discovered.event_id = Uuid::now_v7();
    let (_, body) = post_batch(&s, &m.token, &[delayed_discovered, delayed_change]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    assert_eq!(state["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(state["repositories"][0]["repository_id"], "repo_new");
    assert_eq!(state["worktrees"][0]["repository_id"], "repo_new");
    assert_eq!(state["worktrees"][0]["modified_files"], 5);
}

#[tokio::test]
async fn migration_copies_private_visibility_and_owner() {
    let s = start_server().await;
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-dev").await;
    let bd = bob.device_id;
    let events = vec![
        repo_discovered(bd, 1, at(1), "repo_old", "lr_local", "old-name"),
        worktree_discovered(bd, 2, at(2), "repo_old", "ws_1", "main"),
    ];
    let (_, body) = post_batch(&s, &bob.token, &events).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (status, body) = patch_visibility(&s, &bob.token, "repo_old", "private").await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let migration = repo_migrated(bd, 3, at(3), "repo_new", "repo_old", "new-name");
    let wt = worktree_discovered(bd, 4, at(4), "repo_new", "ws_1", "main");
    let (_, body) = post_batch(&s, &bob.token, &[migration, wt]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, admin_repos) = get_json(&s, "/api/v1/mypulse/repositories", Some(&s.admin_token)).await;
    let repos = admin_repos["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0]["repository_id"], "repo_new");
    assert_eq!(repos[0]["visibility"], "private");
    assert_eq!(repos[0]["owner_member_id"], bob.member_id.as_str());

    // Another member cannot see the migrated private project in any view.
    let (_, alice_state) = get_json(&s, "/api/v1/mypulse/state", Some(&alice.token)).await;
    let text = alice_state.to_string();
    assert!(!text.contains("repo_new") && !text.contains("new-name"));
}

#[tokio::test]
async fn placeholder_repository_is_hidden_until_metadata_arrives() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let wt = worktree_discovered(dev, 1, at(1), "repo_placeholder", "ws_p", "main");
    let (_, body) = post_batch(&s, &m.token, &[wt]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    assert!(
        state["repositories"].as_array().unwrap().is_empty(),
        "metadata-less placeholder must not appear as a current project"
    );
    assert_eq!(state["worktrees"].as_array().unwrap().len(), 1);

    let discovered = make_event(
        dev,
        2,
        at(2),
        EventSource::RepositoryDiscovery,
        EventContext {
            repository_id: Some("repo_placeholder".into()),
            local_repository_id: Some("lr_local".into()),
            workspace_id: None,
            session_id: None,
        },
        EventBody::RepositoryDiscovered(RepositoryDiscoveredPayload {
            local_repository_id: "lr_local".into(),
            name: "real-name".into(),
            canonical_remote: Some("github.com/acme/real-name".into()),
            host: Some("github.com".into()),
            owner: Some("acme".into()),
            has_remote: true,
            worktree_count: 1,
        }),
    );
    let (_, body) = post_batch(&s, &m.token, &[discovered]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    assert_eq!(state["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(state["repositories"][0]["name"], "real-name");
}

#[tokio::test]
async fn removed_repository_is_hidden_but_history_remains_resolvable() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let events = vec![
        repo_discovered(dev, 1, at(1), "repo_gone", "lr_local", "gone-repo"),
        worktree_discovered(dev, 2, at(2), "repo_gone", "ws_1", "main"),
        session_started(
            dev,
            3,
            at(3),
            "repo_gone",
            "ws_1",
            "sess_1",
            Some("Before removal"),
        ),
    ];
    let (_, body) = post_batch(&s, &m.token, &events).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let removed = make_event(
        dev,
        4,
        at(4),
        EventSource::RepositoryDiscovery,
        EventContext {
            repository_id: Some("repo_gone".into()),
            local_repository_id: Some("lr_local".into()),
            workspace_id: None,
            session_id: None,
        },
        EventBody::RepositoryRemoved(RepositoryRemovedPayload {
            local_repository_id: "lr_local".into(),
            reason: RemovalReason::Deleted,
        }),
    );
    let (_, body) = post_batch(&s, &m.token, &[removed]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    assert!(state["repositories"].as_array().unwrap().is_empty());
    assert!(state["worktrees"].as_array().unwrap().is_empty());
    let item = state["activity"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["summary"].as_str() == Some("开始工作：Before removal"))
        .expect("historical activity still present");
    assert_eq!(item["repository_name"], "gone-repo");
    let conn = s.server.state.db.lock();
    let (lifecycle, count): (String, i64) = conn
        .query_row(
            "SELECT lifecycle, (SELECT COUNT(*) FROM repositories WHERE repository_id='repo_gone')
             FROM repositories WHERE repository_id='repo_gone'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(lifecycle, "historical");
    assert_eq!(count, 1);
}

// ---------------------------------------------------------------------------
// Device presence (graceful offline, generations, unknown/offline)
// ---------------------------------------------------------------------------

fn heartbeat_event(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    generation: u64,
    interval: u64,
) -> ActivityEvent {
    make_event(
        device,
        seq,
        occurred,
        EventSource::Daemon,
        EventContext::default(),
        EventBody::DeviceHeartbeat(DeviceHeartbeatPayload {
            agent_version: "0.1.0".into(),
            paused: false,
            pending_events: 0,
            online_since: occurred,
            generation: Some(generation),
            heartbeat_interval_seconds: Some(interval),
        }),
    )
}

fn offline_event(
    device: Uuid,
    seq: u64,
    occurred: DateTime<Utc>,
    generation: u64,
) -> ActivityEvent {
    make_event(
        device,
        seq,
        occurred,
        EventSource::Daemon,
        EventContext::default(),
        EventBody::DeviceOffline(DeviceOfflinePayload {
            generation,
            pending_events: Some(0),
        }),
    )
}

async fn device_by_id(s: &TestServer, token: &str, device_id: Uuid) -> Value {
    let (_, body) = get_json(s, "/api/v1/mypulse/devices", Some(token)).await;
    body["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device_id"] == device_id.to_string())
        .cloned()
        .expect("device present")
}

#[tokio::test]
async fn device_presence_states_and_generation_ordering() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-mbp").await;
    let dev = alice.device_id;

    // Never seen -> offline.
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "offline");
    assert_eq!(d["online"], false);

    // Heartbeat -> online idle; open session -> working; completed -> idle.
    let hb1 = heartbeat_event(dev, 1, at(1), 1, 2);
    let (_, body) = post_batch(&s, &alice.token, &[hb1]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "idle");
    assert_eq!(d["online"], true);
    let start = session_started(
        dev,
        2,
        at(2),
        "repo_a",
        "ws_1",
        "sess_1",
        Some("Active work"),
    );
    let (_, body) = post_batch(&s, &alice.token, &[start]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "working");
    assert_eq!(d["online"], true);
    let completed = make_event(
        dev,
        3,
        at(3),
        EventSource::SessionCli,
        ctx(Some("repo_a"), Some("ws_1"), Some("sess_1")),
        EventBody::SessionCompleted(SessionPayload {
            source: EventSource::SessionCli,
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Completed),
            latest_summary: Some("done".into()),
            blockers: None,
            related_issue: None,
            related_pr: None,
            coding: None,
            updated_at: None,
            ended_at: Some(at(3)),
        }),
    );
    let (_, body) = post_batch(&s, &alice.token, &[completed]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "idle");
    assert_eq!(d["online"], true);

    // Graceful offline notification immediately marks the device stopped.
    let off1 = offline_event(dev, 4, at(4), 1);
    let (_, body) = post_batch(&s, &alice.token, &[off1]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "stopped");
    assert_eq!(d["online"], false);
    let (_, members) = get_json(&s, "/api/v1/mypulse/members", Some(&alice.token)).await;
    assert_eq!(members["members"][0]["online"], false);

    // Quick restart (new generation) wins; a delayed old offline event with a
    // later timestamp must NOT override the new connection.
    let hb2 = heartbeat_event(dev, 5, at(5), 2, 2);
    let (_, body) = post_batch(&s, &alice.token, &[hb2]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "idle");
    assert_eq!(d["online"], true);
    let delayed_off = offline_event(dev, 6, at(100), 1);
    let delayed_hb = heartbeat_event(dev, 7, at(101), 1, 2);
    let (_, body) = post_batch(&s, &alice.token, &[delayed_off, delayed_hb]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(
        d["presence"], "idle",
        "stale generation must not stop new run"
    );
    assert_eq!(d["online"], true);

    // Same generation: an older heartbeat arriving after offline is ignored.
    let off2 = offline_event(dev, 8, at(50), 2);
    let older_hb2 = heartbeat_event(dev, 9, at(40), 2, 2);
    let (_, body) = post_batch(&s, &alice.token, &[off2, older_hb2]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "stopped");
    assert_eq!(d["online"], false);

    // A second device of the same member stays independent; stopping device 1
    // does not mark the member offline while device 2 is online.
    let token_resp = s
        .http
        .post(s.url("/api/v1/mypulse/admin/members/alice/tokens"))
        .bearer_auth(&s.admin_token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    let token_body: Value = token_resp.json().await.unwrap();
    let alice2 = register_device(
        &s,
        token_body["enrollment_token"].as_str().unwrap(),
        "alice-linux",
    )
    .await;
    let hb_other = heartbeat_event(alice2.device_id, 1, at(60), 1, 2);
    let (_, body) = post_batch(&s, &alice2.access_token, &[hb_other]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    let d1 = device_by_id(&s, &alice.token, dev).await;
    let d2 = device_by_id(&s, &alice.token, alice2.device_id).await;
    assert_eq!(d1["presence"], "stopped");
    assert_eq!(d2["presence"], "idle");
    assert_eq!(d2["online"], true);
    let (_, members) = get_json(&s, "/api/v1/mypulse/members", Some(&alice.token)).await;
    assert_eq!(members["members"][0]["online"], true);
    let (_, other_members) =
        get_json(&s, "/api/v1/mypulse/members", Some(&alice2.access_token)).await;
    assert_eq!(other_members["members"][0]["online"], true);

    // Missing heartbeats: unknown after the heartbeat window, offline after
    // the offline timeout (heartbeat interval 2s -> unknown > 3s, offline >180s).
    let hb2_resume = heartbeat_event(dev, 20, at(70), 3, 2);
    let (_, body) = post_batch(&s, &alice.token, &[hb2_resume]).await;
    assert_eq!(body["results"][0]["status"], "accepted");
    {
        let conn = s.server.state.db.lock();
        let unknown_at =
            mypulse_server::projection::fmt_ts(Utc::now() - chrono::Duration::seconds(4));
        conn.execute(
            "UPDATE devices SET presence_heartbeat_at=?1 WHERE device_id=?2",
            rusqlite::params![unknown_at, dev.to_string()],
        )
        .unwrap();
    }
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "unknown");
    assert_eq!(d["online"], false);
    {
        let conn = s.server.state.db.lock();
        let offline_at =
            mypulse_server::projection::fmt_ts(Utc::now() - chrono::Duration::seconds(200));
        conn.execute(
            "UPDATE devices SET presence_heartbeat_at=?1 WHERE device_id=?2",
            rusqlite::params![offline_at, dev.to_string()],
        )
        .unwrap();
    }
    let d = device_by_id(&s, &alice.token, dev).await;
    assert_eq!(d["presence"], "offline");
    assert_eq!(d["online"], false);
}

#[tokio::test]
async fn stale_migration_event_does_not_revert_newer_identity() {
    let s = start_server().await;
    let m = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = m.device_id;
    let base = vec![
        repo_discovered(dev, 1, at(1), "repo_a", "lr_local", "name-a"),
        worktree_discovered(dev, 2, at(2), "repo_a", "ws_1", "main"),
    ];
    let (_, body) = post_batch(&s, &m.token, &base).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    // Two migrations happen: a->b then b->c. Deliver b->c first (out-of-order
    // upload), then the stale a->b migration.
    let to_b = repo_migrated(dev, 3, at(3), "repo_b", "repo_a", "name-b");
    let to_c = repo_migrated(dev, 4, at(4), "repo_c", "repo_b", "name-c");
    let wt_c = worktree_discovered(dev, 5, at(5), "repo_c", "ws_1", "main");
    let (_, body) = post_batch(&s, &m.token, &[to_c, wt_c, to_b]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&s.admin_token)).await;
    let repos = state["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 1, "{repos:?}");
    assert_eq!(repos[0]["repository_id"], "repo_c");
    assert_eq!(repos[0]["name"], "name-c");
    assert_eq!(state["worktrees"][0]["repository_id"], "repo_c");
    let conn = s.server.state.db.lock();
    let old_lifecycle: String = conn
        .query_row(
            "SELECT lifecycle FROM repositories WHERE repository_id='repo_a'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old_lifecycle, "historical");
    let all_events: i64 = conn
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(all_events, 5);
}

#[tokio::test]
async fn migration_and_snapshot_cannot_widen_private_repository_into_existing_team() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-dev").await;
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let ad = alice.device_id;
    let bd = bob.device_id;

    // Bob owns an existing team project `repo_new`.
    let (_, body) = post_batch(
        &s,
        &bob.token,
        &[
            repo_discovered(bd, 1, at(1), "repo_new", "lr_bob", "new-name"),
            worktree_discovered(bd, 2, at(2), "repo_new", "ws_bob", "main"),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    // Alice owns a private project `repo_old` with a workspace containing secret work.
    let (_, body) = post_batch(
        &s,
        &alice.token,
        &[
            repo_discovered(ad, 1, at(1), "repo_old", "lr_local", "old-name"),
            worktree_discovered(ad, 2, at(2), "repo_old", "ws_alice", "feat/secret"),
            workspace_changed(
                ad,
                3,
                at(3),
                "repo_old",
                "ws_alice",
                1,
                &["secret/alice.rs"],
            ),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (status, body) = patch_visibility(&s, &alice.token, "repo_old", "private").await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Attempt to migrate Alice's private clone into Bob's existing team project.
    let migrated = repo_migrated(ad, 4, at(4), "repo_new", "repo_old", "new-name");
    let new_wt = worktree_discovered(ad, 5, at(5), "repo_new", "ws_alice", "feat/secret");
    let (_, body) = post_batch(&s, &alice.token, &[migrated, new_wt]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    // Bob must not see Alice's workspace/metadata; it stays under her private old project.
    let (_, bob_state) = get_json(&s, "/api/v1/mypulse/state", Some(&bob.token)).await;
    let bob_text = bob_state.to_string();
    assert!(
        !bob_text.contains("ws_alice")
            && !bob_text.contains("secret/alice.rs")
            && !bob_text.contains("old-name"),
        "private migration leaked into team project: {bob_text}"
    );
    let bob_wt: Vec<&str> = bob_state["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["workspace_id"].as_str().unwrap())
        .collect();
    assert_eq!(bob_wt, vec!["ws_bob"]);
    let (_, alice_state) = get_json(&s, "/api/v1/mypulse/state", Some(&alice.token)).await;
    let alice_wt = alice_state["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["workspace_id"] == "ws_alice")
        .expect("alice workspace retained");
    assert_eq!(alice_wt["repository_id"], "repo_old");
    let old_repo = alice_state["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repository_id"] == "repo_old")
        .expect("old private repo still active");
    assert_eq!(old_repo["visibility"], "private");
    assert_eq!(old_repo["owner_member_id"], alice.member_id.as_str());

    // The same protection applies to an implicit snapshot migration.
    let snapshot = DeviceStateSnapshotPayload {
        device: DeviceDescriptor {
            name: "alice-dev".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            agent_version: "0.1.0".into(),
        },
        paused: false,
        repositories: vec![RepositoryDescriptor {
            local_repository_id: "lr_local".into(),
            repository_id: "repo_new".into(),
            name: "new-name".into(),
            canonical_remote: Some("github.com/acme/new-name".into()),
            host: Some("github.com".into()),
            owner: Some("acme".into()),
            has_remote: true,
            worktree_count: 1,
        }],
        workspaces: vec![WorktreeSnapshot {
            workspace_id: "ws_alice".into(),
            local_repository_id: "lr_local".into(),
            branch: Some("feat/secret".into()),
            head_commit: Some("1111111111111111111111111111111111111111".into()),
            detached: false,
            is_main: true,
            ahead: None,
            behind: None,
            modified_files: 1,
            staged_files: 0,
            untracked_files: 0,
            added_lines: 2,
            deleted_lines: 0,
            has_uncommitted_changes: true,
            changed_files: vec!["secret/alice.rs".into()],
            last_activity_at: Some(at(50)),
            outside_authorized_roots: false,
            active: true,
        }],
        sessions: vec![WorkSession {
            session_id: "sess_alice_secret".into(),
            workspace_id: Some("ws_alice".into()),
            repository_id: Some("repo_new".into()),
            member_id: None,
            device_id: None,
            source: EventSource::SessionCli,
            objective: Some("Secret snapshot objective".into()),
            current_step: None,
            status: SessionStatus::Active,
            latest_summary: None,
            blockers: vec![],
            related_issue: None,
            related_pr: None,
            test_status: None,
            coding: None,
            started_at: at(49),
            updated_at: at(50),
            ended_at: None,
        }],
        generated_at: at(50),
        generation: None,
    };
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/snapshots"))
        .bearer_auth(&alice.token)
        .json(&SnapshotRequest {
            schema_version: SCHEMA_VERSION,
            snapshot,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, bob_state) = get_json(&s, "/api/v1/mypulse/state", Some(&bob.token)).await;
    assert!(!bob_state.to_string().contains("ws_alice"));
    assert!(!bob_state.to_string().contains("Secret snapshot objective"));
    let (_, alice_state) = get_json(&s, "/api/v1/mypulse/state", Some(&alice.token)).await;
    let alice_wt = alice_state["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["workspace_id"] == "ws_alice")
        .unwrap();
    assert_eq!(alice_wt["repository_id"], "repo_old");
    assert_eq!(alice_wt["modified_files"], 1);
    let old_repo = alice_state["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repository_id"] == "repo_old")
        .unwrap();
    assert_eq!(old_repo["visibility"], "private");
}

/// AI coding sessions must follow the same trusted identity mapping as plain
/// sessions: a delayed coding event (or a snapshot) that claims a migrated
/// repository id cannot attach AI metadata (tool, branch, activity summary)
/// to a wider-visible project, and other members can never read the private
/// project's AI sessions.
#[tokio::test]
async fn coding_sessions_follow_trusted_identity_and_acl_after_migration() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "alice-dev").await;
    let bob = new_member_device(&s, "Bob", "bob", None, "bob-dev").await;
    let ad = alice.device_id;
    let bd = bob.device_id;

    // Bob owns an existing team project `repo_new`.
    let (_, body) = post_batch(
        &s,
        &bob.token,
        &[
            repo_discovered(bd, 1, at(1), "repo_new", "lr_bob", "new-name"),
            worktree_discovered(bd, 2, at(2), "repo_new", "ws_bob", "main"),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    // Alice owns a private project `repo_old` with a workspace.
    let (_, body) = post_batch(
        &s,
        &alice.token,
        &[
            repo_discovered(ad, 1, at(1), "repo_old", "lr_local", "old-name"),
            worktree_discovered(ad, 2, at(2), "repo_old", "ws_alice", "feat/secret"),
        ],
    )
    .await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (status, _) = patch_visibility(&s, &alice.token, "repo_old", "private").await;
    assert_eq!(status, StatusCode::OK);

    // Migration into Bob's team project is refused server-side: the clone
    // stays on the protected old identity.
    let migrated = repo_migrated(ad, 3, at(3), "repo_new", "repo_old", "new-name");
    let new_wt = worktree_discovered(ad, 4, at(4), "repo_new", "ws_alice", "feat/secret");
    let (_, body) = post_batch(&s, &alice.token, &[migrated, new_wt]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    // Delayed coding event: the daemon already re-associated locally and
    // claims `repo_new`, but carries the stable local_repository_id. The
    // server must resolve it through its own clone mapping back to
    // `repo_old` — the AI session (branch + summary) stays private.
    let mut payload = session_payload(None, None, Some(SessionStatus::Active));
    payload.source = EventSource::ClaudeCode;
    payload.coding = Some(CodingSessionMeta {
        tool: CodingTool::ClaudeCode,
        activity_state: Some(CodingActivityState::Active),
        state_evidence: Some(StateEvidence::Observed),
        state_reason: Some("hook_prompt_submitted".into()),
        confidence: Some(Confidence::High),
        activity_source: Some("claude-code.hooks".into()),
        activity_summary: Some("正在项目 old-name 的 feat/secret 分支使用 Claude Code 开发".into()),
        ..coding_meta(
            CodingActivityState::Active,
            StateEvidence::Observed,
            "hook_prompt_submitted",
            at(5),
        )
    });
    payload.updated_at = Some(at(5));
    let delayed = make_event(
        ad,
        5,
        at(5),
        EventSource::ClaudeCode,
        ctx(Some("repo_new"), Some("ws_alice"), Some("sess_ai_secret")),
        EventBody::SessionStarted(payload),
    );
    let (_, body) = post_batch(&s, &alice.token, &[delayed]).await;
    assert_eq!(body["results"][0]["status"], "accepted", "{body}");

    let (_, bob_state) = get_json(&s, "/api/v1/mypulse/state", Some(&bob.token)).await;
    let bob_text = bob_state.to_string();
    assert!(
        !bob_text.contains("sess_ai_secret")
            && !bob_text.contains("feat/secret")
            && !bob_text.contains("old-name")
            && !bob_text.contains("ws_alice"),
        "delayed coding event leaked into team project: {bob_text}"
    );
    let (_, alice_state) = get_json(&s, "/api/v1/mypulse/state", Some(&alice.token)).await;
    let sess = alice_state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["session_id"] == "sess_ai_secret")
        .expect("coding session kept under private project");
    assert_eq!(sess["repository_id"], "repo_old");
    assert_eq!(sess["coding"]["tool"], "claude-code");
    assert_eq!(sess["coding"]["activity_state"], "active");

    // Snapshot carrying an AI coding session bound to the workspace: the
    // repository is resolved through the projected workspace (repo_old), not
    // the client-claimed one.
    let snapshot = DeviceStateSnapshotPayload {
        device: DeviceDescriptor {
            name: "alice-dev".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            agent_version: "0.1.0".into(),
        },
        paused: false,
        repositories: vec![RepositoryDescriptor {
            local_repository_id: "lr_local".into(),
            repository_id: "repo_new".into(),
            name: "new-name".into(),
            canonical_remote: Some("github.com/acme/new-name".into()),
            host: Some("github.com".into()),
            owner: Some("acme".into()),
            has_remote: true,
            worktree_count: 1,
        }],
        workspaces: vec![WorktreeSnapshot {
            workspace_id: "ws_alice".into(),
            local_repository_id: "lr_local".into(),
            branch: Some("feat/secret".into()),
            head_commit: None,
            detached: false,
            is_main: true,
            ahead: None,
            behind: None,
            modified_files: 0,
            staged_files: 0,
            untracked_files: 0,
            added_lines: 0,
            deleted_lines: 0,
            has_uncommitted_changes: false,
            changed_files: vec![],
            last_activity_at: Some(at(50)),
            outside_authorized_roots: false,
            active: true,
        }],
        sessions: vec![WorkSession {
            session_id: "sess_ai_snapshot".into(),
            workspace_id: Some("ws_alice".into()),
            repository_id: Some("repo_new".into()),
            member_id: None,
            device_id: None,
            source: EventSource::ClaudeCode,
            objective: None,
            current_step: None,
            status: SessionStatus::Active,
            latest_summary: None,
            blockers: vec![],
            related_issue: None,
            related_pr: None,
            test_status: None,
            coding: Some(CodingSessionMeta {
                tool: CodingTool::Codex,
                activity_state: Some(CodingActivityState::Idle),
                state_evidence: Some(StateEvidence::Inferred),
                state_reason: Some("registry_status_idle".into()),
                confidence: Some(Confidence::Medium),
                activity_source: Some("codex.rollout-metadata".into()),
                activity_summary: Some("Codex 会话空闲 · feat/secret".into()),
                ..coding_meta(
                    CodingActivityState::Idle,
                    StateEvidence::Inferred,
                    "registry_status_idle",
                    at(50),
                )
            }),
            started_at: at(49),
            updated_at: at(50),
            ended_at: None,
        }],
        generated_at: at(50),
        generation: None,
    };
    let resp = s
        .http
        .post(s.url("/api/v1/mypulse/snapshots"))
        .bearer_auth(&alice.token)
        .json(&SnapshotRequest {
            schema_version: SCHEMA_VERSION,
            snapshot,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, bob_state) = get_json(&s, "/api/v1/mypulse/state", Some(&bob.token)).await;
    let bob_text = bob_state.to_string();
    assert!(
        !bob_text.contains("sess_ai_snapshot") && !bob_text.contains("Codex 会话空闲"),
        "snapshot coding session leaked into team project: {bob_text}"
    );
    let (_, alice_state) = get_json(&s, "/api/v1/mypulse/state", Some(&alice.token)).await;
    let sess = alice_state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["session_id"] == "sess_ai_snapshot")
        .expect("snapshot coding session retained");
    assert_eq!(sess["repository_id"], "repo_old");
    assert_eq!(sess["coding"]["tool"], "codex");
    assert_eq!(sess["coding"]["activity_state"], "idle");
}

#[tokio::test]
async fn identity_migration_cycle_reactivates_original_without_merged_into_loop() {
    let s = start_server().await;
    let alice = new_member_device(&s, "Alice", "alice", None, "dev").await;
    let dev = alice.device_id;
    let base = vec![
        repo_discovered(dev, 1, at(1), "repo_a", "lr_local", "name-a"),
        worktree_discovered(dev, 2, at(2), "repo_a", "ws_1", "main"),
        session_started(dev, 3, at(3), "repo_a", "ws_1", "sess_a", Some("Work at A")),
    ];
    let (_, body) = post_batch(&s, &alice.token, &base).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    // A -> B -> C; make B private before moving to C so C carries privacy.
    let to_b = repo_migrated(dev, 4, at(4), "repo_b", "repo_a", "name-b");
    let wt_b = worktree_discovered(dev, 5, at(5), "repo_b", "ws_1", "main");
    let (_, body) = post_batch(&s, &alice.token, &[to_b, wt_b]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    let (status, body) = patch_visibility(&s, &alice.token, "repo_b", "private").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let to_c = repo_migrated(dev, 6, at(6), "repo_c", "repo_b", "name-c");
    let wt_c = worktree_discovered(dev, 7, at(7), "repo_c", "ws_1", "main");
    let (_, body) = post_batch(&s, &alice.token, &[to_c, wt_c]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));
    // C -> A returns to the original historical row; A had no active
    // workspaces and same owner so it can safely become private again.
    let to_a = repo_migrated(dev, 8, at(8), "repo_a", "repo_c", "name-a");
    let wt_a = worktree_discovered(dev, 9, at(9), "repo_a", "ws_1", "main");
    let (_, body) = post_batch(&s, &alice.token, &[to_a, wt_a]).await;
    assert!(body["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["status"] == "accepted"));

    let (_, state) = get_json(&s, "/api/v1/mypulse/state", Some(&alice.token)).await;
    let repos = state["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 1, "{repos:?}");
    assert_eq!(repos[0]["repository_id"], "repo_a");
    assert_eq!(repos[0]["name"], "name-a");
    assert_eq!(repos[0]["visibility"], "private");
    assert_eq!(repos[0]["owner_member_id"], alice.member_id.as_str());
    assert_eq!(state["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(state["worktrees"][0]["repository_id"], "repo_a");
    let historical = state["activity"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["summary"].as_str() == Some("开始工作：Work at A"))
        .expect("historical activity retained");
    assert_eq!(historical["repository_id"], "repo_a");

    let conn = s.server.state.db.lock();
    let chain = |start: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = Some(start.to_string());
        while let Some(id) = cur {
            assert!(out.len() < 10, "merged_into cycle detected at {id}");
            let next: Option<String> = conn
                .query_row(
                    "SELECT merged_into FROM repositories WHERE repository_id=?1",
                    rusqlite::params![id],
                    |r| r.get(0),
                )
                .unwrap();
            out.push(id);
            cur = next;
        }
        out
    };
    let a_chain = chain("repo_a");
    assert_eq!(a_chain, vec!["repo_a"]);
    let b_chain = chain("repo_b");
    assert_eq!(b_chain, vec!["repo_b", "repo_c", "repo_a"]);
    let c_chain = chain("repo_c");
    assert_eq!(c_chain, vec!["repo_c", "repo_a"]);
    let lifecycles: Vec<(String, String, Option<String>)> = conn
        .prepare(
            "SELECT repository_id, lifecycle, merged_into FROM repositories ORDER BY repository_id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        lifecycles,
        vec![
            ("repo_a".into(), "active".into(), None),
            ("repo_b".into(), "historical".into(), Some("repo_c".into())),
            ("repo_c".into(), "historical".into(), Some("repo_a".into())),
        ]
    );
}
