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
