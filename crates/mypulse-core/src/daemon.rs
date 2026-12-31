//! Daemon runtime: task orchestration, IPC handlers, status and diagnostics.

use std::fs::OpenOptions;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use fs2::FileExt;
use mypulse_protocol::events::{EventBody, EventSource, SummaryScope};
use serde_json::{json, Value};
use tokio::sync::{watch, Mutex};
use tracing::{info, warn};

use crate::auth::{self, endpoint};
use crate::coding;
use crate::config::{AppConfig, AppPaths, AGENT_VERSION};
use crate::discovery::{discover_full, validate_scan_root};
use crate::git::GitRunner;
use crate::ipc::{self, IpcRequest, IpcResponse};
use crate::runtime::WorkspaceRuntime;
use crate::session::{
    self, BlockRequest, FinishRequest, StartRequest, TestCompleteRequest, TestStartRequest,
    UpdateRequest,
};
use crate::storage::{fmt_ts, Store};
use crate::summary;
use crate::sync;
use crate::watcher;

struct DaemonCtx {
    rt: Arc<WorkspaceRuntime>,
    paths: AppPaths,
    started: Instant,
    started_wall: DateTime<Utc>,
    shutdown_tx: watch::Sender<bool>,
    discovery_lock: Arc<Mutex<()>>,
}

/// Run the daemon until SIGINT/SIGTERM or an IPC `shutdown` request.
pub async fn run_daemon(paths: AppPaths) -> Result<()> {
    paths.ensure_home()?;
    // Exclusive lock prevents two daemons for the same user/home.
    let lock_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(paths.lock_file())
        .with_context(|| format!("open lock {}", paths.lock_file().display()))?;
    if lock_file.try_lock_exclusive().is_err() {
        bail!(
            "another mypulse daemon is already running for {}",
            paths.home.display()
        );
    }
    let _ = crate::config::restrict_file(&paths.lock_file());

    let config_path = paths.config_file();
    if !config_path.exists() {
        bail!(
            "configuration not found at {}; run `mypulse init` first",
            config_path.display()
        );
    }
    let config = AppConfig::load(&config_path)?;
    let started_wall = Utc::now();
    let store = Arc::new(Store::open(&paths.db_file())?);
    let presence_generation = store.next_presence_generation()?;
    let _ = store.purge_pending_offline_notices();
    let online_since = match store.meta_get("online_since").ok().flatten() {
        Some(raw) => crate::storage::parse_ts(&raw),
        None => {
            store.set_online_since(started_wall)?;
            started_wall
        }
    };
    let runner = GitRunner::new(
        Duration::from_secs(config.discovery.git_timeout_seconds.max(1)),
        config.discovery.max_concurrent_git.max(1),
    );
    let rt = WorkspaceRuntime::new(
        Arc::new(config),
        store,
        runner,
        online_since,
        presence_generation,
    );
    if let Ok(pid) = std::fs::metadata(paths.lock_file()).map(|_| std::process::id()) {
        let _ = std::fs::write(paths.pid_file(), format!("{pid}\n"));
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let listener = ipc::bind_listener(&paths)?;
    let watcher_handle = watcher::spawn_watcher(rt.clone())?;
    let discovery_lock = Arc::new(Mutex::new(()));

    info!(device_id = %rt.device_id, home = %paths.home.display(), "mypulse daemon started");

    // Initial discovery.
    {
        let rt = rt.clone();
        let lock = discovery_lock.clone();
        tokio::spawn(async move {
            let _guard = lock.lock().await;
            let report = discover_full(&rt).await;
            info!(
                repositories = report.repositories_seen,
                worktrees = report.worktrees_seen,
                added = report.worktrees_added,
                errors = report.errors.len(),
                "initial discovery complete"
            );
            rt.wake_sync();
        });
    }

    // Worktree reconciliation + repository reconciliation loop.
    {
        let rt = rt.clone();
        let mut rx = shutdown_rx.clone();
        let lock = discovery_lock.clone();
        tokio::spawn(async move {
            let wt_secs = rt.config.discovery.worktree_reconcile_seconds.max(1);
            let repo_secs = rt.config.discovery.repository_reconcile_minutes.max(1) * 60;
            let mut tick = tokio::time::interval(Duration::from_secs(wt_secs));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tick.tick().await; // skip the immediate tick
            let mut elapsed: u64 = 0;
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        if *rx.borrow() { break; }
                        elapsed += wt_secs;
                        if elapsed >= repo_secs {
                            elapsed = 0;
                            let _guard = lock.lock().await;
                            let _ = discover_full(&rt).await;
                        } else {
                            let _ = watcher::reconcile_worktrees(&rt).await;
                        }
                    }
                    changed = rx.changed() => {
                        if changed.is_err() || *rx.borrow() { break; }
                    }
                }
            }
        });
    }

    // Session stale sweeper.
    {
        let rt = rt.clone();
        let mut rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let interval = (rt.config.session.stale_seconds / 4).clamp(1, 30);
            let mut tick = tokio::time::interval(Duration::from_secs(interval));
            tick.tick().await;
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        if let Err(e) = session::expire_stale_sessions(&rt, Utc::now()) {
                            warn!("stale session sweep failed: {e}");
                        }
                    }
                    changed = rx.changed() => { if changed.is_err() || *rx.borrow() { break; } }
                }
            }
        });
    }

    // AI coding activity observer (official hooks are ingested separately via
    // IPC; this task passively observes local tool metadata and reconciles
    // idle/ended states with the existing git/file activity).
    {
        let rt = rt.clone();
        let rx = shutdown_rx.clone();
        tokio::spawn(async move {
            coding::run_observer(rt, rx).await;
        });
    }

    // Sync engine.
    {
        let rt = rt.clone();
        let home = paths.clone();
        let rx = shutdown_rx.clone();
        tokio::spawn(async move {
            sync::run_sync_loop(rt, home, rx).await;
        });
    }

    let ctx = Arc::new(DaemonCtx {
        rt: rt.clone(),
        paths: paths.clone(),
        started: Instant::now(),
        started_wall,
        shutdown_tx: shutdown_tx.clone(),
        discovery_lock,
    });
    let handler = {
        let ctx = ctx.clone();
        Arc::new(move |req: IpcRequest| {
            let ctx = ctx.clone();
            async move { handle_ipc(ctx, req).await }
        })
    };
    let ipc_task = {
        let paths = paths.clone();
        let rx = shutdown_rx.clone();
        tokio::spawn(async move {
            ipc::serve_ipc(paths, listener, handler, rx).await;
        })
    };

    // Wait for an OS termination signal or an IPC `shutdown` request.
    let mut shutdown_wait = shutdown_rx.clone();
    tokio::select! {
        _ = wait_for_signal() => {}
        _ = async move {
            loop {
                if *shutdown_wait.borrow() {
                    break;
                }
                if shutdown_wait.changed().await.is_err() {
                    break;
                }
            }
        } => {}
    }
    info!("shutdown requested");
    watcher_handle.shutdown();
    let _ = shutdown_tx.send(true);
    // Proactively notify the server that this device is stopping normally.
    // A short bounded timeout keeps shutdown responsive when the server is
    // unreachable; on failure the notice stays queued (and is superseded by
    // the next run's generation) while heartbeat timeout remains the fallback.
    if let Ok(Some(offline)) = rt.emit_offline_notice() {
        let _ = sync::send_offline_notice(&rt, &paths, &offline, Duration::from_millis(1200)).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), ipc_task).await;
    let _ = std::fs::remove_file(paths.pid_file());
    let _ = std::fs::remove_file(paths.socket_file());
    drop(lock_file);
    info!("mypulse daemon stopped");
    Ok(())
}

