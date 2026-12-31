//! Workspace Discovery Engine: authorized-root scanning, git worktree native
//! discovery, and registry reconciliation. All repository identity comes from
//! git itself (never directory names) and from normalized remote URLs.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use mypulse_protocol::events::*;
use mypulse_protocol::remote::normalize_remote_url;
use mypulse_protocol::EventContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{AppConfig, DiscoveryConfig, BUILTIN_HARD_EXCLUDES, HOME_SCAN_SKIP_DIRS};
use crate::git::{GitRunner, GitState, WorktreeInfo};
use crate::runtime::WorkspaceRuntime;
use crate::storage::{RepositoryRow, WorkspaceRow};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiscoveryReport {
    pub mode: String,
    pub roots_scanned: Vec<String>,
    pub roots_failed: Vec<String>,
    pub candidates: usize,
    pub repositories_seen: usize,
    pub repositories_added: usize,
    pub repositories_migrated: usize,
    pub repositories_removed: usize,
    pub worktrees_seen: usize,
    pub worktrees_added: usize,
    pub worktrees_removed: usize,
    pub worktrees_outside_roots: usize,
    pub events_emitted: usize,
    pub errors: Vec<String>,
    pub duration_ms: u64,
    /// Directories visited by the discovery walk.
    pub dirs_scanned: usize,
    /// True when a scan budget (time, directory cap or repository cap) was
    /// reached; removal reconciliation is skipped for incomplete scans.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverMode {
    Full,
    Target { explicit: bool },
}

struct WalkResult {
    candidates: Vec<PathBuf>,
    errors: Vec<String>,
    failed_roots: Vec<PathBuf>,
    dirs_scanned: usize,
    truncated: bool,
}

/// Result of scanning one home directory for git repositories.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HomeScan {
    pub candidates: Vec<PathBuf>,
    pub errors: Vec<String>,
    pub dirs_scanned: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct WalkSpec {
    path: PathBuf,
    /// Home-directory walk: skip hidden / system / TCC-protected directories
    /// and never treat the root itself as a repository.
    home_mode: bool,
}

struct WalkBudget {
    max_dirs: usize,
    deadline: Option<Instant>,
    dirs_scanned: usize,
    truncated: bool,
}

impl WalkBudget {
    fn new(max_dirs: usize, time_budget_ms: u64) -> Self {
        WalkBudget {
            max_dirs: max_dirs.max(1),
            deadline: if time_budget_ms == 0 {
                None
            } else {
                Some(Instant::now() + Duration::from_millis(time_budget_ms))
            },
            dirs_scanned: 0,
            truncated: false,
        }
    }

    fn exhausted(&mut self) -> bool {
        if self.truncated {
            return true;
        }
        if self.dirs_scanned >= self.max_dirs {
            self.truncated = true;
            return true;
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            self.truncated = true;
            return true;
        }
        false
    }
}

/// Scan a home directory for git repositories with the bounded auto-scan walk
/// (hidden directories, system/TCC-protected directories, hard excludes and
/// `CACHEDIR.TAG` directories are skipped; symlinks are never followed).
pub fn scan_home_candidates(home: &Path, config: &DiscoveryConfig) -> HomeScan {
    let walk = walk_roots(
        vec![WalkSpec {
            path: home.to_path_buf(),
            home_mode: true,
        }],
        config.exclude.clone(),
        config.max_depth,
        config.max_repositories,
        config.max_scan_dirs,
        config.scan_time_budget_ms,
    );
    HomeScan {
        candidates: walk.candidates,
        errors: walk.errors,
        dirs_scanned: walk.dirs_scanned,
        truncated: walk.truncated,
    }
}

/// True when an explicit root lies under the home directory in an area the
/// home scan already covers (so the explicit walk would be redundant).
fn covered_by_home(home: &Path, root: &Path, excludes: &[String]) -> bool {
    let Ok(rel) = root.strip_prefix(home) else {
        return false;
    };
    let components: Vec<String> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(str::to_string))
        .collect();
    if components.is_empty() {
        return false;
    }
    !components.iter().any(|name| {
        name.starts_with('.')
            || HOME_SCAN_SKIP_DIRS.contains(&name.as_str())
            || is_excluded_dir(name, excludes)
    })
}

struct ScanPlan {
    home: Option<PathBuf>,
    explicit: Vec<PathBuf>,
    failed: Vec<PathBuf>,
}

/// Resolve which roots a full discovery should walk: validated explicit roots
/// plus (when enabled) the canonical home directory for auto-scan.
fn build_scan_plan(
    configured_roots: &[PathBuf],
    auto_scan_home: bool,
    home_dir: Option<&Path>,
    excludes: &[String],
    report: &mut DiscoveryReport,
) -> ScanPlan {
    let (mut explicit, failed_norm) = normalized_roots(configured_roots, report);
    let mut failed = failed_norm;
    let mut home = None;
    if auto_scan_home {
        match home_dir.map(|h| (h, std::fs::canonicalize(h))) {
            Some((_, Ok(canon))) if canon.is_dir() => {
                explicit.retain(|root| !covered_by_home(&canon, root, excludes));
                home = Some(canon);
            }
            Some((raw, _)) => {
                failed.push(canonicalize_lenient(raw));
                report.roots_failed.push(raw.display().to_string());
                report.errors.push(format!(
                    "home directory unavailable for auto scan: {}",
                    raw.display()
                ));
            }
            None => {
                report.roots_failed.push("~".to_string());
                report
                    .errors
                    .push("home directory unavailable for auto scan".to_string());
            }
        }
    }
    ScanPlan {
        home,
        explicit,
        failed,
    }
}

