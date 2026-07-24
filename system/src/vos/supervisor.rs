//! `VosSpaceNode` — one in-process `vos::node::VosNode` per space, driven on a
//! dedicated OS thread.
//!
//! Embedding contract (see `docs/vos-integration.md`): `run_forever_with`
//! blocks its thread and idle-exits the moment every agent thread has
//! finished — a zero-agent node returns before `on_tick` ever fires, so boot
//! must carry the first agent. `on_tick` is the only mutable access to a
//! running node; cross-thread invokes go through the local-only
//! `InvokeHandle` (blocking std mpsc → always `spawn_blocking` from async).
//! "Loop returned" is a state (`has_exited`), not a crash.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use qdos_system_api::msg::aipe::{self, AipeInfo, AipeStatus, LogEntry};
use qdos_system_api::msg::{AipeId, H3Cell};
use tokio::sync::oneshot;
use vos::abi::service::ServiceId;
use vos::actors::client::{ClientError, Invoker};
use vos::node::{AgentConfig, Consistency, InvokeHandle, REGISTRY_AGENT_NAME, VosNode};
use vos::registry::{RegistryRef, Status, SyncFloor, instance_service_id};
use vos::value::{Msg, TAG_DYNAMIC, Value};

use super::events::{self, EventTx};
use super::genesis::{MintedSpace, registry_replication_id};
use super::identity::{NodeKey, OperatorKey};
use crate::BrokerRef;

/// Result of one agent thread after teardown (mirror of `vos::node::AgentResult`).
#[derive(Debug)]
pub struct AgentSummary {
    pub id: ServiceId,
    pub panics: u32,
    pub error: Option<String>,
}

#[derive(Debug)]
pub enum VosError {
    /// Node failed to boot (thread setup, registration, key I/O).
    Boot(String),
    /// The router loop has returned; the node no longer serves invokes.
    NodeExited,
    /// Invoke returned nothing — vos conflates timeout, no-route and
    /// disconnect in one `None` (P0 finding).
    TimeoutOrNoRoute(ServiceId),
    /// A registry catalog op returned a non-Ok status.
    Registry(Status),
    /// The typed client layer failed (unreachable, bad reply shape, …).
    Client(String),
    Io(std::io::Error),
}

impl std::fmt::Display for VosError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Boot(msg) => write!(f, "vos node boot failed: {msg}"),
            Self::NodeExited => write!(f, "vos node has exited"),
            Self::TimeoutOrNoRoute(id) => {
                write!(f, "invoke to {:08x} timed out or found no route", id.0)
            }
            Self::Registry(status) => write!(f, "registry op returned status {status}"),
            Self::Client(msg) => write!(f, "registry client: {msg}"),
            Self::Io(e) => write!(f, "io: {e}"),
        }
    }
}

impl std::error::Error for VosError {}

impl From<std::io::Error> for VosError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// An agent to register directly on the node (no registry involved).
pub struct InitialAgent {
    /// Canonical PVM blob (`b"JAR"` magic — already transpiled).
    pub blob: Vec<u8>,
    pub name: Option<String>,
    /// `Consistency::Local` + redb under the space's data dir when true;
    /// `Consistency::Ephemeral` otherwise.
    pub persist: bool,
}

pub enum BootMode {
    /// Core scope: direct agents, no registry, no signer. Must carry at
    /// least one agent — a zero-agent loop exits instantly.
    Bare { initial_agents: Vec<InitialAgent> },
    /// Space scope: registry at `ServiceId::REGISTRY` restored from the
    /// minted space's redb, operator signer for catalog ops, reconcile-spawn
    /// of installed agents. `programs` maps `blake2b_256(pvm)` → blob (the
    /// P0 in-memory stand-in for a content-addressed store).
    Space {
        registry_pvm: Vec<u8>,
        /// `None` boots without a signer: catalog mutations fail closed.
        operator: Option<OperatorKey>,
        minted: MintedSpace,
        programs: HashMap<[u8; 32], Vec<u8>>,
    },
}

