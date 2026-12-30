//! GitHub integration: webhook signature verification, delivery de-duplication,
//! event mapping (push, pull_request, issues, pull_request_review, check_run,
//! workflow_run) and an optional low-frequency REST compensation poller.

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use mypulse_protocol::api::StreamUpdate;
use mypulse_protocol::remote::normalize_remote_url;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::Sha256;

use crate::auth::constant_time_eq;
use crate::error::ApiError;
use crate::projection::{fmt_ts, parse_ts};

type HmacSha256 = Hmac<Sha256>;

/// Verify an `X-Hub-Signature-256: sha256=<hex>` header.
pub fn verify_signature(secret: &str, body: &[u8], header: &str) -> bool {
    let Some(sig_hex) = header.trim().strip_prefix("sha256=") else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    let expected = hex::encode(mac.finalize().into_bytes());
    constant_time_eq(&expected, &sig_hex.to_ascii_lowercase())
}

pub fn repo_identifier_from_full_name(
    full_name: &str,
) -> Option<(String, String, String, String, String)> {
    let url = format!("https://github.com/{full_name}.git");
    let c = normalize_remote_url(&url)?;
    let id = c.repository_id();
    Some((id, c.canonical, c.host, c.owner, c.name))
}

pub struct WebhookOutcome {
    pub duplicate: bool,
    pub handled: bool,
    pub update: Option<StreamUpdate>,
}

fn gh_str<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for p in path {
        cur = cur.get(*p)?;
    }
    cur.as_str().filter(|s| !s.is_empty())
}

fn parse_gh_time(s: Option<&str>) -> Option<DateTime<Utc>> {
    s.and_then(|s| {
        DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.with_timezone(&Utc))
    })
}

#[allow(clippy::too_many_arguments)]
fn ensure_github_repository(
    conn: &Connection,
    repo_id: &str,
    canonical: &str,
    host: &str,
    owner: &str,
    name: &str,
    occurred: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<(), rusqlite::Error> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT repository_id FROM repositories WHERE repository_id=?1",
            params![repo_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        conn.execute(
            "INSERT INTO repositories(repository_id, name, canonical_remote, host, owner, has_remote, first_seen_at, updated_at)
             VALUES(?1,?2,?3,?4,?5,1,?6,?7)",
            params![repo_id, name, canonical, host, owner, fmt_ts(occurred), fmt_ts(now)],
        )?;
    } else {
        conn.execute(
            "UPDATE repositories SET updated_at=?1 WHERE repository_id=?2",
            params![fmt_ts(now), repo_id],
        )?;
    }
    Ok(())
}

