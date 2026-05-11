//! Backend abstraction for communicating with the qdos system daemon.
//!
//! The app talks to the backend exclusively through a pair of channels
//! (`Cmd` out, `Evt` in) stored in the [`Backend`] resource.
//!
//! [`Backend::spawn`] takes any `T: Transport` and runs it on a dedicated
//! thread, dispatching [`Cmd`]s through the high-level API traits
//! (`SpaceApi`, `AipeApi`, etc.) and sending results back as [`Evt`]s.

#[cfg(feature = "mock-backend")]
pub mod mock;

use std::os::fd::OwnedFd;
use std::sync::{Mutex, mpsc};

use bevy::prelude::*;

use qdos_system_api::msg::aipe;
use qdos_system_api::msg::aipe::CreateTask;
use qdos_system_api::msg::space;
use qdos_system_api::msg::surface;
use qdos_system_api::msg::{ClientMsg, Envelope, Msg, ServerMsg};
use qdos_system_api::transport::Transport;
use qdos_system_api::{AipeApi, AipeId, H3Cell, ScmTransport, SpaceApi};
use tokio::sync::mpsc as tmpsc;

/// Broker topics this client subscribes to.
///
/// We deliberately avoid `**` because high-frequency buses (device/*,
/// display/*, input/*) would flood the client socket and balloon the
/// daemon's memory footprint.
const TOPICS: &[&str] = &[
    "system/*",
    "space/*",
    "aipe/*",
    "machine/*",
    "network/*",
    "storage/*",
    "audio/*",
    "surface/*",
];

// ── Commands (app → backend) ────────────────────────────────────────────────

#[derive(Debug)]
pub enum Cmd {
    // Space CRUD
    ListSpaces,
    CreateSpace(space::CreateSpace),

    DeleteSpace(H3Cell),

    // Aipe CRUD
    ListAipes {
        space: H3Cell,
    },
    GetAipe(AipeId),
    CreateAipe(aipe::CreateAipe),
    DeleteAipe(AipeId),

    // Aipe operations
    Exec {
        aipe: AipeId,
        script: String,
    },
    ReadLog {
        aipe: AipeId,
        after: Option<u64>,
    },
    ListSkills(AipeId),
    InstallSkill {
        aipe: AipeId,
        skill: String,
    },
    UninstallSkill {
        aipe: AipeId,
        skill: String,
    },
    ListTasks(AipeId),
    AssignTask {
        aipe: AipeId,
        task: CreateTask,
    },

    // Metadata
    SetMeta {
        aipe: AipeId,
        key: String,
        value: String,
    },

    // Subscriptions
    Subscribe(String),
}

// ── Events (backend → app) ──────────────────────────────────────────────────

#[derive(Debug)]
pub enum Evt {
    // Responses
    Spaces(Vec<space::SpaceInfo>),
    Aipes(Vec<aipe::AipeInfo>),
    Aipe(aipe::AipeInfo),
    Log(Vec<aipe::LogEntry>),
    Queued,
    Skills(Vec<aipe::InstalledSkill>),
    Tasks(Vec<aipe::Task>),
    TaskCreated(aipe::Task),
    SpaceCreated(space::SpaceInfo),
    SpaceDeleted(H3Cell),
    AipeCreated(aipe::AipeInfo),
    AipeDeleted(AipeId),
    AipeUpdated(aipe::AipeInfo),
    MetaUpdated(aipe::AipeInfo),

    // Broadcast events (from subscriptions)
    AipeStatusChanged {
        aipe: AipeId,
        status: aipe::AipeStatus,
    },
    LogAppended {
        aipe: AipeId,
        entry: aipe::LogEntry,
    },
    TaskAssigned {
        aipe: AipeId,
        task: aipe::Task,
    },
    TaskUpdated {
        aipe: AipeId,
        task: aipe::Task,
    },
    SpaceEvent(space::Event),

    // Surface events
    SurfaceDeclared {
        info: qdos_system_api::msg::surface::SurfaceInfo,
        /// Daemon's `dup` of the declarer's pixel ring memfd, attached
        /// via SCM_RIGHTS. `Some` only when the declared content was
        /// `Content::Pixels`. The receiving Bevy system mmaps it to
        /// composite the surface.
        pixel_ring: Option<OwnedFd>,
    },
    SurfaceUpdated {
        id: qdos_system_api::msg::surface::SurfaceId,
        hints: qdos_system_api::msg::surface::Hints,
    },
    SurfaceWithdrawn(qdos_system_api::msg::surface::SurfaceId),