pub struct VosSpaceConfig {
    pub cell: H3Cell,
    pub data_dir: PathBuf,
    /// The space-local broker (what `AipeManager` owns in P1).
    pub broker: BrokerRef,
    pub mode: BootMode,
    /// Cadence of the Space-mode reconcile pass (vosx uses 2 s).
    pub reconcile_every: Duration,
    pub invoke_timeout: Duration,
}

impl VosSpaceConfig {
    pub fn new(cell: H3Cell, data_dir: PathBuf, broker: BrokerRef, mode: BootMode) -> Self {
        Self {
            cell,
            data_dir,
            broker,
            mode,
            reconcile_every: Duration::from_secs(2),
            invoke_timeout: Duration::from_secs(10),
        }
    }
}

/// Bounded-timeout [`Invoker`] over the cross-thread `InvokeHandle` — the
/// out-of-router-thread mirror of vosx's `TimedNode`. Blocks the calling
/// thread; always drive it from `spawn_blocking`.
struct HandleInvoker {
    handle: Arc<InvokeHandle>,
    timeout: Duration,
}

impl Invoker for HandleInvoker {
    fn invoke(
        &mut self,
        target: ServiceId,
        payload: Vec<u8>,
    ) -> impl Future<Output = Result<Value, ClientError>> + '_ {
        let outcome = self.handle.invoke_with_timeout(target, payload, self.timeout);
        async move {
            match outcome {
                Some(b) if b.is_empty() => Ok(Value::Unit),
                Some(b) => Ok(<Value as vos::Decode>::decode(&b)),
                None => Err(ClientError::Unreachable),
            }
        }
    }
}

enum NodeCmd {
    Register {
        agent: InitialAgent,
        reply: oneshot::Sender<Result<ServiceId, VosError>>,
    },
    StopAgent {
        id: ServiceId,
        reply: oneshot::Sender<bool>,
    },
}

pub struct VosSpaceNode {
    cell: H3Cell,
    prefix: u16,
    space_id: Option<[u8; 32]>,
    invoke: Arc<InvokeHandle>,
    invoke_timeout: Duration,
    shutdown: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
    idle_exited: Arc<AtomicBool>,
    cmd_tx: std_mpsc::Sender<NodeCmd>,
    events: EventTx,
    router: Option<std::thread::JoinHandle<Vec<AgentSummary>>>,
}

impl VosSpaceNode {
    pub async fn boot(cfg: VosSpaceConfig) -> Result<Self, VosError> {
        if let BootMode::Bare { initial_agents } = &cfg.mode
            && initial_agents.is_empty()
        {
            return Err(VosError::Boot(
                "a bare node needs at least one initial agent (a zero-agent \
                 run_forever loop exits before on_tick ever fires)"
                    .into(),
            ));
        }
        std::fs::create_dir_all(&cfg.data_dir)?;

        let (event_tx, event_rx) = events::channel();
        events::spawn_pump(cfg.broker.clone(), event_rx);

        let (cmd_tx, cmd_rx) = std_mpsc::channel();
        let (ready_tx, ready_rx) = oneshot::channel();
        let exited = Arc::new(AtomicBool::new(false));
        let idle_exited = Arc::new(AtomicBool::new(false));

        let space_id = match &cfg.mode {
            BootMode::Bare { .. } => None,
            BootMode::Space { minted, .. } => Some(minted.space_id),
        };

        let thread_events = event_tx.clone();
        let thread_exited = exited.clone();
        let thread_idle = idle_exited.clone();
        let cell = cfg.cell;
        let router = std::thread::Builder::new()
            .name(format!("vos-{:016x}", cell.0))
            .spawn(move || {
                node_thread(cfg, cmd_rx, ready_tx, thread_events, thread_exited, thread_idle)
            })
            .map_err(|e| VosError::Boot(format!("spawn router thread: {e}")))?;

        let (invoke, shutdown, prefix, invoke_timeout) = ready_rx
            .await
            .map_err(|_| VosError::Boot("router thread died before ready".into()))??;

        Ok(Self {
            cell,
            prefix,
            space_id,
            invoke: Arc::new(invoke),
            invoke_timeout,
            shutdown,
            exited,
            idle_exited,
            cmd_tx,
            events: event_tx,
            router: Some(router),
        })
    }

