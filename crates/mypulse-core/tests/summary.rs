//! AI progress summary generation against mock model providers.
//!
//! The real Anthropic path goes through the official `anthropic` SDK; the
//! OpenAI-compatible path is plain HTTP. No network is used: both providers
//! point at local axum servers.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use mypulse_core::config::{AppConfig, AppPaths};
use mypulse_core::discovery::discover_full;
use mypulse_core::git::init_repo_with_commit;
use mypulse_core::session::{self, StartRequest};
use mypulse_core::storage::Store;
use mypulse_core::summary::{self, SummaryInput};
use mypulse_protocol::events::{EventBody, EventSource, EventType, SummaryScope};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
struct Captured {
    path: String,
    headers: HeaderMap,
    body: Value,
}

type Capture = Arc<Mutex<Vec<Captured>>>;

async fn anthropic_messages(
    State(capture): State<Capture>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> (StatusCode, Json<Value>) {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    capture.lock().unwrap().push(Captured {
        path: uri.path().to_string(),
        headers: headers.clone(),
        body: parsed,
    });
    (
        StatusCode::OK,
        Json(json!({
            "id": "msg_test",
            "type": "message",
            "role": "assistant",
            "model": "claude-opus-5-6",
            "content": [{"type": "text", "text": "Implemented login handler and tests."}],
            "stop_reason": "end_turn",
            "stop_sequence": null,
            "usage": {"input_tokens": 10, "output_tokens": 12}
        })),
    )
}

async fn openai_chat(
    State(capture): State<Capture>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> (StatusCode, Json<Value>) {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    capture.lock().unwrap().push(Captured {
        path: uri.path().to_string(),
        headers: headers.clone(),
        body: parsed,
    });
    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-test",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "Done with sk-secret123 at /Users/me/secret.rs and more work."
                },
                "finish_reason": "stop"
            }]
        })),
    )
}

async fn start_mock(handler: axum::routing::MethodRouter<Capture>) -> (String, Capture) {
    let capture: Capture = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/messages", handler.clone())
        .route("/v1/chat/completions", handler)
        .with_state(capture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), capture)
}

fn header_str<'a>(capture: &'a Captured, name: &str) -> Option<&'a str> {
    capture.headers.get(name).and_then(|v| v.to_str().ok())
}

