//! Fault-injection tests with real server + daemon processes:
//! - server unavailable: events queue locally, sync backs off, recovery drains
//! - client crash (SIGKILL) with pending events: restart delivers them
//! - lost ACK: server persists, response is dropped, client redelivers and the
//!   server deduplicates by event_id

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mypulse_core::config::AppConfig;
use mypulse_core::git::init_repo_with_commit;
use mypulse_server::config::ServerConfig;
use mypulse_server::RunningServer;
use reqwest::StatusCode;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const ADMIN_TOKEN: &str = "fault-admin";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mypulse")
}

fn cli(home: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    Command::new(bin())
        .arg("--home")
        .arg(home)
        .args(args)
        .current_dir(cwd)
        .env("MYPULSE_CREDENTIAL_BACKEND", "file")
        .env_remove("MYPULSE_HOME")
        .env_remove("MYPULSE_ENROLLMENT_TOKEN")
        .env("RUST_LOG", "warn")
        .output()
        .expect("run mypulse")
}

fn cli_ok(home: &Path, cwd: &Path, args: &[&str]) -> String {
    let out = cli(home, cwd, args);
    assert!(
        out.status.success(),
        "mypulse {:?} failed\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn cli_json(home: &Path, cwd: &Path, args: &[&str]) -> Value {
    let out = cli_ok(home, cwd, args);
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("invalid JSON for {:?}: {e}\n{out}", args))
}

struct DaemonGuard {
    home: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = Command::new(bin())
            .arg("--home")
            .arg(&self.home)
            .arg("stop")
            .env("MYPULSE_CREDENTIAL_BACKEND", "file")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if self.home.join("daemon.sock").exists() {
            if let Ok(pid) = std::fs::read_to_string(self.home.join("daemon.pid")) {
                let pid = pid.trim();
                if !pid.is_empty() {
                    let _ = Command::new("kill")
                        .args(["-9", pid])
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                }
            }
        }
    }
}

