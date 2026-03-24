//! Protocol types for daemon ↔ aipex process communication over socketpair.

use rkyv::{Archive, Deserialize, Serialize};

use super::aipe::AipeStatus;
use super::skill::SkillSource;

/// Unique identifier for an in-flight execution (pipeline).
pub type ExecId = u64;

/// An async operation requested by a PVM skill.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum AsyncOp {
    DbGet {
        skill: String,
        key: String,
    },
    DbPut {
        skill: String,
        key: String,
        value: Vec<u8>,
    },
    SkillCall {
        skill: String,
        input: Vec<u8>,
        gas: u64,
    },
}

/// Result of an async operation, sent back to unblock the requesting fiber.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum AsyncOpResult {
    DbValue(Option<Vec<u8>>),
    DbPutOk,
    SkillCallResult { output: Vec<u8>, gas_used: u64 },
    Error(String),
}

/// A resolved pipeline stage with skill source already fetched.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct ResolvedWireStage {
    pub name: String,
    pub source: SkillSource,
    pub args: Vec<String>,
    /// Pre-serialized message bytes (rkyv). When present, the scheduler uses
    /// these directly instead of building a message from `args`.
    pub message: Option<Vec<u8>>,
}

/// Commands sent from the daemon (AipeManager) to an aipex process.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum DaemonCmd {
    /// Execute a pre-resolved pipeline (daemon already resolved skill sources).
    ExecPipeline {
        id: ExecId,
        stages: Vec<ResolvedWireStage>,
        gas: u64,
    },
    /// Result of an async operation initiated by the PVM.
    AsyncResult {
        exec_id: ExecId,
        op_id: u32,
        result: AsyncOpResult,
    },
    Shutdown,
    Ping,
}

/// Events sent from an aipex process back to the daemon.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum AipexEvt {
    Ready,
    Log {
        id: ExecId,
        source: String,
        content: String,
    },
    StatusChanged(AipeStatus),
    /// Pipeline completed successfully.
    ScriptResult {
        id: ExecId,
        output: Vec<u8>,
        gas_used: u64,
    },
    /// Pipeline failed.
    ScriptError {
        id: ExecId,
        error: String,
    },
    /// Streaming emit from a running skill.
    Emit {
        id: ExecId,
        source: String,
        data: Vec<u8>,
    },
    /// Async operation request from PVM (relayed to daemon for execution).
    AsyncRequest {
        exec_id: ExecId,
        op_id: u32,
        op: AsyncOp,
    },
    ProofReady {
        skill: String,
        proof: Vec<u8>,
    },
    Pong,
}
