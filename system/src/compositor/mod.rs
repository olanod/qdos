use std::process::Child;

use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, display};
use tracing::{info, warn};

/// Compositor actor — manages display lifecycle:
/// 1. On GPU detection: spawns qdos-ui-system (Slint linuxkms) for boot/system UI
/// 2. On LaunchCompositor: kills system UI, spawns qdos-compositor (smithay Wayland)
/// 3. Publishes CompositorReady so the system can launch Wayland clients
#[derive(Actor)]
pub struct Compositor {
    broker: ActorRef<Broker<Envelope>>,
    ui_process: Option<Child>,
    compositor_process: Option<Child>,
}

/// A GPU with a connected display was detected — launch the system UI.
pub struct GpuReady {
    pub card: String,
}

/// Transition from system UI to the Wayland compositor.
pub struct LaunchCompositor;

const WAYLAND_SOCKET: &str = "/run/qdos/wayland-0";

impl Compositor {
    pub fn new(broker: ActorRef<Broker<Envelope>>) -> Self {
        Compositor {
            broker,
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

impl Message<GpuReady> for Compositor {
    type Reply = ();

    async fn handle(&mut self, _msg: GpuReady, _ctx: &mut Context<Self, Self::Reply>) {
        if self.ui_process.is_some() || self.compositor_process.is_some() {
            return; // already running something
        }

        info!("Launching qdos-ui-system");
        match std::process::Command::new("/bin/qdos-ui-system")
            .env("XDG_RUNTIME_DIR", "/run/qdos")
            .env("FONTCONFIG_CACHE", "/run/qdos/fontconfig")
            .spawn()
        {
            Ok(child) => {
                info!("Launched qdos-ui-system (pid {})", child.id());
                self.ui_process = Some(child);
            }
            Err(e) => warn!("Failed to launch qdos-ui-system: {e}"),
        }
    }
}

impl Message<LaunchCompositor> for Compositor {
    type Reply = ();

    async fn handle(&mut self, _msg: LaunchCompositor, _ctx: &mut Context<Self, Self::Reply>) {
        if self.compositor_process.is_some() {
            return; // already running
        }

        // Stop the system UI
        if let Some(mut child) = self.ui_process.take() {
            info!("Stopping qdos-ui-system (pid {})", child.id());
            let _ = child.kill();
            let _ = child.wait();
        }

        // Spawn the Wayland compositor
        info!("Launching qdos-compositor");
        match std::process::Command::new("/bin/qdos-compositor")
            .env("XDG_RUNTIME_DIR", "/run/qdos")
            .spawn()
        {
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
