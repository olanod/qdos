pub mod handler;
pub mod identity;
pub mod topic;

use std::collections::HashSet;
use std::time::Duration;

use kameo_actors::broker::{Broker, Publish};
use libp2p::futures::StreamExt;
use libp2p::{
    Multiaddr, PeerId, Swarm, SwarmBuilder,
    gossipsub::{self, MessageAuthenticity},
    identify, mdns, noise,
    swarm::SwarmEvent,
    tcp, yamux,
};
use qdos_system_api::Envelope;
use qdos_system_api::msg::H3Cell;
use qdos_system_api::msg::p2p as p2p_msg;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

/// Commands sent from SpaceBrokers to the swarm task.
pub enum SwarmCmd {
    Subscribe(H3Cell),
    Unsubscribe(H3Cell),
    Publish { cell: H3Cell, data: Vec<u8> },
}

/// Events sent from the swarm task back to the system.
pub enum P2pEvent {
    Received {
        cell: H3Cell,
        peer: String,
        data: Vec<u8>,
    },
    PeerDiscovered {
        peer: String,
        addrs: Vec<Multiaddr>,
    },
    PeerExpired {
        peer: String,
    },
    /// A remote peer subscribed to a space topic.
    SpaceDiscovered {
        cell: H3Cell,
        peer: String,
    },
    /// A remote peer unsubscribed from a space topic.
    SpaceLost {
        cell: H3Cell,
        peer: String,
    },
    /// Identify protocol received peer info.
    PeerIdentified {
        peer: String,
        agent_version: String,
        observed_addr: String,
    },
}

#[derive(libp2p::swarm::NetworkBehaviour)]
struct QdosBehaviour {
    gossipsub: gossipsub::Behaviour,
    mdns: mdns::tokio::Behaviour,
    identify: identify::Behaviour,
}

/// Spawn the libp2p swarm as a background tokio task.
/// Returns a channel pair for commands and events.
pub async fn spawn_swarm() -> (
    mpsc::UnboundedSender<SwarmCmd>,
    mpsc::UnboundedReceiver<P2pEvent>,
) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();

    let keypair = identity::load_or_create().await;
    let peer_id = PeerId::from(keypair.public());
    info!("P2P local peer ID: {peer_id}");

    let swarm = SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_tcp(
            tcp::Config::default(),
            noise::Config::new,
            yamux::Config::default,
        )
        .expect("tcp transport")
        .with_behaviour(|key| {
            let gossipsub_config = gossipsub::ConfigBuilder::default()
                .heartbeat_interval(Duration::from_secs(1))
                .validation_mode(gossipsub::ValidationMode::Strict)
                .build()
                .expect("gossipsub config");

            let gossipsub = gossipsub::Behaviour::new(
                MessageAuthenticity::Signed(key.clone()),
                gossipsub_config,
            )
            .expect("gossipsub behaviour");

            let mdns =
                mdns::tokio::Behaviour::new(mdns::Config::default(), key.public().to_peer_id())
                    .expect("mdns behaviour");

            let identify = identify::Behaviour::new(
                identify::Config::new("/qdos/0.1.0".into(), key.public())
                    .with_agent_version("qdos/0.1.0".into()),
            );

            QdosBehaviour {
                gossipsub,
                mdns,
                identify,
            }
        })
        .expect("swarm behaviour")
        .build();

    tokio::spawn(run_swarm(swarm, cmd_rx, event_tx));
    (cmd_tx, event_rx)
}

