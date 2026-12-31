//! MyPulse command line interface.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use mypulse_core::auth;
use mypulse_core::config::{AppConfig, AppPaths, AGENT_VERSION};
use mypulse_core::discovery::validate_scan_root;
use mypulse_core::ipc;
use mypulse_core::service;
use mypulse_core::storage::Store;
use mypulse_core::summary;
use serde_json::{json, Value};

#[derive(Debug, Parser)]
#[command(
    name = "mypulse",
    version,
    about = "MyPulse — real-time engineering awareness client"
)]
struct Cli {
    /// Override the MyPulse home directory (default: platform data dir or MYPULSE_HOME)
    #[arg(long, global = true)]
    home: Option<PathBuf>,
    /// Print machine-readable JSON where supported
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Initialize configuration, credentials and the local database
    Init(InitArgs),
    /// Sign in with GitHub (browser) or register this device with an enrollment token
    Login(LoginArgs),
    /// Revoke this device and remove local credentials
    Logout,
    /// Install and start the background service (launchd / systemd --user)
    Install,
    /// Stop and remove the background service
    Uninstall,
    /// Start the daemon in the background
    Start,
    /// Stop the running daemon
    Stop,
    /// Restart the daemon
    Restart,
    /// Show daemon, sync and workspace status
    Status,
    /// Run diagnostics (config, credentials, server, git, roots, clock)
    Doctor,
    /// Scan authorized roots and reconcile repositories/worktrees
    Discover,
    /// List locally registered repositories
    Repositories,
    /// List locally known worktrees and their git state
    Worktrees,
    /// List work sessions
    Sessions {
        /// Include completed, stale and blocked-out sessions
        #[arg(long)]
        all: bool,
    },
    /// Show or edit configuration (credentials live in the OS credential store)
    Config {
        #[command(subcommand)]
        cmd: Option<ConfigCmd>,
    },
    /// Choose which repositories are shared with the team (list when no repository is given)
    Share(ShareArgs),
    /// Pause event collection and syncing
    Pause,
    /// Resume syncing (sends a fresh snapshot to reconcile)
    Resume,
    /// Sync status and manual flush
    Sync {
        #[command(subcommand)]
        cmd: SyncCmd,
    },
    /// Report work session lifecycle
    Session {
        #[command(subcommand)]
        cmd: SessionCmd,
    },
    /// Report test runs
    Test {
        #[command(subcommand)]
        cmd: TestCmd,
    },
    /// Translate a coding-agent hook payload (stdin or JSON argument)
    Hook(HookArgs),
    /// Show or toggle AI coding activity providers (Claude Code, Codex, git/files)
    Providers {
        #[command(subcommand)]
        cmd: Option<ProvidersCmd>,
    },
    /// Inspect coding-activity collection status and per-project controls
    Coding {
        #[command(subcommand)]
        cmd: Option<CodingCmd>,
    },
    /// Install, inspect or uninstall Claude Code / Codex hooks explicitly
    Hooks {
        #[command(subcommand)]
        cmd: HooksCmd,
    },
    /// Manage AI progress summaries (status, enable, disable, set-key, clear-key)
    Ai {
        #[command(subcommand)]
        cmd: AiCmd,
    },
    /// Generate an AI progress summary for a work session now
    Summary(SummaryArgs),
    /// List shared AI summaries from the server
    Summaries(SummariesArgs),
    #[command(hide = true)]
    Daemon,
}

#[derive(Debug, Args)]
struct InitArgs {
    /// Server base URL, e.g. https://pulse.example.com
    #[arg(long)]
    server: Option<String>,
    /// One-time enrollment token (also MYPULSE_ENROLLMENT_TOKEN)
    #[arg(long)]
    token: Option<String>,
    /// Directories to scan (repeatable or comma-separated)
    #[arg(long = "roots", value_delimiter = ',')]
    roots: Vec<PathBuf>,
    /// Extra directory names to exclude from scanning/watching
    #[arg(long = "exclude", value_delimiter = ',')]
    exclude: Vec<String>,
    /// Do not prompt; accept detected defaults
    #[arg(long, short = 'y')]
    yes: bool,
    /// Do not attempt device registration even when a token is given
    #[arg(long)]
    no_login: bool,
    /// Overwrite existing configuration
    #[arg(long)]
    force: bool,
    /// Device display name
    #[arg(long)]
    device_name: Option<String>,
    /// Share all discovered repositories with the team (default on a fresh
    /// install: private until explicitly shared)
    #[arg(long)]
    share_all: bool,
}

#[derive(Debug, Args)]
struct LoginArgs {
    /// One-time enrollment token issued by the server operator. Omit to sign
    /// in with GitHub through the browser instead.
    #[arg(long, env = "MYPULSE_ENROLLMENT_TOKEN", hide_env_values = true)]
    token: Option<String>,
    /// Server base URL (updates config when provided)
    #[arg(long)]
    server: Option<String>,
    /// Device display name (updates config when provided)
    #[arg(long)]
    device_name: Option<String>,
    /// Do not open a browser for GitHub sign-in; just print the URL
    #[arg(long)]
    no_browser: bool,
}

#[derive(Debug, Args)]
struct ShareArgs {
    /// Repository name, id or local path (omit to list sharing state)
    repo: Option<String>,
    /// Share this repository with the team
    #[arg(long, conflicts_with = "private")]
    team: bool,
    /// Keep this repository private on this device (never uploaded)
    #[arg(long)]
    private: bool,
    /// Set every discovered repository to shared with the team
    #[arg(long)]
    all_team: bool,
    /// Set every discovered repository to private on this device
    #[arg(long)]
    all_private: bool,
}

#[derive(Debug, Subcommand)]
enum AiCmd {
    /// Show AI summary configuration and API key status
    Status,
    /// Enable AI progress summaries
    Enable,
    /// Disable AI progress summaries
    Disable,
    /// Store the provider API key on this device (reads --key, MYPULSE_AI_API_KEY or stdin)
    SetKey {
        /// API key (prefer stdin or MYPULSE_AI_API_KEY to avoid shell history)
        #[arg(long, env = "MYPULSE_AI_API_KEY", hide_env_values = true)]
        key: Option<String>,
        /// Provider to store the key for (default: ai.provider)
        #[arg(long)]
        provider: Option<String>,
    },
    /// Remove the stored API key
    ClearKey {
        /// Provider to remove the key for (default: ai.provider)
        #[arg(long)]
        provider: Option<String>,
    },
}

#[derive(Debug, Args)]
struct SummaryArgs {
    /// Session id to summarize (default: the most recent session)
    #[arg(long)]
    session: Option<String>,
    /// Summary scope: session, daily or weekly
    #[arg(long, default_value = "session")]
    scope: String,
}

#[derive(Debug, Args)]
struct SummariesArgs {
    /// Filter by repository name or id
    #[arg(long)]
    repo: Option<String>,
    /// Filter by member id
    #[arg(long)]
    member: Option<String>,
    /// Filter by scope: session, daily or weekly
    #[arg(long)]
    scope: Option<String>,
    /// Maximum number of summaries
    #[arg(long, default_value_t = 20)]
    limit: usize,
}

#[derive(Debug, Subcommand)]
enum ConfigCmd {
    /// Print effective configuration and paths (default)
    Show,
    /// Print the path of config.toml
    Path,
    /// Get one key (e.g. privacy.share_file_paths)
    Get { key: String },
    /// Set one key (restart the daemon to apply)
    Set { key: String, value: String },
}

#[derive(Debug, Subcommand)]
enum SyncCmd {
    /// Show pending events, last sync time and errors
    Status,
    /// Flush pending events now and wait for the server ACK
    Flush,
}

#[derive(Debug, Subcommand)]
enum SessionCmd {
    /// Start a work session in the current (or --workspace) git repository
    Start {
        #[arg(long)]
        objective: Option<String>,
        #[arg(long)]
        step: Option<String>,
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long)]
        issue: Option<String>,
        #[arg(long)]
        pr: Option<String>,
        #[arg(long)]
        session: Option<String>,
    },
    /// Update the current step, objective or summary
    Update {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        step: Option<String>,
        #[arg(long)]
        objective: Option<String>,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        issue: Option<String>,
        #[arg(long)]
        pr: Option<String>,
    },
    /// Mark the session blocked
    Block {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        reason: String,
    },
    /// Finish the session
    Finish {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        summary: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum TestCmd {
    /// Report that a test run started
    Started {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        framework: Option<String>,
        #[arg(long)]
        target: Option<String>,
    },
    /// Report a completed test run
    Completed {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        framework: Option<String>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long, value_parser = ["passed", "failed", "unknown"])]
        outcome: String,
        #[arg(long)]
        passed: Option<u32>,
        #[arg(long)]
        failed: Option<u32>,
        #[arg(long)]
        skipped: Option<u32>,
        #[arg(long)]
        duration_ms: Option<u64>,
        #[arg(long)]
        summary: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ProvidersCmd {
    /// List providers, hook status and enabled/disabled state (default)
    List,
    /// Enable a provider without restarting the daemon
    Enable {
        /// Provider: claude-code, codex or git-files
        provider: String,
    },
    /// Disable a provider independently (stops collection immediately)
    Disable {
        /// Provider: claude-code, codex or git-files
        provider: String,
    },
}

#[derive(Debug, Subcommand)]
enum CodingCmd {
    /// Show coding-activity status, providers, hooks and observer diagnostics (default)
    Status,
    /// List known projects and their per-project coding collection switch
    Projects,
    /// Enable or disable coding-activity collection for one project
    Project {
        /// Repository name, id or local path
        repo: String,
        /// Collect coding activity for this project
        #[arg(long)]
        enable: bool,
        /// Stop collecting coding activity for this project
        #[arg(long)]
        disable: bool,
    },
    /// Show or edit collection ignore rules (`project:<glob>`, `branch:<glob>`, or bare glob)
    Ignore {
        /// Add an ignore rule
        #[arg(long)]
        add: Option<String>,
        /// Remove an ignore rule
        #[arg(long)]
        remove: Option<String>,
        /// Clear all ignore rules
        #[arg(long)]
        clear: bool,
    },
}

#[derive(Debug, Subcommand)]
enum HooksCmd {
    /// Show whether MyPulse hooks are installed (never modifies files)
    Status,
    /// Merge MyPulse hooks into the user's Claude Code or Codex config explicitly
    Install {
        /// Tool: claude-code or codex
        adapter: String,
    },
    /// Remove only MyPulse-managed hooks, preserving all other config
    Uninstall {
        /// Tool: claude-code or codex
        adapter: String,
    },
}

#[derive(Debug, Args)]
struct HookArgs {
    /// Adapter name: claude-code, codex, generic
    adapter: String,
    /// Optional raw JSON payload as a positional argument (Codex notify style)
    payload: Option<String>,
    /// Event name override
    #[arg(long)]
    event: Option<String>,
    /// Explicit semantic objective (never read from prompts)
    #[arg(long)]
    objective: Option<String>,
    /// Explicit MyPulse session id
    #[arg(long)]
    session: Option<String>,
}

fn resolve_paths(home: Option<PathBuf>) -> Result<AppPaths> {
    match home {
        Some(h) => AppPaths::from_home(Some(h)),
        None => AppPaths::resolve(),
    }
}

async fn call(paths: &AppPaths, method: &str, params: Value, timeout_secs: u64) -> Result<Value> {
    ipc::ipc_call(paths, method, params, Duration::from_secs(timeout_secs)).await
}

fn current_dir_string() -> Option<String> {
    std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(n).collect();
        out.push('…');
        out
    }
}

