use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::msg::p2p as p2p_msg;
use qdos_system_api::{Envelope, Msg, space};

use crate::BrokerRef;
use tokio::io;
use tokio::sync::mpsc;
use tracing::{debug, warn};

use super::SwarmCmd;
use crate::space::BrokerTable;

/// Handles `p2p::Request` messages from the global broker and dispatches them
/// to the swarm (for network operations) or to the space registry (for local
/// state changes like JoinSpace).
pub struct P2pHandler {
    broker: BrokerRef,
    swarm_tx: mpsc::UnboundedSender<SwarmCmd>,
    #[allow(dead_code)] // used by ListPeers once peer tracking is implemented
    broker_table: BrokerTable,
}

impl P2pHandler {
    pub fn new(
        broker: BrokerRef,
        swarm_tx: mpsc::UnboundedSender<SwarmCmd>,
        broker_table: BrokerTable,
    ) -> Self {
        Self {
            broker,
            swarm_tx,
            broker_table,
        }
    }
}

impl Actor for P2pHandler {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(this: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        let _ = this.broker.ask(qdos_broker::Subscribe {
            pattern: "p2p/*".into(),
            recipient: actor_ref.clone().recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.map_err(|e| io::Error::other(e.to_string()))?;
        debug!("P2pHandler started");
        Ok(this)
    }
}

impl Message<Arc<Envelope>> for P2pHandler {
    type Reply = ();

    async fn handle(&mut self, msg: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        let envelope = Arc::unwrap_or_clone(msg);
        let Msg::P2p(p2p_msg::Msg::Request(req)) = envelope.msg else {
            return;
        };
        match req {
            p2p_msg::Request::JoinSpace(cell) => {
                debug!("P2pHandler: JoinSpace {:016x}", cell.0);
                let _ = self
                    .broker
                    .tell(qdos_broker::Publish {
                        topic: "space/request".into(),
                        message: Envelope::new(
                            "space/request",
                            space::Msg::Request(space::Request::Join(cell)),
                        ),
                    })
                    .try_send();
            }
            p2p_msg::Request::LeaveSpace(cell) => {
                debug!("P2pHandler: LeaveSpace {:016x}", cell.0);
                let _ = self
                    .broker
                    .tell(qdos_broker::Publish {
                        topic: "space/request".into(),
                        message: Envelope::new(
                            "space/request",
                            space::Msg::Request(space::Request::Delete(cell)),
                        ),
                    })
                    .try_send();
            }
            p2p_msg::Request::ListPeers(cell) => {
                debug!("P2pHandler: ListPeers {:016x} (stub)", cell.0);
                let _ = self
                    .broker
                    .tell(qdos_broker::Publish {
                        topic: "p2p/response".into(),
                        message: Envelope::new(
                            "p2p/response",
                            p2p_msg::Msg::Response(p2p_msg::Response::Peers {
                                space: cell,
                                count: 0,
                            }),
                        ),
                    })
                    .try_send();
            }
            p2p_msg::Request::Broadcast { space, payload } => {
                debug!("P2pHandler: Broadcast to {:016x}", space.0);
                let envelope = Envelope::new(
                    "p2p/broadcast",
                    p2p_msg::Msg::Event(p2p_msg::Event::Received {
                        space,
                        peer: String::new(),
                        payload: payload.clone(),
                    }),
                );
                match rkyv::to_bytes::<rancor::Error>(&envelope) {
                    Ok(bytes) => {
                        let _ = self.swarm_tx.send(SwarmCmd::Publish {
                            cell: space,
                            data: bytes.to_vec(),
                        });
                    }
                    Err(e) => warn!("Failed to serialize broadcast: {e}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kameo::actor::Spawn;
    use qdos_system_api::msg::H3Cell;
    use tokio::time::{Duration, timeout};

    const CELL_A: H3Cell = H3Cell(0x8a2a1072b59ffff);

    #[tokio::test]
    async fn join_delegates_to_space_registry() {
        let broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let (swarm_tx, _swarm_rx) = mpsc::unbounded_channel();
        let broker_table = BrokerTable::new();

        let _handler =
            P2pHandler::spawn(P2pHandler::new(broker.clone(), swarm_tx, broker_table));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Subscribe to space/* to see the delegated request
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = crate::test_util::Sink::spawn(crate::test_util::Sink(tx));
        let _ = broker.ask(qdos_broker::Subscribe {
            pattern: "space/*".into(),
            recipient: sink.clone().recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.unwrap();

        // Publish JoinSpace request
        let _ = broker
            .tell(qdos_broker::Publish {
                topic: "p2p/request".into(),
                message: Envelope::new(
                    "p2p/request",
                    p2p_msg::Msg::Request(p2p_msg::Request::JoinSpace(CELL_A)),
                ),
            })
            .try_send();

        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "space/request");
        match &msg.msg {
            Msg::Space(space::Msg::Request(space::Request::Join(cell))) => {
                assert_eq!(*cell, CELL_A);
            }
            other => panic!("expected space::Request::Join, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn broadcast_sends_swarm_cmd() {
        let broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let (swarm_tx, mut swarm_rx) = mpsc::unbounded_channel();
        let broker_table = BrokerTable::new();

        let _handler =
            P2pHandler::spawn(P2pHandler::new(broker.clone(), swarm_tx, broker_table));
        tokio::time::sleep(Duration::from_millis(50)).await;

        let payload = vec![1, 2, 3, 4];
        let _ = broker
            .tell(qdos_broker::Publish {
                topic: "p2p/request".into(),
                message: Envelope::new(
                    "p2p/request",
                    p2p_msg::Msg::Request(p2p_msg::Request::Broadcast {
                        space: CELL_A,
                        payload: payload.clone(),
                    }),
                ),
            })
            .try_send();

        let cmd = timeout(Duration::from_millis(500), swarm_rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        match cmd {
            SwarmCmd::Publish { cell, data } => {
                assert_eq!(cell, CELL_A);
                assert!(!data.is_empty());
            }
            other => panic!("expected SwarmCmd::Publish, got {:?}", std::mem::discriminant(&other)),
        }
    }
}