#[cfg(unix)]
async fn wait_for_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = match signal(SignalKind::terminate()) {
        Ok(s) => s,
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    let mut int = match signal(SignalKind::interrupt()) {
        Ok(s) => s,
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

fn parse_source(value: Option<&str>) -> EventSource {
    match value.unwrap_or("session-cli") {
        "claude-code" => EventSource::ClaudeCode,
        "codex" => EventSource::Codex,
        "generic-ipc" => EventSource::GenericIpc,
        "manual" => EventSource::Manual,
        "session-cli" => EventSource::SessionCli,
        other => crate::storage::parse_source(other),
    }
}

fn opt_str(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

fn opt_path(params: &Value, key: &str) -> Option<PathBuf> {
    opt_str(params, key).map(PathBuf::from)
}

fn opt_u32(params: &Value, key: &str) -> Option<u32> {
    params.get(key).and_then(|v| v.as_u64()).map(|v| v as u32)
}

fn opt_u64(params: &Value, key: &str) -> Option<u64> {
    params.get(key).and_then(|v| v.as_u64())
}

async fn handle_ipc(ctx: Arc<DaemonCtx>, req: IpcRequest) -> IpcResponse {
    let id = req.id;
    let params = req.params.clone();
    let result: Result<Value> = match req.method.as_str() {
        "ping" => Ok(json!({"pong": true})),
        "status" => Ok(status_json(&ctx)),
        "pause" => {
            async {
                ctx.rt.set_paused(true)?;
                Ok(status_json(&ctx))
            }
            .await
        }
        "resume" => {
            async {
                ctx.rt.set_paused(false)?;
                // State may have changed while paused and events were suppressed;
                // send a fresh snapshot so the server converges.
                ctx.rt.request_snapshot();
                ctx.rt.wake_sync();
                Ok(status_json(&ctx))
            }
            .await
        }
        "discover" => {
            async {
                let _guard = ctx.discovery_lock.lock().await;
                let report = discover_full(&ctx.rt).await;
                ctx.rt.wake_sync();
                Ok(serde_json::to_value(report)?)
            }
            .await
        }
        "repositories" => list_repositories_json(&ctx),
        "sharing.list" => sharing_list_json(&ctx),
        "sharing.set" => sharing_set_json(&ctx, params).await,
        "sharing.set_all" => sharing_set_all_json(&ctx, params).await,
        "worktrees" => list_worktrees_json(&ctx),
        "sessions" => list_sessions_json(
            &ctx,
            params.get("all").and_then(|v| v.as_bool()).unwrap_or(false),
        ),
        "coding.status" => Ok(coding::coding_status(&ctx.rt, &ctx.paths)),
        "coding.provider.set" => {
            async {
                let name = opt_str(&params, "provider").unwrap_or_default();
                let enabled = params
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                ctx.rt.coding_provider_set(&name, enabled)?;
                Ok(coding::coding_status(&ctx.rt, &ctx.paths))
            }
            .await
        }
        "coding.project.set" => {
            async {
                let selector = opt_str(&params, "repo").unwrap_or_default();
                let enabled = params
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let repo = ctx.rt.store.find_repository(&selector)?;
                ctx.rt
                    .store
                    .set_coding_project_enabled(&repo.local_repository_id, enabled)?;
                if enabled {
                    ctx.rt.request_snapshot();
                    ctx.rt.wake_sync();
                }
                Ok(coding::coding_status(&ctx.rt, &ctx.paths))
            }
            .await
        }
        "sync.status" => Ok(sync_json(&ctx)),
        "sync.flush" => {
            async {
                let remaining = sync::flush_and_wait(&ctx.rt, Duration::from_secs(10)).await;
                let mut v = sync_json(&ctx);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("flush_remaining".into(), json!(remaining));
                }
                Ok(v)
            }
            .await
        }
        "credentials.reload" => {
            ctx.rt.request_credential_reload();
            Ok(json!({"reloaded": true}))
        }
        "doctor" => doctor_json(&ctx).await,
        "shutdown" => {
            let _ = ctx.shutdown_tx.send(true);
            Ok(json!({"stopping": true}))
        }
        "hook.run" => {
            let adapter = opt_str(&params, "adapter").unwrap_or_default();
            let input = crate::adapters::AdapterInput {
                event_name: opt_str(&params, "event"),
                payload: params.get("payload").cloned().unwrap_or(Value::Null),
                cwd: opt_path(&params, "cwd"),
                objective: opt_str(&params, "objective"),
                session: opt_str(&params, "session"),
            };
            crate::adapters::run_adapter(&ctx.rt, &adapter, input)
                .await
                .map(|results| json!({"results": results}))
                .map_err(|e| anyhow::anyhow!(e))
        }
        "session.start" => {
            let req = StartRequest {
                objective: opt_str(&params, "objective"),
                current_step: opt_str(&params, "step"),
                source: Some(parse_source(params.get("source").and_then(|v| v.as_str()))),
                agent_key: opt_str(&params, "agent_key"),
                session_id: opt_str(&params, "session"),
                cwd: opt_path(&params, "cwd"),
                workspace_id: opt_str(&params, "workspace"),
                related_issue: opt_str(&params, "issue"),
                related_pr: opt_str(&params, "pr"),
            };
            session::start(&ctx.rt, req).await.map(|o| o.to_json())
        }
        "session.update" => {
            let req = UpdateRequest {
                session: opt_str(&params, "session"),
                agent_key: opt_str(&params, "agent_key"),
                cwd: opt_path(&params, "cwd"),
                objective: opt_str(&params, "objective"),
                current_step: opt_str(&params, "step"),
                latest_summary: opt_str(&params, "summary"),
                related_issue: opt_str(&params, "issue"),
                related_pr: opt_str(&params, "pr"),
            };
            session::update(&ctx.rt, req).await.map(|o| o.to_json())
        }
        "session.block" => {
            let req = BlockRequest {
                session: opt_str(&params, "session"),
                agent_key: opt_str(&params, "agent_key"),
                cwd: opt_path(&params, "cwd"),
                reason: opt_str(&params, "reason").unwrap_or_default(),
            };
            session::block(&ctx.rt, req).await.map(|o| o.to_json())
        }
        "session.finish" => {
            let req = FinishRequest {
                session: opt_str(&params, "session"),
                agent_key: opt_str(&params, "agent_key"),
                cwd: opt_path(&params, "cwd"),
                summary: opt_str(&params, "summary"),
            };
            let requested_session = req.session.clone();
            let result = session::finish(&ctx.rt, req).await;
            if let Ok(out) = &result {
                if ctx.rt.config.ai.enabled && ctx.rt.config.ai.summary_on_session_finish {
                    let session_id = out
                        .session
                        .as_ref()
                        .map(|s| s.session_id.clone())
                        .or(requested_session);
                    let rt = ctx.rt.clone();
                    let paths = ctx.paths.clone();
                    tokio::spawn(async move {
                        match summary::generate_and_emit(
                            &rt,
                            &paths,
                            session_id.as_deref(),
                            SummaryScope::Session,
                        )
                        .await
                        {
                            Ok(event) => info!(
                                event_id = %event.event_id,
                                "AI summary generated after session finish"
                            ),
                            Err(e) => {
                                warn!("AI summary generation after session finish failed: {e}")
                            }
                        }
                    });
                }
            }
            result.map(|o| o.to_json())
        }
        "summary.generate" => {
            let scope = opt_str(&params, "scope")
                .as_deref()
                .and_then(SummaryScope::parse)
                .unwrap_or(SummaryScope::Session);
            let session = opt_str(&params, "session");
            let rt = ctx.rt.clone();
            let paths = ctx.paths.clone();
            async move {
                let event =
                    summary::generate_and_emit(&rt, &paths, session.as_deref(), scope).await?;
                let EventBody::SummaryGenerated(p) = &event.body else {
                    bail!("summary generator returned an unexpected event type");
                };
                Ok(json!({
                    "generated": true,
                    "event_id": event.event_id,
                    "summary_id": p.summary_id,
                    "scope": p.scope,
                    "provider": p.provider,
                    "model": p.model,
                    "text": p.text,
                    "repository_id": event.repository_id,
                    "session_id": event.session_id,
                }))
            }
            .await
        }
        "session.heartbeat" => match session::heartbeat(
            &ctx.rt,
            opt_str(&params, "session").as_deref(),
            opt_str(&params, "agent_key").as_deref(),
        ) {
            Ok(s) => Ok(json!({"touched": s.is_some(), "session_id": s.map(|x| x.session_id)})),
            Err(e) => Err(e),
        },
        "test.started" => {
            let req = TestStartRequest {
                session: opt_str(&params, "session"),
                agent_key: opt_str(&params, "agent_key"),
                cwd: opt_path(&params, "cwd"),
                framework: opt_str(&params, "framework"),
                target: opt_str(&params, "target"),
            };
            session::test_started(&ctx.rt, req)
                .await
                .map(|o| o.to_json())
        }
        "test.completed" => {
            let outcome = match opt_str(&params, "outcome").as_deref() {
                Some("passed") => mypulse_protocol::TestOutcome::Passed,
                Some("failed") => mypulse_protocol::TestOutcome::Failed,
                _ => mypulse_protocol::TestOutcome::Unknown,
            };
            let req = TestCompleteRequest {
                session: opt_str(&params, "session"),
                agent_key: opt_str(&params, "agent_key"),
                cwd: opt_path(&params, "cwd"),
                framework: opt_str(&params, "framework"),
                target: opt_str(&params, "target"),
                outcome,
                passed: opt_u32(&params, "passed"),
                failed: opt_u32(&params, "failed"),
                skipped: opt_u32(&params, "skipped"),
                duration_ms: opt_u64(&params, "duration_ms"),
                summary: opt_str(&params, "summary"),
            };
            session::test_completed(&ctx.rt, req)
                .await
                .map(|o| o.to_json())
        }
        other => Err(anyhow::anyhow!("unknown IPC method '{other}'")),
    };
    match result {
        Ok(value) => IpcResponse::ok(id, value),
        Err(e) => IpcResponse::err(id, e.to_string()),
    }
}

fn process_usage(pid: u32) -> (u64, f64) {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=,%cpu=", "-p", &pid.to_string()])
        .output();
    if let Ok(out) = output {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut parts = text.split_whitespace();
            let rss = parts
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            let cpu = parts
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
            return (rss, cpu);
        }
    }
    (0, 0.0)
}

fn sync_json(ctx: &DaemonCtx) -> Value {
    let status = sync::sync_status(&ctx.rt, &ctx.paths);
    serde_json::to_value(status).unwrap_or(Value::Null)
}

fn status_json(ctx: &DaemonCtx) -> Value {
    let rt = &ctx.rt;
    let sync = sync::sync_status(rt, &ctx.paths);
    let stats = rt.store.outbox_stats().unwrap_or_default();
    let repos = rt
        .store
        .list_repositories(false)
        .map(|v| v.len())
        .unwrap_or(0);
    let workspaces = rt.store.list_workspaces(false).unwrap_or_default();
    let watched = workspaces.iter().filter(|w| rt.shares_workspace(w)).count();
    let open_sessions = rt.store.list_sessions(false).map(|v| v.len()).unwrap_or(0);
    let pid = std::process::id();
    let (rss_kb, cpu_percent) = process_usage(pid);
    json!({
        "running": true,
        "pid": pid,
        "version": AGENT_VERSION,
        "started_at": ctx.started_wall,
        "uptime_seconds": ctx.started.elapsed().as_secs(),
        "rss_kb": rss_kb,
        "cpu_percent": cpu_percent,
        "home": ctx.paths.home,
        "config_path": ctx.paths.config_file(),
        "db_path": ctx.paths.db_file(),
        "socket_path": ctx.paths.socket_file(),
        "log_path": ctx.paths.log_file(),
        "paused": rt.is_paused(),
        "device_id": rt.device_id.to_string(),
        "online_since": rt.online_since,
        "repositories": repos,
        "worktrees": workspaces.len(),
        "watched_worktrees": watched,
        "open_sessions": open_sessions,
        "pending_events": stats.pending,
        "oldest_pending_at": stats.oldest_pending_at,
        "coding": {
            "enabled": rt.config.coding.enabled,
            "claude_code": rt.coding_provider_enabled(coding::PROVIDER_CLAUDE_CODE),
            "codex": rt.coding_provider_enabled(coding::PROVIDER_CODEX),
            "git_files": rt.coding_provider_enabled(coding::PROVIDER_GIT_FILES),
            "last_scan_at": rt.coding_diag().get("last_tick_at").cloned().unwrap_or(Value::Null),
        },
        "sync": sync,
    })
}

fn list_repositories_json(ctx: &DaemonCtx) -> Result<Value> {
    let repos = ctx.rt.store.list_repositories(false)?;
    let workspaces = ctx.rt.store.list_workspaces(false)?;
    let items: Vec<Value> = repos
        .iter()
        .map(|r| {
            let ws: Vec<&crate::storage::WorkspaceRow> = workspaces
                .iter()
                .filter(|w| w.local_repository_id == r.local_repository_id)
                .collect();
            let visibility = ctx.rt.repository_visibility(&r.repository_id);
            json!({
                "repository_id": r.repository_id,
                "local_repository_id": r.local_repository_id,
                "name": r.name,
                "canonical_remote": r.canonical_remote,
                "host": r.host,
                "owner": r.owner,
                "has_remote": r.has_remote,
                "local_path": r.main_path,
                "common_dir": r.common_dir,
                "worktrees": ws.len(),
                "dirty_worktrees": ws.iter().filter(|w| w.state.has_uncommitted_changes()).count(),
                "visibility": visibility,
                "shared": visibility != "private",
                "first_seen_at": r.first_seen_at,
                "last_seen_at": r.last_seen_at,
            })
        })
        .collect();
    Ok(json!({"repositories": items, "count": items.len()}))
}

fn sharing_list_json(ctx: &DaemonCtx) -> Result<Value> {
    let repos = ctx.rt.store.list_repositories(false)?;
    let items: Vec<Value> = repos
        .iter()
        .map(|r| {
            let visibility = ctx.rt.repository_visibility(&r.repository_id);
            json!({
                "repository_id": r.repository_id,
                "local_repository_id": r.local_repository_id,
                "name": r.name,
                "canonical_remote": r.canonical_remote,
                "local_path": r.main_path,
                "visibility": visibility,
                "shared": visibility != "private",
            })
        })
        .collect();
    Ok(json!({"repositories": items, "count": items.len()}))
}

/// Toggle whether a repository is shared with the team. Applied locally first
/// (privacy takes effect immediately, even offline), then best-effort pushed
/// to the server so other members' views update right away.
async fn sharing_set_json(ctx: &DaemonCtx, params: Value) -> Result<Value> {
    let selector = params
        .get("repo")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("repository name or id is required"))?;
    let visibility = params
        .get("visibility")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if visibility != "private" && visibility != "team" {
        bail!("visibility must be 'private' or 'team'");
    }
    let repo = ctx.rt.store.find_repository(selector)?;
    ctx.rt
        .store
        .set_repo_visibility(&repo.repository_id, visibility)?;
    let mut purged = 0;
    if visibility == "private" {
        purged = ctx
            .rt
            .store
            .purge_pending_events_for_repository(&repo.repository_id)?;
    }
    ctx.rt.request_watch_refresh();
    ctx.rt.request_snapshot();
    ctx.rt.wake_sync();

    let mut server_synced = false;
    let mut server_note = String::new();
    match auth::load_credentials(&ctx.paths)? {
        None => server_note = "not logged in; change applied locally".to_string(),
        Some(creds) => {
            let client = auth::http_client(&ctx.rt.config)?;
            let url = auth::endpoint(
                &creds.server_url,
                &format!("/api/v1/mypulse/repositories/{}", repo.repository_id),
            );
            match client
                .patch(&url)
                .bearer_auth(&creds.access_token)
                .json(&json!({"visibility": visibility}))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => server_synced = true,
                Ok(resp) if resp.status().as_u16() == 404 => {
                    // Never uploaded (e.g. it was private from discovery): it
                    // will be created with the right visibility on next sync.
                    server_note =
                        "repository is not on the server yet; it will sync with this visibility"
                            .to_string();
                }
                Ok(resp) if resp.status().as_u16() == 401 || resp.status().as_u16() == 403 => {
                    server_note = format!(
                        "server refused (HTTP {}): only the repository owner can change server visibility",
                        resp.status().as_u16()
                    );
                }
                Ok(resp) => {
                    server_note = format!("server returned HTTP {}", resp.status().as_u16());
                }
                Err(e) => server_note = format!("server unreachable: {e}"),
            }
        }
    }

    Ok(json!({
        "repository_id": repo.repository_id,
        "name": repo.name,
        "visibility": visibility,
        "shared": visibility != "private",
        "purged_events": purged,
        "server_synced": server_synced,
        "server_note": server_note,
    }))
}

