use std::process::Child;

use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, display};
use tracing::{info, warn};

/// Compositor actor — manages the system UI process lifecycle.
/// Spawns qdos-ui-system on GPU detection. The UI process owns the display
/// and runs forever (boot splash, system shell, embedded Wayland compositor).
#[derive(Actor)]
pub struct Compositor {
    broker: ActorRef<Broker<Envelope>>,
    ui_process: Option<Child>,
}

/// A GPU with a connected display was detected — launch the system UI.
pub struct GpuReady {
    pub card: String,
}

impl Compositor {
    pub fn new(broker: ActorRef<Broker<Envelope>>) -> Self {
        Compositor {
            broker,
            ui_process: None,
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
        if self.ui_process.is_some() {
            return;
        }

        info!("Launching qdos-ui-system");
        match std::process::Command::new("/bin/qdos-ui-system")
            .env("HOME", "/run/qdos")
            .env("XDG_RUNTIME_DIR", "/run/qdos")
            .env("XDG_CACHE_HOME", "/run/qdos/cache")
            .env("MESA_SHADER_CACHE_DIR", "/run/qdos/cache")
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
