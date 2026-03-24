mod handlers;
mod input;
mod state;

use tracing::info;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt().init();
    info!("qdos-compositor starting");

    state::run()?;

    info!("qdos-compositor exited");
    Ok(())
}