/// Apply one visibility to every discovered repository (local-first, then a
/// best-effort server update for each repository).
async fn sharing_set_all_json(ctx: &DaemonCtx, params: Value) -> Result<Value> {
    let visibility = params
        .get("visibility")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if visibility != "private" && visibility != "team" {
        bail!("visibility must be 'private' or 'team'");
    }
    let repos = ctx.rt.store.list_repositories(false)?;
    let mut updated = 0usize;
    let mut purged = 0usize;
    for repo in &repos {
        ctx.rt
            .store
            .set_repo_visibility(&repo.repository_id, visibility)?;
        updated += 1;
        if visibility == "private" {
            purged += ctx
                .rt
                .store
                .purge_pending_events_for_repository(&repo.repository_id)?;
        }
    }
    ctx.rt.request_watch_refresh();
    ctx.rt.request_snapshot();
    ctx.rt.wake_sync();

    let mut server_synced = 0usize;
    let mut server_failed = 0usize;
    let mut server_note = String::new();
    match auth::load_credentials(&ctx.paths)? {
        None => server_note = "not logged in; changes applied locally".to_string(),
        Some(creds) => {
            let client = auth::http_client(&ctx.rt.config)?;
            for repo in &repos {
                let url = auth::endpoint(
                    &creds.server_url,
                    &format!("/api/v1/mypulse/repositories/{}", repo.repository_id),
                );
                match client
                    .patch(&url)
                    .bearer_auth(&creds.access_token)
                    .json(&json!({"visibility": visibility}))
                    .send()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => server_synced += 1,
                    // Not on the server yet (e.g. previously private): fine.
                    Ok(resp) if resp.status().as_u16() == 404 => {}
                    Ok(_) | Err(_) => server_failed += 1,
                }
            }
            if server_failed > 0 {
                server_note = format!(
                    "{server_failed} repository server updates were refused or unreachable (only the repository owner can change server visibility)"
                );
            }
        }
    }

    Ok(json!({
        "visibility": visibility,
        "updated": updated,
        "purged_events": purged,
        "server_synced": server_synced,
        "server_failed": server_failed,
        "server_note": server_note,
    }))
}

