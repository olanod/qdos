pub(crate) mod drm;

use std::process::Child;

use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, display};
use tokio::io;
use tracing::{info, warn};

/// Compositor actor — manages display lifecycle:
/// 1. Paints a solid boot splash via dumb buffer modesetting
/// 2. Spawns qdos-ui-system (Slint linuxkms) for the boot UI
/// 3. On LaunchCompositor: kills boot UI, spawns qdos-compositor (smithay Wayland)
/// 4. Publishes CompositorReady so the system can launch Wayland clients
#[derive(Actor)]
pub struct Compositor {
    broker: ActorRef<Broker<Envelope>>,
    drm: Option<drm::DrmCard>,
    ui_process: Option<Child>,
    compositor_process: Option<Child>,
}

pub struct StartModeset {
    pub card: String,
}

/// Transition from boot splash to the Wayland compositor.
pub struct LaunchCompositor;

impl Compositor {
    pub fn new(broker: ActorRef<Broker<Envelope>>) -> Self {
        Compositor {
            broker,
            drm: None,
            ui_process: None,
            compositor_process: None,
        }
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

const WAYLAND_SOCKET: &str = "/run/qdos/wayland-0";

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

                // Launch the system UI (Slint with linuxkms backend).
                // Slint auto-discovers /dev/dri/card* devices.
                match std::process::Command::new("qdos-ui-system").spawn() {
                    Ok(child) => {
                        info!("Launched qdos-ui-system (pid {})", child.id());
                        self.ui_process = Some(child);
                    }
                    Err(e) => warn!("Failed to launch qdos-ui-system: {e}"),
                }
            }
            Ok(Err(e)) => warn!("Compositor: modesetting failed: {e}"),
            Err(e) => warn!("Compositor: task panicked: {e}"),
        }
    }
}

impl Message<LaunchCompositor> for Compositor {
    type Reply = ();

    async fn handle(&mut self, _msg: LaunchCompositor, _ctx: &mut Context<Self, Self::Reply>) {
        if self.compositor_process.is_some() {
            return; // already running
        }

        // Stop the boot splash UI
        if let Some(mut child) = self.ui_process.take() {
            info!("Stopping qdos-ui-system (pid {})", child.id());
            let _ = child.kill();
            let _ = child.wait();
        }

        // Spawn the Wayland compositor
        info!("Launching qdos-compositor");
        match std::process::Command::new("qdos-compositor").spawn() {
            Ok(child) => {
                info!("Launched qdos-compositor (pid {})", child.id());
                self.compositor_process = Some(child);
            }
            Err(e) => {
                warn!("Failed to launch qdos-compositor: {e}");
                return;
            }
        }

        // Wait for the Wayland socket to appear
        let socket_ready = tokio::task::spawn_blocking(|| {
            for _ in 0..50 {
                if std::path::Path::new(WAYLAND_SOCKET).exists() {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            false
        })
        .await;

        match socket_ready {
            Ok(true) => {
                info!("Wayland socket ready: {WAYLAND_SOCKET}");
                let _ = self
                    .broker
                    .tell(self.publish(
                        "display/compositor_ready",
                        display::Event::CompositorReady {
                            socket: WAYLAND_SOCKET.to_string(),
                        },
                    ))
                    .await;
            }
            _ => warn!("Wayland socket did not appear at {WAYLAND_SOCKET}"),
        }
    }
}
