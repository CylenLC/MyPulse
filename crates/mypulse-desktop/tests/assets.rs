//! Guards for bundled desktop assets and the shared web/desktop module.

#[test]
fn shared_client_copy_is_in_sync() {
    let canonical = include_str!("../../../web/shared/mypulse-shared.js");
    let bundled = include_str!("../ui/shared/mypulse-shared.js");
    assert_eq!(
        canonical, bundled,
        "ui/shared/mypulse-shared.js drifted from web/shared; run scripts/sync-shared-ui.sh"
    );
}

#[test]
fn desktop_shell_has_no_inline_scripts_or_remote_code() {
    let html = include_str!("../ui/index.html");
    assert!(html.contains("shared/mypulse-shared.js"));
    assert!(html.contains("js/app.js"));
    assert!(
        !html.contains("<script>"),
        "inline scripts are blocked by CSP"
    );
    assert!(
        !html.contains("http://") && !html.contains("https://"),
        "no remote script/style origins in the shell"
    );
}

#[test]
fn tauri_config_keeps_native_material_and_minimal_surface() {
    let conf = include_str!("../tauri.conf.json");
    assert!(
        conf.contains("\"hudWindow\""),
        "native macOS HUD material must stay configured"
    );
    assert!(conf.contains("\"titleBarStyle\": \"Overlay\""));
    assert!(conf.contains("\"transparent\": true"));
    assert!(conf.contains("\"withGlobalTauri\": true"));
    let cap = include_str!("../capabilities/default.json");
    assert!(cap.contains("core:default"));
    assert!(cap.contains("core:window:allow-start-dragging"));
    assert!(cap.contains("notification:default"));
    assert!(
        !cap.contains("shell:") && !cap.contains("fs:"),
        "no shell or filesystem permissions"
    );
}

#[test]
fn desktop_live_flow_assets_match_shared_source() {
    const BEGIN: &str = "/* BEGIN shared live-flow (synced by scripts/sync_live_flow.py) */";
    const END: &str = "/* END shared live-flow */";
    assert_eq!(
        include_str!("../ui/js/flow-graph.js"),
        include_str!("../../../shared/live-flow/flow-graph.js"),
        "desktop flow-graph.js drifted from shared source; run scripts/sync_live_flow.py"
    );
    assert_eq!(
        include_str!("../ui/css/tokens.css"),
        include_str!("../../../shared/live-flow/tokens.css"),
        "desktop tokens.css drifted from shared source"
    );
    assert_eq!(
        include_str!("../ui/vendor/topology-beams.js"),
        include_str!("../../../shared/live-flow/vendor/topology-beams.js"),
        "desktop topology-beams.js drifted from shared source"
    );
    let css = include_str!("../../../shared/live-flow/flow-graph.css");
    let want_block = format!("{BEGIN}\n{}\n{END}", css.trim());
    let app_css = include_str!("../ui/css/app.css");
    assert_eq!(app_css.matches(BEGIN).count(), 1);
    assert_eq!(app_css.matches(END).count(), 1);
    let s = app_css.find(BEGIN).unwrap();
    let e = app_css.find(END).unwrap() + END.len();
    assert_eq!(
        &app_css[s..e],
        want_block,
        "desktop app.css flow block drifted"
    );
    let outside = format!("{}\n{}", &app_css[..s], &app_css[e..]);
    for line in outside.lines() {
        let sel = line.trim_start();
        assert!(
            !sel.starts_with(".fg-"),
            "orphan .fg-* selector outside shared markers: {sel}"
        );
    }
}