fn list_worktrees_json(ctx: &DaemonCtx) -> Result<Value> {
    let workspaces = ctx.rt.store.list_workspaces(false)?;
    let repos = ctx.rt.store.list_repositories(false)?;
    let items: Vec<Value> = workspaces
        .iter()
        .map(|w| {
            let repo_name = repos
                .iter()
                .find(|r| r.local_repository_id == w.local_repository_id)
                .map(|r| r.name.clone())
                .unwrap_or_default();
            json!({
                "workspace_id": w.workspace_id,
                "repository_id": w.repository_id,
                "local_repository_id": w.local_repository_id,
                "repository_name": repo_name,
                "local_path": w.path,
                "is_main": w.is_main,
                "branch": w.state.branch,
                "head_commit": w.state.head_commit,
                "detached": w.state.detached,
                "ahead": w.state.ahead,
                "behind": w.state.behind,
                "modified_files": w.state.modified_files,
                "staged_files": w.state.staged_files,
                "untracked_files": w.state.untracked_files,
                "added_lines": w.state.added_lines,
                "deleted_lines": w.state.deleted_lines,
                "has_uncommitted_changes": w.state.has_uncommitted_changes(),
                "changed_files": w.state.changed_files,
                "last_activity_at": w.last_activity_at,
                "outside_authorized_roots": w.outside_authorized_roots,
                "shared": ctx.rt.shares_workspace(w),
                "watched": ctx.rt.shares_workspace(w),
            })
        })
        .collect();
    Ok(json!({"worktrees": items, "count": items.len()}))
}