#[tokio::test]
async fn anthropic_summary_is_generated_with_sdk_and_queued() {
    let (base, capture) = start_mock(post(anthropic_messages)).await;
    let tmp = tempfile::tempdir().unwrap();
    let repo_dir = tmp.path().join("code").join("alpha");
    init_repo_with_commit(&repo_dir).unwrap();

    let mut config = AppConfig::default();
    config.discovery.roots = vec![tmp.path().join("code")];
    config.discovery.auto_scan_home = false;
    config.ai.enabled = true;
    config.ai.provider = "anthropic".into();
    config.ai.api_base_url = Some(base);
    let store = Arc::new(Store::open(&tmp.path().join("mypulse.db")).unwrap());
    let rt = mypulse_core::test_runtime(config, store.clone());
    discover_full(&rt).await;

    let started = session::start(
        &rt,
        StartRequest {
            objective: Some("Implement login flow".into()),
            current_step: Some("Write the handler".into()),
            source: Some(EventSource::SessionCli),
            cwd: Some(repo_dir.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let session_id = started.session.as_ref().unwrap().session_id.clone();

    let paths = AppPaths {
        home: tmp.path().join("home"),
    };
    summary::save_api_key(&paths, "anthropic", "sk-ant-test-key").unwrap();

    let event = summary::generate_and_emit(&rt, &paths, Some(&session_id), SummaryScope::Session)
        .await
        .unwrap();
    match &event.body {
        EventBody::SummaryGenerated(p) => {
            assert_eq!(p.scope, SummaryScope::Session);
            assert_eq!(p.provider, "anthropic");
            assert_eq!(p.model, "claude-opus-5-6");
            assert_eq!(p.text, "Implemented login handler and tests.");
            assert!(!p.summary_id.is_nil());
        }
        other => panic!("unexpected event body: {other:?}"),
    }
    assert_eq!(event.event_type(), EventType::SummaryGenerated);
    assert_eq!(event.source, EventSource::AiSummary);
    assert_eq!(event.session_id.as_deref(), Some(session_id.as_str()));
    let repo = store.list_repositories(false).unwrap().remove(0);
    assert_eq!(
        event.repository_id.as_deref(),
        Some(repo.repository_id.as_str())
    );

    // The event is in the outbox and passes protocol validation.
    assert!(event.validate().is_ok());
    let queued = store
        .pending_batch(10_000)
        .unwrap()
        .iter()
        .any(|r| r.event_type == "summary.generated");
    assert!(queued, "summary.generated should be queued in the outbox");

    // The SDK request used the user's key, default model, low effort and the
    // server-side refusal fallback, and included only relative metadata.
    let captured = capture.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let req = &captured[0];
    assert_eq!(req.path, "/v1/messages");
    assert_eq!(
        header_str(req, "authorization"),
        Some("Bearer sk-ant-test-key")
    );
    assert_eq!(req.body["model"], "claude-opus-5-6");
    assert_eq!(req.body["fallbacks"], "default");
    assert_eq!(req.body["output_config"]["effort"], "low");
    let text = req.body.to_string();
    assert!(text.contains("Implement login flow"), "{text}");
    assert!(text.contains("alpha"), "{text}");
    assert!(
        !text.contains(repo_dir.to_str().unwrap()),
        "absolute paths must not be sent to the model: {text}"
    );
    assert!(
        !text.contains("sk-ant-test-key"),
        "key must not be in the body"
    );
}

#[tokio::test]
async fn openai_compatible_summary_scrubs_output() {
    let (base, capture) = start_mock(post(openai_chat)).await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        home: tmp.path().join("home"),
    };
    summary::save_api_key(&paths, "openai", "sk-openai-test").unwrap();
    let mut config = AppConfig::default();
    config.ai.provider = "openai".into();
    config.ai.api_base_url = Some(format!("{base}/v1"));
    config.ai.enabled = true;
    config.ai.max_summary_chars = 60;
    let key = summary::load_api_key(&paths, "openai").unwrap().unwrap();
    assert_eq!(summary::api_key_source(&paths, "openai"), "file");

    let input = SummaryInput {
        scope: SummaryScope::Session,
        repository_id: Some("repo_1".into()),
        repository_name: Some("alpha".into()),
        workspace_id: None,
        session_id: None,
        objective: Some("Ship the API".into()),
        current_step: None,
        latest_summary: None,
        status: "completed".into(),
        blockers: vec![],
        branch: Some("main".into()),
        changed_files: vec!["src/lib.rs".into()],
        has_uncommitted_changes: false,
        test_summary: None,
        period_start: Utc::now(),
        period_end: Utc::now(),
    };
    let generated = summary::generate(&config.ai, &key, &input).await.unwrap();
    assert_eq!(generated.provider, "openai");
    assert_eq!(generated.model, "gpt-4o-mini");
    assert!(
        !generated.text.contains("sk-secret123") && !generated.text.contains("/Users/me"),
        "output must be scrubbed: {}",
        generated.text
    );
    assert!(generated.text.chars().count() <= 60);

    let captured = capture.lock().unwrap();
    let req = &captured[0];
    assert_eq!(req.path, "/v1/chat/completions");
    assert_eq!(
        header_str(req, "authorization"),
        Some("Bearer sk-openai-test")
    );
    assert_eq!(req.body["model"], "gpt-4o-mini");
    assert_eq!(req.body["messages"][0]["role"], "system");
    assert!(req.body["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("Ship the API"));
}

#[test]
fn prompt_filters_absolute_paths_and_scrubs_fields() {
    let input = SummaryInput {
        scope: SummaryScope::Session,
        repository_id: None,
        repository_name: Some("alpha".into()),
        workspace_id: None,
        session_id: None,
        objective: Some("Fix bug for alice@example.com with sk-abc123".into()),
        current_step: None,
        latest_summary: None,
        status: "active".into(),
        blockers: vec![],
        branch: Some("feat/x".into()),
        changed_files: vec!["src/main.rs".into()],
        has_uncommitted_changes: true,
        test_summary: None,
        period_start: Utc::now(),
        period_end: Utc::now(),
    };
    let (system, user) = summary::build_prompt(&input);
    assert!(system.contains("progress summaries"));
    assert!(user.contains("src/main.rs"));
    assert!(user.contains("Repository: alpha"));
    assert!(user.contains("Uncommitted changes: yes"));
    assert!(!user.contains("alice@example.com"), "{user}");
    assert!(!user.contains("sk-abc123"), "{user}");

    // API keys for unsupported providers are rejected.
    assert!(summary::save_api_key(
        &AppPaths {
            home: std::env::temp_dir().join("mypulse-nonexistent-home")
        },
        "gemini",
        "x"
    )
    .is_err());
}
