//! AI progress summaries: built on the device from local session state, sent
//! to the user's configured model provider with the user's own API key, then
//! uploaded as a `summary.generated` event.
//!
//! Privacy boundaries: the API key never leaves this device (except to the
//! provider); the prompt contains only scrubbed, relative metadata (objective,
//! step, branch, changed file names, test outcome) — never file contents or
//! diffs; the generated text is scrubbed again and length-limited before it
//! enters the outbox.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use mypulse_protocol::events::{
    ActivityEvent, EventBody, EventSource, SummaryGeneratedPayload, SummaryScope,
};
use mypulse_protocol::EventContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{restrict_file, AiConfig, AppPaths, AGENT_VERSION};
use crate::privacy;
use crate::runtime::WorkspaceRuntime;
use crate::storage::Store;

/// Environment variable naming the AI API key (takes precedence over the
/// stored key; useful for CI and tests).
pub const AI_KEY_ENV: &str = "MYPULSE_AI_API_KEY";

/// Maximum number of relative changed-file paths included in the prompt.
const MAX_PROMPT_FILES: usize = 30;
/// Maximum characters of free-form text taken from each session field.
const MAX_FIELD_CHARS: usize = 500;

// ---------------------------------------------------------------------------
// API key storage (0600 file in the MyPulse home; never in config.toml)
// ---------------------------------------------------------------------------

fn ai_key_file(home: &AppPaths) -> PathBuf {
    home.home.join("ai_credentials.json")
}

fn read_key_map(home: &AppPaths) -> Result<HashMap<String, String>> {
    match std::fs::read_to_string(ai_key_file(home)) {
        Ok(raw) => serde_json::from_str(&raw).context("ai_credentials.json is malformed"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(e) => Err(anyhow!("read ai_credentials.json: {e}")),
    }
}

fn write_key_map(home: &AppPaths, map: &HashMap<String, String>) -> Result<()> {
    home.ensure_home()?;
    let path = ai_key_file(home);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(map)?)?;
    restrict_file(&tmp)?;
    std::fs::rename(&tmp, &path)?;
    restrict_file(&path)?;
    Ok(())
}

/// Store an API key for a provider (`anthropic` / `openai`).
pub fn save_api_key(home: &AppPaths, provider: &str, key: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty() {
        bail!("API key is empty");
    }
    let provider = normalize_provider(provider)?;
    let mut map = read_key_map(home)?;
    map.insert(provider, key.to_string());
    write_key_map(home, &map)
}

/// Remove a stored API key. Returns true when one was present.
pub fn remove_api_key(home: &AppPaths, provider: &str) -> Result<bool> {
    let provider = normalize_provider(provider)?;
    let mut map = read_key_map(home)?;
    let removed = map.remove(&provider).is_some();
    if removed {
        write_key_map(home, &map)?;
    }
    Ok(removed)
}

/// Load the API key for a provider: `MYPULSE_AI_API_KEY` first, then the
/// stored 0600 file.
pub fn load_api_key(home: &AppPaths, provider: &str) -> Result<Option<String>> {
    if let Ok(v) = std::env::var(AI_KEY_ENV) {
        let v = v.trim();
        if !v.is_empty() {
            return Ok(Some(v.to_string()));
        }
    }
    let provider = normalize_provider(provider)?;
    Ok(read_key_map(home)?.get(&provider).cloned())
}

/// Where the key for a provider comes from: `env`, `file` or `none`.
pub fn api_key_source(home: &AppPaths, provider: &str) -> &'static str {
    if std::env::var(AI_KEY_ENV)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
    {
        return "env";
    }
    match normalize_provider(provider)
        .ok()
        .and_then(|p| read_key_map(home).ok().and_then(|m| m.get(&p).cloned()))
    {
        Some(_) => "file",
        None => "none",
    }
}