fn list_sessions_json(ctx: &DaemonCtx, all: bool) -> Result<Value> {
    let sessions = ctx.rt.store.list_sessions(all)?;
    let workspaces = ctx.rt.store.list_workspaces(true)?;
    let items: Vec<Value> = sessions
        .iter()
        .map(|s| {
            let ws = s
                .workspace_id
                .as_ref()
                .and_then(|id| workspaces.iter().find(|w| &w.workspace_id == id));
            let mut v = serde_json::to_value(s.to_work_session()).unwrap_or(Value::Null);
            if let Some(obj) = v.as_object_mut() {
                obj.insert("objective".into(), json!(s.objective));
                obj.insert("current_step".into(), json!(s.current_step));
                obj.insert("latest_summary".into(), json!(s.latest_summary));
                obj.insert("blockers".into(), json!(s.blockers));
                obj.insert("related_issue".into(), json!(s.related_issue));
                obj.insert("related_pr".into(), json!(s.related_pr));
                obj.insert("agent_key".into(), json!(s.agent_key));
                obj.insert("local_path".into(), json!(ws.map(|w| w.path.clone())));
                obj.insert("last_reported_at".into(), json!(s.last_reported_at));
            }
            v
        })
        .collect();
    Ok(json!({"sessions": items, "count": items.len()}))
}

