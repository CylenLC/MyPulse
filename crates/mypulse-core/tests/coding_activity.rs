//! Integration tests for AI coding activity perception: real Git repos and
//! worktrees, hook payload ingestion, passive metadata observers, state
//! aggregation, privacy and provider controls. No mock session data is sent
//! to MyPulse here; the real-binary live verification lives in docs/ and
//! scripts/ (Claude Code / Codex).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use mypulse_core::adapters::{self, AdapterInput};
use mypulse_core::coding::claude_code::ClaudeObserver;
use mypulse_core::coding::codex::CodexObserver;
use mypulse_core::coding::{
    apply_observation, refresh_open_sessions, ActivityProvider, Observation, ProviderContext,
    PROVIDER_CLAUDE_CODE, PROVIDER_CODEX,
};
use mypulse_core::config::AppConfig;
use mypulse_core::discovery::discover_full;
use mypulse_core::git::{git_sync, init_repo_with_commit};
use mypulse_core::runtime::WorkspaceRuntime;
use mypulse_core::storage::Store;
use mypulse_protocol::events::*;
use mypulse_protocol::models::{CodingActivityState, CodingTool, Confidence, StateEvidence};

struct TestEnv {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    store: Arc<Store>,
    rt: Arc<WorkspaceRuntime>,
}

fn make_env(configure: impl FnOnce(&mut AppConfig)) -> TestEnv {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("code");
    std::fs::create_dir_all(&root).unwrap();
    let mut config = AppConfig::default();
    config.discovery.roots = vec![root.clone()];
    config.discovery.auto_scan_home = false;
    config.watcher.debounce_seconds = 1;
    configure(&mut config);
    let store = Arc::new(Store::open(&tmp.path().join("mypulse.db")).unwrap());
    let rt = mypulse_core::test_runtime(config, store.clone());
    TestEnv {
        _tmp: tmp,
        root,
        store,
        rt,
    }
}

fn outbox_events(store: &Store) -> Vec<ActivityEvent> {
    store
        .pending_batch(100_000)
        .unwrap()
        .iter()
        .map(|r| serde_json::from_str::<ActivityEvent>(&r.event_json).unwrap())
        .collect()
}

fn last_session_payload(events: &[ActivityEvent]) -> SessionPayload {
    events
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::SessionStarted(p)
            | EventBody::SessionUpdated(p)
            | EventBody::SessionCompleted(p)
            | EventBody::SessionBlocked(p) => Some(p.clone()),
            _ => None,
        })
        .expect("a session event")
}

async fn setup_repo(env: &TestEnv, name: &str) -> PathBuf {
    let repo = env.root.join(name);
    init_repo_with_commit(&repo).unwrap();
    repo
}

fn ctx_for(now: DateTime<Utc>, claude_dir: &Path, codex_home: &Path) -> ProviderContext {
    ProviderContext {
        now,
        poll_seconds: 10,
        active_window_seconds: 5,
        idle_after_seconds: 10,
        abandoned_after_seconds: 20,
        lookback_seconds: 3600,
        claude_config_dir: claude_dir.to_path_buf(),
        codex_home: codex_home.to_path_buf(),
    }
}

fn ms(t: DateTime<Utc>) -> u64 {
    t.timestamp_millis() as u64
}

