//! Integration tests against real Git repositories and worktrees.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use mypulse_core::adapters::{self, AdapterInput};
use mypulse_core::config::AppConfig;
use mypulse_core::discovery::{discover_full, discover_target, validate_scan_root};
use mypulse_core::git::{git_sync, init_repo_with_commit};
use mypulse_core::runtime::WorkspaceRuntime;
use mypulse_core::session::{
    self, BlockRequest, FinishRequest, StartRequest, TestCompleteRequest, UpdateRequest,
};
use mypulse_core::storage::Store;
use mypulse_core::watcher::{
    reconcile_worktrees, refresh_workspace, spawn_watcher, RefreshTrigger,
};
use mypulse_protocol::events::*;
use mypulse_protocol::TestOutcome;

struct TestEnv {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    store: Arc<Store>,
    rt: Arc<WorkspaceRuntime>,
}

fn make_env(configure: impl FnOnce(&mut AppConfig)) -> TestEnv {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("code");
    std::fs::create_dir_all(&root).unwrap();
    let mut config = AppConfig::default();
    config.discovery.roots = vec![root.clone()];
    config.discovery.auto_scan_home = false;
    config.watcher.debounce_seconds = 1;
    configure(&mut config);
    let store = Arc::new(Store::open(&tmp.path().join("mypulse.db")).unwrap());
    let rt = mypulse_core::test_runtime(config, store.clone());
    TestEnv {
        _tmp: tmp,
        root,
        store,
        rt,
    }
}

fn outbox_events(store: &Store) -> Vec<ActivityEvent> {
    store
        .pending_batch(100_000)
        .unwrap()
        .iter()
        .map(|r| serde_json::from_str::<ActivityEvent>(&r.event_json).unwrap())
        .collect()
}

fn event_types(events: &[ActivityEvent]) -> Vec<EventType> {
    events.iter().map(|e| e.event_type()).collect()
}

async fn wait_for<F: FnMut() -> bool>(timeout: Duration, mut cond: F) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    cond()
}

