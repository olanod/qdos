//! The display, through the lease the system gave: the mode its first connected
//! connector prefers, on a CRTC and its primary plane, with two buffers of that mode
//! that the GPU draws into in turn. Each frame is shown by an atomic commit that
//! waits for the GPU's sync file, at most one a vblank.
//!
//! The buffers are the display's own, dumb buffers, imported by the GPU: a display
//! may scan out only memory it allocated, contiguous for one without an IOMMU (the
//! A733's DE33 under sun4i-drm), and Mesa's own display path does the same.

use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};

use rusty_drm::{Change, Connector, Dumb, ModeInfo, Property};

use crate::{
    Result, failed,
    gpu::{Gpu, ROW_PIXELS, Target},
    scene::Scene,
};

/// The `type` of a primary plane.
const PRIMARY: u64 = 1;

/// What a lease has to show on.
pub enum Found {
    Display(Box<Display>),
    /// No connector is connected.
    Nothing,
    /// One is, but no CRTC and primary plane of the lease shows its mode: why.
    Refused(String),
}

/// A display being shown.
pub struct Display {
    /// Its card's name, and the lease of it.
    pub card: String,
    lease: OwnedFd,
    /// The name of the connector shown on, such as `DP-1`.
    pub connector: String,
    /// The primary plane, and its `FB_ID` and `IN_FENCE_FD`.
    plane: u32,
    fb_id: u32,
    in_fence: u32,
    buffers: [Buffer; 2],
    /// The buffer drawn next: the other is shown, or about to be.
    next: usize,
    /// What the first commit sets besides the frame: the mode.
    modeset: Option<Vec<Change>>,
    pub mode: ModeInfo,
}

/// A buffer of the mode: a framebuffer of the display and a target of the GPU.
struct Buffer {
    fb: u32,
    target: Target,
}

impl Display {
    /// The display of `lease`, of card `card`, in the mode its first connected
    /// connector prefers, set with its first frame. A mode that no CRTC and primary
    /// plane shows, as a test commit says, leaves nothing allocated.
    pub fn find(card: &str, lease: &OwnedFd, gpu: &Gpu) -> Result<Found> {
        let lease = lease.try_clone().map_err(failed("copying the lease"))?;
        rusty_drm::enable_atomic(&lease).map_err(failed("turning the atomic API on"))?;
        let resources = rusty_drm::resources(&lease).map_err(failed("listing the lease's CRTCs and connectors"))?;
        let connectors = resources.connectors.iter().map(|&id| Ok((id, rusty_drm::connector(&lease, id)?)));
        let connectors = connectors.collect::<std::io::Result<Vec<_>>>().map_err(failed("probing the connectors"))?;
        let Some((connector, name, mode)) = preferred(&connectors) else { return Ok(Found::Nothing) };
        let (width, height) = (u32::from(mode.hdisplay), u32::from(mode.vdisplay));
        let (dumb, fb) = framebuffer(&lease, width, height)?;
        let blob = rusty_drm::mode_blob(&lease, &mode).map_err(failed("making the mode's blob"))?;
        let properties = |id| rusty_drm::properties(&lease, id).map_err(failed("listing properties"));
        let at_connector = properties(connector)?;
        let planes = rusty_drm::planes(&lease).map_err(failed("listing the lease's planes"))?;
        // The first CRTC whose primary plane shows the mode, as a test commit says.
        let mut refused = None;
        for (index, &crtc) in resources.crtcs.iter().enumerate() {
            let at_crtc = properties(crtc)?;
            let bit = u32::try_from(index).ok().and_then(|index| 1u32.checked_shl(index)).unwrap_or(0);
            for &plane in &planes {
                let crtcs = rusty_drm::plane_crtcs(&lease, plane).map_err(failed("asking a plane's CRTCs"))?;
                let at_plane = properties(plane)?;
                if crtcs & bit == 0 || find(&at_plane, "type")?.value != PRIMARY {
                    continue;
                }
                let modeset = vec![
                    set(connector, &at_connector, "CRTC_ID", crtc.into())?,
                    set(crtc, &at_crtc, "MODE_ID", blob.into())?,
                    set(crtc, &at_crtc, "ACTIVE", 1)?,
                    set(plane, &at_plane, "CRTC_ID", crtc.into())?,
                    set(plane, &at_plane, "SRC_X", 0)?,
                    set(plane, &at_plane, "SRC_Y", 0)?,
                    // In 16.16 fixed point.
                    set(plane, &at_plane, "SRC_W", u64::from(width) << 16)?,
                    set(plane, &at_plane, "SRC_H", u64::from(height) << 16)?,
                    set(plane, &at_plane, "CRTC_X", 0)?,
                    set(plane, &at_plane, "CRTC_Y", 0)?,
                    set(plane, &at_plane, "CRTC_W", width.into())?,
                    set(plane, &at_plane, "CRTC_H", height.into())?,
                ];
                let first = set(plane, &at_plane, "FB_ID", fb.into())?;
                let tested = [&modeset[..], &[first]].concat();
                if let Err(e) = rusty_drm::commit(&lease, rusty_drm::TEST_ONLY | rusty_drm::ALLOW_MODESET, &tested) {
                    refused = Some(e);
                    continue;
                }
                let in_fence = find(&at_plane, "IN_FENCE_FD")?.id;
                let shown = buffer(&lease, gpu, width, height, dumb, fb)?;
                let (dumb, fb) = framebuffer(&lease, width, height)?;
                let buffers = [shown, buffer(&lease, gpu, width, height, dumb, fb)?];
                let display = Display {
                    card: card.to_owned(),
                    lease,
                    connector: name,
                    plane,
                    fb_id: first.property,
                    in_fence,
                    buffers,
                    next: 0,
                    modeset: Some(modeset),
                    mode,
                };
                return Ok(Found::Display(Box::new(display)));
            }
        }
        rusty_drm::remove_fb(&lease, fb).map_err(failed("removing a framebuffer"))?;
        rusty_drm::destroy_dumb(&lease, dumb).map_err(failed("freeing a display buffer"))?;
        rusty_drm::destroy_blob(&lease, blob).map_err(failed("freeing the mode's blob"))?;
        let why = refused.map(|e| format!(": {e}")).unwrap_or_default();
        Ok(Found::Refused(format!("no CRTC and primary plane of the lease shows {mode}{why}")))
    }

