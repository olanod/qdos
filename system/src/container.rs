use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use libcontainer::container::builder::ContainerBuilder;
use libcontainer::container::{Container, ContainerStatus};
use libcontainer::syscall::syscall::SyscallType;
use qdos_system_api::msg::AipeId;
use qdos_system_api::{Envelope, Msg, machine};
use tokio::io;
use tracing::{debug, info, warn};

const ROOT_PATH: &str = "/qdos/machines";
const BUNDLES_PATH: &str = "/qdos/bundles";
const MAX_CONTAINERS: usize = 512;
const KILL_GRACE_SECS: u64 = 5;

/// Manages OCI containers for aipes using libcontainer (youki).
///
/// Each aipe gets at most one container. Container creation and destruction
/// are offloaded to blocking threads so the actor stays responsive under load.
/// Subscribes to `machine/*` broker events for request handling.
pub struct ContainerManager {
    self_ref: Option<ActorRef<ContainerManager>>,
    broker: ActorRef<Broker<Envelope>>,
    /// Active containers keyed by aipe ID.
    containers: HashMap<AipeId, ManagedContainer>,
    /// Root path for container state (youki root_path).
    root: PathBuf,
    /// Root path for OCI bundles.
    bundles: PathBuf,
}

struct ManagedContainer {
    id: String,
    aipe: AipeId,
    status: machine::MachineStatus,
}

pub fn container_manager(broker: ActorRef<Broker<Envelope>>) -> ActorRef<ContainerManager> {
    ContainerManager::spawn(ContainerManager::new(broker))
}

impl ContainerManager {
    pub fn new(broker: ActorRef<Broker<Envelope>>) -> Self {
        ContainerManager {
            self_ref: None,
            broker,
            containers: HashMap::new(),
            root: PathBuf::from(ROOT_PATH),
            bundles: PathBuf::from(BUNDLES_PATH),
        }
    }

    pub fn with_paths(mut self, root: PathBuf, bundles: PathBuf) -> Self {
        self.root = root;
        self.bundles = bundles;
        self
    }
}

fn machine_info(mc: &ManagedContainer) -> machine::MachineInfo {
    machine::MachineInfo {
        aipe: mc.aipe,
        status: mc.status.clone(),
        terminal: false,
    }
}