#[tokio::test]
async fn discovers_repos_clones_worktrees_and_edge_cases() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("projects");
    std::fs::create_dir_all(&root).unwrap();

    // Repo with two clones (SSH + HTTPS with credentials in URL).
    let alpha = root.join("alpha");
    init_repo_with_commit(&alpha).unwrap();
    git_sync(
        &alpha,
        &["remote", "add", "origin", "git@github.com:Acme/Alpha.git"],
    )
    .unwrap();
    let alpha2 = root.join("alpha-clone");
    init_repo_with_commit(&alpha2).unwrap();
    git_sync(
        &alpha2,
        &[
            "remote",
            "add",
            "origin",
            "https://user:ghp_secret@github.com/acme/alpha.git",
        ],
    )
    .unwrap();

    // Linked worktree inside the root and one outside.
    let wt_inside = root.join("alpha-wt");
    git_sync(
        &alpha,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/inside",
            wt_inside.to_str().unwrap(),
        ],
    )
    .unwrap();
    let outside_dir = tmp.path().join("outside");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let wt_outside = outside_dir.join("alpha-outside");
    git_sync(
        &alpha,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/outside",
            wt_outside.to_str().unwrap(),
        ],
    )
    .unwrap();

    // Local-only repo, unborn repo, detached worktree.
    let local = root.join("localproj");
    init_repo_with_commit(&local).unwrap();
    let unborn = root.join("unborn");
    std::fs::create_dir_all(&unborn).unwrap();
    git_sync(&unborn, &["init", "-q", "-b", "trunk"]).unwrap();
    let detached = root.join("detached-wt");
    git_sync(
        &alpha,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            detached.to_str().unwrap(),
            "HEAD",
        ],
    )
    .unwrap();

    // Excluded directory containing a repo must never be scanned.
    let excluded = root.join("node_modules").join("hidden-pkg");
    init_repo_with_commit(&excluded).unwrap();

    // Unreadable directory must not abort the scan.
    let secret = root.join("secret");
    std::fs::create_dir_all(&secret).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    // Symlink loop.
    #[cfg(unix)]
    std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();

    // Submodule must not be registered as an independent workspace.
    let parent = root.join("parent-with-sub");
    init_repo_with_commit(&parent).unwrap();
    let sub_src = tmp.path().join("subsrc");
    init_repo_with_commit(&sub_src).unwrap();
    git_sync(
        &parent,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub_src.to_str().unwrap(),
            "libs/subsys",
        ],
    )
    .unwrap();
    git_sync(&parent, &["commit", "-q", "-m", "add submodule"]).unwrap();

    let config = AppConfig {
        discovery: mypulse_core::config::DiscoveryConfig {
            roots: vec![root.clone()],
            auto_scan_home: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let store = Arc::new(Store::open(&tmp.path().join("db.sqlite")).unwrap());
    let rt = mypulse_core::test_runtime(config, store.clone());

    let report = discover_full(&rt).await;
    assert!(
        report.errors.iter().any(|e| e.contains("secret")),
        "errors: {:?}",
        report.errors
    );
    assert!(!report.roots_failed.contains(&root.display().to_string()));

    let repos = store.list_repositories(false).unwrap();
    let workspaces = store.list_workspaces(false).unwrap();
    let events = outbox_events(&store);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Both alpha clones share repository_id but are distinct local repos.
    let alpha_repo_id = repos
        .iter()
        .find(|r| r.main_path.ends_with("alpha"))
        .unwrap()
        .repository_id
        .clone();
    let clone_row = repos
        .iter()
        .find(|r| r.main_path.ends_with("alpha-clone"))
        .unwrap();
    assert_eq!(clone_row.repository_id, alpha_repo_id);
    assert_eq!(
        clone_row.canonical_remote.as_deref(),
        Some("github.com/acme/alpha")
    );
    assert!(clone_row
        .canonical_remote
        .as_deref()
        .unwrap()
        .find("ghp_secret")
        .is_none());
    let alpha_row = repos
        .iter()
        .find(|r| r.main_path.ends_with("alpha"))
        .unwrap();
    assert_ne!(alpha_row.local_repository_id, clone_row.local_repository_id);

    // No repo discovered inside node_modules.
    assert!(!repos.iter().any(|r| r.main_path.contains("node_modules")));
    // Submodule not registered.
    assert!(!workspaces.iter().any(|w| w.path.contains("libs/subsys")));
    // Symlink loops did not create duplicates.
    assert!(!workspaces.iter().any(|w| w.path.contains("loop")));

    // Local-only repo has a local_ id and no canonical remote.
    let local_row = repos.iter().find(|r| r.name == "localproj").unwrap();
    assert!(local_row.repository_id.starts_with("local_"));
    assert!(!local_row.has_remote);

    // Unborn repo discovered with its branch name.
    let unborn_ws = workspaces
        .iter()
        .find(|w| w.path.ends_with("unborn"))
        .unwrap();
    assert_eq!(unborn_ws.state.branch.as_deref(), Some("trunk"));
    assert_eq!(unborn_ws.state.head_commit, None);

    // Detached worktree.
    let detached_ws = workspaces
        .iter()
        .find(|w| w.path.ends_with("detached-wt"))
        .unwrap();
    assert!(detached_ws.state.detached);
    assert!(detached_ws.state.head_commit.is_some());
    assert!(!detached_ws.is_main);

    // Outside-root worktree is recognized locally but not shared by default.
    let outside_ws = workspaces
        .iter()
        .find(|w| w.path.ends_with("alpha-outside"))
        .unwrap();
    assert!(outside_ws.outside_authorized_roots);
    let discovered_ids: BTreeSet<String> = events
        .iter()
        .filter(|e| e.event_type() == EventType::WorktreeDiscovered)
        .filter_map(|e| e.workspace_id.clone())
        .collect();
    let inside_ws = workspaces
        .iter()
        .find(|w| w.path == wt_inside.canonicalize().unwrap().to_string_lossy())
        .unwrap();
    assert!(discovered_ids.contains(&inside_ws.workspace_id));
    assert!(discovered_ids.contains(&detached_ws.workspace_id));
    assert!(!discovered_ids.contains(&outside_ws.workspace_id));

    // Remote repository discovered events never contain credentials or paths.
    let repo_events: Vec<&ActivityEvent> = events
        .iter()
        .filter(|e| e.event_type() == EventType::RepositoryDiscovered)
        .collect();
    assert_eq!(repo_events.len(), repos.len());
    let raw = serde_json::to_string(&events).unwrap();
    assert!(!raw.contains("ghp_secret"));
    assert!(!raw.contains(&root.to_string_lossy().to_string()));

    // Enabling share_outside_roots shares the outside worktree.
    let config2 = AppConfig {
        discovery: mypulse_core::config::DiscoveryConfig {
            roots: vec![root.clone()],
            auto_scan_home: false,
            share_outside_roots: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let store2 = Arc::new(Store::open(&tmp.path().join("db2.sqlite")).unwrap());
    let rt2 = mypulse_core::test_runtime(config2, store2.clone());
    let report2 = discover_full(&rt2).await;
    assert!(report2.worktrees_outside_roots >= 1);
    let events2 = outbox_events(&store2);
    let outside_ws2 = store2
        .list_workspaces(false)
        .unwrap()
        .into_iter()
        .find(|w| w.path.ends_with("alpha-outside"))
        .unwrap();
    assert!(outside_ws2.outside_authorized_roots);
    assert!(events2
        .iter()
        .any(|e| e.event_type() == EventType::WorktreeDiscovered
            && e.workspace_id.as_deref() == Some(outside_ws2.workspace_id.as_str())
            && matches!(&e.body, EventBody::WorktreeDiscovered(p) if p.outside_authorized_roots)));
}

#[tokio::test]
async fn scan_root_validation_refuses_dangerous_roots() {
    assert!(validate_scan_root(Path::new("/")).is_err());
    if let Some(home) = dirs::home_dir() {
        assert!(validate_scan_root(&home).is_err());
        if let Some(parent) = home.parent() {
            assert!(validate_scan_root(parent).is_err());
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let ok = validate_scan_root(tmp.path()).unwrap();
    assert!(ok.is_absolute());
}

#[tokio::test]
async fn removed_and_moved_repositories_emit_removal_events() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("code");
    std::fs::create_dir_all(&root).unwrap();
    let gone = root.join("gone");
    init_repo_with_commit(&gone).unwrap();
    git_sync(
        &gone,
        &["remote", "add", "origin", "git@github.com:o/gone.git"],
    )
    .unwrap();
    let kept = root.join("kept");
    init_repo_with_commit(&kept).unwrap();

    let config = AppConfig {
        discovery: mypulse_core::config::DiscoveryConfig {
            roots: vec![root.clone()],
            auto_scan_home: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let store = Arc::new(Store::open(&tmp.path().join("db.sqlite")).unwrap());
    let rt = mypulse_core::test_runtime(config, store.clone());
    let report = discover_full(&rt).await;
    assert_eq!(report.repositories_seen, 2);
    let gone_ws = store
        .list_workspaces(false)
        .unwrap()
        .into_iter()
        .find(|w| w.path.ends_with("gone"))
        .unwrap();

    // Delete one repository directory and rescan.
    std::fs::remove_dir_all(&gone).unwrap();
    let report = discover_full(&rt).await;
    assert_eq!(report.repositories_removed, 1);
    assert_eq!(report.worktrees_removed, 1);
    let events = outbox_events(&store);
    let removed_ws = events.iter().find(|e| {
        e.event_type() == EventType::WorktreeRemoved
            && e.workspace_id.as_deref() == Some(gone_ws.workspace_id.as_str())
    });
    assert!(removed_ws.is_some());
    if let Some(e) = removed_ws {
        if let EventBody::WorktreeRemoved(p) = &e.body {
            assert_eq!(p.reason, RemovalReason::Deleted);
        }
    }
    assert!(events
        .iter()
        .any(|e| e.event_type() == EventType::RepositoryRemoved));
    // Kept repository still active.
    assert_eq!(store.list_repositories(false).unwrap().len(), 1);

    // Moving a repository out of the root marks it Excluded.
    let moved = tmp.path().join("moved-outside");
    std::fs::rename(&kept, &moved).unwrap();
    let report = discover_full(&rt).await;
    assert_eq!(report.repositories_removed, 1);
    let events = outbox_events(&store);
    let last_removed = events
        .iter()
        .rev()
        .find(|e| e.event_type() == EventType::RepositoryRemoved)
        .unwrap();
    if let EventBody::RepositoryRemoved(p) = &last_removed.body {
        // The old path vanished (repository moved away), which is reported as
        // deleted from the device's point of view.
        assert_eq!(p.reason, RemovalReason::Deleted);
    }
}

#[tokio::test]
async fn missing_root_does_not_delete_registry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("code");
    std::fs::create_dir_all(&root).unwrap();
    init_repo_with_commit(&root.join("repo")).unwrap();
    let config = AppConfig {
        discovery: mypulse_core::config::DiscoveryConfig {
            roots: vec![root.clone()],
            auto_scan_home: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let store = Arc::new(Store::open(&tmp.path().join("db.sqlite")).unwrap());
    let rt = mypulse_core::test_runtime(config, store.clone());
    discover_full(&rt).await;
    assert_eq!(store.list_workspaces(false).unwrap().len(), 1);

    // Simulate an unmounted volume: root disappears.
    std::fs::rename(&root, tmp.path().join("unmounted")).unwrap();
    let report = discover_full(&rt).await;
    assert!(!report.roots_failed.is_empty());
    assert_eq!(
        report.repositories_removed, 0,
        "failed roots must not cause removals"
    );
    assert_eq!(store.list_workspaces(false).unwrap().len(), 1);
}

#[tokio::test]
async fn refresh_emits_branch_commit_and_workspace_events() {
    let env = make_env(|_| {});
    let repo = env.root.join("proj");
    init_repo_with_commit(&repo).unwrap();
    discover_full(&env.rt).await;
    let ws = env.store.list_workspaces(false).unwrap().remove(0);
    let baseline = outbox_events(&env.store).len();

    // No change -> no new events.
    refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity).await;
    assert_eq!(outbox_events(&env.store).len(), baseline);

    // Modify + untracked file.
    std::fs::write(repo.join("README.md"), "# test\nline2\nline3\n").unwrap();
    std::fs::write(repo.join("new.txt"), "x\n").unwrap();
    let outcome = refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity)
        .await
        .unwrap();
    assert!(outcome.dirty_changed);
    let events = outbox_events(&env.store);
    let ws_event = events.last().unwrap();
    assert_eq!(ws_event.event_type(), EventType::GitWorkspaceChanged);
    assert_eq!(ws_event.source, EventSource::GitWatcher);
    match &ws_event.body {
        EventBody::GitWorkspaceChanged(p) => {
            assert_eq!(p.modified_files, 1);
            assert_eq!(p.untracked_files, 1);
            assert_eq!(p.added_lines, 2);
            assert_eq!(p.changed_files, vec!["README.md"]);
            assert!(p.has_uncommitted_changes);
        }
        _ => panic!("unexpected body"),
    }

    // Stage and commit -> head_changed + commit_created.
    git_sync(&repo, &["add", "README.md"]).unwrap();
    refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity).await;
    git_sync(&repo, &["commit", "-q", "-m", "second"]).unwrap();
    let before = outbox_events(&env.store).len();
    let outcome = refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity)
        .await
        .unwrap();
    assert!(outcome.head_changed && outcome.commit_created);
    let events = outbox_events(&env.store);
    let new: Vec<&ActivityEvent> = events[before..].iter().collect();
    assert!(new
        .iter()
        .any(|e| e.event_type() == EventType::GitHeadChanged));
    let commit = new
        .iter()
        .find(|e| e.event_type() == EventType::GitCommitCreated)
        .unwrap();
    match &commit.body {
        EventBody::GitCommitCreated(p) => {
            assert_eq!(p.files_changed, 1);
            assert_eq!(p.insertions, 2);
            assert_eq!(p.branch.as_deref(), Some("main"));
            assert_eq!(p.commit_hash.len(), 40);
        }
        _ => panic!(),
    }

    // Branch switch (same head) -> branch_changed only.
    git_sync(&repo, &["checkout", "-q", "-b", "feat/x"]).unwrap();
    let before = outbox_events(&env.store).len();
    refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity).await;
    let events = outbox_events(&env.store);
    let new = &events[before..];
    assert_eq!(event_types(new), vec![EventType::GitBranchChanged]);
    match &new[0].body {
        EventBody::GitBranchChanged(p) => {
            assert_eq!(p.previous_branch.as_deref(), Some("main"));
            assert_eq!(p.branch.as_deref(), Some("feat/x"));
        }
        _ => panic!(),
    }

    // Detached HEAD -> branch_changed with detached=true.
    let head = git_sync(&repo, &["rev-parse", "HEAD"]).unwrap();
    git_sync(&repo, &["checkout", "-q", "--detach", &head]).unwrap();
    let before = outbox_events(&env.store).len();
    refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity).await;
    let events = outbox_events(&env.store);
    match &events[before].body {
        EventBody::GitBranchChanged(p) => {
            assert!(p.detached);
            assert_eq!(p.branch, None);
            assert_eq!(p.previous_branch.as_deref(), Some("feat/x"));
        }
        other => panic!("unexpected {other:?}"),
    }

    // Every queued event has a unique, positive device sequence (rows may be
    // coalesced in place, so the display order is by insertion id, not seq).
    let seqs: Vec<u64> = outbox_events(&env.store)
        .iter()
        .map(|e| e.sequence)
        .collect();
    let unique: BTreeSet<u64> = seqs.iter().copied().collect();
    assert_eq!(unique.len(), seqs.len());
    assert!(seqs.iter().all(|s| *s >= 1));

    // Pull-like head change (not a reflog "commit") does not emit commit_created.
    git_sync(&repo, &["checkout", "-q", "main"]).unwrap();
    refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity).await;
    git_sync(&repo, &["reset", "--hard", "-q", "HEAD~1"]).unwrap();
    let before = outbox_events(&env.store).len();
    refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity).await;
    let events = outbox_events(&env.store);
    assert!(events[before..]
        .iter()
        .any(|e| e.event_type() == EventType::GitHeadChanged));
    assert!(!events[before..]
        .iter()
        .any(|e| e.event_type() == EventType::GitCommitCreated));
}

