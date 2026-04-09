use std::sync::Arc;

use qdos_system_api::Envelope;
use qdos_system_api::msg::H3Cell;
use tokio::sync::mpsc;
use tracing::trace;

use crate::broker::QdosBroker;
use crate::p2p::SwarmCmd;

/// Per-space message broker with its own local broker instance.
///
/// Events published to the local broker are automatically echoed to the
/// global broker (for IPC backward compat) and forwarded to gossipsub.
pub struct SpaceBroker {
    cell: H3Cell,
    /// This space's own broker instance.
    local: QdosBroker,
    /// Handle to abort the echo drain task on drop.
    echo_handle: tokio::task::JoinHandle<()>,
    swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
}

impl SpaceBroker {
    /// Create a space broker with its own local broker instance.
    ///
    /// Spawns an echo drain task that forwards all local events to `global` for IPC compat.
    /// If `swarm_tx` is Some, also subscribes to the gossipsub topic for this space.
    pub fn new(
        cell: H3Cell,
        global: QdosBroker,
        swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
    ) -> Self {
        let local = QdosBroker::new();

        // Subscribe to all topics on the local broker and echo to global.
        let local_clone = local.clone();
        let echo_handle = tokio::spawn(async move {
            let mut sub = local_clone.subscribe("**").await;
            while let Some(env) = sub.recv().await {
                let env_ref: &Envelope = &env;
                // Skip echoing request topics to global — they're handled directly by
                // per-space actors subscribed to the local broker, avoiding O(n) fan-out.
                if !env_ref.topic.ends_with("/request") {
                    global.publish_arc(&env_ref.topic, Arc::clone(&env)).await;
                }
            }
        });

        if let Some(tx) = &swarm_tx {
            let _ = tx.send(SwarmCmd::Subscribe(cell));
        }

        SpaceBroker {
            cell,
            local,
            echo_handle,
            swarm_tx,
        }
    }

    /// Publish to this space's local broker and gossipsub.
    ///
    /// The echo drain task handles the local->global echo for non-request topics.
    /// Gossipsub forwarding is done here (not in echo) so that messages injected
    /// from remote gossipsub peers don't re-broadcast.
    #[cfg(test)]
    pub async fn publish(&self, topic: &str, msg: Envelope) {
        // Forward to gossipsub first (before local publish, to avoid cloning after move)
        if let Some(tx) = &self.swarm_tx {
            if let Ok(bytes) = rkyv::to_bytes::<rancor::Error>(&msg) {
                let _ = tx.send(SwarmCmd::Publish {
                    cell: self.cell,
                    data: bytes.to_vec(),
                });
            }
        }

        let _ = self.local.publish(topic, msg).await;
    }

    /// Get the underlying local broker ref (for actors that need direct access).
    pub fn local(&self) -> &QdosBroker {
        &self.local
    }
}

impl Drop for SpaceBroker {
    fn drop(&mut self) {
        self.echo_handle.abort();
        if let Some(tx) = &self.swarm_tx {
            let _ = tx.send(SwarmCmd::Unsubscribe(self.cell));
        }
        trace!("SpaceBroker for {:016x} dropped", self.cell.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qdos_system_api::aipe;
    use qdos_system_api::msg::AipeId;
    use tokio::time::{Duration, timeout};

    const TEST_CELL: H3Cell = H3Cell(0x8a2a1072b59ffff);

    #[tokio::test]
    async fn echo_forwards_events_to_global() {
        let global = QdosBroker::new();
        let mut sub = global.subscribe("**").await;

        let sb = SpaceBroker::new(TEST_CELL, global, None);
        // Wait for the echo subscription
        tokio::time::sleep(Duration::from_millis(50)).await;

        let envelope = Envelope::new(
            "aipe/created",
            aipe::Msg::Event(aipe::Event::Removed(AipeId(1))),
        );
        sb.publish("aipe/created", envelope).await;

        let msg = timeout(Duration::from_millis(500), sub.recv())
            .await
            .expect("timed out waiting for global delivery")
            .expect("channel closed");
        assert_eq!(msg.topic, "aipe/created");
    }

    #[tokio::test]
    async fn echo_skips_request_topics() {
        let global = QdosBroker::new();
        let mut sub = global.subscribe("**").await;

        let sb = SpaceBroker::new(TEST_CELL, global, None);
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Request topics should NOT be echoed to global
        let envelope = Envelope::new(
            "aipe/request",
            aipe::Msg::Request(aipe::Request::List(None)),
        );
        sb.publish("aipe/request", envelope).await;

        // Also publish a non-request event after, to prove the broker is working
        tokio::time::sleep(Duration::from_millis(50)).await;
        let marker = Envelope::new(
            "test/marker",
            aipe::Msg::Event(aipe::Event::Removed(AipeId(99))),
        );
        sb.publish("test/marker", marker).await;

        // We should only see the marker, not the request
        let msg = timeout(Duration::from_millis(500), sub.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "test/marker");
    }
}
