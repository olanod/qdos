//! Structured log wire types.
//!
//! The system daemon installs a `tracing` layer that captures every event
//! into a redb-backed store. Clients query the store via [`LogApi`] and can
//! also subscribe to `system/log` for a live tail.

use rkyv::{Archive, Deserialize, Serialize};

/// A single structured log record.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct LogEntry {
    /// Nanoseconds since the UNIX epoch at the time the event was recorded.
    pub ts_ns: u64,
    pub level: Level,
    /// Tracing target (typically the module path).
    pub target: String,
    /// Formatted `message` field of the event.
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Archive, Serialize, Deserialize)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
    Trace = 4,
}

/// Filter applied when querying the log store.
#[derive(Clone, Debug, Default, Archive, Serialize, Deserialize)]
pub struct Filter {
    /// Only return entries at or above this level (i.e. numerically <= value).
    /// `None` = no level filter.
    pub min_level: Option<Level>,
    /// Only return entries whose `target` contains this substring.
    /// `None` = no target filter. (Full glob matching can come later.)
    pub target_contains: Option<String>,
    /// Only return entries with `ts_ns >= since_ns`.
    pub since_ns: Option<u64>,
    /// Cap the number of rows returned. `0` = unlimited.
    pub limit: u32,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    Query(Filter),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Entries(Vec<LogEntry>),
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    /// Emitted on `system/log` for every new entry.
    New(LogEntry),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}

impl From<Event> for crate::msg::Msg {
    fn from(e: Event) -> Self {
        crate::msg::Msg::Log(Msg::Event(e))
    }
}
