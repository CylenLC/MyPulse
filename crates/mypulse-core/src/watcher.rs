//! Filesystem watcher, debounce/aggregation pipeline and git state refresh.
//!
//! Pipeline: filesystem event -> filtering -> debounce -> single-flight git
//! state refresh -> state comparison -> aggregated events -> outbox.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, Utc};
use mypulse_protocol::events::*;
use mypulse_protocol::EventContext;
use notify::{RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::config::BUILTIN_HARD_EXCLUDES;
use crate::discovery::{canonicalize_lenient, discover_target, is_under, validate_scan_root};
use crate::git::GitState;
use crate::runtime::WorkspaceRuntime;
use crate::storage::WorkspaceRow;

#[derive(Debug, Clone)]
pub enum WatchCommand {
    RefreshTargets,
    Shutdown,
}

#[derive(Debug)]
struct RawEvent {
    path: PathBuf,
    rescan: bool,
}

#[derive(Debug, Clone)]
pub struct WatchTarget {
    pub workspace_id: String,
    pub path: PathBuf,
    pub common_dir: PathBuf,
    pub git_dir: PathBuf,
    pub excludes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshTrigger {
    Activity,
    Reconcile,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RefreshOutcome {
    pub changed: bool,
    pub branch_changed: bool,
    pub head_changed: bool,
    pub commit_created: bool,
    pub dirty_changed: bool,
    pub events_emitted: usize,
    pub removed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReconcileReport {
    pub repositories: usize,
    pub worktrees_added: usize,
    pub worktrees_removed: usize,
    pub refreshed: usize,
    pub events_emitted: usize,
}

/// True when a path under a git dir can change observable git state. Objects,
/// logs and lock files are ignored to keep load bounded.
pub fn is_relevant_git_rel(rel: &Path) -> bool {
    let mut comps = rel.components().filter_map(|c| c.as_os_str().to_str());
    let Some(first) = comps.next() else {
        return false;
    };
    if first.ends_with(".lock") {
        return false;
    }
    let interesting = matches!(
        first,
        "HEAD"
            | "index"
            | "packed-refs"
            | "refs"
            | "worktrees"
            | "MERGE_HEAD"
            | "CHERRY_PICK_HEAD"
            | "REBASE_HEAD"
            | "ORIG_HEAD"
    );
    if !interesting {
        return false;
    }
    for part in rel.components().filter_map(|c| c.as_os_str().to_str()) {
        if matches!(part, "objects" | "logs") || part.ends_with(".lock") {
            return false;
        }
    }
    true
}

/// Decide whether a filesystem path can affect a given workspace.
pub fn is_relevant_path(target: &WatchTarget, path: &Path) -> bool {
    let excluded = |name: &str| {
        BUILTIN_HARD_EXCLUDES.contains(&name)
            || target
                .excludes
                .iter()
                .any(|e| !e.contains('/') && e.trim_matches('/') == name)
    };
    if let Ok(rel) = path.strip_prefix(&target.path) {
        let mut comps = rel.components();
        let Some(first) = comps.next() else {
            return false;
        };
        let first_str = first.as_os_str().to_string_lossy();
        if first_str == ".git" {
            return is_relevant_git_rel(comps.as_path());
        }
        // Changes inside nested repos or excluded directories are ignored.
        for part in rel.components() {
            let name = part.as_os_str().to_string_lossy();
            if name == ".git" || excluded(&name) {
                return false;
            }
        }
        // The `.git` pointer file of a linked worktree is not itself state.
        if path == target.path.join(".git") {
            return false;
        }
        return first_str != ".git";
    }
    for dir in [&target.common_dir, &target.git_dir] {
        if let Ok(rel) = path.strip_prefix(dir) {
            return is_relevant_git_rel(rel);
        }
    }
    false
}

pub struct WatcherHandle {
    cmd_tx: mpsc::UnboundedSender<WatchCommand>,
}

impl WatcherHandle {
    pub fn refresh_targets(&self) {
        let _ = self.cmd_tx.send(WatchCommand::RefreshTargets);
    }
    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(WatchCommand::Shutdown);
    }
}

fn target_from_workspace(ws: &WorkspaceRow, excludes: &[String]) -> WatchTarget {
    WatchTarget {
        workspace_id: ws.workspace_id.clone(),
        path: PathBuf::from(&ws.path),
        common_dir: PathBuf::from(&ws.common_dir),
        git_dir: PathBuf::from(&ws.git_dir),
        excludes: excludes.to_vec(),
    }
}

fn load_targets(rt: &WorkspaceRuntime) -> Vec<WatchTarget> {
    let mut rows = rt.store.list_workspaces(false).unwrap_or_default();
    rows.retain(|w| rt.shares_workspace(w));
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    let limit = rt.config.watcher.max_watched_workspaces;
    rows.truncate(limit);
    rows.iter()
        .map(|w| target_from_workspace(w, &rt.config.discovery.exclude))
        .collect()
}

fn desired_roots(rt: &WorkspaceRuntime) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = rt
        .config
        .discovery
        .roots
        .iter()
        .filter_map(|r| validate_scan_root(r).ok())
        .collect();
    roots.sort();
    roots.dedup();
    roots
}

fn nested_under_another(dir: &Path, dirs: &HashSet<PathBuf>) -> bool {
    dirs.iter()
        .any(|other| other != dir && dir.starts_with(other))
}

/// Spawn the notify-based watcher task. Must be called within a Tokio runtime.
pub fn spawn_watcher(rt: Arc<WorkspaceRuntime>) -> Result<WatcherHandle> {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<RawEvent>();
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<String>();
    rt.set_watch_sender(cmd_tx.clone());

    let cb_tx = raw_tx.clone();
    let mut watcher =
        notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(event) => {
                let rescan = event.need_rescan();
                if rescan || event.paths.is_empty() {
                    let _ = cb_tx.send(RawEvent {
                        path: PathBuf::new(),
                        rescan: true,
                    });
                }
                for p in event.paths {
                    let _ = cb_tx.send(RawEvent {
                        path: p,
                        rescan: false,
                    });
                }
            }
            Err(e) => {
                warn!("filesystem watcher error: {e}");
                let _ = cb_tx.send(RawEvent {
                    path: PathBuf::new(),
                    rescan: true,
                });
            }
        })?;

    tokio::spawn(async move {
        let debounce = Duration::from_millis(rt.config.watcher.debounce_seconds.max(1) * 1000);
        let mut targets: HashMap<String, WatchTarget> = HashMap::new();
        let mut watched_dirs: HashSet<PathBuf> = HashSet::new();
        let mut watched_roots: HashSet<PathBuf> = HashSet::new();
        let mut pending_ws: HashMap<String, Instant> = HashMap::new();
        let mut pending_paths: HashMap<PathBuf, Instant> = HashMap::new();
        let mut in_flight: HashSet<String> = HashSet::new();
        let mut dirty_after: HashSet<String> = HashSet::new();
        let mut rescan_at: Option<Instant> = None;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Initial target load.
        let _ = raw_tx.send(RawEvent {
            path: PathBuf::new(),
            rescan: false,
        });
        let mut need_targets = true;

        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(WatchCommand::RefreshTargets) => { need_targets = true; }
                        Some(WatchCommand::Shutdown) | None => break,
                    }
                }
                ev = raw_rx.recv() => {
                    let Some(ev) = ev else { break };
                    if ev.rescan {
                        rescan_at = Some(Instant::now() + Duration::from_secs(1));
                        continue;
                    }
                    if ev.path.as_os_str().is_empty() {
                        continue;
                    }
                    // New-project detection: direct children of authorized roots.
                    for root in &watched_roots {
                        if let Some(child) = direct_child(root, &ev.path) {
                            let candidate = if child.file_name().map(|n| n == ".git").unwrap_or(false) {
                                root.clone()
                            } else {
                                child
                            };
                            if candidate != *root {
                                pending_paths.insert(candidate, Instant::now() + debounce);
                            }
                        }
                    }
                    for target in targets.values() {
                        if is_relevant_path(target, &ev.path) {
                            pending_ws.insert(target.workspace_id.clone(), Instant::now() + debounce);
                        }
                    }
                }
                done = done_rx.recv() => {
                    if let Some(ws_id) = done {
                        in_flight.remove(&ws_id);
                        if dirty_after.remove(&ws_id) {
                            pending_ws.insert(ws_id, Instant::now());
                        }
                    }
                }
                _ = tick.tick() => {
                    if need_targets {
                        need_targets = false;
                        apply_targets(&rt, &mut watcher, &mut targets, &mut watched_dirs, &mut watched_roots);
                    }
                    let now = Instant::now();
                    // Debounced workspace refreshes (single-flight per workspace).
                    let due: Vec<String> = pending_ws
                        .iter()
                        .filter(|(_id, at)| **at <= now)
                        .map(|(id, _)| id.clone())
                        .collect();
                    for ws_id in due {
                        pending_ws.remove(&ws_id);
                        if !targets.contains_key(&ws_id) {
                            continue;
                        }
                        if in_flight.contains(&ws_id) {
                            dirty_after.insert(ws_id);
                            continue;
                        }
                        in_flight.insert(ws_id.clone());
                        let rt2 = rt.clone();
                        let done_tx = done_tx.clone();
                        tokio::spawn(async move {
                            let outcome = refresh_workspace(&rt2, &ws_id, RefreshTrigger::Activity).await;
                            if let Some(o) = outcome {
                                debug!(workspace = %ws_id, events = o.events_emitted, "workspace refresh complete");
                            }
                            let _ = done_tx.send(ws_id);
                        });
                    }
                    // Newly created project directories inside roots.
                    let due_paths: Vec<PathBuf> = pending_paths
                        .iter()
                        .filter(|(_, at)| **at <= now)
                        .map(|(p, _)| p.clone())
                        .collect();
                    for path in due_paths {
                        pending_paths.remove(&path);
                        if path.join(".git").symlink_metadata().is_ok() {
                            let rt2 = rt.clone();
                            let handle = tokio::runtime::Handle::current();
                            handle.spawn(async move {
                                let _ = discover_target(&rt2, &path, false).await;
                            });
                        }
                    }
                    // Overflow / rescan recovery.
                    if let Some(at) = rescan_at {
                        if at <= now {
                            rescan_at = None;
                            let rt2 = rt.clone();
                            tokio::spawn(async move {
                                let _ = crate::discovery::discover_full(&rt2).await;
                            });
                        }
                    }
                }
            }
        }
        // Dropping `watcher` stops the OS watch.
        drop(watcher);
    });

    Ok(WatcherHandle { cmd_tx })
}

