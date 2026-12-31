//! Menu-bar tray icon and status menu.

use serde::Deserialize;
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager};

use crate::agent;

#[derive(Debug, Clone, Deserialize)]
pub struct TrayStatus {
    #[serde(default)]
    pub agent_label: String,
    #[serde(default)]
    pub conn_label: String,
    #[serde(default)]
    pub project_label: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub paused: bool,
}

impl Default for TrayStatus {
    fn default() -> Self {
        Self {
            agent_label: "Agent · 检测中".into(),
            conn_label: "服务器 · 连接中".into(),
            project_label: "项目 · —".into(),
            running: false,
            paused: false,
        }
    }
}

fn build_menu(app: &AppHandle, status: &TrayStatus) -> tauri::Result<Menu<tauri::Wry>> {
    let header = MenuItemBuilder::with_id("hdr_agent", &status.agent_label)
        .enabled(false)
        .build(app)?;
    let conn = MenuItemBuilder::with_id("hdr_conn", &status.conn_label)
        .enabled(false)
        .build(app)?;
    let project = MenuItemBuilder::with_id("hdr_project", &status.project_label)
        .enabled(false)
        .build(app)?;
    let open = MenuItemBuilder::with_id("open", "打开 MyPulse")
        .accelerator("CmdOrCtrl+O")
        .build(app)?;
    let settings = MenuItemBuilder::with_id("settings", "设置…")
        .accelerator("CmdOrCtrl+,")
        .build(app)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit = MenuItemBuilder::with_id("quit", "退出 MyPulse")
        .accelerator("CmdOrCtrl+Q")
        .build(app)?;

    let mut menu = MenuBuilder::new(app)
        .item(&header)
        .item(&conn)
        .item(&project)
        .item(&sep1)
        .item(&open);

    if status.running {
        let pause_label = if status.paused {
            "恢复采集"
        } else {
            "暂停采集"
        };
        let toggle = if status.paused {
            MenuItemBuilder::with_id("resume", pause_label)
        } else {
            MenuItemBuilder::with_id("pause", pause_label)
        }
        .build(app)?;
        menu = menu.item(&toggle);
        let stop = MenuItemBuilder::with_id("stop", "停止 Agent").build(app)?;
        menu = menu.item(&stop);
    } else {
        let start = MenuItemBuilder::with_id("start", "启动 Agent").build(app)?;
        menu = menu.item(&start);
    }

    menu = menu.item(&sep2).item(&settings).item(&quit);
    menu.build()
}

fn show_main(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    let window = app.get_webview_window("main")?;
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    Some(window)
}

async fn act(app: AppHandle, id: &str) {
    let result: Result<serde_json::Value, String> = match id {
        "pause" => agent::set_paused(true).await,
        "resume" => agent::set_paused(false).await,
        "start" => agent::start().await,
        "stop" => agent::stop().await,
        _ => return,
    };
    let payload = match result {
        Ok(snapshot) => serde_json::json!({ "ok": true, "action": id, "snapshot": snapshot }),
        Err(error) => serde_json::json!({ "ok": false, "action": id, "error": error }),
    };
    let _ = app.emit("mypulse://agent-changed", payload);
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let menu = build_menu(app, &TrayStatus::default())?;
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    let builder = TrayIconBuilder::with_id("main-tray")
        .icon_templated(icon)
        .tooltip("MyPulse")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref().to_string();
            match id.as_str() {
                "open" => {
                    show_main(app);
                }
                "settings" => {
                    show_main(app);
                    let _ = app.emit("mypulse://navigate", "settings");
                }
                "quit" => {
                    app.exit(0);
                }
                "pause" | "resume" | "start" | "stop" => {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        act(handle, &id).await;
                    });
                }
                _ => {}
            }
        });
    builder.build(app)?;
    Ok(())
}

#[tauri::command]
pub fn tray_refresh(app: AppHandle, status: TrayStatus) -> Result<(), String> {
    let Some(tray) = app.tray_by_id("main-tray") else {
        return Ok(());
    };
    let menu = build_menu(&app, &status).map_err(|e| e.to_string())?;
    tray.set_menu(Some(menu)).map_err(|e| e.to_string())?;
    let tooltip = format!(
        "MyPulse · {}\n{}\n{}",
        status.agent_label, status.conn_label, status.project_label
    );
    let _ = tray.set_tooltip(Some(&tooltip));
    Ok(())
}
