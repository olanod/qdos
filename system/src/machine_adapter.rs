use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::Envelope;
use tokio::io;

use crate::BrokerRef;
use crate::space::BrokerTable;

/// Bridges machine-domain events from the global broker into the home space's
/// local broker, so UI clients subscribed to the home space see hardware
/// events (display, network, storage, machine, system) transparently.
pub struct MachineAdapter {
    global: BrokerRef,
    broker_table: BrokerTable,
}

impl MachineAdapter {
    pub fn new(global: BrokerRef, broker_table: BrokerTable) -> Self {
        Self {
            global,
            broker_table,
        }
    }
}

/// Machine-domain topic patterns to bridge into the home space.
const MACHINE_PATTERNS: &[&str] = &[
    "device/**",
    "display/**",
    "network/**",
    "storage/**",
    "machine/**",
    "system/**",
    "p2p/**",
];

impl Actor for MachineAdapter {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(this: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        let recipient = actor_ref.clone().recipient();
        for pattern in MACHINE_PATTERNS {
            let _ = this.global.ask(qdos_broker::Subscribe {
                pattern: (*pattern).into(),
                recipient: recipient.clone(),
                policy: qdos_broker::Policy::BestEffort,
            }).await.map_err(|e| io::Error::other(e.to_string()))?;
        }
        tracing::debug!("MachineAdapter started");
        Ok(this)
    }
}

impl Message<Arc<Envelope>> for MachineAdapter {
    type Reply = ();

    async fn handle(&mut self, env: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        if let Some(home_broker) = self.broker_table.home() {
            let msg = Arc::unwrap_or_clone(env);
            let topic = msg.topic.clone();
            let _ = home_broker
                .tell(qdos_broker::Publish { topic, message: msg })
                .try_send();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kameo::actor::Spawn;
    use qdos_system_api::msg::H3Cell;
    use qdos_system_api::system;
    use tokio::time::{Duration, timeout};

    const HOME_CELL: H3Cell = H3Cell(0x8a2a1072b59ffff);

    #[tokio::test]
    async fn bridges_machine_events_to_home_space() {
        let global = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let home_broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());

        let broker_table = BrokerTable::new();
        broker_table.insert(HOME_CELL, home_broker.clone());
        broker_table.set_home(HOME_CELL);

        // Subscribe on the home broker to see bridged events
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = crate::test_util::Sink::spawn(crate::test_util::Sink(tx));
        let _ = home_broker.ask(qdos_broker::Subscribe {
            pattern: "**".into(),
            recipient: sink.clone().recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.unwrap();

        // Start the adapter
        let _adapter = MachineAdapter::spawn(MachineAdapter::new(global.clone(), broker_table));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Publish a machine-domain event on global
        let _ = global
            .tell(qdos_broker::Publish { topic: "system/ready".into(), message: Envelope::new("system/ready", system::Event::Ready) })
            .try_send();

        // Should appear on home broker
        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "system/ready");
    }

    #[tokio::test]
    async fn does_not_bridge_space_events() {
        let global = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let home_broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());

        let broker_table = BrokerTable::new();
        broker_table.insert(HOME_CELL, home_broker.clone());
        broker_table.set_home(HOME_CELL);

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = crate::test_util::Sink::spawn(crate::test_util::Sink(tx));
        let _ = home_broker.ask(qdos_broker::Subscribe {
            pattern: "**".into(),
            recipient: sink.clone().recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.unwrap();

        let _adapter = MachineAdapter::spawn(MachineAdapter::new(global.clone(), broker_table));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Publish a space-domain event on global (should NOT be bridged)
        let _ = global
            .tell(qdos_broker::Publish {
                topic: "aipe/created".into(),
                message: Envelope::new(
                    "aipe/created",
                    qdos_system_api::aipe::Msg::Event(qdos_system_api::aipe::Event::Removed(
                        qdos_system_api::msg::AipeId(1),
                    )),
                ),
            })
            .try_send();

        // Publish a machine event after to prove the adapter is running
        let _ = global
            .tell(qdos_broker::Publish { topic: "system/ready".into(), message: Envelope::new("system/ready", system::Event::Ready) })
            .try_send();

        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        // Should only see system/ready, not aipe/created
        assert_eq!(msg.topic, "system/ready");
    }
}
