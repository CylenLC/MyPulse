//! MyPulse Desktop — Tauri 2 native macOS client.

mod agent;
mod bridge;
mod settings;
mod tray;

use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_notification::NotificationExt;

pub struct AppState {
    /// Generation counter for the SSE relay; bumping it cancels older relays.
    pub stream_gen: AtomicU64,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            stream_gen: AtomicU64::new(0),
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

#[tauri::command]
async fn bootstrap(_app: AppHandle, state: State<'_, AppState>) -> Result<Value, String> {
    let prefs = settings::load_settings();
    let agent = agent::snapshot().await;
    Ok(json!({
        "settings": prefs,
        "agent": agent,
        "server": {
            "url": prefs.server_url,
            "has_dashboard_token": settings::read_dashboard_token().is_some(),
        },
        "desktop": {
            "version": env!("CARGO_PKG_VERSION"),
            "platform": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "autostart": agent::desktop_autostart_get(),
            "data_dir": settings::data_dir().to_string_lossy(),
        },
        "stream_generation": state.stream_gen.load(Ordering::SeqCst),
    }))
}

#[tauri::command]
async fn agent_status() -> Value {
    agent::snapshot().await
}

#[tauri::command]
async fn agent_start() -> Result<Value, String> {
    agent::start().await
}

#[tauri::command]
async fn agent_stop() -> Result<Value, String> {
    agent::stop().await
}

#[tauri::command]
async fn agent_restart() -> Result<Value, String> {
    agent::restart().await
}

#[tauri::command]
async fn agent_pause() -> Result<Value, String> {
    agent::set_paused(true).await
}

#[tauri::command]
async fn agent_resume() -> Result<Value, String> {
    agent::set_paused(false).await
}

#[tauri::command]
async fn agent_doctor() -> Result<Value, String> {
    agent::doctor().await
}

#[tauri::command]
async fn agent_save_discovery(roots: Vec<String>, exclude: Vec<String>) -> Result<Value, String> {
    agent::save_discovery(roots, exclude).await
}

#[tauri::command]
async fn agent_pick_directory() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(agent::pick_directory)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn agent_set_autostart(enabled: bool) -> Result<Value, String> {
    let paths = mypulse_core::config::AppPaths::resolve().map_err(|e| e.to_string())?;
    let installed =
        tauri::async_runtime::spawn_blocking(move || agent::agent_autostart_set(&paths, enabled))
            .await
            .map_err(|e| e.to_string())??;
    Ok(json!({ "enabled": installed }))
}

#[tauri::command]
fn desktop_set_autostart(enabled: bool) -> Result<Value, String> {
    let enabled = agent::desktop_autostart_set(enabled)?;
    Ok(json!({ "enabled": enabled }))
}

#[tauri::command]
async fn agent_logs(lines: Option<usize>) -> Result<String, String> {
    let lines = lines.unwrap_or(80).clamp(10, 400);
    let snapshot = agent::snapshot().await;
    let tail = snapshot
        .get("log_tail")
        .and_then(Value::as_str)
        .unwrap_or("");
    let collected: Vec<&str> = tail.lines().collect();
    let start = collected.len().saturating_sub(lines);
    Ok(collected[start..].join("\n"))
}

#[tauri::command]
fn notify(app: AppHandle, title: String, body: String) -> Result<(), String> {
    if !settings::load_settings().notifications {
        return Ok(());
    }
    let title: String = title.chars().take(80).collect();
    let body: String = body.chars().take(240).collect();
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|e| e.to_string())
}

/// Diagnostics sink for the local webview (no secrets; capped length).
#[tauri::command]
fn report_client(message: String) {
    let text: String = message.chars().take(240).collect();
    bridge::log_diag(&format!("client: {text}"));
}

#[tauri::command]
fn show_window(app: AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗口不存在".to_string())?;
    window.show().map_err(|e| e.to_string())?;
    let _ = window.unminimize();
    let _ = window.set_focus();
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            agent_status,
            agent_start,
            agent_stop,
            agent_restart,
            agent_pause,
            agent_resume,
            agent_doctor,
            agent_save_discovery,
            agent_pick_directory,
            agent_set_autostart,
            desktop_set_autostart,
            agent_logs,
            notify,
            report_client,
            show_window,
            bridge::server_probe,
            bridge::save_server,
            bridge::server_health,
            bridge::server_state,
            bridge::server_me,
            bridge::server_activity,
            bridge::save_preferences,
            bridge::apply_material,
            bridge::stream_start,
            tray::tray_refresh,
        ])
        .setup(|app| {
            tray::setup(app.handle())?;

            if let Some(window) = app.get_webview_window("main") {
                let handle = app.handle().clone();
                let w = window.clone();
                window.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        // Closing the window keeps the app and the agent alive in
                        // the menu bar; quitting happens from the tray menu.
                        api.prevent_close();
                        let _ = w.hide();
                        let _ = handle.emit("mypulse://window-hidden", ());
                    }
                });
                // The window starts hidden to avoid a transparent flash; the
                // frontend reveals it on first paint and this timer is a fallback.
                let fallback = window.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    let _ = fallback.show();
                });
            }

            let handle = app.handle().clone();
            bridge::log_diag("desktop started");
            tauri::async_runtime::spawn(async move {
                let _ = bridge::restart_stream(handle.clone()).await;
                // Small startup notification for connection problems is handled by
                // the frontend after it observes real state; nothing is faked here.
                let _ = handle.emit("mypulse://ready", ());
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building MyPulse Desktop")
        .run(|app_handle, event| {
            if let RunEvent::Reopen {
                has_visible_windows,
                ..
            } = event
            {
                if !has_visible_windows {
                    if let Some(window) = app_handle.get_webview_window("main") {
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                }
            }
        });
}