    /// Draws `scene` into the buffer not shown and commits it, to be shown at the
    /// vblank after the GPU drew it; the lease reads a page-flip event then. The
    /// first commit sets the mode too.
    pub fn show(&mut self, gpu: &Gpu, scene: &Scene) -> Result<()> {
        let Buffer { fb, target } = &mut self.buffers[self.next];
        let drawn = gpu.draw(target, scene)?;
        let mut flags = rusty_drm::NONBLOCK | rusty_drm::PAGE_FLIP_EVENT;
        if self.modeset.is_some() {
            flags |= rusty_drm::ALLOW_MODESET;
        }
        let mut changes = self.modeset.take().unwrap_or_default();
        changes.push(Change { object: self.plane, property: self.fb_id, value: (*fb).into() });
        // The kernel holds the sync file from the commit on.
        if let Some(drawn) = &drawn {
            changes.push(Change { object: self.plane, property: self.in_fence, value: drawn.as_raw_fd() as u64 });
        }
        rusty_drm::commit(&self.lease, flags, &changes).map_err(failed("showing a frame"))?;
        self.next ^= 1;
        Ok(())
    }
}

impl AsFd for Display {
    /// The lease, which is readable once a frame is shown.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.lease.as_fd()
    }
}

/// A dumb buffer of `lease`, `width` by `height` pixels, and its framebuffer.
fn framebuffer(lease: &OwnedFd, width: u32, height: u32) -> Result<(Dumb, u32)> {
    let dumb = rusty_drm::create_dumb(lease, width.next_multiple_of(ROW_PIXELS), height)
        .map_err(failed("allocating a display buffer"))?;
    let fb = rusty_drm::add_fb(lease, width, height, &dumb).map_err(failed("making a framebuffer"))?;
    Ok((dumb, fb))
}

/// The dumb buffer `dumb` of `lease`, `width` by `height` pixels, and its
/// framebuffer `fb`, as a buffer `gpu` draws into through its dma-buf.
fn buffer(lease: &OwnedFd, gpu: &Gpu, width: u32, height: u32, dumb: Dumb, fb: u32) -> Result<Buffer> {
    let dmabuf = rusty_drm::export(lease, dumb.handle).map_err(failed("exporting a display buffer"))?;
    Ok(Buffer { fb, target: gpu.target(dmabuf, dumb.size, width, height, dumb.pitch)? })
}

/// The first of `connectors` that is connected and has a mode, by its id and name,
/// with its preferred mode.
fn preferred(connectors: &[(u32, Connector)]) -> Option<(u32, String, ModeInfo)> {
    connectors.iter().find_map(|(id, connector)| {
        let mode = *connector.modes.first().filter(|_| connector.connected())?;
        Some((*id, connector.name(), mode))
    })
}

/// The property `name` among `properties`.
fn find<'a>(properties: &'a [Property], name: &str) -> Result<&'a Property> {
    properties
        .iter()
        .find(|property| property.name == name)
        .ok_or_else(|| format!("the display lacks the property {name}").into())
}

/// The change of `object`'s property `name`, one of its `properties`, to `value`.
fn set(object: u32, properties: &[Property], name: &str, value: u64) -> Result<Change> {
    Ok(Change { object, property: find(properties, name)?.id, value })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first connector that is connected and has a mode, with its first mode.
    #[test]
    fn the_first_connected_connector_with_a_mode_is_shown() {
        let connector = |connected, widths: &[u16]| {
            let modes = widths.iter().map(|&width| {
                let mut mode = ModeInfo::default();
                mode.hdisplay = width;
                mode
            });
            Connector { kind: 10, kind_id: 1, connection: if connected { 1 } else { 2 }, modes: modes.collect() }
        };
        let shown = |connectors: &[(u32, Connector)]| preferred(connectors).map(|(id, _, mode)| (id, mode.hdisplay));
        assert_eq!(shown(&[]), None);
        assert_eq!(shown(&[(1, connector(false, &[800])), (2, connector(true, &[]))]), None);
        let three = [(1, connector(false, &[800])), (2, connector(true, &[1920, 800])), (3, connector(true, &[800]))];
        assert_eq!(shown(&three), Some((2, 1920)));
        assert_eq!(preferred(&three).map(|(_, name, _)| name).as_deref(), Some("DP-1"));
        assert_eq!(shown(&[(4, connector(true, &[800]))]), Some((4, 800)));
    }

    #[test]
    fn a_change_names_the_property_by_its_id() {
        let property = |id, name: &str, value| Property { id, name: name.into(), value };
        let properties = [property(7, "FB_ID", 0), property(9, "type", PRIMARY)];
        assert_eq!(set(31, &properties, "FB_ID", 40).unwrap(), Change { object: 31, property: 7, value: 40 });
        assert_eq!(find(&properties, "type").unwrap().value, PRIMARY);
        let missing = set(31, &properties, "IN_FENCE_FD", 3).unwrap_err().to_string();
        assert_eq!(missing, "the display lacks the property IN_FENCE_FD");
    }
}
