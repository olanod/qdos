use std::collections::BTreeMap;

use rkyv::{Archive, Deserialize, Serialize};

use super::{AipeId, H3Cell};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}

// -- Requests (client → system) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    // CRUD
    Create(CreateAipe),
    Get(AipeId),
    /// List aipes in a space. None = list all.
    List(Option<H3Cell>),
    Delete(AipeId),

    // Skills
    ListSkills(AipeId),
    InstallSkill {
        aipe: AipeId,
        skill: String,
    },
    UninstallSkill {
        aipe: AipeId,
        skill: String,
    },

    // Tasks
    Assign {
        aipe: AipeId,
        task: CreateTask,
    },
    ListTasks(AipeId),

    // Execution — fire a nushell script, results appear in the log.
    Exec {
        aipe: AipeId,
        script: String,
    },

    // Log
    /// Read log entries after the given sequence number (None = all).
    ReadLog {
        aipe: AipeId,
        after: Option<u64>,
    },

    // Metadata
    SetMeta {
        aipe: AipeId,
        key: String,
        value: String,
    },
    DeleteMeta {
        aipe: AipeId,
        key: String,
    },
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct CreateAipe {
    /// Lowercase, no spaces.
    pub username: String,
    pub bio: String,
    /// Parent space (res12).
    pub space: H3Cell,
    /// Specific res14 cell within the space. None = backend picks.
    pub cell: Option<H3Cell>,
    /// Skills to install on creation.
    pub skills: Vec<String>,
    /// If spawned by another aipe, its id. None = user-created root aipe.
    pub spawned_by: Option<AipeId>,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct CreateTask {
    pub goal: String,
    pub assigned_by: AipeId,
}

// -- Responses (system → client) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Info(AipeInfo),
    Listed(Vec<AipeInfo>),
    Deleted,
    TaskInfo(Task),
    Tasks(Vec<Task>),
    Skills(Vec<InstalledSkill>),
    /// Script was queued for execution.
    Queued,
    Log(Vec<LogEntry>),
    MetaUpdated(AipeInfo),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct AipeInfo {
    pub id: AipeId,
    /// Lowercase, no spaces.
    pub username: String,
    pub bio: String,
    /// Parent space (res12).
    pub space: H3Cell,
    /// Specific res14 cell within the space. None = not assigned.
    pub cell: Option<H3Cell>,
    pub status: AipeStatus,
    pub skills: Vec<String>,
    /// Parent aipe that spawned this one. None = user-created root aipe.
    pub spawned_by: Option<AipeId>,
    /// Ids of aipes this one has spawned.
    pub spawned: Vec<AipeId>,
    pub meta: BTreeMap<String, String>,
}

/// A skill installed on an aipe.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct InstalledSkill {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub enum AipeStatus {
    Idle,
    Working,
    WaitingUser,
    WaitingMachine,
    Failure,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub goal: String,
    pub assigned_by: AipeId,
    pub status: TaskStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub enum TaskStatus {
    Pending,
    InProgress,
    Done,
    Failed(String),
}

/// An append-only log entry written by skills, the user, or the system.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct LogEntry {
    /// Monotonic sequence number within this aipe.
    pub seq: u64,
    /// Unix milliseconds.
    pub timestamp: u64,
    /// Who wrote this: skill name, "user", "system", etc.
    pub source: String,
    pub content: String,
}

// -- Events (broadcast) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Created(AipeInfo),
    Removed(AipeId),
    StatusChanged {
        aipe: AipeId,
        status: AipeStatus,
    },
    SkillInstalled {
        aipe: AipeId,
        skill: String,
    },
    SkillUninstalled {
        aipe: AipeId,
        skill: String,
    },
    TaskAssigned {
        aipe: AipeId,
        task: Task,
    },
    TaskUpdated {
        aipe: AipeId,
        task: Task,
    },
    LogAppended {
        aipe: AipeId,
        entry: LogEntry,
    },
    MetaChanged {
        aipe: AipeId,
        key: String,
        value: Option<String>,
    },
    ExecDone {
        aipe: AipeId,
        output: Vec<u8>,
        gas_used: u64,
    },
    ExecError {
        aipe: AipeId,
        error: String,
    },
    Emitted {
        aipe: AipeId,
        source: String,
        data: Vec<u8>,
    },
}