async fn doctor_json(ctx: &DaemonCtx) -> Result<Value> {
    let rt = &ctx.rt;
    let mut checks: Vec<Value> = Vec::new();
    let mut add = |name: &str, ok: bool, detail: String, hint: Option<&str>| {
        checks.push(json!({"name": name, "ok": ok, "detail": detail, "hint": hint}));
    };
    add(
        "config",
        true,
        format!(
            "{} (roots: {}, privacy: file_paths={}, objectives={}, summaries={})",
            ctx.paths.config_file().display(),
            rt.config.discovery.roots.len(),
            rt.config.privacy.share_file_paths,
            rt.config.privacy.share_objectives,
            rt.config.privacy.share_summaries
        ),
        None,
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&ctx.paths.home)
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0);
        add(
            "home_permissions",
            mode == 0o700,
            format!("{} mode {:o}", ctx.paths.home.display(), mode),
            if mode == 0o700 {
                None
            } else {
                Some("run: chmod 700 <home>")
            },
        );
        let sock_mode = std::fs::metadata(ctx.paths.socket_file())
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0);
        add(
            "ipc_socket",
            sock_mode == 0o600,
            format!("{} mode {:o}", ctx.paths.socket_file().display(), sock_mode),
            if sock_mode == 0o600 {
                None
            } else {
                Some("restart the daemon")
            },
        );
    }
    let backend = auth::select_backend(&ctx.paths);
    let creds = auth::load_credentials(&ctx.paths)?;
    match &creds {
        Some(c) => add(
            "credentials",
            true,
            format!(
                "member {} ({}), device {}, stored via {}",
                c.member.name,
                c.member.handle,
                c.device_id,
                backend.name()
            ),
            None,
        ),
        None => add(
            "credentials",
            false,
            "no device credentials".to_string(),
            Some("run: mypulse login --token <enrollment-token>"),
        ),
    }
    let git_version = rt.runner.version().await;
    add(
        "git",
        git_version.is_some(),
        git_version.unwrap_or_else(|| "git not found".to_string()),
        None,
    );
    for root in &rt.config.discovery.roots {
        match validate_scan_root(root) {
            Ok(canon) => add("scan_root", true, canon.display().to_string(), None),
            Err(e) => add(
                "scan_root",
                false,
                e,
                Some("fix discovery.roots in config.toml"),
            ),
        }
    }
    add(
        "daemon_lock",
        true,
        format!(
            "pid {} holds {}",
            std::process::id(),
            ctx.paths.lock_file().display()
        ),
        None,
    );
    // Server reachability.
    let server_url = creds
        .as_ref()
        .map(|c| c.server_url.clone())
        .unwrap_or_else(|| rt.config.server.url.clone());
    let health_url = endpoint(&server_url, "/healthz");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .user_agent(format!("mypulse/{AGENT_VERSION}"))
        .build()?;
    let started = Instant::now();
    match client.get(&health_url).send().await {
        Ok(resp) if resp.status().is_success() => {
            let latency = started.elapsed().as_millis();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            let skew = body
                .get("server_time")
                .and_then(|v| v.as_str())
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|t| (Utc::now() - t.with_timezone(&Utc)).num_seconds())
                .unwrap_or(0);
            add(
                "server_reachable",
                true,
                format!("{server_url} responded in {latency} ms ({health_url})"),
                None,
            );
            add(
                "clock_skew",
                skew.abs() <= 60,
                format!("local clock differs from server by {skew} s"),
                if skew.abs() <= 60 {
                    None
                } else {
                    Some("check system clock / NTP")
                },
            );
        }
        Ok(resp) => add(
            "server_reachable",
            false,
            format!("{health_url} returned HTTP {}", resp.status().as_u16()),
            Some("check server address and firewall"),
        ),
        Err(e) => add(
            "server_reachable",
            false,
            format!("cannot reach {health_url}: {}", e.without_url()),
            Some("start the server or check network / proxy"),
        ),
    }
    // Credential validity check (cheap authenticated ping with an empty batch).
    if let Some(c) = &creds {
        let url = endpoint(&c.server_url, "/api/v1/mypulse/events/batch");
        match client
            .post(&url)
            .bearer_auth(&c.access_token)
            .json(&json!({"events": []}))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => add(
                "credentials_valid",
                true,
                "server accepted the device credential".to_string(),
                None,
            ),
            Ok(resp) if resp.status().as_u16() == 401 || resp.status().as_u16() == 403 => add(
                "credentials_valid",
                false,
                format!("device credential rejected (HTTP {})", resp.status().as_u16()),
                Some("device may be revoked; run: mypulse logout && mypulse login --token <new-token>"),
            ),
            Ok(resp) => add(
                "credentials_valid",
                false,
                format!("server returned HTTP {}", resp.status().as_u16()),
                None,
            ),
            Err(_) => add(
                "credentials_valid",
                false,
                "could not verify credentials (server unreachable)".to_string(),
                None,
            ),
        }
    }
    let config_ok = checks
        .iter()
        .filter(|c| matches!(c["name"].as_str(), Some("config" | "git" | "scan_root")))
        .all(|c| c["ok"] == true);
    Ok(json!({
        "ok": config_ok,
        "checks": checks,
        "sync": sync_json(ctx),
        "generated_at": fmt_ts(Utc::now()),
        "worktrees": rt.store.list_workspaces(false).map(|v| v.len()).unwrap_or(0),
    }))
}

