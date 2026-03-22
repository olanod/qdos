use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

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
    /// The Home space cell — protected from deletion.
    home_cell: H3Cell,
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
            home_cell: random_res12_cell(),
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

    async fn publish_event(&self, topic: &str, event: space::Event) {
        let _ = self
            .broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, space::Msg::Event(event)),
            })
            .await
            .inspect_err(|e| warn!("broker publish: {e}"));
    }

    async fn publish_response(&self, topic: &str, response: space::Response) {
        let _ = self
            .broker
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

        // Restore home_cell from persisted state if present.
        if let Some(home) = this.spaces.values().find(|s| matches!(s.kind, space::SpaceKind::Home))
        {
            this.home_cell = home.cell;
        } else {
            let home = this.default_home_space();
            info!("First boot: creating home space at cell {:x}", home.cell.0);
            this.home_cell = home.cell;
            this.spaces.insert(home.cell, home);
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
            space::Request::Update(update) => self.handle_update(update).await,
            space::Request::Get(cell) => self.handle_get(cell).await,
            space::Request::List(region) => self.handle_list(region).await,
            space::Request::Delete(cell) => self.handle_delete(cell).await,
        }
    }
}

impl SpaceManager {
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
        self.spaces.insert(req.cell, info.clone());
        self.persist().await;
        self.publish_event("space/created", space::Event::Created(info))
            .await;
        info!("Space created at cell {}", req.cell.0);
    }

    async fn handle_update(&mut self, req: space::UpdateSpace) {
        let Some(info) = self.spaces.get_mut(&req.cell) else {
            self.publish_response(
                "space/error",
                space::Response::Error(format!("space not found at cell {}", req.cell.0)),
            )
            .await;
            return;
        };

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
            Some(info) => {
                self.publish_response("space/info", space::Response::Info(info.clone()))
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
                .filter(|s| s.region == r)
                .cloned()
                .collect(),
            None => self.spaces.values().cloned().collect(),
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
        if self.spaces.remove(&cell).is_some() {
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
///
/// H3 cell layout (64 bits):
///   bit 63      = 1 (reserved)
///   bits 62:59  = mode (1 = cell)
///   bits 58:56  = 0 (reserved)
///   bits 55:52  = resolution (12)
///   bits 51:45  = base cell (0–121)
///   bits 44:0   = 15 child digits × 3 bits (0–6 each; 7 = unused)
///
/// For res12: digits 1–12 are active (0–6), digits 13–15 are set to 7.
fn random_res12_cell() -> H3Cell {
    let seed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;

    // bit 63=1, bits 62:59=0001, bits 58:56=000, bits 55:52=1100
    let header: u64 = 0b1_0001_000_1100u64 << 52;

    let base_cell = seed % 122; // 0–121
    let mut h = header | (base_cell << 45);

    // Fill digits 1–12 with pseudo-random values 0–6.
    let mut s = seed;
    for i in 0..12u32 {
        s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let digit = (s >> 33) % 7;
        h |= digit << (44 - i * 3);
    }

    // Digits 13–15 = 7 (unused).
    for i in 12..15u32 {
        h |= 7u64 << (44 - i * 3);
    }

    H3Cell(h)
}

/// Derive the parent resolution-7 cell from a res12 cell by truncating
/// digits 8–15 to 7 (unused) and setting resolution to 7.
fn parent_res7(cell: H3Cell) -> H3Cell {
    // Clear resolution, set to 7.
    let mut h = cell.0 & !(0xFu64 << 52);
    h |= 7u64 << 52;
    // Clear digits 8–15 (bits 23:0 = 24 bits), then fill with 7s.
    h &= !((1u64 << 24) - 1);
    for i in 7..15u32 {
        h |= 7u64 << (44 - i * 3);
    }
    H3Cell(h)
}
