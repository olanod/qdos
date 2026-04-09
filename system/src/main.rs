use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn main() {
    let fmt_layer = tracing_subscriber::fmt::layer();
    let max_level = if cfg!(debug_assertions) {
        tracing::Level::TRACE
    } else {
        tracing::Level::INFO
    };

    // NOTE: a third tracing Layer causes OOM (~100MB/s growth) due to
    // per-event overhead in tracing-subscriber's Layered wrapper combined
    // with eyra's allocator. Log capture is done via logs::push() from
    // explicit call sites instead.
    tracing_subscriber::registry()
        .with(tracing_subscriber::filter::LevelFilter::from_level(max_level))
        .with(fmt_layer)
        .init();

    qdos_system::boot();
}