fn human_ts(v: &Value) -> String {
    match v.as_str() {
        Some(s) if !s.is_empty() => s.replace('T', " ").replace('Z', " UTC"),
        _ => "-".to_string(),
    }
}

fn print_json(v: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
    );
}

fn print_status(v: &Value) {
    if v["running"] == true {
        let sync = &v["sync"];
        println!(
            "MyPulse daemon: running (pid {}, uptime {}s, RSS {:.1} MiB, CPU {:.1}%)",
            v["pid"],
            v["uptime_seconds"],
            v["rss_kb"].as_u64().unwrap_or(0) as f64 / 1024.0,
            v["cpu_percent"].as_f64().unwrap_or(0.0)
        );
        println!(
            "Device: {}  Member: {}  Server: {}  Sync: {}",
            v["device_id"].as_str().unwrap_or("-"),
            sync["member"].as_str().unwrap_or("-"),
            sync["server_url"].as_str().unwrap_or("-"),
            sync["state"].as_str().unwrap_or("-")
        );
        println!(
            "Paused: {}  Repositories: {}  Worktrees: {} (watched {})  Open sessions: {}",
            if v["paused"] == true { "yes" } else { "no" },
            v["repositories"],
            v["worktrees"],
            v["watched_worktrees"],
            v["open_sessions"]
        );
        println!(
            "Sync: pending {}  last_sync {}  last_error {}  sent {} events / {} bytes",
            sync["pending_events"],
            human_ts(&sync["last_sync_at"]),
            sync["last_error"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("-"),
            sync["events_sent"],
            sync["bytes_sent"]
        );
        if v["paused"] == true {
            println!("Note: paused — no events are collected or synced until `mypulse resume`.");
        }
    } else {
        println!("MyPulse daemon: stopped");
        println!(
            "Configured: {}  Authenticated: {}  Member: {}  Paused: {}",
            if v["configured"] == true { "yes" } else { "no" },
            if v["authenticated"] == true {
                "yes"
            } else {
                "no"
            },
            v["member"].as_str().unwrap_or("-"),
            if v["paused"] == true { "yes" } else { "no" }
        );
        println!(
            "Server: {}  Pending events: {}  Last sync: {}  Last error: {}",
            v["server_url"].as_str().unwrap_or("-"),
            v["pending_events"],
            human_ts(&v["last_sync_at"]),
            v["last_error"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("-")
        );
        println!(
            "Worktrees: {}  Open sessions: {}",
            v["worktrees"], v["open_sessions"]
        );
        if v["configured"] == true {
            println!("Hint: run `mypulse start` to start the daemon.");
        } else {
            println!("Hint: run `mypulse init` to get started.");
        }
    }
}

fn load_config(paths: &AppPaths) -> Result<AppConfig> {
    let path = paths.config_file();
    if !path.exists() {
        bail!(
            "configuration not found at {}; run `mypulse init` first",
            path.display()
        );
    }
    AppConfig::load(&path)
}

fn spawn_daemon(paths: &AppPaths) -> Result<()> {
    paths.ensure_home()?;
    let cmd = service::daemon_command()?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.log_file())
        .context("open daemon log")?;
    let log_err = log.try_clone()?;
    let mut c = std::process::Command::new(&cmd[0]);
    c.args(&cmd[1..]);
    c.arg("--home").arg(&paths.home);
    c.current_dir(&paths.home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::from(log_err));
    let child = c.spawn().context("spawn mypulse daemon")?;
    // Detach: we intentionally do not wait on the child.
    std::mem::drop(child);
    Ok(())
}

async fn wait_until_running(paths: &AppPaths, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if call(paths, "ping", Value::Null, 1).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

async fn wait_until_stopped(paths: &AppPaths, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if call(paths, "ping", Value::Null, 1).await.is_err() && !paths.pid_file().exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    call(paths, "ping", Value::Null, 1).await.is_err()
}

async fn cmd_init(paths: &AppPaths, args: InitArgs, json_out: bool) -> Result<()> {
    paths.ensure_home()?;
    let config_path = paths.config_file();
    let fresh_config = !config_path.exists() || args.force;
    let mut config = if config_path.exists() && !args.force {
        AppConfig::load(&config_path).unwrap_or_default()
    } else {
        AppConfig::default()
    };
    if let Some(server) = &args.server {
        config.server.url = server.trim_end_matches('/').to_string();
    }
    if let Some(name) = &args.device_name {
        config.device.name = name.clone();
    }

    let chosen_roots: Vec<PathBuf> = if !args.roots.is_empty() {
        args.roots.clone()
    } else if !config.discovery.roots.is_empty() && !args.force {
        config.discovery.roots.clone()
    } else {
        Vec::new()
    };
    let chosen_roots: Vec<PathBuf> = chosen_roots
        .into_iter()
        .map(|r| match r.strip_prefix("~") {
            Ok(rest) => dirs::home_dir().unwrap_or_default().join(rest),
            Err(_) => r,
        })
        .collect();

    println!("MyPulse setup");
    if config.discovery.auto_scan_home {
        println!(
            "  Home directory auto-scan is enabled: git repositories under your home directory are found automatically (max depth {}, skipping hidden/system folders).",
            config.discovery.max_depth
        );
    } else {
        println!("  Home directory auto-scan is disabled (discovery.auto_scan_home = false).");
    }
    if chosen_roots.is_empty() {
        if !config.discovery.auto_scan_home {
            println!("  No scan roots configured. Enable auto-scan: mypulse config set discovery.auto_scan_home true");
        }
        println!("  Optional extra scan folders can be added later: mypulse config set discovery.roots <path1,path2>");
    } else {
        println!("  Additional scan roots to be authorized:");
        for r in &chosen_roots {
            println!("    - {}", r.display());
        }
        let interactive = std::io::stdin().is_terminal() && !args.yes;
        if interactive {
            print!("  Scan these directories for git repositories? [Y/n] ");
            std::io::stdout().flush().ok();
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer).ok();
            let a = answer.trim().to_ascii_lowercase();
            if a == "n" || a == "no" {
                println!("  Keeping extra roots empty for now; configure with `mypulse config set discovery.roots ...`.");
            } else {
                config.discovery.roots = chosen_roots.clone();
            }
        } else {
            config.discovery.roots = chosen_roots.clone();
        }
    }
    for ex in &args.exclude {
        if !config.discovery.exclude.contains(ex) {
            config.discovery.exclude.push(ex.clone());
        }
    }
    // Validate roots that were accepted (missing paths are reported, not fatal
    // for init, but warn the user).
    let mut valid_roots = Vec::new();
    for r in &config.discovery.roots {
        match validate_scan_root(r) {
            Ok(c) => valid_roots.push(c),
            Err(e) => println!("  warning: skipping root {e}"),
        }
    }
    config.discovery.roots = valid_roots;

    // Sharing onboarding: a fresh install defaults new repositories to private
    // (nothing is uploaded) and asks once whether to share everything instead.
    let mut share_all = args.share_all;
    if config.discovery.auto_scan_home && fresh_config && !share_all {
        if let Some(home) = dirs::home_dir() {
            let home = std::fs::canonicalize(&home).unwrap_or(home);
            let scan = mypulse_core::discovery::scan_home_candidates(&home, &config.discovery);
            if !scan.candidates.is_empty() {
                println!(
                    "  Found {} git repositories under {} ({} directories scanned{})",
                    scan.candidates.len(),
                    home.display(),
                    scan.dirs_scanned,
                    if scan.truncated {
                        ", scan budget reached"
                    } else {
                        ""
                    }
                );
                let interactive = std::io::stdin().is_terminal() && !args.yes;
                if interactive {
                    print!(
                        "  Share all {} repositories with your team? [y/N] ",
                        scan.candidates.len()
                    );
                    std::io::stdout().flush().ok();
                    let mut answer = String::new();
                    std::io::stdin().read_line(&mut answer).ok();
                    let a = answer.trim().to_ascii_lowercase();
                    share_all = a == "y" || a == "yes";
                }
            }
        }
    }
    if fresh_config || args.share_all {
        config.sharing.default_visibility = if share_all { "team" } else { "private" }.to_string();
    }
    if config.sharing.default_visibility() == "private" {
        println!(
            "  New repositories default to private (not uploaded). Share later with: mypulse share <repo> --team"
        );
    } else {
        println!("  New repositories will be shared with your team by default.");
    }
    config.save(&config_path)?;
    let store = Store::open(&paths.db_file())?;
    let _ = store.device_id()?;
    println!("  Wrote {}", config_path.display());
    println!("  Initialized local database {}", paths.db_file().display());

    let token = args
        .token
        .clone()
        .or_else(|| std::env::var("MYPULSE_ENROLLMENT_TOKEN").ok());
    let mut login_summary: Option<Value> = None;
    if !args.no_login {
        if let Some(token) = token {
            let (creds, backend) = auth::login(paths, &config, &token).await?;
            login_summary = Some(json!({
                "member": creds.member.name,
                "handle": creds.member.handle,
                "device_id": creds.device_id,
                "backend": backend,
            }));
            println!(
                "  Registered device as {} ({}) using {} credentials",
                creds.member.name, creds.device_id, backend
            );
            let _ = call(paths, "credentials.reload", Value::Null, 2).await;
        } else {
            println!("  No enrollment token supplied; run `mypulse login` (GitHub sign-in) or `mypulse login --token <token>` next.");
        }
    }
    if json_out {
        print_json(&json!({
            "config_path": config_path,
            "roots": config.discovery.roots,
            "auto_scan_home": config.discovery.auto_scan_home,
            "default_visibility": config.sharing.default_visibility(),
            "login": login_summary,
        }));
    } else {
        println!("Next steps:");
        println!(
            "  mypulse install    # install and start the background daemon (launchd/systemd)"
        );
        println!("  mypulse start      # or start it manually for this session");
        println!("  mypulse status     # inspect sync and workspace state");
    }
    Ok(())
}

async fn cmd_login(paths: &AppPaths, args: LoginArgs, json_out: bool) -> Result<()> {
    let config_path = paths.config_file();
    let mut config = if config_path.exists() {
        AppConfig::load(&config_path)?
    } else {
        bail!(
            "configuration not found at {}; run `mypulse init` first",
            config_path.display()
        )
    };
    let mut changed = false;
    if let Some(server) = &args.server {
        config.server.url = server.trim_end_matches('/').to_string();
        changed = true;
    }
    if let Some(name) = &args.device_name {
        config.device.name = name.clone();
        changed = true;
    }
    if changed {
        config.save(&config_path)?;
    }
    let token = args.token.clone().filter(|t| !t.trim().is_empty());
    let (creds, backend) = match token {
        Some(token) => auth::login(paths, &config, &token).await?,
        None => auth::oauth_login(paths, &config, args.no_browser).await?,
    };
    // If the daemon is running, ask it to pick up the new credentials.
    let _ = call(paths, "credentials.reload", Value::Null, 2).await;
    if json_out {
        print_json(&json!({
            "credentials": creds.redacted(),
            "backend": backend,
        }));
    } else {
        println!(
            "Logged in as {} ({}) on server {}",
            creds.member.name, creds.member.handle, creds.server_url
        );
        println!(
            "Device: {}  Credential storage: {}",
            creds.device_id, backend
        );
    }
    Ok(())
}

async fn cmd_share(paths: &AppPaths, args: ShareArgs, json_out: bool) -> Result<()> {
    if args.all_team || args.all_private {
        if args.repo.is_some() || args.team || args.private {
            bail!(
                "--all-team/--all-private cannot be combined with a repository or --team/--private"
            );
        }
        let visibility = if args.all_private { "private" } else { "team" };
        let v = call(
            paths,
            "sharing.set_all",
            json!({"visibility": visibility}),
            30,
        )
        .await?;
        if json_out {
            print_json(&v);
        } else {
            if args.all_private {
                println!(
                    "{} repositories are now private on this device: nothing is uploaded and {} pending event(s) were removed.",
                    v["updated"], v["purged_events"]
                );
            } else {
                println!(
                    "{} repositories are now shared with the team.",
                    v["updated"]
                );
            }
            if let Some(note) = v["server_note"].as_str().filter(|n| !n.is_empty()) {
                println!("Note: {note}");
            } else {
                println!(
                    "Server visibility updated for {} repositories.",
                    v["server_synced"]
                );
            }
            println!("New repositories follow sharing.default_visibility (change with: mypulse config set sharing.default_visibility private|team).");
        }
        return Ok(());
    }
    let Some(repo) = args.repo.as_deref() else {
        if args.team || args.private {
            bail!("a repository is required when using --team or --private");
        }
        let v = call(paths, "sharing.list", Value::Null, 10).await?;
        if json_out {
            print_json(&v);
        } else {
            let items = v["repositories"].as_array().cloned().unwrap_or_default();
            if items.is_empty() {
                println!("No repositories discovered yet. Run `mypulse discover` first.");
                return Ok(());
            }
            println!("{:<28} {:<10} REMOTE", "REPOSITORY", "VISIBILITY");
            for r in items {
                println!(
                    "{:<28} {:<10} {}",
                    short(r["name"].as_str().unwrap_or("-"), 28),
                    r["visibility"].as_str().unwrap_or("team"),
                    r["canonical_remote"].as_str().unwrap_or("(local only)")
                );
            }
            println!();
            println!("Change one: mypulse share <repo> --private | --team");
            println!("Change all: mypulse share --all-private | --all-team");
        }
        return Ok(());
    };
    if !args.team && !args.private {
        bail!("specify --team or --private (or omit the repository to list sharing state)");
    }
    let visibility = if args.private { "private" } else { "team" };
    let v = call(
        paths,
        "sharing.set",
        json!({"repo": repo, "visibility": visibility}),
        15,
    )
    .await?;
    if json_out {
        print_json(&v);
    } else {
        let name = v["name"].as_str().unwrap_or(repo);
        if args.private {
            println!(
                "{name} is now private on this device: new events are not uploaded and {} pending event(s) were removed.",
                v["purged_events"]
            );
        } else {
            println!("{name} is now shared with the team.");
        }
        if v["server_synced"].as_bool().unwrap_or(false) {
            println!("Server visibility updated.");
        } else if let Some(note) = v["server_note"].as_str().filter(|n| !n.is_empty()) {
            println!("Note: {note}");
        }
    }
    Ok(())
}

async fn cmd_ai(paths: &AppPaths, cmd: AiCmd, json_out: bool) -> Result<()> {
    match cmd {
        AiCmd::Status => {
            let cfg = load_config(paths)?;
            let provider = cfg.ai.provider.clone();
            let source = summary::api_key_source(paths, &provider);
            let v = json!({
                "enabled": cfg.ai.enabled,
                "provider": provider,
                "model": cfg.ai.resolved_model(),
                "api_base_url": cfg.ai.api_base_url,
                "summary_on_session_finish": cfg.ai.summary_on_session_finish,
                "max_summary_chars": cfg.ai.max_summary_chars,
                "api_key_source": source,
                "key_configured": source != "none",
            });
            if json_out {
                print_json(&v);
            } else {
                println!(
                    "AI summaries: {}",
                    if cfg.ai.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                println!("Provider: {}", cfg.ai.provider);
                println!("Model: {}", cfg.ai.resolved_model());
                if let Some(base) = cfg.ai.api_base_url.as_deref() {
                    println!("API base URL: {base}");
                }
                println!(
                    "API key: {}",
                    match source {
                        "env" => "set via MYPULSE_AI_API_KEY",
                        "file" => "stored on this device",
                        _ => "not set (run `mypulse ai set-key`)",
                    }
                );
                println!(
                    "Summarize when a session finishes: {}",
                    if cfg.ai.summary_on_session_finish {
                        "yes"
                    } else {
                        "no"
                    }
                );
                if !cfg.ai.enabled {
                    println!("Enable with: mypulse ai enable  (then: mypulse restart)");
                }
            }
            Ok(())
        }
        AiCmd::Enable | AiCmd::Disable => {
            let enable = matches!(cmd, AiCmd::Enable);
            let mut cfg = load_config(paths)?;
            cfg.ai.enabled = enable;
            cfg.validate()?;
            cfg.save(&paths.config_file())?;
            if json_out {
                print_json(&json!({"enabled": enable}));
            } else if enable {
                println!("AI summaries enabled. Restart the daemon to apply: mypulse restart");
                println!("If no key is stored yet: mypulse ai set-key");
            } else {
                println!("AI summaries disabled. Restart the daemon to apply: mypulse restart");
            }
            Ok(())
        }
        AiCmd::SetKey { key, provider } => {
            let cfg = load_config(paths)?;
            let provider = provider.unwrap_or_else(|| cfg.ai.provider.clone());
            let key = match key {
                Some(k) if !k.trim().is_empty() => k,
                _ => {
                    if std::io::stdin().is_terminal() {
                        eprint!("Paste {provider} API key: ");
                        std::io::stderr().flush().ok();
                    }
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    line.trim().to_string()
                }
            };
            if key.is_empty() {
                bail!("no API key provided");
            }
            summary::save_api_key(paths, &provider, &key)?;
            if json_out {
                print_json(&json!({"provider": provider, "stored": true}));
            } else {
                println!("Stored {provider} API key on this device (0600 file).");
                println!("It is never printed and never sent to the MyPulse server.");
            }
            Ok(())
        }
        AiCmd::ClearKey { provider } => {
            let cfg = load_config(paths)?;
            let provider = provider.unwrap_or_else(|| cfg.ai.provider.clone());
            let removed = summary::remove_api_key(paths, &provider)?;
            if json_out {
                print_json(&json!({"provider": provider, "removed": removed}));
            } else if removed {
                println!("Removed stored {provider} API key.");
            } else {
                println!("No stored {provider} API key.");
            }
            Ok(())
        }
    }
}

async fn cmd_summary(paths: &AppPaths, args: SummaryArgs, json_out: bool) -> Result<()> {
    if mypulse_protocol::events::SummaryScope::parse(&args.scope).is_none() {
        bail!("scope must be 'session', 'daily' or 'weekly'");
    }
    let v = call(
        paths,
        "summary.generate",
        json!({"session": args.session, "scope": args.scope}),
        90,
    )
    .await?;
    if json_out {
        print_json(&v);
    } else {
        println!(
            "AI summary generated ({} · {}):",
            v["provider"].as_str().unwrap_or(""),
            v["model"].as_str().unwrap_or("")
        );
        println!();
        println!("{}", v["text"].as_str().unwrap_or(""));
        println!();
        println!("Queued for sync; it appears on the dashboard after upload.");
    }
    Ok(())
}

async fn cmd_summaries(paths: &AppPaths, args: SummariesArgs, json_out: bool) -> Result<()> {
    let creds = auth::load_credentials(paths)?
        .ok_or_else(|| anyhow!("not logged in; run `mypulse login` first"))?;
    let cfg = load_config(paths)?;
    let client = auth::http_client(&cfg)?;
    let mut url = reqwest::Url::parse(&auth::endpoint(
        &creds.server_url,
        "/api/v1/mypulse/summaries",
    ))
    .context("build summaries URL")?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("limit", &args.limit.clamp(1, 200).to_string());
        if let Some(repo) = &args.repo {
            // Accept a local repository name as well as a repository id.
            let resolved = Store::open(&paths.db_file())
                .ok()
                .and_then(|store| store.find_repository(repo).ok())
                .map(|r| r.repository_id)
                .unwrap_or_else(|| repo.clone());
            pairs.append_pair("repository_id", &resolved);
        }
        if let Some(member) = &args.member {
            pairs.append_pair("member_id", member);
        }
        if let Some(scope) = &args.scope {
            pairs.append_pair("scope", scope);
        }
    }
    let resp = client
        .get(url)
        .bearer_auth(&creds.access_token)
        .send()
        .await
        .with_context(|| format!("cannot reach MyPulse server at {}", creds.server_url))?;
    if !resp.status().is_success() {
        bail!("server returned HTTP {}", resp.status().as_u16());
    }
    let v: Value = resp.json().await.context("parse summaries response")?;
    if json_out {
        print_json(&v);
    } else {
        let items = v["summaries"].as_array().cloned().unwrap_or_default();
        if items.is_empty() {
            println!("No AI summaries yet.");
            println!("Enable AI: mypulse ai enable && mypulse ai set-key, then finish a session or run `mypulse summary`.");
            return Ok(());
        }
        for s in items {
            println!(
                "[{}] {} · {} · {} ({})",
                s["scope"].as_str().unwrap_or("-"),
                human_ts(&s["occurred_at"]),
                s["member_name"].as_str().unwrap_or("-"),
                s["repository_name"].as_str().unwrap_or("no repository"),
                s["model"].as_str().unwrap_or("-")
            );
            println!("  {}", s["text"].as_str().unwrap_or(""));
            println!();
        }
    }
    Ok(())
}

async fn cmd_logout(paths: &AppPaths, json_out: bool) -> Result<()> {
    let config = load_config(paths).unwrap_or_default();
    let report = auth::logout(paths, &config).await?;
    let _ = call(paths, "credentials.reload", Value::Null, 2).await;
    if json_out {
        print_json(&serde_json::to_value(&report)?);
    } else if !report.had_credentials {
        println!("No stored credentials; nothing to do.");
    } else if report.server_revoked {
        println!("Device revoked on the server and local credentials removed.");
    } else {
        println!("Local credentials removed. Server: {}", report.server_note);
    }
    Ok(())
}

async fn cmd_start(paths: &AppPaths) -> Result<()> {
    if call(paths, "ping", Value::Null, 1).await.is_ok() {
        println!("MyPulse daemon is already running.");
        return Ok(());
    }
    let _ = load_config(paths)?;
    if service::installed_service_path(paths).is_some() {
        match service::service_start(paths) {
            Ok(true) => {
                if wait_until_running(paths, Duration::from_secs(15)).await {
                    println!("Started MyPulse via the installed service.");
                    return Ok(());
                }
                println!("Service start requested, but the daemon has not answered yet; check `mypulse status` and the log.");
                return Ok(());
            }
            Ok(false) => {}
            Err(e) => eprintln!("warning: service manager start failed ({e}); starting directly"),
        }
    }
    spawn_daemon(paths)?;
    if wait_until_running(paths, Duration::from_secs(15)).await {
        println!(
            "MyPulse daemon started (pid {}). Log: {}",
            std::fs::read_to_string(paths.pid_file())
                .unwrap_or_default()
                .trim(),
            paths.log_file().display()
        );
        Ok(())
    } else {
        let log_tail = std::fs::read_to_string(paths.log_file())
            .map(|s| {
                s.lines()
                    .rev()
                    .take(8)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        bail!("daemon did not start within 15s.\nLast log lines:\n{log_tail}")
    }
}

async fn cmd_stop(paths: &AppPaths, quiet: bool) -> Result<bool> {
    let running = call(paths, "ping", Value::Null, 1).await.is_ok();
    if service::installed_service_path(paths).is_some() {
        if let Ok(true) = service::service_stop(paths) {
            let stopped = wait_until_stopped(paths, Duration::from_secs(6)).await;
            let _ = std::fs::remove_file(paths.pid_file());
            if !quiet {
                if stopped || !running {
                    println!("Stopped MyPulse service.");
                } else {
                    println!("Stop requested via the service manager.");
                }
            }
            return Ok(stopped || !running);
        }
    }
    if !running {
        if !quiet {
            println!("MyPulse daemon is not running.");
        }
        return Ok(false);
    }
    let _ = call(paths, "shutdown", Value::Null, 2).await;
    let stopped = wait_until_stopped(paths, Duration::from_secs(6)).await;
    if !quiet {
        if stopped {
            println!("MyPulse daemon stopped.");
        } else {
            println!("Shutdown requested; the daemon is still exiting.");
        }
    }
    Ok(stopped)
}

async fn cmd_doctor(paths: &AppPaths, json_out: bool) -> Result<()> {
    match call(paths, "doctor", Value::Null, 20).await {
        Ok(report) => {
            if json_out {
                print_json(&report);
            } else {
                println!("MyPulse doctor");
                if let Some(checks) = report["checks"].as_array() {
                    for c in checks {
                        let ok = c["ok"] == true;
                        println!(
                            "  [{}] {}: {}",
                            if ok { " ok " } else { "FAIL" },
                            c["name"].as_str().unwrap_or("?"),
                            c["detail"].as_str().unwrap_or("")
                        );
                        if let Some(hint) = c["hint"].as_str() {
                            println!("         hint: {hint}");
                        }
                    }
                }
                let sync = &report["sync"];
                println!(
                    "  sync: state={} pending={} last_sync={}",
                    sync["state"].as_str().unwrap_or("-"),
                    sync["pending_events"],
                    human_ts(&sync["last_sync_at"])
                );
            }
            if report["ok"] != true {
                std::process::exit(1);
            }
            Ok(())
        }
        Err(_) => {
            // Daemon not running: run a reduced check set from the CLI.
            let mut checks: Vec<Value> = Vec::new();
            let cfg = AppConfig::load(&paths.config_file());
            checks.push(json!({
                "name": "daemon",
                "ok": false,
                "detail": "daemon is not running",
                "hint": "run: mypulse start",
            }));
            checks.push(json!({
                "name": "config",
                "ok": cfg.is_ok(),
                "detail": cfg.as_ref().map(|c| format!("{} ({} roots)", paths.config_file().display(), c.discovery.roots.len())).unwrap_or_else(|e| e.to_string()),
                "hint": if cfg.is_ok() { Value::Null } else { json!("run: mypulse init") },
            }));
            let creds = auth::load_credentials(paths).ok().flatten();
            checks.push(json!({
                "name": "credentials",
                "ok": creds.is_some(),
                "detail": creds.as_ref().map(|c| format!("member {} ({}), device {}", c.member.name, c.member.handle, c.device_id)).unwrap_or_else(|| "no device credentials".into()),
                "hint": if creds.is_some() { Value::Null } else { json!("run: mypulse login --token <token>") },
            }));
            if let Ok(c) = &cfg {
                if let Ok(client) = auth::http_client(c) {
                    let url = auth::endpoint(&c.server.url, "/healthz");
                    match client.get(&url).send().await {
                        Ok(resp) if resp.status().is_success() => checks.push(json!({
                            "name": "server_reachable", "ok": true, "detail": format!("{} responded", c.server.url), "hint": Value::Null
                        })),
                        Ok(resp) => checks.push(json!({
                            "name": "server_reachable", "ok": false, "detail": format!("HTTP {}", resp.status().as_u16()), "hint": Value::Null
                        })),
                        Err(e) => checks.push(json!({
                            "name": "server_reachable", "ok": false, "detail": format!("{}", e.without_url()), "hint": Value::Null
                        })),
                    }
                }
            }
            let report = json!({"ok": checks.iter().all(|c| c["name"] == "daemon" || c["ok"] == true), "checks": checks});
            if json_out {
                print_json(&report);
            } else {
                println!("MyPulse doctor (daemon offline)");
                for c in report["checks"].as_array().unwrap() {
                    println!(
                        "  [{}] {}: {}",
                        if c["ok"] == true { " ok " } else { "FAIL" },
                        c["name"].as_str().unwrap_or("?"),
                        c["detail"].as_str().unwrap_or("")
                    );
                    if let Some(hint) = c["hint"].as_str() {
                        println!("         hint: {hint}");
                    }
                }
            }
            Ok(())
        }
    }
}

async fn cmd_session(paths: &AppPaths, cmd: SessionCmd, json_out: bool) -> Result<()> {
    let cwd = current_dir_string();
    let (method, params) = match cmd {
        SessionCmd::Start {
            objective,
            step,
            workspace,
            issue,
            pr,
            session,
        } => (
            "session.start",
            json!({
                "objective": objective, "step": step,
                "cwd": workspace.map(|w| w.to_string_lossy().to_string()).or_else(|| cwd.clone()),
                "issue": issue, "pr": pr, "session": session, "source": "session-cli",
            }),
        ),
        SessionCmd::Update {
            session,
            step,
            objective,
            summary,
            issue,
            pr,
        } => {
            if step.is_none()
                && objective.is_none()
                && summary.is_none()
                && issue.is_none()
                && pr.is_none()
            {
                bail!("nothing to update; pass at least one of --step, --objective, --summary, --issue, --pr");
            }
            (
                "session.update",
                json!({"session": session, "step": step, "objective": objective, "summary": summary, "issue": issue, "pr": pr, "cwd": cwd}),
            )
        }
        SessionCmd::Block { session, reason } => (
            "session.block",
            json!({"session": session, "reason": reason, "cwd": cwd}),
        ),
        SessionCmd::Finish { session, summary } => (
            "session.finish",
            json!({"session": session, "summary": summary, "cwd": cwd}),
        ),
    };
    let result = call(paths, method, params, 10).await?;
    if json_out {
        print_json(&result);
        return Ok(());
    }
    let s = &result["session"];
    let id = s["session_id"].as_str().unwrap_or("-");
    match method {
        "session.start" => {
            if result["resumed"] == true {
                println!(
                    "Resumed session {id} ({})",
                    s["status"].as_str().unwrap_or("-")
                );
            } else {
                println!(
                    "Started session {id} in repository {} (workspace {})",
                    s["repository_id"].as_str().unwrap_or("none"),
                    s["workspace_id"]
                        .as_str()
                        .map(|w| short(w, 14))
                        .unwrap_or_else(|| "none".into())
                );
                if s["objective"].is_null() {
                    println!("  objective: unknown (set with --objective or `mypulse session update --objective ...`)");
                } else {
                    println!("  objective: {}", s["objective"].as_str().unwrap_or(""));
                }
            }
        }
        "session.update" => println!(
            "Updated session {id} ({})",
            s["status"].as_str().unwrap_or("-")
        ),
        "session.block" => println!(
            "Session {id} blocked: {}",
            s["blockers"]
                .as_array()
                .and_then(|b| b.last())
                .and_then(|v| v.as_str())
                .unwrap_or("-")
        ),
        "session.finish" => println!("Finished session {id}"),
        _ => print_json(&result),
    }
    Ok(())
}

async fn cmd_test(paths: &AppPaths, cmd: TestCmd, json_out: bool) -> Result<()> {
    let cwd = current_dir_string();
    let (method, params) = match cmd {
        TestCmd::Started {
            session,
            framework,
            target,
        } => (
            "test.started",
            json!({"session": session, "framework": framework, "target": target, "cwd": cwd}),
        ),
        TestCmd::Completed {
            session,
            framework,
            target,
            outcome,
            passed,
            failed,
            skipped,
            duration_ms,
            summary,
        } => (
            "test.completed",
            json!({"session": session, "framework": framework, "target": target, "outcome": outcome,
                   "passed": passed, "failed": failed, "skipped": skipped, "duration_ms": duration_ms,
                   "summary": summary, "cwd": cwd}),
        ),
    };
    let result = call(paths, method, params, 10).await?;
    if json_out {
        print_json(&result);
    } else if result["event_emitted"] == true {
        println!("Test result reported.");
    } else {
        println!("Test result recorded (not shared: paused or disabled by privacy settings).");
    }
    Ok(())
}

async fn cmd_hook(paths: &AppPaths, args: HookArgs, json_out: bool) -> Result<()> {
    let raw = if let Some(p) = args.payload.clone() {
        p
    } else if std::io::stdin().is_terminal() {
        String::new()
    } else {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    };
    let payload: Value = if raw.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(raw.trim()).unwrap_or_else(|_| json!({}))
    };
    let params = json!({
        "adapter": args.adapter,
        "event": args.event,
        "objective": args.objective,
        "session": args.session,
        "payload": payload,
        "cwd": current_dir_string(),
    });
    let result = call(paths, "hook.run", params, 10).await?;
    if json_out {
        print_json(&result);
    } else if let Some(results) = result["results"].as_array() {
        for r in results {
            if json_out {
                print_json(r);
            } else if let Some(skipped) = r["skipped"].as_str() {
                if std::env::var("MYPULSE_HOOK_STRICT").ok().as_deref() == Some("1") {
                    eprintln!("mypulse hook: skipped ({skipped})");
                }
            } else {
                println!(
                    "{} {} ({}{})",
                    if r["resumed"] == true {
                        "Resumed"
                    } else {
                        "Session"
                    },
                    r["session"]["session_id"].as_str().unwrap_or("-"),
                    r["status"].as_str().unwrap_or("-"),
                    r["coding"]["activity_state"]
                        .as_str()
                        .map(|s| format!(" / {s}"))
                        .unwrap_or_default()
                );
            }
        }
    }
    Ok(())
}

fn config_get(cfg: &AppConfig, key: &str) -> Result<Value> {
    let v = match key {
        "server.url" => json!(cfg.server.url),
        "device.name" => json!(cfg.device.name),
        "discovery.roots" => json!(cfg
            .discovery
            .roots
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect::<Vec<_>>()),
        "discovery.exclude" => json!(cfg.discovery.exclude),
        "discovery.share_outside_roots" => json!(cfg.discovery.share_outside_roots),
        "discovery.max_depth" => json!(cfg.discovery.max_depth),
        "discovery.max_repositories" => json!(cfg.discovery.max_repositories),
        "discovery.worktree_reconcile_seconds" => json!(cfg.discovery.worktree_reconcile_seconds),
        "discovery.repository_reconcile_minutes" => {
            json!(cfg.discovery.repository_reconcile_minutes)
        }
        "discovery.git_timeout_seconds" => json!(cfg.discovery.git_timeout_seconds),
        "discovery.max_concurrent_git" => json!(cfg.discovery.max_concurrent_git),
        "discovery.auto_scan_home" => json!(cfg.discovery.auto_scan_home),
        "discovery.max_scan_dirs" => json!(cfg.discovery.max_scan_dirs),
        "discovery.scan_time_budget_ms" => json!(cfg.discovery.scan_time_budget_ms),
        "privacy.share_file_paths" => json!(cfg.privacy.share_file_paths),
        "privacy.share_objectives" => json!(cfg.privacy.share_objectives),
        "privacy.share_summaries" => json!(cfg.privacy.share_summaries),
        "privacy.max_changed_files" => json!(cfg.privacy.max_changed_files),
        "privacy.max_summary_chars" => json!(cfg.privacy.max_summary_chars),
        "sync.flush_window_seconds" => json!(cfg.sync.flush_window_seconds),
        "sync.max_batch_size" => json!(cfg.sync.max_batch_size),
        "sync.heartbeat_seconds" => json!(cfg.sync.heartbeat_seconds),
        "sync.offline_timeout_seconds" => json!(cfg.sync.offline_timeout_seconds),
        "sync.offline_retention_days" => json!(cfg.sync.offline_retention_days),
        "sync.max_outbox_events" => json!(cfg.sync.max_outbox_events),
        "sync.backoff_base_ms" => json!(cfg.sync.backoff_base_ms),
        "sync.backoff_max_ms" => json!(cfg.sync.backoff_max_ms),
        "sync.request_timeout_seconds" => json!(cfg.sync.request_timeout_seconds),
        "watcher.debounce_seconds" => json!(cfg.watcher.debounce_seconds),
        "watcher.max_watched_workspaces" => json!(cfg.watcher.max_watched_workspaces),
        "session.stale_seconds" => json!(cfg.session.stale_seconds),
        "ai.enabled" => json!(cfg.ai.enabled),
        "ai.provider" => json!(cfg.ai.provider),
        "ai.model" => json!(cfg.ai.resolved_model()),
        "ai.api_base_url" => json!(cfg.ai.api_base_url.clone().unwrap_or_default()),
        "ai.summary_on_session_finish" => json!(cfg.ai.summary_on_session_finish),
        "ai.max_summary_chars" => json!(cfg.ai.max_summary_chars),
        "sharing.default_visibility" => json!(cfg.sharing.default_visibility()),
        "coding.enabled" => json!(cfg.coding.enabled),
        "coding.poll_seconds" => json!(cfg.coding.poll_seconds),
        "coding.active_window_seconds" => json!(cfg.coding.active_window_seconds),
        "coding.idle_after_seconds" => json!(cfg.coding.idle_after_seconds),
        "coding.abandoned_after_seconds" => json!(cfg.coding.abandoned_after_seconds),
        "coding.ignore" => json!(cfg.coding.ignore),
        "coding.providers.claude_code.enabled" => json!(cfg.coding.providers.claude_code.enabled),
        "coding.providers.codex.enabled" => json!(cfg.coding.providers.codex.enabled),
        "coding.providers.git_files.enabled" => json!(cfg.coding.providers.git_files.enabled),
        other => bail!("unknown config key '{other}'"),
    };
    Ok(v)
}

fn config_set(cfg: &mut AppConfig, key: &str, value: &str) -> Result<()> {
    let b = || -> Result<bool> {
        match value {
            "true" | "1" | "yes" => Ok(true),
            "false" | "0" | "no" => Ok(false),
            _ => bail!("expected true/false, got '{value}'"),
        }
    };
    let num = |v: &str| -> Result<u64> {
        v.parse::<u64>()
            .map_err(|_| anyhow!("expected a non-negative integer, got '{v}'"))
    };
    let list = |v: &str| -> Vec<String> {
        v.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    match key {
        "server.url" => cfg.server.url = value.trim_end_matches('/').to_string(),
        "device.name" => cfg.device.name = value.to_string(),
        "discovery.roots" => {
            let mut roots = Vec::new();
            for raw in list(value) {
                let expanded = if let Ok(rest) = Path::new(&raw).strip_prefix("~") {
                    dirs::home_dir().unwrap_or_default().join(rest)
                } else {
                    PathBuf::from(&raw)
                };
                roots.push(validate_scan_root(&expanded).map_err(|e| anyhow!(e))?);
            }
            if roots.is_empty() {
                bail!("discovery.roots cannot be empty");
            }
            cfg.discovery.roots = roots;
        }
        "discovery.exclude" => cfg.discovery.exclude = list(value),
        "discovery.share_outside_roots" => cfg.discovery.share_outside_roots = b()?,
        "discovery.max_depth" => cfg.discovery.max_depth = num(value)? as u32,
        "discovery.max_repositories" => cfg.discovery.max_repositories = num(value)? as usize,
        "discovery.worktree_reconcile_seconds" => {
            cfg.discovery.worktree_reconcile_seconds = num(value)?
        }
        "discovery.repository_reconcile_minutes" => {
            cfg.discovery.repository_reconcile_minutes = num(value)?
        }
        "discovery.git_timeout_seconds" => cfg.discovery.git_timeout_seconds = num(value)?,
        "discovery.max_concurrent_git" => cfg.discovery.max_concurrent_git = num(value)? as usize,
        "discovery.auto_scan_home" => cfg.discovery.auto_scan_home = b()?,
        "discovery.max_scan_dirs" => cfg.discovery.max_scan_dirs = num(value)? as usize,
        "discovery.scan_time_budget_ms" => cfg.discovery.scan_time_budget_ms = num(value)?,
        "privacy.share_file_paths" => cfg.privacy.share_file_paths = b()?,
        "privacy.share_objectives" => cfg.privacy.share_objectives = b()?,
        "privacy.share_summaries" => cfg.privacy.share_summaries = b()?,
        "privacy.max_changed_files" => cfg.privacy.max_changed_files = num(value)? as usize,
        "privacy.max_summary_chars" => cfg.privacy.max_summary_chars = num(value)? as usize,
        "sync.flush_window_seconds" => cfg.sync.flush_window_seconds = num(value)?,
        "sync.max_batch_size" => cfg.sync.max_batch_size = num(value)? as usize,
        "sync.heartbeat_seconds" => cfg.sync.heartbeat_seconds = num(value)?,
        "sync.offline_timeout_seconds" => cfg.sync.offline_timeout_seconds = num(value)?,
        "sync.offline_retention_days" => cfg.sync.offline_retention_days = num(value)?,
        "sync.max_outbox_events" => cfg.sync.max_outbox_events = num(value)? as usize,
        "sync.backoff_base_ms" => cfg.sync.backoff_base_ms = num(value)?,
        "sync.backoff_max_ms" => cfg.sync.backoff_max_ms = num(value)?,
        "sync.request_timeout_seconds" => cfg.sync.request_timeout_seconds = num(value)?,
        "watcher.debounce_seconds" => cfg.watcher.debounce_seconds = num(value)?,
        "watcher.max_watched_workspaces" => {
            cfg.watcher.max_watched_workspaces = num(value)? as usize
        }
        "session.stale_seconds" => cfg.session.stale_seconds = num(value)?,
        "ai.enabled" => cfg.ai.enabled = b()?,
        "ai.provider" => {
            let p = value.trim().to_ascii_lowercase();
            if p != "anthropic" && p != "openai" {
                bail!("ai.provider must be 'anthropic' or 'openai'");
            }
            cfg.ai.provider = p;
        }
        "ai.model" => cfg.ai.model = value.trim().to_string(),
        "ai.api_base_url" => {
            let v = value.trim();
            cfg.ai.api_base_url = if v.is_empty() {
                None
            } else {
                Some(v.to_string())
            };
        }
        "ai.summary_on_session_finish" => cfg.ai.summary_on_session_finish = b()?,
        "ai.max_summary_chars" => cfg.ai.max_summary_chars = num(value)? as usize,
        "coding.enabled" => cfg.coding.enabled = b()?,
        "coding.poll_seconds" => cfg.coding.poll_seconds = num(value)?,
        "coding.active_window_seconds" => cfg.coding.active_window_seconds = num(value)?,
        "coding.idle_after_seconds" => cfg.coding.idle_after_seconds = num(value)?,
        "coding.abandoned_after_seconds" => cfg.coding.abandoned_after_seconds = num(value)?,
        "coding.ignore" => cfg.coding.ignore = list(value),
        "coding.providers.claude_code.enabled" => cfg.coding.providers.claude_code.enabled = b()?,
        "coding.providers.codex.enabled" => cfg.coding.providers.codex.enabled = b()?,
        "coding.providers.git_files.enabled" => cfg.coding.providers.git_files.enabled = b()?,
        "sharing.default_visibility" => {
            let v = value.trim().to_ascii_lowercase();
            if v != "private" && v != "team" {
                bail!("sharing.default_visibility must be 'private' or 'team'");
            }
            cfg.sharing.default_visibility = v;
        }
        other => bail!("unknown config key '{other}'"),
    }
    Ok(())
}

async fn cmd_config(paths: &AppPaths, cmd: Option<ConfigCmd>, json_out: bool) -> Result<()> {
    match cmd.unwrap_or(ConfigCmd::Show) {
        ConfigCmd::Path => {
            println!("{}", paths.config_file().display());
            Ok(())
        }
        ConfigCmd::Show => {
            let cfg = load_config(paths)?;
            if json_out {
                print_json(&json!({
                    "config": cfg,
                    "paths": {
                        "home": paths.home,
                        "config": paths.config_file(),
                        "database": paths.db_file(),
                        "socket": paths.socket_file(),
                        "log": paths.log_file(),
                    },
                    "credentials": "stored in OS credential store, not in config",
                }));
            } else {
                println!("{}", toml::to_string_pretty(&cfg)?);
                println!("# home:   {}", paths.home.display());
                println!("# config: {}", paths.config_file().display());
                println!("# db:     {}", paths.db_file().display());
                println!("# credentials are stored in the OS credential store (not in this file)");
            }
            Ok(())
        }
        ConfigCmd::Get { key } => {
            let cfg = load_config(paths)?;
            let v = config_get(&cfg, &key)?;
            match v {
                Value::String(s) => println!("{s}"),
                other => println!("{}", serde_json::to_string(&other)?),
            }
            Ok(())
        }
        ConfigCmd::Set { key, value } => {
            let mut cfg = load_config(paths)?;
            config_set(&mut cfg, &key, &value)?;
            cfg.validate()?;
            cfg.save(&paths.config_file())?;
            println!("Updated {key}. Restart the daemon to apply: mypulse restart");
            Ok(())
        }
    }
}

fn print_repositories(v: &Value) {
    let items = v["repositories"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        println!("No repositories discovered yet. Run `mypulse discover` or check `mypulse config get discovery.roots`.");
        return;
    }
    println!(
        "{:<22} {:<26} {:<32} {:<8} {:>4} {:>5}  LOCAL PATH",
        "NAME", "REPOSITORY_ID", "REMOTE", "SHARING", "WTS", "DIRTY"
    );
    for r in items {
        println!(
            "{:<22} {:<26} {:<32} {:<8} {:>4} {:>5}  {}",
            short(r["name"].as_str().unwrap_or("-"), 22),
            short(r["repository_id"].as_str().unwrap_or("-"), 26),
            short(r["canonical_remote"].as_str().unwrap_or("(local only)"), 32),
            r["visibility"].as_str().unwrap_or("team"),
            r["worktrees"],
            r["dirty_worktrees"],
            r["local_path"].as_str().unwrap_or("-")
        );
    }
}

fn print_worktrees(v: &Value) {
    let items = v["worktrees"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        println!("No worktrees discovered yet.");
        return;
    }
    println!(
        "{:<14} {:<14} {:<24} {:<8} {:<28} LOCAL PATH",
        "WORKSPACE", "REPO", "BRANCH", "STATE", "AHEAD/BEHIND"
    );
    for w in items {
        let branch = if w["detached"] == true {
            format!(
                "(detached {})",
                short(w["head_commit"].as_str().unwrap_or(""), 7)
            )
        } else {
            w["branch"].as_str().unwrap_or("(unborn)").to_string()
        };
        let state = if w["has_uncommitted_changes"] == true {
            format!(
                "M{} S{} ?{} +{} -{}",
                w["modified_files"],
                w["staged_files"],
                w["untracked_files"],
                w["added_lines"],
                w["deleted_lines"]
            )
        } else {
            "clean".to_string()
        };
        let ab = match (w["ahead"].as_u64(), w["behind"].as_u64()) {
            (Some(a), Some(b)) => format!("+{a}/-{b}"),
            _ => "-".to_string(),
        };
        let mut flags = Vec::new();
        if w["is_main"] == true {
            flags.push("main");
        }
        if w["shared"] != true {
            flags.push("not-shared(outside-roots)");
        }
        let suffix = if flags.is_empty() {
            String::new()
        } else {
            format!("  [{}]", flags.join(","))
        };
        println!(
            "{:<14} {:<14} {:<24} {:<8} {:<28} {}{}",
            short(w["workspace_id"].as_str().unwrap_or("-"), 14),
            short(w["repository_name"].as_str().unwrap_or("-"), 14),
            short(&branch, 24),
            short(&state, 8),
            ab,
            w["local_path"].as_str().unwrap_or("-"),
            suffix
        );
    }
}

fn print_sessions(v: &Value) {
    let items = v["sessions"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        println!(
            "No sessions{}",
            if v["count"] == 0 {
                " found. Start one with `mypulse session start --objective \"...\"`."
            } else {
                ""
            }
        );
        return;
    }
    println!(
        "{:<10} {:<22} {:<12} {:<30} {:<26} REPO",
        "STATUS", "SESSION", "SOURCE", "OBJECTIVE", "CURRENT STEP"
    );
    for s in items {
        let objective = s["objective"].as_str().unwrap_or("unknown");
        let step = s["current_step"].as_str().unwrap_or("-");
        let blockers = s["blockers"].as_array().map(|b| b.len()).unwrap_or(0);
        let step_display = if blockers > 0 {
            format!("{step} [blocked x{blockers}]")
        } else {
            step.to_string()
        };
        println!(
            "{:<10} {:<22} {:<12} {:<30} {:<26} {}",
            s["status"].as_str().unwrap_or("-"),
            short(s["session_id"].as_str().unwrap_or("-"), 22),
            short(s["source"].as_str().unwrap_or("-"), 12),
            short(objective, 30),
            short(&step_display, 26),
            s["repository_id"]
                .as_str()
                .map(|r| short(r, 18))
                .unwrap_or_else(|| "-".into())
        );
    }
}

fn print_sync_status(v: &Value) {
    println!("Sync state: {}", v["state"].as_str().unwrap_or("-"));
    println!(
        "Authenticated: {}  Member: {}  Server: {}",
        if v["authenticated"] == true {
            "yes"
        } else {
            "no"
        },
        v["member"].as_str().unwrap_or("-"),
        v["server_url"].as_str().unwrap_or("-")
    );
    println!(
        "Pending events: {}  oldest: {}",
        v["pending_events"],
        human_ts(&v["oldest_pending_at"])
    );
    println!(
        "Last sync: {}  last attempt: {}  next retry: {}",
        human_ts(&v["last_sync_at"]),
        human_ts(&v["last_attempt_at"]),
        human_ts(&v["next_retry_at"])
    );
    println!(
        "Last error: {}",
        v["last_error"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("-")
    );
    println!(
        "Sent: {} events / {} bytes  rejected: {}  dropped(expired/capacity): {}/{}",
        v["events_sent"],
        v["bytes_sent"],
        v["rejected_events"],
        v["expired_dropped"],
        v["capacity_dropped"]
    );
}

fn offline_coding_status(paths: &AppPaths) -> Value {
    let cfg = AppConfig::load(&paths.config_file()).unwrap_or_default();
    let store = Store::open(&paths.db_file()).ok();
    let hooks = mypulse_core::coding::hooks::status_all();
    let mut providers = Vec::new();
    for (name, config_enabled) in [
        (
            "claude-code",
            cfg.coding.enabled && cfg.coding.providers.claude_code.enabled,
        ),
        (
            "codex",
            cfg.coding.enabled && cfg.coding.providers.codex.enabled,
        ),
        (
            "git-files",
            cfg.coding.enabled && cfg.coding.providers.git_files.enabled,
        ),
    ] {
        let override_val = store.as_ref().and_then(|s| {
            s.meta_get(&format!("coding.provider.{name}.enabled"))
                .ok()
                .flatten()
        });
        let enabled = cfg.coding.enabled
            && match override_val.as_deref() {
                Some("false") => false,
                Some("true") => true,
                _ => config_enabled,
            };
        providers.push(json!({
            "name": name,
            "enabled": enabled,
            "config_enabled": config_enabled,
            "hooks": match name {
                "claude-code" => hooks["claude"].clone(),
                "codex" => hooks["codex"].clone(),
                _ => Value::Null,
            },
        }));
    }
    let repos = store
        .as_ref()
        .and_then(|s| s.list_repositories(false).ok())
        .unwrap_or_default();
    let projects: Vec<Value> = repos
        .iter()
        .map(|r| {
            json!({
                "repository_id": r.repository_id,
                "local_repository_id": r.local_repository_id,
                "name": r.name,
                "local_path": r.main_path,
                "coding_enabled": store
                    .as_ref()
                    .map(|s| s.coding_project_enabled(&r.local_repository_id).unwrap_or(true))
                    .unwrap_or(true),
            })
        })
        .collect();
    json!({
        "enabled": cfg.coding.enabled,
        "daemon_running": false,
        "providers": providers,
        "projects": projects,
        "config": {
            "poll_seconds": cfg.coding.poll_seconds,
            "active_window_seconds": cfg.coding.active_window_seconds,
            "idle_after_seconds": cfg.coding.idle_after_seconds,
            "abandoned_after_seconds": cfg.coding.abandoned_after_seconds,
            "ignore": cfg.coding.ignore,
        },
        "hooks": hooks,
        "paths": {
            "home": paths.home,
            "claude_config_dir": mypulse_core::coding::claude_config_dir(),
            "codex_home": mypulse_core::coding::codex_home_dir(),
        },
    })
}

async fn fetch_coding_status(paths: &AppPaths) -> Value {
    match call(paths, "coding.status", Value::Null, 5).await {
        Ok(mut v) => {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("daemon_running".into(), json!(true));
            }
            v
        }
        Err(_) => offline_coding_status(paths),
    }
}

fn print_coding_status(v: &Value) {
    println!(
        "Coding activity: {}  (daemon: {})",
        if v["enabled"] == true {
            "enabled"
        } else {
            "disabled"
        },
        if v["daemon_running"] == true {
            "running"
        } else {
            "stopped (diagnostics unavailable)"
        }
    );
    if let Some(cfg) = v.get("config") {
        println!(
            "  poll {}s · active window {}s · idle after {}s · abandon after {}s",
            cfg["poll_seconds"],
            cfg["active_window_seconds"],
            cfg["idle_after_seconds"],
            cfg["abandoned_after_seconds"]
        );
        if let Some(ignore) = cfg["ignore"].as_array() {
            if !ignore.is_empty() {
                println!(
                    "  ignore rules: {}",
                    ignore
                        .iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
    }
    if let Some(providers) = v["providers"].as_array() {
        for p in providers {
            let name = p["name"].as_str().unwrap_or("-");
            println!(
                "\n  [{}] {}  ({})",
                if p["enabled"] == true { "ON " } else { "OFF" },
                name,
                p["mode"].as_str().unwrap_or("")
            );
            if let Some(h) = p.get("hooks").filter(|h| !h.is_null()) {
                println!(
                    "    hooks: {} · {} managed · {} foreign · path {}",
                    if h["installed"] == true {
                        "installed"
                    } else {
                        "not installed"
                    },
                    h["managed_hooks"].as_u64().unwrap_or(0),
                    h["foreign_hooks"].as_u64().unwrap_or(0),
                    h["path"].as_str().unwrap_or("-")
                );
                if let Some(note) = h["note"].as_str().filter(|n| !n.is_empty()) {
                    println!("    note: {note}");
                }
            }
            if let Some(obs) = p.get("observer").filter(|o| o.is_object()) {
                if let Some(n) = obs["entries_observed"]
                    .as_u64()
                    .or_else(|| obs["sessions_observed"].as_u64())
                {
                    println!("    observer: {n} live/recent entries");
                }
            }
        }
    }
    if let Some(projects) = v["projects"].as_array() {
        if !projects.is_empty() {
            println!("\n  projects:");
            for p in projects {
                println!(
                    "    {} {} ({})",
                    if p["coding_enabled"] == true {
                        "✓"
                    } else {
                        "✗"
                    },
                    p["name"].as_str().unwrap_or("-"),
                    p["repository_id"].as_str().unwrap_or("-")
                );
            }
        }
    }
    if let Some(tools) = v.get("tools") {
        println!("\n  detected tools:");
        for (name, t) in [("claude", &tools["claude"]), ("codex", &tools["codex"])] {
            if t["installed"] == true {
                println!(
                    "    {name}: {}",
                    t["version"].as_str().unwrap_or("installed")
                );
            } else {
                println!("    {name}: not found");
            }
        }
    }
}

async fn cmd_providers(paths: &AppPaths, cmd: ProvidersCmd, json_out: bool) -> Result<()> {
    match cmd {
        ProvidersCmd::List => {
            let mut v = fetch_coding_status(paths).await;
            if let Some(obj) = v.as_object_mut() {
                obj.insert("tools".into(), mypulse_core::coding::hooks::detect_tools());
            }
            if json_out {
                print_json(&v);
            } else {
                print_coding_status(&v);
            }
        }
        ProvidersCmd::Enable { provider } => {
            set_provider(paths, &provider, true, json_out).await?;
        }
        ProvidersCmd::Disable { provider } => {
            set_provider(paths, &provider, false, json_out).await?;
        }
    }
    Ok(())
}

async fn set_provider(
    paths: &AppPaths,
    provider: &str,
    enable: bool,
    json_out: bool,
) -> Result<()> {
    if !mypulse_core::coding::provider_name_valid(provider) {
        bail!(
            "unknown provider '{provider}' (expected one of {:?})",
            mypulse_core::coding::PROVIDER_NAMES
        );
    }
    if call(
        paths,
        "coding.provider.set",
        json!({"provider": provider, "enabled": enable}),
        5,
    )
    .await
    .is_err()
    {
        let store = Store::open(&paths.db_file())?;
        store.meta_set(
            &format!("coding.provider.{provider}.enabled"),
            if enable { "true" } else { "false" },
        )?;
    }
    if json_out {
        let mut v = fetch_coding_status(paths).await;
        if let Some(obj) = v.as_object_mut() {
            obj.insert("updated".into(), json!(provider));
            obj.insert("updated_enabled".into(), json!(enable));
        }
        print_json(&v);
    } else {
        println!(
            "Provider '{provider}' {}.",
            if enable {
                "enabled (restored)"
            } else {
                "disabled — its collection stops immediately"
            }
        );
        println!("Hooks already installed stay in place and become no-ops while disabled; use `mypulse hooks uninstall {provider}` to remove them.");
    }
    Ok(())
}

async fn cmd_coding(paths: &AppPaths, cmd: CodingCmd, json_out: bool) -> Result<()> {
    match cmd {
        CodingCmd::Status => {
            let mut v = fetch_coding_status(paths).await;
            if let Some(obj) = v.as_object_mut() {
                obj.insert("tools".into(), mypulse_core::coding::hooks::detect_tools());
            }
            if json_out {
                print_json(&v);
            } else {
                print_coding_status(&v);
            }
        }
        CodingCmd::Projects => {
            let v = fetch_coding_status(paths).await;
            if json_out {
                print_json(&v["projects"]);
            } else {
                println!("Per-project coding-activity collection:");
                for p in v["projects"].as_array().cloned().unwrap_or_default() {
                    println!(
                        "  {} {}  [{}]  {}",
                        if p["coding_enabled"] == true {
                            "ON "
                        } else {
                            "OFF"
                        },
                        p["name"].as_str().unwrap_or("-"),
                        p["repository_id"].as_str().unwrap_or("-"),
                        p["local_path"].as_str().unwrap_or("")
                    );
                }
            }
        }
        CodingCmd::Project {
            repo,
            enable,
            disable,
        } => {
            if enable == disable {
                bail!("specify exactly one of --enable or --disable");
            }
            let v = match call(
                paths,
                "coding.project.set",
                json!({"repo": repo, "enabled": enable}),
                5,
            )
            .await
            {
                Ok(v) => v,
                Err(_) => {
                    let store = Store::open(&paths.db_file())?;
                    let r = store.find_repository(&repo)?;
                    store.set_coding_project_enabled(&r.local_repository_id, enable)?;
                    offline_coding_status(paths)
                }
            };
            if json_out {
                print_json(&v);
            } else {
                println!(
                    "Coding-activity collection for '{repo}' {}.",
                    if enable { "enabled" } else { "disabled" }
                );
            }
        }
        CodingCmd::Ignore { add, remove, clear } => {
            let mut cfg = AppConfig::load(&paths.config_file())?;
            if clear {
                cfg.coding.ignore.clear();
            }
            if let Some(rule) = add {
                let rule = rule.trim().to_string();
                if rule.is_empty() {
                    bail!("ignore rule must not be empty");
                }
                if !cfg.coding.ignore.contains(&rule) {
                    cfg.coding.ignore.push(rule);
                }
            }
            if let Some(rule) = remove {
                cfg.coding.ignore.retain(|r| r != rule.trim());
            }
            cfg.save(&paths.config_file())?;
            if json_out {
                print_json(&json!({"ignore": cfg.coding.ignore}));
            } else {
                println!("Ignore rules: {:?}", cfg.coding.ignore);
                println!("Restart the daemon (`mypulse restart`) for ignore-rule changes to take effect.");
            }
        }
    }
    Ok(())
}

async fn cmd_hooks(paths: &AppPaths, cmd: HooksCmd, json_out: bool) -> Result<()> {
    use mypulse_core::coding::hooks;
    match cmd {
        HooksCmd::Status => {
            let v = json!({
                "hooks": hooks::status_all(),
                "tools": hooks::detect_tools(),
            });
            if json_out {
                print_json(&v);
            } else {
                for (name, key) in [("Claude Code", "claude"), ("Codex", "codex")] {
                    let h = &v["hooks"][key];
                    println!(
                        "{name}: {} — {}",
                        if h["installed"] == true {
                            "installed"
                        } else {
                            "not installed"
                        },
                        h["path"].as_str().unwrap_or("-")
                    );
                    if h["installed"] == true {
                        println!(
                            "  managed hooks: {}  foreign hooks preserved: {}  complete: {}",
                            h["managed_hooks"], h["foreign_hooks"], h["complete"]
                        );
                        if let Some(note) = h["note"].as_str().filter(|n| !n.is_empty()) {
                            println!("  note: {note}");
                        }
                    }
                }
                let tools = &v["tools"];
                println!(
                    "Detected: claude {} · codex {}",
                    tools["claude"]["version"].as_str().unwrap_or("not found"),
                    tools["codex"]["version"].as_str().unwrap_or("not found")
                );
            }
        }
        HooksCmd::Install { adapter } => {
            let exe = std::env::current_exe().context("resolve current mypulse executable")?;
            let res = match adapter.as_str() {
                "claude-code" => {
                    let cmd = hooks::managed_command(&exe, &paths.home, "claude-code");
                    hooks::install_claude_at(&hooks::claude_settings_path(), &cmd)?
                }
                "codex" => {
                    let cmd = hooks::managed_command(&exe, &paths.home, "codex");
                    hooks::install_codex_at(&hooks::codex_hooks_path(), &cmd)?
                }
                other => bail!("unknown adapter '{other}' (expected claude-code or codex)"),
            };
            if json_out {
                print_json(&res);
            } else {
                println!(
                    "Installed MyPulse hooks for {} in {} ({} events; {} replaced).",
                    adapter,
                    res["path"].as_str().unwrap_or("-"),
                    res["managed_entries"],
                    res["replaced_managed_entries"]
                );
                if let Some(b) = res["backup"].as_str() {
                    println!("Backup of your previous file: {b}");
                }
                println!("Existing settings and non-MyPulse hooks were preserved. Make sure the daemon is running (`mypulse status`).");
                if adapter == "codex" {
                    println!("Codex requires trust for non-managed hooks: start `codex`, open /hooks and trust the MyPulse hook (or run codex with --dangerously-bypass-hook-trust in automation).");
                }
            }
        }
        HooksCmd::Uninstall { adapter } => {
            let res = match adapter.as_str() {
                "claude-code" => hooks::uninstall_claude_at(&hooks::claude_settings_path())?,
                "codex" => hooks::uninstall_codex_at(&hooks::codex_hooks_path())?,
                other => bail!("unknown adapter '{other}' (expected claude-code or codex)"),
            };
            if json_out {
                print_json(&res);
            } else if res["changed"] == true {
                println!(
                    "Removed {} MyPulse-managed hook(s) for {adapter} from {}. Other settings and hooks were preserved.",
                    res["removed"], res["path"].as_str().unwrap_or("-")
                );
            } else {
                println!(
                    "No MyPulse-managed hooks found for {adapter} in {}.",
                    res["path"].as_str().unwrap_or("-")
                );
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let json_out = cli.json;
    let paths = match resolve_paths(cli.home) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    };
    let is_hook = matches!(&cli.command, Command::Hook(_));
    let result: Result<()> = async {
        match cli.command {
        Command::Daemon => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
                )
                .with_writer(std::io::stderr)
                .with_target(false)
                .compact()
                .init();
            mypulse_core::daemon::run_daemon(paths).await
        }
        Command::Init(args) => cmd_init(&paths, args, json_out).await,
        Command::Login(args) => cmd_login(&paths, args, json_out).await,
        Command::Logout => cmd_logout(&paths, json_out).await,
        Command::Install => match service::install_service(&paths) {
            Ok((path, msg)) => {
                println!("{msg} ({})", path.display());
                if wait_until_running(&paths, Duration::from_secs(15)).await {
                    println!("Daemon is running.");
                } else {
                    println!("Installed. The daemon has not answered yet; inspect `mypulse status` or {}", paths.log_file().display());
                }
                Ok(())
            }
            Err(e) => Err(e),
        },
        Command::Uninstall => {
            let (path, msg) = service::uninstall_service(&paths)?;
            println!("{msg}{}", path.map(|p| format!(" ({})", p.display())).unwrap_or_default());
            if call(&paths, "ping", Value::Null, 1).await.is_ok() {
                let _ = cmd_stop(&paths, true).await;
                println!("Also stopped the running daemon.");
            }
            Ok(())
        }
        Command::Start => cmd_start(&paths).await,
        Command::Stop => {
            cmd_stop(&paths, false).await?;
            Ok(())
        }
        Command::Restart => {
            cmd_stop(&paths, true).await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            cmd_start(&paths).await
        }
        Command::Status => {
            let v = match call(&paths, "status", Value::Null, 5).await {
                Ok(v) => v,
                Err(_) => mypulse_core::daemon::offline_status(&paths),
            };
            if json_out {
                print_json(&v);
            } else {
                print_status(&v);
            }
            Ok(())
        }
        Command::Doctor => cmd_doctor(&paths, json_out).await,
        Command::Discover => {
            let v = call(&paths, "discover", Value::Null, 120).await?;
            if json_out {
                print_json(&v);
            } else {
                println!(
                    "Discovery complete in {} ms: {} repositories, {} worktrees ({} new, {} removed, {} outside roots), {} directories scanned{}",
                    v["duration_ms"], v["repositories_seen"], v["worktrees_seen"], v["worktrees_added"], v["worktrees_removed"], v["worktrees_outside_roots"], v["dirs_scanned"],
                    if v["truncated"].as_bool().unwrap_or(false) { " (scan budget reached)" } else { "" }
                );
                if let Some(roots) = v["roots_scanned"].as_array() {
                    println!("  scanned roots: {}", roots.iter().filter_map(|r| r.as_str()).collect::<Vec<_>>().join(", "));
                }
                if let Some(errors) = v["errors"].as_array() {
                    for e in errors {
                        println!("  note: {}", e.as_str().unwrap_or(""));
                    }
                }
            }
            Ok(())
        }
        Command::Repositories => {
            let v = call(&paths, "repositories", Value::Null, 10).await?;
            if json_out {
                print_json(&v);
            } else {
                print_repositories(&v);
            }
            Ok(())
        }
        Command::Worktrees => {
            let v = call(&paths, "worktrees", Value::Null, 10).await?;
            if json_out {
                print_json(&v);
            } else {
                print_worktrees(&v);
            }
            Ok(())
        }
        Command::Sessions { all } => {
            let v = call(&paths, "sessions", json!({"all": all}), 10).await?;
            if json_out {
                print_json(&v);
            } else {
                print_sessions(&v);
            }
            Ok(())
        }
        Command::Config { cmd } => cmd_config(&paths, cmd, json_out).await,
        Command::Share(args) => cmd_share(&paths, args, json_out).await,
        Command::Ai { cmd } => cmd_ai(&paths, cmd, json_out).await,
        Command::Summary(args) => cmd_summary(&paths, args, json_out).await,
        Command::Summaries(args) => cmd_summaries(&paths, args, json_out).await,
        Command::Pause => {
            let v = call(&paths, "pause", Value::Null, 5).await?;
            if json_out {
                print_json(&v);
            } else {
                println!("Paused. No events are collected or synced; pending events: {}", v["pending_events"]);
                println!("Run `mypulse resume` to continue (a fresh snapshot reconciles state).");
            }
            Ok(())
        }
        Command::Resume => {
            let v = call(&paths, "resume", Value::Null, 5).await?;
            if json_out {
                print_json(&v);
            } else {
                println!("Resumed. A fresh state snapshot will be sent for reconciliation.");
            }
            Ok(())
        }
        Command::Sync { cmd } => match cmd {
            SyncCmd::Status => {
                let v = match call(&paths, "sync.status", Value::Null, 5).await {
                    Ok(v) => v,
                    Err(_) => {
                        if let Ok(store) = Store::open(&paths.db_file()) {
                            let snap = store.sync_snapshot();
                            let stats = store.outbox_stats().unwrap_or_default();
                            json!({
                                "state": "daemon-stopped",
                                "authenticated": auth::load_credentials(&paths).ok().flatten().is_some(),
                                "member": auth::load_credentials(&paths).ok().flatten().map(|c| c.member.name),
                                "server_url": load_config(&paths).map(|c| c.server.url).unwrap_or_default(),
                                "pending_events": stats.pending,
                                "oldest_pending_at": stats.oldest_pending_at,
                                "last_sync_at": snap.last_sync_at,
                                "last_attempt_at": snap.last_attempt_at,
                                "next_retry_at": Value::Null,
                                "last_error": snap.last_error,
                                "events_sent": snap.events_sent,
                                "bytes_sent": snap.bytes_sent,
                                "rejected_events": stats.rejected,
                                "expired_dropped": stats.expired_dropped,
                                "capacity_dropped": stats.capacity_dropped,
                            })
                        } else {
                            bail!("daemon is not running and local store could not be opened")
                        }
                    }
                };
                if json_out {
                    print_json(&v);
                } else {
                    print_sync_status(&v);
                }
                Ok(())
            }
            SyncCmd::Flush => {
                let v = call(&paths, "sync.flush", Value::Null, 20).await?;
                if json_out {
                    print_json(&v);
                } else {
                    let remaining = v["flush_remaining"].as_u64().unwrap_or(0);
                    if remaining == 0 {
                        println!("Flushed: all pending events acknowledged by the server.");
                    } else {
                        println!(
                            "Flush incomplete: {} events still pending (state: {}, last error: {})",
                            remaining,
                            v["state"].as_str().unwrap_or("-"),
                            v["last_error"].as_str().filter(|s| !s.is_empty()).unwrap_or("-")
                        );
                    }
                    print_sync_status(&v);
                }
                Ok(())
            }
        },
        Command::Session { cmd } => cmd_session(&paths, cmd, json_out).await,
        Command::Test { cmd } => cmd_test(&paths, cmd, json_out).await,
        Command::Hook(args) => cmd_hook(&paths, args, json_out).await,
        Command::Providers { cmd } => {
            cmd_providers(&paths, cmd.unwrap_or(ProvidersCmd::List), json_out).await
        }
        Command::Coding { cmd } => {
            cmd_coding(&paths, cmd.unwrap_or(CodingCmd::Status), json_out).await
        }
        Command::Hooks { cmd } => cmd_hooks(&paths, cmd, json_out).await,
        }
    }
    .await;
    if let Err(e) = result {
        if is_hook {
            // Hooks must never break the host coding agent.
            eprintln!("mypulse hook: {e:#}");
            if std::env::var("MYPULSE_HOOK_STRICT").ok().as_deref() == Some("1") {
                std::process::exit(1);
            }
            return;
        }
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
    let _ = AGENT_VERSION;
}
