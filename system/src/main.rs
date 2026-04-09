use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn main() {
    // Single layer on the registry — CaptureLayer handles everything:
    // ring buffer (all levels, always) + serial output (runtime-filtered).
    // No LevelFilter: all events reach the layer, filtering is internal.
    tracing_subscriber::registry()
        .with(qdos_system::logs::CaptureLayer)
        .init();

    qdos_system::boot();
}
