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

use kameo::prelude::*;
use qdos_system_api::msg::surface::{
    self, Declaration, Event, Hints, Request, Response, SurfaceId, SurfaceInfo,
};
use qdos_system_api::{Envelope, Msg, ServerMsg};
use tracing::{debug, info, warn};

use crate::ipc::{ServerMsgWithFds, SurfaceReq};
use crate::BrokerRef;

#[derive(Clone)]
struct Surface {
    info: SurfaceInfo,
    content: surface::Content,
}

pub struct SurfaceManager {
    broker: BrokerRef,
    next_id: u64,
    by_id: HashMap<SurfaceId, Surface>,
}

impl SurfaceManager {
    pub fn new(broker: BrokerRef) -> Self {
        Self {
            broker,
            next_id: 1,
            by_id: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> SurfaceId {
        let id = SurfaceId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    async fn publish_event(&self, topic: &str, event: Event) {
        let _ = self
            .broker
            .tell(qdos_broker::Publish {
                topic: topic.into(),
                message: Envelope::new(topic, surface::Msg::Event(event)),
            })
            .send()
            .await;
    }

    /// Reply to the source ClientProxy with a Response, optionally
    /// attaching fds via SCM_RIGHTS.
    async fn reply(
        &self,
        source: &ActorRef<crate::ipc::ClientProxy>,
        response: Response,
        fds: Vec<std::os::fd::OwnedFd>,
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
        // (Event::Declared/Updated/Withdrawn) still publish to the
        // broker for renderer subscribers.
        info!("surface: registry ready");
        Ok(this)
    }
}

impl Message<SurfaceReq> for SurfaceManager {
    type Reply = ();

    async fn handle(&mut self, req: SurfaceReq, _ctx: &mut Context<Self, Self::Reply>) {
        let SurfaceReq { source, envelope } = req;
        let Msg::Surface(surface::Msg::Request(req)) = envelope.msg else {
            return;
        };
        match req {
            Request::Declare { aipe, decl } => {
                let id = self.alloc_id();
                let Declaration { role, content, hints } = decl;
                let info = SurfaceInfo { id, aipe, role, hints: hints.clone() };
                self.by_id.insert(id, Surface { info: info.clone(), content });
                debug!("surface: declared {:?} role={:?} aipe={:?}", id, role, aipe);

                // input_channel stays None until the manager grows the
                // socketpair-per-interactive-surface logic. The fd
                // path is now in place though: any fds passed in the
                // `fds: vec![...]` argument to `reply` would ride on
                // the response via SCM_RIGHTS.
                self.reply(
                    &source,
                    Response::Declared { id, input_channel: None },
                    vec![],
                )
                .await;
                self.publish_event("surface/declared", Event::Declared { id, info }).await;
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
                self.publish_event(
                    "surface/updated",
                    Event::Updated { id, hints: new_hints },
                ).await;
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
                self.publish_event("surface/withdrawn", Event::Withdrawn(id)).await;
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
