use core::ops::ControlFlow;
use std::sync::Arc;

use conduits::channel::ScmChannel;
use kameo::prelude::*;
use qdos_system_api::{ClientMsg, Envelope, Msg, ServerMsg, msg::log};
use std::os::unix::fs::PermissionsExt;
use std::{collections::HashMap, io, path::Path};

use crate::BrokerRef;
use qdos_broker::SubscriptionId;
use tokio::{
    fs,
    net::{UnixListener, UnixStream},
    sync::mpsc,
};
use tracing::{debug, trace, warn};

/// SCM_RIGHTS-aware channel from the daemon's perspective: we send
/// `ServerMsg`, receive `ClientMsg`. Cheap to clone — the underlying
/// stream is `Arc`'d, and the channel serialises sends/recvs with
/// internal mutexes so a reader task and the actor's send-side handle
/// can share one connection.
type IpcChannel = ScmChannel<ServerMsg, ClientMsg>;

const MAX_IPC_CLIENTS: usize = 64;

/// What a client may ask of the daemon besides log queries, which its proxy answers.
#[derive(Debug, PartialEq)]
pub enum Request {
    Shutdown,
    Reboot,
}

/// The bridge lets clients in other processes subscribe to the system broker's
/// events and send requests.
///
/// Each connected client gets its own ClientProxy that forwards messages
/// to/from the external process using the ipc API.
pub struct IpcBridge {
    broker: BrokerRef,
    requests: mpsc::Sender<Request>,
    clients: HashMap<ActorId, ActorRef<ClientProxy>>,
}

struct Connected(UnixStream);

impl Actor for IpcBridge {
    type Args = (BrokerRef, mpsc::Sender<Request>);
    type Error = io::Error;

