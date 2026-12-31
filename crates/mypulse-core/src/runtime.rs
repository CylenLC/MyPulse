//! Shared daemon runtime state: config, store, git runner, event emission with
//! privacy filtering, and snapshot construction.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use chrono::{DateTime, Utc};
use mypulse_protocol::events::*;
use mypulse_protocol::models::{
    DeviceDescriptor, RepositoryDescriptor, WorkSession, WorktreeSnapshot,
};
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

use crate::config::{arch_name, os_name, AppConfig, AGENT_VERSION};
use crate::git::GitRunner;
use crate::privacy;
use crate::storage::{Store, WorkspaceRow};
use crate::watcher::WatchCommand;

pub struct WorkspaceRuntime {
    pub config: Arc<AppConfig>,
    pub store: Arc<Store>,
    pub runner: GitRunner,
    pub device_id: Uuid,
    pub online_since: DateTime<Utc>,
    /// Monotonic per-daemon-run generation sent with presence events.
    pub presence_generation: u64,
    paused: AtomicBool,
    creds_dirty: AtomicBool,
    flush_requested: AtomicBool,
    snapshot_requested: AtomicBool,
    pub sync_wake: Arc<Notify>,
    watch_tx: OnceLock<mpsc::UnboundedSender<WatchCommand>>,
    pub ipc_wake: Arc<Notify>,
    coding_diag: std::sync::Mutex<serde_json::Value>,
}

impl WorkspaceRuntime {
    pub fn new(
        config: Arc<AppConfig>,
        store: Arc<Store>,
        runner: GitRunner,
        online_since: DateTime<Utc>,
        presence_generation: u64,
    ) -> Arc<WorkspaceRuntime> {
        let device_id = store.device_id().unwrap_or_else(|_| Uuid::now_v7());
        let paused = store.paused();
        Arc::new(WorkspaceRuntime {
            config,
            store,
            runner,
            device_id,
            online_since,
            presence_generation: presence_generation.max(1),
            paused: AtomicBool::new(paused),
            creds_dirty: AtomicBool::new(false),
            flush_requested: AtomicBool::new(false),
            snapshot_requested: AtomicBool::new(false),
            sync_wake: Arc::new(Notify::new()),
            watch_tx: OnceLock::new(),
            ipc_wake: Arc::new(Notify::new()),
            coding_diag: std::sync::Mutex::new(serde_json::Value::Null),
        })
    }

    /// Whether a coding-activity provider is currently enabled. A runtime
    /// override stored in local metadata (set by `mypulse providers
    /// enable|disable`) wins over the static config default, so providers can
    /// be toggled without restarting the daemon.
    pub fn coding_provider_enabled(&self, name: &str) -> bool {
        if !crate::coding::provider_name_valid(name) {
            return false;
        }
        if !self.config.coding.enabled {
            return false;
        }
        let key = format!("coding.provider.{name}.enabled");
        if let Ok(Some(v)) = self.store.meta_get(&key) {
            return v != "false";
        }
        crate::coding::provider_config_enabled(&self.config, name)
    }

    pub fn coding_provider_set(&self, name: &str, enabled: bool) -> Result<()> {
        if !crate::coding::provider_name_valid(name) {
            anyhow::bail!(
                "unknown provider '{name}' (expected one of {:?})",
                crate::coding::PROVIDER_NAMES
            );
        }
        let key = format!("coding.provider.{name}.enabled");
        self.store
            .meta_set(&key, if enabled { "true" } else { "false" })?;
        if enabled {
            self.request_snapshot();
            self.wake_sync();
        }
        Ok(())
    }

    pub fn coding_diag(&self) -> serde_json::Value {
        self.coding_diag
            .lock()
            .map(|v| v.clone())
            .unwrap_or(serde_json::Value::Null)
    }

    pub fn set_coding_diag(&self, value: serde_json::Value) {
        if let Ok(mut v) = self.coding_diag.lock() {
            *v = value;
        }
    }

    pub fn set_watch_sender(&self, tx: mpsc::UnboundedSender<WatchCommand>) {
        let _ = self.watch_tx.set(tx);
    }

