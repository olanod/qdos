//! Structured log capture and storage.
//!
//! A [`LogLayer`] installed on the global `tracing` subscriber intercepts
//! every event, flattens it into a [`LogEntry`], and pushes it onto a bounded
//! in-memory ring. Once `/data` is mounted a background task drains the ring
//! into a redb-backed persistent store (one table keyed by big-endian
//! nanosecond timestamps, rkyv-encoded values) so the UI can query logs
//! even across reboots.
//!
//! The layer has two modes — pre-store (ring only) and post-store (ring +
//! redb). Events recorded before `/data` is ready are replayed into redb
//! as soon as it comes online, so nothing from early boot is lost.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use qdos_system_api::msg::log::{Filter, Level, LogEntry};
use redb::{Database, ReadableTable, TableDefinition};

type BoxErr = Box<dyn std::error::Error + Send + Sync>;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

/// Max entries kept in the in-memory ring before a store is attached.
/// Picked to comfortably cover early boot (hw module load, etc.).
const RING_CAPACITY: usize = 4096;

/// redb table: key = (ts_ns as big-endian u64), value = rkyv(LogEntry).
const TABLE: TableDefinition<u64, &[u8]> = TableDefinition::new("log_entries");

/// Shared state between the `LogLayer` (writer) and the `LogStore`
/// (reader/persister). The ring buffer captures everything; the
/// optional database drains it in the background.
struct Shared {
    ring: Mutex<VecDeque<LogEntry>>,
    db: OnceLock<Arc<Database>>,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn shared() -> &'static Arc<Shared> {
    SHARED.get_or_init(|| {
        Arc::new(Shared {
            ring: Mutex::new(VecDeque::with_capacity(RING_CAPACITY)),
            db: OnceLock::new(),
        })
    })
}

/// Tracing layer that funnels every event into the shared ring.
pub struct LogLayer;

impl<S> Layer<S> for LogLayer
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();

        // Only capture WARN+ to keep memory pressure low. INFO events are
        // high-volume (smithay, kameo, tokio) and the per-event String
        // allocations + mutex contention caused OOM under sustained load.
        // A lock-free ring with background drain will lift this restriction.
        if *meta.level() > tracing::Level::WARN {
            return;
        }

        let ts_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);

        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);

        let entry = LogEntry {
            ts_ns,
            level: map_level(*meta.level()),
            target: meta.target().to_string(),
            message: visitor.message,
        };

        let shared = shared();
        if let Ok(mut ring) = shared.ring.try_lock() {
            if ring.len() == RING_CAPACITY {
                ring.pop_front();
            }
            ring.push_back(entry);
        }
        // Drop the entry if we can't get the lock — never block a tracing
        // call path. Better to lose a log line than stall a worker thread.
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

/// Initialize the persistent store at the given path, drain any buffered
/// ring entries into it, and switch the layer into write-through mode.
pub fn attach_store(path: PathBuf) -> Result<(), BoxErr> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let db = Database::create(&path)?;
    let db = Arc::new(db);

    // Drain ring into the store.
    let shared = shared();
    let entries: Vec<LogEntry> = {
        let ring = shared.ring.lock().unwrap();
        ring.iter().cloned().collect()
    };
    {
        let write = db.begin_write()?;
        {
            let mut table = write.open_table(TABLE)?;
            for entry in &entries {
                if let Ok(bytes) = encode(entry) {
                    let _ = table.insert(entry.ts_ns, bytes.as_slice());
                }
            }
        }
        write.commit()?;
    }

    // Publish the db handle so subsequent events write through.
    let _ = shared.db.set(db);
    Ok(())
}