    async fn on_start(
        (broker, requests): Self::Args,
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
            requests,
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
        if self.clients.remove(&id).is_some() {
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
        let proxy = ClientProxy::spawn((stream, self.broker.clone(), self.requests.clone()));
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
    type Args = (UnixStream, BrokerRef, mpsc::Sender<Request>);
    type Error = io::Error;

    async fn on_start(
        (stream, broker, requests): Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let chan = IpcChannel::from_stream(stream);
        let reader_chan = chan.clone();
        tokio::spawn(async move {
            if let Err(e) =
                Self::read_client_messages(actor_ref.clone(), reader_chan, broker, requests).await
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
        broker: BrokerRef,
        requests: mpsc::Sender<Request>,
    ) -> io::Result<()> {
        // Track subscription IDs so we can unsubscribe.
        let mut sub_ids: Vec<SubscriptionId> = Vec::new();

        loop {
            // recv_with_fds keeps fds attached to *this* frame paired with
            // the message. No client request carries fds today, so any are
            // dropped (closed) at the end of the iteration.
            let Some((msg, frame_fds)) = chan.recv_with_fds().await? else {
                break;
            };
            if !frame_fds.is_empty() {
                warn!("ipc: dropping {} fd(s) attached to a client frame", frame_fds.len());
            }
            match msg {
                ClientMsg::Subscribe { pattern } => {
                    // Validate the pattern
                    if glob::Pattern::new(&pattern).is_err() {
                        let _ = proxy_ref
                            .tell(ServerMsg::Error(format!("bad pattern: {pattern}")))
                            .await;
                        continue;
                    }
                    // Reliable delivery for IPC clients: the socket is the
                    // single consumer, so dropped messages break request/
                    // response flows. Per-subscriber queue absorbs bursts.
                    match broker.ask(qdos_broker::Subscribe {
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
                        let _ = broker.tell(qdos_broker::Unsubscribe { id }).try_send();
                    }
                    let _ = proxy_ref.tell(ServerMsg::Ack).await;
                }
                ClientMsg::Publish(envelope) => {
                    if let Some(reply) = answer(envelope, &requests) {
                        let _ = proxy_ref.tell(reply).await;
                    }
                }
            }
        }
        // Cleanup: unsubscribe all on disconnect.
        for id in sub_ids {
            let _ = broker.tell(qdos_broker::Unsubscribe { id }).try_send();
        }
        Ok(())
    }
}

/// Turns a client's publish into a request; it never reaches the broker. A
/// shutdown or reboot gets no reply (one is enough, so a full queue drops it), a
/// log query is answered to this client only, anything else is denied.
fn answer(envelope: Envelope, requests: &mpsc::Sender<Request>) -> Option<ServerMsg> {
    let request = match (envelope.topic.as_str(), envelope.msg) {
        ("system/shutdown", _) => Request::Shutdown,
        ("system/reboot", _) => Request::Reboot,
        ("log/request", Msg::Log(log::Msg::Request(log::Request::Query(filter)))) => {
            let entries = crate::logs::query(&filter);
            let response = log::Msg::Response(log::Response::Entries(entries));
            return Some(ServerMsg::Delivery(Envelope::new("log/response", response)));
        }
        (topic, _) => {
            warn!("ipc: publish denied for topic {topic}");
            return Some(ServerMsg::Error(format!("publish denied: topic {topic:?}")));
        }
    };
    let _ = requests.try_send(request);
    None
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
    use qdos_system_api::{frame, network, system as sys_msg};
    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::time::{Duration, timeout};

    struct Client {
        reader: OwnedReadHalf,
        writer: OwnedWriteHalf,
        _proxy: ActorRef<ClientProxy>,
    }

    impl Client {
        fn connect(broker: &BrokerRef, requests: &mpsc::Sender<Request>) -> Self {
            let (client, proxy) = UnixStream::pair().unwrap();
            let proxy = ClientProxy::spawn((proxy, broker.clone(), requests.clone()));
            let (reader, writer) = client.into_split();
            Client { reader, writer, _proxy: proxy }
        }

        async fn send(&mut self, msg: ClientMsg) {
            frame::write(&mut self.writer, &msg).await.unwrap();
        }

        async fn publish(&mut self, topic: &str, msg: impl Into<Msg>) {
            self.send(ClientMsg::Publish(Envelope::new(topic, msg))).await;
        }

        /// The next frame, if one arrives within `wait`.
        async fn read(&mut self, wait: Duration) -> Option<ServerMsg> {
            timeout(wait, frame::read(&mut self.reader)).await.ok().map(|r| r.unwrap().unwrap())
        }

        async fn subscribe(&mut self, pattern: &str) {
            self.send(ClientMsg::Subscribe { pattern: pattern.into() }).await;
            let reply = self.read(Duration::from_millis(500)).await;
            assert!(matches!(reply, Some(ServerMsg::Ack)), "expected Ack, got {reply:?}");
        }
    }

    const QUIET: Duration = Duration::from_millis(200);

    fn setup() -> (BrokerRef, mpsc::Sender<Request>, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(4);
        (qdos_broker::Broker::spawn(qdos_broker::Broker::new()), tx, rx)
    }

    fn query() -> log::Msg {
        log::Msg::Request(log::Request::Query(log::Filter::default()))
    }

    #[tokio::test]
    async fn subscribe_then_receive_delivery() {
        let (broker, tx, _rx) = setup();
        let mut client = Client::connect(&broker, &tx);
        client.subscribe("system/*").await;

        let message = Envelope::new("system/ready", sys_msg::Event::Ready);
        let _ = broker.tell(qdos_broker::Publish { topic: "system/ready".into(), message }).try_send();

        match client.read(Duration::from_millis(500)).await {
            Some(ServerMsg::Delivery(env)) => assert_eq!(env.topic, "system/ready"),
            other => panic!("expected Delivery, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn shutdown_and_reboot_are_requests_without_a_reply() {
        let (broker, tx, mut rx) = setup();
        let mut client = Client::connect(&broker, &tx);

        client.publish("system/shutdown", sys_msg::Event::Stopping).await;
        client.publish("system/reboot", query()).await;
        // Its Ack is the first frame: the requests sent nothing back.
        client.subscribe("system/*").await;

        assert_eq!(rx.try_recv(), Ok(Request::Shutdown));
        assert_eq!(rx.try_recv(), Ok(Request::Reboot));
    }

    #[tokio::test]
    async fn forged_event_on_a_request_topic_is_denied() {
        let (broker, tx, mut rx) = setup();
        let mut listener = Client::connect(&broker, &tx);
        listener.subscribe("**").await;
        let mut forger = Client::connect(&broker, &tx);

        let iface = network::InterfaceInfo {
            name: "eth0".into(),
            mac: String::new(),
            kind: network::InterfaceKind::Ethernet,
            link_state: network::LinkState::Up,
            index: 2,
            mtu: 1500,
        };
        let event = network::Msg::Event(network::Event::InterfaceUp(iface));
        forger.publish("network/request", event).await;

        let reply = forger.read(QUIET).await;
        assert!(matches!(reply, Some(ServerMsg::Error(_))), "expected Error, got {reply:?}");
        assert!(listener.read(QUIET).await.is_none(), "the forged event reached a client");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn log_query_is_answered_to_the_requester_only() {
        let (broker, tx, _rx) = setup();
        let mut listener = Client::connect(&broker, &tx);
        listener.subscribe("log/*").await;
        let mut client = Client::connect(&broker, &tx);

        client.publish("log/request", query()).await;

        match client.read(Duration::from_millis(500)).await {
            Some(ServerMsg::Delivery(env)) => {
                assert_eq!(env.topic, "log/response");
                assert!(matches!(env.msg, Msg::Log(log::Msg::Response(log::Response::Entries(_)))));
            }
            other => panic!("expected Delivery, got {other:?}"),
        }
        assert!(listener.read(QUIET).await.is_none(), "the reply reached another client");
    }

    #[tokio::test]
    async fn full_ring_reply_fits_in_a_frame() {
        for i in 0..crate::logs::RING_CAPACITY {
            crate::logs::record(log::LogEntry {
                ts_ns: i as u64,
                level: log::Level::Info,
                target: "test".into(),
                message: format!("{i:01000}"),
            });
        }
        let (broker, tx, _rx) = setup();
        let mut client = Client::connect(&broker, &tx);

        client.publish("log/request", query()).await;

        let Some(ServerMsg::Delivery(env)) = client.read(Duration::from_secs(2)).await else {
            panic!("no reply");
        };
        let Msg::Log(log::Msg::Response(log::Response::Entries(entries))) = env.msg else {
            panic!("not log entries");
        };
        assert!(entries.len() > 900, "only {} entries", entries.len());
        assert_eq!(entries.last().unwrap().ts_ns, crate::logs::RING_CAPACITY as u64 - 1);
    }

    #[tokio::test]
    async fn publish_to_event_topic_is_denied() {
        let (broker, tx, _rx) = setup();
        let mut client = Client::connect(&broker, &tx);

        client.publish("system/ready", sys_msg::Event::Ready).await;

        let reply = client.read(QUIET).await;
        assert!(matches!(reply, Some(ServerMsg::Error(_))), "expected Error, got {reply:?}");
    }
}
