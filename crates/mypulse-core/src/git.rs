//! Thin async wrappers around the Git CLI.
//!
//! Git itself is never re-implemented: all repository state comes from the
//! official CLI. Every invocation is bounded by a timeout and a global
//! concurrency semaphore, and read-only commands run with
//! `GIT_OPTIONAL_LOCKS=0` so watching never fights the developer's own git.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::Semaphore;

#[derive(Debug, Clone)]
pub struct GitRunner {
    timeout: Duration,
    semaphore: Arc<Semaphore>,
}

#[derive(Debug, Clone)]
pub struct GitOutput {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoProbe {
    pub toplevel: PathBuf,
    pub git_common_dir: PathBuf,
    pub absolute_git_dir: PathBuf,
    /// True when the directory is a linked worktree (absolute git dir differs
    /// from the common dir).
    pub is_linked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
    pub is_main: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitState {
    pub branch: Option<String>,
    pub head_commit: Option<String>,
    pub detached: bool,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub upstream: Option<String>,
    pub modified_files: u32,
    pub staged_files: u32,
    pub untracked_files: u32,
    pub added_lines: u32,
    pub deleted_lines: u32,
    pub changed_files: Vec<String>,
}

impl GitState {
    pub fn has_uncommitted_changes(&self) -> bool {
        self.modified_files > 0
            || self.staged_files > 0
            || self.untracked_files > 0
            || self.added_lines > 0
            || self.deleted_lines > 0
    }

    /// Compare everything that represents durable, shareable state (excludes
    /// local-only activity timestamps).
    pub fn state_differs(&self, other: &GitState) -> bool {
        self.branch != other.branch
            || self.head_commit != other.head_commit
            || self.detached != other.detached
            || self.ahead != other.ahead
            || self.behind != other.behind
            || self.modified_files != other.modified_files
            || self.staged_files != other.staged_files
            || self.untracked_files != other.untracked_files
            || self.added_lines != other.added_lines
            || self.deleted_lines != other.deleted_lines
            || self.changed_files != other.changed_files
    }

