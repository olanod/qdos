use std::collections::HashMap;
use std::path::PathBuf;

use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::msg::H3Cell;
use qdos_system_api::{Envelope, Msg, space};
use tokio::io;
use tracing::{debug, info, warn};

const SPACES_FILE: &str = "/qdos/spaces.bin";

pub struct SpaceManager {
    broker: ActorRef<Broker<Envelope>>,
    spaces: HashMap<H3Cell, space::SpaceInfo>,
    persist_path: PathBuf,
}

pub fn space_manager(broker: ActorRef<Broker<Envelope>>) -> ActorRef<SpaceManager> {
    SpaceManager::spawn(SpaceManager::new(broker))
}

impl SpaceManager {
    pub fn new(broker: ActorRef<Broker<Envelope>>) -> Self {
        SpaceManager {
            broker,
            spaces: HashMap::new(),
            persist_path: PathBuf::from(SPACES_FILE),
        }
    }

    async fn persist(&self) {
        let spaces: Vec<space::SpaceInfo> = self.spaces.values().cloned().collect();
        match rkyv::to_bytes::<rancor::Error>(&spaces) {
            Ok(bytes) => {
                if let Err(e) = tokio::fs::write(&self.persist_path, &bytes).await {
                    warn!("Failed to persist spaces: {e}");
                }
            }
            Err(e) => warn!("Failed to serialize spaces: {e}"),
        }
    }

    async fn publish(&self, topic: &str, event: space::Event) {
        let _ = self
            .broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, space::Msg::Event(event)),
            })
            .await
            .inspect_err(|e| warn!("broker publish: {e}"));
    }

    fn default_system_space() -> space::SpaceInfo {
        space::SpaceInfo {
            cell: H3Cell(0),
            region: H3Cell(0),
            parent: None,
            kind: space::SpaceKind::Home,
            layers: Default::default(),
            meta: Default::default(),
        }
    }
}

impl Actor for SpaceManager {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        mut this: Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let _ = this
            .broker
            .tell(Subscribe {
                topic: Pattern::new("space/*").expect("valid pattern"),
                recipient: actor_ref.recipient(),
            })
            .await;

        // Load persisted state (gracefully handle missing /qdos mount)
        match tokio::fs::read(&this.persist_path).await {
            Ok(bytes) => match rkyv::from_bytes::<Vec<space::SpaceInfo>, rancor::Error>(&bytes) {
                Ok(spaces) => {
                    for s in spaces {
                        this.spaces.insert(s.cell, s);
                    }
                }
                Err(e) => warn!("Failed to deserialize spaces: {e}"),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => warn!("Failed to read spaces file: {e}"),
        }

        if this.spaces.is_empty() {
            let system_space = Self::default_system_space();
            info!("First boot: creating system space");
            this.spaces.insert(system_space.cell, system_space);
            this.persist().await;
        }

        debug!("Space manager started, {} spaces", this.spaces.len());
        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        self.persist().await;
        debug!("Space manager stopped");
        Ok(())
    }
}

/// Handle broker-delivered space requests.
impl Message<Envelope> for SpaceManager {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        let Msg::Space(space::Msg::Request(req)) = envelope.msg else {
            return;
        };
        match req {
            space::Request::Create(create) => self.handle_create(create).await,
            space::Request::Get(cell) => self.handle_get(cell).await,
            space::Request::List(region) => self.handle_list(region).await,
            space::Request::Delete(cell) => self.handle_delete(cell).await,
        }
    }
}

impl SpaceManager {
    async fn handle_create(&mut self, req: space::CreateSpace) {
        if self.spaces.contains_key(&req.cell) {
            warn!("Space already exists at cell {}", req.cell.0);
            return;
        }
        let info = space::SpaceInfo {
            cell: req.cell,
            region: req.region,
            parent: req.parent,
            kind: req.kind,
            layers: Default::default(),
            meta: Default::default(),
        };
        self.spaces.insert(req.cell, info.clone());
        self.persist().await;
        self.publish("space/created", space::Event::Created(info))
            .await;
        info!("Space created at cell {}", req.cell.0);
    }

    async fn handle_get(&self, cell: H3Cell) {
        if let Some(info) = self.spaces.get(&cell) {
            let _ = self
                .broker
                .tell(Publish {
                    topic: "space/info".into(),
                    message: Envelope::new(
                        "space/info",
                        space::Msg::Response(space::Response::Info(info.clone())),
                    ),
                })
                .await;
        }
    }

    async fn handle_list(&self, region: Option<H3Cell>) {
        let spaces: Vec<space::SpaceInfo> = match region {
            Some(r) => self
                .spaces
                .values()
                .filter(|s| s.region == r)
                .cloned()
                .collect(),
            None => self.spaces.values().cloned().collect(),
        };
        let _ = self
            .broker
            .tell(Publish {
                topic: "space/listed".into(),
                message: Envelope::new(
                    "space/listed",
                    space::Msg::Response(space::Response::Listed(spaces)),
                ),
            })
            .await;
    }

    async fn handle_delete(&mut self, cell: H3Cell) {
        if cell == H3Cell(0) {
            warn!("Cannot delete the system space");
            return;
        }
        if self.spaces.remove(&cell).is_some() {
            self.persist().await;
            self.publish("space/removed", space::Event::Removed(cell))
                .await;
            info!("Space deleted at cell {}", cell.0);
        }
    }
}