#[tokio::test]
async fn claude_hook_lifecycle_is_observed_and_resume_reuses_session() {
    let env = make_env(|_| {});
    let repo = setup_repo(&env, "alpha").await;
    git_sync(&repo, &["checkout", "-q", "-b", "feat/coding"]).unwrap();
    discover_full(&env.rt).await;

    let start = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "SessionStart",
                "session_id": "cc-live-1",
                "cwd": repo.to_string_lossy(),
                "source": "startup",
                "prompt": "TOP SECRET PROMPT"
            }),
            objective: Some("Implement coding activity".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(start[0]["created"], true);
    assert_eq!(start[0]["status"], "active");
    assert_eq!(start[0]["coding"]["tool"], "claude-code");
    assert_eq!(start[0]["coding"]["activity_state"], "active");
    assert_eq!(start[0]["coding"]["state_evidence"], "observed");
    assert_eq!(start[0]["coding"]["state_reason"], "hook_session_start");
    assert_eq!(start[0]["coding"]["confidence"], "high");
    assert_eq!(start[0]["coding"]["activity_source"], "claude-code.hooks");
    assert_eq!(start[0]["coding"]["is_worktree"], false);
    assert_eq!(start[0]["objective"], "Implement coding activity");
    let ws = env.store.list_workspaces(false).unwrap();
    assert_eq!(ws.len(), 1);
    assert_eq!(
        start[0]["workspace_id"],
        serde_json::json!(ws[0].workspace_id)
    );
    assert_eq!(
        start[0]["repository_id"],
        serde_json::json!(ws[0].repository_id)
    );
    let summary = start[0]["coding"]["activity_summary"].as_str().unwrap();
    assert!(summary.contains("alpha"), "{summary}");
    assert!(summary.contains("feat/coding"), "{summary}");

    let events = outbox_events(&env.store);
    assert!(events
        .iter()
        .any(|e| e.event_type() == EventType::SessionStarted));
    let started = last_session_payload(&events);
    assert_eq!(
        started.coding.as_ref().unwrap().tool,
        CodingTool::ClaudeCode
    );
    // Privacy: prompt text must never reach local sessions or the outbox.
    let raw = serde_json::to_string(&events).unwrap();
    assert!(!raw.contains("TOP SECRET"));
    let sessions = env.store.list_sessions(true).unwrap();
    assert_eq!(sessions.len(), 1);
    let sid = sessions[0].session_id.clone();

    // UserPromptSubmit → observed Active.
    let prompt = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": "cc-live-1",
                "cwd": repo.to_string_lossy(),
                "prompt": "do not upload this"
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(prompt[0]["coding"]["activity_state"], "active");
    assert_eq!(prompt[0]["coding"]["state_reason"], "hook_prompt_submitted");
    assert_eq!(prompt[0]["event_emitted"], true);
    assert!(!serde_json::to_string(&outbox_events(&env.store))
        .unwrap()
        .contains("do not upload"));

    // Stop → observed Idle.
    let stop = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "Stop",
                "session_id": "cc-live-1",
                "cwd": repo.to_string_lossy(),
                "last_assistant_message": "secret assistant reply"
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(stop[0]["coding"]["activity_state"], "idle");
    assert_eq!(stop[0]["coding"]["state_evidence"], "observed");
    assert_eq!(stop[0]["coding"]["state_reason"], "hook_turn_stopped");
    assert_eq!(stop[0]["session"]["session_id"], sid);
    assert_eq!(env.store.list_sessions(true).unwrap().len(), 1);

    // Repeated identical Stop is coalesced (no new outbox event).
    let before = outbox_events(&env.store).len();
    let stop_again = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "Stop",
                "session_id": "cc-live-1",
                "cwd": repo.to_string_lossy()
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(stop_again[0]["event_emitted"], false);
    assert_eq!(outbox_events(&env.store).len(), before);

    // SessionEnd → observed Completed.
    let end = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "SessionEnd",
                "session_id": "cc-live-1",
                "cwd": repo.to_string_lossy(),
                "reason": "other"
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(end[0]["status"], "completed");
    assert_eq!(end[0]["coding"]["activity_state"], "completed");
    assert_eq!(end[0]["coding"]["state_reason"], "hook_session_end");
    assert!(end[0]["session"]["ended_at"].is_string());
    let events = outbox_events(&env.store);
    assert!(events
        .iter()
        .any(|e| e.event_type() == EventType::SessionCompleted));

    // Resume after end reuses the same session row (native session recovery).
    let resume = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "SessionStart",
                "session_id": "cc-live-1",
                "cwd": repo.to_string_lossy(),
                "source": "resume"
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(resume[0]["created"], false);
    assert_eq!(resume[0]["resumed"], true);
    assert_eq!(resume[0]["status"], "active");
    assert_eq!(resume[0]["coding"]["activity_state"], "active");
    assert_eq!(resume[0]["coding"]["state_reason"], "hook_session_resumed");
    assert_eq!(resume[0]["session"]["session_id"], sid);
    let rows = env.store.list_sessions(true).unwrap();
    assert_eq!(
        rows.len(),
        1,
        "resume must not duplicate the native session"
    );
    assert_eq!(rows[0].ended_at, None);
}

