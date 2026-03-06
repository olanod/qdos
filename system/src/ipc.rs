use core::ops::ControlFlow;
use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe, Unsubscribe};
use qdos_system_api::{ClientMsg, Envelope, SOCKET_PATH, ServerMsg, frame};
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
pub struct IpcBridge {
    broker: ActorRef<Broker<Envelope>>,
    clients: HashMap<ActorId, ActorRef<ClientProxy>>,
}

struct Connected(UnixStream);

impl Actor for IpcBridge {
    type Args = ActorRef<Broker<Envelope>>;
    type Error = io::Error;

    async fn on_start(broker: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        let sock_path = Path::new(SOCKET_PATH);
        if let Some(parent) = sock_path.parent() {
            fs::create_dir_all(parent).await.ok();
        }
        fs::remove_file(sock_path).await.ok();

        let listener = UnixListener::bind(sock_path)?;
        debug!("IPC listening on {SOCKET_PATH}");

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
        fs::remove_file(SOCKET_PATH).await.ok();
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
        let proxy = ClientProxy::spawn((stream, self.broker.clone()));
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
    type Args = (UnixStream, ActorRef<Broker<Envelope>>);
    type Error = io::Error;

    async fn on_start(
        (stream, broker): Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let (reader, writer) = stream.into_split();
        tokio::spawn(async move {
            if let Err(e) = Self::read_client_messages(actor_ref.clone(), reader, broker).await {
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
        };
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
        broker: ActorRef<Broker<Envelope>>,
    ) -> io::Result<()> {
        loop {
            let Some(msg) = frame::read(&mut reader).await? else {
                break;
            };
            match msg {
                ClientMsg::Subscribe { pattern } => match Pattern::new(&pattern) {
                    Ok(pat) => {
                        let _ = broker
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
                        let _ = broker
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
                ClientMsg::Publish(envelop) => {
                    let _ = broker
                        .tell(Publish {
                            topic: envelop.topic.clone(),
                            message: envelop,
                        })
                        .await;
                }
            }
        }
        Ok(())
    }
}

fn benign(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
    )
}