/// Canonicalize and validate a scan root. Refuses the filesystem root, the
/// entire home directory and ancestors of the home directory.
pub fn validate_scan_root(root: &Path) -> Result<PathBuf, String> {
    let canon = std::fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    if !canon.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    if canon == Path::new("/") {
        return Err("refusing to scan the filesystem root".to_string());
    }
    if let Some(home) = dirs::home_dir().and_then(|h| std::fs::canonicalize(h).ok()) {
        if canon == home {
            return Err(
                "refusing to scan the entire home directory; add specific project folders"
                    .to_string(),
            );
        }
        if home.starts_with(&canon) {
            return Err(format!(
                "{} is an ancestor of the home directory",
                canon.display()
            ));
        }
    }
    Ok(canon)
}

/// Canonicalize as far as possible even when the final path component does
/// not exist (e.g. an unmounted volume), so lexical comparisons stay stable on
/// platforms where temp/home directories are symlinks (macOS `/var`).
pub fn canonicalize_lenient(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        match cur.parent() {
            Some(parent) if parent != cur => {
                cur = parent.to_path_buf();
                if let Ok(c) = std::fs::canonicalize(&cur) {
                    let mut out = c;
                    for part in tail.iter().rev() {
                        out.push(part);
                    }
                    return out;
                }
            }
            _ => break,
        }
    }
    path.to_path_buf()
}

/// True when `path` equals or is nested below `root` (after canonicalizing
/// both when possible).
pub fn is_under(path: &Path, root: &Path) -> bool {
    canonicalize_lenient(path).starts_with(canonicalize_lenient(root))
}

fn is_excluded_dir(name: &str, excludes: &[String]) -> bool {
    BUILTIN_HARD_EXCLUDES.contains(&name)
        || excludes.iter().any(|e| {
            let e = e.trim_matches('/');
            !e.is_empty() && !e.contains('/') && e == name
        })
}

fn normalized_roots(
    configured: &[PathBuf],
    report: &mut DiscoveryReport,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut failed: Vec<PathBuf> = Vec::new();
    for raw in configured {
        match validate_scan_root(raw) {
            Ok(canon) => {
                if canon.starts_with("/System")
                    || canon.starts_with("/Library")
                    || canon.starts_with("/Applications")
                {
                    report
                        .errors
                        .push(format!("{}: system directory refused", canon.display()));
                    continue;
                }
                if !roots.contains(&canon) {
                    roots.push(canon);
                }
            }
            Err(e) => {
                failed.push(canonicalize_lenient(raw));
                report.roots_failed.push(raw.display().to_string());
                report.errors.push(format!("scan root unavailable: {e}"));
            }
        }
    }
    roots.sort();
    // Drop roots nested inside another configured root (avoids duplicate walks).
    let mut deduped: Vec<PathBuf> = Vec::new();
    for root in &roots {
        if !roots
            .iter()
            .any(|other| other != root && root.starts_with(other))
        {
            deduped.push(root.clone());
        }
    }
    (deduped, failed)
}

fn walk_roots(
    roots: Vec<WalkSpec>,
    excludes: Vec<String>,
    max_depth: u32,
    max_repositories: usize,
    max_scan_dirs: usize,
    scan_time_budget_ms: u64,
) -> WalkResult {
    let mut result = WalkResult {
        candidates: Vec::new(),
        errors: Vec::new(),
        failed_roots: Vec::new(),
        dirs_scanned: 0,
        truncated: false,
    };
    let mut budget = WalkBudget::new(max_scan_dirs, scan_time_budget_ms);
    let mut visited: HashSet<PathBuf> = HashSet::new();
    for root in roots {
        visited.insert(root.path.clone());
        walk_dir(
            &root.path,
            0,
            &excludes,
            max_depth,
            max_repositories,
            &mut visited,
            &mut result,
            true,
            root.home_mode,
            &mut budget,
        );
        if result.candidates.len() >= max_repositories {
            budget.truncated = true;
            if result.errors.len() < 25 {
                result.errors.push(format!(
                    "repository cap reached ({max_repositories}); remaining directories skipped"
                ));
            }
            break;
        }
        if budget.truncated {
            break;
        }
    }
    result.dirs_scanned = budget.dirs_scanned;
    result.truncated = budget.truncated;
    result
}

