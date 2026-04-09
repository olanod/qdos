use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::aipex::{AipexEvt, DaemonCmd, ResolvedWireStage};
use qdos_system_api::frame;
use qdos_system_api::msg::skill::SkillSource;
use qdos_system_api::msg::{AipeId, H3Cell};
use qdos_system_api::{Envelope, Msg, aipe};
use tokio::io;
use tracing::{debug, info, trace, warn};

use crate::container::ContainerManager;
use crate::sandbox;

/// Path to the aipex binary.
pub(crate) const AIPEX_BIN: &str = "/usr/bin/aipex";
/// Base directory for aipe volumes (each aipe gets its own subvolume).
const AIPE_VOLUMES_DIR: &str = "/qdos/aipes";

/// Channel for sending commands to a running aipex relay task.
type AipexSender = tokio::sync::mpsc::UnboundedSender<DaemonCmd>;

/// Per-space aipe lifecycle manager: CRUD, skills, tasks, logs, and exec.
///
/// Each space gets its own AipeManager. Subscribes to `aipe/*` on the
/// global broker (for IPC requests) and publishes events to the space's
/// local broker (echoed to global via BrokerEcho).
pub struct AipeManager {
    /// The space this manager belongs to.
    space_cell: H3Cell,
    /// Space-local broker — events published here are echoed to global + gossipsub.
    broker: ActorRef<Broker<Envelope>>,
    containers: ActorRef<ContainerManager>,
    aipes: HashMap<AipeId, AipeState>,
    next_id: u32,
}

struct AipeState {
    info: aipe::AipeInfo,
    log: Vec<aipe::LogEntry>,
    tasks: Vec<aipe::Task>,
    next_seq: u64,
    next_task_id: u64,
    /// Channel to send commands to the aipex relay task.
    aipex: Option<AipexSender>,
}

impl AipeManager {
    pub fn new(
        space_cell: H3Cell,
        broker: ActorRef<Broker<Envelope>>,
        containers: ActorRef<ContainerManager>,
    ) -> Self {
        AipeManager {
            space_cell,
            broker,
            containers,
            aipes: HashMap::new(),
            next_id: 1,
        }
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    fn append_log(&mut self, id: AipeId, source: &str, content: &str) -> Option<aipe::LogEntry> {
        let state = self.aipes.get_mut(&id)?;
        let entry = aipe::LogEntry {
            seq: state.next_seq,
            timestamp: Self::now_ms(),
            source: source.into(),
            content: content.into(),
        };
        state.next_seq += 1;
        state.log.push(entry.clone());
        Some(entry)
    }

    fn not_found(id: AipeId) -> io::Error {
        io::Error::other(format!("aipe {} not found", id.0))
    }

    async fn publish(&self, topic: &str, event: aipe::Event) {
        let _ = self
            .broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, aipe::Msg::Event(event)),
            })
            .await
            .inspect_err(|e| debug!("broker publish: {e}"));
    }

    async fn respond(&self, topic: &str, response: aipe::Response) {
        let _ = self
            .broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, aipe::Msg::Response(response)),
            })
            .await
            .inspect_err(|e| debug!("broker respond: {e}"));
    }
}

// -- Request handlers (called both from broker envelope and direct messages) --

#[messages]
impl AipeManager {
    #[message]
    pub fn create_aipe(&mut self, req: aipe::CreateAipe) -> io::Result<aipe::AipeInfo> {
        let id = AipeId(self.next_id);
        self.next_id += 1;

        let info = aipe::AipeInfo {
            id,
            username: req.username,
            bio: req.bio,
            space: req.space,
            cell: req.cell,
            status: aipe::AipeStatus::Idle,
            skills: req.skills,
            spawned_by: req.spawned_by,
            spawned: Vec::new(),
            meta: Default::default(),
        };

        // If spawned by another aipe, record in parent's spawned list.
        if let Some(parent_id) = req.spawned_by {
            if let Some(parent) = self.aipes.get_mut(&parent_id) {
                parent.info.spawned.push(id);
            }
        }

        let state = AipeState {
            info: info.clone(),
            log: Vec::new(),
            tasks: Vec::new(),
            next_seq: 1,
            next_task_id: 1,
            aipex: None,
        };
        self.aipes.insert(id, state);

        self.append_log(id, "system", "aipe created");
        info!("Created aipe {} ({})", id.0, info.username);
        Ok(info)
    }

