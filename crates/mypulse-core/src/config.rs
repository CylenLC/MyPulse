//! Configuration and filesystem paths for the MyPulse client.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

pub const AGENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Directories that are never scanned or watched, regardless of user config.
/// Longer entries containing `/` are relative path segments; single-segment
/// entries match any directory name.
pub const BUILTIN_HARD_EXCLUDES: [&str; 9] = [
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".cache",
    "datasets",
    "checkpoints",
    "outputs",
    ".git/objects",
];

/// Top-level directories under the home directory that the automatic home
/// scan never descends into. The first group is system/media data; the second
/// group is protected by macOS TCC prompts, so an explicit `discovery.roots`
/// entry is required to opt them back in.
pub const HOME_SCAN_SKIP_DIRS: [&str; 9] = [
    "Library",
    "Applications",
    "Music",
    "Movies",
    "Pictures",
    "Public",
    "Desktop",
    "Documents",
    "Downloads",
];

/// Additional excludes appended to the hard list for new configurations.
/// Users can edit the combined `discovery.exclude` list in `config.toml`.
const EXTRA_DEFAULT_EXCLUDES: [&str; 2] = ["target", ".tox"];

/// Default exclude list derived from the hard excludes plus the extra defaults.
pub fn default_excludes() -> Vec<String> {
    BUILTIN_HARD_EXCLUDES
        .iter()
        .chain(EXTRA_DEFAULT_EXCLUDES.iter())
        .map(|s| s.to_string())
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub device: DeviceConfig,
    pub discovery: DiscoveryConfig,
    pub privacy: PrivacyConfig,
    pub sync: SyncConfig,
    pub watcher: WatcherConfig,
    pub session: SessionConfig,
    pub ai: AiConfig,
    pub sharing: SharingConfig,
    pub coding: CodingConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerConfig {
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DeviceConfig {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DiscoveryConfig {
    pub roots: Vec<PathBuf>,
    pub exclude: Vec<String>,
    /// Share worktrees that live outside the authorized scan roots. Such
    /// worktrees are still recognized locally, but are never sent unless this
    /// is enabled.
    pub share_outside_roots: bool,
    pub max_depth: u32,
    pub max_repositories: usize,
    pub worktree_reconcile_seconds: u64,
    pub repository_reconcile_minutes: u64,
    pub git_timeout_seconds: u64,
    pub max_concurrent_git: usize,
    /// Automatically scan the whole home directory for git repositories
    /// (bounded walk; no directory names need to be configured).
    pub auto_scan_home: bool,
    /// Upper bound on directories visited by one discovery walk.
    pub max_scan_dirs: usize,
    /// Soft time budget for one discovery walk (milliseconds; 0 = no limit).
    pub scan_time_budget_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PrivacyConfig {
    /// Share relative paths of changed files (never absolute paths).
    pub share_file_paths: bool,
    /// Share session objectives (scrubbed).
    pub share_objectives: bool,
    /// Share step/summary/blocker text (scrubbed).
    pub share_summaries: bool,
    pub max_changed_files: usize,
    pub max_summary_chars: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SyncConfig {
    pub flush_window_seconds: u64,
    pub max_batch_size: usize,
    pub heartbeat_seconds: u64,
    pub offline_timeout_seconds: u64,
    pub offline_retention_days: u64,
    pub max_outbox_events: usize,
    pub backoff_base_ms: u64,
    pub backoff_max_ms: u64,
    pub request_timeout_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WatcherConfig {
    pub debounce_seconds: u64,
    pub max_watched_workspaces: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SessionConfig {
    pub stale_seconds: u64,
}

/// AI coding activity collection settings. Only work-activity metadata is
/// observed by default; hooks are installed separately and explicitly.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CodingConfig {
    /// Master switch for AI coding activity observation.
    pub enabled: bool,
    /// Metadata observer interval (seconds). The observer only lists small
    /// local metadata directories and stats active files.
    pub poll_seconds: u64,
    /// Rollout-file mtime window treated as "recent activity" (inferred).
    pub active_window_seconds: u64,
    /// Inactivity after which an open coding session becomes `idle`.
    pub idle_after_seconds: u64,
    /// Inactivity after which an open coding session without liveness evidence
    /// is closed as `unknown` (inferred, never `completed`).
    pub abandoned_after_seconds: u64,
    pub providers: CodingProvidersConfig,
    /// Ignore rules. `project:<glob>` skips a project entirely;
    /// `branch:<glob>` hides matching branch names; a bare pattern matches
    /// either. Matching is case-insensitive and supports `*` / `?`.
    pub ignore: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CodingProvidersConfig {
    pub claude_code: CodingProviderConfig,
    pub codex: CodingProviderConfig,
    /// Generic Git/file activity provider (reuses the existing watcher/git
    /// state to enrich sessions and infer activity).
    pub git_files: CodingProviderConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CodingProviderConfig {
    pub enabled: bool,
}

impl Default for CodingProviderConfig {
    fn default() -> Self {
        CodingProviderConfig { enabled: true }
    }
}

impl Default for CodingConfig {
    fn default() -> Self {
        CodingConfig {
            enabled: true,
            poll_seconds: 10,
            active_window_seconds: 120,
            idle_after_seconds: 300,
            abandoned_after_seconds: 1800,
            providers: CodingProvidersConfig::default(),
            ignore: Vec::new(),
        }
    }
}

/// Repository sharing defaults. Missing in older config files, which keeps
/// the legacy `team` default; fresh `mypulse init` configurations set
/// `private` so new repositories are opt-in for sharing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SharingConfig {
    /// Visibility applied to newly discovered repositories: `private` | `team`.
    pub default_visibility: String,
}

impl SharingConfig {
    /// Normalized default visibility (`private` or `team`).
    pub fn default_visibility(&self) -> &'static str {
        if self
            .default_visibility
            .trim()
            .eq_ignore_ascii_case("private")
        {
            "private"
        } else {
            "team"
        }
    }
}

impl Default for SharingConfig {
    fn default() -> Self {
        SharingConfig {
            default_visibility: "team".to_string(),
        }
    }
}

/// AI progress-summary settings. The API key is never stored here — it lives
/// in the AI credential file (0600) or `MYPULSE_AI_API_KEY`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AiConfig {
    pub enabled: bool,
    /// `anthropic` or `openai` (OpenAI-compatible chat completions).
    pub provider: String,
    /// Model id; empty means the provider default (Anthropic: `claude-opus-5-6`).
    pub model: String,
    /// Optional API base URL override (proxy, compatible endpoint, tests).
    pub api_base_url: Option<String>,
    /// Generate a summary automatically when a work session finishes.
    pub summary_on_session_finish: bool,
    /// Maximum length of the generated summary text after scrubbing.
    pub max_summary_chars: usize,
}

pub const ANTHROPIC_DEFAULT_MODEL: &str = "claude-opus-5-6";
pub const OPENAI_DEFAULT_MODEL: &str = "gpt-4o-mini";

impl AiConfig {
    /// Resolve the model id to use for the configured provider.
    pub fn resolved_model(&self) -> String {
        let configured = self.model.trim();
        if !configured.is_empty() {
            return configured.to_string();
        }
        match self.provider.trim().to_ascii_lowercase().as_str() {
            "openai" => OPENAI_DEFAULT_MODEL.to_string(),
            _ => ANTHROPIC_DEFAULT_MODEL.to_string(),
        }
    }
}

impl Default for AiConfig {
    fn default() -> Self {
        AiConfig {
            enabled: false,
            provider: "anthropic".to_string(),
            model: String::new(),
            api_base_url: None,
            summary_on_session_finish: true,
            max_summary_chars: 1200,
        }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            url: "http://127.0.0.1:8787".to_string(),
        }
    }
}

impl Default for DeviceConfig {
    fn default() -> Self {
        let name = default_device_name();
        DeviceConfig { name }
    }
}

fn default_device_name() -> String {
    let host = std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "device".to_string());
    format!("{host}-{}", &uuid::Uuid::new_v4().simple().to_string()[..6])
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        DiscoveryConfig {
            roots: Vec::new(),
            exclude: default_excludes(),
            share_outside_roots: false,
            max_depth: 6,
            max_repositories: 500,
            worktree_reconcile_seconds: 60,
            repository_reconcile_minutes: 15,
            git_timeout_seconds: 5,
            max_concurrent_git: 3,
            auto_scan_home: true,
            max_scan_dirs: 50_000,
            scan_time_budget_ms: 2_000,
        }
    }
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        PrivacyConfig {
            share_file_paths: true,
            share_objectives: true,
            share_summaries: true,
            max_changed_files: 50,
            max_summary_chars: 500,
        }
    }
}

impl Default for SyncConfig {
    fn default() -> Self {
        SyncConfig {
            flush_window_seconds: 3,
            max_batch_size: 100,
            heartbeat_seconds: 60,
            offline_timeout_seconds: 180,
            offline_retention_days: 7,
            max_outbox_events: 50_000,
            backoff_base_ms: 1_000,
            backoff_max_ms: 60_000,
            request_timeout_seconds: 15,
        }
    }
}

impl Default for WatcherConfig {
    fn default() -> Self {
        WatcherConfig {
            debounce_seconds: 2,
            max_watched_workspaces: 200,
        }
    }
}

impl Default for SessionConfig {
    fn default() -> Self {
        SessionConfig {
            stale_seconds: 1800,
        }
    }
}

impl AppConfig {
    pub fn load(path: &Path) -> Result<AppConfig> {
        let raw =
            fs::read_to_string(path).with_context(|| format!("read config {}", path.display()))?;
        let cfg: AppConfig = toml::from_str(&raw).context("parse config.toml")?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            restrict_dir(parent)?;
        }
        let raw = toml::to_string_pretty(self).context("serialize config")?;
        let header = "# MyPulse configuration (generated by `mypulse init`).\n\
                      # Authentication credentials are NOT stored in this file;\n\
                      # they live in the OS credential store.\n\n";
        fs::write(path, format!("{header}{raw}"))?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if self.server.url.trim().is_empty() {
            bail!("server.url must not be empty");
        }
        if !self.server.url.starts_with("http://") && !self.server.url.starts_with("https://") {
            bail!("server.url must start with http:// or https://");
        }
        if self.sync.max_batch_size == 0 || self.sync.max_batch_size > 100 {
            bail!("sync.max_batch_size must be between 1 and 100");
        }
        if self.discovery.max_concurrent_git == 0 {
            bail!("discovery.max_concurrent_git must be >= 1");
        }
        if self.discovery.max_scan_dirs == 0 {
            bail!("discovery.max_scan_dirs must be >= 1");
        }
        let vis = self.sharing.default_visibility.trim();
        if !vis.eq_ignore_ascii_case("private") && !vis.eq_ignore_ascii_case("team") {
            bail!("sharing.default_visibility must be 'private' or 'team'");
        }
        if self.watcher.debounce_seconds > 300 {
            bail!("watcher.debounce_seconds is unreasonably large");
        }
        if !(2..=300).contains(&self.coding.poll_seconds) {
            bail!("coding.poll_seconds must be between 2 and 300");
        }
        if !(15..=3600).contains(&self.coding.active_window_seconds) {
            bail!("coding.active_window_seconds must be between 15 and 3600");
        }
        if self.coding.idle_after_seconds < self.coding.active_window_seconds {
            bail!("coding.idle_after_seconds must be >= coding.active_window_seconds");
        }
        if self.coding.abandoned_after_seconds < self.coding.idle_after_seconds {
            bail!("coding.abandoned_after_seconds must be >= coding.idle_after_seconds");
        }
        Ok(())
    }
}