#[tokio::test]
async fn watcher_pipeline_reacts_to_real_filesystem_events() {
    let env = make_env(|c| {
        c.watcher.debounce_seconds = 1;
        c.discovery.worktree_reconcile_seconds = 60;
    });
    let repo = env.root.join("watched");
    init_repo_with_commit(&repo).unwrap();
    let handle = spawn_watcher(env.rt.clone()).unwrap();
    discover_full(&env.rt).await;
    let ws = env.store.list_workspaces(false).unwrap().remove(0);
    handle.refresh_targets();
    // Allow watcher task to register OS watches.
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Freeze baseline.
    let baseline = outbox_events(&env.store).len();

    // File create/modify.
    std::fs::write(repo.join("feature.rs"), "fn main() {}\n// change\n").unwrap();
    let saw_change = wait_for(Duration::from_secs(8), || {
        outbox_events(&env.store)[baseline..]
            .iter()
            .any(|e| e.event_type() == EventType::GitWorkspaceChanged)
    })
    .await;
    assert!(
        saw_change,
        "expected git.workspace_changed from real fs watcher"
    );
    let events = outbox_events(&env.store);
    let changed = events[baseline..]
        .iter()
        .find(|e| e.event_type() == EventType::GitWorkspaceChanged)
        .unwrap();
    match &changed.body {
        EventBody::GitWorkspaceChanged(p) => {
            assert_eq!(p.untracked_files, 1);
            assert_eq!(p.changed_files, Vec::<String>::new());
        }
        _ => panic!(),
    }

    // Rapid burst of file writes is aggregated (debounced) into one event row.
    let before_burst = outbox_events(&env.store).len();
    for i in 0..25 {
        std::fs::write(repo.join("burst.txt"), format!("burst {i}\n")).unwrap();
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    tokio::time::sleep(Duration::from_millis(1800)).await;
    let burst_events: Vec<ActivityEvent> = outbox_events(&env.store)[before_burst..]
        .iter()
        .filter(|e| e.event_type() == EventType::GitWorkspaceChanged)
        .cloned()
        .collect();
    assert!(
        burst_events.len() <= 2,
        "burst produced {} events",
        burst_events.len()
    );

    // Stage + commit produces commit_created through the watcher.
    std::fs::write(repo.join("feature.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    git_sync(&repo, &["add", "."]).unwrap();
    git_sync(&repo, &["commit", "-q", "-m", "feature"]).unwrap();
    let saw_commit = wait_for(Duration::from_secs(8), || {
        outbox_events(&env.store)
            .iter()
            .any(|e| e.event_type() == EventType::GitCommitCreated)
    })
    .await;
    assert!(saw_commit, "expected git.commit_created");

    // Branch switch detected through .git metadata watch (common dir).
    git_sync(&repo, &["checkout", "-q", "-b", "feat/watched"]).unwrap();
    let saw_branch = wait_for(Duration::from_secs(8), || {
        outbox_events(&env.store).iter().any(|e| {
            e.event_type() == EventType::GitBranchChanged && e.workspace_id.as_deref() == Some(ws.workspace_id.as_str())
                && matches!(&e.body, EventBody::GitBranchChanged(p) if p.branch.as_deref() == Some("feat/watched"))
        })
    })
    .await;
    assert!(saw_branch, "expected git.branch_changed");

    // New repository created inside an authorized root is auto-discovered.
    let new_repo = env.root.join("fresh-project");
    init_repo_with_commit(&new_repo).unwrap();
    let saw_repo = wait_for(Duration::from_secs(10), || {
        env.store
            .list_repositories(false)
            .map(|repos| repos.iter().any(|r| r.main_path.ends_with("fresh-project")))
            .unwrap_or(false)
    })
    .await;
    assert!(
        saw_repo,
        "expected new repository inside root to be discovered"
    );

    handle.shutdown();
}

#[tokio::test]
async fn linked_worktree_watched_via_common_dir() {
    let env = make_env(|_| {});
    let repo = env.root.join("main-repo");
    init_repo_with_commit(&repo).unwrap();
    // Worktree lives outside roots under a directory we also watch explicitly
    // via config? Use share_outside_roots=true so the linked worktree is
    // watched; its metadata lives in the main repo's common dir.
    drop(env);
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("code");
    std::fs::create_dir_all(&root).unwrap();
    let repo = root.join("main-repo");
    init_repo_with_commit(&repo).unwrap();
    let outside = tmp.path().join("elsewhere").join("wt-feature");
    git_sync(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/linked",
            outside.to_str().unwrap(),
        ],
    )
    .unwrap();
    let config = AppConfig {
        discovery: mypulse_core::config::DiscoveryConfig {
            roots: vec![root.clone()],
            auto_scan_home: false,
            share_outside_roots: true,
            ..Default::default()
        },
        watcher: mypulse_core::config::WatcherConfig {
            debounce_seconds: 1,
            max_watched_workspaces: 50,
        },
        ..Default::default()
    };
    let store = Arc::new(Store::open(&tmp.path().join("db.sqlite")).unwrap());
    let rt = mypulse_core::test_runtime(config, store.clone());
    let handle = spawn_watcher(rt.clone()).unwrap();
    discover_full(&rt).await;
    handle.refresh_targets();
    let outside_ws = store
        .list_workspaces(false)
        .unwrap()
        .into_iter()
        .find(|w| w.path.ends_with("wt-feature"))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;

    std::fs::write(outside.join("linked.txt"), "data\n").unwrap();
    let saw = wait_for(Duration::from_secs(8), || {
        outbox_events(&store).iter().any(|e| {
            e.event_type() == EventType::GitWorkspaceChanged
                && e.workspace_id.as_deref() == Some(outside_ws.workspace_id.as_str())
        })
    })
    .await;
    assert!(saw, "linked worktree file change should be observed");

    // A new branch created via worktree metadata inside common dir triggers
    // branch switch for the linked worktree.
    git_sync(&outside, &["checkout", "-q", "-b", "feat/linked-2"]).unwrap();
    let saw_branch = wait_for(Duration::from_secs(8), || {
        outbox_events(&store).iter().any(|e| {
            e.event_type() == EventType::GitBranchChanged
                && e.workspace_id.as_deref() == Some(outside_ws.workspace_id.as_str())
                && matches!(&e.body, EventBody::GitBranchChanged(p) if p.branch.as_deref() == Some("feat/linked-2"))
        })
    })
    .await;
    assert!(
        saw_branch,
        "linked worktree branch change should be observed"
    );
    handle.shutdown();
}

#[tokio::test]
async fn reconciliation_tracks_worktree_add_and_remove() {
    let env = make_env(|_| {});
    let repo = env.root.join("repo");
    init_repo_with_commit(&repo).unwrap();
    discover_full(&env.rt).await;
    assert_eq!(env.store.list_workspaces(false).unwrap().len(), 1);

    let wt = env.root.join("repo-wt");
    git_sync(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/new",
            wt.to_str().unwrap(),
        ],
    )
    .unwrap();
    let report = reconcile_worktrees(&env.rt).await;
    assert_eq!(report.worktrees_added, 1);
    assert_eq!(env.store.list_workspaces(false).unwrap().len(), 2);
    assert!(outbox_events(&env.store).iter().any(|e| e.event_type() == EventType::WorktreeDiscovered
        && matches!(&e.body, EventBody::WorktreeDiscovered(p) if p.branch.as_deref() == Some("feat/new"))));

    // Removal.
    git_sync(
        &repo,
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    )
    .unwrap();
    let report = reconcile_worktrees(&env.rt).await;
    assert!(report.worktrees_removed >= 1);
    assert_eq!(env.store.list_workspaces(false).unwrap().len(), 1);
    assert!(outbox_events(&env.store)
        .iter()
        .any(|e| e.event_type() == EventType::WorktreeRemoved));

    // Ahead/behind and reconciled state_changed via a real local remote.
    let bare = env._tmp.path().join("remote.git");
    std::fs::create_dir_all(&bare).unwrap();
    git_sync(&bare, &["init", "-q", "--bare", "-b", "main"]).unwrap();
    git_sync(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]).unwrap();
    git_sync(&repo, &["push", "-q", "-u", "origin", "main"]).unwrap();
    std::fs::write(repo.join("ahead.txt"), "x\n").unwrap();
    git_sync(&repo, &["add", "."]).unwrap();
    git_sync(&repo, &["commit", "-q", "-m", "ahead"]).unwrap();
    let before = outbox_events(&env.store).len();
    reconcile_worktrees(&env.rt).await;
    let events = outbox_events(&env.store);
    let state_changed = events[before..]
        .iter()
        .find(|e| e.event_type() == EventType::WorktreeStateChanged)
        .expect("expected worktree.state_changed from reconciliation");
    match &state_changed.body {
        EventBody::WorktreeStateChanged(p) => {
            assert_eq!(p.ahead, Some(1));
            assert_eq!(p.behind, Some(0));
        }
        _ => panic!(),
    }
    let _ = env;
}

