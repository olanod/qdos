use core::ops::ControlFlow;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;

use conduits::channel::ScmChannel;
use kameo::prelude::*;
use qdos_system_api::{ClientMsg, Envelope, ServerMsg};
use std::os::unix::fs::PermissionsExt;
use std::{collections::HashMap, io, path::Path};

use crate::surface::SurfaceManager;
use crate::BrokerRef;
use qdos_broker::SubscriptionId;
use tokio::{
    fs,
    net::{UnixListener, UnixStream},
};
use tracing::{debug, trace, warn};

/// SCM_RIGHTS-aware channel from the daemon's perspective: we send
/// `ServerMsg`, receive `ClientMsg`. Cheap to clone — the underlying
/// stream is `Arc`'d, and the channel serialises sends/recvs with
/// internal mutexes so a reader task and the actor's send-side handle
/// can share one connection.
type IpcChannel = ScmChannel<ServerMsg, ClientMsg>;

/// A surface request routed directly from a `ClientProxy` to the
/// `SurfaceManager`, carrying the source `ActorRef` so the manager can
/// reply with fds attached. Bypasses the broker (which can't carry
/// `OwnedFd`).
///
/// `fds` is any file descriptors the client attached to the request
/// frame via SCM_RIGHTS — typically a pixel-ring memfd referenced by
/// `Content::Pixels { ring: ConduitHandle(0), .. }`.
pub struct SurfaceReq {
    pub source: ActorRef<ClientProxy>,
    pub envelope: Envelope,
    pub fds: Vec<OwnedFd>,
}

/// Register a `ClientProxy` as a renderer-style subscriber of
/// `surface/*` broadcasts. SurfaceManager fans out Event::* directly
/// to registered subscribers with attached fds where applicable —
/// the broker doesn't carry fds, so this side-channels around it.
pub struct RegisterSurfaceSubscriber {
    pub proxy: ActorRef<ClientProxy>,
}

/// Drop a previously-registered subscriber. Sent when its connection
/// closes.
pub struct UnregisterSurfaceSubscriber {
    pub id: ActorId,
}

/// The bridge allows clients in different processes to publish/subscribe
/// to messages of the system broker transparently.
///
/// Each connected client gets its own ClientProxy that forwards messages
/// to/from the external process using the ipc API.
const MAX_IPC_CLIENTS: usize = 64;

pub struct IpcBridge {
    broker: BrokerRef,
    broker_table: crate::space::BrokerTable,
    surfaces: ActorRef<SurfaceManager>,
    clients: HashMap<ActorId, ActorRef<ClientProxy>>,
}

struct Connected(UnixStream);

impl Actor for IpcBridge {
    type Args = (BrokerRef, crate::space::BrokerTable, ActorRef<SurfaceManager>);
    type Error = io::Error;

    async fn on_start(
        (broker, broker_table, surfaces): Self::Args,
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
            surfaces,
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
        // Whether or not the proxy was registered as a surface
        // subscriber, telling SurfaceManager is cheap (no-op on miss).
        let _ = self.surfaces.tell(UnregisterSurfaceSubscriber { id }).try_send();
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
        let proxy = ClientProxy::spawn((
            stream,
            self.broker.clone(),
            self.broker_table.clone(),
            self.surfaces.clone(),
        ));
        cx.actor_ref().link(&proxy).await;
        let proxy_id = proxy.id();
        self.clients.insert(proxy_id, proxy.clone());
        trace!("IPC client connected (proxy {proxy_id})");
    }
}

pub struct ClientProxy {
    chan: IpcChannel,
}

impl Actor for ClientProxy {
    type Args = (
        UnixStream,
        BrokerRef,
        crate::space::BrokerTable,
        ActorRef<SurfaceManager>,
    );
    type Error = io::Error;

    async fn on_start(
        (stream, broker, broker_table, surfaces): Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let chan = IpcChannel::from_stream(stream);
        let reader_chan = chan.clone();
        tokio::spawn(async move {
            if let Err(e) = Self::read_client_messages(
                actor_ref.clone(),
                reader_chan,
                broker,
                broker_table,
                surfaces,
            )
            .await
                && !benign(&e)
            {
                warn!("IPC connection error: {e}");
            }
            let _ = actor_ref.stop_gracefully().await;
        });
        Ok(ClientProxy { chan })
    }
}

impl Message<ServerMsg> for ClientProxy {
    type Reply = ();
    async fn handle(
        &mut self,
        msg: ServerMsg,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        if let Err(e) = self.chan.send(&msg).await
            && !benign(&e)
        {
            warn!("Proxy write error: {e}");
        }
    }
}

