use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn main() {
    let max_level = if cfg!(debug_assertions) {
        tracing::Level::TRACE
    } else {
        tracing::Level::INFO
    };

    // Two layers only: LevelFilter + CaptureLayer. A third layer (even empty)
    // causes OOM under eyra's allocator due to per-event Layered overhead.
    // CaptureLayer handles both ring capture and serial output, replacing the
    // separate fmt layer.
    tracing_subscriber::registry()
        .with(tracing_subscriber::filter::LevelFilter::from_level(max_level))
        .with(qdos_system::logs::CaptureLayer)
        .init();

    qdos_system::boot();
}
