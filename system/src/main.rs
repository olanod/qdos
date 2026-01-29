#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("set tracing subscriber");

    qdos_system::boot().await;
}
