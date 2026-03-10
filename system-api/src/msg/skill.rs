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
    /// URL to fetch the skill from.
    Cid(String),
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

// -- Events (broadcast) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Published(SkillInfo),
    Unpublished(String),
    Updated(SkillInfo),
}
