//! SSE event hub backed by a broadcast channel. Durable ordering and replay
//! come from the `stream_log` table; the channel only carries live updates.

use mypulse_protocol::api::StreamUpdate;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct Hub {
    tx: broadcast::Sender<StreamUpdate>,
}

impl Hub {
    pub fn new() -> Hub {
        let (tx, _) = broadcast::channel(2048);
        Hub { tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StreamUpdate> {
        self.tx.subscribe()
    }

    pub fn publish(&self, update: StreamUpdate) {
        // No subscribers is fine.
        let _ = self.tx.send(update);
    }
}

impl Default for Hub {
    fn default() -> Self {
        Hub::new()
    }
}