#[allow(clippy::too_many_arguments)]
fn walk_dir(
    dir: &Path,
    depth: u32,
    excludes: &[String],
    max_depth: u32,
    max_repositories: usize,
    visited: &mut HashSet<PathBuf>,
    result: &mut WalkResult,
    is_root: bool,
    home_mode: bool,
    budget: &mut WalkBudget,
) {
    if result.candidates.len() >= max_repositories {
        return;
    }
    if home_mode && is_root {
        // The home directory itself is never a repository candidate (e.g.
        // dotfile repos); only its subdirectories are considered.
        if depth >= max_depth {
            return;
        }
    } else {
        let has_git = dir.join(".git").symlink_metadata().is_ok();
        if has_git {
            result.candidates.push(dir.to_path_buf());
            // Do not descend into repositories: submodules and nested worktrees
            // are handled through `git worktree list`.
            return;
        }
        if depth >= max_depth {
            return;
        }
    }
    if budget.exhausted() {
        return;
    }
    budget.dirs_scanned += 1;
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            if is_root {
                result.failed_roots.push(dir.to_path_buf());
            }
            if result.errors.len() < 25 {
                result.errors.push(format!("{}: {e}", dir.display()));
            }
            return;
        }
    };
    let mut entries: Vec<_> = read.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        // Symlinked directories are never followed, which prevents loops.
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if home_mode && (name.starts_with('.') || HOME_SCAN_SKIP_DIRS.contains(&name.as_ref())) {
            continue;
        }
        if is_excluded_dir(&name, excludes) {
            continue;
        }
        let child = entry.path();
        // Cache directories opt out of generic scanning (CACHEDIR.TAG spec).
        if home_mode && child.join("CACHEDIR.TAG").exists() {
            continue;
        }
        let canon = std::fs::canonicalize(&child).unwrap_or_else(|_| child.clone());
        if !visited.insert(canon) {
            continue;
        }
        walk_dir(
            &child,
            depth + 1,
            excludes,
            max_depth,
            max_repositories,
            visited,
            result,
            false,
            home_mode,
            budget,
        );
        if budget.truncated || result.candidates.len() >= max_repositories {
            return;
        }
    }
}

struct RepoGroup {
    common_dir: PathBuf,
    toplevel: PathBuf,
    git_dir: PathBuf,
    origin: Option<String>,
    worktrees: Vec<WorktreeInfo>,
}

struct WorktreePlan {
    canonical_path: String,
    git_dir: PathBuf,
    is_main: bool,
    outside_roots: bool,
    state: GitState,
}

pub async fn discover_full(rt: &WorkspaceRuntime) -> DiscoveryReport {
    run_discovery(rt, DiscoverMode::Full, None).await
}

/// Discover one repository (and its worktrees) by probing a directory, e.g.
/// the working directory of a session or a newly created project folder.
pub async fn discover_target(
    rt: &WorkspaceRuntime,
    start: &Path,
    explicit: bool,
) -> DiscoveryReport {
    run_discovery(rt, DiscoverMode::Target { explicit }, Some(start)).await
}

