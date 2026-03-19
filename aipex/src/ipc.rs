use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use qdos_system_api::aipex::{AipexEvt, DaemonCmd};
use qdos_system_api::frame;
use qdos_system_api::msg::skill::SkillSource;
use tokio::io;
use tokio::net::unix::OwnedReadHalf;
use tokio::net::unix::OwnedWriteHalf;
use tracing::{debug, error, info, warn};

use crate::pipeline;
use crate::scheduler::{PvmCmd, PvmEvt, ResolvedStage};
use crate::store::Store;

/// A pipeline waiting for skill sources to be resolved by the daemon.
struct PendingPipeline {
    stages: Vec<pipeline::Stage>,
    gas: u64,
    /// Skill sources received from the daemon.
    resolved: HashMap<String, SkillSource>,
    /// Skills we're still waiting on.
    pending_skills: HashSet<String>,
}

/// Run the IPC bridge over stdin/stdout.
///
/// The sandbox maps a socketpair to stdin+stdout, so we reconstruct a
/// tokio `UnixStream` from stdin's FD (which is the same socket as stdout).
pub async fn run_ipc_stdio(
    store: Store,
    pvm_tx: mpsc::Sender<PvmCmd>,
    evt_rx: mpsc::Receiver<PvmEvt>,
) -> io::Result<()> {
    // stdin and stdout are both ends of the same socketpair FD.
    // Reconstruct as a UnixStream from stdin's raw FD.
    use std::os::unix::io::FromRawFd;
    let std_stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(0) };
    std_stream.set_nonblocking(true)?;
    let stream = tokio::net::UnixStream::from_std(std_stream)?;
    let (reader, writer) = stream.into_split();

    // Send Ready
    let (send_tx, send_rx) = tokio::sync::mpsc::unbounded_channel::<AipexEvt>();
    send_tx
        .send(AipexEvt::Ready)
        .map_err(|_| io::Error::other("send channel closed"))?;
    info!("Queued Ready for daemon");

    // Bridge std::sync::mpsc → tokio channel for PVM events
    let (relay_tx, relay_rx) = tokio::sync::mpsc::unbounded_channel::<PvmEvt>();
    tokio::task::spawn_blocking(move || {
        while let Ok(evt) = evt_rx.recv() {
            if relay_tx.send(evt).is_err() {
                break;
            }
        }
    });

    // Writer task: sends both IPC events (FetchSkill, Ready, etc.) and PVM results
    let writer_handle = tokio::spawn(writer_loop(writer, store, send_rx, relay_rx));

    // Reader task: processes commands, resolves skills, forwards to PVM
    let result = reader_loop(reader, pvm_tx, send_tx).await;

    writer_handle.abort();
    result
}

/// Drains outgoing events (from IPC logic + PVM results) and writes to daemon.
async fn writer_loop(
    mut writer: OwnedWriteHalf,
    store: Store,
    mut send_rx: tokio::sync::mpsc::UnboundedReceiver<AipexEvt>,
    mut relay_rx: tokio::sync::mpsc::UnboundedReceiver<PvmEvt>,
) {
    loop {
        tokio::select! {
            Some(evt) = send_rx.recv() => {
                if let Err(e) = frame::write(&mut writer, &evt).await {
                    warn!("IPC write error: {e}");
                    break;
                }
            }
            Some(pvm_evt) = relay_rx.recv() => {
                let aipex_evt = match pvm_evt {
                    PvmEvt::PipelineResult { output, gas_used, state_updates } => {
                        for (skill, state) in &state_updates {
                            if let Err(e) = store.save_state(skill, state).await {
                                error!("failed to persist state for {skill}: {e}");
                            }
                        }
                        AipexEvt::ScriptResult { output, gas_used }
                    }
                    PvmEvt::PipelineError { error } => AipexEvt::ScriptError { error },
                    PvmEvt::Log { source, content } => AipexEvt::Log { source, content },
                };
                if let Err(e) = frame::write(&mut writer, &aipex_evt).await {
                    warn!("IPC write error: {e}");
                    break;
                }
            }
            else => break,
        }
    }
}