#[tokio::test]
async fn parallel_tools_and_multiple_worktrees_stay_distinct() {
    let env = make_env(|_| {});
    let repo = setup_repo(&env, "beta").await;
    let wt = env.root.join("beta-wt");
    git_sync(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/wt",
            wt.to_str().unwrap(),
        ],
    )
    .unwrap();
    discover_full(&env.rt).await;

    let hook = |adapter: &'static str, payload: serde_json::Value| {
        let rt = env.rt.clone();
        async move {
            adapters::run_adapter(
                &rt,
                adapter,
                AdapterInput {
                    payload,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
        }
    };

    // Claude Code + Codex in the main worktree, second Claude session in a linked worktree.
    let cc_main = hook(
        "claude-code",
        serde_json::json!({"hook_event_name": "SessionStart", "session_id": "cc-main", "cwd": repo.to_string_lossy()}),
    )
    .await;
    let cx_main = hook(
        "codex",
        serde_json::json!({"hook_event_name": "SessionStart", "session_id": "cx-main", "cwd": repo.to_string_lossy()}),
    )
    .await;
    let cc_wt = hook(
        "claude-code",
        serde_json::json!({"hook_event_name": "SessionStart", "session_id": "cc-wt", "cwd": wt.to_string_lossy()}),
    )
    .await;

    assert_eq!(cc_main[0]["coding"]["is_worktree"], false);
    assert_eq!(cx_main[0]["coding"]["is_worktree"], false);
    assert_eq!(cc_wt[0]["coding"]["is_worktree"], true);
    assert_eq!(cx_main[0]["coding"]["tool"], "codex");
    assert_eq!(cc_wt[0]["coding"]["tool"], "claude-code");
    assert_eq!(cc_main[0]["workspace_id"], cx_main[0]["workspace_id"]);
    assert_ne!(cc_wt[0]["workspace_id"], cc_main[0]["workspace_id"]);
    assert_ne!(cc_main[0]["repository_id"], serde_json::Value::Null);
    assert_eq!(cc_wt[0]["repository_id"], cc_main[0]["repository_id"]);
    let wt_summary = cc_wt[0]["coding"]["activity_summary"].as_str().unwrap();
    assert!(wt_summary.contains("feat/wt"), "{wt_summary}");
    assert!(wt_summary.contains("独立 worktree"), "{wt_summary}");

    let rows = env.store.list_sessions(false).unwrap();
    assert_eq!(rows.len(), 3, "three concurrent sessions stay separate");
    let ids: std::collections::BTreeSet<&str> =
        rows.iter().map(|s| s.session_id.as_str()).collect();
    assert_eq!(ids.len(), 3);
    let keys: std::collections::BTreeSet<&str> =
        rows.iter().filter_map(|s| s.agent_key.as_deref()).collect();
    assert!(keys.contains("claude-code:cc-main"));
    assert!(keys.contains("claude-code:cc-wt"));
    assert!(keys.contains("codex:cx-main"));

    // Stopping one Codex turn must not touch the concurrent Claude session.
    let stop = hook(
        "codex",
        serde_json::json!({"hook_event_name": "Stop", "session_id": "cx-main", "cwd": repo.to_string_lossy()}),
    )
    .await;
    assert_eq!(stop[0]["coding"]["activity_state"], "idle");
    let rows = env.store.list_sessions(false).unwrap();
    assert_eq!(rows.len(), 3);
    let by_key = |k: &str| {
        rows.iter()
            .find(|s| s.agent_key.as_deref() == Some(k))
            .unwrap()
            .clone()
    };
    assert_eq!(
        by_key("codex:cx-main")
            .coding
            .as_ref()
            .unwrap()
            .activity_state,
        Some(CodingActivityState::Idle)
    );
    assert_eq!(
        by_key("claude-code:cc-main")
            .coding
            .as_ref()
            .unwrap()
            .activity_state,
        Some(CodingActivityState::Active)
    );
    assert_eq!(
        by_key("claude-code:cc-wt")
            .coding
            .as_ref()
            .unwrap()
            .activity_state,
        Some(CodingActivityState::Active)
    );
}

