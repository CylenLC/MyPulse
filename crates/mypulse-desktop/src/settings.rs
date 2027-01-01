//! Desktop-local preferences and secret storage.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use mypulse_core::config::{restrict_dir, restrict_file};

const KEYCHAIN_SERVICE: &str = "dev.mypulse.desktop";
const KEYCHAIN_ACCOUNT: &str = "dashboard-token";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopSettings {
    /// Dashboard server base URL (e.g. `http://127.0.0.1:8787`).
    pub server_url: String,
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// Tint opacity layered over the native macOS material (0.15–0.75).
    pub glass_opacity: f32,
    /// `native` (window material) or `solid` (opaque fallback).
    pub material: String,
    /// Whether desktop notifications are enabled.
    pub notifications: bool,
    /// Onboarding completed at least once.
    pub onboarding_complete: bool,
    /// Launch the desktop client at login.
    pub launch_at_login: bool,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            server_url: String::new(),
            theme: "system".to_string(),
            glass_opacity: 0.38,
            material: "native".to_string(),
            notifications: true,
            onboarding_complete: false,
            launch_at_login: false,
        }
    }
}

impl DesktopSettings {
    pub fn normalized(mut self) -> Self {
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".to_string();
        }
        if !matches!(self.material.as_str(), "native" | "solid") {
            self.material = "native".to_string();
        }
        if !self.glass_opacity.is_finite() {
            self.glass_opacity = 0.38;
        }
        self.glass_opacity = self.glass_opacity.clamp(0.15, 0.8);
        self.server_url = normalize_server_url(&self.server_url).unwrap_or_default();
        self
    }
}

/// Validate and normalize a server URL. Only http/https with a host are accepted.
pub fn normalize_server_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 300 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return None;
    }
    let rest = &trimmed[trimmed.find("://")? + 3..];
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.starts_with(':') || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    Some(trimmed.to_string())
}

pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("MYPULSE_DESKTOP_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("dev.mypulse.desktop")
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

fn token_file() -> PathBuf {
    data_dir().join("token")
}

pub fn load_settings() -> DesktopSettings {
    let path = settings_path();
    let mut settings = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DesktopSettings>(&raw).ok())
        .unwrap_or_default();
    // Infer the server URL from the local MyPulse CLI configuration on first run.
    if settings.server_url.is_empty() {
        if let Ok(paths) = mypulse_core::config::AppPaths::resolve() {
            if let Ok(cfg) = mypulse_core::config::AppConfig::load(&paths.config_file()) {
                if let Some(url) = normalize_server_url(&cfg.server.url) {
                    settings.server_url = url;
                }
            }
        }
    }
    if settings.server_url.is_empty() {
        settings.server_url = "http://127.0.0.1:8787".to_string();
    }
    settings.normalized()
}

pub fn save_settings(settings: &DesktopSettings) -> Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir).context("create desktop data directory")?;
    let _ = restrict_dir(&dir);
    let path = settings_path();
    let body = serde_json::to_string_pretty(settings)?;
    fs::write(&path, body).context("write desktop settings")?;
    let _ = restrict_file(&path);
    Ok(())
}

/// Read the dashboard token from the environment, the login keychain, or the
/// 0600 fallback file. The token never leaves the Rust side.
pub fn read_dashboard_token() -> Option<String> {
    if let Ok(token) = std::env::var("MYPULSE_DESKTOP_DASHBOARD_TOKEN") {
        let token = token.trim().to_string();
        if !token.is_empty() {
            return Some(token);
        }
    }
    if let Ok(out) = Command::new("security")
        .args([
            "find-generic-password",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            KEYCHAIN_ACCOUNT,
            "-w",
        ])
        .output()
    {
        if out.status.success() {
            let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    fs::read_to_string(token_file())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Store (or clear) the dashboard token. Uses the login keychain first and a
/// 0600 file in the app data directory as a fallback for environments without
/// an unlocked keychain.
pub fn write_dashboard_token(token: Option<&str>) -> Result<()> {
    let token = token.map(str::trim).filter(|t| !t.is_empty());
    let dir = data_dir();
    fs::create_dir_all(&dir).context("create desktop data directory")?;
    let _ = restrict_dir(&dir);
    match token {
        Some(value) => {
            let stored = Command::new("security")
                .args([
                    "add-generic-password",
                    "-U",
                    "-s",
                    KEYCHAIN_SERVICE,
                    "-a",
                    KEYCHAIN_ACCOUNT,
                    "-w",
                    value,
                ])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if stored {
                let _ = fs::remove_file(token_file());
            } else {
                let path = token_file();
                fs::write(&path, value).context("write token fallback")?;
                let _ = restrict_file(&path);
            }
        }
        None => {
            let _ = Command::new("security")
                .args([
                    "delete-generic-password",
                    "-s",
                    KEYCHAIN_SERVICE,
                    "-a",
                    KEYCHAIN_ACCOUNT,
                ])
                .output();
            let _ = fs::remove_file(token_file());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_url_validation() {
        assert_eq!(
            normalize_server_url(" http://127.0.0.1:8787/ "),
            Some("http://127.0.0.1:8787".to_string())
        );
        assert_eq!(
            normalize_server_url("https://pulse.example.com"),
            Some("https://pulse.example.com".to_string())
        );
        assert_eq!(normalize_server_url("file:///etc/passwd"), None);
        assert_eq!(normalize_server_url("javascript:alert(1)"), None);
        assert_eq!(normalize_server_url("http://"), None);
        assert_eq!(normalize_server_url("http://a b"), None);
    }

    #[test]
    fn settings_clamp_glass_opacity() {
        let s = DesktopSettings {
            glass_opacity: 9.0,
            theme: "neon".into(),
            ..Default::default()
        }
        .normalized();
        assert_eq!(s.glass_opacity, 0.8);
        assert_eq!(s.theme, "system");
    }
}
