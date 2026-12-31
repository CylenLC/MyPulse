//! Unified Sync Engine: one loop drains the shared SQLite outbox with
//! at-least-once delivery, exponential backoff with jitter, full state
//! snapshots, heartbeats and offline recovery.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use mypulse_protocol::api::{EventBatchRequest, EventBatchResponse, IngestStatus, SnapshotRequest};
use mypulse_protocol::events::*;
use mypulse_protocol::SCHEMA_VERSION;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::auth::{self, Credentials};
use crate::config::AppPaths;
use crate::runtime::WorkspaceRuntime;
use crate::storage::fmt_ts;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatus {
    pub state: String,
    pub authenticated: bool,
    pub server_url: String,
    pub member: Option<String>,
    pub device_id: String,
    pub pending_events: u64,
    pub oldest_pending_at: Option<DateTime<Utc>>,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub ack_sequence: u64,
    pub events_sent: u64,
    pub bytes_sent: u64,
    pub rejected_events: u64,
    pub expired_dropped: u64,
    pub capacity_dropped: u64,
    pub offline_timeout_seconds: u64,
}

/// Compute the current sync status view from persisted state + credentials.
pub fn sync_status(rt: &WorkspaceRuntime, home: &AppPaths) -> SyncStatus {
    let snap = rt.store.sync_snapshot();
    let stats = rt.store.outbox_stats().unwrap_or_default();
    let creds = auth::load_credentials(home).unwrap_or(None);
    let authenticated = creds.is_some();
    let mut state = snap.state.clone();
    if !authenticated {
        state = "unauthenticated".to_string();
    } else if rt.is_paused() {
        state = "paused".to_string();
    } else if state == "unauthenticated" || state == "idle" || state.is_empty() {
        state = "idle".to_string();
    }
    let server_url = creds
        .as_ref()
        .map(|c| c.server_url.clone())
        .unwrap_or_else(|| rt.config.server.url.clone());
    SyncStatus {
        state,
        authenticated,
        server_url,
        member: creds.as_ref().map(|c| c.member.name.clone()),
        device_id: rt.device_id.to_string(),
        pending_events: stats.pending,
        oldest_pending_at: stats.oldest_pending_at,
        last_sync_at: snap.last_sync_at,
        last_attempt_at: snap.last_attempt_at,
        last_error: snap.last_error,
        next_retry_at: snap
            .last_attempt_at
            .map(|at| at + chrono::Duration::milliseconds(snap.next_backoff_ms as i64)),
        ack_sequence: snap.ack_sequence,
        events_sent: snap.events_sent,
        bytes_sent: snap.bytes_sent,
        rejected_events: stats.rejected,
        expired_dropped: stats.expired_dropped,
        capacity_dropped: stats.capacity_dropped,
        offline_timeout_seconds: rt.config.sync.offline_timeout_seconds,
    }
}

fn jittered(base_ms: u64, max_ms: u64) -> (u64, u64) {
    let capped = base_ms.min(max_ms).max(1);
    // 0.75x .. 1.25x uniform via UUID v4 random bytes.
    let bytes = uuid::Uuid::new_v4();
    let b = bytes.as_bytes();
    let rand = u16::from_le_bytes([b[0], b[1]]) as u64;
    let factor_permille = 750 + (rand % 501); // 750..1250
    let wait = (capped.saturating_mul(factor_permille) / 1000).max(1);
    (capped, wait)
}

enum SendOutcome {
    Ok,
    Unauthorized,
    Retry { error: String, permanent: bool },
}

struct Engine {
    rt: Arc<WorkspaceRuntime>,
    home: AppPaths,
    client: reqwest::Client,
    creds: Option<Credentials>,
    needs_snapshot: bool,
    next_attempt: Option<Instant>,
    last_heartbeat: Option<Instant>,
    last_prune: Option<Instant>,
    backoff_ms: u64,
    auth_backoff_until: Option<Instant>,
}