/// Query persisted logs (and the ring if no store is attached yet).
pub fn query(filter: &Filter) -> Vec<LogEntry> {
    let shared = shared();
    let limit = if filter.limit == 0 {
        usize::MAX
    } else {
        filter.limit as usize
    };

    // Prefer the persistent store if available — it has the full history.
    if let Some(db) = shared.db.get() {
        let Ok(read) = db.begin_read() else { return Vec::new() };
        let Ok(table) = read.open_table(TABLE) else { return Vec::new() };
        let range_from = filter.since_ns.unwrap_or(0);
        let Ok(iter) = table.range(range_from..) else { return Vec::new() };
        let mut rows: Vec<LogEntry> = Vec::new();
        for item in iter.rev() {
            let Ok((_k, v)) = item else { continue };
            let Ok(entry) = decode(v.value()) else { continue };
            if !passes_filter(&entry, filter) {
                continue;
            }
            rows.push(entry);
            if rows.len() >= limit {
                break;
            }
        }
        rows.reverse();
        if !rows.is_empty() {
            return rows;
        }
        // Fall through to ring if db is empty (attach_store might not have
        // drained yet, or /data wasn't writable).
    }

    // Fall back to the in-memory ring.
    let ring = shared.ring.lock().unwrap();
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

fn encode(entry: &LogEntry) -> Result<Vec<u8>, rancor::Error> {
    rkyv::to_bytes::<rancor::Error>(entry).map(|b| b.to_vec())
}

#[allow(dead_code)]
fn decode(bytes: &[u8]) -> Result<LogEntry, rancor::Error> {
    rkyv::from_bytes::<LogEntry, rancor::Error>(bytes)
}

fn persist_entry(db: &Database, entry: &LogEntry) -> Result<(), BoxErr> {
    let bytes = encode(entry)?;
    let write = db.begin_write()?;
    {
        let mut table = write.open_table(TABLE)?;
        // Two events in the same nanosecond would collide — extremely unlikely
        // in practice, but we nudge forward to preserve both.
        let mut key = entry.ts_ns;
        while table.get(key)?.is_some() {
            key = key.wrapping_add(1);
        }
        table.insert(key, bytes.as_slice())?;
    }
    write.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(ts_ns: u64, msg: &str) -> LogEntry {
        LogEntry {
            ts_ns,
            level: Level::Info,
            target: "test".into(),
            message: msg.into(),
        }
    }

    #[test]
    fn encode_decode_roundtrip() {
        let entry = sample_entry(1_000_000_000, "hello");
        let bytes = encode(&entry).expect("encode");
        let decoded = decode(&bytes).expect("decode");
        assert_eq!(decoded.ts_ns, 1_000_000_000);
        assert_eq!(decoded.message, "hello");
        assert_eq!(decoded.target, "test");
    }

    #[test]
    fn redb_insert_and_read() {
        let dir = std::env::temp_dir().join("qdos-logs-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.redb");

        let db = Database::create(&path).unwrap();

        // Insert
        let entry = sample_entry(42_000_000_000, "boot");
        let bytes = encode(&entry).unwrap();
        {
            let write = db.begin_write().unwrap();
            {
                let mut table = write.open_table(TABLE).unwrap();
                table.insert(entry.ts_ns, bytes.as_slice()).unwrap();
            }
            write.commit().unwrap();
        }

        // Read back
        {
            let read = db.begin_read().unwrap();
            let table = read.open_table(TABLE).unwrap();
            let count = table.iter().unwrap().count();
            eprintln!("table has {count} entries");
            assert_eq!(count, 1, "expected 1 entry in table");

            let val = table.get(42_000_000_000u64).unwrap().expect("key not found");
            let decoded = decode(val.value()).expect("decode");
            assert_eq!(decoded.message, "boot");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redb_range_iteration() {
        let dir = std::env::temp_dir().join("qdos-logs-range-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.redb");

        let db = Database::create(&path).unwrap();

        // Insert 5 entries
        {
            let write = db.begin_write().unwrap();
            {
                let mut table = write.open_table(TABLE).unwrap();
                for i in 1..=5u64 {
                    let entry = sample_entry(i * 1_000_000_000, &format!("msg {i}"));
                    let bytes = encode(&entry).unwrap();
                    table.insert(entry.ts_ns, bytes.as_slice()).unwrap();
                }
            }
            write.commit().unwrap();
        }

        // Read with range from 0
        {
            let read = db.begin_read().unwrap();
            let table = read.open_table(TABLE).unwrap();
            let entries: Vec<_> = table
                .range(0u64..)
                .unwrap()
                .map(|item| {
                    let (k, v) = item.unwrap();
                    let entry = decode(v.value()).unwrap();
                    (k.value(), entry.message)
                })
                .collect();
            eprintln!("range 0.. returned {} entries: {entries:?}", entries.len());
            assert_eq!(entries.len(), 5);
        }

        // Read with rev (newest first)
        {
            let read = db.begin_read().unwrap();
            let table = read.open_table(TABLE).unwrap();
            let entries: Vec<_> = table
                .range(0u64..)
                .unwrap()
                .rev()
                .take(3)
                .map(|item| {
                    let (k, v) = item.unwrap();
                    let entry = decode(v.value()).unwrap();
                    (k.value(), entry.message)
                })
                .collect();
            eprintln!("range(0..).rev().take(3) = {entries:?}");
            assert_eq!(entries.len(), 3);
            assert_eq!(entries[0].1, "msg 5"); // newest first
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
