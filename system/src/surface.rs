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
use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::msg::surface::{
    self, Declaration, Event, Hints, Request, Response, SurfaceId, SurfaceInfo,
};
use qdos_system_api::{Envelope, Msg};
use tracing::{debug, info, warn};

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

    async fn respond(&self, response: Response) {
        let topic = "surface/response";
        let _ = self
            .broker
            .tell(qdos_broker::Publish {
                topic: topic.into(),
                message: Envelope::new(topic, surface::Msg::Response(response)),
            })
            .send()
            .await;
    }
}

impl Actor for SurfaceManager {
    type Args = Self;
    type Error = std::io::Error;

    async fn on_start(this: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        let _id = this
            .broker
            .ask(qdos_broker::Subscribe {
                pattern: "surface/request".into(),
                recipient: actor_ref.recipient(),
                // Reliable: surface declarations are user-driven and
                // must not drop under back-pressure.
                policy: qdos_broker::Policy::Reliable,
            })
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        info!("surface: registry ready");
        Ok(this)
    }
}

impl Message<Arc<Envelope>> for SurfaceManager {
    type Reply = ();

    async fn handle(&mut self, env: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        let env = Arc::unwrap_or_clone(env);
        let Msg::Surface(surface::Msg::Request(req)) = env.msg else {
            return;
        };
        match req {
            Request::Declare { aipe, decl } => {
                let id = self.alloc_id();
                let Declaration { role, content, hints } = decl;
                let info = SurfaceInfo { id, aipe, role, hints: hints.clone() };
                self.by_id.insert(id, Surface { info: info.clone(), content });
                debug!("surface: declared {:?} role={:?} aipe={:?}", id, role, aipe);

                // input_channel will become Some(ConduitHandle) once
                // SCM_RIGHTS plumbing extends through the IPC
                // transport. For now declarations succeed but no
                // input is delivered.
                self.respond(Response::Declared { id, input_channel: None }).await;
                self.publish_event("surface/declared", Event::Declared { id, info }).await;
            }
            Request::Update { id, content, hints } => {
                let Some(surface) = self.by_id.get_mut(&id) else {
                    self.respond(Response::Error(format!("unknown surface {id:?}"))).await;
                    return;
                };
                if let Some(c) = content {
                    surface.content = c;
                }
                if let Some(h) = hints {
                    surface.info.hints = h;
                }
                let new_hints = surface.info.hints.clone();
                self.respond(Response::Updated).await;
                self.publish_event(
                    "surface/updated",
                    Event::Updated { id, hints: new_hints },
                ).await;
            }
            Request::Withdraw(id) => {
                if self.by_id.remove(&id).is_none() {
                    self.respond(Response::Error(format!("unknown surface {id:?}"))).await;
                    return;
                }
                debug!("surface: withdrawn {:?}", id);
                self.respond(Response::Withdrawn).await;
                self.publish_event("surface/withdrawn", Event::Withdrawn(id)).await;
            }
            Request::List(aipe) => {
                let list: Vec<SurfaceInfo> = self
                    .by_id
                    .values()
                    .filter(|s| s.info.aipe == aipe)
                    .map(|s| s.info.clone())
                    .collect();
                self.respond(Response::Listed(list)).await;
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
