use std::fmt::Display;

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("set tracing subscriber");

    std::panic::set_hook(Box::new(|info| {
        // let msg = info.payload_as_str().unwrap_or("");
        let location = info.location().unwrap();
        tracing::error!(
            "PANIC!!\n{}\n└─ at {location}",
            info.payload().downcast_ref::<&dyn Display>().unwrap()
        );
        if let Err(err) = rustix::system::reboot(rustix::system::RebootCommand::Halt) {
            tracing::error!("{err}");
        }
    }));

    qdos_system::boot().await;
}