/// Spawn a background task that drains P2pEvent and publishes to brokers.
///
/// Gossipsub messages are deserialized back to their original `Envelope` and
/// published on the space's local broker (via BrokerTable lookup) so per-space
/// actors (AipeManager) see remote messages. Peer discovery/expiry events go
/// to the global broker.
pub fn drain_swarm_events(
    mut rx: mpsc::UnboundedReceiver<P2pEvent>,
    broker: kameo::prelude::ActorRef<Broker<Envelope>>,
    broker_table: crate::space::BrokerTable,
) {
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            match event {
                P2pEvent::PeerDiscovered { peer, addrs } => {
                    info!(
                        "P2P peer discovered: {peer} at {}",
                        addrs.first().map(|a| a.to_string()).unwrap_or_default()
                    );
                    let _ = broker
                        .tell(Publish {
                            topic: "p2p/peer_discovered".into(),
                            message: Envelope::new(
                                "p2p/peer_discovered",
                                p2p_msg::Msg::Event(p2p_msg::Event::PeerDiscovered { peer }),
                            ),
                        })
                        .await;
                }
                P2pEvent::PeerExpired { peer } => {
                    info!("P2P peer expired: {peer}");
                    let _ = broker
                        .tell(Publish {
                            topic: "p2p/peer_expired".into(),
                            message: Envelope::new(
                                "p2p/peer_expired",
                                p2p_msg::Msg::Event(p2p_msg::Event::PeerExpired { peer }),
                            ),
                        })
                        .await;
                }
                P2pEvent::SpaceDiscovered { cell, peer } => {
                    info!("Space discovered: {:016x} via peer {peer}", cell.0);
                    let _ = broker
                        .tell(Publish {
                            topic: "p2p/space_discovered".into(),
                            message: Envelope::new(
                                "p2p/space_discovered",
                                p2p_msg::Msg::Event(p2p_msg::Event::SpaceDiscovered {
                                    space: cell,
                                    peer,
                                }),
                            ),
                        })
                        .await;
                }
                P2pEvent::SpaceLost { cell, peer } => {
                    debug!("Space lost: {:016x} via peer {peer}", cell.0);
                    let _ = broker
                        .tell(Publish {
                            topic: "p2p/space_lost".into(),
                            message: Envelope::new(
                                "p2p/space_lost",
                                p2p_msg::Msg::Event(p2p_msg::Event::SpaceLost {
                                    space: cell,
                                    peer,
                                }),
                            ),
                        })
                        .await;
                }
                P2pEvent::PeerIdentified {
                    peer,
                    agent_version,
                    observed_addr,
                } => {
                    info!("P2P peer identified: {peer} agent={agent_version}");
                    let _ = broker
                        .tell(Publish {
                            topic: "p2p/peer_identified".into(),
                            message: Envelope::new(
                                "p2p/peer_identified",
                                p2p_msg::Msg::Event(p2p_msg::Event::PeerIdentified {
                                    peer,
                                    agent_version,
                                    observed_addr,
                                }),
                            ),
                        })
                        .await;
                }
                P2pEvent::Received { cell, peer, data } => {
                    match rkyv::from_bytes::<Envelope, rancor::Error>(&data) {
                        Ok(envelope) => {
                            info!(
                                "gossipsub: received {:?} on space {:016x} from {peer}",
                                envelope.topic, cell.0
                            );
                            // Route to the space's local broker so per-space
                            // actors (AipeManager) see remote messages directly.
                            let target = broker_table.get(&cell).unwrap_or_else(|| broker.clone());
                            let topic = envelope.topic.clone();
                            let _ = target
                                .tell(Publish {
                                    topic,
                                    message: envelope,
                                })
                                .await;
                        }
                        Err(e) => {
                            warn!(
                                "gossipsub: failed to deserialize {} bytes from {peer} on space {:016x}: {e}",
                                data.len(),
                                cell.0
                            );
                        }
                    }
                }
            }
        }
        debug!("Swarm event drain task exiting");
    });
}

