use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::msg::H3Cell;
use qdos_system_api::Envelope;
use tokio::sync::mpsc;
use tracing::trace;

use crate::p2p::SwarmCmd;

/// Per-space message broker that wraps a local kameo broker and optionally
/// bridges messages to/from gossipsub via the SwarmManager.
///
/// Phase 1: all SpaceBrokers share the global broker reference.
/// Phase 2: each SpaceBroker creates its own Broker<Envelope> instance.
pub struct SpaceBroker {
    cell: H3Cell,
    local: ActorRef<Broker<Envelope>>,
    swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
}

impl SpaceBroker {
    /// Create a space broker.
    ///
    /// If `swarm_tx` is Some, also subscribes to the gossipsub topic for this space.
    pub fn new(
        cell: H3Cell,
        local: ActorRef<Broker<Envelope>>,
        swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
    ) -> Self {
        if let Some(tx) = &swarm_tx {
            let _ = tx.send(SwarmCmd::Subscribe(cell));
        }
        SpaceBroker {
            cell,
            local,
            swarm_tx,
        }
    }

    /// Publish to local broker and forward to gossipsub if connected.
    pub async fn publish(&self, topic: &str, msg: Envelope) {
        let _ = self
            .local
            .tell(Publish {
                topic: topic.into(),
                message: msg.clone(),
            })
            .await;

        // Forward to gossipsub (best-effort, ignore serialization for now —
        // Phase 2 will use proper wire encoding)
        if let Some(tx) = &self.swarm_tx {
            if let Ok(bytes) = rkyv::to_bytes::<rancor::Error>(&msg) {
                let _ = tx.send(SwarmCmd::Publish {
                    cell: self.cell,
                    data: bytes.to_vec(),
                });
            }
        }
    }

    /// Subscribe a local actor to this space's broker.
    pub async fn subscribe(
        &self,
        pattern: glob::Pattern,
        recipient: Recipient<Envelope>,
    ) {
        let _ = self
            .local
            .tell(Subscribe {
                topic: pattern,
                recipient,
            })
            .await;
    }

    /// Get the underlying local broker (for actors that need raw access).
    pub fn local(&self) -> &ActorRef<Broker<Envelope>> {
        &self.local
    }

    /// Cell identifier for this space.
    pub fn cell(&self) -> H3Cell {
        self.cell
    }
}

impl Drop for SpaceBroker {
    fn drop(&mut self) {
        if let Some(tx) = &self.swarm_tx {
            let _ = tx.send(SwarmCmd::Unsubscribe(self.cell));
            trace!("SpaceBroker for {:016x} unsubscribed", self.cell.0);
        }
    }
}
