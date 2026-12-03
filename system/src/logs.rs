//! Structured log capture and query.
//!
//! A single tracing [`Layer`] — the ONLY layer on the registry — that
//! captures every event into a bounded ring buffer and writes to serial.
//! No `LevelFilter` gate: tracing is compiled with all levels enabled and
//! filtering happens at two independent points:
//!
//! - **Serial output**: controlled by an [`AtomicU8`] level, defaulting to
//!   INFO. Switchable at runtime via [`set_serial_level()`] (e.g. from a
//!   boot parameter or IPC command).
//! - **UI query**: the existing [`Filter::min_level`] on each query controls
//!   what the overlay displays. The ring always has everything.
//!
//! This gives "log everything, filter later" semantics without recompiling.
//!
//! In the system process, events at the ring's level are also written, as their
//! serial lines, to a `LineRing` the supervisor keeps if that process fails.

use std::collections::VecDeque;
use std::io::{self, Write as _};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use conduits::channel::frame::MAX_FRAME;
use qdos_system_api::msg::log::{Filter as LogFilter, Level, LogEntry};
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, Filter as LayerFilter};

use crate::line_ring::LineRing;

/// Max entries in the ring buffer.
pub(crate) const RING_CAPACITY: usize = 4096;

static RING: Mutex<VecDeque<LogEntry>> = Mutex::new(VecDeque::new());

/// The system process's lines, which the supervisor keeps if that process fails.
/// Set in that process only: PID 1 shares the ring and must not write to it.
static LINES: OnceLock<Mutex<LineRing>> = OnceLock::new();

/// Ring capture level (0=Error .. 4=Trace). Default: DEBUG (3).
/// The ring captures more than serial by default so the UI toggle
/// can show verbose entries without needing to change the daemon.
static RING_LEVEL: AtomicU8 = AtomicU8::new(3);

/// Serial output level. Default: INFO (2).
static SERIAL_LEVEL: AtomicU8 = AtomicU8::new(2);

/// Set the minimum level for ring capture at runtime. Raising to
/// DEBUG/TRACE gives verbose output in the overlay. INFO is the
/// default — enough for boot milestones and operational events.
pub fn set_ring_level(level: Level) {
    RING_LEVEL.store(level as u8, Ordering::Relaxed);
}

/// Writes every event at the ring's level to `lines` too, as its console line.
pub(crate) fn write_lines_to(lines: LineRing) {
    let _ = LINES.set(Mutex::new(lines));
}

/// Set the minimum level for serial (stderr) output at runtime.
pub fn set_serial_level(level: Level) {
    SERIAL_LEVEL.store(level as u8, Ordering::Relaxed);
}

/// Apply `QDOS_LOG=<level>` to serial output. The kernel passes unknown
/// command-line parameters to init as environment variables.
pub fn set_serial_level_from_env() {
    let Ok(value) = std::env::var("QDOS_LOG") else {
        return;
    };
    match value.parse() {
        Ok(level) => set_serial_level(map_level(level)),
        Err(_) => tracing::warn!("QDOS_LOG: ignoring unknown level {value:?}"),
    }
}

/// The sole tracing layer. Captures events to the ring and writes
/// events at or above the serial level to stderr.
pub struct CaptureLayer;

/// Per-layer filter that reads the max of ring_level and serial_level
/// from atomics. Events below both thresholds are rejected BEFORE
/// on_event is called — avoiding the dispatch overhead that caused OOM
/// with high-frequency TRACE events from tokio.
///
/// Use with `CaptureLayer.with_filter(DynamicLevelFilter)` so it
/// counts as a single layer on the registry.
pub struct DynamicLevelFilter;

impl<S: tracing::Subscriber> LayerFilter<S> for DynamicLevelFilter {
    fn enabled(
        &self,
        meta: &tracing::Metadata<'_>,
        _cx: &Context<'_, S>,
    ) -> bool {
        let level = map_level(*meta.level()) as u8;
        let ring = RING_LEVEL.load(Ordering::Relaxed);
        let serial = SERIAL_LEVEL.load(Ordering::Relaxed);
        // Pass if at or above EITHER threshold.
        level <= ring || level <= serial
    }
}