async fn run_swarm(
    mut swarm: Swarm<QdosBehaviour>,
    mut cmd_rx: mpsc::UnboundedReceiver<SwarmCmd>,
    event_tx: mpsc::UnboundedSender<P2pEvent>,
) {
    // Listen on all interfaces, OS-assigned port
    if let Err(e) = swarm.listen_on("/ip4/0.0.0.0/tcp/0".parse().unwrap()) {
        warn!("Failed to start swarm listener: {e}");
        return;
    }

    let mut known_peers: HashSet<PeerId> = HashSet::new();
    // Map gossipsub topic hashes back to H3 cells
    let mut topic_cells: std::collections::HashMap<gossipsub::TopicHash, H3Cell> =
        std::collections::HashMap::new();

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    SwarmCmd::Subscribe(cell) => {
                        let t = topic::space_topic(cell);
                        topic_cells.insert(t.hash(), cell);
                        if let Err(e) = swarm.behaviour_mut().gossipsub.subscribe(&t) {
                            warn!("gossipsub subscribe error: {e}");
                        } else {
                            debug!("gossipsub: subscribed to {:016x}", cell.0);
                        }
                    }
                    SwarmCmd::Unsubscribe(cell) => {
                        let t = topic::space_topic(cell);
                        topic_cells.remove(&t.hash());
                        if let Err(e) = swarm.behaviour_mut().gossipsub.unsubscribe(&t) {
                            warn!("gossipsub unsubscribe error: {e}");
                        }
                    }
                    SwarmCmd::Publish { cell, data } => {
                        let t = topic::space_topic(cell);
                        if let Err(e) = swarm.behaviour_mut().gossipsub.publish(t, data) {
                            debug!("gossipsub publish to {:016x}: {e}", cell.0);
                        }
                    }
                }
            }
            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::Behaviour(QdosBehaviourEvent::Gossipsub(
                        gossipsub::Event::Message { message, .. }
                    )) => {
                        let peer = message.source
                            .map(|p| p.to_string())
                            .unwrap_or_default();
                        if let Some(&cell) = topic_cells.get(&message.topic) {
                            let _ = event_tx.send(P2pEvent::Received {
                                cell,
                                peer,
                                data: message.data,
                            });
                        }
                    }
                    SwarmEvent::Behaviour(QdosBehaviourEvent::Gossipsub(
                        gossipsub::Event::Subscribed { peer_id, topic }
                    )) => {
                        if let Some(cell) = topic::cell_from_topic(&topic) {
                            info!("gossipsub: peer {peer_id} subscribed to space {:016x}", cell.0);
                            let _ = event_tx.send(P2pEvent::SpaceDiscovered {
                                cell,
                                peer: peer_id.to_string(),
                            });
                        }
                    }
                    SwarmEvent::Behaviour(QdosBehaviourEvent::Gossipsub(
                        gossipsub::Event::Unsubscribed { peer_id, topic }
                    )) => {
                        if let Some(cell) = topic::cell_from_topic(&topic) {
                            debug!("gossipsub: peer {peer_id} unsubscribed from space {:016x}", cell.0);
                            let _ = event_tx.send(P2pEvent::SpaceLost {
                                cell,
                                peer: peer_id.to_string(),
                            });
                        }
                    }
                    SwarmEvent::Behaviour(QdosBehaviourEvent::Mdns(
                        mdns::Event::Discovered(peers)
                    )) => {
                        for (peer_id, addr) in peers {
                            if known_peers.insert(peer_id) {
                                info!("mDNS discovered peer: {peer_id} at {addr}");
                                swarm.behaviour_mut().gossipsub.add_explicit_peer(&peer_id);
                                // Dial the peer to establish a connection for gossipsub.
                                if let Err(e) = swarm.dial(addr.clone()) {
                                    warn!("Failed to dial {peer_id}: {e}");
                                }
                                let _ = event_tx.send(P2pEvent::PeerDiscovered {
                                    peer: peer_id.to_string(),
                                    addrs: vec![addr],
                                });
                            }
                        }
                    }
                    SwarmEvent::Behaviour(QdosBehaviourEvent::Mdns(
                        mdns::Event::Expired(peers)
                    )) => {
                        for (peer_id, _) in peers {
                            if known_peers.remove(&peer_id) {
                                debug!("mDNS peer expired: {peer_id}");
                                swarm.behaviour_mut().gossipsub.remove_explicit_peer(&peer_id);
                                let _ = event_tx.send(P2pEvent::PeerExpired {
                                    peer: peer_id.to_string(),
                                });
                            }
                        }
                    }
                    SwarmEvent::Behaviour(QdosBehaviourEvent::Identify(
                        identify::Event::Received { peer_id, info, .. }
                    )) => {
                        info!("identify: {peer_id} agent={}", info.agent_version);
                        let _ = event_tx.send(P2pEvent::PeerIdentified {
                            peer: peer_id.to_string(),
                            agent_version: info.agent_version,
                            observed_addr: info.observed_addr.to_string(),
                        });
                    }
                    SwarmEvent::NewListenAddr { address, .. } => {
                        info!("P2P listening on {address}");
                    }
                    _ => {}
                }
            }
        }
    }
    debug!("Swarm task exiting");
}
