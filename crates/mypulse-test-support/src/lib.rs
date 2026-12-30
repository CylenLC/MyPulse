//! Shared helpers for integration tests: a mock GitHub OAuth API and query
//! string parsing for redirect locations.

use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

pub async fn mock_github_token(
    axum::extract::Form(form): axum::extract::Form<std::collections::HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    if form.get("code").map(String::as_str) == Some("good-code")
        && form.get("client_id").map(String::as_str) == Some("cid")
        && form.get("client_secret").map(String::as_str) == Some("csecret")
    {
        (
            StatusCode::OK,
            Json(json!({"access_token": "gho_test_token", "token_type": "bearer"})),
        )
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "bad_verification_code"})),
        )
    }
}

pub async fn mock_github_user(headers: axum::http::HeaderMap) -> (StatusCode, Json<Value>) {
    let authorized = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        == Some("Bearer gho_test_token");
    if authorized {
        (
            StatusCode::OK,
            Json(json!({
                "login": "octocat",
                "name": "Octo Cat",
                "avatar_url": "https://example.com/octo.png",
                "email": "octo@example.com"
            })),
        )
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "Bad credentials"})),
        )
    }
}

/// Start a mock GitHub OAuth API server; returns its base URL.
pub async fn start_mock_github() -> String {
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

/// Extract a raw (not URL-decoded) query parameter value.
pub fn query_value(url: &str, name: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == name {
            return Some(v.to_string());
        }
    }
    None
}