fn direct_child(root: &Path, path: &Path) -> Option<PathBuf> {
    let rel = path.strip_prefix(root).ok()?;
    let first = rel.components().next()?;
    Some(root.join(first.as_os_str()))
}

#[allow(clippy::too_many_arguments)]
fn apply_targets(
    rt: &WorkspaceRuntime,
    watcher: &mut notify::RecommendedWatcher,
    targets: &mut HashMap<String, WatchTarget>,
    watched_dirs: &mut HashSet<PathBuf>,
    watched_roots: &mut HashSet<PathBuf>,
) {
    let new_targets = load_targets(rt);
    let mut desired_dirs: HashSet<PathBuf> = HashSet::new();
    for t in &new_targets {
        for d in [&t.path, &t.common_dir, &t.git_dir] {
            if d.exists() {
                desired_dirs.insert(std::fs::canonicalize(d).unwrap_or_else(|_| d.clone()));
            }
        }
    }
    // Skip dirs already covered by a recursive watch of an ancestor.
    let deduped: HashSet<PathBuf> = desired_dirs
        .iter()
        .filter(|d| !nested_under_another(d, &desired_dirs))
        .cloned()
        .collect();
    let to_remove: Vec<PathBuf> = watched_dirs
        .iter()
        .filter(|d| !deduped.contains(*d))
        .cloned()
        .collect();
    for d in to_remove {
        let _ = watcher.unwatch(&d);
        watched_dirs.remove(&d);
    }
    for d in &deduped {
        if !watched_dirs.contains(d) {
            match watcher.watch(d, RecursiveMode::Recursive) {
                Ok(()) => {
                    watched_dirs.insert(d.clone());
                }
                Err(e) => warn!(path = %d.display(), "cannot watch workspace: {e}"),
            }
        }
    }
    // Roots are watched non-recursively for new project directories.
    let desired_roots = desired_roots(rt);
    let old_roots: Vec<PathBuf> = watched_roots.iter().cloned().collect();
    for r in old_roots {
        if !desired_roots.contains(&r) {
            let _ = watcher.unwatch(&r);
            watched_roots.remove(&r);
        }
    }
    for r in desired_roots {
        if !watched_roots.contains(&r) && watcher.watch(&r, RecursiveMode::NonRecursive).is_ok() {
            watched_roots.insert(r);
        }
    }
    *targets = new_targets
        .into_iter()
        .map(|t| (t.workspace_id.clone(), t))
        .collect();
}

