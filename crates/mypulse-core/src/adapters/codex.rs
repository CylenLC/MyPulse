//! Codex adapter.
//!
//! Codex supports a `notify` program in `~/.codex/config.toml` that receives a
//! single JSON argument for `agent-turn-complete` notifications, containing
//! `thread-id`, `turn-id`, `cwd`, `input-messages` and
//! `last-assistant-message`. Newer hook-style payloads (`hook_event_name` /
//! `session_id`) are accepted through the same tolerant mapping.
//!
//! Privacy: `input-messages` and `last-assistant-message` are deliberately
//! ignored. Only lifecycle + workspace association is derived. Semantic fields
//! require explicit `--objective` or `mypulse session update`.

use mypulse_protocol::events::EventSource;

use super::{payload_str, AdapterAction, AdapterInput, AgentAdapter};

pub struct CodexAdapter;

impl AgentAdapter for CodexAdapter {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn source(&self) -> EventSource {
        EventSource::Codex
    }

    fn translate(&self, input: &AdapterInput) -> Result<Vec<AdapterAction>, String> {
        let event = input.event_name.clone().or_else(|| {
            payload_str(&input.payload, &["hook_event_name", "type", "event"]).map(String::from)
        });
        let key = payload_str(&input.payload, &["session_id", "thread-id", "thread_id"])
            .map(|id| format!("codex:{id}"));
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
            // `agent-turn-complete` is the Codex notify payload; the manager
            // resumes an existing open session for the same thread instead of
            // duplicating `session.started`.
            "agent-turn-complete" | "SessionStart" | "session.start" | "thread.started" => {
                AdapterAction::Start {
                    agent_key: key,
                    cwd,
                    objective,
                    step: None,
                    session,
                }
            }
            "SessionEnd" | "session.end" | "session.finish" | "agent-turn-failed" => {
                AdapterAction::Finish {
                    agent_key: key,
                    cwd,
                    session,
                    summary: None,
                }
            }
            "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "Stop" | "PreCompact"
            | "Notification" | "heartbeat" => AdapterAction::Heartbeat {
                agent_key: key,
                cwd,
                session,
            },
            _ => return Ok(Vec::new()),
        };
        Ok(vec![action])
    }
}
