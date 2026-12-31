//! Privacy filter applied centrally before any event is persisted to the
//! outbox. Raw source code, diffs, absolute paths, credentials and secret-like
//! tokens never reach the wire.

use mypulse_protocol::{
    ActivityEvent, EventBody, GitWorkspaceChangedPayload, SessionPayload, TestCompletedPayload,
    TestStartedPayload,
};

use crate::config::PrivacyConfig;

/// Redacts secret-like substrings from free-form semantic text and truncates
/// it to a bounded length.
pub fn scrub_text(input: &str, max_chars: usize) -> String {
    let text = input.trim();
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len().min(max_chars + 32));
    let mut redact_next = false;
    for token in text.split_whitespace() {
        let mut piece = token.to_string();
        let lower = piece.to_ascii_lowercase();
        // URL with embedded credentials.
        if let Some(scheme) = piece.find("://") {
            let rest = &piece[scheme + 3..];
            if let Some(at) = rest.find('@') {
                if !rest[..at].contains('/') {
                    piece = format!("{}://<credentials>@{}", &piece[..scheme], &rest[at + 1..]);
                }
            }
        }
        // Known token prefixes and key=value assignments.
        let secret_prefixes = [
            "sk-",
            "sk_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "glpat-",
            "xoxb-",
            "xoxp-",
            "AKIA",
            "ASIA",
            "eyJ",
            "Bearer",
        ];
        let looks_secret = secret_prefixes.iter().any(|p| piece.starts_with(p))
            || piece.starts_with("-----BEGIN")
            || piece.starts_with("password=")
            || piece.starts_with("passwd=")
            || piece.starts_with("token=")
            || piece.starts_with("secret=")
            || piece.starts_with("api_key=")
            || piece.starts_with("apikey=")
            || piece.starts_with("authorization=");
        if looks_secret || lower.contains("://<credentials>@") {
            piece = "[redacted]".to_string();
        } else if let Some(eq) = piece.find('=') {
            let key = piece[..eq].to_ascii_lowercase();
            if key.contains("token")
                || key.contains("secret")
                || key.contains("password")
                || key.contains("api_key")
                || key.contains("apikey")
                || key.contains("passwd")
            {
                piece = format!("{}=[redacted]", &piece[..eq]);
            }
        } else if piece.contains('@')
            && !piece.starts_with('@')
            && piece.contains('.')
            && !piece.contains('/')
        {
            // Email address.
            piece = "[email]".to_string();
        }
        if redact_next {
            piece = "[redacted]".to_string();
            redact_next = false;
        }
        if piece == "[redacted]" && token.eq_ignore_ascii_case("-----BEGIN") {
            redact_next = true;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&piece);
        if out.chars().count() >= max_chars {
            break;
        }
    }
    // Collapse absolute paths that survived inside free text.
    let redacted = redact_absolute_paths(&out);
    truncate_chars(&redacted, max_chars)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Replace strings that look like absolute filesystem paths with `<path>`.
