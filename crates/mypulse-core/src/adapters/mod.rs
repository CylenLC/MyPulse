//! Agent adapters translate harness-specific hooks into unified session
//! commands. Each harness is different; adapters never assume a shared format
//! and never forward prompt text, tool calls or assistant messages.

use std::path::PathBuf;

use mypulse_protocol::events::EventSource;
use serde_json::Value;

use crate::runtime::WorkspaceRuntime;
use crate::session::{self, BlockRequest, FinishRequest, StartRequest, UpdateRequest};

pub mod claude_code;
pub mod codex;
pub mod generic;

#[derive(Debug, Clone, Default)]
pub struct AdapterInput {
    /// Event name supplied on the command line (e.g. by a hook wrapper).
    pub event_name: Option<String>,
    /// Raw JSON payload from the harness (hook stdin or notify argument).
    pub payload: Value,
    /// Working directory fallback (usually the CLI's cwd).
    pub cwd: Option<PathBuf>,
    /// Optional semantic objective supplied explicitly by the user/config.
    pub objective: Option<String>,
    /// Optional explicit MyPulse session id.
    pub session: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AdapterAction {
    Start {
        agent_key: Option<String>,
        cwd: Option<PathBuf>,
        objective: Option<String>,
        step: Option<String>,
        session: Option<String>,
    },
    Update {
        agent_key: Option<String>,
        cwd: Option<PathBuf>,
        session: Option<String>,
        objective: Option<String>,
        step: Option<String>,
        summary: Option<String>,
    },
    Block {
        agent_key: Option<String>,
        cwd: Option<PathBuf>,
        session: Option<String>,
        reason: String,
    },
    Finish {
        agent_key: Option<String>,
        cwd: Option<PathBuf>,
        session: Option<String>,
        summary: Option<String>,
    },
    Heartbeat {
        agent_key: Option<String>,
        cwd: Option<PathBuf>,
        session: Option<String>,
    },
}

pub trait AgentAdapter: Send + Sync {
    fn name(&self) -> &'static str;
    fn source(&self) -> EventSource;
    fn translate(&self, input: &AdapterInput) -> std::result::Result<Vec<AdapterAction>, String>;
}

pub fn adapter_for(name: &str) -> Option<Box<dyn AgentAdapter>> {
    match name {
        "claude-code" | "claude" => Some(Box::new(claude_code::ClaudeCodeAdapter)),
        "codex" => Some(Box::new(codex::CodexAdapter)),
        "generic" | "ipc" => Some(Box::new(generic::GenericAdapter)),
        _ => None,
    }
}

pub fn adapter_names() -> &'static [&'static str] {
    &["claude-code", "codex", "generic"]
}

pub(crate) fn payload_str<'a>(payload: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(v) = payload.get(*key).and_then(|v| v.as_str()) {
            if !v.trim().is_empty() {
                return Some(v);
            }
        }
    }
    None
}

