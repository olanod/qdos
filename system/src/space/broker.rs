use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::Envelope;
use qdos_system_api::msg::H3Cell;
use tokio::sync::mpsc;
use tracing::trace;

use crate::BrokerRef;
use crate::p2p::SwarmCmd;

/// Per-space message broker with its own local broker instance.
///
/// Events published to the local broker are automatically echoed to the
/// global broker (for IPC backward compat) and forwarded to gossipsub.
pub struct SpaceBroker {
    cell: H3Cell,
    /// This space's own broker instance.
    local: BrokerRef,
    /// Echo actor that subscribes to "**" on local and publishes to global.
    _echo: ActorRef<BrokerEcho>,
    swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
}

/// Small actor that receives all messages from the local broker and
/// echoes non-request topics to the global broker.
#[derive(Actor)]
struct BrokerEcho {
    global: BrokerRef,
}

impl Message<Arc<Envelope>> for BrokerEcho {
    type Reply = ();
    async fn handle(&mut self, env: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        if !env.topic.ends_with("/request") {
            let env = Arc::unwrap_or_clone(env);
            let topic = env.topic.clone();
            let _ = self.global
                .tell(qdos_broker::Publish { topic, message: env })
                .try_send();
        }
    }
}

impl SpaceBroker {
    /// Create a space broker with its own local broker instance.
    ///
    /// Spawns a BrokerEcho actor that subscribes to "**" on local and forwards
    /// non-request topics to `global` for IPC compat.
    /// If `swarm_tx` is Some, also subscribes to the gossipsub topic for this space.
    pub fn new(
        cell: H3Cell,
        global: BrokerRef,
        swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
    ) -> Self {
        let local = qdos_broker::Broker::spawn(qdos_broker::Broker::new());

        // Spawn echo actor and subscribe it to all topics on the local broker.
        let echo = BrokerEcho::spawn(BrokerEcho { global });
        let echo_ref = echo.clone();
        let local_clone = local.clone();
        tokio::spawn(async move {
            let _ = local_clone.ask(qdos_broker::Subscribe {
                pattern: "**".into(),
                recipient: echo_ref.recipient(),
                policy: qdos_broker::Policy::BestEffort,
            }).await;
        });

        if let Some(tx) = &swarm_tx {
            let _ = tx.send(SwarmCmd::Subscribe(cell));
        }

        SpaceBroker {
            cell,
            local,
            _echo: echo,
            swarm_tx,
        }
    }

    /// Get the underlying local broker ref (for actors that need direct access).
    pub fn local(&self) -> &BrokerRef {
        &self.local
    }
}

impl Drop for SpaceBroker {
    fn drop(&mut self) {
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn echo_forwards_events_to_global() {
        let global = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = crate::test_util::Sink::spawn(crate::test_util::Sink(tx));
        let _ = global.ask(qdos_broker::Subscribe {
            pattern: "**".into(),
            recipient: sink.clone().recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.unwrap();

        let sb = SpaceBroker::new(TEST_CELL, global, None);
        // Wait for the echo subscription
        tokio::time::sleep(Duration::from_millis(100)).await;

        let envelope = Envelope::new(
            "aipe/created",
            aipe::Msg::Event(aipe::Event::Removed(AipeId(1))),
        );
        let _ = sb.local()
            .tell(qdos_broker::Publish { topic: "aipe/created".into(), message: envelope })
            .try_send();

        tokio::time::sleep(Duration::from_millis(100)).await;

        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out waiting for global delivery")
            .expect("channel closed");
        assert_eq!(msg.topic, "aipe/created");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn echo_skips_request_topics() {
        let global = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = crate::test_util::Sink::spawn(crate::test_util::Sink(tx));
        let _ = global.ask(qdos_broker::Subscribe {
            pattern: "**".into(),
            recipient: sink.clone().recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.unwrap();

        let sb = SpaceBroker::new(TEST_CELL, global, None);
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Request topics should NOT be echoed to global
        let envelope = Envelope::new(
            "aipe/request",
            aipe::Msg::Request(aipe::Request::List(None)),
        );
        let _ = sb.local()
            .tell(qdos_broker::Publish { topic: "aipe/request".into(), message: envelope })
            .try_send();
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Also publish a non-request event after, to prove the broker is working
        let marker = Envelope::new(
            "test/marker",
            aipe::Msg::Event(aipe::Event::Removed(AipeId(99))),
        );
        let _ = sb.local()
            .tell(qdos_broker::Publish { topic: "test/marker".into(), message: marker })
            .try_send();
        tokio::time::sleep(Duration::from_millis(100)).await;

        // We should only see the marker, not the request
        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "test/marker");
    }
}
