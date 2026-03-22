use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}

// -- Requests (client → system) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    /// Search the registry by keyword.
    Search(String),
    /// Get full details for a skill by name.
    Get(String),
    /// List all available skills.
    List,
    /// Publish a new skill or version.
    Publish(PublishSkill),
    /// Remove a skill from the registry.
    Unpublish(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct PublishSkill {
    pub name: String,
    pub version: String,
    pub description: String,
    /// Nushell source or reference to fetch it.
    pub source: SkillSource,
    /// Other skills this one depends on.
    pub dependencies: Vec<String>,
    pub tags: Vec<String>,
    pub author: String,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum SkillSource {
    /// Inline nushell script.
    Inline(String),
    /// Content-addressed reference (registry fetch).
    Cid(String),
    /// Pre-transpiled PVM bytecode blob, ready to execute.
    Pvm(Vec<u8>),
}

// -- Responses (system → client) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Info(SkillInfo),
    Listed(Vec<SkillInfo>),
    Published,
    Unpublished,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct SkillInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: SkillSource,
    pub dependencies: Vec<String>,
    pub tags: Vec<String>,
    pub author: String,
}

// -- Skill schema (declared by skills, used by Store to create tables) --

/// Schema declared by a skill for its persistent storage.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct SkillSchema {
    pub tables: Vec<TableDef>,
}

/// A table definition within a skill's schema.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct TableDef {
    pub name: String,
    pub columns: Vec<ColumnDef>,
}

/// A column definition within a table.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub col_type: ColumnType,
    pub primary_key: bool,
}

/// Supported column types for skill tables.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ColumnType {
    Text,
    Integer,
    Real,
    Blob,
}

impl ColumnType {
    pub fn sql_type(&self) -> &'static str {
        match self {
            ColumnType::Text => "TEXT",
            ColumnType::Integer => "INTEGER",
            ColumnType::Real => "REAL",
            ColumnType::Blob => "BLOB",
        }
    }
}

// -- Events (broadcast) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Published(SkillInfo),
    Unpublished(String),
    Updated(SkillInfo),
}
