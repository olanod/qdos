use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn main() {
    let fmt_layer = tracing_subscriber::fmt::layer();
    let max_level = if cfg!(debug_assertions) {
        tracing::Level::TRACE
    } else {
        tracing::Level::INFO
    };

    tracing_subscriber::registry()
        .with(tracing_subscriber::filter::LevelFilter::from_level(max_level))
        .with(fmt_layer)
        .with(qdos_system::logs::LogLayer)
        .init();

    qdos_system::boot();
}
