use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn main() {
    // Single filtered layer: CaptureLayer + DynamicLevelFilter.
    // The filter rejects events below both ring and serial thresholds
    // BEFORE on_event is called, avoiding dispatch overhead from high-
    // frequency TRACE events. Both levels are runtime-switchable via
    // set_ring_level / set_serial_level.
    tracing_subscriber::registry()
        .with(
            qdos_system::logs::CaptureLayer
                .with_filter(qdos_system::logs::DynamicLevelFilter),
        )
        .init();
    qdos_system::logs::set_serial_level_from_env();

    qdos_system::boot();
}
