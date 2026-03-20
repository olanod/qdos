use std::sync::mpsc;

use qdos_system_api::aipex::{AipexEvt, DaemonCmd};
use qdos_system_api::frame;
use tokio::io;
use tokio::net::unix::OwnedReadHalf;
use tokio::net::unix::OwnedWriteHalf;
use tracing::{error, info, warn};

use crate::scheduler::{PvmCmd, PvmEvt, ResolvedStage};
use crate::store::{Store, StoreTx, StoreOp, StoreRequest};

/// Run the IPC bridge over stdin/stdout.
///
/// The sandbox maps a socketpair to stdin+stdout, so we reconstruct a
/// tokio `UnixStream` from stdin's FD (which is the same socket as stdout).
///
/// When `store_tx` is provided, state persistence is routed through the store
/// worker instead of being handled inline in the writer loop.
pub async fn run_ipc_stdio(
    store: Store,
    pvm_tx: mpsc::Sender<PvmCmd>,
    evt_rx: mpsc::Receiver<PvmEvt>,
    store_tx: Option<StoreTx>,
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

    // Writer task: sends both IPC events and PVM results
    let writer_handle = tokio::spawn(writer_loop(writer, store, send_rx, relay_rx, store_tx));

    // Reader task: forwards resolved pipelines directly to PVM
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
    store_tx: Option<StoreTx>,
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
                match pvm_evt {
                    PvmEvt::PipelineResult { exec_id, output, gas_used, state_updates } => {
                        // Persist state updates via store worker or inline fallback
                        for (skill, state) in state_updates {
                            if let Some(ref stx) = store_tx {
                                stx.send(StoreRequest {
                                    exec_id,
                                    op_id: 0,
                                    op: StoreOp::SaveState { skill, state },
                                });
                            } else if let Err(e) = store.save_state(&skill, &state).await {
                                error!("failed to persist state for {skill}: {e}");
                            }
                        }
                        let evt = AipexEvt::ScriptResult { id: exec_id, output, gas_used };
                        if let Err(e) = frame::write(&mut writer, &evt).await {
                            warn!("IPC write error: {e}");
                            break;
                        }
                    }
                    PvmEvt::PipelineError { exec_id, error } => {
                        let evt = AipexEvt::ScriptError { id: exec_id, error };
                        if let Err(e) = frame::write(&mut writer, &evt).await {
                            warn!("IPC write error: {e}");
                            break;
                        }
                    }
                    PvmEvt::Log { exec_id, source, content } => {
                        let evt = AipexEvt::Log { id: exec_id, source, content };
                        if let Err(e) = frame::write(&mut writer, &evt).await {
                            warn!("IPC write error: {e}");
                            break;
                        }
                    }
                    PvmEvt::Emit { exec_id, source, data } => {
                        let evt = AipexEvt::Emit { id: exec_id, source, data };
                        if let Err(e) = frame::write(&mut writer, &evt).await {
                            warn!("IPC write error: {e}");
                            break;
                        }
                    }
                    PvmEvt::AsyncRequest { exec_id, op_id, op } => {
                        // Only SkillCall ops should reach here — DB ops are
                        // routed directly to the store worker by the scheduler.
                        let evt = AipexEvt::AsyncRequest { exec_id, op_id, op };
                        if let Err(e) = frame::write(&mut writer, &evt).await {
                            warn!("IPC write error: {e}");
                            break;
                        }
                    }
                }
            }
            else => break,
        }
    }
}

/// Reads daemon commands and forwards resolved pipelines directly to PVM.
///
/// Since the daemon now pre-resolves skills, there's no PendingPipeline state
/// machine — pipelines are forwarded immediately.
async fn reader_loop(
    mut reader: OwnedReadHalf,
    pvm_tx: mpsc::Sender<PvmCmd>,
    send_tx: tokio::sync::mpsc::UnboundedSender<AipexEvt>,
) -> io::Result<()> {
    loop {
        let cmd: Option<DaemonCmd> = frame::read(&mut reader).await?;
        let Some(cmd) = cmd else {
            info!("IPC socket closed by daemon");
            let _ = pvm_tx.send(PvmCmd::Shutdown);
            return Ok(());
        };

        match cmd {
            DaemonCmd::ExecPipeline { id, stages, gas } => {
                let exec_id = id;
                info!("Received ExecPipeline (exec_id={exec_id}, {} stages)", stages.len());

                if stages.is_empty() {
                    let _ = send_tx.send(AipexEvt::ScriptError {
                        id: exec_id,
                        error: "empty pipeline".into(),
                    });
                    continue;
                }

                let resolved: Vec<ResolvedStage> = stages
                    .into_iter()
                    .map(|s| ResolvedStage {
                        skill_name: s.name,
                        args: s.args,
                        source: s.source,
                    })
                    .collect();

                if pvm_tx
                    .send(PvmCmd::ExecPipeline {
                        exec_id,
                        stages: resolved,
                        gas,
                        states: Vec::new(),
                    })
                    .is_err()
                {
                    error!("PVM thread gone");
                    let _ = send_tx.send(AipexEvt::ScriptError {
                        id: exec_id,
                        error: "PVM thread exited".into(),
                    });
                }
            }

            DaemonCmd::AsyncResult {
                exec_id,
                op_id,
                result,
            } => {
                info!("Received AsyncResult (exec_id={exec_id}, op_id={op_id})");
                let _ = pvm_tx.send(PvmCmd::AsyncResponse {
                    exec_id,
                    op_id,
                    result,
                });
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