    pub fn dirty_metrics_differ(&self, other: &GitState) -> bool {
        self.modified_files != other.modified_files
            || self.staged_files != other.staged_files
            || self.untracked_files != other.untracked_files
            || self.added_lines != other.added_lines
            || self.deleted_lines != other.deleted_lines
            || self.changed_files != other.changed_files
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommitStats {
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
}

impl GitRunner {
    pub fn new(timeout: Duration, max_concurrent: usize) -> GitRunner {
        GitRunner {
            timeout,
            semaphore: Arc::new(Semaphore::new(max_concurrent.max(1))),
        }
    }

    pub async fn run(&self, dir: &Path, args: &[&str]) -> Result<GitOutput> {
        let _permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| anyhow!("git semaphore closed"))?;
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let fut = cmd.output();
        let output = match tokio::time::timeout(self.timeout, fut).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return Err(anyhow!("failed to run git: {e}")),
            Err(_) => return Err(anyhow!("git {:?} timed out", args.first().unwrap_or(&""))),
        };
        Ok(GitOutput {
            success: output.status.success(),
            stdout: output.stdout,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }

    pub async fn version(&self) -> Option<String> {
        let dir = std::env::current_dir().ok()?;
        let out = self.run(&dir, &["--version"]).await.ok()?;
        if out.success {
            Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            None
        }
    }

    /// Inspect `dir` and resolve its toplevel and git directories. Returns
    /// `None` when `dir` is not inside a git work tree.
    pub async fn probe_repo(&self, dir: &Path) -> Option<RepoProbe> {
        let out = self
            .run(
                dir,
                &[
                    "rev-parse",
                    "--is-inside-work-tree",
                    "--show-toplevel",
                    "--git-common-dir",
                    "--absolute-git-dir",
                ],
            )
            .await
            .ok()?;
        if !out.success {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() < 4 || lines[0].trim() != "true" {
            return None;
        }
        let toplevel = canonical_or_join(dir, lines[1].trim());
        let common_raw = PathBuf::from(lines[2].trim());
        let common = if common_raw.is_absolute() {
            common_raw
        } else {
            dir.join(common_raw)
        };
        let common = canonical_or_keep(&common);
        let git_dir_raw = PathBuf::from(lines[3].trim());
        let git_dir = canonical_or_keep(&git_dir_raw);
        let toplevel = canonical_or_keep(&toplevel);
        Some(RepoProbe {
            toplevel,
            is_linked: git_dir != common,
            git_common_dir: common,
            absolute_git_dir: git_dir,
        })
    }

    /// True when the work tree is a submodule of a superproject.
    pub async fn is_submodule(&self, dir: &Path) -> bool {
        match self
            .run(dir, &["rev-parse", "--show-superproject-working-tree"])
            .await
        {
            Ok(out) => out.success && !String::from_utf8_lossy(&out.stdout).trim().is_empty(),
            Err(_) => false,
        }
    }

    pub async fn origin_url(&self, dir: &Path) -> Option<String> {
        let out = self.run(dir, &["remote", "get-url", "origin"]).await.ok()?;
        if !out.success {
            return None;
        }
        let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if url.is_empty() {
            None
        } else {
            Some(url)
        }
    }

    pub async fn worktrees(&self, dir: &Path) -> Result<Vec<WorktreeInfo>> {
        let out = self
            .run(dir, &["worktree", "list", "--porcelain", "-z"])
            .await?;
        if !out.success {
            return Err(anyhow!("git worktree list failed: {}", out.stderr));
        }
        Ok(parse_worktree_porcelain(&out.stdout))
    }

    pub async fn read_state(&self, dir: &Path) -> Result<GitState> {
        let out = self
            .run(
                dir,
                &[
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--branch",
                    "--untracked-files=normal",
                ],
            )
            .await?;
        if !out.success {
            return Err(anyhow!("git status failed: {}", out.stderr));
        }
        let mut state = parse_status_v2(&out.stdout);
        state.changed_files.sort();
        state.changed_files.dedup();
        // Line counts can only be non-zero when there are tracked changes.
        // Skipping the two numstat invocations for clean worktrees keeps
        // reconciliation cheap on idle machines (no subprocesses for clean
        // workspaces).
        if state.modified_files > 0 || state.staged_files > 0 {
            let (a1, d1) = self
                .numstat(dir, &["diff", "--numstat", "-z", "--no-color"])
                .await;
            let (a2, d2) = self
                .numstat(dir, &["diff", "--cached", "--numstat", "-z", "--no-color"])
                .await;
            state.added_lines = a1.saturating_add(a2);
            state.deleted_lines = d1.saturating_add(d2);
        }
        Ok(state)
    }

    async fn numstat(&self, dir: &Path, args: &[&str]) -> (u32, u32) {
        match self.run(dir, args).await {
            Ok(out) if out.success => parse_numstat(&out.stdout),
            _ => (0, 0),
        }
    }

    pub async fn commit_stats(&self, dir: &Path, sha: &str) -> CommitStats {
        let out = self
            .run(
                dir,
                &[
                    "diff-tree",
                    "--no-commit-id",
                    "--numstat",
                    "-r",
                    "-z",
                    "--root",
                    sha,
                ],
            )
            .await;
        let Ok(out) = out else {
            return CommitStats::default();
        };
        if !out.success {
            return CommitStats::default();
        }
        let (insertions, deletions, files) = parse_numstat_full(&out.stdout);
        CommitStats {
            files_changed: files,
            insertions,
            deletions,
        }
    }

    /// Most recent HEAD reflog subject, e.g. `commit: message`, `checkout: ...`,
    /// `pull`, `merge`. Used to distinguish locally created commits from pulls.
    pub async fn reflog_subject(&self, dir: &Path) -> Option<String> {
        let out = self
            .run(dir, &["reflog", "-1", "--format=%gs", "HEAD"])
            .await
            .ok()?;
        if !out.success {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }

    pub async fn is_ancestor(&self, dir: &Path, ancestor: &str, descendant: &str) -> bool {
        match self
            .run(dir, &["merge-base", "--is-ancestor", ancestor, descendant])
            .await
        {
            Ok(out) => out.success,
            Err(_) => false,
        }
    }
}

fn canonical_or_keep(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn canonical_or_join(base: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        base.join(p)
    }
}

fn token_str(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Parse `git worktree list --porcelain -z`.
pub fn parse_worktree_porcelain(stdout: &[u8]) -> Vec<WorktreeInfo> {
    let mut result = Vec::new();
    let mut current: Option<WorktreeInfo> = None;
    for token in stdout.split(|b| *b == 0) {
        if token.is_empty() {
            if let Some(entry) = current.take() {
                result.push(entry);
            }
            continue;
        }
        let text = token_str(token);
        let (key, value) = match text.split_once(' ') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (text.clone(), String::new()),
        };
        match key.as_str() {
            "worktree" => {
                if let Some(entry) = current.take() {
                    result.push(entry);
                }
                current = Some(WorktreeInfo {
                    path: PathBuf::from(value),
                    head: None,
                    branch: None,
                    detached: false,
                    bare: false,
                    locked: false,
                    prunable: false,
                    is_main: result.is_empty(),
                });
            }
            "HEAD" => {
                if let Some(entry) = current.as_mut() {
                    if !value.is_empty() && !value.chars().all(|c| c == '0') {
                        entry.head = Some(value);
                    }
                }
            }
            "branch" => {
                if let Some(entry) = current.as_mut() {
                    let short = value.strip_prefix("refs/heads/").unwrap_or(&value);
                    entry.branch = Some(short.to_string());
                }
            }
            "detached" => {
                if let Some(entry) = current.as_mut() {
                    entry.detached = true;
                }
            }
            "bare" => {
                if let Some(entry) = current.as_mut() {
                    entry.bare = true;
                }
            }
            "locked" => {
                if let Some(entry) = current.as_mut() {
                    entry.locked = true;
                }
            }
            "prunable" => {
                if let Some(entry) = current.as_mut() {
                    entry.prunable = true;
                }
            }
            _ => {}
        }
    }
    if let Some(entry) = current.take() {
        result.push(entry);
    }
    result
}

/// Parse `git status --porcelain=v2 -z --branch`.
pub fn parse_status_v2(stdout: &[u8]) -> GitState {
    let mut state = GitState::default();
    let tokens: Vec<&[u8]> = stdout.split(|b| *b == 0).collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        i += 1;
        if token.is_empty() {
            continue;
        }
        if let Some(rest) = token.strip_prefix(b"# ") {
            let text = token_str(rest);
            if let Some(value) = text.strip_prefix("branch.oid ") {
                let v = value.trim();
                if v != "(initial)" && !v.is_empty() {
                    state.head_commit = Some(v.to_string());
                }
            } else if let Some(value) = text.strip_prefix("branch.head ") {
                let v = value.trim();
                if v == "(detached)" {
                    state.detached = true;
                    state.branch = None;
                } else {
                    state.detached = false;
                    state.branch = Some(v.to_string());
                }
            } else if let Some(value) = text.strip_prefix("branch.upstream ") {
                let v = value.trim();
                if !v.is_empty() {
                    state.upstream = Some(v.to_string());
                }
            } else if let Some(value) = text.strip_prefix("branch.ab ") {
                let mut parts = value.split_whitespace();
                if let (Some(a), Some(b)) = (parts.next(), parts.next()) {
                    state.ahead = a.strip_prefix('+').and_then(|v| v.parse().ok());
                    state.behind = b.strip_prefix('-').and_then(|v| v.parse().ok());
                }
            }
            continue;
        }
        match token[0] {
            b'1' | b'u' => {
                let parts: Vec<&[u8]> = token.splitn(10, |b| *b == b' ').collect();
                let path = parts.last().map(|p| token_str(p)).unwrap_or_default();
                if token[0] == b'u' {
                    state.modified_files += 1;
                    if !path.is_empty() {
                        state.changed_files.push(path);
                    }
                } else {
                    let xy = parts.get(1).map(|p| token_str(p)).unwrap_or_default();
                    let mut chars = xy.chars();
                    let x = chars.next().unwrap_or('.');
                    let y = chars.next().unwrap_or('.');
                    if x != '.' {
                        state.staged_files += 1;
                    }
                    if y != '.' {
                        state.modified_files += 1;
                    }
                    if (x != '.' || y != '.') && !path.is_empty() {
                        state.changed_files.push(path);
                    }
                }
            }
            b'2' => {
                let parts: Vec<&[u8]> = token.splitn(10, |b| *b == b' ').collect();
                let path = parts.last().map(|p| token_str(p)).unwrap_or_default();
                // The next NUL-delimited token is the original path.
                if i < tokens.len() {
                    i += 1;
                }
                let xy = parts.get(1).map(|p| token_str(p)).unwrap_or_default();
                let mut chars = xy.chars();
                let x = chars.next().unwrap_or('.');
                let y = chars.next().unwrap_or('.');
                if x != '.' {
                    state.staged_files += 1;
                }
                if y != '.' {
                    state.modified_files += 1;
                }
                if (x != '.' || y != '.') && !path.is_empty() {
                    state.changed_files.push(path);
                }
            }
            b'?' => {
                state.untracked_files += 1;
            }
            _ => {}
        }
    }
    state
}

fn parse_numstat(bytes: &[u8]) -> (u32, u32) {
    let (a, d, _) = parse_numstat_full(bytes);
    (a, d)
}

fn parse_numstat_full(bytes: &[u8]) -> (u32, u32, u32) {
    let mut insertions: u32 = 0;
    let mut deletions: u32 = 0;
    let mut files: u32 = 0;
    let tokens: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        i += 1;
        if token.is_empty() {
            continue;
        }
        let text = token_str(token);
        let mut parts = text.splitn(3, '\t');
        let added = parts.next().unwrap_or("");
        let deleted = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");
        if path.is_empty() {
            // Rename/copy: skip the two following path tokens.
            i += 2;
        }
        let added_n: Option<u32> = added.parse().ok();
        let deleted_n: Option<u32> = deleted.parse().ok();
        if let (Some(a), Some(d)) = (added_n, deleted_n) {
            insertions = insertions.saturating_add(a);
            deletions = deletions.saturating_add(d);
            files += 1;
        }
    }
    (insertions, deletions, files)
}

/// Synchronous helper used by tests and fixtures to construct real git
/// repositories.
pub fn git_sync(dir: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "MyPulse Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "MyPulse Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Initialize a repository with an initial commit on `main`.
pub fn init_repo_with_commit(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    git_sync(dir, &["init", "-q", "-b", "main"]).map_err(|e| anyhow!(e))?;
    std::fs::write(dir.join("README.md"), "# test\n")?;
    git_sync(dir, &["add", "README.md"]).map_err(|e| anyhow!(e))?;
    git_sync(dir, &["commit", "-q", "-m", "initial"]).map_err(|e| anyhow!(e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner() -> GitRunner {
        GitRunner::new(Duration::from_secs(10), 2)
    }

    #[tokio::test]
    async fn probe_and_state_on_real_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_with_commit(&repo).unwrap();
        let r = runner();
        let probe = r.probe_repo(&repo).await.unwrap();
        assert_eq!(probe.toplevel, std::fs::canonicalize(&repo).unwrap());
        assert_eq!(probe.git_common_dir, probe.absolute_git_dir);
        assert!(!probe.is_linked);
        assert!(!r.is_submodule(&repo).await);

        let state = r.read_state(&repo).await.unwrap();
        assert_eq!(state.branch.as_deref(), Some("main"));
        assert!(state.head_commit.is_some());
        assert!(!state.detached);
        assert_eq!(state.modified_files, 0);
        assert_eq!(state.untracked_files, 0);
        assert_eq!(state.ahead, None);

        // Modify + untracked + stage.
        std::fs::write(repo.join("README.md"), "# test\nmore\nmore2\n").unwrap();
        std::fs::write(repo.join("new.txt"), "hello\n").unwrap();
        let state = r.read_state(&repo).await.unwrap();
        assert_eq!(state.modified_files, 1);
        assert_eq!(state.untracked_files, 1);
        assert_eq!(state.staged_files, 0);
        assert_eq!(state.changed_files, vec!["README.md"]);
        assert_eq!(state.added_lines, 2);
        assert_eq!(state.deleted_lines, 0);
        assert!(state.has_uncommitted_changes());

        git_sync(&repo, &["add", "README.md"]).unwrap();
        let state = r.read_state(&repo).await.unwrap();
        assert_eq!(state.staged_files, 1);
        assert_eq!(state.modified_files, 0);
        assert_eq!(state.added_lines, 2);

        git_sync(&repo, &["commit", "-q", "-m", "second"]).unwrap();
        let state2 = r.read_state(&repo).await.unwrap();
        assert_ne!(state2.head_commit, state.head_commit);
        assert_eq!(state2.staged_files, 0);
        let stats = r
            .commit_stats(&repo, state2.head_commit.as_ref().unwrap())
            .await;
        assert_eq!(stats.files_changed, 1);
        assert_eq!(stats.insertions, 2);

        let wt = r.worktrees(&repo).await.unwrap();
        assert_eq!(wt.len(), 1);
        assert!(wt[0].is_main);
        assert_eq!(wt[0].branch.as_deref(), Some("main"));
    }

    #[tokio::test]
    async fn unborn_repo_and_detached_head() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("empty");
        std::fs::create_dir_all(&repo).unwrap();
        git_sync(&repo, &["init", "-q", "-b", "trunk"]).unwrap();
        let r = runner();
        let state = r.read_state(&repo).await.unwrap();
        assert_eq!(state.branch.as_deref(), Some("trunk"));
        assert_eq!(state.head_commit, None);
        assert!(!state.detached);

        let repo2 = tmp.path().join("repo2");
        init_repo_with_commit(&repo2).unwrap();
        let head = r.read_state(&repo2).await.unwrap().head_commit.unwrap();
        git_sync(&repo2, &["checkout", "-q", "--detach", &head]).unwrap();
        let state = r.read_state(&repo2).await.unwrap();
        assert!(state.detached);
        assert_eq!(state.branch, None);
        assert_eq!(state.head_commit.as_deref(), Some(head.as_str()));
    }

    #[tokio::test]
    async fn ahead_behind_against_local_remote() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("remote.git");
        std::fs::create_dir_all(&bare).unwrap();
        git_sync(&bare, &["init", "-q", "--bare", "-b", "main"]).unwrap();
        let repo = tmp.path().join("repo");
        init_repo_with_commit(&repo).unwrap();
        git_sync(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]).unwrap();
        git_sync(&repo, &["push", "-q", "-u", "origin", "main"]).unwrap();
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        git_sync(&repo, &["add", "."]).unwrap();
        git_sync(&repo, &["commit", "-q", "-m", "local"]).unwrap();
        let r = runner();
        let state = r.read_state(&repo).await.unwrap();
        assert_eq!(state.ahead, Some(1));
        assert_eq!(state.behind, Some(0));
        assert_eq!(state.upstream.as_deref(), Some("origin/main"));
        assert_eq!(
            r.origin_url(&repo).await.as_deref(),
            Some(bare.to_str().unwrap())
        );
    }

    #[tokio::test]
    async fn linked_worktree_discovery() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_with_commit(&repo).unwrap();
        let wt = tmp.path().join("wt-feature");
        git_sync(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/x",
                wt.to_str().unwrap(),
            ],
        )
        .unwrap();
        let r = runner();
        let probe = r.probe_repo(&wt).await.unwrap();
        assert!(probe.is_linked);
        assert_ne!(probe.git_common_dir, probe.absolute_git_dir);
        assert_eq!(probe.toplevel, std::fs::canonicalize(&wt).unwrap());
        let list = r.worktrees(&repo).await.unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].is_main);
        assert_eq!(list[1].branch.as_deref(), Some("feat/x"));
        let state = r.read_state(&wt).await.unwrap();
        assert_eq!(state.branch.as_deref(), Some("feat/x"));
    }

    #[test]
    fn parses_worktree_porcelain_with_spaces() {
        let raw = b"worktree /tmp/my repo\0HEAD 1111111111111111111111111111111111111111\0branch refs/heads/main\0\0worktree /tmp/wt dir\0HEAD 2222222222222222222222222222222222222222\0detached\0locked reason\0\0";
        let list = parse_worktree_porcelain(raw);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].path, PathBuf::from("/tmp/my repo"));
        assert_eq!(list[0].branch.as_deref(), Some("main"));
        assert!(list[1].detached);
        assert!(list[1].locked);
        assert!(!list[1].is_main);
    }
}