impl<S: tracing::Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let level = map_level(*meta.level());
        let to_ring = level as u8 <= RING_LEVEL.load(Ordering::Relaxed);
        let to_serial = level as u8 <= SERIAL_LEVEL.load(Ordering::Relaxed);
        // Skip entirely if below BOTH thresholds — no String allocation.
        if !to_ring && !to_serial {
            return;
        }

        let target = meta.target();
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        let ts_ns = now_ns();

        let lines = LINES.get().filter(|_| to_ring);
        if to_serial || lines.is_some() {
            // Formatted before taking the lock: a panic here logs on this thread.
            let line = format_line(ts_ns, level, target, &visitor.message);
            if to_serial {
                let _ = io::stderr().write_all(line.as_bytes());
            }
            if let Some(lines) = lines {
                lines.lock().unwrap_or_else(PoisonError::into_inner).append(line.as_bytes());
            }
        }
        if to_ring {
            record(LogEntry { ts_ns, level, target: target.into(), message: visitor.message });
        }
    }
}

/// The console's line for an event, its newlines escaped so that it stays one line.
fn format_line(ts_ns: u64, level: Level, target: &str, message: &str) -> String {
    let secs = (ts_ns / 1_000_000_000) % 86_400;
    let millis = (ts_ns / 1_000_000) % 1_000;
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let lvl = match level {
        Level::Error => "ERROR",
        Level::Warn => " WARN",
        Level::Info => " INFO",
        Level::Debug => "DEBUG",
        Level::Trace => "TRACE",
    };
    let short = target.rsplit("::").next().unwrap_or(target);
    let mut line = format!("{h:02}:{m:02}:{s:02}.{millis:03} {lvl} {short}: ");
    for c in message.chars() {
        match c {
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            c => line.push(c),
        }
    }
    line.push('\n');
    line
}

#[derive(Default)]
struct MessageVisitor {
    message: String,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            use std::fmt::Write as _;
            let _ = write!(&mut self.message, "{value:?}");
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        }
    }
}

fn map_level(level: tracing::Level) -> Level {
    match level {
        tracing::Level::ERROR => Level::Error,
        tracing::Level::WARN => Level::Warn,
        tracing::Level::INFO => Level::Info,
        tracing::Level::DEBUG => Level::Debug,
        tracing::Level::TRACE => Level::Trace,
    }
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Adds `entry` to the ring, dropping the oldest when it is full. Skipped if
/// the ring is busy: an event logged while querying must not deadlock.
pub(crate) fn record(entry: LogEntry) {
    if let Ok(mut ring) = RING.try_lock() {
        if ring.len() >= RING_CAPACITY {
            ring.pop_front();
        }
        ring.push_back(entry);
    }
}

/// Bytes the entries of one reply may take: a frame carries at most `MAX_FRAME`,
/// and the envelope around them is far smaller than the rest.
const REPLY_BUDGET: usize = MAX_FRAME as usize - 4096;
/// An archived entry's size besides its strings, rounded up.
const ENTRY_OVERHEAD: usize = 64;

/// Query the ring with a filter. Returns the newest entries that fit in a reply.
pub fn query(filter: &LogFilter) -> Vec<LogEntry> {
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
        .scan(REPLY_BUDGET, |budget, e| {
            *budget = budget.checked_sub(ENTRY_OVERHEAD + e.target.len() + e.message.len())?;
            Some(e)
        })
        .cloned()
        .collect();
    rows.reverse();
    rows
}

fn passes_filter(entry: &LogEntry, filter: &LogFilter) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_has_its_inner_newlines_escaped() {
        let line = format_line(3_723_004_000_000, Level::Warn, "qdos_system::hw", "two\nlines\r");
        assert_eq!(line, "01:02:03.004  WARN hw: two\\nlines\\r\n");
    }
}
