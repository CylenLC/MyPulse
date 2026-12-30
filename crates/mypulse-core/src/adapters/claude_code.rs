//! Claude Code adapter.
//!
//! Claude Code exposes lifecycle hooks configured in `.claude/settings.json`
//! (`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`,
//! `Notification`, `Stop`, `SubagentStop`, `PreCompact`, `SessionEnd`). Hook
//! payloads arrive as JSON on stdin and include `session_id`, `cwd` and
//! `hook_event_name`.
//!
//! Privacy: only the lifecycle event name, session id and working directory are
//! used. Prompt text, tool inputs, tool outputs and assistant messages are
//! ignored. Semantic fields (objective, step, summary) come only from explicit
//! `--objective` / `MYPULSE_OBJECTIVE` or `mypulse session update` calls.

use mypulse_protocol::events::EventSource;

use super::{payload_str, AdapterAction, AdapterInput, AgentAdapter};

pub struct ClaudeCodeAdapter;

impl AgentAdapter for ClaudeCodeAdapter {
    fn name(&self) -> &'static str {
        "claude-code"
    }

    fn source(&self) -> EventSource {
        EventSource::ClaudeCode
    }

    fn translate(&self, input: &AdapterInput) -> Result<Vec<AdapterAction>, String> {
        let event = input
            .event_name
            .clone()
            .or_else(|| payload_str(&input.payload, &["hook_event_name"]).map(String::from));
        let agent_key =
            payload_str(&input.payload, &["session_id"]).map(|id| format!("claude-code:{id}"));
        let cwd = payload_str(&input.payload, &["cwd"])
            .map(std::path::PathBuf::from)
            .or_else(|| input.cwd.clone());
        let objective = input
            .objective
            .clone()
            .or_else(|| payload_str(&input.payload, &["mypulse_objective"]).map(String::from));
        let session = input.session.clone();
        let Some(event) = event else {
            return Ok(Vec::new());
        };
        let action = match event.as_str() {
            "SessionStart" => AdapterAction::Start {
                agent_key,
                cwd,
                objective,
                step: None,
                session,
            },
            "SessionEnd" => AdapterAction::Finish {
                agent_key,
                cwd,
                session,
                summary: None,
            },
            "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "Notification" | "Stop"
            | "SubagentStop" | "PreCompact" => AdapterAction::Heartbeat {
                agent_key,
                cwd,
                session,
            },
            // Unknown or future hook events are ignored rather than failing
            // the host agent.
            _ => return Ok(Vec::new()),
        };
        Ok(vec![action])
    }
}
