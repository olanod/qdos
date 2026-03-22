use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;

use javm::vm::{ExitReason, Pvm};
use javm::PVM_PAGE_SIZE;
use qdos_system_api::aipex::{AsyncOp, AsyncOpResult, ExecId};
use qdos_system_api::msg::skill::SkillSource;
use tracing::{debug, info, warn};

use crate::host_abi::{self, HostAction};
use crate::loader;
use crate::store::{StoreOp, StoreRequest, StoreResponse, StoreTx};

/// Gas budget per time-slice before a fiber is preempted.
const TIME_SLICE: u64 = 500_000;

/// A resolved pipeline stage ready for execution.
pub struct ResolvedStage {
    pub skill_name: String,
    pub args: Vec<String>,
    pub source: SkillSource,
    /// Pre-serialized message bytes (rkyv). When set, used instead of `args`.
    pub message: Option<Vec<u8>>,
}

/// Messages from the IPC thread to the PVM thread.
pub enum PvmCmd {
    /// Execute a resolved pipeline (stages with fetched skill sources).
    ExecPipeline {
        exec_id: ExecId,
        stages: Vec<ResolvedStage>,
        gas: u64,
        /// Prior state for each skill (indexed by skill name, may be empty).
        states: Vec<(String, Option<Vec<u8>>)>,
    },
    /// Result of an async operation, unblocks the waiting fiber.
    AsyncResponse {
        exec_id: ExecId,
        op_id: u32,
        result: AsyncOpResult,
    },
    /// Shut down the PVM thread.
    Shutdown,
}

/// Events from the PVM thread back to the IPC thread.
pub enum PvmEvt {
    /// Pipeline completed. Contains final output and per-skill state updates.
    PipelineResult {
        exec_id: ExecId,
        output: Vec<u8>,
        gas_used: u64,
        /// Updated states to persist: (skill_name, state_bytes).
        state_updates: Vec<(String, Vec<u8>)>,
    },
    PipelineError {
        exec_id: ExecId,
        error: String,
    },
    Log {
        exec_id: ExecId,
        source: String,
        content: String,
    },
    Emit {
        exec_id: ExecId,
        source: String,
        data: Vec<u8>,
    },
    /// PVM requests an async operation — IPC thread should perform it.
    AsyncRequest {
        exec_id: ExecId,
        op_id: u32,
        op: AsyncOp,
    },
}

type FiberId = u64;

struct Fiber {
    #[allow(dead_code)]
    id: FiberId,
    exec_id: ExecId,
    #[allow(dead_code)]
    stage_index: usize,
    skill_name: String,
    pvm: Pvm,
    input_data: Vec<u8>,
    gas_budget: u64,
    output: Option<(u32, u32)>,
    next_op_id: u32,
}

struct PipelineCtx {
    #[allow(dead_code)]
    exec_id: ExecId,
    stages: Vec<ResolvedStage>,
    total_gas: u64,
    remaining_gas: u64,
    current_stage: usize,
    state_updates: Vec<(String, Vec<u8>)>,
    pipe_data: Vec<u8>,
    states: Vec<(String, Option<Vec<u8>>)>,
}

struct Scheduler {
    fibers: HashMap<FiberId, Fiber>,
    pipelines: HashMap<ExecId, PipelineCtx>,
    ready_queue: VecDeque<FiberId>,
    blocked: HashMap<(ExecId, u32), FiberId>,
    next_fiber_id: FiberId,
    cmd_rx: mpsc::Receiver<PvmCmd>,
    evt_tx: mpsc::Sender<PvmEvt>,
    /// Handle to send DB requests directly to the store worker.
    store_tx: Option<StoreTx>,
    /// Receives DB operation results from the store worker.
    store_rx: Option<mpsc::Receiver<StoreResponse>>,
}

/// Run the PVM scheduler loop on a dedicated thread.
pub fn run_scheduler(cmd_rx: mpsc::Receiver<PvmCmd>, evt_tx: mpsc::Sender<PvmEvt>) {
    run_scheduler_with_store(cmd_rx, evt_tx, None, None);
}

