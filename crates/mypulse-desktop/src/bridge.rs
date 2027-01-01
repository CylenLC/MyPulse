//! Server bridge: authenticated HTTP requests and the SSE relay.
//!
//! All server traffic happens in Rust so the webview never holds the dashboard
//! token and the server does not need CORS for the desktop origin. SSE frames
//! are forwarded to the frontend as `mypulse://stream` events.

use std::sync::atomic::Ordering;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::settings::{self, DesktopSettings};
use crate::AppState;

/// Append a diagnostic line to `<data dir>/desktop.log` (no secrets).
pub fn log_diag(line: &str) {
    use std::io::Write;
    let dir = settings::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("desktop.log"))
    {
        let _ = writeln!(f, "[{stamp}] {line}");
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(12))
        .build()
        .unwrap_or_default()
}

fn auth(req: reqwest::RequestBuilder, token: Option<&str>) -> reqwest::RequestBuilder {
    match token {
        Some(token) if !token.is_empty() => req.bearer_auth(token),
        _ => req,
    }
}

fn status_error(status: reqwest::StatusCode, body: &str) -> String {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| status.canonical_reason().unwrap_or("error").to_string());
    format!("{} {}", status.as_u16(), message)
}

impl AppState {
    /// Current server URL and dashboard token, read fresh so settings edits
    /// take effect immediately.
    pub fn connection(&self) -> (String, Option<String>) {
        let url = settings::load_settings().server_url;
        (url, settings::read_dashboard_token())
    }
}

async fn get_json_at(base: &str, token: Option<&str>, path: &str) -> Result<Value, String> {
    let url = format!("{base}{path}");
    let resp = auth(client().get(&url), token)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("无法连接服务器: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(status_error(status, &text));
    }
    serde_json::from_str(&text).map_err(|e| format!("服务器响应无法解析: {e}"))
}

async fn get_json(state: &AppState, path: &str) -> Result<Value, String> {
    let (base, token) = state.connection();
    get_json_at(&base, token.as_deref(), path).await
}