    pub fn request_watch_refresh(&self) {
        if let Some(tx) = self.watch_tx.get() {
            let _ = tx.send(WatchCommand::RefreshTargets);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// Ask the sync loop to reload credentials (after login/logout).
    pub fn request_credential_reload(&self) {
        self.creds_dirty.store(true, Ordering::SeqCst);
        self.sync_wake.notify_one();
    }

    pub fn take_credential_reload(&self) -> bool {
        self.creds_dirty.swap(false, Ordering::SeqCst)
    }

    /// Ask the sync loop to skip the batch flush window (used by `sync flush`).
    pub fn request_flush(&self) {
        self.flush_requested.store(true, Ordering::SeqCst);
        self.sync_wake.notify_one();
    }

    pub fn take_flush_requested(&self) -> bool {
        self.flush_requested.swap(false, Ordering::SeqCst)
    }

    pub fn wake_sync(&self) {
        self.sync_wake.notify_one();
    }

    /// Request a fresh full snapshot on the next sync iteration (e.g. after
    /// resuming from pause so state changed while paused is reconciled).
    pub fn request_snapshot(&self) {
        self.snapshot_requested.store(true, Ordering::SeqCst);
        self.sync_wake.notify_one();
    }

    pub fn take_snapshot_requested(&self) -> bool {
        self.snapshot_requested.swap(false, Ordering::SeqCst)
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.store.set_paused(paused)?;
        self.paused.store(paused, Ordering::SeqCst);
        Ok(())
    }

    /// Local sharing visibility for a repository: `private` or `team`
    /// (the default when nothing is stored).
    pub fn repository_visibility(&self, repository_id: &str) -> &'static str {
        match self.store.repo_visibility(repository_id) {
            Ok(Some(v)) if v == "private" => "private",
            _ => "team",
        }
    }

    /// Whether events for this logical repository may leave the device.
    /// Repositories are shared by default; a `private` repository is never
    /// uploaded (until switched back to `team`).
    pub fn shares_repository(&self, repository_id: &str) -> bool {
        self.repository_visibility(repository_id) != "private"
    }

    fn repository_shareable(&self, repository_id: Option<&str>) -> bool {
        repository_id.is_none_or(|id| self.shares_repository(id))
    }

    /// Whether state for this workspace may leave the device.
    pub fn shares_workspace(&self, ws: &WorkspaceRow) -> bool {
        (!ws.outside_authorized_roots || self.config.discovery.share_outside_roots)
            && self.shares_repository(&ws.repository_id)
    }

    /// Apply privacy policy and enqueue an event into the outbox. Returns
    /// `None` when paused or when the event carries nothing shareable.
    pub fn emit(
        &self,
        source: EventSource,
        ctx: EventContext,
        mut body: EventBody,
    ) -> Result<Option<ActivityEvent>> {
        if !self.repository_shareable(ctx.repository_id.as_deref()) {
            return Ok(None);
        }
        if !privacy::filter_body(&mut body, &self.config.privacy) {
            return Ok(None);
        }
        if self.is_paused() {
            return Ok(None);
        }
        let mut event = ActivityEvent::new(self.device_id, 0, source, Utc::now(), ctx, body);
        // UUID v7 embeds creation time; re-roll to keep ordering unique.
        event.event_id = Uuid::now_v7();
        self.store.enqueue_event(&mut event)?;
        self.sync_wake.notify_one();
        Ok(Some(event))
    }

    /// Enqueue a graceful-offline notice (daemon shutdown). This bypasses
    /// pause suppression because presence must still transition to stopped
    /// when the agent exits normally.
    pub fn emit_offline_notice(&self) -> Result<Option<ActivityEvent>> {
        let pending = self.store.pending_count().unwrap_or(0);
        let mut event = ActivityEvent::new(
            self.device_id,
            0,
            EventSource::Daemon,
            Utc::now(),
            EventContext::default(),
            EventBody::DeviceOffline(DeviceOfflinePayload {
                generation: self.presence_generation,
                pending_events: Some(pending),
            }),
        );
        event.event_id = Uuid::now_v7();
        self.store.enqueue_event(&mut event)?;
        self.sync_wake.notify_one();
        Ok(Some(event))
    }

    /// Enqueue a pre-built event (used for tests and replay tooling).
    pub fn enqueue_raw(&self, mut event: ActivityEvent) -> Result<Option<ActivityEvent>> {
        if !self.repository_shareable(event.repository_id.as_deref()) {
            return Ok(None);
        }
        if !privacy::filter_body(&mut event.body, &self.config.privacy) {
            return Ok(None);
        }
        if self.is_paused() {
            return Ok(None);
        }
        event.schema_version = mypulse_protocol::SCHEMA_VERSION;
        event.device_id = self.device_id;
        self.store.enqueue_event(&mut event)?;
        self.sync_wake.notify_one();
        Ok(Some(event))
    }

    pub fn device_descriptor(&self) -> DeviceDescriptor {
        DeviceDescriptor {
            name: self.config.device.name.clone(),
            os: os_name().to_string(),
            arch: arch_name().to_string(),
            agent_version: AGENT_VERSION.to_string(),
        }
    }

    /// Build a full state snapshot of everything shareable on this device.
    pub fn build_snapshot(&self) -> Result<DeviceStateSnapshotPayload> {
        let repos: Vec<_> = self
            .store
            .list_repositories(false)?
            .into_iter()
            .filter(|r| self.shares_repository(&r.repository_id))
            .collect();
        let workspaces = self.store.list_workspaces(false)?;
        let sessions = self.store.list_sessions(false)?;
        let shared_ws: Vec<&WorkspaceRow> = workspaces
            .iter()
            .filter(|w| self.shares_workspace(w))
            .collect();
        let ws_ids: std::collections::HashSet<&str> =
            shared_ws.iter().map(|w| w.workspace_id.as_str()).collect();
        let repo_descriptors: Vec<RepositoryDescriptor> = repos
            .iter()
            .map(|repo| RepositoryDescriptor {
                local_repository_id: repo.local_repository_id.clone(),
                repository_id: repo.repository_id.clone(),
                name: repo.name.clone(),
                canonical_remote: repo.canonical_remote.clone(),
                host: repo.host.clone(),
                owner: repo.owner.clone(),
                has_remote: repo.has_remote,
                worktree_count: shared_ws
                    .iter()
                    .filter(|w| w.local_repository_id == repo.local_repository_id)
                    .count() as u32,
            })
            .collect();
        let worktree_snapshots: Vec<WorktreeSnapshot> =
            shared_ws.iter().map(|w| w.to_snapshot()).collect();
        let session_list: Vec<WorkSession> = sessions
            .iter()
            .filter(|s| match (&s.workspace_id, &s.repository_id) {
                (Some(id), _) => ws_ids.contains(id.as_str()),
                (None, Some(repo)) => self.shares_repository(repo),
                (None, None) => true,
            })
            .map(|s| s.to_work_session())
            .collect();
        Ok(DeviceStateSnapshotPayload {
            device: self.device_descriptor(),
            paused: self.is_paused(),
            repositories: repo_descriptors,
            workspaces: worktree_snapshots,
            sessions: session_list,
            generated_at: Utc::now(),
            generation: Some(self.presence_generation),
        })
    }
}
