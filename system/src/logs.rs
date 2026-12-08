//! The daemon's log: one tracing [`Layer`], the only one on the registry, that
//! writes each event as one line to the serial console (stderr) and, in the
//! system process, to the failure log's `LineRing`.
//!
//! Each has its level: the console INFO, or what `QDOS_LOG` names; the failure
//! log DEBUG, so that a failure keeps more than the console showed.

use std::io::{self, Write as _};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::Level;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, Filter as LayerFilter};

use crate::line_ring::LineRing;

/// The system process's lines, which the supervisor keeps if that process fails.
/// Set in that process only: PID 1 shares the ring and must not write to it.
static LINES: OnceLock<Mutex<LineRing>> = OnceLock::new();

/// The failure log's level.
const LINES_LEVEL: u8 = rank(Level::DEBUG);

/// The serial console's level: INFO unless `QDOS_LOG` names another.
static SERIAL_LEVEL: AtomicU8 = AtomicU8::new(rank(Level::INFO));

/// Writes every event at the failure log's level to `lines` too, as its console line.
pub(crate) fn write_lines_to(lines: LineRing) {
    let _ = LINES.set(Mutex::new(lines));
}

/// Apply `QDOS_LOG=<level>` to serial output. The kernel passes unknown
/// command-line parameters to init as environment variables.
pub fn set_serial_level_from_env() {
    let Ok(value) = std::env::var("QDOS_LOG") else {
        return;
    };
    match value.parse() {
        Ok(level) => SERIAL_LEVEL.store(rank(level), Ordering::Relaxed),
        Err(_) => tracing::warn!("QDOS_LOG: ignoring unknown level {value:?}"),
    }
}

/// The sole tracing layer.
pub struct CaptureLayer;

/// Rejects the events neither the console nor the failure log takes before
/// `on_event` is called: high-frequency TRACE events from tokio cost too much
/// to dispatch. Use as `CaptureLayer.with_filter(DynamicLevelFilter)`.
pub struct DynamicLevelFilter;

impl<S: tracing::Subscriber> LayerFilter<S> for DynamicLevelFilter {
    fn enabled(&self, meta: &tracing::Metadata<'_>, _cx: &Context<'_, S>) -> bool {
        let (to_serial, to_lines) = destinations(*meta.level());
        to_serial || to_lines
    }
}

/// Whether an event at `level` goes to the console, and to the failure log.
fn destinations(level: Level) -> (bool, bool) {
    let level = rank(level);
    (level <= SERIAL_LEVEL.load(Ordering::Relaxed), level <= LINES_LEVEL && LINES.get().is_some())
}

impl<S: tracing::Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let (to_serial, to_lines) = destinations(*meta.level());
        if !to_serial && !to_lines {
            return;
        }
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        // Formatted before taking the lock: a panic here logs on this thread.
        let line = format_line(now_ns(), *meta.level(), meta.target(), &visitor.message);
        if to_serial {
            let _ = io::stderr().write_all(line.as_bytes());
        }
        if let Some(lines) = LINES.get().filter(|_| to_lines) {
            lines.lock().unwrap_or_else(PoisonError::into_inner).append(line.as_bytes());
        }
    }
}

/// The console's line for an event, its newlines escaped so that it stays one line.
fn format_line(ts_ns: u64, level: Level, target: &str, message: &str) -> String {
    let secs = (ts_ns / 1_000_000_000) % 86_400;
    let millis = (ts_ns / 1_000_000) % 1_000;
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let short = target.rsplit("::").next().unwrap_or(target);
    let mut line = format!("{h:02}:{m:02}:{s:02}.{millis:03} {level:>5} {short}: ");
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

/// 0 for ERROR up to 4 for TRACE.
const fn rank(level: Level) -> u8 {
    match level {
        Level::ERROR => 0,
        Level::WARN => 1,
        Level::INFO => 2,
        Level::DEBUG => 3,
        Level::TRACE => 4,
    }
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_has_its_inner_newlines_escaped() {
        let line = format_line(3_723_004_000_000, Level::WARN, "qdos_system::hw", "two\nlines\r");
        assert_eq!(line, "01:02:03.004  WARN hw: two\\nlines\\r\n");
    }
}