    #[message]
    pub fn get_aipe(&self, id: AipeId) -> io::Result<aipe::AipeInfo> {
        self.aipes
            .get(&id)
            .map(|s| s.info.clone())
            .ok_or_else(|| Self::not_found(id))
    }

    #[message]
    pub fn list_aipes(&self, space: Option<H3Cell>) -> io::Result<Vec<aipe::AipeInfo>> {
        Ok(self
            .aipes
            .values()
            .filter(|s| match space {
                Some(cell) => s.info.space == cell,
                None => true,
            })
            .map(|s| s.info.clone())
            .collect())
    }

    #[message]
    pub async fn delete_aipe(&mut self, id: AipeId) -> io::Result<()> {
        let state = self.aipes.remove(&id).ok_or_else(|| Self::not_found(id))?;

        // Remove from parent's spawned list.
        if let Some(parent_id) = state.info.spawned_by {
            if let Some(parent) = self.aipes.get_mut(&parent_id) {
                parent.info.spawned.retain(|&s| s != id);
            }
        }

        // Release machine if one was allocated.
        let _ = self
            .containers
            .tell(crate::container::Release { aipe: id })
            .await;

        self.publish("aipe/removed", aipe::Event::Removed(id)).await;
        info!("Deleted aipe {}", id.0);
        Ok(())
    }

    #[message]
    pub fn list_skills(&self, id: AipeId) -> io::Result<Vec<aipe::InstalledSkill>> {
        let state = self.aipes.get(&id).ok_or_else(|| Self::not_found(id))?;
        Ok(state
            .info
            .skills
            .iter()
            .map(|name| aipe::InstalledSkill {
                name: name.clone(),
                version: "0.0.0".into(),
            })
            .collect())
    }

    #[message]
    pub fn install_skill(&mut self, id: AipeId, skill: String) -> io::Result<()> {
        let state = self.aipes.get_mut(&id).ok_or_else(|| Self::not_found(id))?;
        if !state.info.skills.contains(&skill) {
            state.info.skills.push(skill.clone());
            self.append_log(id, "system", &format!("skill installed: {skill}"));
        }
        Ok(())
    }

    #[message]
    pub fn uninstall_skill(&mut self, id: AipeId, skill: String) -> io::Result<()> {
        let state = self.aipes.get_mut(&id).ok_or_else(|| Self::not_found(id))?;
        let before = state.info.skills.len();
        state.info.skills.retain(|s| s != &skill);
        if state.info.skills.len() < before {
            self.append_log(id, "system", &format!("skill uninstalled: {skill}"));
        }
        Ok(())
    }

    #[message]
    pub fn assign_task(&mut self, id: AipeId, task: aipe::CreateTask) -> io::Result<aipe::Task> {
        let state = self.aipes.get_mut(&id).ok_or_else(|| Self::not_found(id))?;
        let t = aipe::Task {
            id: state.next_task_id,
            goal: task.goal.clone(),
            assigned_by: task.assigned_by,
            status: aipe::TaskStatus::Pending,
        };
        state.next_task_id += 1;
        state.tasks.push(t.clone());
        self.append_log(id, "system", &format!("task assigned: {}", task.goal));
        Ok(t)
    }

    #[message]
    pub fn list_tasks(&self, id: AipeId) -> io::Result<Vec<aipe::Task>> {
        let state = self.aipes.get(&id).ok_or_else(|| Self::not_found(id))?;
        Ok(state.tasks.clone())
    }