/// Reads daemon commands, manages skill resolution, forwards pipelines to PVM.
async fn reader_loop(
    mut reader: OwnedReadHalf,
    pvm_tx: mpsc::Sender<PvmCmd>,
    send_tx: tokio::sync::mpsc::UnboundedSender<AipexEvt>,
) -> io::Result<()> {
    // Only one pipeline can be pending at a time (MVP).
    // Future: support multiple concurrent pipelines with IDs.
    let mut pending: Option<PendingPipeline> = None;

    loop {
        let cmd: Option<DaemonCmd> = frame::read(&mut reader).await?;
        let Some(cmd) = cmd else {
            info!("IPC socket closed by daemon");
            let _ = pvm_tx.send(PvmCmd::Shutdown);
            return Ok(());
        };

        match cmd {
            DaemonCmd::ExecScript { script, gas } => {
                debug!("Received ExecScript: {script}");

                let stages = match pipeline::parse(&script) {
                    Ok(s) => s,
                    Err(e) => {
                        warn!("Pipeline parse error: {e}");
                        let _ = send_tx.send(AipexEvt::ScriptError {
                            error: format!("parse error: {e}"),
                        });
                        continue;
                    }
                };

                if stages.is_empty() {
                    let _ = send_tx.send(AipexEvt::ScriptError {
                        error: "empty pipeline".into(),
                    });
                    continue;
                }

                // Collect unique skill names and request their sources
                let skill_names: HashSet<String> =
                    stages.iter().map(|s| s.skill.clone()).collect();

                for name in &skill_names {
                    debug!("Requesting skill: {name}");
                    let _ = send_tx.send(AipexEvt::FetchSkill { name: name.clone() });
                }

                pending = Some(PendingPipeline {
                    stages,
                    gas,
                    resolved: HashMap::new(),
                    pending_skills: skill_names,
                });
            }

            DaemonCmd::SkillData {
                name,
                source,
                dependencies,
            } => {
                debug!(
                    "Received SkillData: {name} ({} deps)",
                    dependencies.len()
                );

                let Some(ref mut pp) = pending else {
                    warn!("SkillData received but no pending pipeline");
                    continue;
                };

                pp.resolved.insert(name.clone(), source);
                pp.pending_skills.remove(&name);

                // TODO: also fetch dependency skills if not already resolved.
                for dep in &dependencies {
                    if !pp.resolved.contains_key(dep) && !pp.pending_skills.contains(dep) {
                        debug!("Requesting dependency skill: {dep}");
                        let _ = send_tx.send(AipexEvt::FetchSkill { name: dep.clone() });
                        pp.pending_skills.insert(dep.clone());
                    }
                }

                // If all skills resolved, dispatch to PVM thread
                if pp.pending_skills.is_empty() {
                    let pp = pending.take().unwrap();
                    dispatch_pipeline(pp, &pvm_tx, &send_tx);
                }
            }

            DaemonCmd::SkillNotFound { name } => {
                warn!("Skill not found: {name}");

                if let Some(pp) = pending.take() {
                    let _ = send_tx.send(AipexEvt::ScriptError {
                        error: format!("skill not found: {name}"),
                    });
                    drop(pp);
                }
            }

            DaemonCmd::Shutdown => {
                info!("Received Shutdown command");
                let _ = pvm_tx.send(PvmCmd::Shutdown);
                return Ok(());
            }

            DaemonCmd::Ping => {
                let _ = send_tx.send(AipexEvt::Pong);
            }
        }
    }
}

/// All skills resolved — build ResolvedStages and send to PVM thread.
fn dispatch_pipeline(
    pp: PendingPipeline,
    pvm_tx: &mpsc::Sender<PvmCmd>,
    send_tx: &tokio::sync::mpsc::UnboundedSender<AipexEvt>,
) {
    let stages: Vec<ResolvedStage> = pp
        .stages
        .into_iter()
        .map(|s| {
            let source = pp
                .resolved
                .get(&s.skill)
                .cloned()
                .unwrap_or(SkillSource::Inline(String::new()));
            ResolvedStage {
                skill_name: s.skill,
                args: s.args,
                source,
            }
        })
        .collect();

    if pvm_tx
        .send(PvmCmd::ExecPipeline {
            stages,
            gas: pp.gas,
            states: Vec::new(),
        })
        .is_err()
    {
        error!("PVM thread gone");
        let _ = send_tx.send(AipexEvt::ScriptError {
            error: "PVM thread exited".into(),
        });
    }
}
