//! Device authentication and OS-native credential storage.
//!
//! Credentials (device token + identity) are stored as one JSON blob in the
//! macOS Keychain (`security`), the freedesktop Secret Service (`secret-tool`)
//! on Linux, or a 0600 file as a fallback (also used by tests via
//! `MYPULSE_CREDENTIAL_BACKEND=file`). Credentials never appear in config,
//! logs or error messages.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use mypulse_protocol::api::{RegisterDeviceRequest, RegisterDeviceResponse};
use mypulse_protocol::models::MemberView;
use serde::{Deserialize, Serialize};

use crate::config::{restrict_file, AppConfig, AppPaths, AGENT_VERSION};

const KEYCHAIN_SERVICE: &str = "dev.mypulse.credentials";
const KEYCHAIN_ACCOUNT: &str = "mypulse";
const SECRET_TOOL_SERVICE: &str = "mypulse";
const SECRET_TOOL_USER: &str = "mypulse";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Credentials {
    pub server_url: String,
    pub device_id: String,
    pub access_token: String,
    pub member: MemberView,
    pub registered_at: DateTime<Utc>,
}

impl Credentials {
    /// Redacted debug form: never expose the access token.
    pub fn redacted(&self) -> serde_json::Value {
        serde_json::json!({
            "server_url": self.server_url,
            "device_id": self.device_id,
            "member": self.member,
            "registered_at": self.registered_at,
            "access_token": "[stored in credential backend]",
        })
    }
}

pub trait CredentialBackend: Send {
    fn name(&self) -> &'static str;
    fn load(&self) -> Result<Option<String>>;
    fn save(&self, secret: &str) -> Result<()>;
    fn delete(&self) -> Result<()>;
}

// ---------------------------------------------------------------------------
// macOS Keychain
// ---------------------------------------------------------------------------

pub struct KeychainBackend;

