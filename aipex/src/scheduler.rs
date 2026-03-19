use std::sync::mpsc;

use javm::vm::ExitReason;
use qdos_system_api::msg::skill::SkillSource;
use tracing::{debug, info, warn};

use crate::host_abi;
use crate::loader;

/// A resolved pipeline stage ready for execution.
pub struct ResolvedStage {
    pub skill_name: String,
    pub args: Vec<String>,
    pub source: SkillSource,
}

/// Messages from the IPC thread to the PVM thread.
pub enum PvmCmd {
    /// Execute a resolved pipeline (stages with fetched skill sources).
    ExecPipeline {
        stages: Vec<ResolvedStage>,
        gas: u64,
        /// Prior state for each skill (indexed by skill name, may be empty).
        states: Vec<(String, Option<Vec<u8>>)>,
    },
    /// Shut down the PVM thread.
    Shutdown,
}

/// Events from the PVM thread back to the IPC thread.
pub enum PvmEvt {
    /// Pipeline completed. Contains final output and per-skill state updates.
    PipelineResult {
        output: Vec<u8>,
        gas_used: u64,
        /// Updated states to persist: (skill_name, state_bytes).
        state_updates: Vec<(String, Vec<u8>)>,
    },
    PipelineError {
        error: String,
    },
    Log {
        source: String,
        content: String,
    },
}

/// Run the PVM scheduler loop on a dedicated thread.
pub fn run_scheduler(cmd_rx: mpsc::Receiver<PvmCmd>, evt_tx: mpsc::Sender<PvmEvt>) {
    info!("PVM scheduler started");

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            PvmCmd::ExecPipeline {
                stages,
                gas,
                states,
            } => {
                execute_pipeline(&stages, gas, &states, &evt_tx);
            }
            PvmCmd::Shutdown => {
                info!("PVM scheduler shutting down");
                break;
            }
        }
    }

    debug!("PVM scheduler exited");
}

fn execute_pipeline(
    stages: &[ResolvedStage],
    gas: u64,
    states: &[(String, Option<Vec<u8>>)],
    evt_tx: &mpsc::Sender<PvmEvt>,
) {
    let mut pipe_data: Vec<u8> = Vec::new();
    let mut total_gas_used: u64 = 0;
    let mut state_updates: Vec<(String, Vec<u8>)> = Vec::new();
    let mut remaining_gas = gas;

    for (i, stage) in stages.iter().enumerate() {
        let skill_name = &stage.skill_name;

        // Find prior state for this skill (check state_updates first for
        // skills that already ran in this pipeline, then fall back to
        // the persisted state provided by the IPC thread).
        let prior_state: Option<&[u8]> = state_updates
            .iter()
            .rev()
            .find(|(name, _)| name == skill_name)
            .map(|(_, s)| s.as_slice())
            .or_else(|| {
                states
                    .iter()
                    .find(|(name, _)| name == skill_name)
                    .and_then(|(_, s)| s.as_deref())
            });

        let result = match &stage.source {
            SkillSource::Cid(cid) => {
                // CID-referenced PVM blob.
                // For now the CID IS the blob (base64 or hex encoded).
                // Future: resolve CID from IPFS/registry to get bytes.
                debug!("Executing PVM skill {skill_name} (cid={cid})");
                execute_pvm_stage(
                    skill_name,
                    cid.as_bytes(), // placeholder: real impl fetches blob by CID
                    prior_state,
                    &stage.args,
                    &pipe_data,
                    remaining_gas,
                    evt_tx,
                )
            }
            SkillSource::Inline(_script) => {
                // Inline nushell script — future: evaluate with nu engine.
                // For now, treat as a passthrough that logs the invocation.
                warn!("Inline skill pass-through: {skill_name}");
                let _ = evt_tx.send(PvmEvt::Log {
                    source: skill_name.into(),
                    content: format!(
                        "inline skill invoked with {} args, {} bytes piped",
                        stage.args.len(),
                        pipe_data.len()
                    ),
                });
                Ok((pipe_data.clone(), None, 0))
            }
        };

        match result {
            Ok((output, new_state, gas_used)) => {
                pipe_data = output;
                total_gas_used += gas_used;
                remaining_gas = remaining_gas.saturating_sub(gas_used);
                if let Some(state) = new_state {
                    state_updates.push((skill_name.clone(), state));
                }
            }
            Err(e) => {
                let _ = evt_tx.send(PvmEvt::PipelineError {
                    error: format!("stage {i} ({skill_name}): {e}"),
                });
                return;
            }
        }
    }

    let _ = evt_tx.send(PvmEvt::PipelineResult {
        output: pipe_data,
        gas_used: total_gas_used,
        state_updates,
    });
}

/// Execute a single PVM skill stage. Returns (reply_bytes, new_state, gas_used).
fn execute_pvm_stage(
    skill_name: &str,
    blob: &[u8],
    prior_state: Option<&[u8]>,
    args: &[String],
    pipe_input: &[u8],
    gas: u64,
    evt_tx: &mpsc::Sender<PvmEvt>,
) -> Result<(Vec<u8>, Option<Vec<u8>>, u64), String> {
    // Build the message: args as space-separated string + null + pipe data
    let args_str = args.join(" ");
    let mut message = args_str.into_bytes();
    if !pipe_input.is_empty() {
        message.push(0); // separator
        message.extend_from_slice(pipe_input);
    }

    let input = loader::assemble_input(prior_state, &message);

    let mut pvm = match loader::load_skill(blob, &input, gas) {
        Some(pvm) => pvm,
        None => return Err("failed to initialize PVM".into()),
    };

    let initial_gas = pvm.gas;
    let (exit_reason, logs, _emits, output) = host_abi::run_until_exit(&mut pvm, &input);

    // Relay logs
    for log_msg in logs {
        let _ = evt_tx.send(PvmEvt::Log {
            source: skill_name.into(),
            content: log_msg,
        });
    }

    let gas_used = initial_gas.saturating_sub(pvm.gas);

    match exit_reason {
        ExitReason::Halt => {
            if let Some((ptr, len)) = output {
                let raw = loader::extract_output(&pvm, ptr, len)
                    .ok_or_else(|| format!("failed to read output at {ptr:#x}+{len}"))?;
                let (state, reply) = loader::split_output(&raw)
                    .ok_or_else(|| "malformed output buffer".to_string())?;
                Ok((reply.to_vec(), Some(state.to_vec()), gas_used))
            } else {
                Ok((Vec::new(), None, gas_used))
            }
        }
        ExitReason::Panic => Err(format!("PVM panic at pc={:#x}", pvm.pc)),
        ExitReason::OutOfGas => Err(format!("out of gas (budget: {gas})")),
        ExitReason::PageFault(addr) => Err(format!("page fault at {addr:#x}")),
        ExitReason::HostCall(id) => Err(format!("unhandled ecalli {id}")),
    }
}
