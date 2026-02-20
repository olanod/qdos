#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("set tracing subscriber");

    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map(|l| l.to_string()).unwrap_or_default();
        let payload = info
            .payload()
            .downcast_ref::<&dyn std::fmt::Display>()
            .map(|p| p.to_string())
            .unwrap_or_else(|| "🫠".into());
        tracing::error!("\x1b[1mPANIC!!\x1b[0m\n{payload}\n└─ at {location}");
        if let Err(err) = rustix::system::reboot(rustix::system::RebootCommand::Halt) {
            tracing::error!("{err}");
        }
    }));

    let sys = qdos_system::boot().await;
    sys.wait_for_shutdown().await;
    if let Err(err) = rustix::system::reboot(rustix::system::RebootCommand::PowerOff) {
        tracing::error!("{err}");
    }
}
