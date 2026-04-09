use core::ops::ControlFlow;
use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe, Unsubscribe};
use qdos_system_api::{ClientMsg, Envelope, ServerMsg, frame};
use std::os::unix::fs::PermissionsExt;
use std::{collections::HashMap, io, path::Path};
use tokio::{
    fs,
    net::{
        UnixListener, UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
};
use tracing::{debug, trace, warn};

/// The bridge allows clients in different processes to publish/subscribe
/// to messages of the system broker transparently.
///
/// Each connected client gets its own ClientProxy that forwards messages
/// to/from the external process using the ipc API.
const MAX_IPC_CLIENTS: usize = 64;

pub struct IpcBridge {
    broker: ActorRef<Broker<Envelope>>,
    broker_table: crate::space::BrokerTable,
    clients: HashMap<ActorId, ActorRef<ClientProxy>>,
}

struct Connected(UnixStream);

impl Actor for IpcBridge {
    type Args = (ActorRef<Broker<Envelope>>, crate::space::BrokerTable);
    type Error = io::Error;

    async fn on_start(
        (broker, broker_table): Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let sock = qdos_system_api::socket_path();
        let sock_path = Path::new(&sock);
        if let Some(parent) = sock_path.parent() {
            fs::create_dir_all(parent).await.ok();
        }
        fs::remove_file(sock_path).await.ok();

        let listener = UnixListener::bind(sock_path)?;

        // Restrict socket to owner+group only (0660). Processes must be in the
        // owning group to connect. Prevents unauthorized IPC access.
        let _ = std::fs::set_permissions(sock_path, std::fs::Permissions::from_mode(0o660));

        debug!("IPC listening on {sock}");

        tokio::spawn(async move {
            loop {
                let stream = match listener.accept().await {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        warn!("IPC accept error: {e}");
                        continue;
                    }
                };
                let _ = actor_ref.tell(Connected(stream)).await;
            }
        });

        Ok(Self {
            broker,
            broker_table,
            clients: HashMap::new(),
        })
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        for (_, proxy) in self.clients.drain() {
            let _ = proxy.stop_gracefully().await;
        }
        fs::remove_file(qdos_system_api::socket_path()).await.ok();
        debug!("IpcBridge stopped");
        Ok(())
    }

    async fn on_link_died(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        id: ActorId,
        _reason: ActorStopReason,
    ) -> Result<ControlFlow<ActorStopReason>, Self::Error> {
        if let Some(_proxy) = self.clients.remove(&id) {
            trace!("IPC client disconnected (proxy {id})");
        }
        Ok(ControlFlow::Continue(()))
    }
}

impl Message<Connected> for IpcBridge {
    type Reply = ();

    async fn handle(&mut self, Connected(stream): Connected, cx: &mut Context<Self, Self::Reply>) {
        if self.clients.len() >= MAX_IPC_CLIENTS {
            warn!("IPC connection rejected: max clients ({MAX_IPC_CLIENTS}) reached");
            drop(stream);
            return;
        }
        let proxy = ClientProxy::spawn((stream, self.broker.clone(), self.broker_table.clone()));
        cx.actor_ref().link(&proxy).await;
        let proxy_id = proxy.id();
        self.clients.insert(proxy_id, proxy.clone());
        trace!("IPC client connected (proxy {proxy_id})");
    }
}

struct ClientProxy {
    writer: OwnedWriteHalf,
}

impl Actor for ClientProxy {
    type Args = (
        UnixStream,
        ActorRef<Broker<Envelope>>,
        crate::space::BrokerTable,
    );
    type Error = io::Error;

    async fn on_start(
        (stream, broker, broker_table): Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let (reader, writer) = stream.into_split();
        tokio::spawn(async move {
            if let Err(e) =
                Self::read_client_messages(actor_ref.clone(), reader, broker, broker_table).await
            {
                if !benign(&e) {
                    warn!("IPC connection error: {e}");
                }
            }
            let _ = actor_ref.stop_gracefully().await;
        });
        Ok(ClientProxy { writer })
    }
}

impl Message<ServerMsg> for ClientProxy {
    type Reply = ();
    async fn handle(
        &mut self,
        msg: ServerMsg,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        if let Err(e) = frame::write(&mut self.writer, &msg).await
            && !benign(&e)
        {
            warn!("Proxy write error: {e}");
        }
    }
}

impl Message<Envelope> for ClientProxy {
    type Reply = ();
    async fn handle(&mut self, envelope: Envelope, cx: &mut Context<Self, Self::Reply>) {
        let _ = cx.actor_ref().tell(ServerMsg::Delivery(envelope)).await;
    }
}