fn member_for_github_login(conn: &Connection, login: Option<&str>) -> Option<String> {
    let login = login?.trim().trim_start_matches('@').to_ascii_lowercase();
    conn.query_row(
        "SELECT id FROM members WHERE lower(github_login)=?1",
        params![login],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
}

fn upsert_pull(
    conn: &Connection,
    repo_id: &str,
    pr: &Value,
    state_override: Option<&str>,
    updated_override: Option<DateTime<Utc>>,
) -> Option<(i64, String)> {
    let number = pr.get("number")?.as_i64()?;
    let title = pr
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let merged = pr.get("merged").and_then(|v| v.as_bool()).unwrap_or(false)
        || state_override == Some("merged");
    let state = match state_override {
        Some("merged") => "closed".to_string(),
        Some(s) => s.to_string(),
        None => pr
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or("open")
            .to_string(),
    };
    let draft = pr.get("draft").and_then(|v| v.as_bool()).unwrap_or(false);
    let head_ref = gh_str(pr, &["head", "ref"]).map(String::from);
    let base_ref = gh_str(pr, &["base", "ref"]).map(String::from);
    let url = pr
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(String::from);
    let author = gh_str(pr, &["user", "login"]).map(String::from);
    let updated = updated_override
        .or_else(|| parse_gh_time(pr.get("updated_at").and_then(|v| v.as_str())))
        .or_else(|| parse_gh_time(pr.get("closed_at").and_then(|v| v.as_str())))
        .unwrap_or_else(Utc::now);
    conn.execute(
        "INSERT INTO github_pulls(repository_id, number, title, state, draft, head_ref, base_ref, merged, url, author_login, updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(repository_id, number) DO UPDATE SET title=excluded.title, state=excluded.state, draft=excluded.draft,
            head_ref=excluded.head_ref, base_ref=excluded.base_ref, merged=excluded.merged, url=excluded.url,
            author_login=excluded.author_login, updated_at=excluded.updated_at",
        params![repo_id, number, title, state, draft as i64, head_ref, base_ref, merged as i64, url, author, fmt_ts(updated)],
    )
    .ok()?;
    Some((number, title))
}

fn upsert_issue(
    conn: &Connection,
    repo_id: &str,
    issue: &Value,
    updated_override: Option<DateTime<Utc>>,
) -> Option<(i64, String)> {
    if issue.get("pull_request").is_some() {
        return None;
    }
    let number = issue.get("number")?.as_i64()?;
    let title = issue
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let state = issue
        .get("state")
        .and_then(|v| v.as_str())
        .unwrap_or("open")
        .to_string();
    let url = issue
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(String::from);
    let author = gh_str(issue, &["user", "login"]).map(String::from);
    let updated = updated_override
        .or_else(|| parse_gh_time(issue.get("updated_at").and_then(|v| v.as_str())))
        .unwrap_or_else(Utc::now);
    conn.execute(
        "INSERT INTO github_issues(repository_id, number, title, state, url, author_login, updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(repository_id, number) DO UPDATE SET title=excluded.title, state=excluded.state, url=excluded.url, author_login=excluded.author_login, updated_at=excluded.updated_at",
        params![repo_id, number, title, state, url, author, fmt_ts(updated)],
    )
    .ok()?;
    Some((number, title))
}

fn upsert_ci(
    conn: &Connection,
    repo_id: &str,
    status: &str,
    conclusion: Option<&str>,
    name: Option<&str>,
    url: Option<&str>,
    updated: DateTime<Utc>,
) {
    let existing: Option<String> = conn
        .query_row(
            "SELECT updated_at FROM github_ci WHERE repository_id=?1",
            params![repo_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    if let Some(existing) = existing {
        if let Some(existing_ts) = parse_ts(&existing) {
            if existing_ts > updated {
                return;
            }
        }
    }
    let _ = conn.execute(
        "INSERT INTO github_ci(repository_id, status, conclusion, name, url, updated_at) VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(repository_id) DO UPDATE SET status=excluded.status, conclusion=excluded.conclusion, name=excluded.name, url=excluded.url, updated_at=excluded.updated_at",
        params![repo_id, status, conclusion, name, url, fmt_ts(updated)],
    );
}

struct GhContext {
    repo_id: String,
    now: DateTime<Utc>,
}

type GhActivitySummary = (
    &'static str,
    String,
    Value,
    Option<DateTime<Utc>>,
    Option<String>,
);

#[allow(clippy::too_many_arguments)]
fn handle_event(
    conn: &Connection,
    ctx: &GhContext,
    event: &str,
    payload: &Value,
) -> Result<Option<GhActivitySummary>, rusqlite::Error> {
    let now = ctx.now;
    match event {
        "ping" => Ok(None),
        "push" => {
            let branch = gh_str(payload, &["ref"])
                .map(|r| r.strip_prefix("refs/heads/").unwrap_or(r).to_string());
            let count = payload
                .get("commits")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            // A branch delete has no commits; still report when commits exist or after is set.
            let after = gh_str(payload, &["after"]).unwrap_or("0000000");
            let summary = if count > 0 {
                format!(
                    "Pushed {count} commit{} to {}",
                    if count == 1 { "" } else { "s" },
                    branch.clone().unwrap_or_else(|| "a branch".into())
                )
            } else if after.chars().all(|c| c == '0') {
                format!("Deleted branch {}", branch.clone().unwrap_or_default())
            } else {
                format!(
                    "Pushed to {}",
                    branch.clone().unwrap_or_else(|| "a branch".into())
                )
            };
            let occurred = payload
                .get("commits")
                .and_then(|c| c.as_array())
                .and_then(|a| a.last())
                .and_then(|c| parse_gh_time(c.get("timestamp").and_then(|v| v.as_str())))
                .or_else(|| {
                    parse_gh_time(
                        payload
                            .get("repository")
                            .and_then(|r| r.get("pushed_at"))
                            .and_then(|v| v.as_str()),
                    )
                })
                .unwrap_or(now);
            let member = member_for_github_login(conn, gh_str(payload, &["sender", "login"]));
            Ok(Some((
                "push",
                summary,
                json!({"ref": payload.get("ref"), "branch": branch, "commits": count, "before": payload.get("before"), "after": payload.get("after"), "pusher": gh_str(payload, &["sender", "login"])}),
                Some(occurred),
                member,
            )))
        }
        "pull_request" => {
            let action = gh_str(payload, &["action"]).unwrap_or("");
            let pr = match payload.get("pull_request") {
                Some(p) => p,
                None => return Ok(None),
            };
            let merged = pr.get("merged").and_then(|v| v.as_bool()).unwrap_or(false);
            let state_override = if merged { Some("merged") } else { None };
            let updated = parse_gh_time(pr.get("updated_at").and_then(|v| v.as_str()));
            let Some((number, title)) =
                upsert_pull(conn, &ctx.repo_id, pr, state_override, updated)
            else {
                return Ok(None);
            };
            let summary = match action {
                "opened" => Some(format!("Opened PR #{number}: {title}")),
                "reopened" => Some(format!("Reopened PR #{number}: {title}")),
                "ready_for_review" => Some(format!("PR #{number} ready for review: {title}")),
                "closed" if merged => Some(format!("Merged PR #{number}: {title}")),
                "closed" => Some(format!("Closed PR #{number}: {title}")),
                _ => None,
            };
            let Some(summary) = summary else {
                return Ok(None);
            };
            let member = member_for_github_login(conn, gh_str(pr, &["user", "login"]))
                .or_else(|| member_for_github_login(conn, gh_str(payload, &["sender", "login"])));
            Ok(Some((
                "pull_request",
                summary,
                json!({"number": number, "title": title, "action": action, "merged": merged, "head_ref": gh_str(pr, &["head", "ref"]), "base_ref": gh_str(pr, &["base", "ref"]), "url": gh_str(pr, &["html_url"])}),
                parse_gh_time(pr.get("merged_at").and_then(|v| v.as_str())).or(updated),
                member,
            )))
        }
        "issues" => {
            let action = gh_str(payload, &["action"]).unwrap_or("");
            let issue = match payload.get("issue") {
                Some(i) => i,
                None => return Ok(None),
            };
            let updated = parse_gh_time(issue.get("updated_at").and_then(|v| v.as_str()));
            let Some((number, title)) = upsert_issue(conn, &ctx.repo_id, issue, updated) else {
                return Ok(None);
            };
            let summary = match action {
                "opened" => Some(format!("Opened issue #{number}: {title}")),
                "closed" => Some(format!("Closed issue #{number}: {title}")),
                "reopened" => Some(format!("Reopened issue #{number}: {title}")),
                _ => None,
            };
            let Some(summary) = summary else {
                return Ok(None);
            };
            let member = member_for_github_login(conn, gh_str(issue, &["user", "login"]))
                .or_else(|| member_for_github_login(conn, gh_str(payload, &["sender", "login"])));
            Ok(Some((
                "issues",
                summary,
                json!({"number": number, "title": title, "action": action, "url": gh_str(issue, &["html_url"])}),
                updated.or(Some(now)),
                member,
            )))
        }
        "pull_request_review" => {
            let action = gh_str(payload, &["action"]).unwrap_or("");
            if action != "submitted" {
                return Ok(None);
            }
            let review = match payload.get("review") {
                Some(r) => r,
                None => return Ok(None),
            };
            let pr_number = payload
                .get("pull_request")
                .and_then(|p| p.get("number"))
                .and_then(|n| n.as_i64())
                .unwrap_or(0);
            let pr_title = gh_str(payload, &["pull_request", "title"]).unwrap_or("");
            let state = gh_str(review, &["state"])
                .unwrap_or("commented")
                .to_ascii_lowercase();
            let reviewer = gh_str(review, &["user", "login"]);
            let member = member_for_github_login(conn, reviewer);
            Ok(Some((
                "pull_request_review",
                format!("Reviewed PR #{pr_number} ({state})"),
                json!({"number": pr_number, "title": pr_title, "state": state, "reviewer": reviewer, "url": gh_str(review, &["html_url"])}),
                parse_gh_time(review.get("submitted_at").and_then(|v| v.as_str())).or(Some(now)),
                member,
            )))
        }
        "check_run" => {
            let run = match payload.get("check_run") {
                Some(r) => r,
                None => return Ok(None),
            };
            let status = gh_str(run, &["status"]).unwrap_or("queued");
            let conclusion = gh_str(run, &["conclusion"]);
            let name = gh_str(run, &["name"]);
            let url = gh_str(run, &["html_url"]).or_else(|| gh_str(run, &["details_url"]));
            let updated = parse_gh_time(run.get("completed_at").and_then(|v| v.as_str()))
                .or_else(|| parse_gh_time(run.get("started_at").and_then(|v| v.as_str())))
                .unwrap_or(now);
            upsert_ci(conn, &ctx.repo_id, status, conclusion, name, url, updated);
            Ok(None)
        }
        "workflow_run" => {
            let run = match payload.get("workflow_run") {
                Some(r) => r,
                None => return Ok(None),
            };
            let status = gh_str(run, &["status"]).unwrap_or("queued");
            let conclusion = gh_str(run, &["conclusion"]);
            let name = gh_str(run, &["name"]);
            let url = gh_str(run, &["html_url"]);
            let updated = parse_gh_time(run.get("updated_at").and_then(|v| v.as_str()))
                .or_else(|| parse_gh_time(run.get("run_started_at").and_then(|v| v.as_str())))
                .unwrap_or(now);
            upsert_ci(conn, &ctx.repo_id, status, conclusion, name, url, updated);
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Process one GitHub webhook delivery. Deduplicates by `X-GitHub-Delivery`.
pub fn handle_webhook(
    conn: &mut Connection,
    delivery_id: Option<&str>,
    event: &str,
    payload: &Value,
) -> Result<WebhookOutcome, ApiError> {
    let now = Utc::now();
    let tx = conn.transaction()?;
    if let Some(did) = delivery_id {
        let exists: Option<String> = tx
            .query_row(
                "SELECT delivery_id FROM github_deliveries WHERE delivery_id=?1",
                params![did],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Ok(WebhookOutcome {
                duplicate: true,
                handled: false,
                update: None,
            });
        }
        tx.execute(
            "INSERT INTO github_deliveries(delivery_id, event, received_at) VALUES(?1,?2,?3)",
            params![did, event, fmt_ts(now)],
        )?;
    }
    let Some(full_name) = gh_str(payload, &["repository", "full_name"]) else {
        tx.commit()?;
        return Ok(WebhookOutcome {
            duplicate: false,
            handled: false,
            update: None,
        });
    };
    let Some((repo_id, canonical, host, owner, name)) = repo_identifier_from_full_name(full_name)
    else {
        tx.commit()?;
        return Ok(WebhookOutcome {
            duplicate: false,
            handled: false,
            update: None,
        });
    };
    ensure_github_repository(&tx, &repo_id, &canonical, &host, &owner, &name, now, now)?;
    let ctx = GhContext {
        repo_id: repo_id.clone(),
        now,
    };
    let activity = handle_event(&tx, &ctx, event, payload)?;
    let event_type = format!("github.{event}");
    let (update, _) = {
        // record_github_change opens its own transaction; use a savepoint-free
        // path by committing first is unsafe. Instead perform stream/activity
        // writes directly here inside this transaction.
        let mut activity_item = None;
        if let Some((kind, summary, detail, occurred_at, member_id)) = activity {
            let occurred = occurred_at.unwrap_or(now);
            activity_item = Some(crate::projection::record_activity(
                &tx,
                &crate::projection::ActivityDraft {
                    kind,
                    summary,
                    detail,
                },
                None,
                member_id.as_deref(),
                Some(&repo_id),
                None,
                None,
                &event_type,
                Some("github"),
                occurred,
                now,
            )?);
        }
        let update = crate::projection::record_stream(
            &tx,
            None,
            Some(&repo_id),
            StreamUpdate {
                cursor: 0,
                kind: "github".to_string(),
                event_type: event_type.clone(),
                repository_id: Some(repo_id.clone()),
                workspace_id: None,
                session_id: None,
                member_id: activity_item.as_ref().and_then(|a| a.member_id.clone()),
                activity: activity_item,
            },
            now,
        )?;
        (update, ())
    };
    tx.commit()?;
    Ok(WebhookOutcome {
        duplicate: false,
        handled: true,
        update: Some(update),
    })
}

// ---------------------------------------------------------------------------
// Low-frequency GitHub REST compensation poller
// ---------------------------------------------------------------------------

/// Fetch open PRs/issues and the latest workflow run for one repository.
async fn fetch_github_bundle(
    client: &reqwest::Client,
    token: &str,
    full_name: &str,
) -> Result<(Value, Value, Value), String> {
    let base = format!("https://api.github.com/repos/{full_name}");
    let mut out = Vec::new();
    for url in [
        format!("{base}/pulls?state=open&per_page=100"),
        format!("{base}/issues?state=open&per_page=100"),
        format!("{base}/actions/runs?per_page=1"),
    ] {
        let resp = client
            .get(&url)
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "mypulse-server/0.1.0")
            .send()
            .await
            .map_err(|e| format!("github request failed: {}", e.without_url()))?
            .error_for_status()
            .map_err(|e| format!("github error: {}", e.without_url()))?;
        let value: Value = resp
            .json()
            .await
            .map_err(|e| format!("github parse: {e}"))?;
        out.push(value);
    }
    let ci = out.pop().unwrap_or(Value::Null);
    let issues = out.pop().unwrap_or(Value::Null);
    let pulls = out.pop().unwrap_or(Value::Null);
    Ok((pulls, issues, ci))
}

/// Merge a fetched GitHub bundle into the projection (blocking).
fn apply_poll_bundle(
    db: &crate::db::Db,
    full_name: &str,
    pulls: Value,
    issues: Value,
    ci: Value,
) -> Vec<StreamUpdate> {
    let Some((repo_id, canonical, host, owner, name)) = repo_identifier_from_full_name(full_name)
    else {
        return Vec::new();
    };
    let now = Utc::now();
    let mut conn = db.lock();
    let Ok(tx) = conn.transaction() else {
        return Vec::new();
    };
    if ensure_github_repository(&tx, &repo_id, &canonical, &host, &owner, &name, now, now).is_err()
    {
        return Vec::new();
    }
    if let Some(arr) = pulls.as_array() {
        for pr in arr {
            upsert_pull(&tx, &repo_id, pr, None, None);
        }
    }
    if let Some(arr) = issues.as_array() {
        for issue in arr {
            upsert_issue(&tx, &repo_id, issue, None);
        }
    }
    if let Some(run) = ci
        .get("workflow_runs")
        .and_then(|r| r.as_array())
        .and_then(|a| a.first())
    {
        let status = run
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let conclusion = run.get("conclusion").and_then(|v| v.as_str());
        let run_name = run.get("name").and_then(|v| v.as_str());
        let url = run.get("html_url").and_then(|v| v.as_str());
        let updated = parse_gh_time(run.get("updated_at").and_then(|v| v.as_str())).unwrap_or(now);
        upsert_ci(&tx, &repo_id, status, conclusion, run_name, url, updated);
    }
    let update = crate::projection::record_stream(
        &tx,
        None,
        Some(&repo_id),
        StreamUpdate {
            cursor: 0,
            kind: "github".to_string(),
            event_type: "github.poll".to_string(),
            repository_id: Some(repo_id.clone()),
            workspace_id: None,
            session_id: None,
            member_id: None,
            activity: None,
        },
        now,
    );
    match update {
        Ok(u) => {
            if tx.commit().is_ok() {
                vec![u]
            } else {
                Vec::new()
            }
        }
        Err(_) => Vec::new(),
    }
}

/// Spawn the periodic GitHub compensation poller when configured.
pub fn spawn_poller(
    config: crate::config::ServerConfig,
    db: std::sync::Arc<crate::db::Db>,
    hub: crate::stream::Hub,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let (Some(token), true) = (config.github_token.clone(), !config.github_repos.is_empty()) else {
        return;
    };
    let interval = std::time::Duration::from_secs(config.github_poll_seconds.max(30));
    tokio::spawn(async move {
        let Ok(client) = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
        else {
            return;
        };
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    for repo in &config.github_repos {
                        match fetch_github_bundle(&client, &token, repo).await {
                            Ok((pulls, issues, ci)) => {
                                let db = db.clone();
                                let repo = repo.clone();
                                let updates = tokio::task::spawn_blocking(move || apply_poll_bundle(&db, &repo, pulls, issues, ci))
                                    .await
                                    .unwrap_or_default();
                                for u in updates {
                                    hub.publish(u);
                                }
                            }
                            Err(e) => tracing::warn!(repository = %repo, "github poll failed: {e}"),
                        }
                    }
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() { break; }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_verification() {
        let secret = "s3cret";
        let body = br#"{"zen":"keep it logically awesome"}"#;
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        let sig = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        assert!(verify_signature(secret, body, &sig));
        assert!(!verify_signature("other", body, &sig));
        assert!(!verify_signature(secret, b"tampered", &sig));
        assert!(!verify_signature(secret, body, "sha1=deadbeef"));
    }

    #[test]
    fn repo_identifier_matches_client_normalization() {
        let (id, canonical, _, _, name) = repo_identifier_from_full_name("Acme/Alpha").unwrap();
        let client =
            mypulse_protocol::normalize_remote_url("git@github.com:acme/alpha.git").unwrap();
        assert_eq!(id, client.repository_id());
        assert_eq!(canonical, "github.com/acme/alpha");
        assert_eq!(name, "alpha");
    }
}
