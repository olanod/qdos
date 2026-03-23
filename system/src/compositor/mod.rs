pub(crate) mod drm;

use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, display};
use tokio::io;
use tracing::{info, warn};

/// Compositor actor — owns the DRM master fd and performs modesetting.
/// Paints a solid boot splash color, then spawns qdos-ui-system which
/// takes over the display via Slint's linuxkms backend.
#[derive(Actor)]
pub struct Compositor {
    broker: ActorRef<Broker<Envelope>>,
    drm: Option<drm::DrmCard>,
}

pub struct StartModeset {
    pub card: String,
}

impl Compositor {
    pub fn new(broker: ActorRef<Broker<Envelope>>) -> Self {
        Compositor { broker, drm: None }
    }

    fn publish(&self, topic: &str, event: display::Event) -> Publish<Envelope> {
        Publish {
            topic: topic.into(),
            message: Envelope::new(topic, display::Msg::Event(event)),
        }
    }
}

/// Solid "qdos blue" — the boot splash color.
const BOOT_COLOR: u32 = 0x00336699;

impl Message<StartModeset> for Compositor {
    type Reply = ();

    async fn handle(&mut self, msg: StartModeset, _ctx: &mut Context<Self, Self::Reply>) {
        if self.drm.is_some() {
            return; // already modesetting
        }

        let card_name = msg.card.clone();
        info!("Compositor: modesetting {card_name}");

        let result = tokio::task::spawn_blocking(move || {
            let card = drm::DrmCard::open(&card_name)?;
            let output = card.find_connected_output()?;
            let connector_name = output.connector_name.clone();
            let mode_name = output.mode_name.clone();
            card.modeset_solid_color(&output, BOOT_COLOR)?;
            Ok::<_, io::Error>((card, connector_name, mode_name))
        })
        .await;

        match result {
            Ok(Ok((card, connector, mode))) => {
                // Release DRM master so qdos-ui-system can acquire it
                card.release_master();
                self.drm = Some(card);
                let _ = self
                    .broker
                    .tell(self.publish(
                        "display/modesetting",
                        display::Event::Modesetting {
                            card: msg.card.clone(),
                            connector,
                            mode,
                        },
                    ))
                    .await;

                // Launch the system UI (Slint with linuxkms backend)
                let dev_path = format!("/dev/dri/{}", msg.card);
                match std::process::Command::new("qdos-ui-system")
                    .env("SLINT_KMS_DEVICE", &dev_path)
                    .spawn()
                {
                    Ok(child) => info!("Launched qdos-ui-system (pid {})", child.id()),
                    Err(e) => warn!("Failed to launch qdos-ui-system: {e}"),
                }
            }
            Ok(Err(e)) => warn!("Compositor: modesetting failed: {e}"),
            Err(e) => warn!("Compositor: task panicked: {e}"),
        }
    }
}
