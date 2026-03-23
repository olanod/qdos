pub mod broker;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::msg::H3Cell;
use qdos_system_api::{Envelope, Msg, space};
use tokio::io;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::aipe::AipeManager;
use crate::container::ContainerManager;
use crate::p2p::SwarmCmd;
use broker::SpaceBroker;

const SPACES_FILE: &str = "/qdos/spaces.bin";

/// Per-space handle holding the broker, aipe manager, and metadata.
pub struct SpaceHandle {
    pub info: space::SpaceInfo,
    pub broker: SpaceBroker,
    pub aipes: ActorRef<AipeManager>,
}

/// Manages all spaces, their per-space brokers, and per-space aipe managers.
pub struct SpaceRegistry {
    global_broker: ActorRef<Broker<Envelope>>,
    containers: ActorRef<ContainerManager>,
    spaces: HashMap<H3Cell, SpaceHandle>,
    home_cell: H3Cell,
    swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
    persist_path: PathBuf,
}

// Re-export for system.rs compatibility
pub type SpaceManager = SpaceRegistry;

pub fn space_manager(
    broker: ActorRef<Broker<Envelope>>,
    containers: ActorRef<ContainerManager>,
    swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
) -> ActorRef<SpaceRegistry> {
    SpaceRegistry::spawn(SpaceRegistry::new(broker, containers, swarm_tx))
}

impl SpaceRegistry {
    pub fn new(
        broker: ActorRef<Broker<Envelope>>,
        containers: ActorRef<ContainerManager>,
        swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
    ) -> Self {
        SpaceRegistry {
            global_broker: broker,
            containers,
            spaces: HashMap::new(),
            home_cell: random_res12_cell(),
            swarm_tx,
            persist_path: PathBuf::from(SPACES_FILE),
        }
    }

    fn create_handle(&self, info: space::SpaceInfo) -> SpaceHandle {
        let broker = SpaceBroker::new(
            info.cell,
            self.global_broker.clone(),
            self.swarm_tx.clone(),
        );

        // Each space gets its own AipeManager scoped to its local broker.
        let aipes = AipeManager::spawn(AipeManager::new(
            info.cell,
            broker.local().clone(),
            self.global_broker.clone(),
            self.containers.clone(),
        ));

        SpaceHandle {
            info,
            broker,
            aipes,
        }
    }

    async fn persist(&self) {
        let spaces: Vec<space::SpaceInfo> =
            self.spaces.values().map(|h| h.info.clone()).collect();
        match rkyv::to_bytes::<rancor::Error>(&spaces) {
            Ok(bytes) => {
                if let Err(e) = tokio::fs::write(&self.persist_path, &bytes).await {
                    warn!("Failed to persist spaces: {e}");
                }
            }
            Err(e) => warn!("Failed to serialize spaces: {e}"),
        }
    }

    async fn publish_event(&self, topic: &str, event: space::Event) {
        let _ = self
            .global_broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, space::Msg::Event(event)),
            })
            .await
            .inspect_err(|e| warn!("broker publish: {e}"));
    }

    async fn publish_response(&self, topic: &str, response: space::Response) {
        let _ = self
            .global_broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, space::Msg::Response(response)),
            })
            .await
            .inspect_err(|e| warn!("broker publish: {e}"));
    }

    fn default_home_space(&self) -> space::SpaceInfo {
        space::SpaceInfo {
            cell: self.home_cell,
            region: parent_res7(self.home_cell),
            parent: None,
            kind: space::SpaceKind::Home,
            layers: Default::default(),
            meta: Default::default(),
        }
    }
}

impl Actor for SpaceRegistry {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        mut this: Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let _ = this
            .global_broker
            .tell(Subscribe {
                topic: Pattern::new("space/*").expect("valid pattern"),
                recipient: actor_ref.recipient(),
            })
            .await;

