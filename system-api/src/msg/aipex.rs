//! Protocol types for daemon ↔ aipex process communication over socketpair.

use rkyv::{Archive, Deserialize, Serialize};

use super::aipe::AipeStatus;
use super::skill::SkillSource;

/// Commands sent from the daemon (AipeManager) to an aipex process.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum DaemonCmd {
    /// Execute a nushell-style script (pipeline of skill invocations).
    ExecScript { script: String, gas: u64 },
    /// Response to a skill fetch request.
    SkillData {
        name: String,
        source: SkillSource,
        dependencies: Vec<String>,
    },
    /// Skill not found in the OS registry.
    SkillNotFound { name: String },
    Shutdown,
    Ping,
}

/// Events sent from an aipex process back to the daemon.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum AipexEvt {
    Ready,
    Log {
        source: String,
        content: String,
    },
    StatusChanged(AipeStatus),
    /// Request a skill from the OS registry.
    FetchSkill {
        name: String,
    },
    /// Pipeline completed successfully.
    ScriptResult {
        output: Vec<u8>,
        gas_used: u64,
    },
    /// Pipeline failed.
    ScriptError {
        error: String,
    },
    ProofReady {
        skill: String,
        proof: Vec<u8>,
    },
    Pong,
}
