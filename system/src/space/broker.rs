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

        // Echo local events to the global broker (non-request topics only).
        // Gossipsub forwarding is done in SpaceBroker::publish() to avoid
        // re-broadcast loops from gossipsub-injected messages.
        let echo = BrokerEcho::spawn(BrokerEcho { target: global });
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

    /// Publish to this space's local broker and gossipsub.
    ///
    /// BrokerEcho handles the local→global echo for non-request topics.
    /// Gossipsub forwarding is done here (not in BrokerEcho) so that
    /// messages injected from remote gossipsub peers don't re-broadcast.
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

#[cfg(test)]
mod tests {
    use super::*;
    use kameo::actor::Spawn;
    use kameo_actors::DeliveryStrategy;
    use qdos_system_api::msg::AipeId;
    use qdos_system_api::aipe;
    use tokio::time::{timeout, Duration};

    const TEST_CELL: H3Cell = H3Cell(0x8a2a1072b59ffff);

    #[derive(Actor)]
    struct Sink(tokio::sync::mpsc::UnboundedSender<Envelope>);

    impl Message<Envelope> for Sink {
        type Reply = ();
        async fn handle(&mut self, msg: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
            let _ = self.0.send(msg);
        }
    }

    #[tokio::test]
    async fn echo_forwards_events_to_global() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Sink::spawn(Sink(tx));

        let _ = global
            .tell(Subscribe {
                topic: Pattern::new("**").unwrap(),
                recipient: sink.recipient(),
            })
            .await;

        let sb = SpaceBroker::new(TEST_CELL, global, None);
        // Wait for the echo subscription (spawned in a tokio task)
        tokio::time::sleep(Duration::from_millis(50)).await;

        let envelope = Envelope::new(
            "aipe/created",
            aipe::Msg::Event(aipe::Event::Removed(AipeId(1))),
        );
        sb.publish("aipe/created", envelope).await;

        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out waiting for global delivery")
            .expect("channel closed");
        assert_eq!(msg.topic, "aipe/created");
    }

    #[tokio::test]
    async fn echo_skips_request_topics() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Sink::spawn(Sink(tx));

        let _ = global
            .tell(Subscribe {
                topic: Pattern::new("**").unwrap(),
                recipient: sink.recipient(),
            })
            .await;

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
        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "test/marker");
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

/// Forwards events from a space's local broker to the global broker.
///
/// Only non-request topics are echoed — request topics stay local to avoid
/// O(n) fan-out. Gossipsub forwarding is NOT done here (it's in
/// SpaceBroker::publish) to prevent re-broadcast loops when messages arrive
/// from remote peers via gossipsub and get injected into the local broker.
#[derive(Actor)]
struct BrokerEcho {
    target: ActorRef<Broker<Envelope>>,
}

impl Message<Envelope> for BrokerEcho {
    type Reply = ();

    async fn handle(&mut self, msg: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        // Skip echoing request topics to global — they're handled directly by
        // per-space actors subscribed to the local broker, avoiding O(n) fan-out.
        if !msg.topic.ends_with("/request") {
            let _ = self
                .target
                .tell(Publish {
                    topic: msg.topic.clone(),
                    message: msg,
                })
                .await;
        }
    }
}
