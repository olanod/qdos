use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::Envelope;
use tokio::io;

use crate::broker::QdosBroker;
use crate::space::BrokerTable;

/// Bridges machine-domain events from the global broker into the home space's
/// local broker, so UI clients subscribed to the home space see hardware
/// events (display, network, storage, machine, system) transparently.
pub struct MachineAdapter {
    global: QdosBroker,
    broker_table: BrokerTable,
}

impl MachineAdapter {
    pub fn new(global: QdosBroker, broker_table: BrokerTable) -> Self {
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
        let (tx, mut rx) = QdosBroker::channel(256);
        for pattern in MACHINE_PATTERNS {
            this.global.subscribe_with_sender(pattern, tx.clone()).await;
        }
        drop(tx); // drop the extra clone
        let actor_ref_clone = actor_ref.clone();
        tokio::spawn(async move {
            while let Some(env) = rx.recv().await {
                let env = Arc::unwrap_or_clone(env);
                let _ = actor_ref_clone.tell(env).try_send();
            }
        });
        tracing::debug!("MachineAdapter started");
        Ok(this)
    }
}

impl Message<Envelope> for MachineAdapter {
    type Reply = ();

    async fn handle(&mut self, msg: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        if let Some(home_broker) = self.broker_table.home() {
            let topic = msg.topic.clone();
            let _ = home_broker
                .publish(&topic, msg)
                .await;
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
        let global = QdosBroker::new();
        let home_broker = QdosBroker::new();

        let broker_table = BrokerTable::new();
        broker_table.insert(HOME_CELL, home_broker.clone());
        broker_table.set_home(HOME_CELL);

        // Subscribe on the home broker to see bridged events
        let mut sub = home_broker.subscribe("**").await;

        // Start the adapter
        let _adapter = MachineAdapter::spawn(MachineAdapter::new(global.clone(), broker_table));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Publish a machine-domain event on global
        let _ = global
            .publish("system/ready", Envelope::new("system/ready", system::Event::Ready))
            .await;

        // Should appear on home broker
        let msg = timeout(Duration::from_millis(500), sub.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "system/ready");
    }

    #[tokio::test]
    async fn does_not_bridge_space_events() {
        let global = QdosBroker::new();
        let home_broker = QdosBroker::new();

        let broker_table = BrokerTable::new();
        broker_table.insert(HOME_CELL, home_broker.clone());
        broker_table.set_home(HOME_CELL);

        let mut sub = home_broker.subscribe("**").await;

        let _adapter = MachineAdapter::spawn(MachineAdapter::new(global.clone(), broker_table));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Publish a space-domain event on global (should NOT be bridged)
        let _ = global
            .publish(
                "aipe/created",
                Envelope::new(
                    "aipe/created",
                    qdos_system_api::aipe::Msg::Event(qdos_system_api::aipe::Event::Removed(
                        qdos_system_api::msg::AipeId(1),
                    )),
                ),
            )
            .await;

        // Publish a machine event after to prove the adapter is running
        let _ = global
            .publish("system/ready", Envelope::new("system/ready", system::Event::Ready))
            .await;

        let msg = timeout(Duration::from_millis(500), sub.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        // Should only see system/ready, not aipe/created
        assert_eq!(msg.topic, "system/ready");
    }
}
