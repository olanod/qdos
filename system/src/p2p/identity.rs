use libp2p::identity::Keypair;
use std::path::Path;
use tokio::fs;
use tracing::{debug, info};

const KEY_PATH: &str = "/qdos/p2p_key";

/// Load the Ed25519 keypair from disk, or generate and persist a new one.
pub async fn load_or_create() -> Keypair {
    let path = Path::new(KEY_PATH);
    if let Ok(bytes) = fs::read(path).await {
        if let Ok(kp) = Keypair::ed25519_from_bytes(bytes) {
            debug!("Loaded p2p identity from {KEY_PATH}");
            return kp;
        }
    }

    let kp = Keypair::generate_ed25519();
    let bytes = kp
        .clone()
        .try_into_ed25519()
        .expect("just generated ed25519")
        .secret()
        .as_ref()
        .to_vec();

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).await.ok();
    }
    if let Err(e) = fs::write(path, &bytes).await {
        tracing::warn!("Failed to persist p2p key: {e}");
    } else {
        info!("Generated new p2p identity at {KEY_PATH}");
    }

    kp
}