fn normalize_provider(provider: &str) -> Result<String> {
    let p = provider.trim().to_ascii_lowercase();
    match p.as_str() {
        "anthropic" | "openai" => Ok(p),
        other => bail!("unsupported AI provider '{other}' (use 'anthropic' or 'openai')"),
    }
}

// ---------------------------------------------------------------------------
// Input collection (local session + workspace state only)
// ---------------------------------------------------------------------------

/// Privacy-filtered facts about one work session used to build the prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummaryInput {
    pub scope: SummaryScope,
    pub repository_id: Option<String>,
    pub repository_name: Option<String>,
    pub workspace_id: Option<String>,
    pub session_id: Option<String>,
    pub objective: Option<String>,
    pub current_step: Option<String>,
    pub latest_summary: Option<String>,
    pub status: String,
    pub blockers: Vec<String>,
    pub branch: Option<String>,
    pub changed_files: Vec<String>,
    pub has_uncommitted_changes: bool,
    pub test_summary: Option<String>,
    pub period_start: DateTime<Utc>,
    pub period_end: DateTime<Utc>,
}

fn clean_text(value: &str) -> String {
    privacy::scrub_text(value.trim(), MAX_FIELD_CHARS)
}

fn clean_file_path(path: &str) -> Option<String> {
    let p = path.trim();
    if p.is_empty() || p.starts_with('/') || p.contains(':') || p.contains('\\') {
        return None;
    }
    privacy::scrub_text(p, 200).into()
}

/// Build the summary input for a session (`None` = the most recent session).
pub fn build_session_input(store: &Store, session_id: Option<&str>) -> Result<SummaryInput> {
    let session = match session_id {
        Some(id) => store
            .get_session(id)?
            .ok_or_else(|| anyhow!("session '{id}' not found"))?,
        None => store
            .list_sessions(true)?
            .into_iter()
            .next()
            .ok_or_else(|| {
                anyhow!("no work session found; start one with `mypulse session start`")
            })?,
    };
    let workspace = session
        .workspace_id
        .as_deref()
        .and_then(|id| store.get_workspace(id).ok().flatten());
    let repo_id = session
        .repository_id
        .clone()
        .or_else(|| workspace.as_ref().map(|w| w.repository_id.clone()));
    let repo = repo_id.as_deref().and_then(|rid| {
        store
            .list_repositories(true)
            .ok()?
            .into_iter()
            .find(|r| r.repository_id == rid)
    });

    let mut changed_files: Vec<String> = Vec::new();
    if let Some(ws) = &workspace {
        for f in &ws.state.changed_files {
            if changed_files.len() >= MAX_PROMPT_FILES {
                break;
            }
            if let Some(clean) = clean_file_path(f) {
                changed_files.push(clean);
            }
        }
    }
    let test_summary = session.test_status.as_ref().map(|t| {
        let mut parts = vec![format!("{:?}", t.outcome).to_ascii_lowercase()];
        if let Some(p) = t.passed {
            parts.push(format!("{p} passed"));
        }
        if let Some(f) = t.failed {
            parts.push(format!("{f} failed"));
        }
        if let Some(s) = t.skipped {
            parts.push(format!("{s} skipped"));
        }
        if let Some(extra) = &t.summary {
            parts.push(clean_text(extra));
        }
        privacy::scrub_text(&parts.join(", "), MAX_FIELD_CHARS)
    });

    Ok(SummaryInput {
        scope: SummaryScope::Session,
        repository_id: repo_id,
        repository_name: repo.map(|r| r.name),
        workspace_id: session.workspace_id.clone(),
        session_id: Some(session.session_id.clone()),
        objective: session.objective.as_deref().map(clean_text),
        current_step: session.current_step.as_deref().map(clean_text),
        latest_summary: session.latest_summary.as_deref().map(clean_text),
        status: format!("{:?}", session.status).to_ascii_lowercase(),
        blockers: session
            .blockers
            .iter()
            .map(|b| clean_text(b))
            .filter(|b| !b.is_empty())
            .collect(),
        branch: workspace
            .as_ref()
            .and_then(|w| w.state.branch.as_deref())
            .map(clean_text),
        changed_files,
        has_uncommitted_changes: workspace
            .as_ref()
            .map(|w| w.state.has_uncommitted_changes())
            .unwrap_or(false),
        test_summary,
        period_start: session.started_at,
        period_end: session.updated_at,
    })
}