impl ClientProxy {
    async fn read_client_messages(
        proxy_ref: ActorRef<Self>,
        mut reader: OwnedReadHalf,
        global_broker: ActorRef<Broker<Envelope>>,
        broker_table: crate::space::BrokerTable,
    ) -> io::Result<()> {
        // Default: use global broker (backward compat for clients that never SetContext).
        let mut active_broker = global_broker.clone();

        loop {
            let Some(msg) = frame::read(&mut reader).await? else {
                break;
            };
            match msg {
                ClientMsg::SetContext { space } => {
                    if space.0 == 0 {
                        // Reset to global broker.
                        let _ = active_broker
                            .tell(Unsubscribe {
                                topic: None,
                                actor_id: proxy_ref.id(),
                            })
                            .await;
                        active_broker = global_broker.clone();
                        let _ = proxy_ref.tell(ServerMsg::ContextSet(space)).await;
                    } else {
                        match broker_table.get(&space) {
                            Some(broker) => {
                                // Unsubscribe from the old broker.
                                let _ = active_broker
                                    .tell(Unsubscribe {
                                        topic: None,
                                        actor_id: proxy_ref.id(),
                                    })
                                    .await;
                                active_broker = broker;
                                let _ = proxy_ref.tell(ServerMsg::ContextSet(space)).await;
                            }
                            None => {
                                let _ = proxy_ref
                                    .tell(ServerMsg::Error(format!(
                                        "space {:016x} not found",
                                        space.0
                                    )))
                                    .await;
                            }
                        }
                    }
                }
                ClientMsg::Subscribe { pattern } => match Pattern::new(&pattern) {
                    Ok(pat) => {
                        let _ = active_broker
                            .tell(Subscribe {
                                topic: pat,
                                recipient: proxy_ref.clone().recipient(),
                            })
                            .await;
                        let _ = proxy_ref.tell(ServerMsg::Ack).await;
                    }
                    Err(e) => {
                        let _ = proxy_ref
                            .tell(ServerMsg::Error(format!("bad pattern: {e}")))
                            .await;
                    }
                },
                ClientMsg::Unsubscribe { pattern } => match Pattern::new(&pattern) {
                    Ok(pat) => {
                        let _ = active_broker
                            .tell(Unsubscribe {
                                topic: Some(pat),
                                actor_id: proxy_ref.id(),
                            })
                            .await;
                        let _ = proxy_ref.tell(ServerMsg::Ack).await;
                    }
                    Err(e) => {
                        let _ = proxy_ref
                            .tell(ServerMsg::Error(format!("bad pattern: {e}")))
                            .await;
                    }
                },
                ClientMsg::Publish(envelope) => {
                    if !is_allowed_publish_topic(&envelope.topic) {
                        tracing::warn!(
                            "ipc: publish denied for topic {}",
                            envelope.topic
                        );
                        let _ = proxy_ref
                            .tell(ServerMsg::Error(format!(
                                "publish denied: topic {:?}",
                                envelope.topic
                            )))
                            .await;
                        continue;
                    }
                    let _ = active_broker
                        .tell(Publish {
                            topic: envelope.topic.clone(),
                            message: envelope,
                        })
                        .await;
                }
            }
        }
        Ok(())
    }
}

/// Topics that IPC clients are allowed to publish to.
/// Clients may only send *requests*; event/status topics are daemon-internal.
fn is_allowed_publish_topic(topic: &str) -> bool {
    // Allow request-style topics where the daemon is the handler
    topic.ends_with("/request")
        || topic.starts_with("audio/")
        || (topic.starts_with("machine/")
            && matches!(
                topic,
                "machine/allocate" | "machine/release" | "machine/status"
            ))
        || topic == "space/request"
        || topic == "p2p/request"
        || topic == "system/shutdown"
        || topic == "system/reboot"
}