/// Refresh one workspace, compare with stored state and emit only meaningful
/// changes. Single-flight is the caller's responsibility.
pub async fn refresh_workspace(
    rt: &WorkspaceRuntime,
    workspace_id: &str,
    trigger: RefreshTrigger,
) -> Option<RefreshOutcome> {
    let ws = rt.store.get_workspace(workspace_id).ok().flatten()?;
    if !ws.is_active() {
        return None;
    }
    let mut outcome = RefreshOutcome::default();
    let now = Utc::now();
    let can_share = rt.shares_workspace(&ws);
    let path = PathBuf::from(&ws.path);
    let new_state = match rt.runner.read_state(&path).await {
        Ok(s) => s,
        Err(e) => {
            if !path.exists() {
                // If the workspace lived under a configured scan root that is
                // currently unavailable (e.g. an unmounted volume), keep the
                // registry entry instead of treating the repo as deleted.
                let under_missing_root = rt.config.discovery.roots.iter().any(|r| {
                    let rc = canonicalize_lenient(r);
                    canonicalize_lenient(&path).starts_with(&rc) && !r.exists()
                });
                if !under_missing_root {
                    remove_workspace(rt, &ws, RemovalReason::Deleted, now).await;
                    outcome.removed = true;
                }
            } else {
                debug!(workspace = %ws.path, "git state refresh failed: {e}");
            }
            return Some(outcome);
        }
    };
    let prev = ws.state.clone();
    let branch_changed = prev.branch != new_state.branch || prev.detached != new_state.detached;
    let head_changed = prev.head_commit != new_state.head_commit;
    let dirty_changed = prev.dirty_metrics_differ(&new_state);
    let any_changed = prev.state_differs(&new_state);
    let last_activity: Option<DateTime<Utc>> = if any_changed || trigger == RefreshTrigger::Activity
    {
        Some(now)
    } else {
        ws.last_activity_at
    };
    if let Err(e) = rt
        .store
        .update_workspace_state(workspace_id, &new_state, last_activity, now)
    {
        warn!("store update failed for {}: {e}", ws.workspace_id);
    }
    outcome.changed = any_changed;
    outcome.branch_changed = branch_changed;
    outcome.head_changed = head_changed;
    outcome.dirty_changed = dirty_changed;
    if !can_share {
        return Some(outcome);
    }
    let ctx = EventContext {
        repository_id: Some(ws.repository_id.clone()),
        local_repository_id: Some(ws.local_repository_id.clone()),
        workspace_id: Some(ws.workspace_id.clone()),
        session_id: None,
    };
    let emit = |body: EventBody, outcome: &mut RefreshOutcome| match rt.emit(
        EventSource::GitWatcher,
        ctx.clone(),
        body,
    ) {
        Ok(Some(_)) => outcome.events_emitted += 1,
        Ok(None) => {}
        Err(e) => warn!("emit failed: {e}"),
    };

    if branch_changed {
        emit(
            EventBody::GitBranchChanged(GitBranchChangedPayload {
                previous_branch: prev.branch.clone(),
                branch: new_state.branch.clone(),
                detached: new_state.detached,
                head_commit: new_state.head_commit.clone(),
            }),
            &mut outcome,
        );
    }
    if head_changed {
        emit(
            EventBody::GitHeadChanged(GitHeadChangedPayload {
                previous_head: prev.head_commit.clone(),
                head_commit: new_state.head_commit.clone(),
                branch: new_state.branch.clone(),
                detached: new_state.detached,
            }),
            &mut outcome,
        );
        if let Some(new_head) = new_state.head_commit.as_deref() {
            let local_commit = if branch_changed {
                false
            } else if let Some(action) = rt.runner.reflog_subject(&path).await {
                action.starts_with("commit")
            } else {
                match prev.head_commit.as_deref() {
                    Some(old) => rt.runner.is_ancestor(&path, old, new_head).await,
                    None => true,
                }
            };
            if local_commit {
                let stats = rt.runner.commit_stats(&path, new_head).await;
                outcome.commit_created = true;
                emit(
                    EventBody::GitCommitCreated(GitCommitCreatedPayload {
                        commit_hash: new_head.to_string(),
                        parent_hash: prev.head_commit.clone(),
                        branch: new_state.branch.clone(),
                        files_changed: stats.files_changed,
                        insertions: stats.insertions,
                        deletions: stats.deletions,
                    }),
                    &mut outcome,
                );
            }
        }
    }
    if dirty_changed {
        emit(
            EventBody::GitWorkspaceChanged(GitWorkspaceChangedPayload {
                branch: new_state.branch.clone(),
                detached: new_state.detached,
                modified_files: new_state.modified_files,
                staged_files: new_state.staged_files,
                untracked_files: new_state.untracked_files,
                added_lines: new_state.added_lines,
                deleted_lines: new_state.deleted_lines,
                has_uncommitted_changes: new_state.has_uncommitted_changes(),
                changed_files: new_state.changed_files.clone(),
                last_activity_at: last_activity,
            }),
            &mut outcome,
        );
    }
    if trigger == RefreshTrigger::Reconcile && (any_changed || last_activity != ws.last_activity_at)
    {
        emit(
            EventBody::WorktreeStateChanged(WorktreeStateChangedPayload {
                branch: new_state.branch.clone(),
                head_commit: new_state.head_commit.clone(),
                detached: new_state.detached,
                ahead: new_state.ahead,
                behind: new_state.behind,
                modified_files: new_state.modified_files,
                staged_files: new_state.staged_files,
                untracked_files: new_state.untracked_files,
                added_lines: new_state.added_lines,
                deleted_lines: new_state.deleted_lines,
                has_uncommitted_changes: new_state.has_uncommitted_changes(),
                changed_files: new_state.changed_files.clone(),
                last_activity_at: last_activity,
            }),
            &mut outcome,
        );
    }
    Some(outcome)
}