fn clean_text(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Translate and execute an adapter invocation against the session manager.
pub async fn run_adapter(
    rt: &WorkspaceRuntime,
    adapter_name: &str,
    input: AdapterInput,
) -> std::result::Result<Vec<Value>, String> {
    // Claude Code and Codex hooks feed the coding-activity aggregator, which
    // records observed state + metadata and correlates the native session with
    // a Git worktree. Unknown/legacy events remain no-ops.
    if matches!(adapter_name, "claude-code" | "claude" | "codex") {
        return crate::coding::handle_hook(rt, adapter_name, &input).await;
    }
    let adapter = adapter_for(adapter_name).ok_or_else(|| {
        format!(
            "unknown adapter '{adapter_name}' (expected one of {:?})",
            adapter_names()
        )
    })?;
    let actions = adapter.translate(&input)?;
    let source = adapter.source();
    let mut results = Vec::new();
    for action in actions {
        let outcome = match action {
            AdapterAction::Start {
                agent_key,
                cwd,
                objective,
                step,
                session,
            } => {
                session::start(
                    rt,
                    StartRequest {
                        objective: clean_text(objective.or_else(|| input.objective.clone())),
                        current_step: clean_text(step),
                        source: Some(source),
                        agent_key,
                        session_id: session.or_else(|| input.session.clone()),
                        cwd: cwd.or_else(|| input.cwd.clone()),
                        workspace_id: None,
                        related_issue: None,
                        related_pr: None,
                    },
                )
                .await
            }
            AdapterAction::Update {
                agent_key,
                cwd,
                session,
                objective,
                step,
                summary,
            } => {
                let resolved = resolve_adapter_session(
                    rt,
                    session.or_else(|| input.session.clone()),
                    agent_key.clone(),
                );
                match resolved {
                    Some(id) => {
                        session::update(
                            rt,
                            UpdateRequest {
                                session: Some(id),
                                agent_key,
                                cwd: cwd.or_else(|| input.cwd.clone()),
                                objective: clean_text(objective),
                                current_step: clean_text(step),
                                latest_summary: clean_text(summary),
                                related_issue: None,
                                related_pr: None,
                            },
                        )
                        .await
                    }
                    None => continue,
                }
            }
            AdapterAction::Block {
                agent_key,
                cwd,
                session,
                reason,
            } => {
                let resolved = resolve_adapter_session(
                    rt,
                    session.or_else(|| input.session.clone()),
                    agent_key.clone(),
                );
                match resolved {
                    Some(id) => {
                        session::block(
                            rt,
                            BlockRequest {
                                session: Some(id),
                                agent_key,
                                cwd: cwd.or_else(|| input.cwd.clone()),
                                reason,
                            },
                        )
                        .await
                    }
                    None => continue,
                }
            }
            AdapterAction::Finish {
                agent_key,
                cwd,
                session,
                summary,
            } => {
                let resolved = resolve_adapter_session(
                    rt,
                    session.or_else(|| input.session.clone()),
                    agent_key.clone(),
                );
                match resolved {
                    Some(id) => {
                        session::finish(
                            rt,
                            FinishRequest {
                                session: Some(id),
                                agent_key,
                                cwd: cwd.or_else(|| input.cwd.clone()),
                                summary: clean_text(summary),
                            },
                        )
                        .await
                    }
                    None => continue,
                }
            }
            AdapterAction::Heartbeat {
                agent_key, session, ..
            } => {
                let _ = session::heartbeat(
                    rt,
                    session.or_else(|| input.session.clone()).as_deref(),
                    agent_key.as_deref(),
                );
                continue;
            }
        };
        match outcome {
            Ok(o) => results.push(o.to_json()),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(results)
}

fn resolve_adapter_session(
    rt: &WorkspaceRuntime,
    session: Option<String>,
    agent_key: Option<String>,
) -> Option<String> {
    if session.is_some() {
        return session;
    }
    if let Some(key) = agent_key {
        if let Ok(Some(s)) = rt.store.find_open_session_by_agent_key(&key) {
            return Some(s.session_id);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_adapter_maps_lifecycle_without_prompt_text() {
        let adapter = claude_code::ClaudeCodeAdapter;
        let input = AdapterInput {
            payload: json!({
                "hook_event_name": "SessionStart",
                "session_id": "abc-123",
                "cwd": "/tmp/project",
                "prompt": "secret prompt text"
            }),
            ..Default::default()
        };
        let actions = adapter.translate(&input).unwrap();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            AdapterAction::Start {
                agent_key,
                objective,
                cwd,
                ..
            } => {
                assert_eq!(agent_key.as_deref(), Some("claude-code:abc-123"));
                assert!(objective.is_none());
                assert_eq!(cwd.as_deref(), Some(std::path::Path::new("/tmp/project")));
            }
            other => panic!("unexpected {other:?}"),
        }
        // Prompt text must never leak into any action.
        let debug = format!("{actions:?}");
        assert!(!debug.contains("secret prompt"));

        let prompt_event = AdapterInput {
            payload: json!({"hook_event_name": "UserPromptSubmit", "session_id": "abc-123", "prompt": "do not upload"}),
            ..Default::default()
        };
        assert_eq!(prompt_event.payload["prompt"], "do not upload");
        let actions = adapter.translate(&prompt_event).unwrap();
        assert_eq!(
            actions,
            vec![AdapterAction::Heartbeat {
                agent_key: Some("claude-code:abc-123".into()),
                cwd: None,
                session: None
            }]
        );

        let end = AdapterInput {
            payload: json!({"hook_event_name": "SessionEnd", "session_id": "abc-123", "reason": "exit"}),
            ..Default::default()
        };
        match &adapter.translate(&end).unwrap()[0] {
            AdapterAction::Finish { agent_key, .. } => {
                assert_eq!(agent_key.as_deref(), Some("claude-code:abc-123"))
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn codex_adapter_handles_notify_payload_without_messages() {
        let adapter = codex::CodexAdapter;
        let input = AdapterInput {
            payload: json!({
                "type": "agent-turn-complete",
                "thread-id": "t-42",
                "turn-id": "turn-1",
                "cwd": "/tmp/codex-proj",
                "input-messages": ["secret user prompt"],
                "last-assistant-message": "secret assistant answer"
            }),
            objective: Some("Implement parser".into()),
            ..Default::default()
        };
        let actions = adapter.translate(&input).unwrap();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            AdapterAction::Start {
                agent_key,
                cwd,
                objective,
                ..
            } => {
                assert_eq!(agent_key.as_deref(), Some("codex:t-42"));
                assert_eq!(
                    cwd.as_deref(),
                    Some(std::path::Path::new("/tmp/codex-proj"))
                );
                assert_eq!(objective.as_deref(), Some("Implement parser"));
            }
            other => panic!("unexpected {other:?}"),
        }
        let debug = format!("{actions:?}");
        assert!(!debug.contains("secret"));
    }

    #[test]
    fn generic_adapter_maps_all_session_events() {
        let adapter = generic::GenericAdapter;
        let mk = |ev: &str| AdapterInput {
            payload: json!({"event": ev, "session_id": "s-1", "objective": "Build", "step": "Step 1", "reason": "waiting", "summary": "done"}),
            ..Default::default()
        };
        assert!(matches!(
            &adapter.translate(&mk("session.start")).unwrap()[0],
            AdapterAction::Start { .. }
        ));
        assert!(matches!(
            &adapter.translate(&mk("session.update")).unwrap()[0],
            AdapterAction::Update { .. }
        ));
        assert!(matches!(
            &adapter.translate(&mk("session.block")).unwrap()[0],
            AdapterAction::Block { .. }
        ));
        assert!(matches!(
            &adapter.translate(&mk("session.finish")).unwrap()[0],
            AdapterAction::Finish { .. }
        ));
        assert!(matches!(
            &adapter.translate(&mk("heartbeat")).unwrap()[0],
            AdapterAction::Heartbeat { .. }
        ));
        assert!(adapter.translate(&mk("nope")).is_err());
    }

    #[test]
    fn unknown_adapter_is_rejected() {
        assert!(adapter_for("mystery").is_none());
    }
}
