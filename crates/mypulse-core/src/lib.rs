//! MyPulse core: discovery, git state tracking, filesystem watching, work
//! sessions, agent adapters, SQLite outbox, sync engine, auth and daemon.

pub mod adapters;
pub mod auth;
pub mod coding;
pub mod config;
pub mod daemon;
pub mod discovery;
pub mod git;
pub mod ipc;
pub mod privacy;
pub mod runtime;
pub mod service;
pub mod session;
pub mod storage;
pub mod summary;
pub mod sync;
pub mod watcher;

/// Build a runtime for tests/embedding with a temp home and config.
pub fn test_runtime(
    config: config::AppConfig,
    store: std::sync::Arc<storage::Store>,
) -> std::sync::Arc<runtime::WorkspaceRuntime> {
    let runner = git::GitRunner::new(
        std::time::Duration::from_secs(config.discovery.git_timeout_seconds.max(1)),
        config.discovery.max_concurrent_git.max(1),
    );
    let generation = store.next_presence_generation().unwrap_or(1);
    runtime::WorkspaceRuntime::new(
        std::sync::Arc::new(config),
        store,
        runner,
        chrono::Utc::now(),
        generation,
    )
}
