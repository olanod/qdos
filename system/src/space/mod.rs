pub mod broker;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::msg::H3Cell;
use qdos_system_api::{Envelope, Msg, aipe, space};
use tokio::io;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::aipe::AipeManager;
use crate::container::ContainerManager;
use crate::p2p::SwarmCmd;
use broker::SpaceBroker;

const SPACES_FILE: &str = "/qdos/spaces.bin";

/// Shared lookup table: H3Cell → local broker ref.
/// Updated by SpaceRegistry on create/delete. Read by IpcBridge/ClientProxy.
#[derive(Clone)]
pub struct BrokerTable {
    inner: Arc<RwLock<BrokerTableInner>>,
}

struct BrokerTableInner {
    home_cell: Option<H3Cell>,
    brokers: HashMap<H3Cell, ActorRef<Broker<Envelope>>>,
}

impl BrokerTable {
    pub fn new() -> Self {
        BrokerTable {
            inner: Arc::new(RwLock::new(BrokerTableInner {
                home_cell: None,
                brokers: HashMap::new(),
            })),
        }
    }

    /// Look up a space's local broker.
    pub fn get(&self, cell: &H3Cell) -> Option<ActorRef<Broker<Envelope>>> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .brokers
            .get(cell)
            .cloned()
    }

    /// Get the home space's local broker.
    pub fn home(&self) -> Option<ActorRef<Broker<Envelope>>> {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        inner.home_cell.and_then(|c| inner.brokers.get(&c).cloned())
    }

    #[cfg(test)]
    pub fn home_cell(&self) -> Option<H3Cell> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .home_cell
    }

    pub(crate) fn set_home(&self, cell: H3Cell) {
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .home_cell = Some(cell);
    }

    pub(crate) fn insert(&self, cell: H3Cell, broker: ActorRef<Broker<Envelope>>) {
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .brokers
            .insert(cell, broker);
    }

    pub(crate) fn remove(&self, cell: &H3Cell) {
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .brokers
            .remove(cell);
    }
}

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
    broker_table: BrokerTable,
}

pub fn space_manager(
    broker: ActorRef<Broker<Envelope>>,
    containers: ActorRef<ContainerManager>,
    swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
    broker_table: BrokerTable,
) -> ActorRef<SpaceRegistry> {
    SpaceRegistry::spawn(SpaceRegistry::new(
        broker,
        containers,
        swarm_tx,
        broker_table,
    ))
}

impl SpaceRegistry {
    pub fn new(
        broker: ActorRef<Broker<Envelope>>,
        containers: ActorRef<ContainerManager>,
        swarm_tx: Option<mpsc::UnboundedSender<SwarmCmd>>,
        broker_table: BrokerTable,
    ) -> Self {
        SpaceRegistry {
            global_broker: broker,
            containers,
            spaces: HashMap::new(),
            home_cell: random_res12_cell(),
            swarm_tx,
            persist_path: PathBuf::from(SPACES_FILE),
            broker_table,
        }
    }

    fn create_handle(&self, info: space::SpaceInfo) -> SpaceHandle {
        let broker = SpaceBroker::new(info.cell, self.global_broker.clone(), self.swarm_tx.clone());

        // Each space gets its own AipeManager scoped to its local broker.
        let aipes = AipeManager::spawn(AipeManager::new(
            info.cell,
            broker.local().clone(),
            self.containers.clone(),
        ));

        self.broker_table.insert(info.cell, broker.local().clone());

        SpaceHandle {
            info,
            broker,
            aipes,
        }
    }

    async fn persist(&self) {
        let spaces: Vec<space::SpaceInfo> = self.spaces.values().map(|h| h.info.clone()).collect();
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
            .inspect_err(|e| debug!("broker publish: {e}"));
    }