#[messages]
impl ContainerManager {
    /// Allocate a new container for an aipe.
    ///
    /// Returns immediately with `Starting` status. The actual container
    /// creation runs on a blocking thread; a `machine/allocated` event is
    /// published when it finishes (or `machine/error` on failure).
    #[message]
    pub async fn allocate(
        &mut self,
        aipe: AipeId,
        bundle: Option<String>,
    ) -> io::Result<machine::MachineInfo> {
        if let Some(mc) = self.containers.get(&aipe) {
            return Ok(machine_info(mc));
        }
        if self.containers.len() >= MAX_CONTAINERS {
            return Err(io::Error::other("container limit reached"));
        }

        let container_id = format!("aipe-{}", aipe.0);
        let bundle_name = bundle.unwrap_or_else(|| "aipe".into());

        // Reject path traversal attempts in bundle names.
        if bundle_name.contains('/') || bundle_name.contains('\\') || bundle_name.contains("..") {
            return Err(io::Error::other("invalid bundle name"));
        }

        let root = self.root.clone();
        let bundle_path = self.bundles.join(&bundle_name);

        let mc = ManagedContainer {
            id: container_id.clone(),
            aipe,
            status: machine::MachineStatus::Starting,
        };
        let info = machine_info(&mc);
        self.containers.insert(aipe, mc);

        let actor_ref = self.self_ref.clone().expect("set in on_start");
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                create_container(&container_id, &root, &bundle_path)
            })
            .await;
            match result {
                Ok(Ok(())) => {
                    let _ = actor_ref.tell(ContainerCreated { aipe }).await;
                }
                Ok(Err(e)) => {
                    let _ = actor_ref
                        .tell(ContainerCreateFailed {
                            aipe,
                            error: e.to_string(),
                        })
                        .await;
                }
                Err(e) => {
                    let _ = actor_ref
                        .tell(ContainerCreateFailed {
                            aipe,
                            error: e.to_string(),
                        })
                        .await;
                }
            }
        });

        Ok(info)
    }

    /// Release (stop and delete) the container for an aipe.
    ///
    /// Sets status to `Stopping` and returns immediately. The actual
    /// teardown runs on a blocking thread with a grace period for SIGTERM.
    #[message]
    pub async fn release(&mut self, aipe: AipeId) -> io::Result<()> {
        let mc = self
            .containers
            .get_mut(&aipe)
            .ok_or_else(|| io::Error::other("no container for aipe"))?;
        mc.status = machine::MachineStatus::Stopping;
        let container_dir = self.root.join(&mc.id);

        self.publish(
            "machine/status",
            machine::Event::StatusChanged {
                aipe,
                status: machine::MachineStatus::Stopping,
            },
        )
        .await;
        let actor_ref = self.self_ref.clone().expect("set in on_start");
        tokio::spawn(async move {
            let error = tokio::task::spawn_blocking(move || destroy_container(&container_dir))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()))
                .err();
            match error {
                None => {
                    let _ = actor_ref.tell(ContainerDestroyed { aipe }).await;
                }
                Some(error) => {
                    let _ = actor_ref
                        .tell(ContainerDestroyFailed { aipe, error })
                        .await;
                }
            }
        });

        Ok(())
    }

    /// Query the cached status of an aipe's container.
    #[message]
    pub fn status(&self, aipe: AipeId) -> io::Result<machine::MachineInfo> {
        let mc = self
            .containers
            .get(&aipe)
            .ok_or_else(|| io::Error::other("no container for aipe"))?;
        Ok(machine_info(mc))
    }

    // -- Internal completion messages --

    #[message]
    async fn container_created(&mut self, aipe: AipeId) {
        if let Some(mc) = self.containers.get_mut(&aipe) {
            mc.status = machine::MachineStatus::Running;
            let info = machine_info(mc);
            self.publish("machine/allocated", machine::Event::Allocated(info))
                .await;
            info!("Container running for aipe {}", aipe.0);
        }
    }

    #[message]
    async fn container_create_failed(&mut self, aipe: AipeId, error: String) {
        self.containers.remove(&aipe);
        self.publish(
            "machine/error",
            machine::Event::AllocationFailed {
                aipe,
                reason: error.clone(),
            },
        )
        .await;
        warn!("Container allocation failed for aipe {}: {error}", aipe.0);
    }

    #[message]
    async fn container_destroyed(&mut self, aipe: AipeId) {
        self.containers.remove(&aipe);
        self.publish("machine/released", machine::Event::Released { aipe })
            .await;
        info!("Container released for aipe {}", aipe.0);
    }

    #[message]
    async fn container_destroy_failed(&mut self, aipe: AipeId, error: String) {
        self.containers.remove(&aipe);
        warn!("Container destroy failed for aipe {}: {error}", aipe.0);
    }
}

/// Handle broker-delivered machine requests.
impl Message<Envelope> for ContainerManager {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        let Msg::Machine(machine::Msg::Request(req)) = envelope.msg else {
            return;
        };
        match req {
            machine::Request::Allocate { aipe, bundle } => {
                if let Err(e) = self.allocate(aipe, bundle).await {
                    self.publish(
                        "machine/error",
                        machine::Event::AllocationFailed {
                            aipe,
                            reason: e.to_string(),
                        },
                    )
                    .await;
                }
            }
            machine::Request::Release { aipe } => {
                if let Err(e) = self.release(aipe).await {
                    warn!("Release request failed for aipe {}: {e}", aipe.0);
                }
            }
            machine::Request::Status { aipe } => {
                if let Ok(info) = self.status(aipe) {
                    self.publish(
                        "machine/status",
                        machine::Event::StatusChanged {
                            aipe,
                            status: info.status,
                        },
                    )
                    .await;
                }
            }
        }
    }
}

impl Actor for ContainerManager {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        mut this: Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        this.self_ref = Some(actor_ref.clone());

