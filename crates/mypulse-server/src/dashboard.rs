//! Embedded Team Activity dashboard assets.

use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse, Response};

const INDEX_HTML: &str = include_str!("../static/index.html");
const APP_JS: &str = include_str!("../static/app.js");
const APP_CSS: &str = include_str!("../static/app.css");
const TOKENS_CSS: &str = include_str!("../static/tokens.css");
const FLOW_JS: &str = include_str!("../static/js/flow-graph.js");
const BEAMS_JS: &str = include_str!("../static/vendor/topology-beams.js");

fn security_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("Cache-Control", "no-store".parse().unwrap());
    headers.insert("X-Content-Type-Options", "nosniff".parse().unwrap());
    headers.insert("Referrer-Policy", "no-referrer".parse().unwrap());
    headers.insert(
        "Content-Security-Policy",
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data: https:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
            .parse()
            .unwrap(),
    );
    headers
}

pub async fn index() -> Response {
    (security_headers(), Html(INDEX_HTML)).into_response()
}

pub async fn script() -> Response {
    (
        security_headers(),
        [("Content-Type", "text/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

pub async fn style() -> Response {
    (
        security_headers(),
        [("Content-Type", "text/css; charset=utf-8")],
        APP_CSS,
    )
        .into_response()
}

pub async fn tokens() -> Response {
    (
        security_headers(),
        [("Content-Type", "text/css; charset=utf-8")],
        TOKENS_CSS,
    )
        .into_response()
}

pub async fn flow_script() -> Response {
    (
        security_headers(),
        [("Content-Type", "text/javascript; charset=utf-8")],
        FLOW_JS,
    )
        .into_response()
}

pub async fn beams_script() -> Response {
    (
        security_headers(),
        [("Content-Type", "text/javascript; charset=utf-8")],
        BEAMS_JS,
    )
        .into_response()
}