#[tokio::test]
async fn session_lifecycle_parallel_sessions_and_adapters() {
    let env = make_env(|c| c.session.stale_seconds = 3600);
    let repo = env.root.join("proj");
    init_repo_with_commit(&repo).unwrap();
    discover_full(&env.rt).await;

    let start = |key: Option<&str>, objective: Option<&str>| {
        let rt = env.rt.clone();
        let repo = repo.clone();
        let key = key.map(String::from);
        let objective = objective.map(String::from);
        async move {
            session::start(
                &rt,
                StartRequest {
                    objective,
                    source: Some(EventSource::SessionCli),
                    agent_key: key,
                    cwd: Some(repo),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
        }
    };

    let a = start(None, Some("Implement execution records")).await;
    let a_row = a.session.unwrap();
    assert!(a.event_emitted);
    assert!(a_row.repository_id.is_some());
    assert!(a_row.workspace_id.is_some());
    assert_eq!(a_row.status, SessionStatus::Active);

    let ev = outbox_events(&env.store);
    let started = ev
        .iter()
        .find(|e| e.event_type() == EventType::SessionStarted)
        .unwrap();
    assert_eq!(
        started.session_id.as_deref(),
        Some(a_row.session_id.as_str())
    );
    assert!(started.repository_id.is_some());
    match &started.body {
        EventBody::SessionStarted(p) => {
            assert_eq!(p.objective.as_deref(), Some("Implement execution records"));
            assert_eq!(p.status, Some(SessionStatus::Active));
        }
        _ => panic!(),
    }

    // Update with blocker + resume.
    let updated = session::update(
        &env.rt,
        UpdateRequest {
            cwd: Some(repo.clone()),
            current_step: Some("Implement storage API".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(updated.event_emitted);
    let blocked = session::block(
        &env.rt,
        BlockRequest {
            cwd: Some(repo.clone()),
            reason: "Waiting for API changes".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        blocked.session.as_ref().unwrap().status,
        SessionStatus::Blocked
    );
    assert_eq!(
        blocked.session.as_ref().unwrap().blockers,
        vec!["Waiting for API changes"]
    );
    let resumed = session::update(
        &env.rt,
        UpdateRequest {
            cwd: Some(repo.clone()),
            current_step: Some("API ready".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        resumed.session.as_ref().unwrap().status,
        SessionStatus::Active
    );
    assert!(resumed.session.as_ref().unwrap().blockers.is_empty());

    // Test completion attaches to the session.
    let tested = session::test_completed(
        &env.rt,
        TestCompleteRequest {
            cwd: Some(repo.clone()),
            framework: Some("cargo".into()),
            outcome: TestOutcome::Passed,
            passed: Some(12),
            failed: Some(0),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(tested.event_emitted);
    let ts = tested.session.unwrap().test_status.unwrap();
    assert_eq!(ts.passed, Some(12));

    let finished = session::finish(
        &env.rt,
        FinishRequest {
            cwd: Some(repo.clone()),
            summary: Some("Implementation completed".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        finished.session.as_ref().unwrap().status,
        SessionStatus::Completed
    );
    assert!(finished.session.as_ref().unwrap().ended_at.is_some());

    // Parallel sessions via agent adapter (Claude Code) in the same workspace.
    let cc = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({
                "hook_event_name": "SessionStart",
                "session_id": "cc-1",
                "cwd": repo.to_string_lossy(),
                "prompt": "do secret things"
            }),
            objective: Some("Refactor parser".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(cc.len(), 1);
    assert_eq!(cc[0]["source_raw"], "claude-code");
    assert_eq!(cc[0]["objective"], "Refactor parser");

    // Codex adapter in the same workspace concurrently.
    let codex = adapters::run_adapter(
        &env.rt,
        "codex",
        AdapterInput {
            payload: serde_json::json!({
                "type": "agent-turn-complete",
                "thread-id": "codex-7",
                "cwd": repo.to_string_lossy(),
                "input-messages": ["secret prompt"],
                "last-assistant-message": "secret answer"
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(codex.len(), 1);
    assert_eq!(codex[0]["source_raw"], "codex");
    assert_eq!(codex[0]["objective"], serde_json::Value::Null);

    let open = env.store.list_sessions(false).unwrap();
    assert_eq!(open.len(), 2, "two parallel agent sessions must be open");

    // Re-running the same Codex turn resumes instead of duplicating.
    let before_count = outbox_events(&env.store).len();
    let again = adapters::run_adapter(
        &env.rt,
        "codex",
        AdapterInput {
            payload: serde_json::json!({"type": "agent-turn-complete", "thread-id": "codex-7", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(again[0]["resumed"], true);
    assert_eq!(outbox_events(&env.store).len(), before_count);

    // Hooks never upload prompt or assistant text.
    let raw = serde_json::to_string(&outbox_events(&env.store)).unwrap();
    assert!(!raw.contains("secret"));

    // Claude Code SessionEnd finishes only its own session.
    let ended = adapters::run_adapter(
        &env.rt,
        "claude-code",
        AdapterInput {
            payload: serde_json::json!({"hook_event_name": "SessionEnd", "session_id": "cc-1", "cwd": repo.to_string_lossy()}),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(ended[0]["status"], "completed");
    let open = env.store.list_sessions(false).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].source, "codex");

    // A coding session is never expired by the generic stale-session sweeper;
    // its idle/ended state is driven by tool hooks and the coding observer.
    env.store
        .save_session(&{
            let mut s = open[0].clone();
            s.last_reported_at = Utc::now() - chrono::Duration::seconds(7200);
            s
        })
        .unwrap();
    assert_eq!(
        session::expire_stale_sessions(&env.rt, Utc::now()).unwrap(),
        0
    );
    assert_eq!(env.store.list_sessions(false).unwrap().len(), 1);

    // Legacy (non-coding) agent sessions keep the generic stale expiry path.
    let legacy = session::start(
        &env.rt,
        StartRequest {
            source: Some(EventSource::GenericIpc),
            agent_key: Some("generic:stale-1".into()),
            cwd: Some(repo.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut stale = legacy.session.unwrap();
    stale.last_reported_at = Utc::now() - chrono::Duration::seconds(7200);
    env.store.save_session(&stale).unwrap();
    let expired = session::expire_stale_sessions(&env.rt, Utc::now()).unwrap();
    assert_eq!(expired, 1);
    assert_eq!(env.store.list_sessions(false).unwrap().len(), 1);
    let ev = outbox_events(&env.store);
    assert!(ev.iter().any(|e| e.event_type() == EventType::SessionUpdated
        && matches!(&e.body, EventBody::SessionUpdated(p) if p.status == Some(SessionStatus::Stale))));
}

#[tokio::test]
async fn privacy_pause_and_cwd_discovery_for_sessions() {
    let env = make_env(|c| {
        c.privacy.share_file_paths = false;
    });
    // A repo outside the configured root, reached only by explicit cwd.
    let outside = env._tmp.path().join("external-repo");
    init_repo_with_commit(&outside).unwrap();

    let outcome = session::start(
        &env.rt,
        StartRequest {
            objective: Some("Fix token=supersecret using /Users/alice/private/file.rs".into()),
            cwd: Some(outside.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let s = outcome.session.unwrap();
    assert!(
        s.repository_id.is_some(),
        "explicit cwd repo should be discovered"
    );
    let raw = serde_json::to_string(&outbox_events(&env.store)).unwrap();
    assert!(!raw.contains("supersecret"));
    assert!(!raw.contains("/Users/alice"));
    assert!(!raw.contains(&outside.to_string_lossy().to_string()));

    // File paths disabled: workspace_changed carries no changed_files.
    std::fs::write(outside.join("README.md"), "changed\nmore\n").unwrap();
    let ws = env
        .store
        .find_workspace_by_path(&outside.canonicalize().unwrap().to_string_lossy())
        .unwrap()
        .unwrap();
    refresh_workspace(&env.rt, &ws.workspace_id, RefreshTrigger::Activity).await;
    let ev = outbox_events(&env.store);
    let ws_ev = ev
        .iter()
        .find(|e| e.event_type() == EventType::GitWorkspaceChanged)
        .unwrap();
    if let EventBody::GitWorkspaceChanged(p) = &ws_ev.body {
        assert!(p.changed_files.is_empty());
        assert_eq!(p.modified_files, 1);
    }
    assert!(!serde_json::to_string(&ev).unwrap().contains("/Users/"));

    // Pause: local state still updates, no new events are enqueued.
    env.rt.set_paused(true).unwrap();
    let before = outbox_events(&env.store).len();
    session::update(
        &env.rt,
        UpdateRequest {
            session: Some(s.session_id.clone()),
            current_step: Some("paused step".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(outbox_events(&env.store).len(), before);
    assert_eq!(
        env.store
            .get_session(&s.session_id)
            .unwrap()
            .unwrap()
            .current_step
            .as_deref(),
        Some("paused step")
    );
    env.rt.set_paused(false).unwrap();
    session::update(
        &env.rt,
        UpdateRequest {
            session: Some(s.session_id.clone()),
            current_step: Some("resumed step".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(outbox_events(&env.store).len() > before);
}

#[tokio::test]
async fn discover_target_single_repo() {
    let env = make_env(|_| {});
    let repo = env.root.join("single");
    init_repo_with_commit(&repo).unwrap();
    let report = discover_target(&env.rt, &repo, false).await;
    assert_eq!(report.repositories_seen, 1);
    assert_eq!(report.worktrees_seen, 1);
    assert_eq!(env.store.list_workspaces(false).unwrap().len(), 1);
    // Idempotent.
    let report = discover_target(&env.rt, &repo, false).await;
    assert_eq!(report.worktrees_added, 0);
    assert_eq!(env.store.list_workspaces(false).unwrap().len(), 1);
}

#[tokio::test]
async fn private_repository_is_not_uploaded_and_purges_pending_events() {
    let env = make_env(|_| {});
    let repo_dir = env.root.join("secret-project");
    init_repo_with_commit(&repo_dir).unwrap();
    discover_full(&env.rt).await;

    let repos = env.store.list_repositories(false).unwrap();
    assert_eq!(repos.len(), 1);
    let repo = repos[0].clone();
    let workspaces = env.store.list_workspaces(false).unwrap();
    assert_eq!(workspaces.len(), 1);
    let ws = workspaces[0].clone();
    assert!(env.rt.shares_repository(&repo.repository_id));
    assert!(env.rt.shares_workspace(&ws));
    assert_eq!(env.rt.build_snapshot().unwrap().repositories.len(), 1);

    let pending_before = env.store.pending_count().unwrap();
    assert!(pending_before > 0, "discovery should queue events");

    // Switching to private applies locally immediately: pending outbox events
    // for that repository are dropped and it disappears from snapshots.
    env.store
        .set_repo_visibility(&repo.repository_id, "private")
        .unwrap();
    let purged = env
        .store
        .purge_pending_events_for_repository(&repo.repository_id)
        .unwrap();
    assert_eq!(purged as u64, pending_before);
    assert_eq!(env.store.pending_count().unwrap(), 0);
    assert!(!env.rt.shares_repository(&repo.repository_id));
    assert!(!env.rt.shares_workspace(&ws));

    let snapshot = env.rt.build_snapshot().unwrap();
    assert!(snapshot.repositories.is_empty());
    assert!(snapshot.workspaces.is_empty());
    assert!(snapshot.sessions.is_empty());

    // New events for the private repository are suppressed before the outbox.
    let ctx = EventContext {
        repository_id: Some(repo.repository_id.clone()),
        local_repository_id: Some(repo.local_repository_id.clone()),
        workspace_id: Some(ws.workspace_id.clone()),
        session_id: None,
    };
    let emitted = env
        .rt
        .emit(
            EventSource::GitWatcher,
            ctx.clone(),
            EventBody::GitBranchChanged(GitBranchChangedPayload {
                previous_branch: Some("main".into()),
                branch: Some("feature".into()),
                detached: false,
                head_commit: None,
            }),
        )
        .unwrap();
    assert!(emitted.is_none());
    assert_eq!(env.store.pending_count().unwrap(), 0);

    // Events for other (shared) repositories are unaffected.
    let other = env
        .rt
        .emit(
            EventSource::Manual,
            EventContext {
                repository_id: Some("repo_other".into()),
                local_repository_id: None,
                workspace_id: None,
                session_id: None,
            },
            EventBody::DeviceHeartbeat(DeviceHeartbeatPayload {
                agent_version: "0.1.0".into(),
                paused: false,
                pending_events: 0,
                online_since: Utc::now(),
                generation: Some(1),
                heartbeat_interval_seconds: Some(60),
            }),
        )
        .unwrap();
    assert!(other.is_some());
    assert_eq!(env.store.pending_count().unwrap(), 1);

    // Switching back to team restores sharing and snapshot contents.
    env.store
        .set_repo_visibility(&repo.repository_id, "team")
        .unwrap();
    assert!(env.rt.shares_repository(&repo.repository_id));
    assert!(env.rt.shares_workspace(&ws));
    let snapshot = env.rt.build_snapshot().unwrap();
    assert_eq!(snapshot.repositories.len(), 1);
    assert_eq!(snapshot.workspaces.len(), 1);
    let emitted = env
        .rt
        .emit(
            EventSource::GitWatcher,
            ctx,
            EventBody::GitBranchChanged(GitBranchChangedPayload {
                previous_branch: Some("main".into()),
                branch: Some("feature".into()),
                detached: false,
                head_commit: None,
            }),
        )
        .unwrap();
    assert!(emitted.is_some());
}

#[tokio::test]
async fn truncated_scan_budget_keeps_existing_repositories() {
    let env = make_env(|_| {});
    // Two levels down so the budget below stops before reaching it.
    init_repo_with_commit(&env.root.join("nested").join("alpha")).unwrap();
    discover_full(&env.rt).await;
    let repos = env.store.list_repositories(false).unwrap();
    assert_eq!(repos.len(), 1);

    // A rerun with a directory budget of 1 cannot reach the repository; the
    // incomplete scan must report truncation and must not remove anything.
    let mut tight = (*env.rt.config).clone();
    tight.discovery.max_scan_dirs = 1;
    let rt_tight = mypulse_core::test_runtime(tight, env.store.clone());
    let report = discover_full(&rt_tight).await;
    assert!(report.truncated, "report: {report:?}");
    assert!(report.dirs_scanned <= 1);
    assert_eq!(report.repositories_removed, 0);
    assert_eq!(report.worktrees_removed, 0);
    assert_eq!(env.store.list_repositories(false).unwrap().len(), 1);
    assert_eq!(env.store.list_workspaces(false).unwrap().len(), 1);
    assert!(
        report.errors.iter().any(|e| e.contains("scan budget")),
        "report errors: {:?}",
        report.errors
    );
}

#[tokio::test]
async fn new_repositories_default_to_private_and_explicit_choice_wins() {
    // Fresh installations default new repositories to private: they are
    // registered locally but nothing is queued or put in a snapshot.
    let env = make_env(|cfg| {
        cfg.sharing.default_visibility = "private".into();
    });
    init_repo_with_commit(&env.root.join("alpha")).unwrap();
    discover_full(&env.rt).await;

    let repos = env.store.list_repositories(false).unwrap();
    assert_eq!(repos.len(), 1);
    let repo = &repos[0];
    assert_eq!(
        env.store
            .repo_visibility(&repo.repository_id)
            .unwrap()
            .as_deref(),
        Some("private")
    );
    assert!(!env.rt.shares_repository(&repo.repository_id));
    assert_eq!(env.store.pending_count().unwrap(), 0);
    let snapshot = env.rt.build_snapshot().unwrap();
    assert!(snapshot.repositories.is_empty());
    assert!(snapshot.workspaces.is_empty());

    // An explicit `share --team` decision is not overwritten by later
    // discoveries that still have a private default.
    env.store
        .set_repo_visibility(&repo.repository_id, "team")
        .unwrap();
    discover_full(&env.rt).await;
    assert_eq!(
        env.store
            .repo_visibility(&repo.repository_id)
            .unwrap()
            .as_deref(),
        Some("team")
    );
    assert!(env.rt.shares_repository(&repo.repository_id));
    let snapshot = env.rt.build_snapshot().unwrap();
    assert_eq!(snapshot.repositories.len(), 1);
    assert_eq!(snapshot.workspaces.len(), 1);

    // Legacy configs (default team) keep the old behaviour: no row needed.
    let env2 = make_env(|_| {});
    init_repo_with_commit(&env2.root.join("beta")).unwrap();
    discover_full(&env2.rt).await;
    let repo2 = env2.store.list_repositories(false).unwrap().remove(0);
    assert_eq!(
        env2.store
            .repo_visibility(&repo2.repository_id)
            .unwrap()
            .as_deref(),
        Some("team")
    );
    assert!(env2.rt.shares_repository(&repo2.repository_id));
    assert!(env2.store.pending_count().unwrap() > 0);
}

#[tokio::test]
async fn linked_worktree_sorting_before_main_is_not_marked_main() {
    // Regression: a linked worktree whose directory sorts before the main
    // repository (e.g. "aa-wt" vs "zb-main") was previously picked as the
    // group's "toplevel", marking both worktrees as is_main and misreporting
    // the repository's main path.
    let env = make_env(|_| {});
    let main = env.root.join("zb-main");
    init_repo_with_commit(&main).unwrap();
    git_sync(
        &main,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/zeta.git",
        ],
    )
    .unwrap();
    let wt = env.root.join("aa-wt");
    git_sync(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/linked",
            wt.to_str().unwrap(),
        ],
    )
    .unwrap();

    let report = discover_full(&env.rt).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let repos = env.store.list_repositories(false).unwrap();
    assert_eq!(repos.len(), 1);
    let repo = &repos[0];
    assert!(
        repo.main_path.ends_with("zb-main"),
        "repository main_path should be the real main worktree, got {}",
        repo.main_path
    );
    let workspaces = env.store.list_workspaces(false).unwrap();
    assert_eq!(workspaces.len(), 2);
    let mains: Vec<_> = workspaces.iter().filter(|w| w.is_main).collect();
    assert_eq!(
        mains.len(),
        1,
        "exactly one workspace must be the main worktree"
    );
    assert!(mains[0].path.ends_with("zb-main"));
    let linked = workspaces
        .iter()
        .find(|w| w.path.ends_with("aa-wt"))
        .expect("linked worktree registered");
    assert!(!linked.is_main);
    assert_eq!(linked.repository_id, repo.repository_id);

    // The repository.discovered / main worktree.discovered events must point at
    // the real main workspace.
    let events = outbox_events(&env.store);
    let main_ws = mains[0].workspace_id.as_str();
    let discovered = events
        .iter()
        .find(|e| e.event_type() == EventType::RepositoryDiscovered)
        .expect("repository.discovered event");
    assert_eq!(discovered.workspace_id.as_deref(), Some(main_ws));
    let main_wt_event = events
        .iter()
        .filter(|e| e.event_type() == EventType::WorktreeDiscovered)
        .find(|e| e.workspace_id.as_deref() == Some(main_ws))
        .expect("main worktree.discovered event");
    assert!(matches!(
        &main_wt_event.body,
        EventBody::WorktreeDiscovered(p) if p.is_main
    ));
    let linked_event = events
        .iter()
        .filter(|e| e.event_type() == EventType::WorktreeDiscovered)
        .find(|e| e.workspace_id.as_deref() == Some(linked.workspace_id.as_str()))
        .expect("linked worktree.discovered event");
    assert!(matches!(
        &linked_event.body,
        EventBody::WorktreeDiscovered(p) if !p.is_main
    ));
}

fn canonical_repository_id(canonical: &str) -> String {
    mypulse_protocol::remote::repository_id_for(canonical)
}

#[tokio::test]
async fn remote_identity_changes_migrate_stably_and_preserve_events() {
    let env = make_env(|_| {});
    let repo_dir = env.root.join("project");
    init_repo_with_commit(&repo_dir).unwrap();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 0);

    let initial_repo = env.store.list_repositories(false).unwrap().remove(0);
    let initial_ws = env.store.list_workspaces(false).unwrap().remove(0);
    assert!(initial_repo.repository_id.starts_with("local_"));
    assert_eq!(
        initial_repo.local_repository_id,
        initial_ws.local_repository_id
    );
    let baseline_events = outbox_events(&env.store);
    assert!(baseline_events
        .iter()
        .any(|e| e.event_type() == EventType::RepositoryDiscovered));
    let initial_event_types = event_types(&baseline_events);

    // 1) First remote added to a local-only repository migrates identity.
    git_sync(
        &repo_dir,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/Acme/Alpha.git",
        ],
    )
    .unwrap();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 1);
    let alpha_id = canonical_repository_id("github.com/acme/alpha");
    let repo_after_remote = env.store.list_repositories(false).unwrap().remove(0);
    let ws_after_remote = env.store.list_workspaces(false).unwrap().remove(0);
    assert_eq!(
        repo_after_remote.local_repository_id,
        initial_repo.local_repository_id
    );
    assert_eq!(repo_after_remote.repository_id, alpha_id);
    assert_eq!(ws_after_remote.workspace_id, initial_ws.workspace_id);
    assert_eq!(ws_after_remote.repository_id, alpha_id);
    let events = outbox_events(&env.store);
    // Historical events are preserved, and a migration + worktree rediscovery
    // are emitted under the new identity.
    assert!(events.len() > baseline_events.len());
    for old_type in initial_event_types {
        assert!(events.iter().any(|e| e.event_type() == old_type));
    }
    let migration = events
        .iter()
        .find(|e| e.event_type() == EventType::RepositoryMigrated)
        .expect("repository.migrated event");
    assert_eq!(migration.repository_id.as_deref(), Some(alpha_id.as_str()));
    assert!(matches!(
        &migration.body,
        EventBody::RepositoryMigrated(p)
            if p.previous_repository_id == initial_repo.repository_id
                && p.local_repository_id == initial_repo.local_repository_id
                && p.canonical_remote.as_deref() == Some("github.com/acme/alpha")
                && p.worktree_count == 1
    ));
    assert!(events.iter().any(|e| {
        e.event_type() == EventType::WorktreeDiscovered
            && e.repository_id.as_deref() == Some(alpha_id.as_str())
            && e.workspace_id.as_deref() == Some(initial_ws.workspace_id.as_str())
    }));

    // 2) SSH <-> HTTPS equivalent URL switch does not change identity or emit
    //    a migration.
    let before_equiv = outbox_events(&env.store).len();
    git_sync(
        &repo_dir,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:acme/alpha.git",
        ],
    )
    .unwrap();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 0);
    assert_eq!(
        env.store.list_repositories(false).unwrap()[0].repository_id,
        alpha_id
    );
    assert_eq!(outbox_events(&env.store).len(), before_equiv);

    // 3) Adding a second remote (non-origin) does not affect identity.
    git_sync(
        &repo_dir,
        &[
            "remote",
            "add",
            "upstream",
            "https://github.com/upstream/alpha.git",
        ],
    )
    .unwrap();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 0);
    assert_eq!(
        env.store.list_repositories(false).unwrap()[0].repository_id,
        alpha_id
    );

    // 4) Multiple worktrees of one clone all follow the same identity and keep
    //    their workspace ids stable.
    let linked = env.root.join("project-wt");
    git_sync(
        &repo_dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/one",
            linked.to_str().unwrap(),
        ],
    )
    .unwrap();
    discover_full(&env.rt).await;
    let ws_ids_before: BTreeSet<String> = env
        .store
        .list_workspaces(false)
        .unwrap()
        .into_iter()
        .map(|w| w.workspace_id)
        .collect();
    assert_eq!(ws_ids_before.len(), 2);

    let beta_id = canonical_repository_id("github.com/acme/beta");
    git_sync(
        &repo_dir,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/beta.git",
        ],
    )
    .unwrap();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 1);
    let repo_beta = env.store.list_repositories(false).unwrap().remove(0);
    assert_eq!(repo_beta.repository_id, beta_id);
    assert_eq!(
        repo_beta.local_repository_id,
        initial_repo.local_repository_id
    );
    let workspaces_beta = env.store.list_workspaces(false).unwrap();
    let ws_ids_after: BTreeSet<String> = workspaces_beta
        .iter()
        .map(|w| w.workspace_id.clone())
        .collect();
    assert_eq!(ws_ids_before, ws_ids_after);
    assert!(workspaces_beta.iter().all(|w| w.repository_id == beta_id));
    let events = outbox_events(&env.store);
    let beta_migration = events
        .iter()
        .rev()
        .find(|e| e.event_type() == EventType::RepositoryMigrated)
        .unwrap();
    assert!(matches!(
        &beta_migration.body,
        EventBody::RepositoryMigrated(p)
            if p.previous_repository_id == alpha_id && p.worktree_count == 2
    ));
    for ws_id in &ws_ids_after {
        assert!(events.iter().any(|e| {
            e.event_type() == EventType::WorktreeDiscovered
                && e.repository_id.as_deref() == Some(beta_id.as_str())
                && e.workspace_id.as_deref() == Some(ws_id.as_str())
        }));
    }
    // Old alpha events remain in the historical outbox (not deleted).
    assert!(events
        .iter()
        .any(|e| e.repository_id.as_deref() == Some(alpha_id.as_str())));

    // 5) Removing origin keeps the last known logical identity stable.
    git_sync(&repo_dir, &["remote", "remove", "origin"]).unwrap();
    let before_delete = outbox_events(&env.store).len();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 0);
    let repo_no_remote = env.store.list_repositories(false).unwrap().remove(0);
    assert_eq!(repo_no_remote.repository_id, beta_id);
    assert!(!repo_no_remote.has_remote);
    assert_eq!(outbox_events(&env.store).len(), before_delete);
    assert!(env
        .store
        .list_workspaces(false)
        .unwrap()
        .iter()
        .all(|w| w.repository_id == beta_id));

    // 6) Re-adding the same remote (via an equivalent SSH URL) is stable and
    //    emits no duplicate project/migration.
    git_sync(
        &repo_dir,
        &["remote", "add", "origin", "git@github.com:acme/beta.git"],
    )
    .unwrap();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 0);
    let repo_readded = env.store.list_repositories(false).unwrap().remove(0);
    assert_eq!(repo_readded.repository_id, beta_id);
    assert!(repo_readded.has_remote);
    assert_eq!(
        repo_readded.canonical_remote.as_deref(),
        Some("github.com/acme/beta")
    );

    // 7) A private sharing choice follows identity migration (never leaks to
    //    team visibility and suppresses uploads).
    env.store.set_repo_visibility(&beta_id, "private").unwrap();
    let gamma_id = canonical_repository_id("github.com/acme/gamma");
    git_sync(
        &repo_dir,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/gamma.git",
        ],
    )
    .unwrap();
    let events_before_private_migration = outbox_events(&env.store).len();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 1);
    let repo_gamma = env.store.list_repositories(false).unwrap().remove(0);
    assert_eq!(repo_gamma.repository_id, gamma_id);
    assert_eq!(
        env.store.repo_visibility(&gamma_id).unwrap().as_deref(),
        Some("private")
    );
    assert!(!env.rt.shares_repository(&gamma_id));
    assert_eq!(
        outbox_events(&env.store).len(),
        events_before_private_migration,
        "private migration must not upload new events"
    );
}

#[tokio::test]
async fn fork_and_upstream_clones_keep_distinct_identity() {
    let env = make_env(|_| {});
    let upstream_clone = env.root.join("upstream-clone");
    let fork_clone = env.root.join("fork-clone");
    init_repo_with_commit(&upstream_clone).unwrap();
    git_sync(
        &upstream_clone,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/project.git",
        ],
    )
    .unwrap();
    init_repo_with_commit(&fork_clone).unwrap();
    git_sync(
        &fork_clone,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/project.git",
        ],
    )
    .unwrap();
    discover_full(&env.rt).await;
    let upstream_id = canonical_repository_id("github.com/acme/project");
    let repos = env.store.list_repositories(false).unwrap();
    assert_eq!(repos.len(), 2);
    assert!(repos.iter().all(|r| r.repository_id == upstream_id));
    assert_ne!(repos[0].local_repository_id, repos[1].local_repository_id);
    let workspaces = env.store.list_workspaces(false).unwrap();
    assert_eq!(workspaces.len(), 2);
    assert_ne!(workspaces[0].workspace_id, workspaces[1].workspace_id);

    // Switching one clone's origin to a fork moves only that clone; the
    // upstream clone stays on the original logical repository.
    let fork_id = canonical_repository_id("github.com/me/project");
    git_sync(
        &fork_clone,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/me/project.git",
        ],
    )
    .unwrap();
    let report = discover_full(&env.rt).await;
    assert_eq!(report.repositories_migrated, 1);
    let repos = env.store.list_repositories(false).unwrap();
    let up = repos
        .iter()
        .find(|r| r.main_path.ends_with("upstream-clone"))
        .unwrap();
    let fork = repos
        .iter()
        .find(|r| r.main_path.ends_with("fork-clone"))
        .unwrap();
    assert_eq!(up.repository_id, upstream_id);
    assert_eq!(fork.repository_id, fork_id);
    let fork_ws = env
        .store
        .list_workspaces(false)
        .unwrap()
        .into_iter()
        .find(|w| w.path.ends_with("fork-clone"))
        .unwrap();
    assert_eq!(fork_ws.repository_id, fork_id);
    let upstream_ws = env
        .store
        .list_workspaces(false)
        .unwrap()
        .into_iter()
        .find(|w| w.path.ends_with("upstream-clone"))
        .unwrap();
    assert_eq!(upstream_ws.repository_id, upstream_id);
}
