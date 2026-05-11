//! Surface registry — owns the table of declared aipe surfaces.
//!
//! Subscribes to `surface/request`, handles Declare/Update/Withdraw/List,
//! and publishes `surface/declared|updated|withdrawn` events that
//! consumers (planet-aipe in dev / production, or the system UI shell)
//! pick up to render.
//!
//! Pixel rings (`Content::Pixels { ring: ConduitHandle, ... }`) carry a
//! ConduitHandle that's a placeholder until the IPC transport grows
//! SCM_RIGHTS plumbing. The registry stores the handle as-is and
//! republishes it; resolving handles → real fds is the consumer's job.

use std::collections::HashMap;
use std::os::fd::{IntoRawFd, OwnedFd};
use std::sync::Arc;

use kameo::error::SendError;
use kameo::prelude::*;
use qdos_system_api::msg::surface::{
    self, ConduitHandle, ContentDesc, Declaration, Event, Hints, Request, Response, SurfaceId,
    SurfaceInfo,
};
use qdos_system_api::{Envelope, Msg, ServerMsg};
use tokio::net::UnixStream;
use tracing::{debug, info, warn};

use crate::ipc::{
    ClientProxy, RegisterSurfaceSubscriber, ServerMsgWithFds, SurfaceReq,
    UnregisterSurfaceSubscriber,
};
use crate::BrokerRef;

struct Surface {
    info: SurfaceInfo,
    content: surface::Content,
    /// Daemon-side half of the per-surface input socketpair, when
    /// `hints.interactive`. Future input-routing logic will write
    /// `InputEvent`s to this end; the aipe reads from the other half
    /// it received via SCM_RIGHTS in `Response::Declared`.
    #[allow(dead_code)]
    input_local: Option<UnixStream>,
    /// Pixel ring fd attached by the declarer via SCM_RIGHTS, kept so
    /// renderer subscribers can be handed a `dup` on broadcast.
    #[allow(dead_code)]
    pixel_ring: Option<OwnedFd>,
}

pub struct SurfaceManager {
    #[allow(dead_code)] // kept for symmetry / future event topics
    broker: BrokerRef,
    next_id: u64,
    by_id: HashMap<SurfaceId, Surface>,
    /// Renderer-style subscribers — clients that asked to follow
    /// `surface/*` and so get fd-bearing direct tells on Event::*.
    /// Keyed by ActorId so we can deregister on disconnect.
    subscribers: HashMap<ActorId, ActorRef<ClientProxy>>,
}