async fn run_discovery(
    rt: &WorkspaceRuntime,
    mode: DiscoverMode,
    start: Option<&Path>,
) -> DiscoveryReport {
    let started = Instant::now();
    let mut report = DiscoveryReport {
        mode: match mode {
            DiscoverMode::Full => "full".into(),
            DiscoverMode::Target { .. } => "target".into(),
        },
        ..Default::default()
    };
    let cfg: &AppConfig = &rt.config;
    let home_dir = dirs::home_dir();
    let plan = build_scan_plan(
        &cfg.discovery.roots,
        cfg.discovery.auto_scan_home,
        home_dir.as_deref(),
        &cfg.discovery.exclude,
        &mut report,
    );
    let roots = plan.explicit;
    let failed_norm_roots = plan.failed;
    // Roots that count as "authorized" for outside-root and removal checks:
    // explicit roots plus the home directory when auto-scan is enabled.
    let mut coverage_roots = roots.clone();
    if let Some(home) = &plan.home {
        coverage_roots.push(home.clone());
    }
    report.roots_scanned = coverage_roots
        .iter()
        .map(|p| p.display().to_string())
        .collect();

    let walk = match mode {
        DiscoverMode::Full => {
            let mut specs: Vec<WalkSpec> = Vec::new();
            if let Some(home) = plan.home.clone() {
                specs.push(WalkSpec {
                    path: home,
                    home_mode: true,
                });
            }
            for root in &roots {
                specs.push(WalkSpec {
                    path: root.clone(),
                    home_mode: false,
                });
            }
            let excludes = cfg.discovery.exclude.clone();
            let max_depth = cfg.discovery.max_depth;
            let max_repos = cfg.discovery.max_repositories;
            let max_scan_dirs = cfg.discovery.max_scan_dirs;
            let budget_ms = cfg.discovery.scan_time_budget_ms;
            tokio::task::spawn_blocking(move || {
                walk_roots(
                    specs,
                    excludes,
                    max_depth,
                    max_repos,
                    max_scan_dirs,
                    budget_ms,
                )
            })
            .await
            .unwrap_or(WalkResult {
                candidates: Vec::new(),
                errors: vec!["walk task failed".into()],
                failed_roots: Vec::new(),
                dirs_scanned: 0,
                truncated: true,
            })
        }
        DiscoverMode::Target { .. } => {
            let mut wr = WalkResult {
                candidates: Vec::new(),
                errors: Vec::new(),
                failed_roots: Vec::new(),
                dirs_scanned: 0,
                truncated: false,
            };
            if let Some(raw) = start {
                let dir = std::fs::canonicalize(raw).unwrap_or_else(|_| raw.to_path_buf());
                if dir.is_file() {
                    if let Some(parent) = dir.parent() {
                        wr.candidates.push(parent.to_path_buf());
                    }
                } else {
                    wr.candidates.push(dir);
                }
            }
            wr
        }
    };
    report.candidates = walk.candidates.len();
    report.dirs_scanned = walk.dirs_scanned;
    report.truncated = walk.truncated;
    if walk.truncated {
        report.errors.push(format!(
            "scan budget reached ({} directories, {} ms); results may be incomplete and removals are skipped",
            walk.dirs_scanned, cfg.discovery.scan_time_budget_ms
        ));
    }
    report.errors.extend(walk.errors);
    for root in &walk.failed_roots {
        report.roots_failed.push(root.display().to_string());
    }

    // Probe candidates and group them by git common dir.
    let mut groups: BTreeMap<String, RepoGroup> = BTreeMap::new();
    for candidate in &walk.candidates {
        let Some(probe) = rt.runner.probe_repo(candidate).await else {
            continue;
        };
        if rt.runner.is_submodule(&probe.toplevel).await {
            continue;
        }
        let key = probe.git_common_dir.to_string_lossy().to_string();
        if groups.contains_key(&key) {
            continue;
        }
        let origin = rt.runner.origin_url(&probe.toplevel).await;
        let worktrees = match rt.runner.worktrees(&probe.toplevel).await {
            Ok(list) if !list.is_empty() => list,
            _ => vec![WorktreeInfo {
                path: probe.toplevel.clone(),
                head: None,
                branch: None,
                detached: false,
                bare: false,
                locked: false,
                prunable: false,
                is_main: true,
            }],
        };
        // `git worktree list` lists the main worktree first. A walk can reach a
        // linked worktree before the main one (e.g. when its directory sorts
        // first), so always anchor the group at the main worktree instead of
        // whichever candidate happened to be probed first.
        let toplevel = worktrees
            .first()
            .map(|w| canonicalize_lenient(&w.path))
            .unwrap_or_else(|| probe.toplevel.clone());
        groups.insert(
            key,
            RepoGroup {
                common_dir: probe.git_common_dir.clone(),
                toplevel,
                git_dir: probe.absolute_git_dir.clone(),
                origin,
                worktrees,
            },
        );
    }
    report.repositories_seen = groups.len();

    let now = Utc::now();
    let target_canon = start.and_then(|s| {
        std::fs::canonicalize(s)
            .ok()
            .or_else(|| Some(s.to_path_buf()))
    });
    let mut seen_repo_ids: HashSet<String> = HashSet::new();
    let mut seen_ws_ids: HashSet<String> = HashSet::new();

    for group in groups.values() {
        let common_dir_str = group.common_dir.to_string_lossy().to_string();
        let normalized = group.origin.as_deref().and_then(normalize_remote_url);
        let existing = rt
            .store
            .find_repository_by_common_dir(&common_dir_str)
            .ok()
            .flatten();
        let local_repository_id = existing
            .as_ref()
            .map(|r| r.local_repository_id.clone())
            .unwrap_or_else(|| format!("lr_{}", Uuid::new_v4().simple()));
        let repository_id = normalized
            .as_ref()
            .map(|n| n.repository_id())
            .or_else(|| existing.as_ref().map(|r| r.repository_id.clone()))
            .unwrap_or_else(|| format!("local_{}", Uuid::new_v4().simple()));
        let repo_name = normalized
            .as_ref()
            .map(|n| n.name.clone())
            .unwrap_or_else(|| {
                group
                    .toplevel
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "repository".to_string())
            });
        let was_removed = existing
            .as_ref()
            .map(|r| r.removed_at.is_some())
            .unwrap_or(false);
        let repo_inserted = existing.is_none();
        let previous_repository_id = existing
            .as_ref()
            .map(|r| r.repository_id.clone())
            .filter(|old| old != &repository_id);
        let identity_migrated = previous_repository_id.is_some();
        let repo = RepositoryRow {
            local_repository_id: local_repository_id.clone(),
            repository_id: repository_id.clone(),
            canonical_remote: normalized.as_ref().map(|n| n.canonical.clone()),
            host: normalized.as_ref().map(|n| n.host.clone()),
            owner: normalized.as_ref().map(|n| n.owner.clone()),
            name: repo_name,
            common_dir: common_dir_str.clone(),
            main_path: group.toplevel.to_string_lossy().to_string(),
            has_remote: normalized.is_some(),
            first_seen_at: existing.as_ref().map(|r| r.first_seen_at).unwrap_or(now),
            last_seen_at: now,
            removed_at: None,
        };
        if let Err(e) = rt.store.upsert_repository(&repo) {
            report.errors.push(format!("store repository: {e}"));
            continue;
        }
        // Carry an explicit sharing choice across a logical identity change so
        // a private repository can never become team-visible just because its
        // remote URL changed.
        if let Some(old_id) = &previous_repository_id {
            if let Err(e) = rt.store.migrate_repo_visibility(old_id, &repository_id) {
                report
                    .errors
                    .push(format!("migrate repository sharing: {e}"));
            }
        }
        // First discovery decides the default sharing visibility for this
        // repository (an explicit choice made with `mypulse share` is kept).
        if let Err(e) = rt
            .store
            .ensure_repo_visibility(&repository_id, cfg.sharing.default_visibility())
        {
            report.errors.push(format!("store repository sharing: {e}"));
        }
        seen_repo_ids.insert(local_repository_id.clone());

        // Build worktree plans.
        let mut plans: Vec<WorktreePlan> = Vec::new();
        let mut seen_paths: HashSet<String> = HashSet::new();
        for wt in &group.worktrees {
            if wt.bare || !wt.path.exists() {
                continue;
            }
            let canonical = std::fs::canonicalize(&wt.path).unwrap_or_else(|_| wt.path.clone());
            let canonical_path = canonical.to_string_lossy().to_string();
            if !seen_paths.insert(canonical_path.clone()) {
                continue;
            }
            let probe = rt.runner.probe_repo(&canonical).await;
            let git_dir = probe
                .as_ref()
                .map(|p| p.absolute_git_dir.clone())
                .unwrap_or_else(|| {
                    if wt.is_main {
                        group.common_dir.clone()
                    } else {
                        group.git_dir.clone()
                    }
                });
            // `git worktree list --porcelain` marks the main worktree (the
            // first entry); linked worktrees must never be treated as main.
            let is_main = wt.is_main;
            let mut state = rt.runner.read_state(&canonical).await.unwrap_or(GitState {
                branch: wt.branch.clone(),
                head_commit: wt.head.clone(),
                detached: wt.detached,
                ..Default::default()
            });
            if state.branch.is_none() && !state.detached && wt.branch.is_some() {
                state.branch = wt.branch.clone();
            }
            if state.head_commit.is_none() {
                state.head_commit = wt.head.clone();
            }
            let mut outside_roots = !coverage_roots.iter().any(|r| is_under(&canonical, r));
            if let (DiscoverMode::Target { explicit: true }, Some(target)) = (mode, &target_canon) {
                if target.starts_with(&canonical) {
                    outside_roots = false;
                }
            }
            plans.push(WorktreePlan {
                canonical_path,
                git_dir,
                is_main,
                outside_roots,
                state,
            });
        }
        // Ensure the primary toplevel is represented even if git omitted it.
        if plans.is_empty() && group.toplevel.exists() {
            let canonical =
                std::fs::canonicalize(&group.toplevel).unwrap_or_else(|_| group.toplevel.clone());
            let canonical_path = canonical.to_string_lossy().to_string();
            let mut outside_roots = !coverage_roots.iter().any(|r| is_under(&canonical, r));
            if let (DiscoverMode::Target { explicit: true }, Some(target)) = (mode, &target_canon) {
                if target.starts_with(&canonical) {
                    outside_roots = false;
                }
            }
            let state = rt.runner.read_state(&canonical).await.unwrap_or_default();
            plans.push(WorktreePlan {
                canonical_path,
                git_dir: group.common_dir.clone(),
                is_main: true,
                outside_roots,
                state,
            });
        }

        // Upsert workspaces first so repository events can reference a main workspace.
        let mut workspace_events: Vec<(String, bool, bool)> = Vec::new();
        let mut all_workspace_plans: Vec<(String, bool, bool)> = Vec::new();
        let mut plan_ws_ids: Vec<String> = Vec::new();
        let mut main_workspace_id: Option<String> = None;
        for plan in &plans {
            let existing_ws = rt
                .store
                .find_workspace_by_path(&plan.canonical_path)
                .ok()
                .flatten();
            let workspace_id = existing_ws
                .as_ref()
                .map(|w| w.workspace_id.clone())
                .unwrap_or_else(|| format!("ws_{}", Uuid::new_v4().simple()));
            let ws_was_removed = existing_ws
                .as_ref()
                .map(|w| w.removed_at.is_some())
                .unwrap_or(false);
            // For an already-active workspace keep the previously observed
            // state: change detection belongs to the refresh pipeline, which
            // emits the corresponding events. Fresh or re-discovered
            // worktrees take the state observed during discovery.
            let keep_previous = existing_ws.as_ref().filter(|w| w.removed_at.is_none());
            let state = keep_previous
                .map(|w| w.state.clone())
                .unwrap_or_else(|| plan.state.clone());
            let ws = WorkspaceRow {
                workspace_id: workspace_id.clone(),
                local_repository_id: local_repository_id.clone(),
                repository_id: repository_id.clone(),
                path: plan.canonical_path.clone(),
                git_dir: plan.git_dir.to_string_lossy().to_string(),
                common_dir: common_dir_str.clone(),
                is_main: plan.is_main,
                outside_authorized_roots: plan.outside_roots,
                state,
                last_activity_at: existing_ws
                    .as_ref()
                    .and_then(|w| w.last_activity_at)
                    .or(Some(now)),
                discovered_at: existing_ws.as_ref().map(|w| w.discovered_at).unwrap_or(now),
                updated_at: now,
                removed_at: None,
            };
            if plan.outside_roots {
                report.worktrees_outside_roots += 1;
            }
            if let Err(e) = rt.store.upsert_workspace(&ws) {
                report.errors.push(format!("store workspace: {e}"));
                continue;
            }
            seen_ws_ids.insert(workspace_id.clone());
            plan_ws_ids.push(workspace_id.clone());
            if plan.is_main {
                main_workspace_id = Some(workspace_id.clone());
            }
            all_workspace_plans.push((workspace_id.clone(), plan.is_main, plan.outside_roots));
            if existing_ws.is_none() || ws_was_removed {
                report.worktrees_added += 1;
                workspace_events.push((workspace_id, plan.is_main, plan.outside_roots));
            }
        }
        if main_workspace_id.is_none() {
            main_workspace_id = plan_ws_ids.first().cloned();
        }
        report.worktrees_seen += plans.len();

        let any_shared = plans
            .iter()
            .any(|p| !p.outside_roots || cfg.discovery.share_outside_roots);
        // Repository identity migration event: same local clone, new logical
        // repository id. One atomic event lets the server re-point all of this
        // clone's workspaces and archive the old project without transient
        // duplicate projects.
        if let Some(previous) = previous_repository_id.as_deref() {
            report.repositories_migrated += 1;
            if any_shared {
                let ctx = EventContext {
                    repository_id: Some(repository_id.clone()),
                    local_repository_id: Some(local_repository_id.clone()),
                    workspace_id: main_workspace_id.clone(),
                    session_id: None,
                };
                let body = EventBody::RepositoryMigrated(RepositoryMigratedPayload {
                    local_repository_id: local_repository_id.clone(),
                    previous_repository_id: previous.to_string(),
                    name: repo.name.clone(),
                    canonical_remote: repo.canonical_remote.clone(),
                    host: repo.host.clone(),
                    owner: repo.owner.clone(),
                    has_remote: repo.has_remote,
                    worktree_count: plans.len() as u32,
                });
                if emit(rt, EventSource::RepositoryDiscovery, ctx, body, &mut report) {
                    report.events_emitted += 1;
                }
            }
        }
        // Repository discovered event (first discovery / re-discovery after a
        // local removal; identity migrations use repository.migrated above).
        if !identity_migrated && (repo_inserted || was_removed) {
            report.repositories_added += 1;
            if any_shared {
                let ctx = EventContext {
                    repository_id: Some(repository_id.clone()),
                    local_repository_id: Some(local_repository_id.clone()),
                    workspace_id: main_workspace_id.clone(),
                    session_id: None,
                };
                let body = EventBody::RepositoryDiscovered(RepositoryDiscoveredPayload {
                    local_repository_id: local_repository_id.clone(),
                    name: repo.name.clone(),
                    canonical_remote: repo.canonical_remote.clone(),
                    host: repo.host.clone(),
                    owner: repo.owner.clone(),
                    has_remote: repo.has_remote,
                    worktree_count: plans.len() as u32,
                });
                if emit(rt, EventSource::RepositoryDiscovery, ctx, body, &mut report) {
                    report.events_emitted += 1;
                }
            }
        }
        // Worktree discovered events (only for shared worktrees). After an
        // identity migration all worktrees are re-announced under the new id
        // so a server that missed earlier events converges, and historical
        // active workspaces are re-pointed consistently.
        let discovered_workspaces: Vec<(String, bool, bool)> = if identity_migrated {
            all_workspace_plans
        } else {
            workspace_events
        };
        for (workspace_id, is_main, outside) in discovered_workspaces {
            if outside && !cfg.discovery.share_outside_roots {
                continue;
            }
            let ws = match rt.store.get_workspace(&workspace_id) {
                Ok(Some(w)) => w,
                _ => continue,
            };
            let ctx = EventContext {
                repository_id: Some(repository_id.clone()),
                local_repository_id: Some(local_repository_id.clone()),
                workspace_id: Some(workspace_id.clone()),
                session_id: None,
            };
            let body = EventBody::WorktreeDiscovered(WorktreeDiscoveredPayload {
                local_repository_id: local_repository_id.clone(),
                branch: ws.state.branch.clone(),
                head_commit: ws.state.head_commit.clone(),
                detached: ws.state.detached,
                is_main,
                outside_authorized_roots: outside,
            });
            if emit(rt, EventSource::WorktreeDiscovery, ctx, body, &mut report) {
                report.events_emitted += 1;
            }
        }
    }

    // Reconciliation removals apply only to complete full scans; a truncated
    // scan (time/directory/repository budget) must never mark unseen
    // repositories or worktrees as removed.
    if mode == DiscoverMode::Full && !walk.truncated {
        let mut failed_canon: Vec<PathBuf> = walk
            .failed_roots
            .iter()
            .map(|p| canonicalize_lenient(p))
            .collect();
        failed_canon.extend(failed_norm_roots.iter().cloned());
        let skipped_by_failure = |paths: &[&str]| -> bool {
            paths
                .iter()
                .any(|p| failed_canon.iter().any(|f| is_under(Path::new(p), f)))
        };
        if let Ok(workspaces) = rt.store.list_workspaces(false) {
            for ws in workspaces {
                if seen_ws_ids.contains(&ws.workspace_id) {
                    continue;
                }
                if ws.removed_at.is_some() {
                    continue;
                }
                if skipped_by_failure(&[&ws.path, &ws.common_dir]) {
                    continue;
                }
                if rt
                    .store
                    .mark_workspace_removed(&ws.workspace_id, now)
                    .unwrap_or(false)
                {
                    report.worktrees_removed += 1;
                    if rt.shares_workspace(&ws) {
                        let reason = if !Path::new(&ws.path).exists() {
                            RemovalReason::Deleted
                        } else if !coverage_roots
                            .iter()
                            .any(|r| is_under(Path::new(&ws.path), r))
                        {
                            RemovalReason::Excluded
                        } else {
                            RemovalReason::MissingFromScan
                        };
                        let ctx = EventContext {
                            repository_id: Some(ws.repository_id.clone()),
                            local_repository_id: Some(ws.local_repository_id.clone()),
                            workspace_id: Some(ws.workspace_id.clone()),
                            session_id: None,
                        };
                        let body = EventBody::WorktreeRemoved(WorktreeRemovedPayload {
                            local_repository_id: ws.local_repository_id.clone(),
                            reason,
                        });
                        if emit(rt, EventSource::WorktreeDiscovery, ctx, body, &mut report) {
                            report.events_emitted += 1;
                        }
                    }
                }
            }
        }
        if let Ok(repos) = rt.store.list_repositories(false) {
            for repo in repos {
                if seen_repo_ids.contains(&repo.local_repository_id) || repo.removed_at.is_some() {
                    continue;
                }
                if skipped_by_failure(&[&repo.main_path, &repo.common_dir]) {
                    continue;
                }
                if rt
                    .store
                    .mark_repository_removed(&repo.local_repository_id, now)
                    .unwrap_or(false)
                {
                    report.repositories_removed += 1;
                    {
                        let reason = if !Path::new(&repo.main_path).exists() {
                            RemovalReason::Deleted
                        } else if !coverage_roots
                            .iter()
                            .any(|r| is_under(Path::new(&repo.main_path), r))
                        {
                            RemovalReason::Excluded
                        } else {
                            RemovalReason::MissingFromScan
                        };
                        let ctx = EventContext {
                            repository_id: Some(repo.repository_id.clone()),
                            local_repository_id: Some(repo.local_repository_id.clone()),
                            workspace_id: None,
                            session_id: None,
                        };
                        let body = EventBody::RepositoryRemoved(RepositoryRemovedPayload {
                            local_repository_id: repo.local_repository_id.clone(),
                            reason,
                        });
                        if emit(rt, EventSource::RepositoryDiscovery, ctx, body, &mut report) {
                            report.events_emitted += 1;
                        }
                    }
                }
            }
        }
    }

    if mode == DiscoverMode::Full {
        let (_refreshed, events) =
            crate::watcher::refresh_all_workspaces(rt, crate::watcher::RefreshTrigger::Reconcile)
                .await;
        report.events_emitted += events;
    }
    rt.request_watch_refresh();
    report.duration_ms = started.elapsed().as_millis() as u64;
    report
}