    // Errors
    Error(String),
}

// ── Backend resource ────────────────────────────────────────────────────────

/// Channel pair for communicating with the system backend.
///
/// The receiver is wrapped in a `Mutex` so the resource is `Sync`
/// (required by Bevy).  Only one system ever reads it (`process_backend_events`
/// in `First`), so the lock is uncontended.
#[derive(Resource)]
pub struct Backend {
    tx: mpsc::Sender<Cmd>,
    rx: Mutex<mpsc::Receiver<Evt>>,
    pub connected: bool,
}

impl Backend {
    /// Create a Backend from pre-built channel endpoints.
    pub fn new(tx: mpsc::Sender<Cmd>, rx: mpsc::Receiver<Evt>) -> Self {
        Self {
            tx,
            rx: Mutex::new(rx),
            connected: true,
        }
    }

    /// Spawn a backend thread that owns `transport` and dispatches commands
    /// through the high-level API traits.
    ///
    /// Works with any `Transport` implementation — `MockTransport` for tests,
    /// `UnixTransport` for production.
    pub fn spawn<T>(transport: T) -> Self
    where
        T: Transport + Send + 'static,
    {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();

        std::thread::Builder::new()
            .name("backend".into())
            .spawn(move || {
                pollster::block_on(run_transport(transport, cmd_rx, evt_tx));
            })
            .expect("spawn backend thread");

        Self::new(cmd_tx, evt_rx)
    }

    /// Connect to the qdos system daemon over a Unix socket.
    ///
    /// Spawns a backend thread with its own tokio runtime for async I/O.
    /// Reads `QDOS_SOCKET` env var, falls back to the default socket path.
    pub fn connect() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();

        std::thread::Builder::new()
            .name("backend".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .build()
                    .expect("backend tokio runtime");
                rt.block_on(async {
                    let path = qdos_system_api::socket_path();
                    match ScmTransport::connect(&path).await {
                        Ok(transport) => {
                            info!("connected to daemon at {path}");
                            run_scm_transport(transport, cmd_rx, evt_tx).await;
                        }
                        Err(e) => {
                            warn!("daemon not available at {path}: {e}");
                            let _ = evt_tx
                                .send(Evt::Error(format!("daemon not available at {path}: {e}")));
                        }
                    }
                });
            })
            .expect("spawn backend thread");

        Self::new(cmd_tx, evt_rx)
    }

    /// Send a command to the backend.  Non-blocking, fire-and-forget.
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    /// Drain all pending events from the backend.
    pub fn poll(&self) -> Vec<Evt> {
        let rx = self.rx.lock().unwrap();
        rx.try_iter().collect()
    }

    /// A backend with no daemon connected.  Commands are silently dropped,
    /// no events arrive.  The app runs with demo data until a real backend
    /// is wired in.
    pub fn disconnected() -> Self {
        let (tx, _dropped_rx) = mpsc::channel();
        let (_dropped_tx, rx) = mpsc::channel();
        Self {
            tx,
            rx: Mutex::new(rx),
            connected: false,
        }
    }
}

// ── Transport dispatch loop ─────────────────────────────────────────────────

/// Sentinel cell: SetContext(H3Cell(0)) resets to the global broker.
const GLOBAL_CONTEXT: H3Cell = H3Cell(0);