async fn wait_until<F, Fut>(timeout: Duration, what: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let start = Instant::now();
    loop {
        if cond().await {
            return;
        }
        if start.elapsed() > timeout {
            panic!("timed out waiting for: {what}");
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

fn server_config(db_path: PathBuf, bind: String) -> ServerConfig {
    ServerConfig {
        bind,
        db_path,
        admin_token: Some(ADMIN_TOKEN.to_string()),
        dashboard_token: None,
        github_webhook_secret: None,
        github_token: None,
        github_repos: vec![],
        github_poll_seconds: 900,
        offline_timeout_seconds: 180,
        public_url: None,
        ..ServerConfig::default()
    }
}

async fn create_member_token(http: &reqwest::Client, base: &str, handle: &str) -> String {
    let resp = http
        .post(format!("{base}/api/v1/mypulse/admin/members"))
        .bearer_auth(ADMIN_TOKEN)
        .json(&json!({"name": handle, "handle": handle}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let v: Value = resp.json().await.unwrap();
    v["enrollment_token"].as_str().unwrap().to_string()
}

async fn server_state(http: &reqwest::Client, base: &str) -> Value {
    let resp = http
        .get(format!("{base}/api/v1/mypulse/state"))
        .bearer_auth(ADMIN_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

struct ClientEnv {
    _tmp: TempDir,
    home: PathBuf,
    root: PathBuf,
    repo: PathBuf,
}

async fn setup_client(base: &str, handle: &str) -> (ClientEnv, DaemonGuard) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("projects");
    let repo = root.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    init_repo_with_commit(&repo).unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut cfg = AppConfig::default();
    cfg.server.url = base.to_string();
    cfg.discovery.roots = vec![root.clone()];
    cfg.discovery.auto_scan_home = false;
    cfg.watcher.debounce_seconds = 1;
    cfg.sync.flush_window_seconds = 0;
    cfg.sync.heartbeat_seconds = 3;
    cfg.sync.backoff_base_ms = 150;
    cfg.sync.backoff_max_ms = 600;
    cfg.discovery.worktree_reconcile_seconds = 5;
    cfg.save(&home.join("config.toml")).unwrap();
    let token = create_member_token(&reqwest::Client::new(), base, handle).await;
    cli_ok(
        &home,
        &home,
        &[
            "init",
            "--yes",
            "--server",
            base,
            "--roots",
            root.to_str().unwrap(),
            "--token",
            &token,
        ],
    );
    let guard = DaemonGuard { home: home.clone() };
    cli_ok(&home, &root, &["start"]);
    (
        ClientEnv {
            _tmp: tmp,
            home,
            root,
            repo,
        },
        guard,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_queue_recovers_and_survives_client_crash() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("server.db");
    let server = mypulse_server::start(server_config(db_path.clone(), "127.0.0.1:0".into()))
        .await
        .unwrap();
    let addr = server.addr;
    let base = server.base_url();
    let (client, _guard) = setup_client(&base, "offline-user").await;
    let http = reqwest::Client::new();

    // Initial sync: repository + worktree present on the server.
    let http_ref = &http;
    let base_ref = &base;
    wait_until(Duration::from_secs(20), "initial sync", || async move {
        server_state(http_ref, base_ref).await["worktrees"]
            .as_array()
            .map(|w| w.len())
            == Some(1)
    })
    .await;

    // --- Server goes away ---
    let db_before = server.db_path.clone();
    server.shutdown().await;

    cli_ok(
        &client.home,
        &client.repo,
        &["session", "start", "--objective", "Offline work", "--json"],
    );
    std::fs::write(client.repo.join("README.md"), "# test\nline2\nline3\n").unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;

    // Events stay queued with backoff/offline state and a recorded network error.
    wait_until(
        Duration::from_secs(10),
        "sync reports network failure",
        || {
            let home = &client.home;
            let root = &client.root;
            async move {
                let s = cli_json(home, root, &["sync", "status", "--json"]);
                s["pending_events"].as_u64().unwrap_or(0) >= 2
                    && matches!(s["state"].as_str(), Some("backoff" | "offline"))
                    && s["last_error"]
                        .as_str()
                        .unwrap_or("")
                        .contains("network error")
            }
        },
    )
    .await;
    let status = cli_json(&client.home, &client.root, &["status", "--json"]);
    assert_eq!(status["running"], true);
    assert!(status["pending_events"].as_u64().unwrap() >= 1);

    // --- Server comes back on the same address/database ---
    let server = mypulse_server::start(server_config(db_before, addr.to_string()))
        .await
        .unwrap();

    wait_until(
        Duration::from_secs(20),
        "offline queue drains after server recovery",
        || {
            let home = &client.home;
            let root = &client.root;
            let http = &http;
            let base = &base;
            async move {
                let s = cli_json(home, root, &["sync", "status", "--json"]);
                if s["pending_events"].as_u64() != Some(0) || s["state"] != "ok" {
                    return false;
                }
                let st = server_state(http, base).await;
                // Wait for both the session and the debounced file-change event
                // so the assertion below does not race the watcher.
                st["sessions"]
                    .as_array()
                    .map(|ss| ss.iter().any(|s| s["objective"] == "Offline work"))
                    .unwrap_or(false)
                    && st["worktrees"]
                        .as_array()
                        .map(|ws| ws.iter().any(|w| w["modified_files"] == 1))
                        .unwrap_or(false)
            }
        },
    )
    .await;
    let state = server_state(&http, &base).await;
    let ws = &state["worktrees"][0];
    assert_eq!(ws["modified_files"], 1, "state: {state}");
    assert_eq!(ws["added_lines"], 2, "state: {state}");
    assert!(state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["status"] == "active" && s["current_step"] == Value::Null));

    // --- Client crash (SIGKILL) with pending events ---
    let server_db = server.db_path.clone();
    let server_addr = server.addr;
    server.shutdown().await;
    cli_ok(
        &client.home,
        &client.repo,
        &["session", "update", "--step", "Queued before crash"],
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    let pending_before = cli_json(&client.home, &client.root, &["sync", "status", "--json"])
        ["pending_events"]
        .as_u64()
        .unwrap();
    assert!(pending_before >= 1);
    let pid = cli_json(&client.home, &client.root, &["status", "--json"])["pid"]
        .as_u64()
        .unwrap();
    let killed = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    tokio::time::sleep(Duration::from_millis(400)).await;
    // Stale lock/socket/pid are cleaned up by the next start (no live process holds the lock).
    let _ = std::fs::remove_file(client.home.join("daemon.sock"));
    let _ = std::fs::remove_file(client.home.join("daemon.pid"));

    let server = mypulse_server::start(server_config(server_db, server_addr.to_string()))
        .await
        .unwrap();
    cli_ok(&client.home, &client.root, &["start"]);
    wait_until(
        Duration::from_secs(20),
        "queued event delivered after client restart",
        || {
            let home = &client.home;
            let root = &client.root;
            let http = &http;
            let base = &base;
            async move {
                let s = cli_json(home, root, &["sync", "status", "--json"]);
                if s["pending_events"].as_u64() != Some(0) || s["state"] != "ok" {
                    return false;
                }
                let st = server_state(http, base).await;
                st["sessions"]
                    .as_array()
                    .map(|ss| {
                        ss.iter().any(|s| {
                            s["current_step"] == "Queued before crash"
                                && s["objective"] == "Offline work"
                        })
                    })
                    .unwrap_or(false)
            }
        },
    )
    .await;

    // Requests observed by the server never created duplicate event rows.
    {
        let conn = server.state.db.lock();
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        let distinct: i64 = conn
            .query_row("SELECT COUNT(DISTINCT event_id) FROM events", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(total, distinct);
        let seqs: Vec<(String, i64)> = conn
            .prepare("SELECT device_id, device_sequence FROM events ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let mut seen = std::collections::HashSet::new();
        for s in &seqs {
            assert!(
                seen.insert(s.clone()),
                "duplicate (device, sequence) row: {s:?}"
            );
        }
    }
    drop(server);
}

// ---------------------------------------------------------------------------
// Minimal TCP HTTP proxy that can drop one batch response (lost ACK)
// ---------------------------------------------------------------------------

struct LossyProxy {
    base: String,
    drop_next_batch_response: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
    shutdown: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

async fn read_http_request(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_string();
            let content_length: usize = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") {
                        v.trim().parse().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while buf.len() < pos + 4 + content_length {
                let n = stream.read(&mut tmp).await.ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            // Force Connection: close toward the upstream so the response ends at EOF.
            let mut head_lines: Vec<String> = head
                .lines()
                .filter(|l| !l.to_ascii_lowercase().starts_with("connection:"))
                .map(String::from)
                .collect();
            head_lines.push("Connection: close".to_string());
            let mut out = head_lines.join("\r\n").into_bytes();
            out.extend_from_slice(b"\r\n\r\n");
            out.extend_from_slice(&buf[pos + 4..pos + 4 + content_length]);
            return Some(out);
        }
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

async fn start_proxy(upstream: std::net::SocketAddr) -> LossyProxy {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let drop_flag = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicBool::new(false));
    let (tx, mut rx) = tokio::sync::watch::channel(false);
    let flags = (drop_flag.clone(), dropped.clone());
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                res = rx.changed() => { if res.is_err() || *rx.borrow() { break; } }
                accepted = listener.accept() => {
                    let Ok((mut client, _)) = accepted else { continue };
                    let flags = flags.clone();
                    tokio::spawn(async move {
                        // One request per client connection: the request was rewritten
                        // with `Connection: close`, so the upstream response ends the
                        // connection and the HTTP client opens a fresh one next time.
                        let Some(request) = read_http_request(&mut client).await else {
                            return;
                        };
                        let is_batch = String::from_utf8_lossy(&request[..request.len().min(2048)])
                            .contains("/events/batch");
                        let Ok(mut upstream) = TcpStream::connect(upstream).await else {
                            return;
                        };
                        if upstream.write_all(&request).await.is_err() {
                            return;
                        }
                        let mut response = Vec::new();
                        if upstream.read_to_end(&mut response).await.is_err() {
                            return;
                        }
                        if is_batch && flags.0.swap(false, Ordering::SeqCst) {
                            // Simulate a lost ACK: the server persisted the batch, but the
                            // response never reaches the client.
                            flags.1.store(true, Ordering::SeqCst);
                            return;
                        }
                        let _ = client.write_all(&response).await;
                    });
                }
            }
        }
    });
    LossyProxy {
        base: format!("http://{addr}"),
        drop_next_batch_response: drop_flag,
        dropped,
        shutdown: tx,
        task,
    }
}

impl LossyProxy {
    fn drop_next_batch_response(&self) {
        self.dropped.store(false, Ordering::SeqCst);
        self.drop_next_batch_response.store(true, Ordering::SeqCst);
    }
    async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lost_ack_is_redelivered_idempotently() {
    let tmp = tempfile::tempdir().unwrap();
    let server = mypulse_server::start(server_config(
        tmp.path().join("server.db"),
        "127.0.0.1:0".into(),
    ))
    .await
    .unwrap();
    let upstream = server.addr;
    let proxy = start_proxy(upstream).await;
    let base = proxy.base.clone();
    let http = reqwest::Client::new();

    // Registration + snapshot + discovery go through the proxy normally.
    let (client, _guard) = setup_client(&base, "ack-user").await;
    let base_ref = &base;
    let http_ref = &http;
    wait_until(
        Duration::from_secs(20),
        "initial sync through proxy",
        || async move {
            server_state(http_ref, base_ref).await["worktrees"]
                .as_array()
                .map(|w| w.len())
                == Some(1)
        },
    )
    .await;

    let count_events = |server: &RunningServer| -> i64 {
        let conn = server.state.db.lock();
        conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap()
    };
    let before = count_events(&server);

    // The next batch response is dropped after the server has persisted it.
    proxy.drop_next_batch_response();
    cli_ok(
        &client.home,
        &client.repo,
        &["session", "start", "--objective", "Ack loss test"],
    );
    // Client retries after backoff; the server answers duplicate and the client acks.
    wait_until(
        Duration::from_secs(20),
        "client retries and drains after lost ACK",
        || {
            let home = &client.home;
            let root = &client.root;
            async move {
                let s = cli_json(home, root, &["sync", "status", "--json"]);
                s["pending_events"].as_u64() == Some(0)
                    && s["state"] == "ok"
                    && s["last_error"].as_str().unwrap_or("").is_empty()
            }
        },
    )
    .await;
    assert!(
        proxy.dropped.load(Ordering::SeqCst),
        "the batch response should have been dropped once"
    );

    let after = count_events(&server);
    assert_eq!(
        after - before,
        1,
        "server must persist the session.started event exactly once despite the retry"
    );
    {
        let conn = server.state.db.lock();
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        let distinct: i64 = conn
            .query_row("SELECT COUNT(DISTINCT event_id) FROM events", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(total, distinct);
    }
    let state = server_state(&http, &base).await;
    assert_eq!(state["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(state["sessions"][0]["objective"], "Ack loss test");

    proxy.stop().await;
    server.shutdown().await;
}