        let _ = this
            .broker
            .tell(Subscribe {
                topic: Pattern::new("machine/*").expect("valid pattern"),
                recipient: actor_ref.recipient(),
            })
            .await;

        // Ensure state directories exist.
        tokio::fs::create_dir_all(&this.root).await?;
        tokio::fs::create_dir_all(&this.bundles).await?;

        // Recover containers that survived a restart.
        let root = this.root.clone();
        let recovered = tokio::task::spawn_blocking(move || recover_containers(&root))
            .await
            .map_err(|e| io::Error::other(e))??;
        let count = recovered.len();
        this.containers = recovered;

        debug!("Container manager started, {count} containers recovered");
        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        let count = self.containers.len();
        debug!("Container manager stopping, {count} active containers");

        // Stop all running containers in parallel.
        let mut tasks = tokio::task::JoinSet::new();
        for (aipe, mc) in self.containers.drain() {
            let container_dir = self.root.join(&mc.id);
            tasks.spawn_blocking(move || {
                if let Err(e) = destroy_container(&container_dir) {
                    warn!("Failed to stop container for aipe {}: {e}", aipe.0);
                }
            });
        }
        while let Some(result) = tasks.join_next().await {
            if let Err(e) = result {
                warn!("Container cleanup task panicked: {e}");
            }
        }
        Ok(())
    }
}

impl ContainerManager {
    async fn publish(&self, topic: &str, event: machine::Event) {
        let _ = self
            .broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, machine::Msg::Event(event)),
            })
            .await
            .inspect_err(|e| warn!("broker publish: {e}"));
    }
}

// -- Blocking container operations (run on spawn_blocking threads) --

/// Create an OCI container from a bundle.
fn create_container(id: &str, root: &Path, bundle: &Path) -> io::Result<()> {
    ContainerBuilder::new(id.to_string(), SyscallType::default())
        .with_root_path(root)
        .map_err(|e| io::Error::other(e))?
        .as_init(bundle)
        .build()
        .map_err(|e| io::Error::other(format!("container create: {e}")))?;
    Ok(())
}

/// Stop and delete a container with a grace period for clean shutdown.
fn destroy_container(container_dir: &Path) -> io::Result<()> {
    let mut container = Container::load(container_dir.to_path_buf())
        .map_err(|e| io::Error::other(format!("load: {e}")))?;

    if matches!(
        container.status(),
        ContainerStatus::Running | ContainerStatus::Paused
    ) {
        container
            .kill(nix::sys::signal::Signal::SIGTERM, true)
            .map_err(|e| io::Error::other(format!("kill: {e}")))?;

        // Give the process time to exit cleanly before force-deleting.
        thread::sleep(Duration::from_secs(KILL_GRACE_SECS));
    }

    container
        .delete(true)
        .map_err(|e| io::Error::other(format!("delete: {e}")))?;
    Ok(())
}

/// Scan the state directory for existing containers and rebuild the map.
fn recover_containers(root: &Path) -> io::Result<HashMap<AipeId, ManagedContainer>> {
    let mut containers = HashMap::new();

    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(containers),
        Err(e) => return Err(e),
    };

    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(id_str) = name.strip_prefix("aipe-") else {
            continue;
        };
        let Ok(id) = id_str.parse::<u32>() else {
            continue;
        };

        let aipe = AipeId(id);
        let status = Container::load(entry.path())
            .map(|c| to_machine_status(c.status()))
            .unwrap_or(machine::MachineStatus::Stopped);

        if status == machine::MachineStatus::Stopped {
            continue;
        }

        info!("Recovered container {name} ({status:?})");
        containers.insert(
            aipe,
            ManagedContainer {
                id: name.to_string(),
                aipe,
                status,
            },
        );
    }

    Ok(containers)
}

fn to_machine_status(status: ContainerStatus) -> machine::MachineStatus {
    match status {
        ContainerStatus::Creating | ContainerStatus::Created => machine::MachineStatus::Starting,
        ContainerStatus::Running | ContainerStatus::Paused => machine::MachineStatus::Running,
        ContainerStatus::Stopped => machine::MachineStatus::Stopped,
    }
}