impl Engine {
    fn record_success(&mut self, events: u64, bytes: u64, ack_sequence: u64) {
        let now = Utc::now();
        let _ = self.rt.store.sync_set("last_sync_at", &fmt_ts(now));
        let _ = self.rt.store.sync_set("last_attempt_at", &fmt_ts(now));
        let _ = self.rt.store.sync_set("last_error", "");
        let _ = self.rt.store.sync_set("state", "ok");
        let _ = self.rt.store.sync_set("next_backoff_ms", "0");
        let _ = self
            .rt
            .store
            .sync_set("ack_sequence", &ack_sequence.to_string());
        let snap = self.rt.store.sync_snapshot();
        let _ = self
            .rt
            .store
            .sync_set("events_sent", &(snap.events_sent + events).to_string());
        let _ = self
            .rt
            .store
            .sync_set("bytes_sent", &(snap.bytes_sent + bytes).to_string());
        self.backoff_ms = 0;
        self.next_attempt = None;
    }

    fn record_failure(&mut self, error: String, unauthorized: bool) {
        let now = Utc::now();
        let _ = self.rt.store.sync_set("last_attempt_at", &fmt_ts(now));
        let _ = self.rt.store.sync_set("last_error", &error);
        if unauthorized {
            let _ = self.rt.store.sync_set("state", "unauthorized");
            let _ = self.rt.store.sync_set("next_backoff_ms", "0");
            self.next_attempt = None;
            self.auth_backoff_until = Some(Instant::now() + Duration::from_secs(30));
            self.backoff_ms = 0;
            return;
        }
        let snap = self.rt.store.sync_snapshot();
        let offline_timeout =
            chrono::Duration::seconds(self.rt.config.sync.offline_timeout_seconds as i64);
        let offline = match snap.last_sync_at {
            Some(at) => now - at > offline_timeout,
            None => true,
        };
        let _ = self
            .rt
            .store
            .sync_set("state", if offline { "offline" } else { "backoff" });
        let cfg = &self.rt.config.sync;
        let base = if self.backoff_ms == 0 {
            cfg.backoff_base_ms
        } else {
            self.backoff_ms.saturating_mul(2).min(cfg.backoff_max_ms)
        };
        let (capped, wait) = jittered(base, cfg.backoff_max_ms);
        self.backoff_ms = capped;
        let _ = self.rt.store.sync_set("next_backoff_ms", &wait.to_string());
        self.next_attempt = Some(Instant::now() + Duration::from_millis(wait));
    }

    fn reload_credentials(&mut self) {
        let loaded = auth::load_credentials(&self.home).unwrap_or(None);
        let had = self.creds.is_some();
        let changed = match (&self.creds, &loaded) {
            (Some(a), Some(b)) => {
                a.device_id != b.device_id
                    || a.access_token != b.access_token
                    || a.server_url != b.server_url
            }
            (None, None) => false,
            _ => true,
        };
        self.creds = loaded;
        if changed || !had {
            self.needs_snapshot = self.creds.is_some();
            self.backoff_ms = 0;
            self.next_attempt = None;
            self.auth_backoff_until = None;
        }
    }

    fn heartbeat_due(&self) -> bool {
        match self.last_heartbeat {
            None => true,
            Some(at) => {
                at.elapsed() >= Duration::from_secs(self.rt.config.sync.heartbeat_seconds.max(1))
            }
        }
    }

    fn emit_heartbeat(&mut self) {
        let pending = self.rt.store.pending_count().unwrap_or(0);
        let body = EventBody::DeviceHeartbeat(DeviceHeartbeatPayload {
            agent_version: crate::config::AGENT_VERSION.to_string(),
            paused: self.rt.is_paused(),
            pending_events: pending,
            online_since: self.rt.online_since,
            generation: Some(self.rt.presence_generation),
            heartbeat_interval_seconds: Some(self.rt.config.sync.heartbeat_seconds.max(1)),
        });
        let _ = self
            .rt
            .emit(EventSource::Daemon, EventContext::default(), body);
        self.last_heartbeat = Some(Instant::now());
    }

