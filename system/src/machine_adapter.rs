use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::Envelope;
use tokio::io;

use crate::space::BrokerTable;

/// Bridges machine-domain events from the global broker into the home space's
/// local broker, so UI clients subscribed to the home space see hardware
/// events (display, network, storage, machine, system) transparently.
pub struct MachineAdapter {
    global: ActorRef<Broker<Envelope>>,
    broker_table: BrokerTable,
}

impl MachineAdapter {
    pub fn new(
        global: ActorRef<Broker<Envelope>>,
        broker_table: BrokerTable,
    ) -> Self {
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
];

impl Actor for MachineAdapter {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        this: Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        for pattern in MACHINE_PATTERNS {
            let _ = this
                .global
                .tell(Subscribe {
                    topic: Pattern::new(pattern).expect("valid pattern"),
                    recipient: actor_ref.clone().recipient(),
                })
                .await;
        }
        tracing::debug!("MachineAdapter started");
        Ok(this)
    }
}

impl Message<Envelope> for MachineAdapter {
    type Reply = ();

    async fn handle(&mut self, msg: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        if let Some(home_broker) = self.broker_table.home() {
            let _ = home_broker
                .tell(Publish {
                    topic: msg.topic.clone(),
                    message: msg,
                })
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kameo::actor::Spawn;
    use kameo_actors::DeliveryStrategy;
    use qdos_system_api::msg::H3Cell;
    use qdos_system_api::system;
    use tokio::time::{timeout, Duration};

    const HOME_CELL: H3Cell = H3Cell(0x8a2a1072b59ffff);

    #[derive(Actor)]
    struct Sink(tokio::sync::mpsc::UnboundedSender<Envelope>);

    impl Message<Envelope> for Sink {
        type Reply = ();
        async fn handle(&mut self, msg: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
            let _ = self.0.send(msg);
        }
    }

    #[tokio::test]
    async fn bridges_machine_events_to_home_space() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let home_broker = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));

        let broker_table = BrokerTable::new();
        broker_table.insert(HOME_CELL, home_broker.clone());
        broker_table.set_home(HOME_CELL);

        // Subscribe a sink on the home broker to see bridged events
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Sink::spawn(Sink(tx));
        let _ = home_broker
            .tell(Subscribe {
                topic: Pattern::new("**").unwrap(),
                recipient: sink.recipient(),
            })
            .await;

        // Start the adapter
        let _adapter = MachineAdapter::spawn(MachineAdapter::new(
            global.clone(),
            broker_table,
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Publish a machine-domain event on global
        let _ = global
            .tell(Publish {
                topic: "system/ready".into(),
                message: Envelope::new("system/ready", system::Event::Ready),
            })
            .await;

        // Should appear on home broker
        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "system/ready");
    }

    #[tokio::test]
    async fn does_not_bridge_space_events() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let home_broker = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));

        let broker_table = BrokerTable::new();
        broker_table.insert(HOME_CELL, home_broker.clone());
        broker_table.set_home(HOME_CELL);

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Sink::spawn(Sink(tx));
        let _ = home_broker
            .tell(Subscribe {
                topic: Pattern::new("**").unwrap(),
                recipient: sink.recipient(),
            })
            .await;

        let _adapter = MachineAdapter::spawn(MachineAdapter::new(
            global.clone(),
            broker_table,
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Publish a space-domain event on global (should NOT be bridged)
        let _ = global
            .tell(Publish {
                topic: "aipe/created".into(),
                message: Envelope::new(
                    "aipe/created",
                    qdos_system_api::aipe::Msg::Event(
                        qdos_system_api::aipe::Event::Removed(qdos_system_api::msg::AipeId(1)),
                    ),
                ),
            })
            .await;

        // Publish a machine event after to prove the adapter is running
        let _ = global
            .tell(Publish {
                topic: "system/ready".into(),
                message: Envelope::new("system/ready", system::Event::Ready),
            })
            .await;

        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        // Should only see system/ready, not aipe/created
        assert_eq!(msg.topic, "system/ready");
    }
}