fn benign(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kameo::actor::Spawn;
    use kameo_actors::DeliveryStrategy;
    use qdos_system_api::msg::{AipeId, H3Cell};
    use qdos_system_api::{aipe, frame};
    use tokio::net::UnixStream;
    use tokio::time::{Duration, timeout};

    const TEST_CELL: H3Cell = H3Cell(0x8a2a1072b59ffff);

    #[tokio::test]
    async fn set_context_routes_to_space_broker() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let broker_table = crate::space::BrokerTable::new();

        // Create a space broker and register it in the table
        let sb = crate::space::broker::SpaceBroker::new(TEST_CELL, global.clone(), None);
        broker_table.insert(TEST_CELL, sb.local().clone());

        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, global.clone(), broker_table.clone()));

        let (mut reader, mut writer) = client_stream.into_split();

        // SetContext to the test space
        frame::write(&mut writer, &ClientMsg::SetContext { space: TEST_CELL })
            .await
            .unwrap();
        let resp: ServerMsg = frame::read(&mut reader).await.unwrap().unwrap();
        assert!(
            matches!(resp, ServerMsg::ContextSet(cell) if cell == TEST_CELL),
            "expected ContextSet, got {resp:?}"
        );

        // Subscribe — should go to space's local broker
        frame::write(
            &mut writer,
            &ClientMsg::Subscribe {
                pattern: "test/**".into(),
            },
        )
        .await
        .unwrap();
        let resp: ServerMsg = frame::read(&mut reader).await.unwrap().unwrap();
        assert!(matches!(resp, ServerMsg::Ack), "expected Ack, got {resp:?}");

        // Publish on the space's local broker → client should receive it
        let envelope = Envelope::new(
            "test/hello",
            aipe::Msg::Event(aipe::Event::Removed(AipeId(1))),
        );
        let _ = sb
            .local()
            .tell(kameo_actors::broker::Publish {
                topic: "test/hello".into(),
                message: envelope,
            })
            .await;

        let resp = timeout(
            Duration::from_millis(500),
            frame::read::<_, ServerMsg>(&mut reader),
        )
        .await
        .expect("timed out")
        .unwrap()
        .unwrap();
        match resp {
            ServerMsg::Delivery(env) => assert_eq!(env.topic, "test/hello"),
            other => panic!("expected Delivery, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn set_context_unknown_space_errors() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let broker_table = crate::space::BrokerTable::new();

        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, global, broker_table));

        let (mut reader, mut writer) = client_stream.into_split();

        let unknown = H3Cell(0xdeadbeef);
        frame::write(&mut writer, &ClientMsg::SetContext { space: unknown })
            .await
            .unwrap();
        let resp: ServerMsg = frame::read(&mut reader).await.unwrap().unwrap();
        assert!(
            matches!(resp, ServerMsg::Error(_)),
            "expected Error, got {resp:?}"
        );
    }

    #[tokio::test]
    async fn publish_without_context_goes_to_global() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let broker_table = crate::space::BrokerTable::new();

        // Subscribe a sink on the global broker
        use crate::test_util::Sink;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Sink::spawn(Sink(tx));
        let _ = global
            .tell(kameo_actors::broker::Subscribe {
                topic: Pattern::new("**").unwrap(),
                recipient: sink.recipient(),
            })
            .await;

        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, global, broker_table));

        let (_reader, mut writer) = client_stream.into_split();

        // Publish without SetContext — goes to global broker
        let envelope = Envelope::new(
            "aipe/request",
            aipe::Msg::Request(aipe::Request::List(None)),
        );
        frame::write(&mut writer, &ClientMsg::Publish(envelope))
            .await
            .unwrap();

        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "aipe/request");
    }

    /// Full vertical: IPC client → SetContext → publish aipe Create → AipeManager
    /// handles it → response delivered back to the IPC client.
    #[tokio::test]
    async fn full_vertical_ipc_create_aipe() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let broker_table = crate::space::BrokerTable::new();

        // Set up a space with its own broker and AipeManager
        let sb = crate::space::broker::SpaceBroker::new(TEST_CELL, global.clone(), None);
        broker_table.insert(TEST_CELL, sb.local().clone());

        let containers = crate::container::container_manager(global.clone());
        let _mgr = crate::aipe::AipeManager::spawn(crate::aipe::AipeManager::new(
            TEST_CELL,
            sb.local().clone(),
            containers,
        ));

        // Wait for AipeManager's subscription on the local broker
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Connect an IPC client
        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, global.clone(), broker_table.clone()));
        let (mut reader, mut writer) = client_stream.into_split();

        // SetContext
        frame::write(&mut writer, &ClientMsg::SetContext { space: TEST_CELL })
            .await
            .unwrap();
        let resp: ServerMsg = frame::read(&mut reader).await.unwrap().unwrap();
        assert!(matches!(resp, ServerMsg::ContextSet(_)));

        // Subscribe to aipe responses
        frame::write(
            &mut writer,
            &ClientMsg::Subscribe {
                pattern: "aipe/**".into(),
            },
        )
        .await
        .unwrap();
        let resp: ServerMsg = frame::read(&mut reader).await.unwrap().unwrap();
        assert!(matches!(resp, ServerMsg::Ack));

        // Publish a Create request
        let create = aipe::CreateAipe {
            username: "vertical-test".into(),
            bio: "end-to-end".into(),
            space: TEST_CELL,
            cell: None,
            skills: vec![],
            spawned_by: None,
        };
        let envelope = Envelope::new(
            "aipe/request",
            aipe::Msg::Request(aipe::Request::Create(create)),
        );
        frame::write(&mut writer, &ClientMsg::Publish(envelope))
            .await
            .unwrap();

        // Collect responses — we expect Created event and Info response
        let mut got_created = false;
        let mut got_info = false;
        for _ in 0..5 {
            let resp = timeout(
                Duration::from_millis(500),
                frame::read::<_, ServerMsg>(&mut reader),
            )
            .await;
            let Ok(Ok(Some(ServerMsg::Delivery(env)))) = resp else {
                break;
            };
            match &env.msg {
                qdos_system_api::Msg::Aipe(aipe::Msg::Event(aipe::Event::Created(info))) => {
                    assert_eq!(info.username, "vertical-test");
                    got_created = true;
                }
                qdos_system_api::Msg::Aipe(aipe::Msg::Response(aipe::Response::Info(info))) => {
                    assert_eq!(info.username, "vertical-test");
                    got_info = true;
                }
                _ => {}
            }
            if got_created && got_info {
                break;
            }
        }
        assert!(got_created, "should receive aipe/created event");
        assert!(got_info, "should receive aipe info response");
    }
}