    #[message]
    pub async fn exec(&mut self, id: AipeId, script: String) -> io::Result<()> {
        let state = self.aipes.get_mut(&id).ok_or_else(|| Self::not_found(id))?;

        // Ensure aipex process is running (lazily spawned on first exec)
        if state.aipex.is_none() {
            // Each aipe gets its own volume directory (future: btrfs subvolume).
            // The aipex process manages its own storage within it.
            let volume = PathBuf::from(format!("{AIPE_VOLUMES_DIR}/{}", id.0));
            std::fs::create_dir_all(&volume)?;

            let mut handle = sandbox::spawn(id.0, &volume)?;

            // Wait for Ready event from the sandboxed aipex process
            match frame::read::<_, AipexEvt>(&mut handle.reader).await? {
                Some(AipexEvt::Ready) => {
                    info!("aipex {} ready", id.0);
                }
                Some(other) => {
                    return Err(io::Error::other(format!(
                        "aipex {}: unexpected first event: {other:?}",
                        id.0
                    )));
                }
                None => {
                    return Err(io::Error::other("aipex closed before Ready"));
                }
            }

            // Spawn the relay task that handles bidirectional IPC
            let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let broker = self.broker.clone();
            tokio::spawn(aipex_relay(id, handle, cmd_rx, broker));

            state.aipex = Some(cmd_tx);
        }

        // Parse the script and resolve skill sources before sending to aipex
        let stages = qdos_system_api::pipeline::parse(&script)
            .map_err(|e| io::Error::other(format!("parse error: {e}")))?;

        let resolved: Vec<ResolvedWireStage> = stages
            .into_iter()
            .map(|s| {
                // Check if skill is installed. For MVP, installed skills are
                // inline scripts. CID-based PVM blobs come from the OS registry (future).
                let source = if state.info.skills.contains(&s.skill) {
                    SkillSource::Inline(s.skill.clone())
                } else {
                    return Err(io::Error::other(format!("skill not found: {}", s.skill)));
                };
                Ok(ResolvedWireStage {
                    name: s.skill,
                    source,
                    args: s.args,
                    message: None,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;

        let exec_id = state.next_seq;
        state.next_seq += 1;

        let cmd_tx = state
            .aipex
            .as_ref()
            .ok_or_else(|| io::Error::other("aipex not running"))?;
        cmd_tx
            .send(DaemonCmd::ExecPipeline {
                id: exec_id,
                stages: resolved,
                gas: 10_000_000,
            })
            .map_err(|_| io::Error::other("aipex relay task exited"))?;

        self.append_log(id, "system", &format!("exec queued: {script}"));
        Ok(())
    }

    #[message]
    pub fn read_log(&self, id: AipeId, after: Option<u64>) -> io::Result<Vec<aipe::LogEntry>> {
        let state = self.aipes.get(&id).ok_or_else(|| Self::not_found(id))?;
        let entries = match after {
            Some(seq) => state.log.iter().filter(|e| e.seq > seq).cloned().collect(),
            None => state.log.clone(),
        };
        Ok(entries)
    }
}

/// Handle broker-delivered aipe requests.
impl Message<Envelope> for AipeManager {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        let Msg::Aipe(aipe::Msg::Request(req)) = envelope.msg else {
            return;
        };
        let topic = &envelope.topic;

        match req {
            aipe::Request::Create(create) => {
                // Only handle creates targeting this space.
                if create.space != self.space_cell {
                    return;
                }
                match self.create_aipe(create) {
                    Ok(info) => {
                        self.publish("aipe/created", aipe::Event::Created(info.clone()))
                            .await;
                        self.respond(topic, aipe::Response::Info(info)).await;
                    }
                    Err(e) => warn!("create aipe: {e}"),
                }
            }
            aipe::Request::Get(id) => {
                if let Ok(info) = self.get_aipe(id) {
                    self.respond(topic, aipe::Response::Info(info)).await;
                }
            }
            aipe::Request::List(space) => {
                if let Ok(list) = self.list_aipes(space) {
                    self.respond(topic, aipe::Response::Listed(list)).await;
                }
            }
            aipe::Request::Delete(id) => {
                if self.delete_aipe(id).await.is_ok() {
                    self.respond(topic, aipe::Response::Deleted).await;
                }
            }
            aipe::Request::ListSkills(id) => {
                if let Ok(skills) = self.list_skills(id) {
                    self.respond(topic, aipe::Response::Skills(skills)).await;
                }
            }
            aipe::Request::InstallSkill { aipe: id, skill } => {
                if self.install_skill(id, skill.clone()).is_ok() {
                    self.publish(
                        "aipe/skill-installed",
                        aipe::Event::SkillInstalled { aipe: id, skill },
                    )
                    .await;
                    if let Ok(skills) = self.list_skills(id) {
                        self.respond(topic, aipe::Response::Skills(skills)).await;
                    }
                }
            }
            aipe::Request::UninstallSkill { aipe: id, skill } => {
                if self.uninstall_skill(id, skill.clone()).is_ok() {
                    self.publish(
                        "aipe/skill-uninstalled",
                        aipe::Event::SkillUninstalled { aipe: id, skill },
                    )
                    .await;
                    if let Ok(skills) = self.list_skills(id) {
                        self.respond(topic, aipe::Response::Skills(skills)).await;
                    }
                }
            }
            aipe::Request::Assign { aipe: id, task } => match self.assign_task(id, task) {
                Ok(t) => {
                    self.publish(
                        "aipe/task-assigned",
                        aipe::Event::TaskAssigned {
                            aipe: id,
                            task: t.clone(),
                        },
                    )
                    .await;
                    self.respond(topic, aipe::Response::TaskInfo(t)).await;
                }
                Err(e) => warn!("assign task: {e}"),
            },
            aipe::Request::ListTasks(id) => {
                if let Ok(tasks) = self.list_tasks(id) {
                    self.respond(topic, aipe::Response::Tasks(tasks)).await;
                }
            }
            aipe::Request::Exec { aipe: id, script } => {
                if self.exec(id, script).await.is_ok() {
                    self.respond(topic, aipe::Response::Queued).await;
                }
            }
            aipe::Request::ReadLog { aipe: id, after } => {
                if let Ok(entries) = self.read_log(id, after) {
                    self.respond(topic, aipe::Response::Log(entries)).await;
                }
            }
            aipe::Request::SetMeta {
                aipe: id,
                key,
                value,
            } => {
                if let Some(state) = self.aipes.get_mut(&id) {
                    state.info.meta.insert(key.clone(), value.clone());
                    let info = state.info.clone();
                    self.publish(
                        "aipe/meta-changed",
                        aipe::Event::MetaChanged {
                            aipe: id,
                            key,
                            value: Some(value),
                        },
                    )
                    .await;
                    self.respond(topic, aipe::Response::MetaUpdated(info)).await;
                } else {
                    warn!("SetMeta: aipe {} not found", id.0);
                }
            }
            aipe::Request::DeleteMeta { aipe: id, key } => {
                if let Some(state) = self.aipes.get_mut(&id) {
                    state.info.meta.remove(&key);
                    let info = state.info.clone();
                    self.publish(
                        "aipe/meta-changed",
                        aipe::Event::MetaChanged {
                            aipe: id,
                            key,
                            value: None,
                        },
                    )
                    .await;
                    self.respond(topic, aipe::Response::MetaUpdated(info)).await;
                } else {
                    warn!("DeleteMeta: aipe {} not found", id.0);
                }
            }
        }
    }
}

impl Actor for AipeManager {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(this: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        // Subscribe to aipe requests on the space's local broker.
        // IPC clients must SetContext before publishing aipe requests.
        let _ = this
            .broker
            .tell(Subscribe {
                topic: Pattern::new("aipe/**").expect("valid pattern"),
                recipient: actor_ref.recipient(),
            })
            .await;

        debug!("Aipe manager started for space {:016x}", this.space_cell.0);
        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        let count = self.aipes.len();
        debug!("Aipe manager stopping, {count} aipes");

        // Release all machines.
        for &id in self.aipes.keys() {
            let _ = self
                .containers
                .tell(crate::container::Release { aipe: id })
                .await;
        }

        Ok(())
    }
}

/// Background task that relays commands/events between AipeManager and a sandboxed aipex.
///
/// Skills are pre-resolved by the daemon before sending ExecPipeline, so this
/// relay is a simple bidirectional forwarder.
async fn aipex_relay(
    id: AipeId,
    handle: sandbox::SandboxHandle,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<DaemonCmd>,
    broker: ActorRef<Broker<Envelope>>,
) {
    let sandbox::SandboxHandle {
        mut child,
        mut reader,
        mut writer,
    } = handle;

    let mut log_seq: u64 = 0;

    loop {
        tokio::select! {
            // Forward commands from AipeManager → aipex
            Some(cmd) = cmd_rx.recv() => {
                if let Err(e) = frame::write(&mut writer, &cmd).await {
                    warn!("aipex {}: write error: {e}", id.0);
                    break;
                }
            }

            // Read events from aipex → handle or forward
            result = frame::read::<_, AipexEvt>(&mut reader) => {
                let evt = match result {
                    Ok(Some(evt)) => evt,
                    Ok(None) => {
                        info!("aipex {} disconnected", id.0);
                        break;
                    }
                    Err(e) => {
                        warn!("aipex {}: read error: {e}", id.0);
                        break;
                    }
                };

                match evt {
                    AipexEvt::Log { id: _exec_id, source, content } => {
                        trace!("aipex {} log [{source}]: {content}", id.0);
                        let seq = log_seq;
                        log_seq += 1;
                        let _ = broker
                            .tell(Publish {
                                topic: format!("aipe/{}/log", id.0),
                                message: Envelope::new(
                                    format!("aipe/{}/log", id.0),
                                    aipe::Msg::Event(aipe::Event::LogAppended {
                                        aipe: id,
                                        entry: aipe::LogEntry {
                                            seq,
                                            timestamp: AipeManager::now_ms(),
                                            source,
                                            content,
                                        },
                                    }),
                                ),
                            })
                            .await;
                    }

                    AipexEvt::ScriptResult { id: _exec_id, output, gas_used } => {
                        info!("aipex {} script done ({gas_used} gas, {} bytes output)", id.0, output.len());
                        let _ = broker
                            .tell(Publish {
                                topic: format!("aipe/{}/exec", id.0),
                                message: Envelope::new(
                                    format!("aipe/{}/exec", id.0),
                                    aipe::Msg::Event(aipe::Event::ExecDone {
                                        aipe: id,
                                        output,
                                        gas_used,
                                    }),
                                ),
                            })
                            .await;
                    }

                    AipexEvt::ScriptError { id: _exec_id, error } => {
                        warn!("aipex {} script error: {error}", id.0);
                        let _ = broker
                            .tell(Publish {
                                topic: format!("aipe/{}/exec", id.0),
                                message: Envelope::new(
                                    format!("aipe/{}/exec", id.0),
                                    aipe::Msg::Event(aipe::Event::ExecError {
                                        aipe: id,
                                        error,
                                    }),
                                ),
                            })
                            .await;
                    }

                    AipexEvt::Emit { id: _exec_id, source, data } => {
                        trace!("aipex {} emit [{source}] ({} bytes)", id.0, data.len());
                        let _ = broker
                            .tell(Publish {
                                topic: format!("aipe/{}/emit", id.0),
                                message: Envelope::new(
                                    format!("aipe/{}/emit", id.0),
                                    aipe::Msg::Event(aipe::Event::Emitted {
                                        aipe: id,
                                        source,
                                        data,
                                    }),
                                ),
                            })
                            .await;
                    }

                    AipexEvt::AsyncRequest { exec_id, op_id, op: _ } => {
                        trace!("aipex {} async request (exec={exec_id}, op={op_id})", id.0);
                        // Relay back as AsyncResult — DB ops are handled locally by aipex.
                        // This arm handles future daemon-side ops (e.g. cross-aipe skill calls).
                        let response = DaemonCmd::AsyncResult {
                            exec_id,
                            op_id,
                            result: qdos_system_api::aipex::AsyncOpResult::Error(
                                "daemon-side async not yet implemented".into(),
                            ),
                        };
                        if let Err(e) = frame::write(&mut writer, &response).await {
                            warn!("aipex {}: failed to send AsyncResult: {e}", id.0);
                            break;
                        }
                    }

                    AipexEvt::StatusChanged(status) => {
                        trace!("aipex {} status: {status:?}", id.0);
                    }

                    AipexEvt::ProofReady { skill, proof } => {
                        debug!("aipex {} proof for {skill} ({} bytes)", id.0, proof.len());
                    }

                    AipexEvt::Ready => {
                        // Already handled during spawn
                    }

                    AipexEvt::Pong => {
                        trace!("aipex {} pong", id.0);
                    }
                }
            }
        }
    }
    // Ensure the child process is cleaned up (avoid zombies).
    match child.try_wait() {
        Ok(Some(_)) => {}
        _ => {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    info!("aipex relay for aipe {} exited", id.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use kameo::actor::Spawn;
    use kameo_actors::DeliveryStrategy;

    const TEST_SPACE: H3Cell = H3Cell(0x8a2a1072b59ffff);

    fn test_mgr(
        broker: ActorRef<Broker<Envelope>>,
        containers: ActorRef<ContainerManager>,
    ) -> ActorRef<AipeManager> {
        AipeManager::spawn(AipeManager::new(TEST_SPACE, broker, containers))
    }

    fn test_create_req() -> aipe::CreateAipe {
        aipe::CreateAipe {
            username: "test-aipe".into(),
            bio: "a test aipe".into(),
            space: TEST_SPACE,
            cell: None,
            skills: vec!["echo".into()],
            spawned_by: None,
        }
    }

    #[tokio::test]
    async fn create_and_get() {
        let broker = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let containers = crate::container::container_manager(broker.clone());
        let mgr = test_mgr(broker, containers);

        let info = mgr
            .ask(CreateAipe {
                req: test_create_req(),
            })
            .await
            .unwrap();
        assert_eq!(info.username, "test-aipe");
        assert_eq!(info.id, AipeId(1));

        let got = mgr.ask(GetAipe { id: info.id }).await.unwrap();
        assert_eq!(got.username, "test-aipe");
    }

    #[tokio::test]
    async fn list_and_delete() {
        let broker = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let containers = crate::container::container_manager(broker.clone());
        let mgr = test_mgr(broker, containers);

        let a = mgr
            .ask(CreateAipe {
                req: test_create_req(),
            })
            .await
            .unwrap();
        let list = mgr.ask(ListAipes { space: None }).await.unwrap();
        assert_eq!(list.len(), 1);

        mgr.ask(DeleteAipe { id: a.id }).await.unwrap();

        let list = mgr.ask(ListAipes { space: None }).await.unwrap();
        assert!(list.is_empty());
    }

    #[tokio::test]
    async fn skills() {
        let broker = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let containers = crate::container::container_manager(broker.clone());
        let mgr = test_mgr(broker, containers);

        let info = mgr
            .ask(CreateAipe {
                req: test_create_req(),
            })
            .await
            .unwrap();

        // Already has "echo" from creation.
        let skills = mgr.ask(ListSkills { id: info.id }).await.unwrap();
        assert_eq!(skills.len(), 1);

        // Install another.
        mgr.ask(InstallSkill {
            id: info.id,
            skill: "fetch".into(),
        })
        .await
        .unwrap();
        let skills = mgr.ask(ListSkills { id: info.id }).await.unwrap();
        assert_eq!(skills.len(), 2);

        // Uninstall.
        mgr.ask(UninstallSkill {
            id: info.id,
            skill: "echo".into(),
        })
        .await
        .unwrap();
        let skills = mgr.ask(ListSkills { id: info.id }).await.unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "fetch");
    }

    #[tokio::test]
    async fn log_entries() {
        let broker = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let containers = crate::container::container_manager(broker.clone());
        let mgr = test_mgr(broker, containers);

        let info = mgr
            .ask(CreateAipe {
                req: test_create_req(),
            })
            .await
            .unwrap();

        // Creation produces a log entry.
        let log = mgr
            .ask(ReadLog {
                id: info.id,
                after: None,
            })
            .await
            .unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].source, "system");

        // Exec tries to spawn aipex — will fail in test env (no binary).
        let result = mgr
            .ask(Exec {
                id: info.id,
                script: "echo".into(),
            })
            .await;
        assert!(result.is_err(), "exec should fail without aipex binary");
    }

    #[tokio::test]
    async fn tasks() {
        let broker = Broker::<Envelope>::spawn(Broker::new(DeliveryStrategy::Guaranteed));
        let containers = crate::container::container_manager(broker.clone());
        let mgr = test_mgr(broker, containers);

        let info = mgr
            .ask(CreateAipe {
                req: test_create_req(),
            })
            .await
            .unwrap();
        let task = mgr
            .ask(AssignTask {
                id: info.id,
                task: aipe::CreateTask {
                    goal: "do stuff".into(),
                    assigned_by: info.id,
                },
            })
            .await
            .unwrap();
        assert_eq!(task.goal, "do stuff");
        assert_eq!(task.status, aipe::TaskStatus::Pending);

        let tasks = mgr.ask(ListTasks { id: info.id }).await.unwrap();
        assert_eq!(tasks.len(), 1);
    }
}