/// A `ServerMsg` plus optional fds to attach via `SCM_RIGHTS`.
/// `fds` is empty for plain responses; non-empty when carrying a
/// conduit (e.g. `Response::Declared`'s input channel).
pub struct ServerMsgWithFds {
    pub msg: ServerMsg,
    pub fds: Vec<OwnedFd>,
}

impl Message<ServerMsgWithFds> for ClientProxy {
    type Reply = ();
    async fn handle(
        &mut self,
        ServerMsgWithFds { msg, fds }: ServerMsgWithFds,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        let borrowed: Vec<_> = fds.iter().map(|f| f.as_fd()).collect();
        if let Err(e) = self.chan.send_with_fds(&msg, &borrowed).await
            && !benign(&e)
        {
            warn!("Proxy write error: {e}");
        }
    }
}

/// Broker delivers `Arc<Envelope>` to subscribed actors.
impl Message<Arc<Envelope>> for ClientProxy {
    type Reply = ();
    async fn handle(
        &mut self,
        env: Arc<Envelope>,
        _ctx: &mut Context<Self, Self::Reply>,
    ) {
        let env = Arc::unwrap_or_clone(env);
        if let Err(e) = self.chan.send(&ServerMsg::Delivery(env)).await
            && !benign(&e)
        {
            warn!("Proxy write error: {e}");
        }
    }
}

