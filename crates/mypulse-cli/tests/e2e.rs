//! End-to-end test: real server + two members on separate "devices" running
//! real CLI + daemon processes against real git repositories and worktrees.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use hmac::{Hmac, Mac};
use mypulse_core::config::AppConfig;
use mypulse_core::git::{git_sync, init_repo_with_commit};
use mypulse_server::config::ServerConfig;
use mypulse_server::RunningServer;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sha2::Sha256;
use tempfile::TempDir;

const ADMIN_TOKEN: &str = "e2e-admin-token";
const WEBHOOK_SECRET: &str = "e2e-webhook-secret";

struct Harness {
    _tmp: TempDir,
    server: RunningServer,
    http: reqwest::Client,
    base: String,
    home_a: PathBuf,
    home_b: PathBuf,
    root_a: PathBuf,
    root_b: PathBuf,
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mypulse")
}

fn cli(home: &Path, cwd: &Path, args: &[&str]) -> Output {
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
        .expect("run mypulse CLI")
}

fn cli_ok(home: &Path, cwd: &Path, args: &[&str]) -> String {
    let out = cli(home, cwd, args);
    if !out.status.success() {
        panic!(
            "mypulse {:?} failed ({})\nstdout: {}\nstderr: {}",
            args,
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn cli_json(home: &Path, cwd: &Path, args: &[&str]) -> Value {
    let out = cli_ok(home, cwd, args);
    serde_json::from_str(&out)
        .unwrap_or_else(|e| panic!("invalid JSON from mypulse {:?}: {e}\n{out}", args))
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
        // Safety net for panicked/timed-out runs: if the socket is still alive,
        // terminate the daemon via its pid file so no orphan process remains.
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
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

impl Harness {
    async fn state(&self) -> Value {
        let resp = self
            .http
            .get(format!("{}/api/v1/mypulse/state", self.base))
            .bearer_auth(ADMIN_TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        resp.json().await.unwrap()
    }

    async fn activity(&self) -> Vec<Value> {
        let resp = self
            .http
            .get(format!("{}/api/v1/mypulse/activity?limit=500", self.base))
            .bearer_auth(ADMIN_TOKEN)
            .send()
            .await
            .unwrap();
        let v: Value = resp.json().await.unwrap();
        v["items"].as_array().cloned().unwrap_or_default()
    }

    async fn create_member(&self, name: &str, handle: &str, github: Option<&str>) -> String {
        let mut body = json!({"name": name, "handle": handle});
        if let Some(g) = github {
            body["github_login"] = json!(g);
        }
        let resp = self
            .http
            .post(format!("{}/api/v1/mypulse/admin/members", self.base))
            .bearer_auth(ADMIN_TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let v: Value = resp.json().await.unwrap();
        v["enrollment_token"].as_str().unwrap().to_string()
    }

    async fn post_webhook(&self, event: &str, delivery: &str, payload: &Value) {
        let body = serde_json::to_vec(payload).unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(WEBHOOK_SECRET.as_bytes()).unwrap();
        mac.update(&body);
        let sig = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        let resp = self
            .http
            .post(format!("{}/api/v1/mypulse/github/webhook", self.base))
            .header("x-github-event", event)
            .header("x-github-delivery", delivery)
            .header("x-hub-signature-256", sig)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "{}",
            resp.text().await.unwrap_or_default()
        );
    }
}

fn write_client_config(home: &Path, root: &Path, base: &str) {
    std::fs::create_dir_all(home).unwrap();
    let mut cfg = AppConfig::default();
    cfg.server.url = base.to_string();
    cfg.discovery.roots = vec![root.to_path_buf()];
    cfg.discovery.auto_scan_home = false;
    cfg.watcher.debounce_seconds = 1;
    cfg.watcher.max_watched_workspaces = 50;
    cfg.sync.flush_window_seconds = 0;
    cfg.sync.heartbeat_seconds = 3;
    cfg.sync.max_batch_size = 100;
    cfg.sync.backoff_base_ms = 200;
    cfg.sync.backoff_max_ms = 1000;
    cfg.discovery.worktree_reconcile_seconds = 2;
    cfg.discovery.repository_reconcile_minutes = 1;
    cfg.session.stale_seconds = 3600;
    cfg.save(&home.join("config.toml")).unwrap();
}

fn init_client(home: &Path, root: &Path, base: &str, token: &str, device: &str) {
    write_client_config(home, root, base);
    let out = cli(
        home,
        home,
        &[
            "init",
            "--yes",
            "--server",
            base,
            "--roots",
            root.to_str().unwrap(),
            "--token",
            token,
            "--device-name",
            device,
        ],
    );
    assert!(
        out.status.success(),
        "init failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        home.join("credentials.json").exists(),
        "login during init should store credentials (file backend)"
    );
    let raw = std::fs::read_to_string(home.join("credentials.json")).unwrap();
    assert!(!raw.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_members_real_repos_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let server = {
        let cfg = ServerConfig {
            bind: "127.0.0.1:0".to_string(),
            db_path: tmp.path().join("server.db"),
            admin_token: Some(ADMIN_TOKEN.to_string()),
            dashboard_token: None,
            github_webhook_secret: Some(WEBHOOK_SECRET.to_string()),
            github_token: None,
            github_repos: vec![],
            github_poll_seconds: 900,
            offline_timeout_seconds: 180,
            public_url: None,
            ..ServerConfig::default()
        };
        mypulse_server::start(cfg).await.unwrap()
    };
    let base = server.base_url();

    // --- Real git repositories for two users ---
    let root_a = tmp.path().join("user_a").join("projects");
    let root_b = tmp.path().join("user_b").join("projects");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();

    // User A: shared "alpha" clone (SSH remote) + linked worktree + local-only repo.
    let repo_a = root_a.join("alpha");
    init_repo_with_commit(&repo_a).unwrap();
    git_sync(
        &repo_a,
        &["remote", "add", "origin", "git@github.com:Acme/Alpha.git"],
    )
    .unwrap();
    git_sync(&repo_a, &["checkout", "-q", "-b", "feat/alice-auth"]).unwrap();
    let repo_a_wt = root_a.join("alpha-experiment");
    git_sync(
        &repo_a,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/alice-perf",
            repo_a_wt.to_str().unwrap(),
        ],
    )
    .unwrap();
    let repo_beta = root_a.join("beta-local");
    init_repo_with_commit(&repo_beta).unwrap();

    // User B: second clone of "alpha" (HTTPS remote) + separate repo "gamma".
    let repo_b = root_b.join("alpha");
    init_repo_with_commit(&repo_b).unwrap();
    git_sync(
        &repo_b,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/alpha.git",
        ],
    )
    .unwrap();
    git_sync(&repo_b, &["checkout", "-q", "-b", "feat/bob-auth"]).unwrap();
    let repo_gamma = root_b.join("gamma");
    init_repo_with_commit(&repo_gamma).unwrap();
    git_sync(
        &repo_gamma,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/gamma.git",
        ],
    )
    .unwrap();

    let home_a = tmp.path().join("home_a");
    let home_b = tmp.path().join("home_b");

    let harness = Harness {
        _tmp: tmp,
        server,
        http: reqwest::Client::new(),
        base: base.clone(),
        home_a: home_a.clone(),
        home_b: home_b.clone(),
        root_a: root_a.clone(),
        root_b: root_b.clone(),
    };

    // --- Register two members (with GitHub links) and initialize clients ---
    let token_alice = harness
        .create_member("Alice", "alice", Some("alice-gh"))
        .await;
    let token_bob = harness.create_member("Bob", "bob", Some("bob-gh")).await;
    init_client(&home_a, &root_a, &base, &token_alice, "alice-macbook");
    init_client(&home_b, &root_b, &base, &token_bob, "bob-linux");

    // Config commands work without the daemon.
    assert_eq!(
        cli_ok(
            &home_a,
            &home_a,
            &["config", "get", "privacy.share_file_paths"]
        )
        .trim(),
        "true"
    );
    let cfg_json = cli_json(&home_a, &home_a, &["config", "show", "--json"]);
    assert_eq!(cfg_json["config"]["server"]["url"], base);
    assert!(
        cfg_json["config"].to_string().find("mpd_").is_none(),
        "config must never contain device tokens"
    );

    // --- Start both daemons ---
    let _guard_a = DaemonGuard {
        home: home_a.clone(),
    };
    let _guard_b = DaemonGuard {
        home: home_b.clone(),
    };
    cli_ok(&home_a, &root_a, &["start"]);
    cli_ok(&home_b, &root_b, &["start"]);
    assert!(cli_ok(&home_a, &root_a, &["status"]).contains("running"));
    assert!(cli_ok(&home_b, &root_b, &["status"]).contains("running"));

    // --- Wait for automatic discovery + initial sync from both devices ---
    let harness_ref = &harness;
    wait_until(
        Duration::from_secs(30),
        "both devices discovered and synced",
        || async move {
            let state = harness_ref.state().await;
            let repos = state["repositories"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let wts = state["worktrees"].as_array().cloned().unwrap_or_default();
            let members = state["members"].as_array().cloned().unwrap_or_default();
            repos.len() == 3 && wts.len() == 5 && members.len() == 2
        },
    )
    .await;

    let state = harness.state().await;
    let repos = state["repositories"].as_array().unwrap();
    let alpha = repos
        .iter()
        .find(|r| r["name"] == "alpha")
        .expect("alpha repository");
    assert_eq!(alpha["canonical_remote"], "github.com/acme/alpha");
    assert_eq!(
        alpha["active_workspaces"], 3,
        "two worktrees for Alice + one clone for Bob"
    );
    assert_eq!(alpha["active_members"], json!(["Alice", "Bob"]));
    let beta = repos.iter().find(|r| r["name"] == "beta-local").unwrap();
    assert!(
        beta["repository_id"]
            .as_str()
            .unwrap()
            .starts_with("local_"),
        "local-only repository uses a local id"
    );
    let gamma = repos.iter().find(|r| r["name"] == "gamma").unwrap();
    assert!(gamma["repository_id"]
        .as_str()
        .unwrap()
        .starts_with("repo_"));

    let wts = state["worktrees"].as_array().unwrap();
    let alice_wt = wts
        .iter()
        .find(|w| w["branch"] == "feat/alice-perf")
        .expect("linked worktree from Alice");
    assert_eq!(alice_wt["member_name"], "Alice");
    assert_eq!(alice_wt["is_main"], false);
    let bob_wt = wts
        .iter()
        .find(|w| w["branch"] == "feat/bob-auth")
        .expect("Bob's alpha clone");
    assert_eq!(bob_wt["member_name"], "Bob");
    assert_eq!(bob_wt["repository_id"], alpha["repository_id"]);

    // Members view: online devices, worktrees per member, separate device state.
    let members = state["members"].as_array().unwrap();
    let alice_summary = members
        .iter()
        .find(|m| m["member"]["handle"] == "alice")
        .unwrap();
    assert_eq!(alice_summary["online"], true);
    assert_eq!(alice_summary["worktrees"].as_array().unwrap().len(), 3);
    assert_eq!(alice_summary["devices"][0]["name"], "alice-macbook");

    // Local CLI views reflect the same registry.
    let local_wts = cli_json(&home_a, &root_a, &["worktrees", "--json"])["worktrees"]
        .as_array()
        .cloned()
        .unwrap();
    assert_eq!(local_wts.len(), 3);
    let local_repos = cli_json(&home_a, &root_a, &["repositories", "--json"])["repositories"]
        .as_array()
        .cloned()
        .unwrap();
    assert_eq!(local_repos.len(), 2);
    assert!(cli_ok(&home_a, &root_a, &["worktrees"]).contains("alpha-experiment"));

    // No absolute paths or credentials in any synced event stored on the server.
    {
        let db = harness.server.state.db.lock();
        let mut stmt = db.prepare("SELECT payload_json FROM events").unwrap();
        let payloads: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let all = payloads.join("\n");
        assert!(
            !all.contains("/user_a/"),
            "absolute paths must never be uploaded"
        );
        assert!(!all.contains(root_a.to_str().unwrap()));
        assert!(!all.contains("ghp_"));
    }

    // --- Work sessions via CLI (human and agent adapters) ---
    let out = cli_json(
        &home_a,
        &repo_a,
        &[
            "session",
            "start",
            "--objective",
            "Implement execution records",
            "--issue",
            "#42",
            "--json",
        ],
    );
    let session_a = out["session"]["session_id"].as_str().unwrap().to_string();
    cli_ok(
        &home_a,
        &repo_a,
        &["session", "update", "--step", "Implement storage API"],
    );
    cli_ok(
        &home_a,
        &repo_a,
        &["session", "block", "--reason", "Waiting for API changes"],
    );
    let _ = cli_json(&home_a, &repo_a, &["sessions", "--json"]);

    let out = cli_json(
        &home_b,
        &repo_b,
        &[
            "session",
            "start",
            "--objective",
            "Build ingestion pipeline",
            "--issue",
            "#42",
            "--json",
        ],
    );
    let session_b = out["session"]["session_id"].as_str().unwrap().to_string();
    cli_ok(
        &home_b,
        &repo_b,
        &["session", "update", "--step", "Write batch endpoint"],
    );
    cli_ok(
        &home_b,
        &repo_b,
        &[
            "test",
            "completed",
            "--outcome",
            "passed",
            "--passed",
            "12",
            "--failed",
            "0",
            "--framework",
            "cargo",
        ],
    );

    // Agent adapter: Claude Code SessionStart hook on Alice's linked worktree, delivered over stdin.
    {
        use std::io::Write;
        let mut child = Command::new(bin())
            .args(["--home", home_a.to_str().unwrap(), "hook", "claude-code"])
            .current_dir(&repo_a_wt)
            .env("MYPULSE_CREDENTIAL_BACKEND", "file")
            .env("RUST_LOG", "warn")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let payload = json!({
            "hook_event_name": "SessionStart",
            "session_id": "cc-e2e-1",
            "cwd": repo_a_wt.to_string_lossy(),
            "prompt": "TOP SECRET PROMPT TEXT"
        });
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "hook failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let _ = session_a;
        let _ = session_b;
    }

    wait_until(
        Duration::from_secs(20),
        "sessions, blocker and test results synced",
        || async move {
            let state = harness_ref.state().await;
            let sessions = state["sessions"].as_array().cloned().unwrap_or_default();
            let has_alice_blocked = sessions.iter().any(|s| {
                s["objective"] == "Implement execution records"
                    && s["status"] == "blocked"
                    && s["current_step"] == "Implement storage API"
                    && s["blockers"][0] == "Waiting for API changes"
            });
            let has_bob = sessions.iter().any(|s| {
                s["objective"] == "Build ingestion pipeline"
                    && s["status"] == "active"
                    && s["test_status"]["outcome"] == "passed"
                    && s["test_status"]["passed"] == 12
            });
            let has_cc = sessions.iter().any(|s| {
                s["source"] == "claude-code"
                    && s["status"] == "active"
                    && s["objective"].is_null()
                    && s["workspace_id"] == serde_json::json!(alice_wt["workspace_id"])
            });
            has_alice_blocked && has_bob && has_cc
        },
    )
    .await;

    // Hook prompt text never reaches the server.
    {
        let db = harness.server.state.db.lock();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM events WHERE payload_json LIKE '%TOP SECRET%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "hook prompt text must never be uploaded");
    }

    // Timeline contains meaningful events only.
    let activity = harness.activity().await;
    let summaries: Vec<String> = activity
        .iter()
        .map(|a| a["summary"].as_str().unwrap_or("").to_string())
        .collect();
    assert!(summaries
        .iter()
        .any(|s| s.starts_with("开始工作：Implement execution records")));
    assert!(summaries.iter().any(|s| s == "步骤：Implement storage API"));
    assert!(summaries
        .iter()
        .any(|s| s.starts_with("受阻：Waiting for API changes")));
    assert!(summaries
        .iter()
        .any(|s| s.starts_with("测试通过：12 通过，0 失败")));
    assert!(summaries
        .iter()
        .any(|s| s.starts_with("创建工作树，分支 feat/alice-perf")));
    assert!(!activity
        .iter()
        .any(|a| a["event_type"] == "git.workspace_changed"));
    assert!(!activity
        .iter()
        .any(|a| a["event_type"] == "device.heartbeat"));

    // --- Real filesystem/git watching + overlap detection ---
    std::fs::write(repo_b.join("README.md"), "# test\n// bob change\n").unwrap();
    let harness_ref = &harness;
    wait_until(
        Duration::from_secs(15),
        "Bob's file change reaches the server",
        || async move {
            let state = harness_ref.state().await;
            state["worktrees"]
                .as_array()
                .map(|wts| {
                    wts.iter().any(|w| {
                        w["member_id"] == serde_json::json!(bob_wt["member_id"])
                            && w["branch"] == "feat/bob-auth"
                            && w["changed_files"]
                                .as_array()
                                .map(|f| f.iter().any(|x| x == "README.md"))
                                .unwrap_or(false)
                    })
                })
                .unwrap_or(false)
        },
    )
    .await;

    // Alice edits the same relative path in her main worktree (where her
    // blocked session for issue #42 lives) -> overlapping file paths + issue.
    std::fs::write(repo_a.join("README.md"), "# test\n// alice change\n").unwrap();
    wait_until(
        Duration::from_secs(15),
        "potential overlap detected across members",
        || async move {
            let state = harness_ref.state().await;
            state["overlaps"]
                .as_array()
                .map(|items| {
                    items.iter().any(|o| {
                        o["classification"] == "potential_overlap"
                            && o["kind"] == "cross_member"
                            && o["repository_id"] == alpha["repository_id"]
                            && o["reasons"]
                                .as_array()
                                .map(|rs| {
                                    rs.iter().any(|r| {
                                        r["kind"] == "changed_files"
                                            && r["detail"]
                                                .as_str()
                                                .unwrap_or("")
                                                .contains("README.md")
                                    }) && rs.iter().any(|r| {
                                        r["kind"] == "related_issue"
                                            && r["detail"].as_str().unwrap_or("").contains("#42")
                                    })
                                })
                                .unwrap_or(false)
                    })
                })
                .unwrap_or(false)
        },
    )
    .await;

    // Commit on Bob's branch -> git.commit_created on the timeline, ahead of local tracking.
    git_sync(&repo_b, &["add", "README.md"]).unwrap();
    git_sync(&repo_b, &["commit", "-q", "-m", "Add login"]).unwrap();
    let harness_ref = &harness;
    wait_until(
        Duration::from_secs(15),
        "commit reaches server timeline",
        || async move {
            let activity = harness_ref.activity().await;
            activity
                .iter()
                .any(|a| a["event_type"] == "git.commit_created" && a["member_name"] == "Bob")
        },
    )
    .await;

    // Branch switch on Alice's main worktree -> branch_changed on the timeline.
    git_sync(&repo_a, &["checkout", "-q", "-b", "feat/alice-payments"]).unwrap();
    let harness_ref = &harness;
    wait_until(
        Duration::from_secs(15),
        "branch switch reaches server timeline",
        || async move {
            let activity = harness_ref.activity().await;
            activity.iter().any(|a| {
                a["event_type"] == "git.branch_changed"
                    && a["summary"]
                        .as_str()
                        .unwrap_or("")
                        .contains("feat/alice-payments")
            })
        },
    )
    .await;

    // --- SSE: initial state + live incremental update ---
    let sse_resp = harness
        .http
        .get(format!("{}/api/v1/mypulse/stream", base))
        .bearer_auth(ADMIN_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut sse = sse_resp;
    let mut buf = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    // Wait for the complete state frame payload (the header line alone can be
    // split across chunks when the frame is large).
    while !(buf.contains("\"handle\":\"alice\"") && buf.contains("\"handle\":\"bob\""))
        && Instant::now() < deadline
    {
        if let Ok(Some(chunk)) = tokio::time::timeout(Duration::from_secs(2), sse.chunk())
            .await
            .unwrap_or(Ok(None))
        {
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    }
    assert!(
        buf.contains("event: state"),
        "SSE must start with a full state frame"
    );
    assert!(buf.contains("\"handle\":\"alice\"") && buf.contains("\"handle\":\"bob\""));
    // Trigger a live update from Alice and read it from the stream.
    cli_ok(
        &home_a,
        &repo_a,
        &["session", "update", "--step", "Wire SSE dashboard"],
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_live = false;
    while Instant::now() < deadline {
        if buf.contains("Wire SSE dashboard") {
            saw_live = true;
            break;
        }
        match tokio::time::timeout(Duration::from_millis(1500), sse.chunk()).await {
            Ok(Ok(Some(chunk))) => buf.push_str(&String::from_utf8_lossy(&chunk)),
            // A 3 s client-side batch flush window can legitimately exceed the
            // 1.5 s read slice; keep waiting until the overall deadline.
            _ => continue,
        }
    }
    assert!(saw_live, "live SSE update with the new step must arrive");
    drop(sse);

    // --- GitHub webhook: PR + push linked to member and repository ---
    let repo_payload = json!({"full_name": "Acme/Alpha", "name": "Alpha"});
    harness
        .post_webhook(
            "pull_request",
            "e2e-delivery-1",
            &json!({
                "action": "opened", "number": 101,
                "pull_request": {"number": 101, "title": "Add auth flow", "state": "open", "merged": false, "draft": false,
                    "head": {"ref": "feat/bob-auth"}, "base": {"ref": "main"},
                    "html_url": "https://github.com/acme/alpha/pull/101", "user": {"login": "bob-gh"},
                    "updated_at": "2026-12-30T11:00:00Z"},
                "repository": repo_payload, "sender": {"login": "bob-gh"}
            }),
        )
        .await;
    harness
        .post_webhook(
            "push",
            "e2e-delivery-2",
            &json!({
                "ref": "refs/heads/feat/bob-auth", "before": "0", "after": "abc",
                "commits": [{"id": "abc", "timestamp": "2026-12-30T11:01:00Z"}],
                "repository": repo_payload, "sender": {"login": "bob-gh"}
            }),
        )
        .await;
    let state = harness.state().await;
    let alpha = state["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "alpha")
        .unwrap()
        .clone();
    assert_eq!(alpha["pull_requests"][0]["number"], 101);
    assert_eq!(alpha["pull_requests"][0]["head_ref"], "feat/bob-auth");
    let activity = harness.activity().await;
    let pr_item = activity
        .iter()
        .find(|a| a["summary"] == "打开 PR #101：Add auth flow")
        .expect("PR activity");
    assert_eq!(pr_item["source"], "github");
    assert_eq!(pr_item["member_name"], "Bob");
    assert_eq!(pr_item["repository_name"], "alpha");
    // PR head branch matches Bob's active worktree branch in the Projects view data.
    let bob_wt_on_server = state["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["branch"] == "feat/bob-auth")
        .unwrap();
    assert_eq!(bob_wt_on_server["repository_id"], alpha["repository_id"]);

    // --- Project ACL isolation using Alice's device token ---
    let gamma_id = gamma["repository_id"].as_str().unwrap().to_string();
    let resp = harness
        .http
        .post(format!(
            "{}/api/v1/mypulse/admin/projects/{}/access",
            base, gamma_id
        ))
        .bearer_auth(ADMIN_TOKEN)
        .json(&json!({"action": "restrict"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let alice_creds: Value =
        serde_json::from_str(&std::fs::read_to_string(home_a.join("credentials.json")).unwrap())
            .unwrap();
    let alice_token = alice_creds["access_token"].as_str().unwrap().to_string();
    let resp = harness
        .http
        .get(format!("{}/api/v1/mypulse/repositories", base))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap();
    let visible: Value = resp.json().await.unwrap();
    let names: Vec<&str> = visible["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"alpha") && !names.contains(&"gamma"),
        "ACL must hide restricted repo from Alice: {names:?}"
    );
    // Admin dashboard still sees everything; granting Alice restores visibility.
    assert_eq!(
        harness.state().await["repositories"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let resp = harness
        .http
        .post(format!(
            "{}/api/v1/mypulse/admin/projects/{}/access",
            base, gamma_id
        ))
        .bearer_auth(ADMIN_TOKEN)
        .json(&json!({"action": "grant", "member": "alice"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = harness
        .http
        .get(format!("{}/api/v1/mypulse/repositories", base))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap();
    let visible: Value = resp.json().await.unwrap();
    assert_eq!(visible["repositories"].as_array().unwrap().len(), 3);

    // --- Repository sharing switch (CLI -> local privacy + server visibility) ---
    let b_share = cli_json(&home_b, &root_b, &["share", "--json"]);
    let b_items = b_share["repositories"].as_array().unwrap();
    assert!(!b_items.is_empty());
    assert!(b_items.iter().all(|r| r["visibility"] == "team"));
    let listed = cli_ok(&home_b, &root_b, &["share"]);
    assert!(
        listed.contains("gamma") && listed.contains("team"),
        "{listed}"
    );

    let out = cli_ok(&home_b, &root_b, &["share", "gamma", "--private"]);
    assert!(
        out.contains("private") && out.contains("Server visibility updated"),
        "{out}"
    );
    let after = cli_json(&home_b, &root_b, &["share", "--json"]);
    let gamma_share = after["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "gamma")
        .unwrap();
    assert_eq!(gamma_share["visibility"], "private");
    assert_eq!(gamma_share["shared"], false);

    // Server flips visibility synchronously and hides it from other members.
    let state = harness.state().await;
    let gamma_repo = state["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "gamma")
        .unwrap()
        .clone();
    assert_eq!(gamma_repo["visibility"], "private");
    let bob_id = state["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["member"]["handle"] == "bob")
        .unwrap()["member"]["id"]
        .clone();
    assert_eq!(gamma_repo["owner_member_id"], bob_id);
    let resp = harness
        .http
        .get(format!("{}/api/v1/mypulse/repositories", base))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap();
    let visible: Value = resp.json().await.unwrap();
    let names: Vec<&str> = visible["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert!(!names.contains(&"gamma"), "private repo leaked: {names:?}");

    // Switching back to team restores visibility for other members.
    let out = cli_ok(&home_b, &root_b, &["share", "gamma", "--team"]);
    assert!(out.contains("shared with the team"), "{out}");
    let resp = harness
        .http
        .get(format!("{}/api/v1/mypulse/repositories", base))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap();
    let visible: Value = resp.json().await.unwrap();
    assert_eq!(visible["repositories"].as_array().unwrap().len(), 3);

    // --- Bulk sharing switches ---
    let v = cli_json(&home_b, &root_b, &["share", "--all-private", "--json"]);
    assert_eq!(v["visibility"], "private");
    assert!(v["updated"].as_u64().unwrap() >= 2, "{v}");
    let after = cli_json(&home_b, &root_b, &["share", "--json"]);
    assert!(after["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["visibility"] == "private" && r["shared"] == false));
    let v = cli_json(&home_b, &root_b, &["share", "--all-team", "--json"]);
    assert_eq!(v["visibility"], "team");
    let after = cli_json(&home_b, &root_b, &["share", "--json"]);
    assert!(after["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["visibility"] == "team" && r["shared"] == true));
    // Conflicting bulk/selector options are rejected.
    let bad = cli(&home_b, &root_b, &["share", "gamma", "--all-team"]);
    assert!(!bad.status.success());

    // --- AI summary configuration (local only; no provider is called here) ---
    let ai = cli_json(&home_a, &root_a, &["ai", "status", "--json"]);
    assert_eq!(ai["enabled"], false);
    assert_eq!(ai["provider"], "anthropic");
    assert_eq!(ai["model"], "claude-opus-5-6");
    assert_eq!(ai["key_configured"], false);
    assert_eq!(ai["api_key_source"], "none");
    cli_ok(
        &home_a,
        &root_a,
        &["ai", "set-key", "--key", "sk-ant-e2e-test-key"],
    );
    let ai = cli_json(&home_a, &root_a, &["ai", "status", "--json"]);
    assert_eq!(ai["key_configured"], true);
    assert_eq!(ai["api_key_source"], "file");
    let config_text = std::fs::read_to_string(home_a.join("config.toml")).unwrap();
    assert!(
        !config_text.contains("sk-ant-e2e-test-key"),
        "API key must never be written to config.toml"
    );
    let key_file = std::fs::read_to_string(home_a.join("ai_credentials.json")).unwrap();
    assert!(key_file.contains("sk-ant-e2e-test-key"));
    cli_ok(
        &home_a,
        &root_a,
        &[
            "ai",
            "set-key",
            "--key",
            "sk-openai-e2e-key",
            "--provider",
            "openai",
        ],
    );
    let ai = cli_json(&home_a, &root_a, &["ai", "status", "--json"]);
    assert_eq!(ai["api_key_source"], "file");
    cli_ok(&home_a, &root_a, &["ai", "clear-key"]);
    let ai = cli_json(&home_a, &root_a, &["ai", "status", "--json"]);
    assert_eq!(ai["key_configured"], false);
    cli_ok(
        &home_a,
        &root_a,
        &["ai", "clear-key", "--provider", "openai"],
    );
    cli_ok(
        &home_a,
        &root_a,
        &["config", "set", "ai.model", "claude-sonnet-5-6"],
    );
    assert_eq!(
        cli_ok(&home_a, &root_a, &["config", "get", "ai.model"]).trim(),
        "claude-sonnet-5-6"
    );
    cli_ok(&home_a, &root_a, &["config", "set", "ai.model", ""]);
    assert_eq!(
        cli_ok(&home_a, &root_a, &["config", "get", "ai.model"]).trim(),
        "claude-opus-5-6"
    );

    // --- Doctor and pause/resume ---
    let report = cli_json(&home_a, &root_a, &["doctor", "--json"]);
    assert_eq!(report["ok"], true, "doctor: {report}");
    for check in report["checks"].as_array().unwrap() {
        assert_eq!(check["ok"], true, "doctor check failed: {check}");
    }
    cli_ok(&home_a, &root_a, &["pause"]);
    let status = cli_json(&home_a, &root_a, &["status", "--json"]);
    assert_eq!(status["paused"], true);
    cli_ok(&home_a, &root_a, &["resume"]);
    let status = cli_json(&home_a, &root_a, &["status", "--json"]);
    assert_eq!(status["paused"], false);

    // --- Device revocation: Bob's credential stops working, events stay queued ---
    let bob_status = cli_json(&home_b, &root_b, &["status", "--json"]);
    let bob_device = bob_status["device_id"].as_str().unwrap().to_string();
    let resp = harness
        .http
        .delete(format!("{}/api/v1/mypulse/devices/{}", base, bob_device))
        .bearer_auth(ADMIN_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // New activity on Bob's device is queued locally but rejected (401) on sync.
    cli_ok(
        &home_b,
        &repo_b,
        &["session", "update", "--step", "After revocation"],
    );
    wait_until(
        Duration::from_secs(15),
        "Bob's sync reports unauthorized",
        || {
            let home_b = &home_b;
            let root_b = &root_b;
            async move {
                let s = cli_json(home_b, root_b, &["sync", "status", "--json"]);
                s["state"] == "unauthorized"
            }
        },
    )
    .await;
    let bob_sync = cli_json(&home_b, &root_b, &["sync", "status", "--json"]);
    assert!(
        bob_sync["pending_events"].as_u64().unwrap() >= 1,
        "events stay queued after revocation: {bob_sync}"
    );
    assert!(bob_sync["last_error"]
        .as_str()
        .unwrap_or("")
        .contains("rejected"));
    // Bob's pending step must not appear on the server.
    let state = harness.state().await;
    assert!(!state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["current_step"] == "After revocation"));
    // Logout clears local credentials.
    let out = cli(&home_b, &root_b, &["logout"]);
    assert!(out.status.success());
    assert!(!home_b.join("credentials.json").exists());

    // --- Stop both daemons; the processes must actually exit ---
    let pid_a = cli_json(&home_a, &root_a, &["status", "--json"])["pid"]
        .as_u64()
        .unwrap() as u32;
    let pid_b = cli_json(&home_b, &root_b, &["status", "--json"])["pid"]
        .as_u64()
        .unwrap() as u32;
    cli_ok(&home_a, &root_a, &["stop"]);
    cli_ok(&home_b, &root_b, &["stop"]);
    let status_a = cli_json(&home_a, &root_a, &["status", "--json"]);
    assert_eq!(status_a["running"], false);
    let alive = |pid: u32| {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && (alive(pid_a) || alive(pid_b)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!alive(pid_a), "daemon A (pid {pid_a}) must exit after stop");
    assert!(!alive(pid_b), "daemon B (pid {pid_b}) must exit after stop");

    let _ = (
        &harness.home_a,
        &harness.home_b,
        &harness.root_a,
        &harness.root_b,
        &repo_gamma,
    );
}
