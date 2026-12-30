//! Local IPC between the CLI / agent hooks and the daemon.
//!
//! On Unix this is a newline-delimited JSON protocol over a Unix domain socket
//! in the user's private MyPulse home (directory 0700, socket 0600). The server
//! rejects peers whose uid differs from the owner of the home directory.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use crate::config::AppPaths;

pub const MAX_IPC_LINE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcResponse {
    pub fn ok(id: u64, result: Value) -> IpcResponse {
        IpcResponse {
            id,
            ok: true,
            result,
            error: None,
        }
    }
    pub fn err(id: u64, error: impl Into<String>) -> IpcResponse {
        IpcResponse {
            id,
            ok: false,
            result: Value::Null,
            error: Some(error.into()),
        }
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::future::Future;
    use std::os::unix::fs::MetadataExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};

    pub async fn call(
        home: &AppPaths,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let path = home.socket_file();
        let stream = tokio::time::timeout(Duration::from_secs(2), UnixStream::connect(&path))
            .await
            .map_err(|_| anyhow!("timed out connecting to daemon socket {}", path.display()))?
            .with_context(|| {
                format!(
                    "daemon is not running (cannot connect to {})",
                    path.display()
                )
            })?;
        let (read_half, mut write_half) = stream.into_split();
        let req = IpcRequest {
            id: 1,
            method: method.to_string(),
            params,
        };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');
        write_half.write_all(line.as_bytes()).await?;
        write_half.flush().await?;
        let mut reader = BufReader::new(read_half);
        let mut buf = String::new();
        let n = tokio::time::timeout(timeout, reader.read_line(&mut buf))
            .await
            .map_err(|_| anyhow!("daemon did not answer within {}s", timeout.as_secs()))??;
        if n == 0 {
            bail!("daemon closed the connection without a response");
        }
        let resp: IpcResponse =
            serde_json::from_str(buf.trim()).with_context(|| "invalid response from daemon")?;
        if resp.ok {
            Ok(resp.result)
        } else {
            Err(anyhow!(resp
                .error
                .unwrap_or_else(|| "daemon returned an error".into())))
        }
    }

    pub fn bind(home: &AppPaths) -> Result<UnixListener> {
        let path = home.socket_file();
        if path.exists() {
            std::fs::remove_file(&path)
                .with_context(|| format!("remove stale socket {}", path.display()))?;
        }
        let listener = UnixListener::bind(&path)
            .with_context(|| format!("bind daemon socket {}", path.display()))?;
        crate::config::restrict_file(&path)?;
        Ok(listener)
    }

    pub async fn serve<F, Fut>(
        home: AppPaths,
        listener: UnixListener,
        handler: Arc<F>,
        mut shutdown: watch::Receiver<bool>,
    ) where
        F: Fn(IpcRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = IpcResponse> + Send + 'static,
    {
        let expected_uid = std::fs::metadata(&home.home).map(|m| m.uid()).ok();
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() { break; }
                }
                accepted = listener.accept() => {
                    let Ok((stream, _addr)) = accepted else { continue };
                    let uid_ok = match (expected_uid, stream.peer_cred()) {
                        (Some(expected), Ok(cred)) => cred.uid() == expected,
                        _ => false,
                    };
                    if !uid_ok {
                        drop(stream);
                        continue;
                    }
                    let handler = handler.clone();
                    tokio::spawn(async move {
                        let _ = handle_connection(stream, handler).await;
                    });
                }
            }
        }
        let _ = std::fs::remove_file(home.socket_file());
    }

    async fn handle_connection<F, Fut>(stream: UnixStream, handler: Arc<F>) -> Result<()>
    where
        F: Fn(IpcRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = IpcResponse> + Send + 'static,
    {
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let mut buf = String::new();
        loop {
            buf.clear();
            let n = reader.read_line(&mut buf).await?;
            if n == 0 {
                break;
            }
            if buf.len() > MAX_IPC_LINE_BYTES {
                let resp = IpcResponse::err(0, "request too large");
                let mut out = serde_json::to_string(&resp)?;
                out.push('\n');
                write_half.write_all(out.as_bytes()).await?;
                break;
            }
            let trimmed = buf.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<IpcRequest>(trimmed) {
                Ok(req) => handler(req).await,
                Err(e) => IpcResponse::err(0, format!("invalid IPC request: {e}")),
            };
            let mut out = serde_json::to_string(&resp)?;
            out.push('\n');
            write_half.write_all(out.as_bytes()).await?;
            write_half.flush().await?;
        }
        Ok(())
    }
}

#[cfg(unix)]
pub async fn ipc_call(
    home: &AppPaths,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value> {
    unix::call(home, method, params, timeout).await
}

#[cfg(unix)]
pub fn bind_listener(home: &AppPaths) -> Result<tokio::net::UnixListener> {
    unix::bind(home)
}

#[cfg(unix)]
pub async fn serve_ipc<F, Fut>(
    home: AppPaths,
    listener: tokio::net::UnixListener,
    handler: Arc<F>,
    shutdown: watch::Receiver<bool>,
) where
    F: Fn(IpcRequest) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = IpcResponse> + Send + 'static,
{
    unix::serve(home, listener, handler, shutdown).await
}

#[cfg(not(unix))]
pub async fn ipc_call(
    _home: &AppPaths,
    _method: &str,
    _params: Value,
    _timeout: Duration,
) -> Result<Value> {
    bail!("local IPC is only supported on Unix platforms in v0.1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_over_private_socket() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            home: tmp.path().join("home"),
        };
        paths.ensure_home().unwrap();
        let listener = bind_listener(&paths).unwrap();
        let handler = Arc::new(|req: IpcRequest| async move {
            if req.method == "ping" {
                IpcResponse::ok(req.id, serde_json::json!({"pong": req.params}))
            } else {
                IpcResponse::err(req.id, "unknown method")
            }
        });
        let (tx, rx) = watch::channel(false);
        let home = paths.clone();
        let server = tokio::spawn(async move {
            serve_ipc(home, listener, handler, rx).await;
        });
        let result = ipc_call(
            &paths,
            "ping",
            serde_json::json!(42),
            Duration::from_secs(3),
        )
        .await
        .unwrap();
        assert_eq!(result["pong"], 42);
        let err = ipc_call(&paths, "nope", Value::Null, Duration::from_secs(3)).await;
        assert!(err.is_err());
        tx.send(true).unwrap();
        server.await.unwrap();
        assert!(!paths.socket_file().exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Socket was removed on shutdown; verify private dir mode instead.
            let mode = std::fs::metadata(&paths.home).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
    }
}
