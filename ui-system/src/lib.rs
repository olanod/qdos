mod paper;

slint::slint! {
    export component Splash inherits Window {
        background: #e8dcc8;
        preferred-width: 1920px;
        preferred-height: 1080px;

        in-out property <image> paper-texture;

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

    splash.run()
}
