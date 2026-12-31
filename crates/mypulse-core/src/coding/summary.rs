//! Deterministic, rule-generated activity descriptions for AI coding
//! sessions. Never uses an LLM, prompts, source code, file contents or diffs.

use mypulse_protocol::models::{CodingActivityState, CodingTool};

use crate::storage::WorkspaceRow;

/// Number of files currently modified, staged or untracked in a worktree.
pub fn changed_file_count(ws: &WorkspaceRow) -> u32 {
    ws.state
        .modified_files
        .saturating_add(ws.state.staged_files)
        .saturating_add(ws.state.untracked_files)
}

/// Build a concise, deterministic activity description from metadata only.
///
/// The description may include the project name, branch name (unless hidden by
/// an ignore rule), worktree kind and the number of changed files. It never
/// includes absolute paths, file names, prompts or code.
#[allow(clippy::too_many_arguments)]
pub fn build_activity_summary(
    tool: CodingTool,
    state: CodingActivityState,
    project: &str,
    branch: Option<&str>,
    branch_hidden: bool,
    is_worktree: Option<bool>,
    recent_files_changed: u32,
) -> String {
    let tool_name = tool.display_name();
    let mut loc = format!("项目 {project}");
    if let Some(b) = branch {
        if !b.trim().is_empty() && !branch_hidden {
            loc.push_str(&format!(" 的 {b} 分支"));
        }
    }
    let wt = match is_worktree {
        Some(true) => "（独立 worktree）",
        _ => "",
    };
    let mut text = match state {
        CodingActivityState::Active => {
            format!("正在{loc}使用 {tool_name} 开发{wt}")
        }
        CodingActivityState::Idle => format!("{tool_name} 会话空闲 · {loc}{wt}"),
        CodingActivityState::Completed => format!("{tool_name} 会话已结束 · {loc}{wt}"),
        CodingActivityState::Unknown => format!("{tool_name} 会话状态未知 · {loc}{wt}"),
    };
    if recent_files_changed > 0 {
        text.push_str(&format!(" · 最近修改了 {recent_files_changed} 个文件"));
    }
    truncate_chars(&text, 240)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_are_deterministic_and_metadata_only() {
        assert_eq!(
            build_activity_summary(
                CodingTool::ClaudeCode,
                CodingActivityState::Active,
                "MyPulse",
                Some("feat/auth"),
                false,
                Some(true),
                5,
            ),
            "正在项目 MyPulse 的 feat/auth 分支使用 Claude Code 开发（独立 worktree） · 最近修改了 5 个文件"
        );
        assert_eq!(
            build_activity_summary(
                CodingTool::Codex,
                CodingActivityState::Idle,
                "MyPulse",
                Some("main"),
                false,
                Some(false),
                0,
            ),
            "Codex 会话空闲 · 项目 MyPulse 的 main 分支"
        );
        assert_eq!(
            build_activity_summary(
                CodingTool::Codex,
                CodingActivityState::Completed,
                "MyPulse",
                Some("secret-branch"),
                true,
                None,
                0,
            ),
            "Codex 会话已结束 · 项目 MyPulse"
        );
    }
}
