#[cfg(feature = "compositor")]
mod compositor;
mod paper;

slint::slint! {
    export component SystemUi inherits Window {
        background: #e8dcc8;
        preferred-width: 1920px;
        preferred-height: 1080px;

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

pub fn run() -> Result<(), slint::PlatformError> {
    tracing_subscriber::fmt().init();

    let ui = SystemUi::new()?;

    let texture = paper::generate(1920, 1080, 42);
    ui.set_paper_texture(texture);

    // Start the embedded Wayland compositor after the first frame renders
    #[cfg(feature = "compositor")]
    {
        let ui_handle = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(100), move || {
            eprintln!("Starting embedded compositor...");
            let (width, height) = (1280, 800);
            match compositor::start(width, height) {
                Ok(socket) => {
                    eprintln!("Wayland compositor started: {socket}");
                    if let Some(ui) = ui_handle.upgrade() {
                        ui.set_status("ready".into());
                    }
                }
                Err(e) => {
                    eprintln!("Compositor failed: {e}");
                    if let Some(ui) = ui_handle.upgrade() {
                        ui.set_status(format!("compositor error: {e}").into());
                    }
                }
            }
        });
    }

    ui.run()
}
