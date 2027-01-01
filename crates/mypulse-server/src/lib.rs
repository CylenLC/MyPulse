//! MyPulse reference server library: standalone implementation of the
//! `/api/v1/mypulse/*` contract, SQLite projection, SSE hub, GitHub webhook
//! integration and the embedded Team Activity dashboard.

pub mod acl;
pub mod auth;
pub mod config;
pub mod dashboard;
pub mod db;
pub mod error;
pub mod github;
pub mod graph;
pub mod projection;
pub mod routes;
pub mod stream;
pub mod views;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{watch, Mutex};

use crate::config::ServerConfig;
use crate::db::Db;
use crate::routes::AppState;
use crate::stream::Hub;

pub struct RunningServer {
    pub state: AppState,
    pub addr: SocketAddr,
    pub db_path: PathBuf,
    shutdown: watch::Sender<bool>,
    join: tokio::task::JoinHandle<()>,
}

impl RunningServer {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        let _ = self.join.await;
    }
}

/// Bind the HTTP listener and start serving (including the optional GitHub
/// compensation poller). Bind address `127.0.0.1:0` picks an ephemeral port.
pub async fn start(config: ServerConfig) -> anyhow::Result<RunningServer> {
    let db_path = config.db_path.clone();
    let db = Arc::new(Db::open(&db_path)?);
    let hub = Hub::new();
    let state = AppState {
        db: db.clone(),
        hub: hub.clone(),
        config: Arc::new(config.clone()),
        write_lock: Arc::new(Mutex::new(())),
    };
    let router = routes::build_router(state.clone());
    let listener = tokio::net::TcpListener::bind(&config.bind)
        .await
        .map_err(|e| anyhow::anyhow!("bind {}: {e}", config.bind))?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    github::spawn_poller(config.clone(), db.clone(), hub.clone(), shutdown_rx.clone());
    let mut rx = shutdown_rx;
    let join = tokio::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = rx.changed().await;
        });
        if let Err(e) = server.await {
            tracing::error!("server error: {e}");
        }
    });
    Ok(RunningServer {
        state,
        addr,
        db_path,
        shutdown: shutdown_tx,
        join,
    })
}