/// Run the PVM scheduler loop with an optional store worker.
pub fn run_scheduler_with_store(
    cmd_rx: mpsc::Receiver<PvmCmd>,
    evt_tx: mpsc::Sender<PvmEvt>,
    store_tx: Option<StoreTx>,
    store_rx: Option<mpsc::Receiver<StoreResponse>>,
) {
    info!("PVM scheduler started");

    let mut sched = Scheduler {
        fibers: HashMap::new(),
        pipelines: HashMap::new(),
        ready_queue: VecDeque::new(),
        blocked: HashMap::new(),
        next_fiber_id: 1,
        cmd_rx,
        evt_tx,
        store_tx,
        store_rx,
    };

    sched.run();
    debug!("PVM scheduler exited");
}

impl Scheduler {
    fn run(&mut self) {
        loop {
            // 1. Drain pending commands (non-blocking)
            while let Ok(cmd) = self.cmd_rx.try_recv() {
                if self.handle_command(cmd) {
                    return;
                }
            }

            // 2. Drain store responses (non-blocking)
            self.drain_store_responses();

            // 3. Run one ready fiber for a time-slice
            if let Some(fid) = self.ready_queue.pop_front() {
                self.run_fiber(fid);
            } else {
                // 4. Nothing ready — block until a command arrives
                match self.cmd_rx.recv() {
                    Ok(cmd) => {
                        if self.handle_command(cmd) {
                            return;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }

    /// Poll the store worker response channel and unblock waiting fibers.
    fn drain_store_responses(&mut self) {
        let Some(rx) = self.store_rx.as_ref() else { return };
        // Collect responses first to avoid borrow conflict with handle_async_response
        let responses: Vec<StoreResponse> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        for resp in responses {
            self.handle_async_response(resp.exec_id, resp.op_id, resp.result);
        }
    }

    /// Handle a command. Returns true if shutdown requested.
    fn handle_command(&mut self, cmd: PvmCmd) -> bool {
        match cmd {
            PvmCmd::ExecPipeline {
                exec_id,
                stages,
                gas,
                states,
            } => {
                self.start_pipeline(exec_id, stages, gas, states);
                false
            }
            PvmCmd::AsyncResponse {
                exec_id,
                op_id,
                result,
            } => {
                self.handle_async_response(exec_id, op_id, result);
                false
            }
            PvmCmd::Shutdown => {
                info!("PVM scheduler shutting down");
                true
            }
        }
    }

    fn start_pipeline(
        &mut self,
        exec_id: ExecId,
        stages: Vec<ResolvedStage>,
        gas: u64,
        states: Vec<(String, Option<Vec<u8>>)>,
    ) {
        if stages.is_empty() {
            let _ = self.evt_tx.send(PvmEvt::PipelineError {
                exec_id,
                error: "empty pipeline".into(),
            });
            return;
        }

        let ctx = PipelineCtx {
            exec_id,
            stages,
            total_gas: gas,
            remaining_gas: gas,
            current_stage: 0,
            state_updates: Vec::new(),
            pipe_data: Vec::new(),
            states,
        };

        self.pipelines.insert(exec_id, ctx);
        self.spawn_stage_fiber(exec_id);
    }

    /// Create a fiber for the current stage of the given pipeline.
    fn spawn_stage_fiber(&mut self, exec_id: ExecId) {
        let ctx = match self.pipelines.get(&exec_id) {
            Some(c) => c,
            None => return,
        };

        let stage_idx = ctx.current_stage;
        let stage = &ctx.stages[stage_idx];
        let skill_name = stage.skill_name.clone();

        // Find prior state: check pipeline's accumulated state_updates first,
        // then the persisted states from the IPC thread.
        let prior_state: Option<&[u8]> = ctx
            .state_updates
            .iter()
            .rev()
            .find(|(name, _)| name == &skill_name)
            .map(|(_, s)| s.as_slice())
            .or_else(|| {
                ctx.states
                    .iter()
                    .find(|(name, _)| name == &skill_name)
                    .and_then(|(_, s)| s.as_deref())
            });

        // Build input: use pre-serialized message if available, otherwise
        // fall back to joining args as raw bytes.
        let message = if let Some(msg) = &stage.message {
            let mut m = msg.clone();
            if !ctx.pipe_data.is_empty() {
                m.push(0);
                m.extend_from_slice(&ctx.pipe_data);
            }
            m
        } else {
            let args_str = stage.args.join(" ");
            let mut m = args_str.into_bytes();
            if !ctx.pipe_data.is_empty() {
                m.push(0);
                m.extend_from_slice(&ctx.pipe_data);
            }
            m
        };
        let input_data = loader::assemble_input(prior_state, &message);

        let gas_budget = ctx.remaining_gas;

        let pvm = match &stage.source {
            SkillSource::Pvm(blob) => {
                debug!("Executing PVM skill {skill_name} ({} bytes)", blob.len());
                loader::load_skill(blob, &input_data, gas_budget)
            }
            SkillSource::Cid(cid) => {
                debug!("Executing PVM skill {skill_name} (cid={cid})");
                loader::load_skill(cid.as_bytes(), &input_data, gas_budget)
            }
            SkillSource::Inline(_script) => {
                // Inline skill: passthrough with a log
                warn!("Inline skill pass-through: {skill_name}");
                let _ = self.evt_tx.send(PvmEvt::Log {
                    exec_id,
                    source: skill_name.clone(),
                    content: format!(
                        "inline skill invoked with {} args, {} bytes piped",
                        stage.args.len(),
                        ctx.pipe_data.len()
                    ),
                });
                // Advance pipeline with existing pipe_data (passthrough)
                self.advance_pipeline(exec_id, ctx.pipe_data.clone(), None, 0);
                return;
            }
        };

        let pvm = match pvm {
            Some(p) => p,
            None => {
                self.send_pipeline_error(exec_id, format!("failed to initialize PVM for {skill_name}"));
                return;
            }
        };

        let fiber_id = self.next_fiber_id;
        self.next_fiber_id += 1;

        let fiber = Fiber {
            id: fiber_id,
            exec_id,
            stage_index: stage_idx,
            skill_name,
            pvm,
            input_data,
            gas_budget,
            output: None,
            next_op_id: 0,
        };

        self.fibers.insert(fiber_id, fiber);
        self.ready_queue.push_back(fiber_id);
    }

    fn run_fiber(&mut self, fiber_id: FiberId) {
        // Take fiber out of the map so we have exclusive access without borrowing self.
        let mut fiber = match self.fibers.remove(&fiber_id) {
            Some(f) => f,
            None => return,
        };

        let time_slice = TIME_SLICE.min(fiber.gas_budget);
        fiber.pvm.gas = time_slice;

        loop {
            let (reason, _) = fiber.pvm.run();
            match reason {
                ExitReason::HostCall(id) => {
                    debug!("ecalli {id} at pc={:#x}", fiber.pvm.pc);
                    match host_abi::handle_host_call(&mut fiber.pvm, id, &fiber.input_data) {
                        HostAction::Continue => continue,
                        HostAction::Log(msg) => {
                            let _ = self.evt_tx.send(PvmEvt::Log {
                                exec_id: fiber.exec_id,
                                source: fiber.skill_name.clone(),
                                content: msg,
                            });
                            continue;
                        }
                        HostAction::Emit(data) => {
                            let _ = self.evt_tx.send(PvmEvt::Emit {
                                exec_id: fiber.exec_id,
                                source: fiber.skill_name.clone(),
                                data,
                            });
                            continue;
                        }
                        HostAction::Output { ptr, len } => {
                            fiber.output = Some((ptr, len));
                            continue;
                        }
                        HostAction::Yield => {
                            let consumed = time_slice.saturating_sub(fiber.pvm.gas);
                            fiber.gas_budget = fiber.gas_budget.saturating_sub(consumed);
                            self.fibers.insert(fiber_id, fiber);
                            self.ready_queue.push_back(fiber_id);
                            return;
                        }
                        HostAction::Async(call_id) => {
                            let consumed = time_slice.saturating_sub(fiber.pvm.gas);
                            fiber.gas_budget = fiber.gas_budget.saturating_sub(consumed);
                            self.fibers.insert(fiber_id, fiber);
                            self.handle_async_ecalli(fiber_id, call_id);
                            return;
                        }
                        HostAction::Unknown(id) => {
                            let exec_id = fiber.exec_id;
                            self.send_pipeline_error(exec_id, format!("unknown ecalli {id}"));
                            self.cleanup_pipeline(exec_id);
                            return;
                        }
                    }
                }

                ExitReason::Halt => {
                    let consumed = time_slice.saturating_sub(fiber.pvm.gas);
                    fiber.gas_budget = fiber.gas_budget.saturating_sub(consumed);
                    self.fibers.insert(fiber_id, fiber);
                    self.complete_fiber(fiber_id);
                    return;
                }

                ExitReason::OutOfGas => {
                    let consumed = time_slice;
                    fiber.gas_budget = fiber.gas_budget.saturating_sub(consumed);
                    if fiber.gas_budget > 0 {
                        // Preempted — re-queue
                        debug!("fiber preempted at pc={:#x}, remaining gas={}", fiber.pvm.pc, fiber.gas_budget);
                        self.fibers.insert(fiber_id, fiber);
                        self.ready_queue.push_back(fiber_id);
                    } else {
                        // Real out-of-gas
                        let exec_id = fiber.exec_id;
                        self.send_pipeline_error(
                            exec_id,
                            format!("out of gas (total budget exhausted, last pc={:#x})", fiber.pvm.pc),
                        );
                        self.cleanup_pipeline(exec_id);
                    }
                    return;
                }

                ExitReason::Panic => {
                    let exec_id = fiber.exec_id;
                    let pc = fiber.pvm.pc;
                    let opcode_byte = fiber.pvm.code.get(pc as usize).copied();
                    let regs = &fiber.pvm.registers;
                    warn!(
                        "PVM panic: pc={pc:#x}, opcode={opcode_byte:?}, regs=[RA={:#x}, SP={:#x}, φ7={:#x}, φ8={:#x}]",
                        regs[0], regs[1], regs[7], regs[8]
                    );
                    self.send_pipeline_error(exec_id, format!("PVM panic at pc={pc:#x}"));
                    self.cleanup_pipeline(exec_id);
                    return;
                }

                ExitReason::PageFault(addr) => {
                    let exec_id = fiber.exec_id;
                    self.send_pipeline_error(exec_id, format!("page fault at {addr:#x}"));
                    self.cleanup_pipeline(exec_id);
                    return;
                }
            }
        }
    }

    /// Fiber halted — extract output, advance pipeline.
    fn complete_fiber(&mut self, fiber_id: FiberId) {
        let fiber = match self.fibers.remove(&fiber_id) {
            Some(f) => f,
            None => return,
        };

        let exec_id = fiber.exec_id;
        let gas_consumed_by_fiber = {
            let ctx = match self.pipelines.get(&exec_id) {
                Some(c) => c,
                None => return,
            };
            ctx.remaining_gas.saturating_sub(fiber.gas_budget)
        };

        if let Some((ptr, len)) = fiber.output {
            match loader::extract_output(&fiber.pvm, ptr, len) {
                Some(raw) => {
                    debug!("raw output ({} bytes): {:02x?}", raw.len(), &raw);
                    match loader::split_output(&raw) {
                        Some((state, reply)) => {
                            let new_state = if state.is_empty() {
                                None
                            } else {
                                Some(state.to_vec())
                            };
                            self.advance_pipeline(
                                exec_id,
                                reply.to_vec(),
                                new_state,
                                gas_consumed_by_fiber,
                            );
                        }
                        None => {
                            self.send_pipeline_error(exec_id, "malformed output buffer".into());
                            self.cleanup_pipeline(exec_id);
                        }
                    }
                }
                None => {
                    self.send_pipeline_error(
                        exec_id,
                        format!("failed to read output at {ptr:#x}+{len}"),
                    );
                    self.cleanup_pipeline(exec_id);
                }
            }
        } else {
            // No output — advance with empty
            self.advance_pipeline(exec_id, Vec::new(), None, gas_consumed_by_fiber);
        }
    }

    /// Advance to the next pipeline stage or finalize.
    fn advance_pipeline(
        &mut self,
        exec_id: ExecId,
        output: Vec<u8>,
        new_state: Option<Vec<u8>>,
        gas_consumed: u64,
    ) {
        let ctx = match self.pipelines.get_mut(&exec_id) {
            Some(c) => c,
            None => return,
        };

        let skill_name = ctx.stages[ctx.current_stage].skill_name.clone();
        ctx.pipe_data = output;
        ctx.remaining_gas = ctx.remaining_gas.saturating_sub(gas_consumed);
        if let Some(state) = new_state {
            ctx.state_updates.push((skill_name, state));
        }
        ctx.current_stage += 1;

        if ctx.current_stage < ctx.stages.len() {
            // More stages — spawn next fiber
            self.spawn_stage_fiber(exec_id);
        } else {
            // Pipeline complete
            let ctx = self.pipelines.remove(&exec_id).unwrap();
            let gas_used = ctx.total_gas.saturating_sub(ctx.remaining_gas);
            let _ = self.evt_tx.send(PvmEvt::PipelineResult {
                exec_id,
                output: ctx.pipe_data,
                gas_used,
                state_updates: ctx.state_updates,
            });
        }
    }

    /// Handle an async ecalli (4-7). Reads PVM registers to build the AsyncOp,
    /// blocks the fiber, and sends an AsyncRequest event to the IPC thread.
    fn handle_async_ecalli(&mut self, fiber_id: FiberId, call_id: u32) {
        let fiber = match self.fibers.get_mut(&fiber_id) {
            Some(f) => f,
            None => return,
        };

        let op = match call_id {
            4 => {
                // db_get: φ7=skill_ptr, φ8=skill_len, φ9=key_ptr, φ10=key_len
                let skill = read_pvm_string(&fiber.pvm, fiber.pvm.registers[7] as u32, fiber.pvm.registers[8] as u32);
                let key = read_pvm_string(&fiber.pvm, fiber.pvm.registers[9] as u32, fiber.pvm.registers[10] as u32);
                match (skill, key) {
                    (Some(s), Some(k)) => AsyncOp::DbGet { skill: s, key: k },
                    _ => {
                        let exec_id = fiber.exec_id;
                        self.send_pipeline_error(exec_id, "db_get: invalid string arguments".into());
                        self.cleanup_pipeline(exec_id);
                        return;
                    }
                }
            }
            5 => {
                // db_put: φ7=skill_ptr, φ8=skill_len, φ9=key_ptr, φ10=key_len, φ11=val_ptr, φ12=val_len
                let skill = read_pvm_string(&fiber.pvm, fiber.pvm.registers[7] as u32, fiber.pvm.registers[8] as u32);
                let key = read_pvm_string(&fiber.pvm, fiber.pvm.registers[9] as u32, fiber.pvm.registers[10] as u32);
                let value = fiber.pvm.memory.read_bytes(fiber.pvm.registers[11] as u32, fiber.pvm.registers[12] as u32);
                match (skill, key, value) {
                    (Some(s), Some(k), Some(v)) => AsyncOp::DbPut { skill: s, key: k, value: v },
                    _ => {
                        let exec_id = fiber.exec_id;
                        self.send_pipeline_error(exec_id, "db_put: invalid arguments".into());
                        self.cleanup_pipeline(exec_id);
                        return;
                    }
                }
            }
            6 => {
                // skill_call: φ7=skill_ptr, φ8=skill_len, φ9=input_ptr, φ10=input_len, φ11=gas
                let skill = read_pvm_string(&fiber.pvm, fiber.pvm.registers[7] as u32, fiber.pvm.registers[8] as u32);
                let input = fiber.pvm.memory.read_bytes(fiber.pvm.registers[9] as u32, fiber.pvm.registers[10] as u32);
                let gas = fiber.pvm.registers[11];
                match (skill, input) {
                    (Some(s), Some(i)) => AsyncOp::SkillCall { skill: s, input: i, gas },
                    _ => {
                        let exec_id = fiber.exec_id;
                        self.send_pipeline_error(exec_id, "skill_call: invalid arguments".into());
                        self.cleanup_pipeline(exec_id);
                        return;
                    }
                }
            }
            7 => {
                // prove: not yet implemented
                let exec_id = fiber.exec_id;
                self.send_pipeline_error(exec_id, "prove (ecalli 7) not yet implemented".into());
                self.cleanup_pipeline(exec_id);
                return;
            }
            _ => unreachable!(),
        };

        let op_id = fiber.next_op_id;
        fiber.next_op_id += 1;
        let exec_id = fiber.exec_id;

        // Block fiber
        self.blocked.insert((exec_id, op_id), fiber_id);

        // Route DB ops directly to the store worker when available.
        // SkillCall and other ops still go through IPC to the daemon.
        let store_op = match &op {
            AsyncOp::DbGet { skill, key } => {
                self.store_tx.as_ref().map(|_| StoreOp::DbGet {
                    skill: skill.clone(),
                    key: key.clone(),
                })
            }
            AsyncOp::DbPut { skill, key, value } => {
                self.store_tx.as_ref().map(|_| StoreOp::DbPut {
                    skill: skill.clone(),
                    key: key.clone(),
                    value: value.clone(),
                })
            }
            _ => None,
        };

        if let Some(store_op) = store_op {
            self.store_tx.as_ref().unwrap().send(StoreRequest {
                exec_id,
                op_id,
                op: store_op,
            });
        } else {
            // Non-DB ops (SkillCall, etc.) go through IPC
            let _ = self.evt_tx.send(PvmEvt::AsyncRequest {
                exec_id,
                op_id,
                op,
            });
        }
    }

    /// Handle an async operation result — unblock the waiting fiber.
    fn handle_async_response(&mut self, exec_id: ExecId, op_id: u32, result: AsyncOpResult) {
        let fiber_id = match self.blocked.remove(&(exec_id, op_id)) {
            Some(fid) => fid,
            None => {
                warn!("AsyncResponse for unknown (exec_id={exec_id}, op_id={op_id})");
                return;
            }
        };

        let fiber = match self.fibers.get_mut(&fiber_id) {
            Some(f) => f,
            None => return,
        };

        // Write result into PVM registers/memory
        match result {
            AsyncOpResult::DbValue(Some(data)) => {
                match pvm_sbrk_write(&mut fiber.pvm, &data) {
                    Some(ptr) => {
                        fiber.pvm.registers[7] = ptr as u64;
                        fiber.pvm.registers[8] = data.len() as u64;
                    }
                    None => {
                        fiber.pvm.registers[7] = u64::MAX;
                    }
                }
            }
            AsyncOpResult::DbValue(None) => {
                fiber.pvm.registers[7] = 0;
                fiber.pvm.registers[8] = 0;
            }
            AsyncOpResult::DbPutOk => {
                fiber.pvm.registers[7] = 0; // success
            }
            AsyncOpResult::SkillCallResult { output, gas_used } => {
                fiber.gas_budget = fiber.gas_budget.saturating_sub(gas_used);
                match pvm_sbrk_write(&mut fiber.pvm, &output) {
                    Some(ptr) => {
                        fiber.pvm.registers[7] = ptr as u64;
                        fiber.pvm.registers[8] = output.len() as u64;
                    }
                    None => {
                        fiber.pvm.registers[7] = u64::MAX;
                    }
                }
            }
            AsyncOpResult::Error(_) => {
                fiber.pvm.registers[7] = u64::MAX;
            }
        }

        // Re-queue fiber
        self.ready_queue.push_back(fiber_id);
    }

    fn send_pipeline_error(&self, exec_id: ExecId, error: String) {
        let _ = self.evt_tx.send(PvmEvt::PipelineError { exec_id, error });
    }

    /// Remove a pipeline and all its fibers.
    fn cleanup_pipeline(&mut self, exec_id: ExecId) {
        self.pipelines.remove(&exec_id);
        // Remove any fibers belonging to this pipeline
        self.fibers.retain(|_, f| f.exec_id != exec_id);
        // Remove from ready queue — keep only fibers that still exist
        self.ready_queue.retain(|fid| self.fibers.contains_key(fid));
        // Remove blocked entries
        self.blocked.retain(|(eid, _), _| *eid != exec_id);
    }
}

/// Read a UTF-8 string from PVM memory.
fn read_pvm_string(pvm: &Pvm, ptr: u32, len: u32) -> Option<String> {
    let bytes = pvm.memory.read_bytes(ptr, len)?;
    String::from_utf8(bytes).ok()
}

/// Allocate heap space in the PVM via sbrk and write data there.
fn pvm_sbrk_write(pvm: &mut Pvm, data: &[u8]) -> Option<u32> {
    if data.is_empty() {
        return Some(0);
    }
    let bytes_needed = data.len() as u32;
    let pages_needed = (bytes_needed + PVM_PAGE_SIZE - 1) / PVM_PAGE_SIZE;
    let base = pvm.heap_top;
    let new_top = base.checked_add(pages_needed * PVM_PAGE_SIZE)?;

    for i in 0..pages_needed {
        let page_addr = (base / PVM_PAGE_SIZE) + i;
        pvm.memory
            .map_page(page_addr, javm::memory::PageAccess::ReadWrite);
    }
    pvm.heap_top = new_top;
    pvm.memory.write_bytes(base, data);
    Some(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verify that the scheduler handles an empty pipeline gracefully.
    #[test]
    fn empty_pipeline_sends_error() {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();

        cmd_tx
            .send(PvmCmd::ExecPipeline {
                exec_id: 1,
                stages: vec![],
                gas: 1_000_000,
                states: vec![],
            })
            .unwrap();
        cmd_tx.send(PvmCmd::Shutdown).unwrap();

        run_scheduler(cmd_rx, evt_tx);

        let evt = evt_rx.recv().unwrap();
        match evt {
            PvmEvt::PipelineError { exec_id, error } => {
                assert_eq!(exec_id, 1);
                assert!(error.contains("empty pipeline"));
            }
            other => panic!("expected PipelineError, got: {other:?}", other = std::mem::discriminant(&other)),
        }
    }

    /// Verify shutdown terminates the scheduler.
    #[test]
    fn shutdown_exits_cleanly() {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, _evt_rx) = mpsc::channel();

        cmd_tx.send(PvmCmd::Shutdown).unwrap();

        // Should return without blocking indefinitely
        run_scheduler(cmd_rx, evt_tx);
    }

    /// Verify that an AsyncResponse for an unknown exec/op is ignored.
    #[test]
    fn unknown_async_response_ignored() {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();

        // Send an async response with no matching blocked fiber, then shutdown.
        cmd_tx
            .send(PvmCmd::AsyncResponse {
                exec_id: 999,
                op_id: 0,
                result: AsyncOpResult::DbValue(Some(b"hello".to_vec())),
            })
            .unwrap();
        cmd_tx.send(PvmCmd::Shutdown).unwrap();

        run_scheduler(cmd_rx, evt_tx);

        // Should not produce any events (just a warning log).
        assert!(evt_rx.try_recv().is_err());
    }

    /// Verify multi-stage inline pipeline passes data through.
    #[test]
    fn multi_stage_inline_pipeline() {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();

        cmd_tx
            .send(PvmCmd::ExecPipeline {
                exec_id: 10,
                stages: vec![
                    ResolvedStage {
                        skill_name: "step1".into(),
                        args: vec!["a".into()],
                        source: SkillSource::Inline("step1".into()),
                        message: None,
                    },
                    ResolvedStage {
                        skill_name: "step2".into(),
                        args: vec!["b".into()],
                        source: SkillSource::Inline("step2".into()),
                        message: None,
                    },
                ],
                gas: 1_000_000,
                states: vec![],
            })
            .unwrap();
        cmd_tx.send(PvmCmd::Shutdown).unwrap();

        run_scheduler(cmd_rx, evt_tx);

        let mut log_count = 0;
        let mut got_result = false;
        while let Ok(evt) = evt_rx.try_recv() {
            match evt {
                PvmEvt::Log { exec_id, .. } => {
                    assert_eq!(exec_id, 10);
                    log_count += 1;
                }
                PvmEvt::PipelineResult { exec_id, .. } => {
                    assert_eq!(exec_id, 10);
                    got_result = true;
                }
                _ => {}
            }
        }
        assert_eq!(log_count, 2, "expected a log for each inline stage");
        assert!(got_result, "expected pipeline result");
    }

    /// Verify inline skill stages pass through.
    #[test]
    fn inline_skill_passthrough() {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();

        cmd_tx
            .send(PvmCmd::ExecPipeline {
                exec_id: 42,
                stages: vec![ResolvedStage {
                    skill_name: "echo".into(),
                    args: vec!["hello".into()],
                    source: SkillSource::Inline("echo".into()),
                    message: None,
                }],
                gas: 1_000_000,
                states: vec![],
            })
            .unwrap();
        cmd_tx.send(PvmCmd::Shutdown).unwrap();

        run_scheduler(cmd_rx, evt_tx);

        // Should get a Log then PipelineResult
        let mut got_log = false;
        let mut got_result = false;
        while let Ok(evt) = evt_rx.try_recv() {
            match evt {
                PvmEvt::Log { exec_id, .. } => {
                    assert_eq!(exec_id, 42);
                    got_log = true;
                }
                PvmEvt::PipelineResult { exec_id, .. } => {
                    assert_eq!(exec_id, 42);
                    got_result = true;
                }
                _ => {}
            }
        }
        assert!(got_log, "expected a log event for inline skill");
        assert!(got_result, "expected pipeline result");
    }
}
