use core::ops::ControlFlow;
use std::sync::Arc;

use conduits::channel::ScmChannel;
use kameo::prelude::*;
use qdos_system_api::{ClientMsg, Envelope, ServerMsg};
use std::os::unix::fs::PermissionsExt;
use std::{collections::HashMap, io, path::Path};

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

const MAX_IPC_CLIENTS: usize = 64;

/// The bridge allows clients in different processes to publish/subscribe
/// to messages of the system broker transparently.
///
/// Each connected client gets its own ClientProxy that forwards messages
/// to/from the external process using the ipc API.
pub struct IpcBridge {
    broker: BrokerRef,
    clients: HashMap<ActorId, ActorRef<ClientProxy>>,
}

struct Connected(UnixStream);

impl Actor for IpcBridge {
    type Args = BrokerRef;
    type Error = io::Error;

    async fn on_start(
        broker: Self::Args,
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
        let proxy = ClientProxy::spawn((stream, self.broker.clone()));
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
    type Args = (UnixStream, BrokerRef);
    type Error = io::Error;

    async fn on_start(
        (stream, broker): Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let chan = IpcChannel::from_stream(stream);
        let reader_chan = chan.clone();
        tokio::spawn(async move {
            if let Err(e) = Self::read_client_messages(actor_ref.clone(), reader_chan, broker).await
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
                    let topic = envelope.topic.clone();
                    let _ = broker
                        .tell(qdos_broker::Publish { topic, message: envelope })
                        .try_send();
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

/// Topics that IPC clients are allowed to publish to.
/// Clients may only send *requests*; event/status topics are daemon-internal.
fn is_allowed_publish_topic(topic: &str) -> bool {
    // Allow request-style topics where the daemon is the handler
    topic.ends_with("/request")
        || topic.starts_with("audio/")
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
    use qdos_system_api::{Envelope, frame, system as sys_msg};
    use tokio::net::UnixStream;
    use tokio::time::{Duration, timeout};

    #[tokio::test]
    async fn subscribe_then_receive_delivery() {
        let broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, broker.clone()));
        let (mut reader, mut writer) = client_stream.into_split();

        frame::write(&mut writer, &ClientMsg::Subscribe { pattern: "system/*".into() })
            .await
            .unwrap();
        let resp: ServerMsg = frame::read(&mut reader).await.unwrap().unwrap();
        assert!(matches!(resp, ServerMsg::Ack), "expected Ack, got {resp:?}");

        let _ = broker
            .tell(qdos_broker::Publish {
                topic: "system/ready".into(),
                message: Envelope::new("system/ready", sys_msg::Event::Ready),
            })
            .try_send();

        let resp = timeout(Duration::from_millis(500), frame::read::<_, ServerMsg>(&mut reader))
            .await
            .expect("timed out")
            .unwrap()
            .unwrap();
        match resp {
            ServerMsg::Delivery(env) => assert_eq!(env.topic, "system/ready"),
            other => panic!("expected Delivery, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn publish_reaches_broker() {
        let broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = crate::test_util::Sink::spawn(crate::test_util::Sink(tx));
        let _ = broker.ask(qdos_broker::Subscribe {
            pattern: "**".into(),
            recipient: sink.clone().recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.unwrap();

        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, broker));
        let (_reader, mut writer) = client_stream.into_split();

        let envelope = Envelope::new("system/shutdown", sys_msg::Event::Stopping);
        frame::write(&mut writer, &ClientMsg::Publish(envelope)).await.unwrap();

        let msg = timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        assert_eq!(msg.topic, "system/shutdown");
    }

    #[tokio::test]
    async fn publish_to_event_topic_is_denied() {
        let broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let (client_stream, proxy_stream) = UnixStream::pair().unwrap();
        let _proxy = ClientProxy::spawn((proxy_stream, broker));
        let (mut reader, mut writer) = client_stream.into_split();

        let envelope = Envelope::new("system/ready", sys_msg::Event::Ready);
        frame::write(&mut writer, &ClientMsg::Publish(envelope)).await.unwrap();
        let resp: ServerMsg = frame::read(&mut reader).await.unwrap().unwrap();
        assert!(matches!(resp, ServerMsg::Error(_)), "expected Error, got {resp:?}");
    }
}
