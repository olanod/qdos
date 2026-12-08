use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn main() {
    // One filtered layer: the filter rejects the events below both the console's
    // and the failure log's levels before they are dispatched.
    tracing_subscriber::registry()
        .with(
            qdos_system::logs::CaptureLayer
                .with_filter(qdos_system::logs::DynamicLevelFilter),
        )
        .init();
    qdos_system::logs::set_serial_level_from_env();

    qdos_system::boot();
}