    pub fn cell(&self) -> H3Cell {
        self.cell
    }

    pub fn node_prefix(&self) -> u16 {
        self.prefix
    }

    pub fn space_id(&self) -> Option<[u8; 32]> {
        self.space_id
    }

    /// True once the router loop has returned (idle-exit or shutdown).
    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// True when the loop returned on its own because every agent thread
    /// finished — an idle-exit, not a requested shutdown. Captured before
    /// teardown flips the node-wide flag; this is the signal a P1 supervisor
    /// keys restart policy on.
    pub fn idle_exited(&self) -> bool {
        self.idle_exited.load(Ordering::SeqCst)
    }

    /// Flag observed by the router loop within ~50 ms; safe to store from
    /// signal handlers or other threads.
    pub fn shutdown_handle(&self) -> Arc<AtomicBool> {
        self.shutdown.clone()
    }

    /// Invoke a method on an agent, publishing `ExecDone`/`ExecError` on
    /// `aipe/{id}/exec`. Local-only (the spike attaches no network).
    pub async fn invoke(
        &self,
        target: ServiceId,
        msg: Msg,
        timeout: Option<Duration>,
    ) -> Result<Value, VosError> {
        let mut payload = vec![TAG_DYNAMIC];
        payload.extend(vos::Encode::encode(&msg));
        let reply = self.invoke_raw(target, payload, timeout).await?;
        if reply.is_empty() {
            return Ok(Value::Unit);
        }
        Ok(vos::Decode::decode(&reply))
    }

