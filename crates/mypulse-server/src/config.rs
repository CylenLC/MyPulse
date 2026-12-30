//! Server configuration (environment-driven with CLI overrides).

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind: String,
    pub db_path: PathBuf,
    pub admin_token: Option<String>,
    /// When set, dashboard/read endpoints require this token (Bearer or ?token=).
    /// When unset the reference server allows unauthenticated reads (intended
    /// for loopback / trusted private networks only).
    pub dashboard_token: Option<String>,
    pub github_webhook_secret: Option<String>,
    pub github_token: Option<String>,
    pub github_repos: Vec<String>,
    pub github_poll_seconds: u64,
    pub offline_timeout_seconds: u64,
    pub public_url: Option<String>,
    /// GitHub OAuth App credentials. When both are set, browser sign-in
    /// (`/auth/github/start`) is enabled.
    pub github_client_id: Option<String>,
    pub github_client_secret: Option<String>,
    /// GitHub OAuth endpoints (overridable for tests / GitHub Enterprise).
    pub github_oauth_authorize_url: String,
    pub github_oauth_token_url: String,
    pub github_oauth_user_url: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            bind: "127.0.0.1:8787".to_string(),
            db_path: default_db_path(),
            admin_token: None,
            dashboard_token: None,
            github_webhook_secret: None,
            github_token: None,
            github_repos: Vec::new(),
            github_poll_seconds: 900,
            offline_timeout_seconds: 180,
            public_url: None,
            github_client_id: None,
            github_client_secret: None,
            github_oauth_authorize_url: "https://github.com/login/oauth/authorize".to_string(),
            github_oauth_token_url: "https://github.com/login/oauth/access_token".to_string(),
            github_oauth_user_url: "https://api.github.com/user".to_string(),
        }
    }
}

impl ServerConfig {
    /// True when GitHub OAuth sign-in is configured.
    pub fn oauth_configured(&self) -> bool {
        self.github_client_id.is_some() && self.github_client_secret.is_some()
    }
}

pub fn default_db_path() -> PathBuf {
    dirs::data_local_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mypulse-server")
        .join("mypulse.db")
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

impl ServerConfig {
    pub fn from_env() -> ServerConfig {
        let mut cfg = ServerConfig::default();
        if let Ok(bind) = std::env::var("MYPULSE_BIND") {
            if !bind.trim().is_empty() {
                cfg.bind = bind.trim().to_string();
            }
        }
        if let Some(db) = env_nonempty("MYPULSE_SERVER_DB") {
            cfg.db_path = PathBuf::from(db);
        }
        cfg.admin_token = env_nonempty("MYPULSE_ADMIN_TOKEN");
        cfg.dashboard_token = env_nonempty("MYPULSE_DASHBOARD_TOKEN");
        cfg.github_webhook_secret = env_nonempty("MYPULSE_GITHUB_WEBHOOK_SECRET");
        cfg.github_token = env_nonempty("MYPULSE_GITHUB_TOKEN");
        cfg.github_repos = env_nonempty("MYPULSE_GITHUB_REPOS")
            .map(|s| {
                s.split(',')
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if let Some(v) = env_nonempty("MYPULSE_GITHUB_POLL_SECONDS").and_then(|s| s.parse().ok()) {
            cfg.github_poll_seconds = v;
        }
        if let Some(v) =
            env_nonempty("MYPULSE_OFFLINE_TIMEOUT_SECONDS").and_then(|s| s.parse().ok())
        {
            cfg.offline_timeout_seconds = v;
        }
        cfg.public_url = env_nonempty("MYPULSE_PUBLIC_URL");
        cfg.github_client_id = env_nonempty("MYPULSE_GITHUB_CLIENT_ID");
        cfg.github_client_secret = env_nonempty("MYPULSE_GITHUB_CLIENT_SECRET");
        if let Some(v) = env_nonempty("MYPULSE_GITHUB_OAUTH_AUTHORIZE_URL") {
            cfg.github_oauth_authorize_url = v;
        }
        if let Some(v) = env_nonempty("MYPULSE_GITHUB_OAUTH_TOKEN_URL") {
            cfg.github_oauth_token_url = v;
        }
        if let Some(v) = env_nonempty("MYPULSE_GITHUB_OAUTH_USER_URL") {
            cfg.github_oauth_user_url = v;
        }
        cfg
    }

    pub fn with_db(mut self, db: PathBuf) -> Self {
        self.db_path = db;
        self
    }

    pub fn with_bind(mut self, bind: &str) -> Self {
        self.bind = bind.to_string();
        self
    }
}