    async fn publish_response(&self, topic: &str, response: space::Response) {
        let _ = self
            .global_broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, space::Msg::Response(response)),
            })
            .await
            .inspect_err(|e| debug!("broker publish: {e}"));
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
                recipient: actor_ref.clone().recipient(),
            })
            .await;
        // Also handle aipe requests on the global broker by fanning out
        // to per-space AipeManagers.
        let _ = this
            .global_broker
            .tell(Subscribe {
                topic: Pattern::new("aipe/request").expect("valid pattern"),
                recipient: actor_ref.recipient(),
            })
            .await;

        // Load persisted state, skipping cells with invalid H3 indices
        // (e.g. from a previous version with a bit-layout bug).
        match tokio::fs::read(&this.persist_path).await {
            Ok(bytes) => match rkyv::from_bytes::<Vec<space::SpaceInfo>, rancor::Error>(&bytes) {
                Ok(spaces) => {
                    for info in spaces {
                        if !info.cell.is_valid() {
                            warn!(
                                "Dropping persisted space with invalid cell {:016x}",
                                info.cell.0
                            );
                            continue;
                        }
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

        this.broker_table.set_home(this.home_cell);

        // If QDOS_SHARED_SPACE is set, create an additional space with that cell
        // (for testing gossipsub message exchange between peers).
        if let Ok(hex) = std::env::var("QDOS_SHARED_SPACE") {
            let cell_val = u64::from_str_radix(hex.trim_start_matches("0x"), 16).unwrap_or(0);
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

        // After startup, publish an announce to each space via SpaceBroker::publish
        // so the message reaches both the local broker and gossipsub.
        // Delayed slightly so mDNS discovery + gossipsub mesh can form first.
        let swarm_tx = this.swarm_tx.clone();
        let spaces_for_announce: Vec<(H3Cell, ActorRef<Broker<Envelope>>)> = this
            .spaces
            .iter()
            .map(|(&cell, h)| (cell, h.broker.local().clone()))
            .collect();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            for (cell, local_broker) in spaces_for_announce {
                let envelope = Envelope::new(
                    "space/announce",
                    space::Msg::Event(space::Event::Announced(cell)),
                );

                // Forward to gossipsub
                if let Some(tx) = &swarm_tx {
                    if let Ok(bytes) = rkyv::to_bytes::<rancor::Error>(&envelope) {
                        let _ = tx.send(SwarmCmd::Publish {
                            cell,
                            data: bytes.to_vec(),
                        });
                    }
                }

                let _ = local_broker
                    .tell(Publish {
                        topic: "space/announce".into(),
                        message: envelope,
                    })
                    .await;
                debug!("Published space announce for {:016x}", cell.0);
            }
        });

        debug!("Space registry started, {} spaces", this.spaces.len());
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

/// Handle broker-delivered space and aipe requests.
impl Message<Envelope> for SpaceRegistry {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        // Fan-out: aipe/request on the global broker → aggregate from all
        // per-space AipeManagers. Each AipeManager subscribes only to its
        // space's local broker, so global aipe requests need this relay.
        if envelope.topic == "aipe/request" {
            if let Msg::Aipe(aipe::Msg::Request(aipe::Request::List(filter_space))) = envelope.msg {
                self.handle_global_aipe_list(filter_space).await;
            }
            return;
        }

        let Msg::Space(space::Msg::Request(req)) = envelope.msg else {
            return;
        };
        match req {
            space::Request::Create(create) => self.handle_create(create).await,
            space::Request::Update(update) => self.handle_update(update).await,
            space::Request::Get(cell) => self.handle_get(cell).await,
            space::Request::List(region) => self.handle_list(region).await,
            space::Request::Delete(cell) => self.handle_delete(cell).await,
            space::Request::Join(cell) => self.handle_join(cell).await,
        }
    }
}

impl SpaceRegistry {
    async fn handle_create(&mut self, req: space::CreateSpace) {
        if !req.cell.is_resolution(12) {
            self.publish_response(
                "space/error",
                space::Response::Error(format!("cell {} is not a valid res12 H3 cell", req.cell.0)),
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

    /// Aggregate aipe lists from all per-space AipeManagers and publish on the
    /// global broker. Called when `aipe/request` with `Request::List` arrives
    /// on the global broker (the overlay, which has no space context).
    async fn handle_global_aipe_list(&self, filter_space: Option<H3Cell>) {
        use crate::aipe::ListAipes;

        let mut all = Vec::new();
        for handle in self.spaces.values() {
            if let Some(cell) = filter_space {
                if handle.info.cell != cell {
                    continue;
                }
            }
            match handle.aipes.ask(ListAipes { space: None }).await {
                Ok(list) => all.extend(list),
                Err(e) => warn!("failed to list aipes for space {:x}: {e}", handle.info.cell.0),
            }
        }
        let _ = self
            .global_broker
            .tell(Publish {
                topic: "aipe/listed".into(),
                message: Envelope::new("aipe/listed", aipe::Msg::Response(aipe::Response::Listed(all))),
            })
            .await;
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

    async fn handle_join(&mut self, cell: H3Cell) {
        if !cell.is_valid() {
            self.publish_response(
                "space/error",
                space::Response::Error(format!("cell {:016x} is not a valid H3 cell", cell.0)),
            )
            .await;
            return;
        }
        if self.spaces.contains_key(&cell) {
            self.publish_response(
                "space/error",
                space::Response::Error(format!("space already exists at cell {}", cell.0)),
            )
            .await;
            return;
        }

        let info = space::SpaceInfo {
            cell,
            region: parent_res7(cell),
            parent: None,
            kind: space::SpaceKind::Shared,
            layers: Default::default(),
            meta: Default::default(),
        };
        let handle = self.create_handle(info.clone());
        self.spaces.insert(cell, handle);
        self.persist().await;
        self.publish_response("space/joined", space::Response::Joined(info.clone()))
            .await;
        self.publish_event("space/created", space::Event::Created(info))
            .await;
        info!("Joined remote space at cell {:016x}", cell.0);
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
            self.broker_table.remove(&cell);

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
///
/// Avoids the 12 pentagon base cells (which have only 5 children per
/// resolution level, making digit 6 invalid and the cell rejected by
/// strict H3 libraries like h3o).
fn random_res12_cell() -> H3Cell {
    // Pentagon base cells — these have 5 children, not 7, so digit 6 is
    // invalid at child resolutions.  Easier to just skip them.
    const PENTAGONS: [u64; 12] = [4, 14, 24, 38, 49, 58, 63, 72, 83, 97, 107, 117];

    let seed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;

    // Bit 63 = 0, mode = 1 (Cell), reserved = 000, resolution = 12.
    let header: u64 = 0b0001_000_1100u64 << 52;

    // Pick a non-pentagon base cell (110 of 122 are hexagons).
    let mut s = seed;
    let base_cell = loop {
        let candidate = s % 122;
        if !PENTAGONS.contains(&candidate) {
            break candidate;
        }
        s = s.wrapping_add(1);
    };
    let mut h = header | (base_cell << 45);

    for i in 0..12u32 {
        s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let digit = (s >> 33) % 7;
        h |= digit << (42 - i * 3);
    }

    for i in 12..15u32 {
        h |= 7u64 << (42 - i * 3);
    }

    H3Cell(h)
}

/// Derive the parent resolution-7 cell from a res12 cell.
fn parent_res7(cell: H3Cell) -> H3Cell {
    let mut h = cell.0 & !(0xFu64 << 52);
    h |= 7u64 << 52;
    h &= !((1u64 << 24) - 1);
    for i in 7..15u32 {
        h |= 7u64 << (42 - i * 3);
    }
    H3Cell(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kameo::actor::Spawn;
    use kameo_actors::DeliveryStrategy;
    use qdos_system_api::aipe;
    use tokio::time::Duration;

    const CELL_A: H3Cell = H3Cell(0x8a2a1072b59ffff);
    const CELL_B: H3Cell = H3Cell(0x8a2a1072b5bffff);

    #[test]
    fn random_cell_is_valid_h3() {
        let cell = random_res12_cell();
        assert!(cell.is_valid(), "cell {:#x} failed is_valid()", cell.0);
        assert_eq!(cell.resolution(), 12);
        assert_eq!(cell.0 >> 63, 0, "high bit must be 0");
        // Digits at unused resolutions (13-15) must be 7.
        for i in 12..15u32 {
            let digit = (cell.0 >> (42 - i * 3)) & 0x7;
            assert_eq!(digit, 7, "unused digit {i} should be 7");
        }
        // All used digits (res 1-12) must be 0-6.
        for i in 0..12u32 {
            let digit = (cell.0 >> (42 - i * 3)) & 0x7;
            assert!(digit <= 6, "digit {i} = {digit}, expected 0-6");
        }
    }

    #[test]
    fn parent_res7_is_valid() {
        let cell = random_res12_cell();
        let parent = parent_res7(cell);
        assert_eq!(parent.resolution(), 7);
        // Digits 8-15 should be 7 (unused).
        for i in 7..15u32 {
            let digit = (parent.0 >> (42 - i * 3)) & 0x7;
            assert_eq!(digit, 7, "unused digit {i} should be 7");
        }
    }

    #[tokio::test]
    async fn broker_table_crud() {
        let table = BrokerTable::new();
        let broker_a = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let broker_b = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));

        assert!(table.get(&CELL_A).is_none());

        table.insert(CELL_A, broker_a.clone());
        table.insert(CELL_B, broker_b.clone());

        assert!(table.get(&CELL_A).is_some());
        assert!(table.get(&CELL_B).is_some());
        assert_eq!(table.get(&CELL_A).unwrap().id(), broker_a.id());

        table.remove(&CELL_A);
        assert!(table.get(&CELL_A).is_none());
        assert!(table.get(&CELL_B).is_some());
    }

    #[tokio::test]
    async fn broker_table_home() {
        let table = BrokerTable::new();
        assert!(table.home().is_none());
        assert!(table.home_cell().is_none());

        let broker = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        table.insert(CELL_A, broker.clone());
        table.set_home(CELL_A);

        assert_eq!(table.home_cell(), Some(CELL_A));
        assert_eq!(table.home().unwrap().id(), broker.id());
    }

    #[tokio::test]
    async fn scoped_aipe_routing() {
        use crate::aipe::{AipeManager, ListAipes};

        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let containers = crate::container::container_manager(global.clone());

        // Two spaces with separate local brokers
        let sb_a = broker::SpaceBroker::new(CELL_A, global.clone(), None);
        let sb_b = broker::SpaceBroker::new(CELL_B, global.clone(), None);

        // Per-space AipeManagers (subscribe to their local broker in on_start)
        let mgr_a = AipeManager::spawn(AipeManager::new(
            CELL_A,
            sb_a.local().clone(),
            containers.clone(),
        ));
        let mgr_b = AipeManager::spawn(AipeManager::new(
            CELL_B,
            sb_b.local().clone(),
            containers.clone(),
        ));

        // Wait for subscriptions
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Publish Create targeting space A on space A's local broker
        let create = aipe::CreateAipe {
            username: "alice".into(),
            bio: "test".into(),
            space: CELL_A,
            cell: None,
            skills: vec![],
            spawned_by: None,
        };
        let _ = sb_a
            .local()
            .tell(Publish {
                topic: "aipe/request".into(),
                message: Envelope::new(
                    "aipe/request",
                    aipe::Msg::Request(aipe::Request::Create(create)),
                ),
            })
            .await;

        // Wait for processing
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Space A has the aipe
        let list_a = mgr_a.ask(ListAipes { space: None }).await.unwrap();
        assert_eq!(list_a.len(), 1, "space A should have 1 aipe");
        assert_eq!(list_a[0].username, "alice");

        // Space B has none
        let list_b = mgr_b.ask(ListAipes { space: None }).await.unwrap();
        assert_eq!(list_b.len(), 0, "space B should have 0 aipes");
    }

    #[tokio::test]
    async fn join_creates_space_and_registers_in_broker_table() {
        let global = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let containers = crate::container::container_manager(global.clone());
        let broker_table = BrokerTable::new();

        let registry = space_manager(global.clone(), containers, None, broker_table.clone());
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Subscribe to space events on global broker
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

        use crate::test_util::Sink;
        let sink = Sink::spawn(Sink(tx));
        let _ = global
            .tell(Subscribe {
                topic: Pattern::new("space/**").unwrap(),
                recipient: sink.recipient(),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Join a remote space
        let remote_cell = CELL_B;
        let _ = global
            .tell(Publish {
                topic: "space/request".into(),
                message: Envelope::new(
                    "space/request",
                    space::Msg::Request(space::Request::Join(remote_cell)),
                ),
            })
            .await;

        // Wait for processing
        tokio::time::sleep(Duration::from_millis(200)).await;

        // Should have a broker registered for the remote cell
        assert!(
            broker_table.get(&remote_cell).is_some(),
            "joined space should be in broker table"
        );

        // Should receive Joined response + Created event
        let mut got_joined = false;
        let mut got_created = false;
        while let Ok(msg) = rx.try_recv() {
            if let Msg::Space(space::Msg::Response(space::Response::Joined(info))) = &msg.msg {
                assert_eq!(info.cell, remote_cell);
                got_joined = true;
            }
            if let Msg::Space(space::Msg::Event(space::Event::Created(info))) = &msg.msg {
                if info.cell == remote_cell {
                    got_created = true;
                }
            }
        }
        assert!(got_joined, "should receive Joined response");
        assert!(got_created, "should receive Created event");

        let _ = registry.stop_gracefully().await;
    }
}