pub async fn remove_workspace(
    rt: &WorkspaceRuntime,
    ws: &WorkspaceRow,
    reason: RemovalReason,
    now: DateTime<Utc>,
) {
    if !rt
        .store
        .mark_workspace_removed(&ws.workspace_id, now)
        .unwrap_or(false)
    {
        return;
    }
    if rt.shares_workspace(ws) {
        let ctx = EventContext {
            repository_id: Some(ws.repository_id.clone()),
            local_repository_id: Some(ws.local_repository_id.clone()),
            workspace_id: Some(ws.workspace_id.clone()),
            session_id: None,
        };
        let _ = rt.emit(
            EventSource::WorktreeDiscovery,
            ctx,
            EventBody::WorktreeRemoved(WorktreeRemovedPayload {
                local_repository_id: ws.local_repository_id.clone(),
                reason,
            }),
        );
    }
    // If this was the last active worktree of the local repository, remove it.
    let remaining = rt
        .store
        .list_workspaces(false)
        .map(|list| {
            list.iter()
                .filter(|w| w.local_repository_id == ws.local_repository_id)
                .count()
        })
        .unwrap_or(0);
    if remaining == 0
        && rt
            .store
            .mark_repository_removed(&ws.local_repository_id, now)
            .unwrap_or(false)
    {
        {
            let ctx = EventContext {
                repository_id: Some(ws.repository_id.clone()),
                local_repository_id: Some(ws.local_repository_id.clone()),
                workspace_id: None,
                session_id: None,
            };
            let _ = rt.emit(
                EventSource::RepositoryDiscovery,
                ctx,
                EventBody::RepositoryRemoved(RepositoryRemovedPayload {
                    local_repository_id: ws.local_repository_id.clone(),
                    reason,
                }),
            );
        }
    }
    rt.request_watch_refresh();
}

