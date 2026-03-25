#[cfg(feature = "compositor")]
mod compositor;
mod paper;

slint::slint! {
    export component SystemUi inherits Window {
        background: #e8dcc8;
        preferred-width: 1920px;
        preferred-height: 1080px;
        default-font-family: "DejaVu Sans";

        in-out property <image> paper-texture;
        in-out property <string> status: "starting...";

        // Paper texture fills the entire window
        Image {
            source: paper-texture;
            width: root.width;
            height: root.height;
            image-fit: cover;
        }

        // Logo centered via absolute positioning
        Image {
            source: @image-url("../assets/logo.png");
            width: root.height * 0.3;
            height: self.width;
            x: (root.width - self.width) / 2;
            y: (root.height - self.height) / 2;
            image-fit: contain;
            image-rendering: smooth;
        }

        // Status text at the bottom
        Text {
            text: status;
            font-size: 14px;
            color: #8a7e6e;
            horizontal-alignment: center;
            x: 0;
            y: root.height - 56px;
            width: root.width;
        }
    }
}

/// Embed and register fonts so fontconfig/system fonts are not needed.
fn register_fonts() {
    static DEJAVU_SANS: &[u8] = include_bytes!("../assets/DejaVuSans.ttf");
    slint::fontique_07::shared_collection()
        .register_fonts(DEJAVU_SANS.to_vec().into(), None);
}

/// Launch planet-aipe as a Wayland client of the embedded compositor.
#[cfg(feature = "compositor")]
fn launch_main_ui(socket: &str) {
    use std::process::Command;
    match Command::new("/bin/planet-aipe")
        .env("WAYLAND_DISPLAY", socket)
        .env("XDG_RUNTIME_DIR", "/run/qdos")
        .spawn()
    {
        Ok(mut child) => {
            tracing::info!("Launched planet-aipe (pid {})", child.id());
            // Monitor in background
            std::thread::spawn(move || {
                if let Ok(status) = child.wait() {
                    if !status.success() {
                        tracing::warn!("planet-aipe exited: {status}");
                    }
                }
            });
        }
        Err(e) => tracing::warn!("Failed to launch planet-aipe: {e}"),
    }
}

pub fn run() -> Result<(), slint::PlatformError> {
    tracing_subscriber::fmt().init();
    register_fonts();

    let ui = SystemUi::new()?;

    let texture = paper::generate(1920, 1080, 42);
    ui.set_paper_texture(texture);

    // Start the embedded Wayland compositor in the background (linuxkms builds only).
    // When ready, launch planet-aipe as a Wayland client.
    #[cfg(feature = "compositor")]
    {
        let ui_handle = ui.as_weak();
        std::thread::Builder::new()
            .name("compositor-init".into())
            .spawn(move || {
                let (width, height) = (1280, 800);
                let result = compositor::start(width, height);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_handle.upgrade() {
                        match result {
                            Ok(socket) => {
                                tracing::info!("Compositor ready: {socket}");
                                launch_main_ui(&socket);
                                ui.set_status("ready".into());
                            }
                            Err(e) => {
                                tracing::warn!("Compositor failed: {e}");
                                ui.set_status(format!("compositor error: {e}").into());
                            }
                        }
                    }
                });
            })
            .ok();
    }

    ui.run()
}