/// Best-effort helper used by `mypulse status` when the daemon is stopped.
pub fn offline_status(paths: &AppPaths) -> Value {
    let config = AppConfig::load(&paths.config_file()).ok();
    let (pending, last_sync_at, last_error) = match Store::open(&paths.db_file()) {
        Ok(store) => {
            let stats = store.outbox_stats().unwrap_or_default();
            let snap = store.sync_snapshot();
            (stats.pending, snap.last_sync_at, snap.last_error)
        }
        Err(_) => (0, None, None),
    };
    let creds = auth::load_credentials(paths).ok().flatten();
    json!({
        "running": false,
        "configured": config.is_some(),
        "authenticated": creds.is_some(),
        "member": creds.as_ref().map(|c| c.member.name.clone()),
        "device_id": creds.as_ref().map(|c| c.device_id.clone()),
        "server_url": config.as_ref().map(|c| c.server.url.clone()),
        "paused": Store::open(&paths.db_file()).map(|s| s.paused()).unwrap_or(false),
        "pending_events": pending,
        "last_sync_at": last_sync_at,
        "last_error": last_error,
        "home": paths.home,
        "worktrees": Store::open(&paths.db_file()).map(|s| s.list_workspaces(false).map(|w| w.len()).unwrap_or(0)).unwrap_or(0),
        "open_sessions": Store::open(&paths.db_file()).map(|s| s.list_sessions(false).map(|w| w.len()).unwrap_or(0)).unwrap_or(0),
    })
}