/// Refresh all active workspaces once (used after discovery and by the
/// worktree reconciliation timer).
pub async fn refresh_all_workspaces(
    rt: &WorkspaceRuntime,
    trigger: RefreshTrigger,
) -> (usize, usize) {
    let workspaces = rt.store.list_workspaces(false).unwrap_or_default();
    let mut refreshed = 0;
    let mut events = 0;
    for ws in workspaces {
        if let Some(outcome) = refresh_workspace(rt, &ws.workspace_id, trigger).await {
            refreshed += 1;
            events += outcome.events_emitted;
        }
    }
    if trigger == RefreshTrigger::Activity {
        rt.request_watch_refresh();
    }
    (refreshed, events)
}

/// Worktree reconciliation: discover newly created worktrees for every known
/// repository, drop vanished ones and refresh state of the rest.
pub async fn reconcile_worktrees(rt: &WorkspaceRuntime) -> ReconcileReport {
    let mut report = ReconcileReport::default();
    let repos = rt.store.list_repositories(false).unwrap_or_default();
    report.repositories = repos.len();
    for repo in &repos {
        let target = Path::new(&repo.main_path);
        if !target.exists() {
            continue;
        }
        let res = discover_target(rt, target, false).await;
        report.worktrees_added += res.worktrees_added;
        report.worktrees_removed += res.worktrees_removed;
        report.events_emitted += res.events_emitted;
        // Prune worktrees that git no longer lists.
        let listed: HashSet<String> = match rt.runner.worktrees(target).await {
            Ok(list) => list
                .into_iter()
                .filter(|w| !w.bare && w.path.exists())
                .map(|w| {
                    let p = std::fs::canonicalize(&w.path).unwrap_or(w.path);
                    p.to_string_lossy().to_string()
                })
                .collect(),
            Err(_) => continue,
        };
        let now = Utc::now();
        for ws in rt.store.list_workspaces(false).unwrap_or_default() {
            if ws.local_repository_id != repo.local_repository_id {
                continue;
            }
            if !listed.contains(&ws.path) || !Path::new(&ws.path).exists() {
                let reason = if Path::new(&ws.path).exists() {
                    RemovalReason::MissingFromScan
                } else {
                    RemovalReason::Deleted
                };
                remove_workspace(rt, &ws, reason, now).await;
                report.worktrees_removed += 1;
            }
        }
    }
    let (refreshed, events) = refresh_all_workspaces(rt, RefreshTrigger::Reconcile).await;
    report.refreshed = refreshed;
    report.events_emitted += events;
    rt.request_watch_refresh();
    report
}

/// Refresh state for a workspace matched by canonical path (used by sessions
/// after explicit discovery).
pub async fn refresh_by_path(rt: &WorkspaceRuntime, path: &Path) -> Option<RefreshOutcome> {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let ws = rt
        .store
        .find_workspace_by_path(&canon.to_string_lossy())
        .ok()
        .flatten()?;
    refresh_workspace(rt, &ws.workspace_id, RefreshTrigger::Activity).await
}

/// True when `path` (canonicalized) is inside one of the active workspaces.
pub fn workspace_path_for(rt: &WorkspaceRuntime, cwd: &Path) -> Option<WorkspaceRow> {
    let canon = std::fs::canonicalize(cwd).ok()?;
    let mut best: Option<WorkspaceRow> = None;
    for ws in rt.store.list_workspaces(false).unwrap_or_default() {
        if is_under(&canon, Path::new(&ws.path)) {
            let better = best
                .as_ref()
                .map(|b| ws.path.len() > b.path.len())
                .unwrap_or(true);
            if better {
                best = Some(ws);
            }
        }
    }
    best
}

#[allow(dead_code)]
fn _state_sanity(_: &GitState) {}