    /// Raw invoke: pre-encoded payload in, unwrapped reply bytes out.
    pub async fn invoke_raw(
        &self,
        target: ServiceId,
        payload: Vec<u8>,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, VosError> {
        if self.has_exited() {
            return Err(VosError::NodeExited);
        }
        let handle = self.invoke.clone();
        let timeout = timeout.unwrap_or(self.invoke_timeout);
        let reply = tokio::task::spawn_blocking(move || {
            handle.invoke_with_timeout(target, payload, timeout)
        })
        .await
        .expect("invoke task panicked");

        let aipe = AipeId(target.0);
        match reply {
            Some(output) => {
                events::emit(
                    &self.events,
                    format!("aipe/{}/exec", aipe.0),
                    // gas_used is unpopulatable: the invoke path returns only
                    // unwrapped reply bytes (P0 finding).
                    aipe::Event::ExecDone { aipe, output: output.clone(), gas_used: 0 },
                );
                Ok(output)
            }
            None => {
                events::emit(
                    &self.events,
                    format!("aipe/{}/exec", aipe.0),
                    aipe::Event::ExecError {
                        aipe,
                        error: "invoke timed out or found no route".into(),
                    },
                );
                Err(VosError::TimeoutOrNoRoute(target))
            }
        }
    }

    /// Register an agent on the running node (post-boot, via `on_tick`).
    /// Latency: one router tick (≤ ~50 ms idle) plus registration.
    pub async fn register_agent(&self, agent: InitialAgent) -> Result<ServiceId, VosError> {
        if self.has_exited() {
            return Err(VosError::NodeExited);
        }
        let (reply, rx) = oneshot::channel();
        self.cmd_tx
            .send(NodeCmd::Register { agent, reply })
            .map_err(|_| VosError::NodeExited)?;
        rx.await.map_err(|_| VosError::NodeExited)?
    }

    /// Stop one agent without touching the node. Emits `aipe/removed`.
    pub async fn stop_agent(&self, id: ServiceId) -> Result<bool, VosError> {
        if self.has_exited() {
            return Err(VosError::NodeExited);
        }
        let (reply, rx) = oneshot::channel();
        self.cmd_tx
            .send(NodeCmd::StopAgent { id, reply })
            .map_err(|_| VosError::NodeExited)?;
        rx.await.map_err(|_| VosError::NodeExited)
    }

    /// Publish a program into the space's registry catalog (Space mode).
    /// Hash convention: bare blake2b-256 of the PVM bytes (vosx blob-store
    /// parity). Empty auth → the operator signer signs on relay; without a
    /// signer the registry fails closed with `Status::Forbidden`.
    pub async fn publish_program(
        &self,
        name: &str,
        version: &str,
        pvm: &[u8],
    ) -> Result<[u8; 32], VosError> {
        let hash: [u8; 32] = vos::crypto::blake2b_hash(b"", &[pvm]);
        let (name, version) = (name.to_owned(), version.to_owned());
        let status = self
            .registry_blocking(move |inv, reg| {
                vos::block_on(reg.publish(inv, name, version, hash.to_vec(), false, Vec::new()))
            })
            .await?;
        match status {
            Status::Ok => Ok(hash),
            other => Err(VosError::Registry(other)),
        }
    }

    /// Install a published program as a named agent instance. Writes the
    /// catalog row only — the on_tick reconcile pass spawns it (within
    /// `reconcile_every`). Returns the ServiceId the instance will run at.
    pub async fn install_agent(
        &self,
        instance: &str,
        program: &str,
        version: &str,
        program_hash: [u8; 32],
        consistency: Consistency,
    ) -> Result<ServiceId, VosError> {
        let id = ServiceId(instance_service_id(instance, self.prefix));
        let (instance, program, version) =
            (instance.to_owned(), program.to_owned(), version.to_owned());
        let status = self
            .registry_blocking(move |inv, reg| {
                vos::block_on(reg.install(
                    inv,
                    instance,
                    program,
                    version,
                    program_hash.to_vec(),
                    vec![0u8; 32],
                    consistency as u8,
                    Vec::new(),
                    Vec::new(),
                    false,
                    SyncFloor::Member,
                    Vec::new(),
                ))
            })
            .await?;
        match status {
            Status::Ok => Ok(id),
            other => Err(VosError::Registry(other)),
        }
    }

    /// The registry's signing root (genesis `set_root` anchor).
    pub async fn registry_root(&self) -> Result<Vec<u8>, VosError> {
        self.registry_blocking(|inv, reg| vos::block_on(reg.root(inv))).await
    }

    /// A peer's auth role in the registry (`AUTH_ROLE_*`).
    pub async fn registry_peer_role(&self, peer_id: Vec<u8>) -> Result<u8, VosError> {
        self.registry_blocking(move |inv, reg| vos::block_on(reg.peer_role(inv, peer_id)))
            .await
    }

    /// Run a typed registry call on the blocking pool through the
    /// cross-thread invoke handle.
    async fn registry_blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut HandleInvoker, RegistryRef) -> Result<T, ClientError> + Send + 'static,
    ) -> Result<T, VosError> {
        if self.has_exited() {
            return Err(VosError::NodeExited);
        }
        let mut inv =
            HandleInvoker { handle: self.invoke.clone(), timeout: self.invoke_timeout };
        tokio::task::spawn_blocking(move || f(&mut inv, RegistryRef::at(ServiceId::REGISTRY)))
            .await
            .expect("registry task panicked")
            .map_err(|e| VosError::Client(format!("{e:?}")))
    }

    /// Flip the shutdown flag and join the router thread, surfacing each
    /// agent's teardown result. Consuming self guarantees the redb handles
    /// are released before any re-boot on the same data dir.
    pub async fn shutdown_and_collect(mut self) -> Result<Vec<AgentSummary>, VosError> {
        self.shutdown.store(true, Ordering::SeqCst);
        let router = self.router.take().expect("router joined twice");
        tokio::task::spawn_blocking(move || router.join())
            .await
            .expect("join task panicked")
            .map_err(|_| VosError::Boot("router thread panicked".into()))
    }
}