    fn prune_if_due(&mut self) {
        let due = match self.last_prune {
            None => true,
            Some(at) => at.elapsed() >= Duration::from_secs(300),
        };
        if due {
            let _ = self.rt.store.prune_outbox(
                self.rt.config.sync.offline_retention_days,
                self.rt.config.sync.max_outbox_events,
            );
            self.last_prune = Some(Instant::now());
        }
    }

    async fn send_snapshot(&mut self, creds: &Credentials) -> SendOutcome {
        let snapshot = match self.rt.build_snapshot() {
            Ok(s) => s,
            Err(e) => {
                self.needs_snapshot = false;
                return SendOutcome::Retry {
                    error: format!("build snapshot failed: {e}"),
                    permanent: true,
                };
            }
        };
        let body = SnapshotRequest {
            schema_version: SCHEMA_VERSION,
            snapshot,
        };
        let payload = match serde_json::to_vec(&body) {
            Ok(p) => p,
            Err(e) => {
                self.needs_snapshot = false;
                return SendOutcome::Retry {
                    error: format!("serialize snapshot failed: {e}"),
                    permanent: true,
                };
            }
        };
        let bytes = payload.len() as u64;
        let url = auth::endpoint(&creds.server_url, "/api/v1/mypulse/snapshots");
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&creds.access_token)
            .header("content-type", "application/json")
            .body(payload)
            .send()
            .await;
        match resp {
            Ok(r) if r.status().is_success() => {
                self.record_success(0, bytes, self.rt.store.sync_snapshot().ack_sequence);
                self.needs_snapshot = false;
                info!("device state snapshot accepted by server");
                SendOutcome::Ok
            }
            Ok(r)
                if r.status() == StatusCode::UNAUTHORIZED
                    || r.status() == StatusCode::FORBIDDEN =>
            {
                SendOutcome::Unauthorized
            }
            Ok(r) if r.status().is_client_error() => SendOutcome::Retry {
                error: format!("snapshot rejected: HTTP {}", r.status().as_u16()),
                permanent: true,
            },
            Ok(r) => SendOutcome::Retry {
                error: format!("snapshot failed: HTTP {}", r.status().as_u16()),
                permanent: false,
            },
            Err(e) => SendOutcome::Retry {
                error: format!("network error: {}", classify_reqwest(e)),
                permanent: false,
            },
        }
    }

    async fn send_batch(&mut self, creds: &Credentials) -> SendOutcome {
        let limit = self.rt.config.sync.max_batch_size.max(1);
        let rows = match self.rt.store.pending_batch(limit) {
            Ok(r) => r,
            Err(e) => {
                return SendOutcome::Retry {
                    error: format!("read outbox failed: {e}"),
                    permanent: false,
                }
            }
        };
        if rows.is_empty() {
            return SendOutcome::Ok;
        }
        let mut events = Vec::with_capacity(rows.len());
        let mut ids = Vec::with_capacity(rows.len());
        for row in &rows {
            match serde_json::from_str::<ActivityEvent>(&row.event_json) {
                Ok(ev) => {
                    ids.push(row.event_id.clone());
                    events.push(ev);
                }
                Err(e) => {
                    let _ = self.rt.store.mark_rejected(
                        std::slice::from_ref(&row.event_id),
                        &format!("unserializable outbox row: {e}"),
                    );
                }
            }
        }
        if events.is_empty() {
            return SendOutcome::Ok;
        }
        let payload = match serde_json::to_vec(&EventBatchRequest { events }) {
            Ok(p) => p,
            Err(e) => {
                let _ = self
                    .rt
                    .store
                    .mark_rejected(&ids, &format!("serialize batch failed: {e}"));
                return SendOutcome::Ok;
            }
        };
        let bytes = payload.len() as u64;
        let url = auth::endpoint(&creds.server_url, "/api/v1/mypulse/events/batch");
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&creds.access_token)
            .header("content-type", "application/json")
            .body(payload)
            .send()
            .await;
        match resp {
            Ok(r) if r.status().is_success() => {
                match r.json::<EventBatchResponse>().await {
                    Ok(parsed) => {
                        let mut accepted = Vec::new();
                        let mut rejected: Vec<(String, String)> = Vec::new();
                        for res in &parsed.results {
                            match res.status {
                                IngestStatus::Accepted | IngestStatus::Duplicate => {
                                    accepted.push(res.event_id.to_string())
                                }
                                IngestStatus::Rejected => rejected.push((
                                    res.event_id.to_string(),
                                    res.reason.clone().unwrap_or_else(|| "rejected".into()),
                                )),
                            }
                        }
                        let _ = self.rt.store.ack_events(&accepted);
                        for (id, reason) in &rejected {
                            let _ = self
                                .rt
                                .store
                                .mark_rejected(std::slice::from_ref(id), reason);
                        }
                        // Any event not mentioned in the response is retried.
                        let acked_events = accepted.len() as u64;
                        self.record_success(acked_events, bytes, parsed.ack_sequence);
                        SendOutcome::Ok
                    }
                    Err(e) => {
                        let err = format!("invalid batch response: {e}");
                        let _ = self.rt.store.record_attempt(&ids, &err);
                        SendOutcome::Retry {
                            error: err,
                            permanent: false,
                        }
                    }
                }
            }
            Ok(r)
                if r.status() == StatusCode::UNAUTHORIZED
                    || r.status() == StatusCode::FORBIDDEN =>
            {
                let _ = self
                    .rt
                    .store
                    .record_attempt(&ids, "device credential rejected");
                SendOutcome::Unauthorized
            }
            Ok(r)
                if r.status() == StatusCode::BAD_REQUEST
                    || r.status() == StatusCode::PAYLOAD_TOO_LARGE =>
            {
                let text = r.text().await.unwrap_or_default();
                let reason = format!(
                    "batch rejected by server: {}",
                    text.chars().take(160).collect::<String>()
                );
                let _ = self.rt.store.mark_rejected(&ids, &reason);
                SendOutcome::Ok
            }
            Ok(r) => {
                let err = format!("HTTP {}", r.status().as_u16());
                let _ = self.rt.store.record_attempt(&ids, &err);
                SendOutcome::Retry {
                    error: err,
                    permanent: false,
                }
            }
            Err(e) => {
                let err = format!("network error: {}", classify_reqwest(e));
                let _ = self.rt.store.record_attempt(&ids, &err);
                SendOutcome::Retry {
                    error: err,
                    permanent: false,
                }
            }
        }
    }

    async fn wait(&mut self, deadline: Option<Instant>, shutdown: &mut watch::Receiver<bool>) {
        let sleep_until = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
        let dur = sleep_until.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = self.rt.sync_wake.notified() => {}
            _ = tokio::time::sleep(dur) => {}
            _ = shutdown.changed() => {}
        }
    }

    async fn run(mut self, mut shutdown: watch::Receiver<bool>) {
        self.reload_credentials();
        self.emit_heartbeat();
        self.prune_if_due();
        loop {
            if *shutdown.borrow() {
                break;
            }
            if self.rt.take_credential_reload() {
                self.reload_credentials();
            }
            if self.rt.take_snapshot_requested() && self.creds.is_some() {
                self.needs_snapshot = true;
            }
            self.prune_if_due();

            if self.rt.is_paused() {
                let snap = self.rt.store.sync_snapshot();
                if snap.state != "paused" {
                    let _ = self.rt.store.sync_set("state", "paused");
                    let _ = self.rt.store.sync_set("last_error", "");
                }
                self.wait(Some(Instant::now() + Duration::from_secs(1)), &mut shutdown)
                    .await;
                continue;
            }

            let Some(creds) = self.creds.clone() else {
                let _ = self.rt.store.sync_set("state", "unauthenticated");
                self.wait(Some(Instant::now() + Duration::from_secs(2)), &mut shutdown)
                    .await;
                continue;
            };
            let configured = self.rt.config.server.url.trim_end_matches('/');
            if creds.server_url.trim_end_matches('/') != configured {
                let _ = self.rt.store.sync_set("state", "unauthenticated");
                let _ = self.rt.store.sync_set(
                    "last_error",
                    "stored credentials belong to a different server; run `mypulse login`",
                );
                self.wait(Some(Instant::now() + Duration::from_secs(2)), &mut shutdown)
                    .await;
                continue;
            }

            // Unauthorized: wait for credential reload or periodic retry.
            if let Some(at) = self.auth_backoff_until {
                if Instant::now() < at {
                    self.wait(Some(at), &mut shutdown).await;
                    continue;
                }
                self.auth_backoff_until = None;
            }
            // Failure backoff.
            if let Some(at) = self.next_attempt {
                if Instant::now() < at {
                    self.wait(Some(at), &mut shutdown).await;
                    continue;
                }
            }

            // Heartbeat when due.
            if self.heartbeat_due() {
                self.emit_heartbeat();
            }

            if self.needs_snapshot {
                match self.send_snapshot(&creds).await {
                    SendOutcome::Ok => continue,
                    SendOutcome::Unauthorized => {
                        self.record_failure(
                            "device credential rejected; run `mypulse login`".to_string(),
                            true,
                        );
                        continue;
                    }
                    SendOutcome::Retry { error, permanent } => {
                        if permanent {
                            warn!("snapshot permanently rejected: {error}");
                            self.record_success(0, 0, self.rt.store.sync_snapshot().ack_sequence);
                        } else {
                            self.record_failure(error, false);
                        }
                        continue;
                    }
                }
            }

            let pending = self.rt.store.pending_count().unwrap_or(0);
            if pending > 0 && !self.rt.take_flush_requested() {
                // Batch flush window: wait briefly for aggregation.
                let deadline = Instant::now()
                    + Duration::from_millis(self.rt.config.sync.flush_window_seconds * 1000);
                loop {
                    if *shutdown.borrow() {
                        break;
                    }
                    if self.rt.take_flush_requested() {
                        break;
                    }
                    let now_pending = self.rt.store.pending_count().unwrap_or(0) as usize;
                    if now_pending >= self.rt.config.sync.max_batch_size {
                        break;
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    tokio::select! {
                        _ = self.rt.sync_wake.notified() => {}
                        _ = tokio::time::sleep(remaining) => {}
                        _ = shutdown.changed() => {}
                    }
                }
            }
            if *shutdown.borrow() {
                break;
            }
            let _ = self.rt.take_flush_requested();

            if self.rt.store.pending_count().unwrap_or(0) == 0 {
                // Nothing to send: wait for a wake, heartbeat deadline, or checkpoint.
                let hb_deadline = self
                    .last_heartbeat
                    .map(|at| {
                        at + Duration::from_secs(self.rt.config.sync.heartbeat_seconds.max(1))
                    })
                    .unwrap_or_else(Instant::now);
                let wake_at = hb_deadline.min(Instant::now() + Duration::from_secs(30));
                self.wait(Some(wake_at), &mut shutdown).await;
                continue;
            }

            // Drain up to a few batches per wake-up so a large backlog makes
            // progress without starving other tasks.
            let mut batches = 0;
            loop {
                if *shutdown.borrow() || self.rt.is_paused() {
                    break;
                }
                if self.rt.store.pending_count().unwrap_or(0) == 0 {
                    break;
                }
                match self.send_batch(&creds).await {
                    SendOutcome::Ok => {
                        batches += 1;
                        if batches >= 5 {
                            break;
                        }
                    }
                    SendOutcome::Unauthorized => {
                        self.record_failure(
                            "device credential rejected; run `mypulse login`".to_string(),
                            true,
                        );
                        break;
                    }
                    SendOutcome::Retry { error, permanent } => {
                        if permanent {
                            warn!("batch dropped: {error}");
                        } else {
                            debug!("sync attempt failed: {error}");
                            self.record_failure(error, false);
                        }
                        break;
                    }
                }
            }
        }
    }
}