impl SurfaceManager {
    pub fn new(broker: BrokerRef) -> Self {
        Self {
            broker,
            next_id: 1,
            by_id: HashMap::new(),
            subscribers: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> SurfaceId {
        let id = SurfaceId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    /// Fan out a surface event to every registered subscriber via
    /// direct-tell. `pixel_ring` is `Some` for Event::Declared on a
    /// `Content::Pixels` surface — each subscriber receives a `dup`
    /// of it, attached via SCM_RIGHTS, so the renderer can mmap the
    /// ring directly. Without fds we route through the existing
    /// `Message<Arc<Envelope>>` handler on `ClientProxy` to avoid
    /// N envelope clones — same pattern as the broker.
    async fn fanout_event(
        &mut self,
        topic: &str,
        event: Event,
        pixel_ring: Option<&OwnedFd>,
    ) {
        let env = Envelope::new(topic, surface::Msg::Event(event));
        let mut dead: Vec<ActorId> = Vec::new();
        match pixel_ring {
            Some(fd) => {
                for (id, proxy) in &self.subscribers {
                    let fds = match fd.try_clone() {
                        Ok(dup) => vec![dup],
                        Err(e) => {
                            warn!("surface: dup pixel ring for subscriber {id} failed: {e}");
                            vec![]
                        }
                    };
                    match proxy
                        .tell(ServerMsgWithFds {
                            msg: ServerMsg::Delivery(env.clone()),
                            fds,
                        })
                        .try_send()
                    {
                        Ok(()) => {}
                        Err(SendError::MailboxFull(_)) => {
                            warn!(
                                "surface: subscriber {id} mailbox full on {topic}, dropping event"
                            );
                        }
                        Err(_) => dead.push(*id),
                    }
                }
            }
            None => {
                let arc = Arc::new(env);
                for (id, proxy) in &self.subscribers {
                    match proxy.tell(arc.clone()).try_send() {
                        Ok(()) => {}
                        Err(SendError::MailboxFull(_)) => {
                            warn!(
                                "surface: subscriber {id} mailbox full on {topic}, dropping event"
                            );
                        }
                        Err(_) => dead.push(*id),
                    }
                }
            }
        }
        for id in dead {
            self.subscribers.remove(&id);
        }
    }

    /// Reply to the source ClientProxy with a Response, optionally
    /// attaching fds via SCM_RIGHTS.
    async fn reply(
        &self,
        source: &ActorRef<ClientProxy>,
        response: Response,
        fds: Vec<OwnedFd>,
    ) {
        let env = Envelope::new("surface/response", surface::Msg::Response(response));
        let _ = source
            .tell(ServerMsgWithFds {
                msg: ServerMsg::Delivery(env),
                fds,
            })
            .send()
            .await;
    }
}

impl Actor for SurfaceManager {
    type Args = Self;
    type Error = std::io::Error;

    async fn on_start(this: Self::Args, _actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        // Surface requests come in via direct tells from ClientProxy,
        // not the broker, so there's no subscription here. Events
        // (Event::Declared/Updated/Withdrawn) fan out to subscribers
        // via direct tells too — broker can't carry fds.
        info!("surface: registry ready");
        Ok(this)
    }
}

impl Message<RegisterSurfaceSubscriber> for SurfaceManager {
    type Reply = ();

    async fn handle(
        &mut self,
        RegisterSurfaceSubscriber { proxy }: RegisterSurfaceSubscriber,
        _ctx: &mut Context<Self, Self::Reply>,
    ) {
        let id = proxy.id();
        // Idempotent: re-subscribing on the same proxy keeps a single
        // entry. ClientProxy may issue multiple Subscribe calls with
        // different patterns; we only need one record per connection.
        self.subscribers.entry(id).or_insert(proxy);
        debug!("surface: subscriber {id} registered ({} total)", self.subscribers.len());
    }
}

impl Message<UnregisterSurfaceSubscriber> for SurfaceManager {
    type Reply = ();

    async fn handle(
        &mut self,
        UnregisterSurfaceSubscriber { id }: UnregisterSurfaceSubscriber,
        _ctx: &mut Context<Self, Self::Reply>,
    ) {
        if self.subscribers.remove(&id).is_some() {
            debug!("surface: subscriber {id} unregistered");
        }
    }
}

impl Message<SurfaceReq> for SurfaceManager {
    type Reply = ();

    async fn handle(&mut self, req: SurfaceReq, _ctx: &mut Context<Self, Self::Reply>) {
        let SurfaceReq { source, envelope, mut fds } = req;
        let Msg::Surface(surface::Msg::Request(req)) = envelope.msg else {
            return;
        };
        match req {
            Request::Declare { aipe, decl } => {
                let id = self.alloc_id();
                let Declaration { role, content, hints } = decl;
                let info = SurfaceInfo {
                    id,
                    aipe,
                    role,
                    hints: hints.clone(),
                    content: ContentDesc::from_content(&content),
                };

                // Pull the pixel-ring fd off the request, if the
                // content references one. ConduitHandle(N) means
                // "the Nth fd in the inbound cmsg" — we currently
                // accept index 0 only.
                let pixel_ring = match &content {
                    surface::Content::Pixels { ring: ConduitHandle(0), .. } => {
                        if fds.is_empty() {
                            warn!(
                                "surface: {id:?} declared Pixels with ConduitHandle(0) but no fd attached"
                            );
                            None
                        } else {
                            info!("surface: {id:?} stored pixel-ring fd from declarer");
                            Some(fds.remove(0))
                        }
                    }
                    _ => None,
                };

                // Interactive surfaces get a per-surface input
                // socketpair: daemon keeps `input_local` to push
                // InputEvents later; the other half rides back to the
                // declarer via SCM_RIGHTS.
                let (input_local, input_for_client, response_fds) = if hints.interactive {
                    match make_input_socketpair() {
                        Ok((local, remote_fd)) => {
                            info!(
                                "surface: {:?} interactive — attaching input fd via SCM_RIGHTS",
                                id
                            );
                            (Some(local), Some(ConduitHandle(0)), vec![remote_fd])
                        }
                        Err(e) => {
                            warn!("surface: socketpair for {id:?} failed: {e}");
                            (None, None, vec![])
                        }
                    }
                } else {
                    (None, None, vec![])
                };

                self.by_id.insert(
                    id,
                    Surface {
                        info: info.clone(),
                        content,
                        input_local,
                        pixel_ring,
                    },
                );
                debug!(
                    "surface: declared {:?} role={:?} aipe={:?} interactive={}",
                    id, role, aipe, hints.interactive
                );

                self.reply(
                    &source,
                    Response::Declared {
                        id,
                        input_channel: input_for_client,
                    },
                    response_fds,
                )
                .await;
                // Fan out to renderer subscribers with a duped pixel
                // ring fd if this surface owns one. Clone the fd
                // ahead of the &mut self call.
                let ring_dup = self
                    .by_id
                    .get(&id)
                    .and_then(|s| s.pixel_ring.as_ref())
                    .and_then(|f| f.try_clone().ok());
                self.fanout_event(
                    "surface/declared",
                    Event::Declared { id, info },
                    ring_dup.as_ref(),
                )
                .await;
            }
            Request::Update { id, content, hints } => {
                let Some(surface) = self.by_id.get_mut(&id) else {
                    self.reply(
                        &source,
                        Response::Error(format!("unknown surface {id:?}")),
                        vec![],
                    )
                    .await;
                    return;
                };
                if let Some(c) = content {
                    surface.content = c;
                }
                if let Some(h) = hints {
                    surface.info.hints = h;
                }
                let new_hints = surface.info.hints.clone();
                self.reply(&source, Response::Updated, vec![]).await;
                self.fanout_event(
                    "surface/updated",
                    Event::Updated { id, hints: new_hints },
                    None,
                )
                .await;
            }
            Request::Withdraw(id) => {
                if self.by_id.remove(&id).is_none() {
                    self.reply(
                        &source,
                        Response::Error(format!("unknown surface {id:?}")),
                        vec![],
                    )
                    .await;
                    return;
                }
                debug!("surface: withdrawn {:?}", id);
                self.reply(&source, Response::Withdrawn, vec![]).await;
                self.fanout_event("surface/withdrawn", Event::Withdrawn(id), None)
                    .await;
            }
            Request::List(aipe) => {
                let list: Vec<SurfaceInfo> = self
                    .by_id
                    .values()
                    .filter(|s| s.info.aipe == aipe)
                    .map(|s| s.info.clone())
                    .collect();
                self.reply(&source, Response::Listed(list), vec![]).await;
            }
        }
    }
}

// Suppress unused warnings on Hints when the registry compiles
// without consumers exercising it.
const _: fn(&Hints) = |_| {};

#[allow(dead_code)]
fn _surplus_warn() {
    warn!("");
}

/// Create a `SOCK_STREAM` socketpair. Returns `(local, remote_fd)`:
/// `local` is the daemon's tokio-async half (we'll write InputEvents
/// to it), `remote_fd` is the bare OwnedFd we attach to the
/// `Response::Declared` via SCM_RIGHTS so the aipe can wrap its half
/// in a `ScmChannel`.
fn make_input_socketpair() -> std::io::Result<(UnixStream, OwnedFd)> {
    let (local, remote) = std::os::unix::net::UnixStream::pair()?;
    local.set_nonblocking(true)?;
    let local = UnixStream::from_std(local)?;
    let remote_fd = unsafe { OwnedFd::from_raw_fd(remote.into_raw_fd()) };
    Ok((local, remote_fd))
}

// `OwnedFd::from_raw_fd` lives in std::os::fd::FromRawFd.
use std::os::fd::FromRawFd;

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::channel::ScmChannel;
    use conduits::stream::ring::RingProducer;
    use kameo::actor::Spawn;
    use qdos_system_api::msg::surface::{
        Content, ConduitHandle, Declaration, Hints, PixelFormat, Role,
    };
    use qdos_system_api::msg::AipeId;
    use qdos_system_api::{ClientMsg, Envelope, Msg, ServerMsg};
    use std::os::fd::{AsFd, AsRawFd};
    use tokio::net::UnixStream as TokioStream;
    use tokio::time::{Duration, timeout};

    type ClientChan = ScmChannel<ClientMsg, ServerMsg>;

    /// Spin up a SurfaceManager wired to a fresh broker, plus
    /// `count` ClientProxy subscribers — each backed by a socketpair
    /// so the test can read the fanned-out delivery frames directly.
    async fn fanout_harness(
        count: usize,
    ) -> (
        ActorRef<SurfaceManager>,
        Vec<ActorRef<ClientProxy>>,
        Vec<ClientChan>,
    ) {
        let broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let surfaces = SurfaceManager::spawn(SurfaceManager::new(broker.clone()));
        let table = crate::space::BrokerTable::new();

        let mut proxies = Vec::with_capacity(count);
        let mut clients = Vec::with_capacity(count);
        for _ in 0..count {
            let (client, srv) = TokioStream::pair().unwrap();
            let proxy = ClientProxy::spawn((srv, broker.clone(), table.clone(), surfaces.clone()));
            surfaces
                .tell(RegisterSurfaceSubscriber { proxy: proxy.clone() })
                .send()
                .await
                .unwrap();
            proxies.push(proxy);
            clients.push(ScmChannel::from_stream(client));
        }
        (surfaces, proxies, clients)
    }

    /// Drive a Declare through the manager and return the resulting
    /// SurfaceId by reading the response off the source's channel.
    async fn declare_pixels(
        surfaces: &ActorRef<SurfaceManager>,
        source: &ActorRef<ClientProxy>,
        source_chan: &ClientChan,
    ) -> SurfaceId {
        // Producer-side ring memfd that the declarer attaches.
        let producer = RingProducer::new(2, 64).unwrap();
        let ring_fd = producer
            .fd()
            .try_clone_to_owned()
            .expect("dup ring fd for declarer");
        let env = Envelope::new(
            "surface/request",
            Msg::Surface(surface::Msg::Request(Request::Declare {
                aipe: AipeId(1),
                decl: Declaration {
                    role: Role::RawScene,
                    content: Content::Pixels {
                        ring: ConduitHandle(0),
                        width: 4,
                        height: 4,
                        format: PixelFormat::Bgra8,
                    },
                    hints: Hints::default_for(Role::RawScene),
                },
            })),
        );
        surfaces
            .tell(SurfaceReq {
                source: source.clone(),
                envelope: env,
                fds: vec![ring_fd],
            })
            .send()
            .await
            .unwrap();

        // Drain frames on the source's channel until we see Response::Declared.
        loop {
            let (msg, _fds) = timeout(Duration::from_millis(500), source_chan.recv_with_fds())
                .await
                .expect("declare response timed out")
                .unwrap()
                .expect("source channel closed");
            if let ServerMsg::Delivery(env) = msg
                && let Msg::Surface(surface::Msg::Response(Response::Declared { id, .. })) = env.msg
            {
                // Producer drops here. The manager holds its dup and
                // each subscriber will receive their own dup, so the
                // underlying memfd stays alive for them.
                drop(producer);
                return id;
            }
        }
    }

    /// Read frames on a subscriber's channel until we find one matching
    /// `topic`, returning the attached fds (possibly empty).
    async fn wait_for_event_fds(chan: &ClientChan, topic: &str) -> Vec<OwnedFd> {
        loop {
            let (msg, fds) = timeout(Duration::from_millis(500), chan.recv_with_fds())
                .await
                .expect("event timed out")
                .unwrap()
                .expect("channel closed");
            if let ServerMsg::Delivery(env) = msg
                && env.topic == topic
            {
                return fds;
            }
        }
    }

    #[tokio::test]
    async fn fanout_declared_attaches_distinct_fd_per_subscriber() {
        let (surfaces, proxies, clients) = fanout_harness(2).await;
        let _id = declare_pixels(&surfaces, &proxies[0], &clients[0]).await;

        let fds_a = wait_for_event_fds(&clients[0], "surface/declared").await;
        let fds_b = wait_for_event_fds(&clients[1], "surface/declared").await;
        assert_eq!(fds_a.len(), 1, "subscriber A missing pixel ring fd");
        assert_eq!(fds_b.len(), 1, "subscriber B missing pixel ring fd");
        // Different fd numbers in our address space — the daemon dup'd
        // for each subscriber, and recvmsg allocated independent fds on
        // the receiver side too.
        assert_ne!(
            fds_a[0].as_fd().as_raw_fd(),
            fds_b[0].as_fd().as_raw_fd(),
            "subscribers should receive independent fd numbers"
        );
    }

    #[tokio::test]
    async fn fanout_updated_carries_no_fds() {
        let (surfaces, proxies, clients) = fanout_harness(2).await;
        let id = declare_pixels(&surfaces, &proxies[0], &clients[0]).await;
        // Consume the Declared event on both clients first.
        let _ = wait_for_event_fds(&clients[0], "surface/declared").await;
        let _ = wait_for_event_fds(&clients[1], "surface/declared").await;

        let mut new_hints = Hints::default_for(Role::RawScene);
        new_hints.priority = 7;
        let env = Envelope::new(
            "surface/request",
            Msg::Surface(surface::Msg::Request(Request::Update {
                id,
                content: None,
                hints: Some(new_hints),
            })),
        );
        surfaces
            .tell(SurfaceReq {
                source: proxies[0].clone(),
                envelope: env,
                fds: vec![],
            })
            .send()
            .await
            .unwrap();

        let fds_a = wait_for_event_fds(&clients[0], "surface/updated").await;
        let fds_b = wait_for_event_fds(&clients[1], "surface/updated").await;
        assert!(fds_a.is_empty(), "Updated must not attach fds");
        assert!(fds_b.is_empty(), "Updated must not attach fds");
    }

    #[tokio::test]
    async fn fanout_withdrawn_carries_no_fds() {
        let (surfaces, proxies, clients) = fanout_harness(2).await;
        let id = declare_pixels(&surfaces, &proxies[0], &clients[0]).await;
        let _ = wait_for_event_fds(&clients[0], "surface/declared").await;
        let _ = wait_for_event_fds(&clients[1], "surface/declared").await;

        let env = Envelope::new(
            "surface/request",
            Msg::Surface(surface::Msg::Request(Request::Withdraw(id))),
        );
        surfaces
            .tell(SurfaceReq {
                source: proxies[0].clone(),
                envelope: env,
                fds: vec![],
            })
            .send()
            .await
            .unwrap();

        let fds_a = wait_for_event_fds(&clients[0], "surface/withdrawn").await;
        let fds_b = wait_for_event_fds(&clients[1], "surface/withdrawn").await;
        assert!(fds_a.is_empty(), "Withdrawn must not attach fds");
        assert!(fds_b.is_empty(), "Withdrawn must not attach fds");
    }
}