/// Everything node-side runs on this dedicated thread: build, register,
/// drive, collect. The `VosNode` never crosses a thread boundary.
fn node_thread(
    cfg: VosSpaceConfig,
    cmd_rx: std_mpsc::Receiver<NodeCmd>,
    ready_tx: oneshot::Sender<Result<(InvokeHandle, Arc<AtomicBool>, u16, Duration), VosError>>,
    events: EventTx,
    exited: Arc<AtomicBool>,
    idle_exited: Arc<AtomicBool>,
) -> Vec<AgentSummary> {
    let VosSpaceConfig { cell, data_dir, broker: _, mode, reconcile_every, invoke_timeout } = cfg;

    let node_key = match NodeKey::load_or_create(&data_dir.join("node.key")) {
        Ok(k) => k,
        Err(e) => {
            let _ = ready_tx.send(Err(VosError::Boot(format!("node key: {e}"))));
            return Vec::new();
        }
    };
    let prefix = node_key.prefix();
    let mut node = VosNode::with_prefix(prefix);

    let mut space_programs: Option<HashMap<[u8; 32], Vec<u8>>> = None;
    match mode {
        BootMode::Bare { initial_agents } => {
            for agent in initial_agents {
                register_direct(&mut node, &data_dir, cell, &events, agent);
            }
        }
        BootMode::Space { registry_pvm, operator, minted, programs } => {
            // Signer before registry registration — its thread captures it.
            // (`set_operator_peer` is network-gated and only admits network
            // callers to confined agents; in-process invokes are
            // `Caller::System` and never consult it.)
            if let Some(op) = &operator {
                node.set_operator_signer(op.catalog_signer());
            }
            let rep = registry_replication_id(&minted.space_id);
            let reg_cfg = AgentConfig::new(registry_pvm)
                .with_name(REGISTRY_AGENT_NAME)
                .with_consistency(Consistency::Crdt)
                .with_replication_id(rep)
                .persist(&data_dir);
            node.register_at_id(reg_cfg, ServiceId::REGISTRY);
            space_programs = Some(programs);
        }
    }

    let _ = ready_tx.send(Ok((
        node.invoke_handle(),
        node.shutdown_handle(),
        prefix,
        invoke_timeout,
    )));

    let mut last_reconcile = Instant::now() - reconcile_every;
    node.run_forever_with(|n| {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                NodeCmd::Register { agent, reply } => {
                    let id = register_direct(n, &data_dir, cell, &events, agent);
                    let _ = reply.send(Ok(id));
                }
                NodeCmd::StopAgent { id, reply } => {
                    let stopped = n.stop_agent(id);
                    if stopped {
                        events::emit(&events, "aipe/removed", aipe::Event::Removed(AipeId(id.0)));
                    }
                    let _ = reply.send(stopped);
                }
            }
        }
        if let Some(programs) = &space_programs
            && last_reconcile.elapsed() >= reconcile_every
        {
            last_reconcile = Instant::now();
            reconcile_installed(n, programs, prefix, &data_dir, cell, &events);
        }
    });

    // Capture the exit cause BEFORE collect() — teardown flips the node-wide
    // shutdown flag itself, erasing the idle-exit/shutdown distinction.
    let requested = node.shutdown_handle().load(Ordering::Relaxed);
    idle_exited.store(!requested, Ordering::SeqCst);
    exited.store(true, Ordering::SeqCst);
    tracing::info!(cell = cell.0, requested, "vos node loop returned, collecting");
    node.collect()
        .into_iter()
        .map(|r| AgentSummary { id: r.id, panics: r.panics, error: r.error })
        .collect()
}

