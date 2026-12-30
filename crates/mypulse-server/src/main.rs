//! MyPulse reference server CLI: `serve` plus operator commands that operate
//! directly on the server database.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use clap::{Parser, Subcommand};
use mypulse_server::auth;
use mypulse_server::config::ServerConfig;
use mypulse_server::db::Db;
use mypulse_server::projection::fmt_ts;
use rusqlite::{params, OptionalExtension};

#[derive(Debug, Parser)]
#[command(
    name = "mypulse-server",
    version,
    about = "MyPulse reference dashboard server"
)]
struct Cli {
    /// Path to the server SQLite database
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the HTTP server (dashboard + /api/v1/mypulse/*)
    Serve {
        /// Listen address, e.g. 127.0.0.1:8787 or 0.0.0.0:8787
        #[arg(long)]
        bind: Option<String>,
        /// Admin token for admin API endpoints (defaults to MYPULSE_ADMIN_TOKEN)
        #[arg(long)]
        admin_token: Option<String>,
        /// Require this token for dashboard/read endpoints (Bearer or ?token=)
        #[arg(long)]
        dashboard_token: Option<String>,
        /// GitHub webhook secret (HMAC-SHA256)
        #[arg(long)]
        github_webhook_secret: Option<String>,
    },
    /// Manage team members
    Member {
        #[command(subcommand)]
        cmd: MemberCmd,
    },
    /// Manage one-time enrollment tokens
    Token {
        #[command(subcommand)]
        cmd: TokenCmd,
    },
    /// List or revoke devices
    Device {
        #[command(subcommand)]
        cmd: DeviceCmd,
    },
    /// Manage project access control lists
    Project {
        #[command(subcommand)]
        cmd: ProjectCmd,
    },
}

#[derive(Debug, Subcommand)]
enum MemberCmd {
    /// Create a member and print its first one-time enrollment token
    Add {
        #[arg(long)]
        name: String,
        #[arg(long)]
        handle: String,
        /// GitHub login to link push/PR/issue activity to this member
        #[arg(long)]
        github: Option<String>,
    },
    /// List members
    List,
}

#[derive(Debug, Subcommand)]
enum TokenCmd {
    /// Create an additional enrollment token for a member (handle or id)
    Create {
        #[arg(long)]
        member: String,
        #[arg(long, default_value = "additional-device")]
        label: String,
    },
}

#[derive(Debug, Subcommand)]
enum DeviceCmd {
    /// List registered devices
    List,
    /// Revoke a device immediately
    Revoke {
        #[arg(long)]
        device: String,
    },
}

#[derive(Debug, Subcommand)]
enum ProjectCmd {
    /// Restrict a repository to explicitly granted members
    Restrict {
        #[arg(long)]
        repo: String,
    },
    /// Remove restrictions and all grants
    Open {
        #[arg(long)]
        repo: String,
    },
    /// Grant a member access to a restricted repository
    Grant {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        member: String,
    },
    /// Revoke a member's access
    Revoke {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        member: String,
    },
    /// Show ACL state for a repository (or all repositories)
    List {
        #[arg(long)]
        repo: Option<String>,
    },
}

fn resolve_db(cli_db: Option<PathBuf>) -> PathBuf {
    cli_db.unwrap_or_else(|| ServerConfig::from_env().db_path)
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let cli = Cli::parse();
    let db_path = resolve_db(cli.db);
    match cli.command {
        Command::Serve {
            bind,
            admin_token,
            dashboard_token,
            github_webhook_secret,
        } => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
                )
                .with_target(false)
                .compact()
                .init();
            let mut config = ServerConfig::from_env().with_db(db_path.clone());
            if let Some(bind) = bind {
                config.bind = bind;
            }
            if let Some(t) = admin_token {
                config.admin_token = Some(t);
            }
            if let Some(t) = dashboard_token {
                config.dashboard_token = Some(t);
            }
            if let Some(s) = github_webhook_secret {
                config.github_webhook_secret = Some(s);
            }
            let running = mypulse_server::start(config.clone()).await?;
            println!("MyPulse server listening on {}", running.base_url());
            println!("  Dashboard: {}dashboard", running.base_url());
            println!("  Database:  {}", running.db_path.display());
            println!(
                "  Dashboard auth: {}   Admin API: {}   GitHub webhook: {}",
                if config.dashboard_token.is_some() {
                    "token required"
                } else {
                    "open (loopback / trusted network)"
                },
                if config.admin_token.is_some() {
                    "enabled"
                } else {
                    "disabled (set MYPULSE_ADMIN_TOKEN)"
                },
                if config.github_webhook_secret.is_some() {
                    "enabled"
                } else {
                    "disabled"
                }
            );
            println!(
                "  Webhook URL: {}/api/v1/mypulse/github/webhook",
                config
                    .public_url
                    .clone()
                    .unwrap_or_else(|| running.base_url())
            );
            println!("Press Ctrl+C to stop.");
            let _ = tokio::signal::ctrl_c().await;
            running.shutdown().await;
            Ok(())
        }
        other => {
            let db = Db::open(&db_path)?;
            let conn = db.lock();
            match other {
                Command::Serve { .. } => unreachable!(),
                Command::Member { cmd } => match cmd {
                    MemberCmd::Add {
                        name,
                        handle,
                        github,
                    } => {
                        let (id, token) =
                            auth::create_member(&conn, &name, &handle, github.as_deref())
                                .map_err(|e| anyhow::anyhow!(e))?;
                        println!("Created member {} ({})", name, handle);
                        println!("  member_id: {id}");
                        println!("  enrollment_token: {token}");
                        println!("  The token is shown once and registers a single device.");
                        println!("  Client: mypulse login --server <url> --token {token}");
                    }
                    MemberCmd::List => {
                        let mut stmt = conn.prepare("SELECT id, name, handle, github_login, created_at FROM members ORDER BY name")?;
                        let rows = stmt.query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, String>(4)?,
                            ))
                        })?;
                        println!(
                            "{:<16} {:<20} {:<20} {:<16} CREATED",
                            "MEMBER_ID", "NAME", "HANDLE", "GITHUB"
                        );
                        for row in rows {
                            let (id, name, handle, gh, created) = row?;
                            println!(
                                "{:<16} {:<20} {:<20} {:<16} {}",
                                id,
                                name,
                                handle,
                                gh.unwrap_or_default(),
                                created
                            );
                        }
                    }
                },
                Command::Token { cmd } => match cmd {
                    TokenCmd::Create { member, label } => {
                        let member_id = auth::find_member_by_handle_or_id(&conn, &member)?
                            .ok_or_else(|| anyhow::anyhow!("member '{member}' not found"))?;
                        let (token, _) = auth::create_enrollment_token(&conn, &member_id, &label)?;
                        println!("member_id: {member_id}");
                        println!("enrollment_token: {token}");
                        println!("The token is shown once and registers a single device.");
                    }
                },
                Command::Device { cmd } => match cmd {
                    DeviceCmd::List => {
                        let mut stmt = conn.prepare(
                            "SELECT d.device_id, m.name, d.name, d.os, d.arch, d.agent_version, d.created_at, d.last_seen_at, d.revoked_at FROM devices d JOIN members m ON m.id=d.member_id ORDER BY d.created_at",
                        )?;
                        let rows = stmt.query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, String>(6)?,
                                r.get::<_, Option<String>>(7)?,
                                r.get::<_, Option<String>>(8)?,
                            ))
                        })?;
                        println!(
                            "{:<38} {:<14} {:<18} {:<8} {:<8} LAST SEEN",
                            "DEVICE_ID", "MEMBER", "DEVICE", "OS", "STATE"
                        );
                        for row in rows {
                            let (id, member, name, os, _arch, _ver, _created, last_seen, revoked) =
                                row?;
                            println!(
                                "{:<38} {:<14} {:<18} {:<8} {:<8} {}",
                                id,
                                member,
                                name,
                                os,
                                if revoked.is_some() {
                                    "revoked"
                                } else {
                                    "active"
                                },
                                last_seen.unwrap_or_else(|| "-".into())
                            );
                        }
                    }
                    DeviceCmd::Revoke { device } => {
                        let n = conn.execute(
                            "UPDATE devices SET revoked_at=?1 WHERE device_id=?2 AND revoked_at IS NULL",
                            params![fmt_ts(Utc::now()), device],
                        )?;
                        if n == 0 {
                            bail!("device '{device}' not found or already revoked");
                        }
                        println!("Revoked device {device}. Its token is rejected immediately.");
                    }
                },
                Command::Project { cmd } => {
                    let resolve_member = |m: &str| -> Result<String> {
                        auth::find_member_by_handle_or_id(&conn, m)?
                            .ok_or_else(|| anyhow::anyhow!("member '{m}' not found"))
                    };
                    match cmd {
                        ProjectCmd::Restrict { repo } => {
                            conn.execute(
                                "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 1, ?2)
                                 ON CONFLICT(repository_id) DO UPDATE SET restricted=1, updated_at=excluded.updated_at",
                                params![repo, fmt_ts(Utc::now())],
                            )?;
                            println!("Repository {repo} is now restricted to explicitly granted members.");
                        }
                        ProjectCmd::Open { repo } => {
                            conn.execute(
                                "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 0, ?2)
                                 ON CONFLICT(repository_id) DO UPDATE SET restricted=0, updated_at=excluded.updated_at",
                                params![repo, fmt_ts(Utc::now())],
                            )?;
                            conn.execute(
                                "DELETE FROM project_access WHERE repository_id=?1",
                                params![repo],
                            )?;
                            println!("Repository {repo} is open to all team members.");
                        }
                        ProjectCmd::Grant { repo, member } => {
                            let member_id = resolve_member(&member)?;
                            conn.execute(
                                "INSERT INTO project_acl(repository_id, restricted, updated_at) VALUES(?1, 1, ?2)
                                 ON CONFLICT(repository_id) DO UPDATE SET updated_at=excluded.updated_at",
                                params![repo, fmt_ts(Utc::now())],
                            )?;
                            conn.execute(
                                "INSERT OR IGNORE INTO project_access(repository_id, member_id, granted_at) VALUES(?1,?2,?3)",
                                params![repo, member_id, fmt_ts(Utc::now())],
                            )?;
                            println!("Granted {member} ({member_id}) access to {repo}.");
                        }
                        ProjectCmd::Revoke { repo, member } => {
                            let member_id = resolve_member(&member)?;
                            conn.execute(
                                "DELETE FROM project_access WHERE repository_id=?1 AND member_id=?2",
                                params![repo, member_id],
                            )?;
                            println!("Revoked access for {member_id} on {repo}.");
                        }
                        ProjectCmd::List { repo } => {
                            let filter = repo.clone().unwrap_or_default();
                            let mut stmt = conn.prepare(
                                "SELECT a.repository_id, a.restricted, COALESCE(GROUP_CONCAT(m.name, ', '), '') FROM project_acl a
                                 LEFT JOIN project_access p ON p.repository_id=a.repository_id
                                 LEFT JOIN members m ON m.id=p.member_id
                                 WHERE (?1 = '' OR a.repository_id = ?1)
                                 GROUP BY a.repository_id, a.restricted ORDER BY a.repository_id",
                            )?;
                            let rows = stmt.query_map(params![filter], |r| {
                                Ok((
                                    r.get::<_, String>(0)?,
                                    r.get::<_, i64>(1)? != 0,
                                    r.get::<_, String>(2)?,
                                ))
                            })?;
                            println!(
                                "{:<28} {:<10} GRANTED MEMBERS",
                                "REPOSITORY_ID", "RESTRICTED"
                            );
                            for row in rows {
                                let (id, restricted, members) = row?;
                                println!(
                                    "{:<28} {:<10} {}",
                                    id,
                                    if restricted { "yes" } else { "no" },
                                    members
                                );
                            }
                        }
                    }
                }
            }
            let _ = conn
                .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()
                .context("schema check")?;
            Ok(())
        }
    }
}