/// Process commands by calling the appropriate API trait methods on the
/// transport.  Each command maps directly to one high-level API call.
async fn run_transport<T: Transport>(
    mut transport: T,
    cmd_rx: mpsc::Receiver<Cmd>,
    evt_tx: mpsc::Sender<Evt>,
) {
    // Subscribe to the topics we actually care about. We deliberately do
    // NOT subscribe to `**` — high-frequency internal buses (device/*,
    // display/*, input/*) would flood the client socket and OOM the
    // daemon (tasks accumulate under Spawned delivery when this side's
    // reader is slow).
    for pattern in TOPICS {
        if let Err(e) = transport.subscribe(pattern).await {
            let _ = evt_tx.send(Evt::Error(format!("subscribe {pattern} failed: {e}")));
            return;
        }
    }

    // Track which space context is active so we can switch as needed.
    let mut current_context: Option<H3Cell> = None;

    for cmd in cmd_rx {
        // Space operations need the global broker; aipe operations need
        // the space-local broker.  Switch context as needed.
        let target_ctx = cmd_context(&cmd, current_context);
        if target_ctx != current_context {
            let cell = target_ctx.unwrap_or(GLOBAL_CONTEXT);
            match transport.set_context(cell).await {
                Ok(_) => {
                    current_context = target_ctx;
                    // Re-subscribe on the new broker.
                    for pattern in TOPICS {
                        let _ = transport.subscribe(pattern).await;
                    }
                }
                Err(e) => {
                    let _ = evt_tx.send(Evt::Error(format!("set context failed: {e}")));
                    continue;
                }
            }
        }

        let evt = dispatch(&mut transport, cmd).await;
        if evt_tx.send(evt).is_err() {
            break; // App dropped its end.
        }
    }
}

/// Return the space context a command needs, or None for global.
fn cmd_context(cmd: &Cmd, current: Option<H3Cell>) -> Option<H3Cell> {
    match cmd {
        // Space CRUD operates on the global broker.
        Cmd::ListSpaces | Cmd::CreateSpace(_) | Cmd::DeleteSpace(_) | Cmd::Subscribe(_) => None,
        // Aipe operations that carry a space → set context to it.
        Cmd::ListAipes { space } => Some(*space),
        Cmd::CreateAipe(req) => Some(req.space),
        // Other aipe operations — keep whatever context is already set.
        Cmd::GetAipe(_)
        | Cmd::DeleteAipe(_)
        | Cmd::Exec { .. }
        | Cmd::ReadLog { .. }
        | Cmd::ListSkills(_)
        | Cmd::InstallSkill { .. }
        | Cmd::UninstallSkill { .. }
        | Cmd::ListTasks(_)
        | Cmd::AssignTask { .. }
        | Cmd::SetMeta { .. } => current,
    }
}

async fn dispatch<T: Transport>(transport: &mut T, cmd: Cmd) -> Evt {
    match cmd {
        // ── Space ───────────────────────────────────────────────────────
        Cmd::ListSpaces => transport
            .list_spaces(None)
            .await
            .map(Evt::Spaces)
            .unwrap_or_else(err),

        Cmd::CreateSpace(req) => transport
            .create_space(req)
            .await
            .map(Evt::SpaceCreated)
            .unwrap_or_else(err),

        Cmd::DeleteSpace(cell) => transport
            .delete_space(cell)
            .await
            .map(|()| Evt::SpaceDeleted(cell))
            .unwrap_or_else(err),

        // ── Aipe CRUD ──────────────────────────────────────────────────
        Cmd::ListAipes { space } => transport
            .list_aipes(Some(space))
            .await
            .map(Evt::Aipes)
            .unwrap_or_else(err),

        Cmd::GetAipe(id) => transport
            .get_aipe(id)
            .await
            .map(Evt::Aipe)
            .unwrap_or_else(err),

        Cmd::CreateAipe(req) => transport
            .create_aipe(req)
            .await
            .map(Evt::AipeCreated)
            .unwrap_or_else(err),

        Cmd::DeleteAipe(id) => transport
            .delete_aipe(id)
            .await
            .map(|()| Evt::AipeDeleted(id))
            .unwrap_or_else(err),

        // ── Aipe operations ────────────────────────────────────────────
        Cmd::InstallSkill { aipe, skill } => transport
            .install_skill(aipe, &skill)
            .await
            .map(Evt::AipeUpdated)
            .unwrap_or_else(err),

        Cmd::UninstallSkill { aipe, skill } => transport
            .uninstall_skill(aipe, &skill)
            .await
            .map(Evt::AipeUpdated)
            .unwrap_or_else(err),

        Cmd::AssignTask { aipe, task } => transport
            .assign_task(aipe, task)
            .await
            .map(Evt::TaskCreated)
            .unwrap_or_else(err),

        Cmd::Exec { aipe, script } => transport
            .exec(aipe, &script)
            .await
            .map(|()| Evt::Queued)
            .unwrap_or_else(err),

        Cmd::ReadLog { aipe, after } => transport
            .read_log(aipe, after)
            .await
            .map(Evt::Log)
            .unwrap_or_else(err),

        Cmd::ListSkills(aipe) => transport
            .list_skills(aipe)
            .await
            .map(Evt::Skills)
            .unwrap_or_else(err),

        Cmd::ListTasks(aipe) => transport
            .list_tasks(aipe)
            .await
            .map(Evt::Tasks)
            .unwrap_or_else(err),

        Cmd::SetMeta { aipe, key, value } => transport
            .set_meta(aipe, &key, &value)
            .await
            .map(Evt::MetaUpdated)
            .unwrap_or_else(err),

        Cmd::Subscribe(pattern) => transport
            .subscribe(&pattern)
            .await
            .map(|()| Evt::Spaces(vec![])) // Ack — no payload.
            .unwrap_or_else(err),
    }
}