/// Register an agent directly (no registry) and emit `Created` + a lifecycle
/// log entry, mirroring the retired aipex event surface.
fn register_direct(
    node: &mut VosNode,
    data_dir: &std::path::Path,
    cell: H3Cell,
    events: &EventTx,
    agent: InitialAgent,
) -> ServiceId {
    let InitialAgent { blob, name, persist } = agent;
    let mut cfg = AgentConfig::new(blob);
    if let Some(name) = &name {
        cfg = cfg.with_name(name);
    }
    cfg = if persist {
        cfg.with_consistency(Consistency::Local).persist(data_dir)
    } else {
        cfg.with_consistency(Consistency::Ephemeral)
    };
    let id = node.register(cfg);
    let username = name.unwrap_or_else(|| format!("svc-{:08x}", id.0));
    announce_created(events, cell, id, username);
    id
}

/// Space-mode reconcile: registry catalog rows → running agents (port of
/// vosx `reconcile_installed_agents`, minus peer blob fetch). Sync-invoking
/// the registry — a PVM actor — from `on_tick` is the contract-safe case.
fn reconcile_installed(
    node: &mut VosNode,
    programs: &HashMap<[u8; 32], Vec<u8>>,
    prefix: u16,
    data_dir: &std::path::Path,
    cell: H3Cell,
    events: &EventTx,
) {
    const MAX_SPAWNS_PER_PASS: usize = 4;

    let reg = RegistryRef::at(ServiceId::REGISTRY);
    let rows = match vos::block_on(reg.agents(&mut &*node)) {
        Ok(rows) => rows,
        Err(e) => {
            tracing::debug!("reconcile: agents query failed: {e:?}");
            return;
        }
    };

    let mut spawned = 0usize;
    for row in rows {
        if spawned >= MAX_SPAWNS_PER_PASS {
            break;
        }
        if row.instance_name == REGISTRY_AGENT_NAME {
            continue;
        }
        let id = ServiceId(instance_service_id(&row.instance_name, prefix));
        // `has_agent` stays true for stopped agents — the slot is taken.
        if node.has_agent(id) {
            continue;
        }
        let Some(blob) = programs.get(&row.program_hash) else {
            tracing::warn!(
                instance = %row.instance_name,
                "reconcile: no blob for program hash, skipping"
            );
            continue;
        };
        let cfg = AgentConfig::new(blob.clone()).with_name(&row.instance_name);
        let cfg = match row.consistency {
            0 => cfg.with_consistency(Consistency::Ephemeral),
            1 => cfg.with_consistency(Consistency::Local).persist(data_dir),
            2 => cfg
                .with_consistency(Consistency::Crdt)
                .with_replication_id(row.replication_id)
                .persist(data_dir),
            other => {
                tracing::warn!(
                    instance = %row.instance_name,
                    consistency = other,
                    "reconcile: consistency unsupported in P0 (Raft needs a network)"
                );
                continue;
            }
        };
        node.register_at_id(cfg, id);
        announce_created(events, cell, id, row.instance_name);
        spawned += 1;
    }
}

/// Emit `Created` + the lifecycle `LogAppended`, mirroring the retired
/// aipex event surface.
fn announce_created(events: &EventTx, cell: H3Cell, id: ServiceId, username: String) {
    let aipe = AipeId(id.0);
    events::emit(
        events,
        "aipe/created",
        aipe::Event::Created(AipeInfo {
            id: aipe,
            username: username.clone(),
            bio: String::new(),
            space: cell,
            cell: None,
            status: AipeStatus::Idle,
            skills: Vec::new(),
            spawned_by: None,
            spawned: Vec::new(),
            meta: Default::default(),
        }),
    );
    events::emit(
        events,
        format!("aipe/{}/log", aipe.0),
        aipe::Event::LogAppended {
            aipe,
            entry: LogEntry {
                seq: 0,
                timestamp: unix_millis(),
                source: "system".into(),
                content: format!("agent {username} registered on vos node"),
            },
        },
    );
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