/// One synthetic hook payload carrying every class of sensitive field. The
/// full local chain (adapter → coding aggregator → session store → outbox)
/// must stay metadata-only: no prompt text, assistant replies, API keys,
/// environment variables, shell commands or source code ever reach the event
/// stream that is uploaded to the server.
#[tokio::test]
async fn hook_payload_with_synthetic_secrets_stays_metadata_only() {
    let env = make_env(|_| {});
    let repo = setup_repo(&env, "secrets-lab").await;
    discover_full(&env.rt).await;

    const SECRET_MARKERS: [&str; 8] = [
        "sk-live-9f8e7d6c5b4a3210feed",
        "ghp_ZZZsyntheticToken123456",
        "MY_SECRET_ENV_VAR=super-secret-value",
        "DROP TABLE users; --",
        "secret-prompt-body-12345",
        "secret-assistant-reply-67890",
        "fn synthetic_source_snippet() -> u8 { 42 }",
        "secret-shell-command-echo",
    ];

    let payloads = [
        serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "cc-secrets",
            "cwd": repo.to_string_lossy(),
            "prompt": "secret-prompt-body-12345",
            "env": {"MY_SECRET_ENV_VAR": "super-secret-value"},
            "api_key": "sk-live-9f8e7d6c5b4a3210feed",
            "command": "secret-shell-command-echo",
            "source": "fn synthetic_source_snippet() -> u8 { 42 }"
        }),
        serde_json::json!({
            "hook_event_name": "Stop",
            "session_id": "cc-secrets",
            "cwd": repo.to_string_lossy(),
            "last_assistant_message": "secret-assistant-reply-67890",
            "transcript_path": "/Users/nobody/.claude/secret-transcript.jsonl",
            "sql": "DROP TABLE users; --",
            "token": "ghp_ZZZsyntheticToken123456"
        }),
    ];
    for payload in &payloads {
        adapters::run_adapter(
            &env.rt,
            "claude-code",
            AdapterInput {
                payload: payload.clone(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }

    // Outbox (what would be uploaded) and the local session store must be
    // free of every synthetic secret.
    let outbox = serde_json::to_string(&outbox_events(&env.store)).unwrap();
    let sessions = format!("{:?}", env.store.list_sessions(true).unwrap());
    for marker in SECRET_MARKERS {
        assert!(!outbox.contains(marker), "outbox leaked {marker}: {outbox}");
        assert!(
            !sessions.contains(marker),
            "session store leaked {marker}: {sessions}"
        );
    }
    // The aggregation still worked: one coding session with observed states.
    let sessions = env.store.list_sessions(true).unwrap();
    assert_eq!(sessions.len(), 1);
    let meta = sessions[0].coding.as_ref().expect("coding meta present");
    assert_eq!(meta.tool, CodingTool::ClaudeCode);
    assert_eq!(meta.activity_state, Some(CodingActivityState::Idle));
    // Absolute local paths must not travel either.
    assert!(
        !outbox.contains(&repo.to_string_lossy().to_string()),
        "outbox leaked absolute repo path"
    );
}

#[tokio::test]
async fn provider_toggle_project_switch_and_ignore_rules() {
    let env = make_env(|c| {
        c.coding.ignore = vec!["project:secret-*".into(), "branch:release/*".into()];
    });
    let secret = setup_repo(&env, "secret-lab").await;
    let normal = setup_repo(&env, "normal").await;
    git_sync(&normal, &["checkout", "-q", "-b", "release/1.0"]).unwrap();
    discover_full(&env.rt).await;

    let claude_start = |cwd: &Path, id: &str| {
        let rt = env.rt.clone();
        let payload = serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": id,
            "cwd": cwd.to_string_lossy()
        });
        async move {
            adapters::run_adapter(
                &rt,
                "claude-code",
                AdapterInput {
                    payload,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
        }
    };

    // Ignore rule: project:<glob> skips collection entirely.
    let ignored = claude_start(&secret, "cc-ignored").await;
    assert_eq!(ignored[0]["skipped"], "project_ignored");
    assert!(env.store.list_sessions(true).unwrap().is_empty());

    // Ignore rule: branch:<glob> hides the branch name in deterministic summaries.
    let branch_hidden = claude_start(&normal, "cc-branch-hidden").await;
    assert_eq!(branch_hidden[0]["created"], true);
    let summary = branch_hidden[0]["coding"]["activity_summary"]
        .as_str()
        .unwrap();
    assert!(!summary.contains("release/1.0"), "{summary}");

    // Provider disable stops all collection for that tool, other tools keep working.
    env.rt
        .coding_provider_set(PROVIDER_CLAUDE_CODE, false)
        .unwrap();
    let disabled = claude_start(&normal, "cc-disabled").await;
    assert_eq!(disabled[0]["skipped"], "provider_disabled");
    let codex = adapters::run_adapter(
        &env.rt,
        "codex",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "SessionStart", "session_id": "cx-1", "cwd": normal.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        codex[0]["created"], true,
        "codex unaffected by claude disable"
    );
    env.rt
        .coding_provider_set(PROVIDER_CLAUDE_CODE, true)
        .unwrap();
    let restored = claude_start(&normal, "cc-restored").await;
    assert_eq!(restored[0]["created"], true);

    // Per-project collection switch.
    let repo = env.store.find_repository("normal").unwrap();
    env.store
        .set_coding_project_enabled(&repo.local_repository_id, false)
        .unwrap();
    let off = claude_start(&normal, "cc-project-off").await;
    assert_eq!(off[0]["skipped"], "project_collection_disabled");
    let cx_off = adapters::run_adapter(
        &env.rt,
        "codex",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "SessionStart", "session_id": "cx-off", "cwd": normal.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(cx_off[0]["skipped"], "project_collection_disabled");
    env.store
        .set_coding_project_enabled(&repo.local_repository_id, true)
        .unwrap();
    let on = claude_start(&normal, "cc-project-on").await;
    assert_eq!(on[0]["created"], true);

    // Re-enabling a provider requests a fresh snapshot for reconciliation.
    // (Snapshot request is runtime state; observable indirectly via no error.)
    assert!(env.rt.coding_provider_enabled(PROVIDER_CLAUDE_CODE));
    assert!(env.rt.coding_provider_enabled(PROVIDER_CODEX));
}

#[tokio::test]
async fn provider_disable_marks_open_coding_sessions_unknown() {
    let env = make_env(|_| {});
    let repo = setup_repo(&env, "delta").await;
    discover_full(&env.rt).await;

    // An observed, active Claude Code session.
    let started = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "SessionStart",
                "session_id": "cc-disable-1",
                "cwd": repo.to_string_lossy()
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(started[0]["created"], true);

    // Disable the provider: no further evidence can arrive, so the open
    // session must not keep reporting a stale "active" state.
    env.rt
        .coding_provider_set(PROVIDER_CLAUDE_CODE, false)
        .unwrap();
    refresh_open_sessions(&env.rt, Utc::now()).await;
    let sessions = env.store.list_sessions(true).unwrap();
    let session = sessions
        .iter()
        .find(|s| s.coding.is_some())
        .expect("coding session present");
    let meta = session.coding.as_ref().unwrap();
    assert_eq!(meta.activity_state, Some(CodingActivityState::Unknown));
    assert_eq!(meta.state_reason.as_deref(), Some("provider_disabled"));
    assert_eq!(meta.state_evidence, Some(StateEvidence::Inferred));
    assert!(!session.status.is_open(), "session closed as stale");
    assert_eq!(meta.activity_summary, None);

    // Idempotent: a second refresh pass must not re-emit or change anything.
    let before = env.store.list_sessions(true).unwrap();
    refresh_open_sessions(&env.rt, Utc::now()).await;
    let after = env.store.list_sessions(true).unwrap();
    let before_meta = before
        .iter()
        .find(|s| s.coding.is_some())
        .unwrap()
        .coding
        .clone()
        .unwrap();
    let after_meta = after
        .iter()
        .find(|s| s.coding.is_some())
        .unwrap()
        .coding
        .clone()
        .unwrap();
    assert_eq!(before_meta.activity_state, after_meta.activity_state);

    // Re-enabling the provider does not resurrect the stale session; the next
    // real hook observation may reopen it (handled by apply_observation).
    env.rt
        .coding_provider_set(PROVIDER_CLAUDE_CODE, true)
        .unwrap();
    let resumed = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": "cc-disable-1",
                "cwd": repo.to_string_lossy()
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(resumed[0]["created"], false, "resumed, not recreated");
}

#[tokio::test]
async fn claude_registry_observer_is_inferred_and_handles_bad_versions() {
    let env = make_env(|_| {});
    let repo = setup_repo(&env, "gamma").await;
    discover_full(&env.rt).await;
    let now = Utc::now();
    let claude_dir = env._tmp.path().join("claude-home");
    let sessions_dir = claude_dir.join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();

    // A real dead PID.
    let mut dead = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let dead_pid = dead.id();
    let _ = dead.kill();
    let _ = dead.wait();

    let write_entry = |name: &str, value: serde_json::Value| {
        std::fs::write(
            sessions_dir.join(name),
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap();
    };
    write_entry(
        "1.json",
        serde_json::json!({
            "pid": std::process::id(),
            "sessionId": "reg-alive",
            "cwd": repo.to_string_lossy(),
            "startedAt": ms(now) - 60_000,
            "updatedAt": ms(now),
            "status": "idle",
            "version": "2.1.358"
        }),
    );
    write_entry(
        "2.json",
        serde_json::json!({
            "pid": dead_pid,
            "sessionId": "reg-dead",
            "cwd": repo.to_string_lossy(),
            "startedAt": ms(now) - 60_000,
            "updatedAt": ms(now) - 5_000,
            "status": "busy",
            "version": "2.1.358"
        }),
    );
    // Unsupported major version → skipped conservatively, never guessed.
    write_entry(
        "3.json",
        serde_json::json!({
            "pid": std::process::id(),
            "sessionId": "reg-future",
            "cwd": repo.to_string_lossy(),
            "status": "busy",
            "version": "9.0.0"
        }),
    );
    std::fs::write(sessions_dir.join("4.json"), "{ not json").unwrap();

    let mut observer = ClaudeObserver::new();
    let ctx = ctx_for(now, &claude_dir, &env._tmp.path().join("codex-home"));
    let report = observer.collect(&ctx);
    assert_eq!(report.diagnostics["unreadable_entries"], 1);
    assert_eq!(report.diagnostics["unsupported_version_entries"], 1);
    assert_eq!(report.observations.len(), 2);

    let alive = report
        .observations
        .iter()
        .find(|o| o.native_session_id == "reg-alive")
        .unwrap();
    assert_eq!(alive.state, CodingActivityState::Idle);
    assert_eq!(alive.evidence, StateEvidence::Inferred);
    assert_eq!(alive.reason, "registry_status_idle");
    assert_eq!(alive.tool_version.as_deref(), Some("2.1.358"));
    let out = apply_observation(&env.rt, alive.clone()).await;
    assert_eq!(out.session.as_ref().unwrap().status, SessionStatus::Active);
    let meta = out.session.unwrap().coding.unwrap();
    assert_eq!(meta.activity_state, Some(CodingActivityState::Idle));
    assert_eq!(meta.state_evidence, Some(StateEvidence::Inferred));
    assert_eq!(
        meta.activity_source.as_deref(),
        Some("claude-code.session-registry")
    );

    let dead_obs = report
        .observations
        .iter()
        .find(|o| o.native_session_id == "reg-dead")
        .unwrap();
    assert_eq!(dead_obs.state, CodingActivityState::Unknown);
    assert_eq!(dead_obs.reason, "process_exited");
    assert!(dead_obs.ended_at.is_some());
    let out = apply_observation(&env.rt, dead_obs.clone()).await;
    assert_eq!(out.session.as_ref().unwrap().status, SessionStatus::Stale);
    assert!(out.session.as_ref().unwrap().ended_at.is_some());
    let meta = out.session.unwrap().coding.unwrap();
    assert_eq!(meta.activity_state, Some(CodingActivityState::Unknown));
    assert_eq!(meta.state_evidence, Some(StateEvidence::Inferred));
    assert_eq!(meta.state_reason.as_deref(), Some("process_exited"));

    // Removing the live registry entry yields an inferred end (unknown).
    std::fs::remove_file(sessions_dir.join("1.json")).unwrap();
    let report = observer.collect(&ctx);
    let gone = report
        .observations
        .iter()
        .find(|o| o.native_session_id == "reg-alive")
        .unwrap();
    assert_eq!(gone.reason, "registry_entry_gone");
    assert_eq!(gone.state, CodingActivityState::Unknown);
    let out = apply_observation(&env.rt, gone.clone()).await;
    assert_eq!(out.session.as_ref().unwrap().status, SessionStatus::Stale);

    // Missing registry directory is tolerated (diagnostic only, no error).
    let empty = env._tmp.path().join("no-claude-home");
    let mut observer = ClaudeObserver::new();
    let report = observer.collect(&ctx_for(now, &empty, &empty));
    assert!(report.observations.is_empty());
    assert_eq!(report.diagnostics["registry_present"], false);
}

fn write_rollout(dir: &Path, name: &str, id: &str, cwd: &Path, cli_version: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    let meta = serde_json::json!({
        "timestamp": "2026-12-31T08:00:00.000Z",
        "ordinal": 0,
        "type": "session_meta",
        "payload": {
            "id": id,
            "session_id": id,
            "cwd": cwd.to_string_lossy(),
            "timestamp": "2026-12-31T08:00:00.000Z",
            "cli_version": cli_version,
            "source": "cli",
            "originator": "codex_cli_rs",
            "base_instructions": "SECRET INSTRUCTIONS MUST NEVER BE READ"
        }
    });
    let first = serde_json::to_string(&meta).unwrap();
    let content = format!(
        "{first}\n{}\n",
        serde_json::json!({"type":"response_item","payload":{"content":"SECRET CONVERSATION"}})
    );
    std::fs::write(&path, content).unwrap();
    path
}

#[tokio::test]
async fn codex_rollout_observer_infers_activity_handles_truncation_and_removal() {
    let env = make_env(|_| {});
    let repo = setup_repo(&env, "delta").await;
    discover_full(&env.rt).await;
    let now = Utc::now();
    let codex_home = env._tmp.path().join("codex-home");
    let local = now.with_timezone(&chrono::Local);
    use chrono::Datelike;
    let sessions_dir = codex_home
        .join("sessions")
        .join(format!("{:04}", local.year()))
        .join(format!("{:02}", local.month()))
        .join(format!("{:02}", local.day()));
    let claude_dir = env._tmp.path().join("claude-home");
    let path = write_rollout(
        &sessions_dir,
        "rollout-a.jsonl",
        "cx-roll-1",
        &repo,
        "0.159.0",
    );
    // A malformed file must be ignored without crashing the observer.
    std::fs::write(sessions_dir.join("rollout-bad.jsonl"), "not json\n").unwrap();

    let mut observer = CodexObserver::new();
    let ctx_now = ctx_for(now, &claude_dir, &codex_home);
    let report = observer.collect(&ctx_now);
    assert_eq!(report.diagnostics["unreadable_headers"], 1);
    assert_eq!(report.observations.len(), 1);
    let obs = &report.observations[0];
    assert_eq!(obs.native_session_id, "cx-roll-1");
    assert_eq!(obs.state, CodingActivityState::Active);
    assert_eq!(obs.evidence, StateEvidence::Inferred);
    assert_eq!(obs.source, "codex.rollout-metadata");
    assert_eq!(obs.tool_version.as_deref(), Some("0.159.0"));
    let out = apply_observation(&env.rt, obs.clone()).await;
    assert_eq!(out.session.as_ref().unwrap().source, EventSource::Codex);
    let media = out.session.unwrap().coding.unwrap();
    assert_eq!(media.activity_state, Some(CodingActivityState::Active));
    assert_eq!(media.state_evidence, Some(StateEvidence::Inferred));
    assert!(media.activity_summary.as_deref().unwrap().contains("Codex"));
    // Only the first session_meta line is read; embedded secrets never leave.
    let raw = serde_json::to_string(&outbox_events(&env.store)).unwrap();
    assert!(!raw.contains("SECRET"));
    assert!(!raw.contains(repo.to_string_lossy().as_ref()));

    // Later ticks: inactive → Idle inferred (still open), then Unknown ended.
    let mut ctx_later = ctx_for(
        now + chrono::Duration::seconds(15),
        &claude_dir,
        &codex_home,
    );
    ctx_later.active_window_seconds = 5;
    ctx_later.idle_after_seconds = 10;
    let report = observer.collect(&ctx_later);
    assert_eq!(report.observations[0].state, CodingActivityState::Idle);
    assert_eq!(report.observations[0].reason, "rollout_inactive");
    let out = apply_observation(&env.rt, report.observations[0].clone()).await;
    assert_eq!(out.session.as_ref().unwrap().status, SessionStatus::Active);
    assert_eq!(
        out.session
            .as_ref()
            .unwrap()
            .coding
            .as_ref()
            .unwrap()
            .activity_state,
        Some(CodingActivityState::Idle)
    );

    let mut ctx_abandoned = ctx_for(
        now + chrono::Duration::seconds(30),
        &claude_dir,
        &codex_home,
    );
    ctx_abandoned.active_window_seconds = 5;
    ctx_abandoned.idle_after_seconds = 10;
    ctx_abandoned.abandoned_after_seconds = 20;
    let report = observer.collect(&ctx_abandoned);
    assert_eq!(report.observations[0].state, CodingActivityState::Unknown);
    assert_eq!(report.observations[0].reason, "rollout_inactivity_timeout");
    let out = apply_observation(&env.rt, report.observations[0].clone()).await;
    assert_eq!(out.session.as_ref().unwrap().status, SessionStatus::Stale);

    // Truncation/rotation: same path now holds a different session header.
    std::fs::remove_file(&path).unwrap();
    let path = write_rollout(
        &sessions_dir,
        "rollout-a.jsonl",
        "cx-roll-2",
        &repo,
        "0.160.0",
    );
    let report = observer.collect(&ctx_now);
    assert_eq!(report.observations.len(), 1);
    assert_eq!(report.observations[0].native_session_id, "cx-roll-2");
    assert_eq!(
        report.observations[0].tool_version.as_deref(),
        Some("0.160.0")
    );
    let out = apply_observation(&env.rt, report.observations[0].clone()).await;
    assert_eq!(out.session.as_ref().unwrap().status, SessionStatus::Active);
    let cx2_id = out.session.as_ref().unwrap().session_id.clone();

    // Duplicate files for the same native session id are deduplicated.
    let second = write_rollout(
        &sessions_dir,
        "rollout-dup.jsonl",
        "cx-roll-2",
        &repo,
        "0.160.0",
    );
    std::thread::sleep(Duration::from_millis(20));
    std::fs::File::options()
        .write(true)
        .open(&second)
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(1))
        .unwrap();
    let report = observer.collect(&ctx_now);
    let matching: Vec<_> = report
        .observations
        .iter()
        .filter(|o| o.native_session_id == "cx-roll-2")
        .collect();
    assert_eq!(matching.len(), 1, "duplicate session ids collapse to one");
    assert_eq!(
        env.store
            .list_sessions(false)
            .unwrap()
            .iter()
            .filter(|s| s.session_id == cx2_id)
            .count(),
        1
    );
    std::fs::remove_file(&second).unwrap();

    // Removal of the rollout file yields an inferred unknown end.
    // (Create a fresh observer so the vanished-file detection is exercised.)
    let mut observer = CodexObserver::new();
    let _ = observer.collect(&ctx_now);
    std::fs::remove_file(&path).unwrap();
    let report = observer.collect(&ctx_now);
    let gone = report
        .observations
        .iter()
        .find(|o| o.native_session_id == "cx-roll-2")
        .expect("rollout_removed observation");
    assert_eq!(gone.reason, "rollout_removed");
    assert_eq!(gone.state, CodingActivityState::Unknown);
    let out = apply_observation(&env.rt, gone.clone()).await;
    assert_eq!(out.session.unwrap().status, SessionStatus::Stale);
}

#[tokio::test]
async fn observed_state_priority_and_inactivity_windows() {
    let env = make_env(|c| {
        c.coding.active_window_seconds = 1;
        c.coding.idle_after_seconds = 2;
        c.coding.abandoned_after_seconds = 100;
    });
    let repo = setup_repo(&env, "epsilon").await;
    discover_full(&env.rt).await;
    let now = Utc::now();

    // Observed Stop → Idle.
    let out = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": "cc-prio", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(out[0]["coding"]["activity_state"], "active");
    let _ = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "Stop", "session_id": "cc-prio", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // Inferred Active (rollout/registry noise) must NOT override observed Idle.
    let inferred_active = Observation {
        tool: CodingTool::ClaudeCode,
        native_session_id: "cc-prio".into(),
        cwd: repo.clone(),
        state: CodingActivityState::Active,
        evidence: StateEvidence::Inferred,
        reason: "registry_recent_metadata".into(),
        confidence: Confidence::Low,
        source: "claude-code.session-registry".into(),
        tool_version: Some("2.1.358".into()),
        started_at: None,
        last_activity_at: now,
        ended_at: None,
        objective: None,
    };
    let out = apply_observation(&env.rt, inferred_active).await;
    let meta = out.session.unwrap().coding.unwrap();
    assert_eq!(meta.activity_state, Some(CodingActivityState::Idle));
    assert_eq!(meta.state_evidence, Some(StateEvidence::Observed));
    assert_eq!(meta.state_reason.as_deref(), Some("hook_turn_stopped"));

    // A second session stays observed Active; after the idle window it becomes
    // Idle (inferred) and after the abandoned window Unknown/stale.
    let _ = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "SessionStart", "session_id": "cc-timeout", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Backdate the last activity so the window is exceeded deterministically.
    let mut row = env
        .store
        .find_session_by_agent_key("claude-code:cc-timeout")
        .unwrap()
        .unwrap();
    let old = Utc::now() - chrono::Duration::seconds(5);
    row.coding.as_mut().unwrap().last_activity_at = Some(old);
    row.updated_at = old;
    env.store.save_session(&row).unwrap();

    refresh_open_sessions(&env.rt, Utc::now()).await;
    let row = env
        .store
        .find_session_by_agent_key("claude-code:cc-timeout")
        .unwrap()
        .unwrap();
    let meta = row.coding.unwrap();
    assert_eq!(meta.activity_state, Some(CodingActivityState::Idle));
    assert_eq!(meta.state_evidence, Some(StateEvidence::Inferred));
    assert_eq!(meta.state_reason.as_deref(), Some("inactivity_timeout"));
    assert_eq!(
        row.status,
        SessionStatus::Active,
        "idle sessions stay visible"
    );

    refresh_open_sessions(&env.rt, Utc::now() + chrono::Duration::seconds(101)).await;
    let row = env
        .store
        .find_session_by_agent_key("claude-code:cc-timeout")
        .unwrap()
        .unwrap();
    let meta = row.coding.unwrap();
    assert_eq!(meta.activity_state, Some(CodingActivityState::Unknown));
    assert_eq!(meta.state_evidence, Some(StateEvidence::Inferred));
    assert_eq!(row.status, SessionStatus::Stale);
    assert!(row.ended_at.is_some());
}

#[tokio::test]
async fn git_file_activity_enriches_coding_session_summary() {
    let env = make_env(|_| {});
    let repo = setup_repo(&env, "zeta").await;
    discover_full(&env.rt).await;
    let _ = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "SessionStart", "session_id": "cc-files", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Modify three files (one tracked, one new, one staged).
    std::fs::write(repo.join("README.md"), "changed\n").unwrap();
    std::fs::write(repo.join("new.txt"), "new\n").unwrap();
    git_sync(&repo, &["add", "README.md"]).unwrap();
    // Refresh git workspace state directly (as the watcher would).
    let ws = env.store.list_workspaces(false).unwrap().remove(0);
    mypulse_core::watcher::refresh_workspace(
        &env.rt,
        &ws.workspace_id,
        mypulse_core::watcher::RefreshTrigger::Activity,
    )
    .await;

    refresh_open_sessions(&env.rt, Utc::now()).await;
    let row = env
        .store
        .find_session_by_agent_key("claude-code:cc-files")
        .unwrap()
        .unwrap();
    let meta = row.coding.unwrap();
    assert_eq!(meta.recent_files_changed, Some(2));
    let summary = meta.activity_summary.unwrap();
    assert!(summary.contains("最近修改了 2 个文件"), "{summary}");
    assert!(!summary.contains("README.md"), "file names must not appear");
    let events = outbox_events(&env.store);
    let last = last_session_payload(&events);
    assert!(last
        .coding
        .unwrap()
        .activity_summary
        .unwrap()
        .contains("最近修改了 2 个文件"));
    // File-activity refresh must not be confused with a confirmed issue state.
    assert!(!summary.to_lowercase().contains("issue"));
}

#[test]
fn system_time_epoch_sanity() {
    // Guard against accidentally comparing millisecond timestamps with seconds.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert!(now > 1_700_000_000_000);
}

#[tokio::test]
async fn identity_migration_keeps_coding_session_and_project_switch() {
    // Mirrors the stable-identity contract of development line A: after the
    // logical `repository_id` changes (remote added/changed), `workspace_id`
    // and `local_repository_id` stay stable, existing AI activity keeps its
    // association and is re-pointed to the new repository id; the per-project
    // collection switch is keyed by the stable local repository id.
    let env = make_env(|_| {});
    let repo = setup_repo(&env, "omega").await;
    discover_full(&env.rt).await;
    let _ = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "SessionStart", "session_id": "cc-migrate", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let before = env
        .store
        .find_session_by_agent_key("claude-code:cc-migrate")
        .unwrap()
        .unwrap();
    let ws = env
        .store
        .get_workspace(before.workspace_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    let local_repo_id = ws.local_repository_id.clone();
    let workspace_id = ws.workspace_id.clone();

    // Disable collection for the clone; keyed by the stable local id.
    env.store
        .set_coding_project_enabled(&local_repo_id, false)
        .unwrap();
    let skipped = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": "cc-migrate", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(skipped[0]["skipped"], "project_collection_disabled");

    // Simulate a remote-identity migration: only repository_id changes.
    let mut repo_row = env.store.get_repository(&local_repo_id).unwrap().unwrap();
    let old_repository_id = repo_row.repository_id.clone();
    repo_row.repository_id = "repo_migrated_omega".into();
    env.store.upsert_repository(&repo_row).unwrap();
    let mut ws_row = env.store.get_workspace(&workspace_id).unwrap().unwrap();
    ws_row.repository_id = "repo_migrated_omega".into();
    env.store.upsert_workspace(&ws_row).unwrap();

    // The per-project switch still applies after the repository_id change.
    let still_skipped = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": "cc-migrate", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(still_skipped[0]["skipped"], "project_collection_disabled");

    // Re-enable and refresh: existing session keeps its identity and is
    // re-pointed to the migrated logical repository.
    env.store
        .set_coding_project_enabled(&local_repo_id, true)
        .unwrap();
    refresh_open_sessions(&env.rt, Utc::now()).await;
    let after = env
        .store
        .find_session_by_agent_key("claude-code:cc-migrate")
        .unwrap()
        .unwrap();
    assert_eq!(after.session_id, before.session_id);
    assert_eq!(after.workspace_id.as_deref(), Some(workspace_id.as_str()));
    assert_eq!(
        after.local_repository_id.as_deref(),
        Some(local_repo_id.as_str())
    );
    assert_eq!(after.repository_id.as_deref(), Some("repo_migrated_omega"));
    let events = outbox_events(&env.store);
    let last = events
        .iter()
        .rev()
        .find(|e| e.session_id.as_deref() == Some(before.session_id.as_str()))
        .unwrap();
    assert_eq!(last.repository_id.as_deref(), Some("repo_migrated_omega"));
    assert_eq!(
        last.local_repository_id.as_deref(),
        Some(local_repo_id.as_str())
    );
    assert_eq!(last.workspace_id.as_deref(), Some(workspace_id.as_str()));
    assert_ne!(old_repository_id, "repo_migrated_omega");
    let summary = last.body.clone();
    let EventBody::SessionUpdated(p) = summary else {
        panic!("expected session.updated");
    };
    assert!(p
        .coding
        .unwrap()
        .activity_summary
        .unwrap()
        .contains("omega"));
}