fn err(e: std::io::Error) -> Evt {
    Evt::Error(e.to_string())
}

// ── Split-transport runner (production / Unix path) ─────────────────────────

/// A `Transport` over a shared [`ScmTransport`] clone: writes go
/// straight to the channel (the channel serialises sends with an
/// internal mutex), reads come from a tokio mpsc fed by the reader
/// task. Only response-shaped messages (`Ack`, `ContextSet`, `Error`,
/// or a `Delivery` carrying a `Response(_)` Msg variant) reach `recv`
/// — broadcast events are forwarded out-of-band so the dispatch loop
/// can emit them as [`Evt`]s without interleaving with the
/// request/response framing the API trait macros rely on.
struct ResponseChannel {
    chan: ScmTransport,
    response_rx: tmpsc::UnboundedReceiver<ServerMsg>,
}

impl conduits::Channel for ResponseChannel {
    type Send = ClientMsg;
    type Recv = ServerMsg;

    async fn send(&mut self, msg: &ClientMsg) -> std::io::Result<()> {
        ScmTransport::send(&self.chan, msg).await
    }

    async fn recv(&mut self) -> std::io::Result<Option<ServerMsg>> {
        Ok(self.response_rx.recv().await)
    }
}

/// True for `Msg` variants that represent a response to a request.
/// Routing key: response-shaped Deliveries go to the response channel,
/// everything else (events, echoed requests) to the events channel.
fn is_response_msg(msg: &Msg) -> bool {
    matches!(
        msg,
        Msg::Aipe(aipe::Msg::Response(_))
            | Msg::Space(space::Msg::Response(_))
            | Msg::Surface(surface::Msg::Response(_))
            | Msg::Skill(qdos_system_api::msg::skill::Msg::Response(_))
            | Msg::Machine(qdos_system_api::msg::machine::Msg::Response(_))
            | Msg::Audio(qdos_system_api::msg::audio::Msg::Response(_))
            | Msg::Network(qdos_system_api::msg::network::Msg::Response(_))
            | Msg::Region(qdos_system_api::msg::region::Msg::Response(_))
            | Msg::P2p(qdos_system_api::msg::p2p::Msg::Response(_))
            | Msg::Install(qdos_system_api::msg::install::Msg::Response(_))
    )
}

