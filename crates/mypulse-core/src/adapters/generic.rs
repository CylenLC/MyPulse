//! Generic JSON-over-stdio adapter for custom tools and IPC callers.
//!
//! Input: a JSON object with an `event` field (or `--event`):
//! `session.start`, `session.update`, `session.block`, `session.finish`,
//! `heartbeat`. Optional fields: `session_id` (MyPulse session id or prefix),
//! `agent_key`, `cwd`, `objective`, `step`, `summary`, `reason`.

use mypulse_protocol::events::EventSource;

use super::{payload_str, AdapterAction, AdapterInput, AgentAdapter};

pub struct GenericAdapter;

impl AgentAdapter for GenericAdapter {
    fn name(&self) -> &'static str {
        "generic"
    }

    fn source(&self) -> EventSource {
        EventSource::GenericIpc
    }

    fn translate(&self, input: &AdapterInput) -> Result<Vec<AdapterAction>, String> {
        let event = input
            .event_name
            .clone()
            .or_else(|| payload_str(&input.payload, &["event"]).map(String::from))
            .ok_or_else(|| "missing event name (use --event or payload.event)".to_string())?;
        let agent_key = payload_str(&input.payload, &["agent_key"]).map(String::from);
        let cwd = payload_str(&input.payload, &["cwd"])
            .map(std::path::PathBuf::from)
            .or_else(|| input.cwd.clone());
        let session = input
            .session
            .clone()
            .or_else(|| payload_str(&input.payload, &["session_id", "session"]).map(String::from));
        let field = |k: &str| payload_str(&input.payload, &[k]).map(String::from);
        let objective = input.objective.clone().or_else(|| field("objective"));
        let action = match event.as_str() {
            "session.start" => AdapterAction::Start {
                agent_key,
                cwd,
                objective,
                step: field("step").or_else(|| field("current_step")),
                session,
            },
            "session.update" => AdapterAction::Update {
                agent_key,
                cwd,
                session,
                objective,
                step: field("step").or_else(|| field("current_step")),
                summary: field("summary").or_else(|| field("latest_summary")),
            },
            "session.block" => AdapterAction::Block {
                agent_key,
                cwd,
                session,
                reason: field("reason").unwrap_or_else(|| "blocked".to_string()),
            },
            "session.finish" | "session.complete" | "session.completed" => AdapterAction::Finish {
                agent_key,
                cwd,
                session,
                summary: field("summary").or_else(|| field("latest_summary")),
            },
            "heartbeat" => AdapterAction::Heartbeat {
                agent_key,
                cwd,
                session,
            },
            other => return Err(format!("unknown generic event '{other}'")),
        };
        Ok(vec![action])
    }
}