        // Load persisted state
        match tokio::fs::read(&this.persist_path).await {
            Ok(bytes) => match rkyv::from_bytes::<Vec<space::SpaceInfo>, rancor::Error>(&bytes) {
                Ok(spaces) => {
                    for info in spaces {
                        let handle = this.create_handle(info.clone());
                        this.spaces.insert(info.cell, handle);
                    }
                }
                Err(e) => warn!("Failed to deserialize spaces: {e}"),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => warn!("Failed to read spaces file: {e}"),
        }

        // Restore home_cell from persisted state if present.
        if let Some(home) = this
            .spaces
            .values()
            .find(|h| matches!(h.info.kind, space::SpaceKind::Home))
        {
            this.home_cell = home.info.cell;
        } else {
            let info = this.default_home_space();
            info!("First boot: creating home space at cell {:x}", info.cell.0);
            this.home_cell = info.cell;
            let handle = this.create_handle(info.clone());
            this.spaces.insert(info.cell, handle);
            this.persist().await;
        }

        // If QDOS_SHARED_SPACE is set, create an additional space with that cell
        // (for testing gossipsub message exchange between peers).
        if let Ok(hex) = std::env::var("QDOS_SHARED_SPACE") {
            let cell_val = u64::from_str_radix(hex.trim_start_matches("0x"), 16)
                .unwrap_or(0);
            let cell = H3Cell(cell_val);
            if cell_val != 0 && !this.spaces.contains_key(&cell) {
                let shared_info = space::SpaceInfo {
                    cell,
                    region: parent_res7(cell),
                    parent: None,
                    kind: space::SpaceKind::Shared,
                    layers: Default::default(),
                    meta: Default::default(),
                };
                info!("Creating shared test space at cell {:016x}", cell.0);
                let handle = this.create_handle(shared_info.clone());
                this.spaces.insert(cell, handle);
                this.persist().await;
            }
        }

        // After startup, publish an announce to each space's local broker.
        // This lets remote peers know we joined and exercises the gossipsub path.
        // Delayed slightly so mDNS discovery + gossipsub mesh can form first.
        let spaces_for_announce: Vec<(H3Cell, ActorRef<Broker<Envelope>>)> = this
            .spaces
            .iter()
            .map(|(&cell, h)| (cell, h.broker.local().clone()))
            .collect();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            for (cell, local_broker) in spaces_for_announce {
                let _ = local_broker
                    .tell(Publish {
                        topic: "space/announce".into(),
                        message: Envelope::new(
                            "space/announce",
                            space::Msg::Event(space::Event::Announced(cell)),
                        ),
                    })
                    .await;
                debug!("Published space announce for {:016x}", cell.0);
            }
        });

        debug!(
            "Space registry started, {} spaces",
            this.spaces.len()
        );
        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        // Stop all per-space aipe managers.
        for handle in self.spaces.values() {
            let _ = handle.aipes.stop_gracefully().await;
            handle.aipes.wait_for_shutdown().await;
        }
        self.persist().await;
        debug!("Space registry stopped");
        Ok(())
    }
}

/// Handle broker-delivered space requests.
impl Message<Envelope> for SpaceRegistry {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        let Msg::Space(space::Msg::Request(req)) = envelope.msg else {
            return;
        };
        match req {
            space::Request::Create(create) => self.handle_create(create).await,
            space::Request::Update(update) => self.handle_update(update).await,
            space::Request::Get(cell) => self.handle_get(cell).await,
            space::Request::List(region) => self.handle_list(region).await,
            space::Request::Delete(cell) => self.handle_delete(cell).await,
        }
    }
}