/// Map a broker-delivered envelope (plus any fds that rode along via
/// SCM_RIGHTS) to the matching [`Evt`] variant, or `None` if the
/// envelope isn't something Bevy systems care about (e.g. echoed
/// requests, broadcast events on topics we don't yet surface).
///
/// The reader task pairs fds with their frame, so `fds[0]` for an
/// `Event::Declared` is the daemon's `dup` of the surface's pixel
/// ring (when the declared `Content` was `Content::Pixels`).
fn envelope_to_evt(env: Envelope, mut fds: Vec<OwnedFd>) -> Option<Evt> {
    match env.msg {
        Msg::Surface(surface::Msg::Event(surface::Event::Declared { info, .. })) => {
            // Pixel-ring fd, if any, is the first attached fd.
            let pixel_ring = if fds.is_empty() { None } else { Some(fds.remove(0)) };
            Some(Evt::SurfaceDeclared { info, pixel_ring })
        }
        Msg::Surface(surface::Msg::Event(surface::Event::Updated { id, hints })) => {
            Some(Evt::SurfaceUpdated { id, hints })
        }
        Msg::Surface(surface::Msg::Event(surface::Event::Withdrawn(id))) => {
            Some(Evt::SurfaceWithdrawn(id))
        }
        Msg::Space(space::Msg::Event(event)) => Some(Evt::SpaceEvent(event)),
        Msg::Aipe(aipe::Msg::Event(aipe::Event::StatusChanged { aipe, status })) => {
            Some(Evt::AipeStatusChanged { aipe, status })
        }
        Msg::Aipe(aipe::Msg::Event(aipe::Event::LogAppended { aipe, entry })) => {
            Some(Evt::LogAppended { aipe, entry })
        }
        Msg::Aipe(aipe::Msg::Event(aipe::Event::TaskAssigned { aipe, task })) => {
            Some(Evt::TaskAssigned { aipe, task })
        }
        Msg::Aipe(aipe::Msg::Event(aipe::Event::TaskUpdated { aipe, task })) => {
            Some(Evt::TaskUpdated { aipe, task })
        }
        _ => None,
    }
}

/// Production runner used by [`Backend::connect`].
///
/// Uses a single shared [`ScmTransport`] (cloned cheaply via Arc) so
/// every `recv` goes through `recvmsg` with an ancillary buffer —
/// that's what keeps SCM_RIGHTS fds attached to incoming frames from
/// being silently dropped by the kernel. A dedicated reader task is
/// the only consumer of the inbound byte stream; the dispatch loop
/// only ever *sends* on its own clone, with response-shaped messages
/// delivered to it via a tokio mpsc the reader task fills.
///
/// Topics are subscribed before the reader task spawns, so the
/// bootstrap Ack handshake is a straight send/recv on the channel —
/// no race for fragments.
async fn run_scm_transport(
    transport: ScmTransport,
    cmd_rx: mpsc::Receiver<Cmd>,
    evt_tx: mpsc::Sender<Evt>,
) {
    // Subscribe before the reader task spawns — we're the only
    // consumer of inbound bytes here, so Acks land on this path.
    let mut bootstrap = transport.clone();
    for pattern in TOPICS {
        if let Err(e) = bootstrap.subscribe(pattern).await {
            let _ = evt_tx.send(Evt::Error(format!("subscribe {pattern} failed: {e}")));
            return;
        }
    }
    drop(bootstrap);

    // Reader task: own the *only* inbound consumer. Route every
    // ServerMsg either to `response_tx` (request/response path) or
    // `events_tx` (broker broadcasts that need to reach Bevy). This
    // separation avoids events sitting behind responses inside expect!
    // macros, which is exactly why deliveries used to be silently
    // dropped.
    //
    // `recv_with_fds` keeps fds attached to *this* frame paired with
    // the message, instead of buffering them into the channel's
    // pending_fds where a later drain might mis-associate them. The
    // events_chan carries (Envelope, Vec<OwnedFd>) — pixel-ring fds
    // attached to Event::Declared ride along here.
    let (response_tx, response_rx) = tmpsc::unbounded_channel::<ServerMsg>();
    let (events_tx, mut events_rx) = tmpsc::channel::<(Envelope, Vec<OwnedFd>)>(256);
    let reader_chan = transport.clone();
    tokio::spawn(async move {
        loop {
            match reader_chan.recv_with_fds().await {
                Ok(Some((msg, fds))) => {
                    let to_responses = match &msg {
                        ServerMsg::Ack | ServerMsg::ContextSet(_) | ServerMsg::Error(_) => true,
                        ServerMsg::Delivery(env) => is_response_msg(&env.msg),
                    };
                    if to_responses {
                        // Surface responses don't carry fds today on
                        // the planet-aipe path (we don't declare
                        // surfaces ourselves). If they ever do, the
                        // fds need to ride alongside via a parallel
                        // channel — for now drop them with a warn.
                        if !fds.is_empty() {
                            warn!(
                                "backend reader: dropping {} fd(s) on response path",
                                fds.len()
                            );
                        }
                        if response_tx.send(msg).is_err() {
                            break;
                        }
                    } else if let ServerMsg::Delivery(env) = msg {
                        if events_tx.send((env, fds)).await.is_err() {
                            break;
                        }
                    }
                }
                Ok(None) => {
                    debug!("backend reader: daemon closed connection");
                    break;
                }
                Err(e) => {
                    warn!("backend reader: {e}");
                    break;
                }
            }
        }
    });

    // Bridge std cmd_rx → tokio mpsc. Bevy systems hold a
    // std::sync::mpsc::Sender (it's Send+Clone+Bevy-friendly) but the
    // dispatch loop runs inside tokio. A blocking thread feeds the
    // tokio side; on disconnect (Bevy's sender dropped) the bridge
    // returns and the tokio Receiver returns None at the next recv.
    let (cmd_async_tx, mut cmd_async_rx) = tmpsc::unbounded_channel::<Cmd>();
    std::thread::Builder::new()
        .name("backend-cmd-bridge".into())
        .spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                if cmd_async_tx.send(cmd).is_err() {
                    break;
                }
            }
        })
        .expect("spawn cmd bridge thread");

    let mut transport = ResponseChannel {
        chan: transport,
        response_rx,
    };
    let mut current_context: Option<H3Cell> = None;

    loop {
        tokio::select! {
            cmd = cmd_async_rx.recv() => {
                let Some(cmd) = cmd else { break };
                let target_ctx = cmd_context(&cmd, current_context);
                if target_ctx != current_context {
                    let cell = target_ctx.unwrap_or(GLOBAL_CONTEXT);
                    match transport.set_context(cell).await {
                        Ok(_) => {
                            current_context = target_ctx;
                            for pattern in TOPICS {
                                let _ = transport.subscribe(pattern).await;
                            }
                        }
                        Err(e) => {
                            let _ = evt_tx.send(Evt::Error(format!("set context failed: {e}")));
                            continue;
                        }
                    }
                }
                let evt = dispatch(&mut transport, cmd).await;
                if evt_tx.send(evt).is_err() {
                    break;
                }
            }
            event = events_rx.recv() => {
                let Some((env, fds)) = event else { break };
                if let Some(evt) = envelope_to_evt(env, fds)
                    && evt_tx.send(evt).is_err() {
                        break;
                    }
            }
        }
    }
}

