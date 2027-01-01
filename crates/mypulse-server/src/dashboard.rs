//! Embedded Team Activity dashboard assets.

use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse, Response};

const INDEX_HTML: &str = include_str!("../static/index.html");
const APP_JS: &str = include_str!("../static/app.js");
const APP_CSS: &str = include_str!("../static/app.css");
const TOKENS_CSS: &str = include_str!("../static/tokens.css");
const FLOW_JS: &str = include_str!("../static/js/flow-graph.js");
const BEAMS_JS: &str = include_str!("../static/vendor/topology-beams.js");
/// Shared web/desktop client module (canonical copy lives in `web/shared/`).
const SHARED_JS: &str = include_str!("../../../web/shared/mypulse-shared.js");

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

/// `GET /dashboard/shared.js` — business logic, selectors and store shared with
/// the Tauri desktop client.
pub async fn shared_script() -> Response {
    (
        security_headers(),
        [("Content-Type", "text/javascript; charset=utf-8")],
        SHARED_JS,
    )
        .into_response()
}

#[cfg(test)]
mod shared_live_flow_tests {
    use super::{APP_CSS, BEAMS_JS, FLOW_JS, TOKENS_CSS};

    const BEGIN: &str = "/* BEGIN shared live-flow (synced by scripts/sync_live_flow.py) */";
    const END: &str = "/* END shared live-flow */";

    #[test]
    fn embedded_flow_assets_match_shared_sources() {
        assert_eq!(
            FLOW_JS,
            include_str!("../../../shared/live-flow/flow-graph.js"),
            "embedded flow-graph.js drifted from shared source; run scripts/sync_live_flow.py"
        );
        assert_eq!(
            BEAMS_JS,
            include_str!("../../../shared/live-flow/vendor/topology-beams.js"),
            "embedded topology-beams.js drifted from shared source"
        );
        assert_eq!(
            TOKENS_CSS,
            include_str!("../../../shared/live-flow/tokens.css"),
            "embedded tokens.css drifted from shared source"
        );
        let css = include_str!("../../../shared/live-flow/flow-graph.css");
        let want_block = format!("{BEGIN}\n{}\n{END}", css.trim());
        assert_eq!(APP_CSS.matches(BEGIN).count(), 1);
        assert_eq!(APP_CSS.matches(END).count(), 1);
        let s = APP_CSS.find(BEGIN).unwrap();
        let e = APP_CSS.find(END).unwrap() + END.len();
        assert_eq!(
            &APP_CSS[s..e],
            want_block,
            "embedded app.css flow block drifted"
        );
        let outside = format!("{}\n{}", &APP_CSS[..s], &APP_CSS[e..]);
        let mut outside_clean = String::new();
        let mut rest = outside.as_str();
        while let Some(s_idx) = rest.find("/*") {
            outside_clean.push_str(&rest[..s_idx]);
            match rest[s_idx..].find("*/") {
                Some(e_idx) => rest = &rest[s_idx + e_idx + 2..],
                None => {
                    rest = "";
                    break;
                }
            }
        }
        outside_clean.push_str(rest);
        for line in outside_clean.lines() {
            let sel = line.trim_start();
            assert!(
                !sel.starts_with(".fg-"),
                "unexpected bare .fg-* selector outside shared markers: {sel}"
            );
        }
    }
}