/// Validate a candidate server URL + optional token without saving it.
#[tauri::command]
pub async fn server_probe(url: String, token: Option<String>) -> Result<Value, String> {
    let base = settings::normalize_server_url(&url)
        .ok_or_else(|| "服务器地址必须以 http:// 或 https:// 开头".to_string())?;
    let token = token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(settings::read_dashboard_token);
    let health = get_json_at(&base, None, "/healthz").await?;
    let auth_required = health
        .get("dashboard_auth_required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut me: Option<Value> = None;
    if let Ok(me_value) = get_json_at(&base, token.as_deref(), "/api/v1/mypulse/me").await {
        me = Some(me_value);
    }
    match get_json_at(&base, token.as_deref(), "/api/v1/mypulse/state").await {
        Ok(state) => Ok(json!({
            "ok": true,
            "url": base,
            "health": health,
            "auth_required": auth_required,
            "has_token": token.is_some(),
            "me": me,
            "state_ok": true,
            "members": state.get("members").map(|m| m.as_array().map(|a| a.len()).unwrap_or(0)).unwrap_or(0),
            "repositories": state.get("repositories").map(|m| m.as_array().map(|a| a.len()).unwrap_or(0)).unwrap_or(0),
            "cursor": state.get("cursor").cloned().unwrap_or(Value::Null),
        })),
        Err(err) if err.starts_with("401") || err.starts_with("403") => Ok(json!({
            "ok": false,
            "url": base,
            "auth_required": true,
            "has_token": token.is_some(),
            "me": me,
            "state_ok": false,
            "error": err,
        })),
        Err(err) => Err(err),
    }
}

/// Persist the server URL and, when provided, the dashboard token.
#[tauri::command]
pub async fn save_server(
    app: AppHandle,
    url: String,
    token: Option<String>,
    clear_token: Option<bool>,
) -> Result<Value, String> {
    let base = settings::normalize_server_url(&url)
        .ok_or_else(|| "服务器地址必须以 http:// 或 https:// 开头".to_string())?;
    let mut s = settings::load_settings();
    s.server_url = base.clone();
    settings::save_settings(&s).map_err(|e| e.to_string())?;
    if let Some(token) = token {
        let token = token.trim();
        if !token.is_empty() {
            settings::write_dashboard_token(Some(token)).map_err(|e| e.to_string())?;
        }
    }
    if clear_token.unwrap_or(false) {
        settings::write_dashboard_token(None).map_err(|e| e.to_string())?;
    }
    log_diag(&format!(
        "server config saved: {base} (token: {})",
        settings::read_dashboard_token().is_some()
    ));
    restart_stream(app).await?;
    Ok(
        json!({ "saved": true, "server_url": base, "has_token": settings::read_dashboard_token().is_some() }),
    )
}

#[tauri::command]
pub async fn server_health(state: State<'_, AppState>) -> Result<Value, String> {
    let (base, _) = state.connection();
    get_json_at(&base, None, "/healthz").await
}

#[tauri::command]
pub async fn server_state(state: State<'_, AppState>) -> Result<Value, String> {
    get_json(&state, "/api/v1/mypulse/state").await
}

#[tauri::command]
pub async fn server_me(state: State<'_, AppState>) -> Result<Value, String> {
    get_json(&state, "/api/v1/mypulse/me").await
}

#[tauri::command]
pub async fn server_activity(
    state: State<'_, AppState>,
    after: Option<i64>,
    limit: Option<u32>,
) -> Result<Value, String> {
    let limit = limit.unwrap_or(200).clamp(1, 500);
    let after = after.unwrap_or(0).max(0);
    get_json(
        &state,
        &format!("/api/v1/mypulse/activity?after={after}&limit={limit}"),
    )
    .await
}

/// Update non-secret desktop preferences (theme, material, notifications).
#[tauri::command]
pub async fn save_preferences(
    app: AppHandle,
    theme: Option<String>,
    glass_opacity: Option<f32>,
    material: Option<String>,
    notifications: Option<bool>,
    onboarding_complete: Option<bool>,
) -> Result<DesktopSettings, String> {
    let mut s = settings::load_settings();
    if let Some(theme) = theme {
        s.theme = theme;
    }
    if let Some(opacity) = glass_opacity {
        s.glass_opacity = opacity;
    }
    if let Some(material) = material {
        s.material = material;
    }
    if let Some(notifications) = notifications {
        s.notifications = notifications;
    }
    if let Some(done) = onboarding_complete {
        s.onboarding_complete = done;
    }
    let s = s.normalized();
    settings::save_settings(&s).map_err(|e| e.to_string())?;
    apply_material(app.clone(), s.material == "native")?;
    Ok(s)
}

/// Switch between the native macOS material and the opaque fallback. Also used
/// when Reduce Transparency is enabled in System Settings.
#[cfg(target_os = "macos")]
fn apply_liquid_glass_subdued(window: &tauri::WebviewWindow) {
    // Token Monitor macLiquidGlass.js sets NSGlassEffectView._subduedState = 1
    // on a focused key window: it drops the system brightening layer that washes
    // out dense figures on a white desktop while retaining the active shadow.
    use objc2::runtime::AnyObject;
    use objc2::{msg_send, sel};
    use objc2_foundation::NSArray;

    unsafe {
        let Ok(handle) = window.ns_window() else {
            return;
        };
        let ns_window = handle as *mut AnyObject;
        let content_view: *mut AnyObject = msg_send![ns_window, contentView];
        if content_view.is_null() {
            return;
        }
        let subviews: *mut NSArray<AnyObject> = msg_send![content_view, subviews];
        if subviews.is_null() {
            return;
        }
        fn find_and_subdue(view: &AnyObject, depth: usize) -> bool {
            if depth > 5 {
                return false;
            }
            let selector = sel!(_setSubduedState:);
            let cls = view.class();
            // window-vibrancy uses a tagged NSGlassEffectView subclass (KVO-notified
            // at runtime), so match by substring rather than exact class name.
            if cls
                .name()
                .to_str()
                .map(|n| n.contains("NSGlassEffectView"))
                .unwrap_or(false)
            {
                let responds: bool = unsafe { msg_send![view, respondsToSelector: selector] };
                if responds {
                    unsafe {
                        let _: () = msg_send![view, _setSubduedState: 1isize];
                    }
                    log_diag("liquid glass subdued state applied");
                } else {
                    log_diag("liquid glass view found, subdued selector unsupported");
                }
                return true;
            }
            let children: *mut NSArray<AnyObject> = unsafe { msg_send![view, subviews] };
            if children.is_null() {
                return false;
            }
            for i in 0..unsafe { (*children).count() } {
                let child: &AnyObject = &*unsafe { (*children).objectAtIndex(i) };
                if find_and_subdue(child, depth + 1) {
                    return true;
                }
            }
            false
        }
        if !find_and_subdue(&*content_view, 0) {
            let mut names = String::new();
            for i in 0..(*subviews).count() {
                let v: &AnyObject = &*(*subviews).objectAtIndex(i);
                names.push_str(v.class().name().to_str().unwrap_or("?"));
                names.push(',');
            }
            log_diag(&format!("NSGlassEffectView not found; subviews: {names}"));
        }
    }
}

#[tauri::command]
pub fn apply_material(app: AppHandle, native: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let window = app
            .get_webview_window("main")
            .ok_or_else(|| "主窗口不存在".to_string())?;
        if native {
            // macOS 26+: NSGlassEffectView Regular with black 20% tint, matching
            // Token Monitor macBackdrop='liquid-glass' + macGlassTint=20.
            // macOS 15 and below: Tauri falls back to HudWindow vibrancy.
            window
                .set_effects(tauri::utils::config::WindowEffectsConfig {
                    effects: vec![
                        tauri::utils::WindowEffect::LiquidGlassRegular,
                        tauri::utils::WindowEffect::HudWindow,
                    ],
                    state: Some(tauri::utils::WindowEffectState::Active),
                    radius: Some(14.0),
                    color: Some(tauri::utils::config::Color(0, 0, 0, 0x33)),
                    interactive: false,
                })
                .map_err(|e| format!("无法应用原生窗口材质: {e}"))?;
            // set_effects dispatches onto the main thread; wait for the glass
            // subview to be installed before setting the subdued state.
            let w = window.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                apply_liquid_glass_subdued(&w);
            });
        } else {
            window
                .set_effects(tauri::utils::config::WindowEffectsConfig {
                    effects: vec![],
                    state: None,
                    radius: None,
                    color: None,
                    interactive: false,
                })
                .map_err(|e| format!("无法关闭原生窗口材质: {e}"))?;
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (&app, native);
    }
    Ok(())
}

