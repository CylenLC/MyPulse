//! Local MyPulse Agent integration.
//!
//! The desktop client never embeds the agent: it talks to the existing Unix
//! socket IPC, reuses `mypulse-core` configuration/credential code, and spawns
//! the standalone `mypulse-daemon` process. Closing the desktop app therefore
//! never stops collection.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use mypulse_core::auth;
use mypulse_core::config::{AppConfig, AppPaths};
use mypulse_core::discovery::validate_scan_root;
use mypulse_core::ipc;
use mypulse_core::service;

const IPC_TIMEOUT: Duration = Duration::from_millis(1500);

fn paths() -> Result<AppPaths, String> {
    AppPaths::resolve().map_err(|e| format!("无法解析 MyPulse 目录: {e}"))
}

/// Remove ANSI SGR/CSI escape sequences so the settings log viewer stays readable.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn tail_file(path: &Path, max_bytes: u64) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max_bytes);
    let _ = file.seek(SeekFrom::Start(start));
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    strip_ansi(&String::from_utf8_lossy(&buf))
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Resolve the standalone daemon executable: explicit override, sibling of the
/// desktop binary, then PATH. Returns the program plus any leading arguments.
pub fn daemon_invocation() -> Result<(PathBuf, Vec<String>), String> {
    if let Ok(bin) = std::env::var("MYPULSE_DAEMON_BIN") {
        let path = PathBuf::from(bin);
        if path.is_file() {
            return Ok((path, vec![]));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("mypulse-daemon");
            if sibling.is_file() {
                return Ok((sibling, vec![]));
            }
        }
    }
    if let Some(path) = find_in_path("mypulse-daemon") {
        return Ok((path, vec![]));
    }
    if let Some(path) = find_in_path("mypulse") {
        return Ok((path, vec!["daemon".to_string()]));
    }
    Err("未找到 mypulse-daemon：请先构建或安装 MyPulse CLI（cargo build --release）".to_string())
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

async fn ping(paths: &AppPaths) -> bool {
    ipc::ipc_call(paths, "ping", Value::Null, IPC_TIMEOUT)
        .await
        .is_ok()
}

async fn wait_running(paths: &AppPaths, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if ping(paths).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    false
}

async fn wait_stopped(paths: &AppPaths, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if !ping(paths).await && !paths.pid_file().exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    !ping(paths).await
}

fn config_json(cfg: &AppConfig) -> Value {
    json!({
        "server_url": cfg.server.url,
        "device_name": cfg.device.name,
        "roots": cfg.discovery.roots.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
        "exclude": cfg.discovery.exclude,
        "auto_scan_home": cfg.discovery.auto_scan_home,
        "share_file_paths": cfg.privacy.share_file_paths,
        "share_objectives": cfg.privacy.share_objectives,
        "share_summaries": cfg.privacy.share_summaries,
        "default_visibility": cfg.sharing.default_visibility(),
        "max_depth": cfg.discovery.max_depth,
        "watch_debounce_seconds": cfg.watcher.debounce_seconds,
        "flush_window_seconds": cfg.sync.flush_window_seconds,
        "heartbeat_seconds": cfg.sync.heartbeat_seconds,
    })
}

/// Full local agent snapshot for the UI. Access tokens are never returned.
pub async fn snapshot() -> Value {
    let Ok(paths) = paths() else {
        return json!({
            "configured": false,
            "running": false,
            "home": null,
            "error": "无法解析 MyPulse 目录",
        });
    };
    let config = AppConfig::load(&paths.config_file()).ok();
    let credentials = auth::load_credentials(&paths).ok().flatten();
    let status = ipc::ipc_call(&paths, "status", Value::Null, IPC_TIMEOUT)
        .await
        .ok();
    let installed = service::installed_service_path(&paths).is_some();
    let daemon = daemon_invocation()
        .ok()
        .map(|(bin, _)| bin.to_string_lossy().to_string());
    let log_tail = tail_file(&paths.log_file(), 6000);
    json!({
        "configured": config.is_some(),
        "home": paths.home.to_string_lossy(),
        "config_path": paths.config_file().to_string_lossy(),
        "log_path": paths.log_file().to_string_lossy(),
        "db_path": paths.db_file().to_string_lossy(),
        "socket_path": paths.socket_file().to_string_lossy(),
        "running": status.is_some(),
        "paused": status.as_ref().and_then(|s| s.get("paused")).and_then(Value::as_bool).unwrap_or(false),
        "status": status,
        "config": config.as_ref().map(config_json),
        "credentials": credentials.as_ref().map(|c| json!({
            "present": true,
            "member": c.member,
            "device_id": c.device_id,
            "server_url": c.server_url,
            "registered_at": c.registered_at,
        })).unwrap_or_else(|| json!({"present": false})),
        "service_installed": installed,
        "daemon_binary": daemon,
        "log_tail": log_tail,
    })
}

pub async fn start() -> Result<Value, String> {
    let paths = paths()?;
    if ping(&paths).await {
        return Ok(snapshot().await);
    }
    let cfg = AppConfig::load(&paths.config_file())
        .map_err(|e| format!("本地 Agent 尚未初始化：请先运行 mypulse init / login（{e}）"))?;
    cfg.validate().map_err(|e| format!("配置校验失败: {e}"))?;
    paths
        .ensure_home()
        .map_err(|e| format!("创建 MyPulse 目录失败: {e}"))?;
    let (bin, base_args) = daemon_invocation()?;
    let log_path = paths.log_file();
    let mut parts = vec![shell_quote(&bin.to_string_lossy())];
    for arg in &base_args {
        parts.push(shell_quote(arg));
    }
    parts.push("--home".to_string());
    parts.push(shell_quote(&paths.home.to_string_lossy()));
    let script = format!(
        "nohup {} >> {} 2>&1 < /dev/null &",
        parts.join(" "),
        shell_quote(&log_path.to_string_lossy())
    );
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg(&script)
        .current_dir(&paths.home)
        .status()
        .map_err(|e| format!("启动 Agent 失败: {e}"))?;
    if !status.success() {
        return Err("启动 Agent 失败：shell 返回非零状态".to_string());
    }
    if wait_running(&paths, Duration::from_secs(15)).await {
        Ok(snapshot().await)
    } else {
        let tail = tail_file(&log_path, 1500);
        Err(format!("Agent 未在 15 秒内就绪。\n{tail}"))
    }
}

pub async fn stop() -> Result<Value, String> {
    let paths = paths()?;
    if !ping(&paths).await {
        return Ok(snapshot().await);
    }
    let _ = ipc::ipc_call(&paths, "shutdown", Value::Null, Duration::from_secs(3)).await;
    if wait_stopped(&paths, Duration::from_secs(6)).await {
        Ok(snapshot().await)
    } else {
        Err("Agent 未在预期时间内停止，请查看日志".to_string())
    }
}

pub async fn restart() -> Result<Value, String> {
    let _ = stop().await;
    start().await
}

pub async fn set_paused(paused: bool) -> Result<Value, String> {
    let paths = paths()?;
    let method = if paused { "pause" } else { "resume" };
    ipc::ipc_call(&paths, method, Value::Null, Duration::from_secs(3))
        .await
        .map_err(|e| format!("Agent 未运行或命令失败: {e}"))?;
    Ok(snapshot().await)
}

pub async fn doctor() -> Result<Value, String> {
    let paths = paths()?;
    ipc::ipc_call(&paths, "doctor", Value::Null, Duration::from_secs(8))
        .await
        .map_err(|e| format!("诊断失败: {e}"))
}

/// Save scan roots and exclusions to the shared MyPulse configuration.
pub async fn save_discovery(roots: Vec<String>, exclude: Vec<String>) -> Result<Value, String> {
    let paths = paths()?;
    let mut cfg =
        AppConfig::load(&paths.config_file()).map_err(|e| format!("读取配置失败: {e}"))?;
    let mut validated: Vec<PathBuf> = Vec::new();
    for raw in roots {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let expanded = if let Some(rest) = raw.strip_prefix("~/") {
            dirs::home_dir().unwrap_or_default().join(rest)
        } else {
            PathBuf::from(raw)
        };
        let canon = validate_scan_root(&expanded)?;
        if !validated.contains(&canon) {
            validated.push(canon);
        }
    }
    if validated.is_empty() {
        return Err("至少需要保留一个允许扫描的项目目录".to_string());
    }
    let mut clean_exclude: Vec<String> = Vec::new();
    for raw in exclude {
        let item = raw.trim().trim_matches('/').to_string();
        if item.is_empty() {
            continue;
        }
        if item.len() > 120 || item.contains('\0') {
            return Err(format!("忽略规则不合法: {item}"));
        }
        if !clean_exclude.contains(&item) {
            clean_exclude.push(item);
        }
    }
    cfg.discovery.roots = validated;
    cfg.discovery.exclude = clean_exclude;
    cfg.save(&paths.config_file())
        .map_err(|e| format!("保存配置失败: {e}"))?;
    let running = ping(&paths).await;
    Ok(json!({ "saved": true, "agent_running": running, "restart_required": running }))
}

/// Native folder picker through AppleScript (no extra plugin permission).
pub fn pick_directory() -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("osascript")
            .args([
                "-e",
                "POSIX path of (choose folder with prompt \"选择允许 MyPulse 扫描的项目目录\")",
            ])
            .output()
            .map_err(|e| format!("打开目录选择器失败: {e}"))?;
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Ok(if path.is_empty() { None } else { Some(path) });
        }
        Ok(None)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("当前平台暂不支持原生目录选择器，请手动输入路径".to_string())
    }
}