fn emit(
    rt: &WorkspaceRuntime,
    source: EventSource,
    ctx: EventContext,
    body: EventBody,
    report: &mut DiscoveryReport,
) -> bool {
    match rt.emit(source, ctx, body) {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(e) => {
            report.errors.push(format!("emit event: {e}"));
            false
        }
    }
}

/// Convenience: the git runner type used by discovery (re-exported for tests).
pub type DiscoveryGitRunner = GitRunner;

#[cfg(test)]
mod home_scan_tests {
    use super::*;

    fn mk_git_repo(dir: &Path) {
        std::fs::create_dir_all(dir.join(".git")).unwrap();
    }

    fn mk_git_file_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(".git"), "gitdir: /tmp/fake-worktree\n").unwrap();
    }

    fn build_home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("mypulse-home-{tag}-{}", Uuid::new_v4()));
        // Home itself is a git repo (dotfiles): must not be a candidate.
        mk_git_repo(&home);
        // Normal repositories at different depths; one uses a `.git` file.
        mk_git_repo(&home.join("work/alpha"));
        mk_git_file_repo(&home.join("work/gamma"));
        mk_git_repo(&home.join("work/team/beta"));
        // Skipped areas.
        mk_git_repo(&home.join("work/node_modules/dep"));
        mk_git_repo(&home.join("work/target/build"));
        mk_git_repo(&home.join(".hidden/repo"));
        mk_git_repo(&home.join("Library/caches/repo"));
        mk_git_repo(&home.join("Documents/repo"));
        mk_git_repo(&home.join("Downloads/repo"));
        // CACHEDIR.TAG directory.
        mk_git_repo(&home.join("cached/repo"));
        std::fs::write(
            home.join("cached/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        // Too deep for the default max depth (6).
        mk_git_repo(&home.join("deep/a/b/c/d/e/f/repo"));
        // Symlink loop / duplicate must never be followed.
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("work/alpha"), home.join("work/linked")).unwrap();
        home
    }

    fn relative_candidates(home: &Path, scan: &HomeScan) -> Vec<String> {
        let mut names: Vec<String> = scan
            .candidates
            .iter()
            .map(|p| {
                p.strip_prefix(home)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn home_scan_finds_repos_and_skips_noise() {
        let home = build_home("scan");
        let cfg = DiscoveryConfig::default();
        assert!(cfg.auto_scan_home);
        let scan = scan_home_candidates(&home, &cfg);
        assert!(!scan.truncated, "errors: {:?}", scan.errors);
        assert_eq!(
            relative_candidates(&home, &scan),
            vec!["work/alpha", "work/gamma", "work/team/beta"]
        );
        assert!(scan.dirs_scanned > 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn home_scan_respects_depth_and_budgets() {
        let home = build_home("budget");
        let cfg = DiscoveryConfig::default();

        // max_depth 2 reaches ~/work/<repo> but not ~/work/team/<repo>.
        let mut shallow = cfg.clone();
        shallow.max_depth = 2;
        let scan = scan_home_candidates(&home, &shallow);
        assert_eq!(
            relative_candidates(&home, &scan),
            vec!["work/alpha", "work/gamma"]
        );

        // Directory budget stops the walk and flags truncation.
        let mut tiny = cfg.clone();
        tiny.max_scan_dirs = 1;
        let scan = scan_home_candidates(&home, &tiny);
        assert!(scan.truncated);
        assert!(scan.dirs_scanned <= 1);
        assert!(scan.candidates.len() < 3);

        // Repository cap truncates as well.
        let mut capped = cfg.clone();
        capped.max_repositories = 1;
        let scan = scan_home_candidates(&home, &capped);
        assert!(scan.truncated);
        assert_eq!(scan.candidates.len(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn scan_plan_combines_home_and_explicit_roots() {
        let home = build_home("plan");
        let work = home.join("work");
        let docs = home.join("Documents").join("repo");
        mk_git_repo(&docs);
        let outside = tempfile::tempdir().unwrap();
        let excludes = DiscoveryConfig::default().exclude;

        assert!(covered_by_home(&home, &work, &excludes));
        assert!(covered_by_home(&home, &home.join("work/alpha"), &excludes));
        assert!(!covered_by_home(&home, &docs, &excludes));
        assert!(!covered_by_home(
            &home,
            &home.join(".hidden/repo"),
            &excludes
        ));
        assert!(!covered_by_home(
            &home,
            &home.join("work/node_modules/dep"),
            &excludes
        ));
        assert!(!covered_by_home(&home, outside.path(), &excludes));

        // Explicit ~/work is dropped (covered by home scan); ~/Documents and
        // an outside path are kept as extra roots.
        let mut report = DiscoveryReport::default();
        let plan = build_scan_plan(
            &[work.clone(), docs.clone(), outside.path().to_path_buf()],
            true,
            Some(&home),
            &excludes,
            &mut report,
        );
        let home_canon = std::fs::canonicalize(&home).unwrap();
        assert_eq!(plan.home.as_deref(), Some(home_canon.as_path()));
        assert_eq!(plan.explicit.len(), 2);
        assert!(plan
            .explicit
            .contains(&std::fs::canonicalize(&docs).unwrap()));
        assert!(!plan
            .explicit
            .contains(&std::fs::canonicalize(&work).unwrap()));

        // Auto-scan off: explicit roots only, no home.
        let mut report2 = DiscoveryReport::default();
        let plan2 = build_scan_plan(
            std::slice::from_ref(&work),
            false,
            Some(&home),
            &excludes,
            &mut report2,
        );
        assert!(plan2.home.is_none());
        assert_eq!(plan2.explicit, vec![std::fs::canonicalize(&work).unwrap()]);

        // Auto-scan on but home unavailable: reported, no panic, nothing lost.
        let mut report3 = DiscoveryReport::default();
        let missing = home.join("missing-home");
        let plan3 = build_scan_plan(&[], true, Some(&missing), &excludes, &mut report3);
        assert!(plan3.home.is_none());
        assert!(!report3.roots_failed.is_empty());
        assert!(!report3.errors.is_empty());

        let _ = std::fs::remove_dir_all(&home);
    }
}