impl SpaceRegistry {
    async fn handle_create(&mut self, req: space::CreateSpace) {
        if !req.cell.is_resolution(12) {
            self.publish_response(
                "space/error",
                space::Response::Error(format!(
                    "cell {} is not a valid res12 H3 cell",
                    req.cell.0
                )),
            )
            .await;
            return;
        }
        if self.spaces.contains_key(&req.cell) {
            self.publish_response(
                "space/error",
                space::Response::Error(format!("space already exists at cell {}", req.cell.0)),
            )
            .await;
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
        let handle = self.create_handle(info.clone());
        self.spaces.insert(req.cell, handle);
        self.persist().await;
        self.publish_event("space/created", space::Event::Created(info))
            .await;
        info!("Space created at cell {}", req.cell.0);
    }

    async fn handle_update(&mut self, req: space::UpdateSpace) {
        let Some(handle) = self.spaces.get_mut(&req.cell) else {
            self.publish_response(
                "space/error",
                space::Response::Error(format!("space not found at cell {}", req.cell.0)),
            )
            .await;
            return;
        };

        let info = &mut handle.info;
        if let Some(kind) = req.kind {
            info.kind = kind;
        }
        for (name, cells) in req.layers {
            info.layers.insert(name, cells);
        }
        for name in req.remove_layers {
            info.layers.remove(&name);
        }
        for (key, value) in req.meta {
            info.meta.insert(key, value);
        }
        for key in req.remove_meta {
            info.meta.remove(&key);
        }

        let updated = info.clone();
        self.persist().await;
        self.publish_event("space/updated", space::Event::Updated(updated))
            .await;
        debug!("Space updated at cell {}", req.cell.0);
    }

    async fn handle_get(&self, cell: H3Cell) {
        match self.spaces.get(&cell) {
            Some(handle) => {
                self.publish_response("space/info", space::Response::Info(handle.info.clone()))
                    .await;
            }
            None => {
                self.publish_response(
                    "space/error",
                    space::Response::Error(format!("space not found at cell {}", cell.0)),
                )
                .await;
            }
        }
    }

    async fn handle_list(&self, region: Option<H3Cell>) {
        let spaces: Vec<space::SpaceInfo> = match region {
            Some(r) => self
                .spaces
                .values()
                .filter(|h| h.info.region == r)
                .map(|h| h.info.clone())
                .collect(),
            None => self.spaces.values().map(|h| h.info.clone()).collect(),
        };
        self.publish_response("space/listed", space::Response::Listed(spaces))
            .await;
    }

    async fn handle_delete(&mut self, cell: H3Cell) {
        if cell == self.home_cell {
            self.publish_response(
                "space/error",
                space::Response::Error("cannot delete the home space".into()),
            )
            .await;
            return;
        }
        if let Some(handle) = self.spaces.remove(&cell) {
            // Stop the space's aipe manager.
            let _ = handle.aipes.stop_gracefully().await;
            handle.aipes.wait_for_shutdown().await;

            self.persist().await;
            self.publish_response("space/deleted", space::Response::Deleted)
                .await;
            self.publish_event("space/removed", space::Event::Removed(cell))
                .await;
            info!("Space deleted at cell {}", cell.0);
        } else {
            self.publish_response(
                "space/error",
                space::Response::Error(format!("space not found at cell {}", cell.0)),
            )
            .await;
        }
    }
}

/// Generate a random valid H3 resolution-12 cell index.
fn random_res12_cell() -> H3Cell {
    let seed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;

    let header: u64 = 0b1_0001_000_1100u64 << 52;
    let base_cell = seed % 122;
    let mut h = header | (base_cell << 45);

    let mut s = seed;
    for i in 0..12u32 {
        s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let digit = (s >> 33) % 7;
        h |= digit << (44 - i * 3);
    }

    for i in 12..15u32 {
        h |= 7u64 << (44 - i * 3);
    }

    H3Cell(h)
}

/// Derive the parent resolution-7 cell from a res12 cell.
fn parent_res7(cell: H3Cell) -> H3Cell {
    let mut h = cell.0 & !(0xFu64 << 52);
    h |= 7u64 << 52;
    h &= !((1u64 << 24) - 1);
    for i in 7..15u32 {
        h |= 7u64 << (44 - i * 3);
    }
    H3Cell(h)
}