/// All local filesystem locations used by MyPulse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub home: PathBuf,
}

impl AppPaths {
    /// Resolve the MyPulse home directory: `MYPULSE_HOME` overrides the
    /// platform default.
    pub fn resolve() -> Result<AppPaths> {
        if let Ok(home) = std::env::var("MYPULSE_HOME") {
            if !home.trim().is_empty() {
                return Ok(AppPaths {
                    home: PathBuf::from(home),
                });
            }
        }
        AppPaths::from_home(None)
    }

    pub fn from_home(explicit: Option<PathBuf>) -> Result<AppPaths> {
        if let Some(home) = explicit {
            return Ok(AppPaths { home });
        }
        #[cfg(target_os = "macos")]
        {
            let base =
                dirs::data_dir().context("cannot determine Application Support directory")?;
            Ok(AppPaths {
                home: base.join("MyPulse"),
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let base = dirs::data_local_dir()
                .or_else(dirs::home_dir)
                .context("cannot determine data directory")?;
            Ok(AppPaths {
                home: base.join("mypulse"),
            })
        }
    }

    pub fn ensure_home(&self) -> Result<()> {
        fs::create_dir_all(&self.home)
            .with_context(|| format!("create home {}", self.home.display()))?;
        restrict_dir(&self.home)?;
        Ok(())
    }

    pub fn config_file(&self) -> PathBuf {
        self.home.join("config.toml")
    }
    pub fn db_file(&self) -> PathBuf {
        self.home.join("mypulse.db")
    }
    pub fn socket_file(&self) -> PathBuf {
        self.home.join("daemon.sock")
    }
    pub fn lock_file(&self) -> PathBuf {
        self.home.join("daemon.lock")
    }
    pub fn pid_file(&self) -> PathBuf {
        self.home.join("daemon.pid")
    }
    pub fn log_file(&self) -> PathBuf {
        self.home.join("daemon.log")
    }
    pub fn credentials_file(&self) -> PathBuf {
        self.home.join("credentials.json")
    }
}

#[cfg(unix)]
pub fn restrict_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o700);
    fs::set_permissions(path, perms)?;
    Ok(())
}

