//! End-to-end test for `mypulse login` browser (GitHub OAuth) sign-in against
//! a real server and a mock GitHub API.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use mypulse_core::config::AppConfig;
use mypulse_server::config::ServerConfig;
use reqwest::StatusCode;
use serde_json::{json, Value};
use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mypulse")
}

async fn mock_github_token(
    axum::extract::Form(form): axum::extract::Form<std::collections::HashMap<String, String>>,
) -> (StatusCode, axum::Json<Value>) {
    if form.get("code").map(String::as_str) == Some("good-code")
        && form.get("client_id").map(String::as_str) == Some("cid")
        && form.get("client_secret").map(String::as_str) == Some("csecret")
    {
        (
            StatusCode::OK,
            axum::Json(json!({"access_token": "gho_test_token", "token_type": "bearer"})),
        )
    } else {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "bad_verification_code"})),
        )
    }
}

async fn mock_github_user(headers: axum::http::HeaderMap) -> (StatusCode, axum::Json<Value>) {
    if headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        == Some("Bearer gho_test_token")
    {
        (
            StatusCode::OK,
            axum::Json(json!({"login": "octocat", "name": "Octo Cat", "avatar_url": null})),
        )
    } else {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"message": "Bad credentials"})),
        )
    }
}

async fn start_mock_github() -> String {
    let app = axum::Router::new()
        .route(
            "/login/oauth/access_token",
            axum::routing::post(mock_github_token),
        )
        .route("/user", axum::routing::get(mock_github_user));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn query_value(url: &str, name: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == name {
            return Some(v.to_string());
        }
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_browser_login_registers_device() {
    let mock = start_mock_github().await;
    let tmp = TempDir::new().unwrap();
    let config = ServerConfig {
        bind: "127.0.0.1:0".to_string(),
        db_path: tmp.path().join("server.db"),
        admin_token: Some("admin".into()),
        github_client_id: Some("cid".into()),
        github_client_secret: Some("csecret".into()),
        github_oauth_authorize_url: format!("{mock}/login/oauth/authorize"),
        github_oauth_token_url: format!("{mock}/login/oauth/access_token"),
        github_oauth_user_url: format!("{mock}/user"),
        ..ServerConfig::default()
    };
    let server = mypulse_server::start(config).await.unwrap();
    let base = server.base_url();

    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut app_cfg = AppConfig::default();
    app_cfg.server.url = base.clone();
    app_cfg.save(&home.join("config.toml")).unwrap();

    let mut child = Command::new(bin())
        .arg("--home")
        .arg(&home)
        .args(["login", "--server", &base, "--no-browser"])
        .env("MYPULSE_CREDENTIAL_BACKEND", "file")
        .env_remove("MYPULSE_ENROLLMENT_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mypulse login");

    // Read the printed sign-in URL while the CLI waits on its loopback listener.
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        // Keep draining stdout after the URL is found so the CLI never hits a
        // broken pipe when it prints the final success message.
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let start_url = tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut found = None;
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(line) if line.contains("/auth/github/start?redirect_uri=") => {
                    found = Some(line.trim().to_string());
                    break;
                }
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        found.expect("CLI should print the GitHub sign-in URL")
    })
    .await
    .unwrap();

    // Simulate GitHub + browser: start -> authorize redirect -> server
    // callback -> loopback CLI callback.
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let start = http.get(&start_url).send().await.unwrap();
    assert!(start.status().is_redirection(), "{}", start.status());
    let authorize = start.headers()["location"].to_str().unwrap().to_string();
    assert!(
        authorize.starts_with(&format!("{mock}/login/oauth/authorize?")),
        "{authorize}"
    );
    let state = query_value(&authorize, "state").expect("state");

    let cb = http
        .get(format!(
            "{base}/auth/github/callback?code=good-code&state={state}"
        ))
        .send()
        .await
        .unwrap();
    assert!(cb.status().is_redirection(), "{}", cb.status());
    let loopback = cb.headers()["location"].to_str().unwrap().to_string();
    assert!(loopback.starts_with("http://127.0.0.1:"), "{loopback}");
    let page = reqwest::get(&loopback).await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);

    let status = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::task::spawn_blocking(move || child.wait().unwrap())
            .await
            .unwrap()
    })
    .await
    .expect("mypulse login should finish after the loopback callback");
    assert!(status.success(), "mypulse login failed: {status}");

    let raw = std::fs::read_to_string(home.join("credentials.json"))
        .expect("credentials stored with file backend");
    let creds: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(creds["member"]["github_login"], "octocat");
    assert_eq!(creds["member"]["name"], "Octo Cat");
    assert_eq!(creds["server_url"], base.as_str());
    assert!(creds["access_token"].as_str().unwrap().starts_with("mpd_"));

    server.shutdown().await;
}
