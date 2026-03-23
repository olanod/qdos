use std::io;
use std::os::unix::io::BorrowedFd;

use drm::control::{self, connector, crtc, Mode};
use drm::Device as DrmDevice;
use drm::control::Device as CtrlDevice;
use drm_fourcc::DrmFourcc;
use tracing::{debug, info};

/// Thin wrapper around a DRM device file descriptor.
pub struct DrmCard(std::fs::File);

impl DrmDevice for DrmCard {}
impl CtrlDevice for DrmCard {}

impl std::os::unix::io::AsFd for DrmCard {
    fn as_fd(&self) -> BorrowedFd<'_> {
        std::os::unix::io::AsFd::as_fd(&self.0)
    }
}

/// Output pipeline resolved from DRM resources.
pub struct Output {
    pub connector: connector::Handle,
    pub crtc: crtc::Handle,
    pub mode: Mode,
    pub connector_name: String,
    pub mode_name: String,
}

impl DrmCard {
    /// Open a DRM card device (e.g. "card0" → "/dev/dri/card0").
    pub fn open(card: &str) -> io::Result<Self> {
        use std::fs::OpenOptions;
        let path = format!("/dev/dri/{card}");
        let file = OpenOptions::new().read(true).write(true).open(&path)?;
        let card = DrmCard(file);

        // As PID1 we get master automatically on open, but acquire explicitly to be safe.
        card.acquire_master_lock()?;

        Ok(card)
    }

    /// Release DRM master so another process can acquire it.
    pub fn release_master(&self) {
        let _ = self.release_master_lock();
    }

    /// Find the first connected output with a valid CRTC pipeline.
    pub fn find_connected_output(&self) -> io::Result<Output> {
        let resources = self
            .resource_handles()
            .map_err(io::Error::other)?;

        for &conn_handle in resources.connectors() {
            let conn = self
                .get_connector(conn_handle, false)
                .map_err(io::Error::other)?;

            if conn.state() != connector::State::Connected {
                continue;
            }

            let modes = conn.modes();
            if modes.is_empty() {
                continue;
            }
            let mode = modes[0]; // preferred mode is first

            let crtc = self.find_crtc_for_connector(&resources, &conn)?;
            let connector_name = format!("{:?}-{}", conn.interface(), conn.interface_id());

            info!(
                "Found output: {connector_name} mode {}",
                mode.name().to_string_lossy()
            );

            return Ok(Output {
                connector: conn_handle,
                crtc,
                mode,
                connector_name,
                mode_name: mode.name().to_string_lossy().into_owned(),
            });
        }

        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no connected output found",
        ))
    }

    /// Create a dumb buffer, fill it with a solid color, and set the CRTC.
    pub fn modeset_solid_color(&self, output: &Output, color: u32) -> io::Result<()> {
        let (w, h) = (output.mode.size().0 as u32, output.mode.size().1 as u32);

        debug!("Creating {w}x{h} dumb buffer");
        let mut db = self
            .create_dumb_buffer((w, h), DrmFourcc::Xrgb8888, 32)
            .map_err(io::Error::other)?;

        // Map and fill with solid color
        {
            let mut mapping = self
                .map_dumb_buffer(&mut db)
                .map_err(io::Error::other)?;
            let pixels = w as usize * h as usize;
            let bytes = color.to_ne_bytes();
            for i in 0..pixels {
                let off = i * 4;
                mapping.as_mut()[off..off + 4].copy_from_slice(&bytes);
            }
        }

        let fb = self
            .add_framebuffer(&db, 24, 32)
            .map_err(io::Error::other)?;

        self.set_crtc(
            output.crtc,
            Some(fb),
            (0, 0),
            &[output.connector],
            Some(output.mode),
        )
        .map_err(io::Error::other)?;

        info!(
            "Modesetting done: {} @ {}",
            output.connector_name, output.mode_name
        );
        Ok(())
    }

    fn find_crtc_for_connector(
        &self,
        resources: &control::ResourceHandles,
        conn: &connector::Info,
    ) -> io::Result<crtc::Handle> {
        // Try current encoder first
        if let Some(enc_handle) = conn.current_encoder() {
            if let Ok(enc) = self.get_encoder(enc_handle) {
                if let Some(crtc) = enc.crtc() {
                    return Ok(crtc);
                }
            }
        }

        // Fall back: iterate possible encoders, use filter_crtcs to match bitmask
        for &enc_handle in conn.encoders() {
            let enc = self
                .get_encoder(enc_handle)
                .map_err(io::Error::other)?;

            let compatible = resources.filter_crtcs(enc.possible_crtcs());
            if let Some(&crtc_handle) = compatible.first() {
                return Ok(crtc_handle);
            }
        }

        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no CRTC found for connector",
        ))
    }
}
