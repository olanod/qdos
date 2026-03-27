#[cfg(feature = "compositor")]
mod compositor;
mod paper;
#[cfg(feature = "test-client")]
pub mod test_client;

slint::slint! {
    export component SystemUi inherits Window {
        background: #F5F1EC;
        preferred-width: 1920px;
        preferred-height: 1080px;
        default-font-family: "DejaVu Sans";

        in-out property <image> paper-texture;
        in-out property <image> viewport;
        in-out property <string> status: "starting...";
        in-out property <bool> show-viewport: false;

        // Paper texture / splash (hidden when viewport is active)
        if !show-viewport: Image {
            source: paper-texture;
            width: root.width;
            height: root.height;
            image-fit: cover;
        }

        // Logo (hidden when viewport is active)
        if !show-viewport: Image {
            source: @image-url("../assets/logo.png");
            width: root.height * 0.3;
            height: self.width;
            x: (root.width - self.width) / 2;
            y: (root.height - self.height) / 2;
            image-fit: contain;
            image-rendering: smooth;
        }

        // Main UI viewport — fullscreen, shows client surface
        if show-viewport: Image {
            source: viewport;
            width: root.width;
            height: root.height;
            image-fit: contain;
        }

        // Status text at the bottom (always visible during splash)
        if !show-viewport: Text {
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

/// Launch the main UI as a Wayland client of the embedded compositor.
#[cfg(feature = "compositor")]
fn launch_main_ui(socket: &str) {
    let socket = socket.to_string();
    std::thread::Builder::new()
        .name("main-ui".into())
        .spawn(move || {
            // SAFETY: called from a dedicated thread before any Wayland client init
            unsafe {
                std::env::set_var("WAYLAND_DISPLAY", &socket);
                std::env::set_var("XDG_RUNTIME_DIR", "/run/qdos");
            }

            #[cfg(feature = "test-client")]
            {
                tracing::info!("Starting test client on {socket}");
                test_client::run_test_client();
                return;
            }

            #[cfg(not(feature = "test-client"))]
            {
                use std::process::Command;
                match Command::new("/bin/planet-aipe")
                    .env("WAYLAND_DISPLAY", &socket)
                    .env("XDG_RUNTIME_DIR", "/run/qdos")
                    .spawn()
                {
                    Ok(mut child) => {
                        tracing::info!("Launched planet-aipe (pid {})", child.id());
                        if let Ok(status) = child.wait() {
                            if !status.success() {
                                tracing::warn!("planet-aipe exited: {status}");
                            }
                        }
                    }
                    Err(e) => tracing::warn!("Failed to launch planet-aipe: {e}"),
                }
            }
        })
        .ok();
}

pub fn run() -> Result<(), slint::PlatformError> {
    tracing_subscriber::fmt().init();
    register_fonts();

    let ui = SystemUi::new()?;

    let texture = paper::generate(1920, 1080, 42);
    ui.set_paper_texture(texture);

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
                            Ok(handle) => {
                                tracing::info!("Compositor ready: {}", handle.socket);
                                launch_main_ui(&handle.socket);

                                // Poll frame buffer and update the Slint viewport image.
                                // The timer must be stored to prevent it being dropped.
                                let fb = handle.frame_buffer;
                                let ui_weak = ui.as_weak();
                                let timer = slint::Timer::default();
                                timer.start(
                                    slint::TimerMode::Repeated,
                                    std::time::Duration::from_millis(16), // ~60fps
                                    move || {
                                        let Some(ui) = ui_weak.upgrade() else { return };
                                        let mut fb = fb.lock().unwrap();
                                        if !fb.dirty {
                                            return;
                                        }
                                        fb.dirty = false;

                                        let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(
                                            fb.width, fb.height,
                                        );
                                        buf.make_mut_bytes().copy_from_slice(&fb.pixels);
                                        ui.set_viewport(slint::Image::from_rgba8(buf));

                                        // Wait for a few frames before showing the viewport,
                                        // so the main UI has finished loading assets and is
                                        // actually rendering the globe (not just a blank frame).
                                        if !ui.get_show_viewport() && fb.frame_count >= 5 {
                                            ui.set_show_viewport(true);
                                        }
                                    },
                                );
                                // Leak the timer so it lives forever
                                std::mem::forget(timer);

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