fn classify_reqwest(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "request timed out".to_string()
    } else if e.is_connect() {
        "connection failed".to_string()
    } else if e.is_request() {
        "request error".to_string()
    } else {
        e.without_url().to_string()
    }
}

/// Run the sync loop until shutdown is signaled.
pub async fn run_sync_loop(
    rt: Arc<WorkspaceRuntime>,
    home: AppPaths,
    shutdown: watch::Receiver<bool>,
) {
    let client = match auth::http_client(&rt.config) {
        Ok(c) => c,
        Err(e) => {
            warn!("cannot build HTTP client: {e}");
            return;
        }
    };
    let last_heartbeat = Some(Instant::now());
    let engine = Engine {
        rt,
        home,
        client,
        creds: None,
        needs_snapshot: false,
        next_attempt: None,
        last_heartbeat,
        last_prune: None,
        backoff_ms: 0,
        auth_backoff_until: None,
    };
    engine.run(shutdown).await;
}

/// Best-effort delivery of the graceful-offline notice during daemon
/// shutdown. Uses a short request timeout and only acknowledges that notice;
/// any other queued events remain in the outbox for the next run.
pub async fn send_offline_notice(
    rt: &Arc<WorkspaceRuntime>,
    home: &AppPaths,
    event: &ActivityEvent,
    timeout: Duration,
) -> bool {
    let Ok(Some(creds)) = auth::load_credentials(home) else {
        return false;
    };
    let configured = rt.config.server.url.trim_end_matches('/');
    if creds.server_url.trim_end_matches('/') != configured {
        return false;
    }
    let Ok(client) = auth::http_client(&rt.config) else {
        return false;
    };
    let payload = match serde_json::to_vec(&EventBatchRequest {
        events: vec![event.clone()],
    }) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let url = auth::endpoint(&creds.server_url, "/api/v1/mypulse/events/batch");
    let resp = client
        .post(&url)
        .bearer_auth(&creds.access_token)
        .header("content-type", "application/json")
        .body(payload)
        .timeout(timeout)
        .send()
        .await;
    match resp {
        Ok(r) if r.status().is_success() => match r.json::<EventBatchResponse>().await {
            Ok(parsed) => {
                let mut acked = false;
                for res in &parsed.results {
                    if res.event_id != event.event_id {
                        continue;
                    }
                    match res.status {
                        IngestStatus::Accepted | IngestStatus::Duplicate => {
                            let _ = rt.store.ack_events(&[res.event_id.to_string()]);
                            acked = true;
                        }
                        IngestStatus::Rejected => {
                            let _ = rt.store.mark_rejected(
                                &[res.event_id.to_string()],
                                res.reason.as_deref().unwrap_or("rejected"),
                            );
                        }
                    }
                }
                acked
            }
            Err(_) => false,
        },
        Ok(_) => false,
        Err(_) => false,
    }
}

/// Wait until the outbox is empty or `timeout` elapses (used by `sync flush`).
pub async fn flush_and_wait(rt: &Arc<WorkspaceRuntime>, timeout: Duration) -> u64 {
    rt.request_flush();
    let deadline = Instant::now() + timeout;
    loop {
        if rt.store.pending_count().unwrap_or(0) == 0
            || rt.is_paused()
            || Instant::now() >= deadline
        {
            return rt.store.pending_count().unwrap_or(0);
        }
        let snap = rt.store.sync_snapshot();
        if snap.state == "unauthorized" || snap.state == "unauthenticated" {
            return rt.store.pending_count().unwrap_or(0);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_stays_in_range_and_respects_cap() {
        for _ in 0..200 {
            let (capped, wait) = jittered(1000, 60_000);
            assert_eq!(capped, 1000);
            assert!((750..=1250).contains(&wait), "wait={wait}");
        }
        let (capped, wait) = jittered(1_000_000, 60_000);
        assert_eq!(capped, 60_000);
        assert!(wait <= 75_000);
    }
}