#[cfg(not(unix))]
pub fn restrict_dir(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
pub fn restrict_file(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o600);
    fs::set_permissions(path, perms)?;
    Ok(())
}

#[cfg(not(unix))]
pub fn restrict_file(_path: &Path) -> Result<()> {
    Ok(())
}

pub fn os_name() -> &'static str {
    std::env::consts::OS
}

pub fn arch_name() -> &'static str {
    std::env::consts::ARCH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec_parameters() {
        let c = AppConfig::default();
        assert_eq!(c.watcher.debounce_seconds, 2);
        assert_eq!(c.sync.flush_window_seconds, 3);
        assert_eq!(c.sync.max_batch_size, 100);
        assert_eq!(c.sync.heartbeat_seconds, 60);
        assert_eq!(c.sync.offline_timeout_seconds, 180);
        assert_eq!(c.discovery.worktree_reconcile_seconds, 60);
        assert_eq!(c.discovery.repository_reconcile_minutes, 15);
        assert_eq!(c.sync.offline_retention_days, 7);
        assert!(c.discovery.auto_scan_home);
        assert_eq!(c.discovery.max_scan_dirs, 50_000);
        assert_eq!(c.discovery.scan_time_budget_ms, 2_000);
        c.validate().unwrap();
    }

    #[test]
    fn config_roundtrip_and_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "[server]\nurl = \"https://pulse.example.com\"\n").unwrap();
        let cfg = AppConfig::load(&path).unwrap();
        assert_eq!(cfg.server.url, "https://pulse.example.com");
        assert_eq!(cfg.sync.max_batch_size, 100);
        assert!(cfg.discovery.auto_scan_home, "home auto-scan defaults on");
        assert!(cfg.discovery.roots.is_empty());
        // Older config files without a [sharing] section stay team-visible.
        assert_eq!(cfg.sharing.default_visibility, "team");
        cfg.save(&path).unwrap();
        assert_eq!(AppConfig::load(&path).unwrap(), cfg);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("share_file_paths"));
    }

    #[test]
    fn rejects_invalid_server_url() {
        let mut cfg = AppConfig::default();
        cfg.server.url = "ftp://bad".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn sharing_default_visibility_validation() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.sharing.default_visibility(), "team");
        cfg.sharing.default_visibility = "private".into();
        assert_eq!(cfg.sharing.default_visibility(), "private");
        cfg.validate().unwrap();
        cfg.sharing.default_visibility = "public".into();
        assert!(cfg.validate().is_err());
    }
}