// ---------------------------------------------------------------------------
// Prompt construction
// ---------------------------------------------------------------------------

const SYSTEM_PROMPT: &str = "You write short progress summaries of a developer's work for their teammates. \
Use only the facts provided below. Do not invent details, do not quote file contents, and do not include secrets. \
Reply with 2-4 plain sentences, no markdown and no bullet points, in the same language as the session objective when one is present.";

/// Build `(system, user)` prompts from a summary input. Free-form fields are
/// scrubbed here as well (defense in depth), so a prompt can never carry
/// secret-like tokens, emails or absolute paths.
pub fn build_prompt(input: &SummaryInput) -> (String, String) {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("Scope: {}", input.scope.as_str()));
    if let Some(name) = &input.repository_name {
        lines.push(format!("Repository: {}", clean_text(name)));
    }
    if let Some(branch) = &input.branch {
        lines.push(format!("Branch: {}", clean_text(branch)));
    }
    lines.push(format!("Session status: {}", input.status));
    lines.push(format!(
        "Session objective: {}",
        input
            .objective
            .as_deref()
            .map(clean_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "not reported".to_string())
    ));
    if let Some(step) = input
        .current_step
        .as_deref()
        .map(clean_text)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("Current step: {step}"));
    }
    if let Some(summary) = input
        .latest_summary
        .as_deref()
        .map(clean_text)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("Latest reported summary: {summary}"));
    }
    let blockers: Vec<String> = input
        .blockers
        .iter()
        .map(|b| clean_text(b))
        .filter(|b| !b.is_empty())
        .collect();
    if !blockers.is_empty() {
        lines.push(format!("Blockers: {}", blockers.join("; ")));
    }
    let files: Vec<String> = input
        .changed_files
        .iter()
        .filter_map(|f| clean_file_path(f))
        .collect();
    if files.is_empty() {
        lines.push("Changed files: none reported".to_string());
    } else {
        lines.push(format!(
            "Changed files (relative paths): {}",
            files.join(", ")
        ));
    }
    lines.push(format!(
        "Uncommitted changes: {}",
        if input.has_uncommitted_changes {
            "yes"
        } else {
            "no"
        }
    ));
    if let Some(test) = input
        .test_summary
        .as_deref()
        .map(clean_text)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("Tests: {test}"));
    }
    lines.push(format!(
        "Work period: {} to {}",
        input.period_start.to_rfc3339(),
        input.period_end.to_rfc3339()
    ));
    (SYSTEM_PROMPT.to_string(), lines.join("\n"))
}

// ---------------------------------------------------------------------------
// Provider calls (user's own API key)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratedSummary {
    pub provider: String,
    pub model: String,
    pub text: String,
}

/// Call the configured provider and return the scrubbed, length-limited text.
pub async fn generate(
    cfg: &AiConfig,
    api_key: &str,
    input: &SummaryInput,
) -> Result<GeneratedSummary> {
    let provider = normalize_provider(&cfg.provider)?;
    let model = cfg.resolved_model();
    let (system, user_text) = build_prompt(input);
    let raw = match provider.as_str() {
        "anthropic" => call_anthropic(cfg, api_key, &model, &system, &user_text).await?,
        "openai" => call_openai(cfg, api_key, &model, &system, &user_text).await?,
        _ => unreachable!("provider validated above"),
    };
    let cleaned = privacy::scrub_text(raw.trim(), cfg.max_summary_chars.max(50));
    if cleaned.trim().is_empty() {
        bail!("AI provider returned an empty summary");
    }
    Ok(GeneratedSummary {
        provider,
        model,
        text: cleaned,
    })
}

