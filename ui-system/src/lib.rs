mod paper;

slint::slint! {
    export component Splash inherits Window {
        background: #e8dcc8;
        preferred-width: 1920px;
        preferred-height: 1080px;

        in-out property <image> paper-texture;
        in-out property <image> logo;

        // Paper texture fills the entire window
        Image {
            source: paper-texture;
            width: root.width;
            height: root.height;
            image-fit: cover;
        }

        // Logo centered via absolute positioning
        Image {
            source: logo;
            width: root.height * 0.45;
            height: self.width;
            x: (root.width - self.width) / 2;
            y: (root.height - self.height) / 2;
            image-fit: contain;
            image-rendering: smooth;
        }

        // Status text at the bottom
        Text {
            text: "starting...";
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
    let splash = Splash::new()?;

    let texture = paper::generate(1920, 1080, 42);
    splash.set_paper_texture(texture);

    let logo = slint::Image::load_from_path(std::path::Path::new(
        concat!(env!("CARGO_MANIFEST_DIR"), "/assets/logo.png"),
    ))
    .expect("failed to load logo");
    splash.set_logo(logo);

    splash.run()
}