pub fn redact_absolute_paths(text: &str) -> String {
    text.split_whitespace()
        .map(|tok| {
            let trimmed = tok.trim_start_matches(['(', '[', '"', '\'', '`']);
            let prefix = &tok[..tok.len() - trimmed.len()];
            let suffix = trimmed
                .find([')', ']', '"', '\'', '`', ',', ';'])
                .map(|i| &trimmed[i..])
                .unwrap_or("");
            let core = &trimmed[..trimmed.len() - suffix.len()];
            let is_abs = (core.starts_with('/')
                && core.len() > 1
                && core[1..].chars().next().map(|c| c != '/').unwrap_or(false)
                && core.contains('/'))
                || core.starts_with("~/")
                || (core.len() > 3
                    && core.as_bytes()[0].is_ascii_alphabetic()
                    && core.as_bytes()[1] == b':'
                    && (core.as_bytes()[2] == b'\\' || core.as_bytes()[2] == b'/'));
            if is_abs {
                format!("{prefix}<path>{suffix}")
            } else {
                tok.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Validate and normalize a relative changed-file path. Returns `None` for
/// absolute paths, parent escapes and empty strings.
pub fn safe_relative_path(path: &str) -> Option<String> {
    let p = path.trim().replace('\\', "/");
    if p.is_empty() || p.starts_with('/') || p.starts_with('~') {
        return None;
    }
    if p.len() > 2 && p.as_bytes()[1] == b':' {
        return None;
    }
    let mut parts = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => continue,
            ".." => return None,
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Applies the configured privacy policy to an event body in place.
/// Returns `false` when the event must not be emitted at all (e.g. semantic
/// text when sharing is disabled).
pub fn filter_body(body: &mut EventBody, privacy: &PrivacyConfig) -> bool {
    let max_chars = privacy.max_summary_chars;
    match body {
        EventBody::GitWorkspaceChanged(p) => {
            let payload: &mut GitWorkspaceChangedPayload = p;
            payload.changed_files = filter_paths(&payload.changed_files, privacy);
            if let Some(text) = &payload.branch {
                if text.len() > 256 || text.contains(char::is_whitespace) {
                    payload.branch = Some(scrub_text(text, 200));
                }
            }
            true
        }
        EventBody::WorktreeStateChanged(p) => {
            p.changed_files = filter_paths(&p.changed_files, privacy);
            true
        }
        EventBody::SessionStarted(p)
        | EventBody::SessionUpdated(p)
        | EventBody::SessionCompleted(p)
        | EventBody::SessionBlocked(p) => filter_session(p, privacy, max_chars),
        EventBody::TestStarted(p) => filter_test_started(p, privacy),
        EventBody::TestCompleted(p) => filter_test_completed(p, privacy, max_chars),
        EventBody::DeviceStateSnapshot(p) => {
            for ws in &mut p.workspaces {
                ws.changed_files = filter_paths(&ws.changed_files, privacy);
            }
            for s in &mut p.sessions {
                let mut temp = SessionPayload {
                    source: s.source,
                    objective: s.objective.take(),
                    current_step: s.current_step.take(),
                    status: Some(s.status),
                    latest_summary: s.latest_summary.take(),
                    blockers: if s.blockers.is_empty() {
                        None
                    } else {
                        Some(std::mem::take(&mut s.blockers))
                    },
                    related_issue: s.related_issue.take(),
                    related_pr: s.related_pr.take(),
                    coding: s.coding.take(),
                    updated_at: Some(s.updated_at),
                    ended_at: s.ended_at,
                };
                let keep = filter_session(&mut temp, privacy, max_chars);
                if keep {
                    s.objective = temp.objective;
                    s.current_step = temp.current_step;
                    s.latest_summary = temp.latest_summary;
                    s.blockers = temp.blockers.unwrap_or_default();
                    s.related_issue = temp.related_issue;
                    s.related_pr = temp.related_pr;
                    s.coding = temp.coding;
                } else {
                    s.objective = None;
                    s.current_step = None;
                    s.latest_summary = None;
                    s.blockers = Vec::new();
                    s.related_issue = None;
                    s.related_pr = None;
                    s.coding = None;
                }
            }
            true
        }
        _ => true,
    }
}

fn filter_paths(paths: &[String], privacy: &PrivacyConfig) -> Vec<String> {
    if !privacy.share_file_paths {
        return Vec::new();
    }
    let mut out: Vec<String> = paths
        .iter()
        .filter_map(|p| safe_relative_path(p))
        .take(privacy.max_changed_files)
        .collect();
    out.sort();
    out.dedup();
    out
}

fn filter_session(p: &mut SessionPayload, privacy: &PrivacyConfig, max_chars: usize) -> bool {
    if privacy.share_objectives {
        if let Some(text) = p.objective.take() {
            let clean = scrub_text(&text, max_chars);
            p.objective = if clean.is_empty() { None } else { Some(clean) };
        }
    } else {
        p.objective = None;
    }
    if privacy.share_summaries {
        p.current_step = p
            .current_step
            .take()
            .map(|t| scrub_text(&t, max_chars))
            .filter(|t| !t.is_empty());
        p.latest_summary = p
            .latest_summary
            .take()
            .map(|t| scrub_text(&t, max_chars))
            .filter(|t| !t.is_empty());
        if let Some(blockers) = p.blockers.take() {
            p.blockers = Some(
                blockers
                    .iter()
                    .filter_map(|b| {
                        let c = scrub_text(b, max_chars);
                        if c.is_empty() {
                            None
                        } else {
                            Some(c)
                        }
                    })
                    .take(5)
                    .collect(),
            );
        }
    } else {
        p.current_step = None;
        p.latest_summary = None;
        p.blockers = None;
    }
    // Issue/PR references are identifiers like "#123" or "owner/repo#123".
    let clean_ref = |v: Option<String>| -> Option<String> {
        v.map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.len() <= 80 && !s.contains(char::is_whitespace))
    };
    p.related_issue = clean_ref(p.related_issue.take());
    p.related_pr = clean_ref(p.related_pr.take());
    // Coding-activity metadata is structural only. Free-form summary text is
    // scrubbed and follows the `share_summaries` switch.
    if let Some(c) = p.coding.as_mut() {
        let clean_token = |v: Option<String>, max_len: usize| -> Option<String> {
            v.map(|s| s.trim().to_string()).filter(|s| {
                !s.is_empty()
                    && s.len() <= max_len
                    && s.chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':'))
            })
        };
        c.native_session_id = clean_token(c.native_session_id.take(), 128);
        c.state_reason = clean_token(c.state_reason.take(), 64);
        c.activity_source = clean_token(c.activity_source.take(), 64);
        c.tool_version = clean_token(c.tool_version.take(), 40);
        if privacy.share_summaries {
            c.activity_summary = c
                .activity_summary
                .take()
                .map(|t| scrub_text(&t, max_chars.min(240)))
                .filter(|t| !t.is_empty());
        } else {
            c.activity_summary = None;
        }
    }
    // An update that carries no semantic information at all is still useful as
    // a lifecycle signal only if it sets a status; otherwise skip it.
    p.status.is_some()
        || p.objective.is_some()
        || p.current_step.is_some()
        || p.latest_summary.is_some()
        || p.blockers.as_ref().map(|b| !b.is_empty()).unwrap_or(false)
        || p.related_issue.is_some()
        || p.related_pr.is_some()
        || p.coding.is_some()
        || p.ended_at.is_some()
}

fn filter_test_started(p: &mut TestStartedPayload, privacy: &PrivacyConfig) -> bool {
    let clean = |v: Option<String>| -> Option<String> {
        v.map(|s| scrub_text(&s, 120)).filter(|s| !s.is_empty())
    };
    p.framework = clean(p.framework.take());
    if privacy.share_summaries {
        p.target = clean(p.target.take());
    } else {
        p.target = None;
    }
    true
}

fn filter_test_completed(
    p: &mut TestCompletedPayload,
    privacy: &PrivacyConfig,
    max_chars: usize,
) -> bool {
    let clean = |v: Option<String>| -> Option<String> {
        v.map(|s| scrub_text(&s, 120)).filter(|s| !s.is_empty())
    };
    p.framework = clean(p.framework.take());
    if privacy.share_summaries {
        p.target = clean(p.target.take());
        p.summary = p
            .summary
            .take()
            .map(|s| scrub_text(&s, max_chars))
            .filter(|s| !s.is_empty());
    } else {
        p.target = None;
        p.summary = None;
    }
    true
}

/// Convenience wrapper: apply privacy filter to a fully-built event.
pub fn filter_event(event: &mut ActivityEvent, privacy: &PrivacyConfig) -> bool {
    let source = event.body.clone();
    let keep = filter_body(&mut event.body, privacy);
    if !keep {
        event.body = source;
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use mypulse_protocol::events::*;
    use mypulse_protocol::EventSource;

    #[test]
    fn scrubs_tokens_emails_and_absolute_paths() {
        let raw = "Fix login using ghp_abc123secret at /Users/alice/repo/src/auth.rs and ping alice@example.com token=supersecret";
        let out = scrub_text(raw, 500);
        assert!(!out.contains("ghp_abc123secret"));
        assert!(!out.contains("alice@example.com"));
        assert!(!out.contains("supersecret"));
        assert!(!out.contains("/Users/alice"));
        assert!(out.contains("<path>/auth.rs") || out.contains("<path>"));
        assert!(out.contains("[redacted]"));
    }

    #[test]
    fn redacts_url_credentials() {
        let out = scrub_text("see https://user:hunter2@github.com/o/r", 500);
        assert!(!out.contains("hunter2"));
        assert!(out.contains("<credentials>"));
    }

    #[test]
    fn truncates_long_text() {
        let out = scrub_text(&"a".repeat(1000), 50);
        assert!(out.chars().count() <= 50);
    }

    #[test]
    fn relative_path_validation() {
        assert_eq!(
            safe_relative_path("src/lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        assert_eq!(
            safe_relative_path("./src//lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        assert_eq!(safe_relative_path("/etc/passwd"), None);
        assert_eq!(safe_relative_path("../secrets.txt"), None);
        assert_eq!(safe_relative_path("a/../../b"), None);
        assert_eq!(safe_relative_path("C:\\Users\\x"), None);
        assert_eq!(safe_relative_path("~/.ssh/id_rsa"), None);
    }

    #[test]
    fn file_paths_and_summaries_follow_switches() {
        let privacy = PrivacyConfig {
            share_file_paths: false,
            share_objectives: false,
            share_summaries: false,
            ..Default::default()
        };
        let mut body = EventBody::GitWorkspaceChanged(GitWorkspaceChangedPayload {
            branch: Some("main".into()),
            detached: false,
            modified_files: 1,
            staged_files: 0,
            untracked_files: 0,
            added_lines: 3,
            deleted_lines: 1,
            has_uncommitted_changes: true,
            changed_files: vec!["src/lib.rs".into(), "/abs/path".into()],
            last_activity_at: None,
        });
        assert!(filter_body(&mut body, &privacy));
        if let EventBody::GitWorkspaceChanged(p) = body {
            assert!(p.changed_files.is_empty());
            assert_eq!(p.modified_files, 1);
        } else {
            panic!();
        }

        let mut session = EventBody::SessionStarted(SessionPayload {
            source: EventSource::ClaudeCode,
            objective: Some("Implement auth with token=abc".into()),
            current_step: Some("write tests".into()),
            status: Some(SessionStatus::Active),
            latest_summary: None,
            blockers: None,
            related_issue: Some("#12".into()),
            related_pr: None,
            coding: None,
            updated_at: None,
            ended_at: None,
        });
        assert!(filter_body(&mut session, &privacy));
        if let EventBody::SessionStarted(p) = session {
            assert!(p.objective.is_none());
            assert!(p.current_step.is_none());
            assert_eq!(p.related_issue.as_deref(), Some("#12"));
            assert_eq!(p.status, Some(SessionStatus::Active));
        } else {
            panic!();
        }
    }

    #[test]
    fn coding_metadata_is_scrubbed_and_metadata_only() {
        use mypulse_protocol::models::*;
        let privacy = PrivacyConfig::default();
        let mut body = EventBody::SessionUpdated(SessionPayload {
            source: EventSource::ClaudeCode,
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Active),
            latest_summary: None,
            blockers: None,
            related_issue: None,
            related_pr: None,
            coding: Some(CodingSessionMeta {
                tool: CodingTool::ClaudeCode,
                native_session_id: Some("cc-123".into()),
                activity_state: Some(CodingActivityState::Active),
                state_evidence: Some(StateEvidence::Observed),
                state_reason: Some("hook_prompt_submitted".into()),
                confidence: Some(Confidence::High),
                activity_source: Some("claude-code.hooks".into()),
                tool_version: Some("2.1.358".into()),
                is_worktree: Some(true),
                recent_files_changed: Some(2),
                activity_summary: Some(
                    "Fix ghp_abc123secret in /Users/alice/private/repo for alice@example.com"
                        .into(),
                ),
                last_activity_at: None,
            }),
            updated_at: None,
            ended_at: None,
        });
        assert!(filter_body(&mut body, &privacy));
        let EventBody::SessionUpdated(p) = body else {
            panic!()
        };
        let c = p.coding.expect("coding meta kept");
        let summary = c.activity_summary.unwrap();
        assert!(!summary.contains("ghp_abc123secret"));
        assert!(!summary.contains("/Users/alice"));
        assert!(!summary.contains("alice@example.com"));
        assert_eq!(c.tool, CodingTool::ClaudeCode);
        assert_eq!(c.activity_state, Some(CodingActivityState::Active));
        assert_eq!(c.recent_files_changed, Some(2));

        // Unsafe token fields are dropped rather than uploaded.
        let strict = PrivacyConfig {
            share_summaries: false,
            ..Default::default()
        };
        let mut body = EventBody::SessionUpdated(SessionPayload {
            source: EventSource::Codex,
            objective: None,
            current_step: None,
            status: Some(SessionStatus::Active),
            latest_summary: None,
            blockers: None,
            related_issue: None,
            related_pr: None,
            coding: Some(CodingSessionMeta {
                tool: CodingTool::Codex,
                native_session_id: Some("has space".into()),
                activity_state: Some(CodingActivityState::Idle),
                state_evidence: Some(StateEvidence::Inferred),
                state_reason: Some("bad reason; rm -rf".into()),
                confidence: Some(Confidence::Low),
                activity_source: Some("codex.rollout-metadata".into()),
                tool_version: None,
                is_worktree: Some(false),
                recent_files_changed: None,
                activity_summary: Some("should be removed when summaries disabled".into()),
                last_activity_at: None,
            }),
            updated_at: None,
            ended_at: None,
        });
        assert!(filter_body(&mut body, &strict));
        let EventBody::SessionUpdated(p) = body else {
            panic!()
        };
        let c = p.coding.expect("coding meta kept");
        assert!(c.native_session_id.is_none());
        assert!(c.state_reason.is_none());
        assert!(
            c.activity_summary.is_none(),
            "summary gated by share_summaries"
        );
        assert_eq!(c.activity_state, Some(CodingActivityState::Idle));
        assert_eq!(c.state_evidence, Some(StateEvidence::Inferred));
    }

    #[test]
    fn filters_unsafe_paths_even_when_enabled() {
        let privacy = PrivacyConfig::default();
        let mut body = EventBody::GitWorkspaceChanged(GitWorkspaceChangedPayload {
            branch: None,
            detached: true,
            modified_files: 2,
            staged_files: 0,
            untracked_files: 0,
            added_lines: 0,
            deleted_lines: 0,
            has_uncommitted_changes: true,
            changed_files: vec![
                "/Users/x/secret.rs".into(),
                "src/ok.rs".into(),
                "b/ok2.rs".into(),
            ],
            last_activity_at: None,
        });
        filter_body(&mut body, &privacy);
        if let EventBody::GitWorkspaceChanged(p) = body {
            assert_eq!(p.changed_files, vec!["b/ok2.rs", "src/ok.rs"]);
        }
    }
}