async fn call_anthropic(
    cfg: &AiConfig,
    api_key: &str,
    model: &str,
    system: &str,
    user: &str,
) -> Result<String> {
    use anthropic::types::beta::messages::{
        BetaEffortLevel, BetaFallbacksParam, BetaMessageParam, BetaOutputConfig, BetaStopReason,
        MessageCreateParams,
    };
    use anthropic::types::messages::Model;

    let mut builder = anthropic::Client::builder()
        .api_key(api_key.to_string())
        .max_retries(1);
    if let Some(base) = cfg
        .api_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        builder = builder.base_url(base.to_string());
    }
    let client = builder
        .build()
        .map_err(|e| anyhow!("Claude client setup failed: {e}"))?;
    let params = MessageCreateParams::new(Model::from(model), [BetaMessageParam::user(user)], 1024)
        .system(system)
        .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::Low))
        .add_beta("server-side-fallback-2026-07-01")
        .fallbacks(BetaFallbacksParam::Default);
    let message = client
        .beta()
        .messages()
        .create(params)
        .await
        .map_err(|e| anyhow!("Claude request failed: {e}"))?;
    if matches!(message.stop_reason, Some(BetaStopReason::Refusal)) {
        bail!("Claude declined to summarize this request");
    }
    Ok(message.text())
}

async fn call_openai(
    cfg: &AiConfig,
    api_key: &str,
    model: &str,
    system: &str,
    user: &str,
) -> Result<String> {
    let base = cfg
        .api_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://api.openai.com/v1")
        .trim_end_matches('/')
        .to_string();
    let url = format!("{base}/chat/completions");
    let client = reqwest::Client::builder()
        .user_agent(format!("mypulse/{AGENT_VERSION}"))
        .timeout(Duration::from_secs(60))
        .build()
        .context("build HTTP client")?;
    let resp = client
        .post(&url)
        .bearer_auth(api_key)
        .json(&serde_json::json!({
            "model": model,
            "max_tokens": 512,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user}
            ]
        }))
        .send()
        .await
        .map_err(|e| anyhow!("AI request failed: {e}"))?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        let message = body
            .pointer("/error/message")
            .and_then(|v| v.as_str())
            .unwrap_or("request failed");
        bail!("AI provider returned HTTP {}: {message}", status.as_u16());
    }
    Ok(body
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string())
}

// ---------------------------------------------------------------------------
// End-to-end: generate and enqueue a `summary.generated` event
// ---------------------------------------------------------------------------

/// Generate a summary for a session and enqueue it into the local outbox.
/// Returns the queued event (respecting privacy/pause/private-repo rules).
pub async fn generate_and_emit(
    rt: &WorkspaceRuntime,
    home: &AppPaths,
    session_id: Option<&str>,
    scope: SummaryScope,
) -> Result<ActivityEvent> {
    let cfg = &rt.config.ai;
    let api_key = load_api_key(home, &cfg.provider)?.ok_or_else(|| {
        anyhow!("AI API key not configured; run `mypulse ai set-key` or set {AI_KEY_ENV}")
    })?;
    let mut input = build_session_input(&rt.store, session_id)?;
    input.scope = scope;
    let generated = generate(cfg, &api_key, &input).await?;
    let payload = SummaryGeneratedPayload {
        summary_id: Uuid::now_v7(),
        scope,
        provider: generated.provider,
        model: generated.model,
        text: generated.text,
        period_start: input.period_start,
        period_end: input.period_end,
        source_event_ids: Vec::new(),
    };
    let ctx = EventContext {
        repository_id: input.repository_id.clone(),
        local_repository_id: None,
        workspace_id: input.workspace_id.clone(),
        session_id: input.session_id.clone(),
    };
    rt.emit(
        EventSource::AiSummary,
        ctx,
        EventBody::SummaryGenerated(payload),
    )?
    .ok_or_else(|| anyhow!("summary was not queued (daemon paused or repository is private)"))
}