// ── Plugin ──────────────────────────────────────────────────────────────────

/// Plugin that processes backend events each frame.
///
/// Requires a [`Backend`] resource to already be inserted before the app
/// starts (typically in `main()` or test setup).
pub struct BackendPlugin;

impl Plugin for BackendPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SpaceDataReady>()
            .add_message::<AipeDataReady>()
            .add_message::<AipeLogReady>()
            .add_message::<AipeSkillsReady>()
            .add_message::<AipeTasksReady>()
            .add_message::<ExecQueued>()
            .add_message::<SpaceDeletedEvt>()
            .add_message::<AipeDeletedEvt>()
            .add_message::<BackendError>()
            .add_systems(First, process_backend_events);
    }
}

/// Drain backend events and apply them to ECS state.
fn process_backend_events(
    backend: Option<Res<Backend>>,
    mut space_events: MessageWriter<SpaceDataReady>,
    mut aipe_events: MessageWriter<AipeDataReady>,
    mut log_events: MessageWriter<AipeLogReady>,
    mut skill_events: MessageWriter<AipeSkillsReady>,
    mut task_events: MessageWriter<AipeTasksReady>,
    mut exec_events: MessageWriter<ExecQueued>,
    mut space_deleted: MessageWriter<SpaceDeletedEvt>,
    mut aipe_deleted: MessageWriter<AipeDeletedEvt>,
    mut errors: MessageWriter<BackendError>,
    mut surface_rings: Option<ResMut<crate::rendering::surface_rings::SurfaceRings>>,
) {
    let Some(backend) = backend else { return };

    for evt in backend.poll() {
        match evt {
            Evt::Spaces(spaces) => {
                space_events.write(SpaceDataReady(spaces));
            }
            Evt::Aipes(aipes) => {
                aipe_events.write(AipeDataReady(aipes));
            }
            Evt::Aipe(info) => {
                aipe_events.write(AipeDataReady(vec![info]));
            }
            Evt::Log(entries) => {
                log_events.write(AipeLogReady(entries));
            }
            Evt::Skills(skills) => {
                skill_events.write(AipeSkillsReady(skills));
            }
            Evt::Tasks(tasks) => {
                task_events.write(AipeTasksReady(tasks));
            }
            Evt::Queued => {
                exec_events.write(ExecQueued);
            }
            Evt::SpaceCreated(info) => {
                space_events.write(SpaceDataReady(vec![info]));
            }
            Evt::AipeCreated(info) => {
                aipe_events.write(AipeDataReady(vec![info]));
            }
            Evt::AipeUpdated(info) => {
                aipe_events.write(AipeDataReady(vec![info]));
            }
            Evt::MetaUpdated(info) => {
                aipe_events.write(AipeDataReady(vec![info]));
            }
            Evt::AipeDeleted(id) => {
                aipe_deleted.write(AipeDeletedEvt(id));
            }
            Evt::SpaceDeleted(cell) => {
                space_deleted.write(SpaceDeletedEvt(cell));
            }
            Evt::TaskCreated(_task) => {
                info!("task assigned");
            }
            Evt::Error(msg) => {
                warn!("backend error: {msg}");
                errors.write(BackendError(msg));
            }
            Evt::SurfaceDeclared { info, pixel_ring } => {
                info!(
                    "surface declared: id={:?} aipe={:?} role={:?} pixel_ring={}",
                    info.id,
                    info.aipe,
                    info.role,
                    pixel_ring.is_some(),
                );
                if let (Some(fd), Some(rings)) = (pixel_ring, surface_rings.as_deref_mut()) {
                    if let Err(e) = rings.insert(&info, fd) {
                        warn!("surface_rings.insert: {e}");
                    } else {
                        info!(
                            "surface_rings: registered {:?}, {} active",
                            info.id,
                            rings.len()
                        );
                    }
                }
            }
            Evt::SurfaceUpdated { id, .. } => {
                info!("surface updated: id={id:?}");
            }
            Evt::SurfaceWithdrawn(id) => {
                info!("surface withdrawn: id={id:?}");
                if let Some(rings) = surface_rings.as_deref_mut()
                    && rings.remove(id)
                {
                    info!(
                        "surface_rings: dropped {id:?}, {} active",
                        rings.len()
                    );
                }
            }
            Evt::SpaceEvent(event) => {
                debug!("space event: {event:?}");
            }
            Evt::AipeStatusChanged { aipe, status } => {
                debug!("aipe {aipe:?} status: {status:?}");
            }
            Evt::LogAppended { aipe, .. } => {
                debug!("aipe {aipe:?} log appended");
            }
            Evt::TaskAssigned { aipe, .. } | Evt::TaskUpdated { aipe, .. } => {
                debug!("aipe {aipe:?} task event");
            }
        }
    }
}