fn uid_string() -> Result<String, String> {
    let out = Command::new("id")
        .arg("-u")
        .output()
        .map_err(|e| format!("无法获取当前用户 uid: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Install or remove the agent's launchd user agent, pointing at the real
/// standalone daemon binary (not the desktop executable).
pub fn agent_autostart_set(paths: &AppPaths, enable: bool) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let plist = service::launchd_plist_path().map_err(|e| e.to_string())?;
        let domain = format!("gui/{}", uid_string()?);
        let label = service::LAUNCHD_LABEL;
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("{domain}/{label}")])
            .output();
        if enable {
            let (bin, args) = daemon_invocation()?;
            let mut command = vec![bin.to_string_lossy().to_string()];
            command.extend(args);
            paths.ensure_home().map_err(|e| e.to_string())?;
            if let Some(parent) = plist.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&plist, service::render_launchd_plist(paths, &command))
                .map_err(|e| format!("写入 launchd plist 失败: {e}"))?;
            let out = Command::new("launchctl")
                .args(["bootstrap", &domain, &plist.to_string_lossy()])
                .output()
                .map_err(|e| format!("launchctl bootstrap 失败: {e}"))?;
            if !out.status.success() {
                let fallback = Command::new("launchctl")
                    .args(["load", "-w", &plist.to_string_lossy()])
                    .output()
                    .map_err(|e| format!("launchctl load 失败: {e}"))?;
                if !fallback.status.success() {
                    return Err(format!(
                        "launchctl 注册失败: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
            }
        } else {
            let _ = fs::remove_file(&plist);
        }
        Ok(enable)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (paths, enable);
        Err("当前平台暂未支持桌面端开机自启管理".to_string())
    }
}

const DESKTOP_LABEL: &str = "dev.mypulse.desktop";

fn desktop_plist_path() -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or_else(|| "无法解析 HOME 目录".to_string())?;
    Ok(home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{DESKTOP_LABEL}.plist")))
}

pub fn desktop_autostart_get() -> bool {
    desktop_plist_path().map(|p| p.is_file()).unwrap_or(false)
}

/// Launch the desktop client at login with its own LaunchAgent.
pub fn desktop_autostart_set(enable: bool) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let plist = desktop_plist_path()?;
        let domain = format!("gui/{}", uid_string()?);
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("{domain}/{DESKTOP_LABEL}")])
            .output();
        if enable {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let exe_xml = exe
                .to_string_lossy()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            if let Some(parent) = plist.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let body = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\">\n<dict>\n\
                 \x20 <key>Label</key><string>{DESKTOP_LABEL}</string>\n\
                 \x20 <key>ProgramArguments</key><array><string>{exe_xml}</string></array>\n\
                 \x20 <key>RunAtLoad</key><true/>\n\
                 \x20 <key>ProcessType</key><string>Interactive</string>\n\
                 </dict>\n</plist>\n"
            );
            fs::write(&plist, body).map_err(|e| format!("写入 launchd plist 失败: {e}"))?;
            let out = Command::new("launchctl")
                .args(["bootstrap", &domain, &plist.to_string_lossy()])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                let _ = Command::new("launchctl")
                    .args(["load", "-w", &plist.to_string_lossy()])
                    .output();
            }
        } else {
            let _ = fs::remove_file(&plist);
        }
        Ok(enable)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = enable;
        Err("当前平台暂未支持桌面端开机自启管理".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::strip_ansi;

    #[test]
    fn strips_ansi_color_codes_from_daemon_logs() {
        let raw = "\u{1b}[2m2026-12-31 INFO\u{1b}[0m device state snapshot accepted\n\u{1b}[32mok\u{1b}[39m";
        assert_eq!(
            strip_ansi(raw),
            "2026-12-31 INFO device state snapshot accepted\nok"
        );
        assert_eq!(strip_ansi("plain text"), "plain text");
        assert_eq!(strip_ansi("\u{1b}[?25l"), "");
    }
}