impl CredentialBackend for KeychainBackend {
    fn name(&self) -> &'static str {
        "macos-keychain"
    }

    fn load(&self) -> Result<Option<String>> {
        let out = Command::new("security")
            .args([
                "find-generic-password",
                "-a",
                KEYCHAIN_ACCOUNT,
                "-s",
                KEYCHAIN_SERVICE,
                "-w",
            ])
            .output()
            .context("run `security` (macOS Keychain)")?;
        if !out.status.success() {
            return Ok(None);
        }
        let secret = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if secret.is_empty() {
            Ok(None)
        } else {
            Ok(Some(secret))
        }
    }

    fn save(&self, secret: &str) -> Result<()> {
        let status = Command::new("security")
            .args([
                "add-generic-password",
                "-U",
                "-a",
                KEYCHAIN_ACCOUNT,
                "-s",
                KEYCHAIN_SERVICE,
                "-l",
                "MyPulse device credentials",
                "-w",
                secret,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("run `security` (macOS Keychain)")?;
        if !status.success() {
            bail!("macOS Keychain rejected credential storage (exit {status})");
        }
        Ok(())
    }

    fn delete(&self) -> Result<()> {
        let _ = Command::new("security")
            .args([
                "delete-generic-password",
                "-a",
                KEYCHAIN_ACCOUNT,
                "-s",
                KEYCHAIN_SERVICE,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Linux Secret Service
// ---------------------------------------------------------------------------

pub struct SecretToolBackend;

impl CredentialBackend for SecretToolBackend {
    fn name(&self) -> &'static str {
        "linux-secret-service"
    }

    fn load(&self) -> Result<Option<String>> {
        let out = Command::new("secret-tool")
            .args([
                "lookup",
                "service",
                SECRET_TOOL_SERVICE,
                "username",
                SECRET_TOOL_USER,
            ])
            .output()
            .context("run `secret-tool`")?;
        if !out.status.success() {
            return Ok(None);
        }
        let secret = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if secret.is_empty() {
            Ok(None)
        } else {
            Ok(Some(secret))
        }
    }

    fn save(&self, secret: &str) -> Result<()> {
        use std::io::Write;
        let mut child = Command::new("secret-tool")
            .args([
                "store",
                "--label=MyPulse device credentials",
                "service",
                SECRET_TOOL_SERVICE,
                "username",
                SECRET_TOOL_USER,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("run `secret-tool`")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(secret.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            bail!("secret-tool failed to store credentials (exit {status})");
        }
        Ok(())
    }

    fn delete(&self) -> Result<()> {
        let _ = Command::new("secret-tool")
            .args([
                "clear",
                "service",
                SECRET_TOOL_SERVICE,
                "username",
                SECRET_TOOL_USER,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// File fallback
// ---------------------------------------------------------------------------

pub struct FileBackend {
    path: std::path::PathBuf,
}

impl FileBackend {
    pub fn new(home: &AppPaths) -> Self {
        FileBackend {
            path: home.credentials_file(),
        }
    }
}

impl CredentialBackend for FileBackend {
    fn name(&self) -> &'static str {
        "file-0600"
    }

    fn load(&self) -> Result<Option<String>> {
        match std::fs::read_to_string(&self.path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(anyhow!("read credentials file: {e}")),
        }
    }

    fn save(&self, secret: &str) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
            crate::config::restrict_dir(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, secret)?;
        restrict_file(&tmp)?;
        std::fs::rename(&tmp, &self.path)?;
        restrict_file(&self.path)?;
        Ok(())
    }

    fn delete(&self) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(anyhow!("delete credentials file: {e}")),
        }
    }
}

fn command_exists(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        let p = dir.join(name);
        p.is_file()
    })
}

/// Choose the credential backend for this platform/environment.
pub fn select_backend(home: &AppPaths) -> Box<dyn CredentialBackend> {
    let choice = std::env::var("MYPULSE_CREDENTIAL_BACKEND")
        .unwrap_or_default()
        .to_ascii_lowercase();
    match choice.as_str() {
        "file" => return Box::new(FileBackend::new(home)),
        "keychain" => return Box::new(KeychainBackend),
        "secret-tool" | "secret-service" => return Box::new(SecretToolBackend),
        _ => {}
    }
    #[cfg(target_os = "macos")]
    {
        if command_exists("security") {
            return Box::new(KeychainBackend);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if command_exists("secret-tool") {
            return Box::new(SecretToolBackend);
        }
    }
    Box::new(FileBackend::new(home))
}

fn parse_credentials(raw: &str) -> Result<Credentials> {
    serde_json::from_str::<Credentials>(raw).context("stored credentials are malformed")
}

/// Load credentials from the native backend, falling back to the 0600 file.
pub fn load_credentials(home: &AppPaths) -> Result<Option<Credentials>> {
    let backend = select_backend(home);
    match backend.load() {
        Ok(Some(raw)) => return Ok(Some(parse_credentials(&raw)?)),
        Ok(None) => {}
        Err(e) => tracing::debug!("credential backend {} unavailable: {e}", backend.name()),
    }
    let file = FileBackend::new(home);
    match file.load() {
        Ok(Some(raw)) => Ok(Some(parse_credentials(&raw)?)),
        Ok(None) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Save credentials, returning the backend that actually stored them.
pub fn store_credentials(home: &AppPaths, creds: &Credentials) -> Result<String> {
    home.ensure_home()?;
    let raw = serde_json::to_string(creds)?;
    let backend = select_backend(home);
    match backend.save(&raw) {
        Ok(()) => Ok(backend.name().to_string()),
        Err(e) => {
            tracing::warn!(
                "credential backend {} failed ({e}); using 0600 file fallback",
                backend.name()
            );
            FileBackend::new(home).save(&raw)?;
            Ok("file-0600".to_string())
        }
    }
}

/// Delete credentials from every possible backend location.
pub fn delete_credentials(home: &AppPaths) -> Result<()> {
    let backend = select_backend(home);
    let _ = backend.delete();
    let _ = FileBackend::new(home).delete();
    Ok(())
}

pub fn http_client(config: &AppConfig) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(format!("mypulse/{AGENT_VERSION}"))
        .timeout(Duration::from_secs(
            config.sync.request_timeout_seconds.max(1),
        ))
        .build()
        .context("build HTTP client")
}

pub fn endpoint(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

fn error_snippet(text: &str) -> String {
    let t: String = text.chars().take(200).collect();
    // Never echo anything that looks like a bearer token or key.
    if t.contains("sk-") || t.contains("ghp_") || t.contains("Bearer ") {
        "[redacted]".to_string()
    } else {
        t
    }
}

/// Register this device with the server using a one-time enrollment token and
/// persist the returned device credential.
pub async fn login(
    home: &AppPaths,
    config: &AppConfig,
    enrollment_token: &str,
) -> Result<(Credentials, String)> {
    let client = http_client(config)?;
    let url = endpoint(&config.server.url, "/api/v1/mypulse/devices/register");
    // The device id is generated locally and persisted before login, so events
    // queued while offline already carry the id the server will authenticate.
    home.ensure_home().ok();
    let device_id = crate::storage::Store::open(&home.db_file())?.device_id()?;
    let body = RegisterDeviceRequest {
        device_id,
        device_name: config.device.name.clone(),
        os: crate::config::os_name().to_string(),
        arch: crate::config::arch_name().to_string(),
        agent_version: AGENT_VERSION.to_string(),
    };
    let resp = client
        .post(&url)
        .bearer_auth(enrollment_token)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("cannot reach MyPulse server at {}", config.server.url))?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        bail!(
            "enrollment token was rejected by the server (HTTP {})",
            status.as_u16()
        );
    }
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        bail!(
            "device registration failed (HTTP {}): {}",
            status.as_u16(),
            error_snippet(&text)
        );
    }
    let parsed: RegisterDeviceResponse =
        resp.json().await.context("parse registration response")?;
    let creds = Credentials {
        server_url: config.server.url.trim_end_matches('/').to_string(),
        device_id: parsed.device_id.to_string(),
        access_token: parsed.access_token,
        member: parsed.member,
        registered_at: Utc::now(),
    };
    let backend = store_credentials(home, &creds)?;
    Ok((creds, backend))
}

/// Revoke this device on the server (best effort) and delete local credentials.
pub async fn logout(home: &AppPaths, config: &AppConfig) -> Result<LogoutReport> {
    let existing = load_credentials(home)?;
    let mut server_revoked = false;
    let mut server_note = String::new();
    if let Some(creds) = &existing {
        let client = http_client(config)?;
        let url = endpoint(
            &creds.server_url,
            &format!("/api/v1/mypulse/devices/{}", creds.device_id),
        );
        match client
            .delete(&url)
            .bearer_auth(&creds.access_token)
            .send()
            .await
        {
            Ok(resp)
                if resp.status().is_success()
                    || resp.status() == reqwest::StatusCode::NOT_FOUND =>
            {
                server_revoked = resp.status().is_success();
                server_note = format!("HTTP {}", resp.status().as_u16());
            }
            Ok(resp) => {
                server_note = format!(
                    "HTTP {} (local credentials removed anyway)",
                    resp.status().as_u16()
                )
            }
            Err(e) => server_note = format!("server unreachable ({e}); local credentials removed"),
        }
    }
    delete_credentials(home)?;
    Ok(LogoutReport {
        had_credentials: existing.is_some(),
        server_revoked,
        server_note,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogoutReport {
    pub had_credentials: bool,
    pub server_revoked: bool,
    pub server_note: String,
}

/// Load credentials, falling back to opening the store to identify device id
/// when only local state is needed.
pub fn credentials_file_exists(home: &AppPaths) -> bool {
    Path::new(&home.credentials_file()).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_backend_roundtrip_and_permissions() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            home: tmp.path().join("home"),
        };
        std::env::set_var("MYPULSE_CREDENTIAL_BACKEND", "file");
        let creds = Credentials {
            server_url: "http://127.0.0.1:9".into(),
            device_id: "dev-1".into(),
            access_token: "secret-token-value".into(),
            member: MemberView {
                id: "m1".into(),
                name: "Alice".into(),
                handle: "alice".into(),
                github_login: None,
                avatar_url: None,
            },
            registered_at: Utc::now(),
        };
        let backend = store_credentials(&paths, &creds).unwrap();
        assert_eq!(backend, "file-0600");
        let loaded = load_credentials(&paths).unwrap().unwrap();
        assert_eq!(loaded, creds);
        assert!(!loaded.redacted().to_string().contains("secret-token-value"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(paths.credentials_file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        delete_credentials(&paths).unwrap();
        assert!(load_credentials(&paths).unwrap().is_none());
        std::env::remove_var("MYPULSE_CREDENTIAL_BACKEND");
    }

    #[test]
    fn endpoint_join() {
        assert_eq!(
            endpoint("http://host:1/", "/api/v1/x"),
            "http://host:1/api/v1/x"
        );
    }
}