// ── Bevy messages (backend → ECS bridge) ────────────────────────────────────

#[derive(Message, Debug)]
pub struct SpaceDataReady(pub Vec<space::SpaceInfo>);

#[derive(Message, Debug)]
pub struct AipeDataReady(pub Vec<aipe::AipeInfo>);

#[derive(Message, Debug)]
pub struct AipeLogReady(pub Vec<aipe::LogEntry>);

#[derive(Message, Debug)]
pub struct AipeSkillsReady(pub Vec<aipe::InstalledSkill>);

#[derive(Message, Debug)]
pub struct AipeTasksReady(pub Vec<aipe::Task>);

#[derive(Message, Debug)]
pub struct ExecQueued;

#[derive(Message, Debug)]
pub struct SpaceDeletedEvt(pub H3Cell);

#[derive(Message, Debug)]
pub struct AipeDeletedEvt(pub AipeId);

#[derive(Message, Debug)]
pub struct BackendError(pub String);

#[cfg(test)]
mod tests {
    use super::*;
    use qdos_system_api::msg::surface::{Hints, Role, SurfaceId, SurfaceInfo};

    fn surface_info(id: u64) -> SurfaceInfo {
        SurfaceInfo {
            id: SurfaceId(id),
            aipe: AipeId(0),
            role: Role::StatusBadge,
            hints: Hints::default_for(Role::StatusBadge),
            content: qdos_system_api::msg::surface::ContentDesc::Procedural(
                qdos_system_api::msg::surface::ProceduralKind::AipeAvatar,
            ),
        }
    }