impl ClientProxy {
    async fn read_client_messages(
        proxy_ref: ActorRef<Self>,
        chan: IpcChannel,
        global_broker: BrokerRef,
        broker_table: crate::space::BrokerTable,
        surfaces: ActorRef<SurfaceManager>,
    ) -> io::Result<()> {
        // Default: use global broker (backward compat for clients that never SetContext).
        let mut active_broker = global_broker.clone();
        // Track subscription IDs so we can unsubscribe.
        let mut sub_ids: Vec<SubscriptionId> = Vec::new();

        loop {
            // recv_with_fds keeps fds attached to *this* frame paired
            // with the message, instead of buffering them into
            // pending_fds where a later drain might mis-associate
            // them. Surface declarations may carry a pixel-ring memfd
            // here.
            let Some((msg, mut frame_fds)) = chan.recv_with_fds().await? else {
                break;
            };
            match msg {
                ClientMsg::SetContext { space } => {
                    if space.0 == 0 {
                        // Unsubscribe all from old broker.
                        for id in sub_ids.drain(..) {
                            let _ = active_broker.tell(qdos_broker::Unsubscribe { id }).try_send();
                        }
                        active_broker = global_broker.clone();
                        let _ = proxy_ref.tell(ServerMsg::ContextSet(space)).await;
                    } else {
                        match broker_table.get(&space) {
                            Some(broker) => {
                                // Unsubscribe all from old broker.
                                for id in sub_ids.drain(..) {
                                    let _ = active_broker.tell(qdos_broker::Unsubscribe { id }).try_send();
                                }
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
                ClientMsg::Subscribe { pattern } => {
                    // Validate the pattern
                    if glob::Pattern::new(&pattern).is_err() {
                        let _ = proxy_ref
                            .tell(ServerMsg::Error(format!("bad pattern: {pattern}")))
                            .await;
                        continue;
                    }
                    // Surface events fan out via SurfaceManager's
                    // direct-tell side channel (broker can't carry
                    // fds). Register this proxy as a subscriber once;
                    // SurfaceManager dedupes on ActorId.
                    if pattern.starts_with("surface/") {
                        let _ = surfaces
                            .tell(RegisterSurfaceSubscriber {
                                proxy: proxy_ref.clone(),
                            })
                            .try_send();
                    }
                    // Reliable delivery for IPC clients: the socket is the
                    // single consumer, so dropped messages break request/
                    // response flows. Per-subscriber queue absorbs bursts.
                    match active_broker.ask(qdos_broker::Subscribe {
                        pattern: pattern.clone(),
                        recipient: proxy_ref.clone().recipient(),
                        policy: qdos_broker::Policy::Reliable,
                    }).await {
                        Ok(id) => {
                            sub_ids.push(id);
                            let _ = proxy_ref.tell(ServerMsg::Ack).await;
                        }
                        Err(_) => {
                            let _ = proxy_ref.tell(ServerMsg::Error(format!("subscribe failed: {pattern}"))).await;
                        }
                    }
                }
                ClientMsg::Unsubscribe { pattern } => {
                    if glob::Pattern::new(&pattern).is_err() {
                        let _ = proxy_ref
                            .tell(ServerMsg::Error(format!("bad pattern: {pattern}")))
                            .await;
                        continue;
                    }
                    // Unsubscribe the most recently added subscription.
                    // A more precise impl would track pattern→id.
                    if let Some(id) = sub_ids.pop() {
                        let _ = active_broker.tell(qdos_broker::Unsubscribe { id }).try_send();
                    }
                    let _ = proxy_ref.tell(ServerMsg::Ack).await;
                }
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
                    // surface/request bypasses the broker: SurfaceManager
                    // needs the source ClientProxy ref to direct-tell
                    // fd-bearing responses on the connection that asked.
                    // Broadcasts (Event::*) still go through the broker.
                    if envelope.topic == "surface/request" {
                        let fds = std::mem::take(&mut frame_fds);
                        // .send().await rather than try_send: a Full
                        // mailbox would otherwise drop the inbound fds
                        // (pixel-ring memfd etc.) and the client would
                        // wait forever for a response. Backpressuring
                        // the read loop is the better failure mode.
                        if let Err(e) = surfaces
                            .tell(SurfaceReq {
                                source: proxy_ref.clone(),
                                envelope,
                                fds,
                            })
                            .send()
                            .await
                        {
                            warn!("surface: forward to manager failed: {e}");
                        }
                        continue;
                    }
                    if !frame_fds.is_empty() {
                        warn!(
                            "ipc: dropping {} fd(s) attached to non-surface publish on {:?}",
                            frame_fds.len(),
                            envelope.topic
                        );
                    }
                    let topic = envelope.topic.clone();
                    let _ = active_broker
                        .tell(qdos_broker::Publish { topic, message: envelope })
                        .try_send();
                }
            }
        }
        // Cleanup: unsubscribe all on disconnect.
        for id in sub_ids {
            let _ = active_broker.tell(qdos_broker::Unsubscribe { id }).try_send();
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
    use qdos_system_api::msg::{AipeId, H3Cell};
    use qdos_system_api::{Envelope, aipe, frame};
    use tokio::net::UnixStream;
    use tokio::time::{Duration, timeout};

    const TEST_CELL: H3Cell = H3Cell(0x8a2a1072b59ffff);

    fn surfaces_for(broker: BrokerRef) -> ActorRef<SurfaceManager> {
        SurfaceManager::spawn(SurfaceManager::new(broker))
    }

    #[tokio::test]
    async fn set_context_routes_to_space_broker() {
        let global = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let broker_table = crate::space::BrokerTable::new();

        // Create a space broker and register it in the table
        let sb = crate::space::broker::SpaceBroker::new(TEST_CELL, global.clone(), None);
        broker_table.insert(TEST_CELL, sb.local().clone());

        let surfaces = surfaces_for(global.clone());
        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, global.clone(), broker_table.clone(), surfaces));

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

        // Publish on the space's local broker -> client should receive it
        let envelope = Envelope::new(
            "test/hello",
            aipe::Msg::Event(aipe::Event::Removed(AipeId(1))),
        );
        let _ = sb
            .local()
            .tell(qdos_broker::Publish { topic: "test/hello".into(), message: envelope })
            .try_send();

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
        let global = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let broker_table = crate::space::BrokerTable::new();

        let surfaces = surfaces_for(global.clone());
        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, global, broker_table, surfaces));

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
        let global = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let broker_table = crate::space::BrokerTable::new();

        // Subscribe on the global broker via sink
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = crate::test_util::Sink::spawn(crate::test_util::Sink(tx));
        let _ = global.ask(qdos_broker::Subscribe {
            pattern: "**".into(),
            recipient: sink.clone().recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.unwrap();

        let surfaces = surfaces_for(global.clone());
        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, global, broker_table, surfaces));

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

    /// Full vertical: IPC client -> SetContext -> publish aipe Create -> AipeManager
    /// handles it -> response delivered back to the IPC client.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "racy under sync broker — needs synchronization primitive for drain tasks"]
    async fn full_vertical_ipc_create_aipe() {
        let global = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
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

        // Wait for AipeManager's drain task to subscribe on the local broker
        tokio::time::sleep(Duration::from_millis(200)).await;

        // Connect an IPC client
        let surfaces = surfaces_for(global.clone());
        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, global.clone(), broker_table.clone(), surfaces));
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
                Duration::from_millis(1000),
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
