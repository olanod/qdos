//! Structured log capture and storage.
//!
//! Events are pushed explicitly via [`push()`] from key system call sites
//! rather than via a tracing Layer (which caused OOM due to per-event
//! overhead in tracing-subscriber's Layered wrapper with eyra's allocator).
//!
//! The in-memory ring holds the last [`RING_CAPACITY`] entries. The overlay
//! queries them via [`query()`].

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use qdos_system_api::msg::log::{Filter, Level, LogEntry};

/// Max entries in the ring buffer.
const RING_CAPACITY: usize = 4096;

static RING: Mutex<VecDeque<LogEntry>> = Mutex::new(VecDeque::new());

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Push a log entry into the ring. Called from explicit system call sites.
pub fn push(level: Level, target: &str, message: impl Into<String>) {
    let entry = LogEntry {
        ts_ns: now_ns(),
        level,
        target: target.into(),
        message: message.into(),
    };
    if let Ok(mut ring) = RING.try_lock() {
        if ring.len() >= RING_CAPACITY {
            ring.pop_front();
        }
        ring.push_back(entry);
    }
}

/// Convenience: push an INFO entry.
pub fn info(target: &str, message: impl Into<String>) {
    push(Level::Info, target, message);
}

/// Convenience: push a WARN entry.
pub fn warn(target: &str, message: impl Into<String>) {
    push(Level::Warn, target, message);
}

/// Query the ring with a filter.
pub fn query(filter: &Filter) -> Vec<LogEntry> {
    let limit = if filter.limit == 0 {
        usize::MAX
    } else {
        filter.limit as usize
    };

    let Ok(ring) = RING.lock() else {
        return Vec::new();
    };
    let mut rows: Vec<LogEntry> = ring
        .iter()
        .rev()
        .filter(|e| passes_filter(e, filter))
        .take(limit)
        .cloned()
        .collect();
    rows.reverse();
    rows
}

fn passes_filter(entry: &LogEntry, filter: &Filter) -> bool {
    if let Some(min) = filter.min_level {
        if entry.level > min {
            return false;
        }
    }
    if let Some(needle) = &filter.target_contains {
        if !entry.target.contains(needle.as_str()) {
            return false;
        }
    }
    if let Some(since) = filter.since_ns {
        if entry.ts_ns < since {
            return false;
        }
    }
    true
}