    #[test]
    fn surface_declared_maps_to_evt() {
        let info = surface_info(7);
        let env = Envelope::new(
            "surface/declared",
            Msg::Surface(surface::Msg::Event(surface::Event::Declared {
                id: SurfaceId(7),
                info: info.clone(),
            })),
        );
        match envelope_to_evt(env, vec![]) {
            Some(Evt::SurfaceDeclared {
                info: out,
                pixel_ring,
            }) => {
                assert_eq!(out.id, info.id);
                assert!(pixel_ring.is_none());
            }
            other => panic!("expected SurfaceDeclared, got {other:?}"),
        }
    }

    #[test]
    fn surface_declared_picks_up_pixel_ring_fd() {
        let info = surface_info(7);
        let env = Envelope::new(
            "surface/declared",
            Msg::Surface(surface::Msg::Event(surface::Event::Declared {
                id: SurfaceId(7),
                info: info.clone(),
            })),
        );
        let fd = OwnedFd::from(std::fs::File::open("/dev/null").unwrap());
        match envelope_to_evt(env, vec![fd]) {
            Some(Evt::SurfaceDeclared { pixel_ring, .. }) => {
                assert!(pixel_ring.is_some(), "fd should land in pixel_ring");
            }
            other => panic!("expected SurfaceDeclared, got {other:?}"),
        }
    }

    #[test]
    fn surface_updated_maps_to_evt() {
        let hints = Hints::default_for(Role::Hud);
        let env = Envelope::new(
            "surface/updated",
            Msg::Surface(surface::Msg::Event(surface::Event::Updated {
                id: SurfaceId(3),
                hints: hints.clone(),
            })),
        );
        match envelope_to_evt(env, vec![]) {
            Some(Evt::SurfaceUpdated { id, .. }) => assert_eq!(id, SurfaceId(3)),
            other => panic!("expected SurfaceUpdated, got {other:?}"),
        }
    }

    #[test]
    fn surface_withdrawn_maps_to_evt() {
        let env = Envelope::new(
            "surface/withdrawn",
            Msg::Surface(surface::Msg::Event(surface::Event::Withdrawn(SurfaceId(
                11,
            )))),
        );
        match envelope_to_evt(env, vec![]) {
            Some(Evt::SurfaceWithdrawn(id)) => assert_eq!(id, SurfaceId(11)),
            other => panic!("expected SurfaceWithdrawn, got {other:?}"),
        }
    }

    #[test]
    fn surface_responses_route_to_response_channel() {
        // Responses must NOT reach the events channel — expect! macros
        // depend on them arriving at the response side.
        let resp = Msg::Surface(surface::Msg::Response(surface::Response::Declared {
            id: SurfaceId(1),
            input_channel: None,
        }));
        assert!(is_response_msg(&resp));
        // And events must NOT route to responses, otherwise expect!
        // would consume them and Bevy would never see the broadcast.
        let evt = Msg::Surface(surface::Msg::Event(surface::Event::Withdrawn(SurfaceId(1))));
        assert!(!is_response_msg(&evt));
    }

    #[test]
    fn aipe_status_event_maps_to_evt() {
        let env = Envelope::new(
            "aipe/status",
            Msg::Aipe(aipe::Msg::Event(aipe::Event::StatusChanged {
                aipe: AipeId(42),
                status: aipe::AipeStatus::Working,
            })),
        );
        match envelope_to_evt(env, vec![]) {
            Some(Evt::AipeStatusChanged { aipe, .. }) => assert_eq!(aipe, AipeId(42)),
            other => panic!("expected AipeStatusChanged, got {other:?}"),
        }
    }

    #[test]
    fn echoed_request_does_not_emit_evt() {
        // The broker echoes the client's own publishes back. These are
        // not events Bevy should react to.
        let env = Envelope::new(
            "aipe/request",
            Msg::Aipe(aipe::Msg::Request(aipe::Request::Get(AipeId(1)))),
        );
        assert!(envelope_to_evt(env, vec![]).is_none());
    }
}
