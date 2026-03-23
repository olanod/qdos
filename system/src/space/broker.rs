use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use kameo_actors::DeliveryStrategy;
use qdos_system_api::msg::H3Cell;
use qdos_system_api::Envelope;
use tokio::sync::mpsc;
use tracing::trace;

use crate::p2p::SwarmCmd;

/// Per-space message broker with its own local broker instance.
///
/// Events published to the local broker are automatically echoed to the
/// global broker (for IPC backward compat) and forwarded to gossipsub.
pub struct SpaceBroker {
    cell: H3Cell,
    /// This space's own broker instance.
    local: ActorRef<Broker<Envelope>>,
    swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
}

impl SpaceBroker {
    /// Create a space broker with its own local broker instance.
    ///
    /// Spawns a BrokerEcho that forwards all local events to `global` for IPC compat.
    /// If `swarm_tx` is Some, also subscribes to the gossipsub topic for this space.
    pub fn new(
        cell: H3Cell,
        global: ActorRef<Broker<Envelope>>,
        swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
    ) -> Self {
        let local = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));

        // Echo all local events to the global broker for IPC backward compat.
        let echo = BrokerEcho::spawn(BrokerEcho {
            target: global,
            swarm_tx: swarm_tx.clone(),
            cell,
        });
        // Subscribe echo to all topics on the local broker.
        let echo_ref = echo.clone();
        let local_ref = local.clone();
        tokio::spawn(async move {
            let _ = local_ref
                .tell(Subscribe {
                    // kameo Broker uses require_literal_separator=true,
                    // so `*` won't match `/`. Use `**` to match all topics.
                    topic: Pattern::new("**").expect("valid pattern"),
                    recipient: echo_ref.recipient(),
                })
                .await;
        });

        if let Some(tx) = &swarm_tx {
            let _ = tx.send(SwarmCmd::Subscribe(cell));
        }

        SpaceBroker {
            cell,
            local,
            swarm_tx,
        }
    }

    /// Publish to this space's local broker.
    /// Events are automatically echoed to the global broker and gossipsub.
    pub async fn publish(&self, topic: &str, msg: Envelope) {
        let _ = self
            .local
            .tell(Publish {
                topic: topic.into(),
                message: msg,
            })
            .await;
    }

    /// Subscribe a local actor to this space's broker.
    pub async fn subscribe(
        &self,
        pattern: Pattern,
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

    /// Get the underlying local broker ref (for actors that need direct access).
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

/// Forwards all messages from a space's local broker to the global broker
/// (for IPC backward compatibility) and to gossipsub.
#[derive(Actor)]
struct BrokerEcho {
    target: ActorRef<Broker<Envelope>>,
    swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
    cell: H3Cell,
}

impl Message<Envelope> for BrokerEcho {
    type Reply = ();

    async fn handle(&mut self, msg: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        // Forward to global broker for IPC clients
        let _ = self
            .target
            .tell(Publish {
                topic: msg.topic.clone(),
                message: msg.clone(),
            })
            .await;

        // Forward to gossipsub
        if let Some(tx) = &self.swarm_tx {
            if let Ok(bytes) = rkyv::to_bytes::<rancor::Error>(&msg) {
                let _ = tx.send(SwarmCmd::Publish {
                    cell: self.cell,
                    data: bytes.to_vec(),
                });
            }
        }
    }
}
