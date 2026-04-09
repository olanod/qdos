//! Structured log capture and query.
//!
//! A single tracing [`Layer`] that captures events into a bounded ring buffer
//! and optionally writes compact lines to stderr (debug builds only). This
//! replaces the separate `fmt` layer — keeping the total layer count to 2
//! (LevelFilter + CaptureLayer) to avoid the per-event overhead that caused
//! OOM with 3 layers under eyra's allocator.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use qdos_system_api::msg::log::{Filter, Level, LogEntry};
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// Max entries in the ring buffer.
const RING_CAPACITY: usize = 4096;

static RING: Mutex<VecDeque<LogEntry>> = Mutex::new(VecDeque::new());

/// Combined tracing layer: captures events into a queryable ring buffer
/// and writes compact output to stderr in debug builds.
pub struct CaptureLayer;

impl<S: tracing::Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let level = map_level(*meta.level());
        let target = meta.target();

        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);

        let ts_ns = now_ns();

        // Ring capture — try_lock to never block a worker thread.
        if let Ok(mut ring) = RING.try_lock() {
            if ring.len() >= RING_CAPACITY {
                ring.pop_front();
            }
            ring.push_back(LogEntry {
                ts_ns,
                level,
                target: target.into(),
                message: visitor.message.clone(),
            });
        }

        // Serial output — compact single-line format.
        // In release builds on real hardware this could be gated behind a
        // boot flag; for now always emit so the serial console stays useful.
        let secs = (ts_ns / 1_000_000_000) % 86_400;
        let millis = (ts_ns / 1_000_000) % 1_000;
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        let lvl = match level {
            Level::Error => "ERROR",
            Level::Warn => " WARN",
            Level::Info => " INFO",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        };
        // Last path segment for a compact target.
        let short = target.rsplit("::").next().unwrap_or(target);
        eprintln!("{h:02}:{m:02}:{s:02}.{millis:03} {lvl} {short}: {}", visitor.message);
    }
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