#[derive(Clone, serde::Serialize)]
struct StreamPayload {
    kind: &'static str,
    data: Value,
}

fn emit_stream(app: &AppHandle, gen: u64, kind: &'static str, data: Value) {
    let state = app.state::<AppState>();
    if state.stream_gen.load(Ordering::SeqCst) != gen {
        return;
    }
    let _ = app.emit("mypulse://stream", StreamPayload { kind, data });
}

/// (Re)start the SSE relay. Invalidates any previous relay task.
pub async fn restart_stream(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let gen = state.stream_gen.fetch_add(1, Ordering::SeqCst) + 1;
    emit_stream(&app, gen, "connection", json!({ "status": "connecting" }));
    tauri::async_runtime::spawn(run_stream(app, gen));
    Ok(())
}

#[tauri::command]
pub async fn stream_start(app: AppHandle) -> Result<(), String> {
    restart_stream(app).await
}

struct SseFrame {
    event: String,
    data: String,
    id: Option<String>,
}

fn parse_sse_blocks(buffer: &mut String) -> Vec<SseFrame> {
    let mut frames = Vec::new();
    loop {
        let sep = buffer
            .find("\n\n")
            .map(|i| (i, 2))
            .or_else(|| buffer.find("\r\n\r\n").map(|i| (i, 4)));
        let Some((idx, len)) = sep else { break };
        let block: String = buffer.drain(..idx + len).collect();
        let mut event = "message".to_string();
        let mut id = None;
        let mut data_lines: Vec<&str> = Vec::new();
        for line in block.lines() {
            let line = line.trim_end_matches('\r');
            if line.starts_with(':') || line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("event:") {
                event = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.trim_start_matches(' '));
            } else if let Some(rest) = line.strip_prefix("id:") {
                id = Some(rest.trim().to_string());
            }
        }
        if data_lines.is_empty() {
            continue;
        }
        frames.push(SseFrame {
            event,
            data: data_lines.join("\n"),
            id,
        });
    }
    frames
}

async fn run_stream(app: AppHandle, gen: u64) {
    let mut last_id: Option<String> = None;
    let mut backoff_ms: u64 = 800;
    let sse_client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .build()
        .unwrap_or_default();
    loop {
        {
            let state = app.state::<AppState>();
            if state.stream_gen.load(Ordering::SeqCst) != gen {
                break;
            }
        }
        let (base, token) = app.state::<AppState>().connection();
        let mut url = format!("{base}/api/v1/mypulse/stream");
        if let Some(id) = &last_id {
            url.push_str(&format!("?since={}", id));
        }
        let result = relay_once(&app, &sse_client, gen, &url, token.as_deref(), &mut last_id).await;
        {
            let state = app.state::<AppState>();
            if state.stream_gen.load(Ordering::SeqCst) != gen {
                break;
            }
        }
        match result {
            Ok(()) => {
                backoff_ms = 800;
                emit_stream(&app, gen, "connection", json!({ "status": "reconnecting" }));
            }
            Err(err) => {
                emit_stream(
                    &app,
                    gen,
                    "connection",
                    json!({ "status": "down", "error": err }),
                );
            }
        }
        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        backoff_ms = (backoff_ms * 2).min(8000);
    }
}

async fn relay_once(
    app: &AppHandle,
    client: &reqwest::Client,
    gen: u64,
    url: &str,
    token: Option<&str>,
    last_id: &mut Option<String>,
) -> Result<(), String> {
    let resp = auth(client.get(url), token)
        .header("Accept", "text/event-stream")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(status_error(status, &body));
    }
    emit_stream(app, gen, "connection", json!({ "status": "live" }));
    log_diag(&format!("sse relay connected (generation {gen})"));
    let mut stream = resp.bytes_stream();
    let mut buffer = String::new();
    let mut frames_seen: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        if buffer.len() > 8 * 1024 * 1024 {
            buffer.clear();
        }
        for frame in parse_sse_blocks(&mut buffer) {
            if let Some(id) = &frame.id {
                *last_id = Some(id.clone());
            }
            let parsed: Value = match serde_json::from_str(&frame.data) {
                Ok(v) => v,
                Err(_) => continue,
            };
            match frame.event.as_str() {
                "state" => emit_stream(app, gen, "state", parsed),
                "update" => emit_stream(app, gen, "update", parsed),
                _ => {}
            }
            frames_seen += 1;
        }
    }
    log_diag(&format!("sse relay ended after {frames_seen} frames"));
    Ok(())
}
