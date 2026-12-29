//! The display, through the lease the system gave: on its first connected
//! connector, in its mode of the size asked, if it has one a CRTC shows, or else in
//! the one it prefers; on a CRTC and its primary plane, with two buffers of that
//! mode that the GPU draws into in turn. Each frame is shown by an atomic commit that
//! waits for the GPU's sync file, at most one a vblank.
//!
//! A world behind the panels has a plane of its own (`Apart`), if the display has two and
//! scales: the frame is then on the other, over it.
//!
//! The buffers are the display's own, dumb buffers, imported by the GPU: a display
//! may scan out only memory it allocated, contiguous for one without an IOMMU (the
//! A733's DE33 under sun4i-drm), and Mesa's own display path does the same.

use std::{
    io::ErrorKind,
    iter,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    sync::Arc,
    time::Duration,
};

use rustix::{
    event::{PollFd, PollFlags, poll},
    time::Timespec,
};
use rusty_drm::{Change, Connector, Dumb, Format, ModeInfo, Property};

use crate::{
    Result, failed,
    gpu::{Frame, Gpu, ROW_PIXELS, Target, World},
    scene::Scene,
};

/// The `type` of an overlay plane, and of a primary one.
const OVERLAY: u64 = 0;
const PRIMARY: u64 = 1;
/// The `pixel blend mode` of a plane whose colours are multiplied by their alpha, and the `alpha`
/// of one that adds none of its own, as the kernel's `drm_blend.h` has them.
const PREMULTIPLIED: u64 = 0;
const OPAQUE: u64 = 0xffff;
/// A display buffer is of a multiple of so many rows: with rows of a multiple of 256 bytes
/// (`ROW_PIXELS`) it is then of whole pages, all of which the GPU needs. A mode of 1080 rows
/// is so by itself; the world's buffer, of half as many, is not.
const ROWS: u32 = 16;
/// The flags of a commit that tests a mode set, and does nothing.
const TEST: u32 = rusty_drm::TEST_ONLY | rusty_drm::ALLOW_MODESET;
/// What failed as a framebuffer is removed.
const REMOVING: &str = "removing a framebuffer";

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
    /// The CRTC, by its id and by its bit in what a plane says of its CRTCs; and its primary
    /// plane.
    crtc: (u32, u32),
    primary: Plane,
    buffers: [Buffer; 2],
    /// The buffer drawn next: the other is shown, or about to be.
    next: usize,
    /// The frame committed last, unless the GPU had drawn it by then.
    committed: Option<Frame>,
    /// How it shows a world: not asked until there is one to show, and then none if it can't.
    apart: Option<Option<Apart>>,
    /// What a commit before the first sets: the CRTC off.
    off: Change,
    /// What the first commit sets besides the frame: the mode, which is a blob.
    modeset: Option<Vec<Change>>,
    pub mode: ModeInfo,
    /// What the display says of itself, if it does.
    pub edid: Vec<u8>,
    blob: u32,
    /// The sizes of the connector's modes, but those no CRTC showed.
    offered: Vec<[u32; 2]>,
}

/// A buffer of the mode: a framebuffer of the display and a target of the GPU.
struct Buffer {
    dumb: Dumb,
    fb: u32,
    target: Target,
}

/// A plane, and its `FB_ID` and `IN_FENCE_FD`.
struct Plane {
    id: u32,
    fb_id: u32,
    in_fence: u32,
}

impl Plane {
    fn new(id: u32, properties: &[Property]) -> Result<Plane> {
        Ok(Plane { id, fb_id: find(properties, "FB_ID")?.id, in_fence: find(properties, "IN_FENCE_FD")?.id })
    }

    /// The changes that show the framebuffer `fb` on it once `frame`, if any, is drawn.
    fn shows(&self, fb: u32, frame: Option<&Frame>) -> impl Iterator<Item = Change> {
        let object = self.id;
        // The kernel holds the sync file from the commit on.
        let fence = frame.map(|frame| (self.in_fence, frame.as_fd().as_raw_fd() as u64));
        let changes = iter::once((self.fb_id, fb.into())).chain(fence);
        changes.map(move |(property, value)| Change { object, property, value })
    }
}

/// A world apart from the panels: on the primary plane, drawn at half the width and height, a
/// quarter of the work, and scaled up by the display; and the frame over it, on an overlay
/// plane, blended by its alpha, which its colours are multiplied by, as planes take them. The
/// planes stay parted, with the background alone where there is no world: as the primary one goes
/// back to its whole size, the A733's display reads past the end of the smaller buffer.
struct Apart {
    /// For each of the display's buffers, that one with its alpha, and the one that the world of
    /// its frame is drawn on, which its target has as a canvas: framebuffers.
    with_alpha: [u32; 2],
    behind: [(Dumb, u32); 2],
    overlay: Plane,
    /// What parts the planes, until a commit did.
    parting: Vec<Change>,
}

impl Apart {
    /// How a display of `lease` shows a world, on `primary` and an overlay plane of the CRTC, in
    /// a mode of `size`. Fails if it can't, as a test commit says; what the `buffers` then have for it is the
    /// caller's to free.
    fn new(
        lease: &OwnedFd,
        gpu: &Gpu,
        (crtc, bit): (u32, u32),
        primary: &Plane,
        buffers: &mut [Buffer; 2],
        size: [u32; 2],
    ) -> Result<Apart> {
        let properties = |id| rusty_drm::properties(lease, id).map_err(failed("listing properties"));
        let mut overlay = None;
        for plane in rusty_drm::planes(lease).map_err(failed("listing the lease's planes"))? {
            let crtcs = rusty_drm::plane_crtcs(lease, plane).map_err(failed("asking a plane's CRTCs"))?;
            let at_plane = properties(plane)?;
            if crtcs & bit != 0 && find(&at_plane, "type")?.value == OVERLAY {
                overlay = Some((plane, at_plane));
                break;
            }
        }
        let (overlay, at_overlay) = overlay.ok_or("the lease has no overlay plane for it")?;
        let parting = parted(crtc, (primary.id, &properties(primary.id)?), (overlay, &at_overlay), size)?;
        let overlay = Plane::new(overlay, &at_overlay)?;
        let [width, height] = size;
        let with_alpha = |buffer: &Buffer| {
            rusty_drm::add_fb(lease, width, height, &buffer.dumb, Format::Argb8888)
                .map_err(failed("making a framebuffer with alpha"))
        };
        let with_alpha = [with_alpha(&buffers[0])?, with_alpha(&buffers[1])?];
        let behind = |buffer: &mut Buffer| -> Result<_> {
            let (width, height) = (width / 2, height / 2);
            let (dumb, fb) = framebuffer(lease, width, height)?;
            gpu.apart(&mut buffer.target, export(lease, &dumb)?, dumb.size, width, height, dumb.pitch)?;
            Ok((dumb, fb))
        };
        let [first, second] = buffers;
        let apart = Apart { with_alpha, behind: [behind(first)?, behind(second)?], overlay, parting };
        let shown = apart.shows(primary, 0, None);
        match rusty_drm::commit(lease, rusty_drm::TEST_ONLY, &[&apart.parting[..], &shown].concat()) {
            Ok(()) => Ok(apart),
            Err(e) => {
                apart.free(lease)?;
                Err(failed("its two planes")(e))
            }
        }
    }

    /// Frees its framebuffers, and the buffers that are its own.
    fn free(self, lease: &OwnedFd) -> Result<()> {
        self.with_alpha.into_iter().try_for_each(|fb| rusty_drm::remove_fb(lease, fb)).map_err(failed(REMOVING))?;
        self.behind.into_iter().try_for_each(|(dumb, fb)| free(lease, dumb, fb))
    }

    /// The changes that show the `nth` buffers, the world's on `primary`, once `frame` is drawn.
    fn shows(&self, primary: &Plane, nth: usize, frame: Option<&Frame>) -> Vec<Change> {
        primary.shows(self.behind[nth].1, frame).chain(self.overlay.shows(self.with_alpha[nth], frame)).collect()
    }
}

/// What sets the planes `primary` and `overlay`, with their properties, for a world on the
/// `crtc`, in a mode of `size`. The overlay plane is blended by its alpha alone, and over the
/// primary one, whatever was set before, as far as it has the properties for that. Fails if the
/// primary plane does not scale: one that says nothing of how, though a test commit passes, may
/// show black, as the A733's did.
fn parted(
    crtc: u32,
    (primary, at_primary): (u32, &[Property]),
    (overlay, at_overlay): (u32, &[Property]),
    size: [u32; 2],
) -> Result<Vec<Change>> {
    // Whoever brings up a board reads this.
    find(at_primary, "SCALING_FILTER")
        .map_err(|_| "its primary plane does not say that it scales (the A7Z: with `just display_modules`)")?;
    let half = size.map(|side| u64::from(side / 2) << 16);
    let mut changes = vec![set(primary, at_primary, "SRC_W", half[0])?, set(primary, at_primary, "SRC_H", half[1])?];
    changes.extend(whole(overlay, at_overlay, crtc, size)?);
    let blended = [("pixel blend mode", PREMULTIPLIED), ("alpha", OPAQUE)];
    changes.extend(blended.into_iter().filter_map(|(name, value)| set(overlay, at_overlay, name, value).ok()));
    let zpos = [at_primary, at_overlay].map(|properties| find(properties, "zpos"));
    if let [Ok(below), Ok(above)] = zpos
        && above.value <= below.value
    {
        changes.push(set(overlay, at_overlay, "zpos", below.value + 1)?);
    }
    Ok(changes)
}

/// The changes that have `plane`, of those properties, show a buffer of `size`, a mode's, all
/// over the `crtc`.
fn whole(plane: u32, properties: &[Property], crtc: u32, [width, height]: [u32; 2]) -> Result<Vec<Change>> {
    let [width, height] = [width, height].map(u64::from);
    // What is read of the buffer is in 16.16 fixed point.
    let changes = [
        ("CRTC_ID", crtc.into()),
        ("SRC_X", 0),
        ("SRC_Y", 0),
        ("SRC_W", width << 16),
        ("SRC_H", height << 16),
        ("CRTC_X", 0),
        ("CRTC_Y", 0),
        ("CRTC_W", width),
        ("CRTC_H", height),
    ];
    changes.into_iter().map(|(name, value)| set(plane, properties, name, value)).collect()
}

impl Display {
    /// The display of `lease`, of card `card`, on its first connected connector, in
    /// the first of the modes `tried` gives for `size` that a CRTC and its primary
    /// plane show, as a test commit says, set with its first frame. A mode refused
    /// leaves nothing allocated.
    pub fn find(card: &str, lease: &OwnedFd, gpu: &Gpu, size: Option<[u32; 2]>) -> Result<Found> {
        let lease = lease.try_clone().map_err(failed("copying the lease"))?;
        rusty_drm::enable_atomic(&lease).map_err(failed("turning the atomic API on"))?;
        let resources = rusty_drm::resources(&lease).map_err(failed("listing the lease's CRTCs and connectors"))?;
        let connectors = resources.connectors.iter().map(|&id| Ok((id, rusty_drm::connector(&lease, id)?)));
        let connectors = connectors.collect::<std::io::Result<Vec<_>>>().map_err(failed("probing the connectors"))?;
        let Some(&(connector, ref wired)) = connected(&connectors) else { return Ok(Found::Nothing) };
        let mut offered: Vec<_> = wired.modes.iter().map(ModeInfo::size).collect();
        let properties = |id| rusty_drm::properties(&lease, id).map_err(failed("listing properties"));
        let at_connector = properties(connector)?;
        // None if the kernel has another by now, as the display changed: it says so then.
        let edid = find(&at_connector, "EDID").ok().and_then(|edid| rusty_drm::blob(&lease, edid.value as u32).ok());
        let edid = edid.unwrap_or_default();
        let planes = rusty_drm::planes(&lease).map_err(failed("listing the lease's planes"))?;
        let mut refused = Vec::new();
        for mode in tried(&wired.modes, size) {
            let [width, height] = mode.size();
            let (dumb, fb) = framebuffer(&lease, width, height)?;
            let blob = rusty_drm::mode_blob(&lease, &mode).map_err(failed("making the mode's blob"))?;
            // The first CRTC whose primary plane shows the mode, as a test commit says.
            let mut why = None;
            for (index, &crtc) in resources.crtcs.iter().enumerate() {
                let at_crtc = properties(crtc)?;
                let bit = u32::try_from(index).ok().and_then(|index| 1u32.checked_shl(index)).unwrap_or(0);
                for &plane in &planes {
                    let crtcs = rusty_drm::plane_crtcs(&lease, plane).map_err(failed("asking a plane's CRTCs"))?;
                    let at_plane = properties(plane)?;
                    if crtcs & bit == 0 || find(&at_plane, "type")?.value != PRIMARY {
                        continue;
                    }
                    let mut modeset = whole(plane, &at_plane, crtc, mode.size())?;
                    modeset.extend([
                        set(connector, &at_connector, "CRTC_ID", crtc.into())?,
                        set(crtc, &at_crtc, "MODE_ID", blob.into())?,
                        set(crtc, &at_crtc, "ACTIVE", 1)?,
                    ]);
                    let primary = Plane::new(plane, &at_plane)?;
                    let tested: Vec<_> = modeset.iter().copied().chain(primary.shows(fb, None)).collect();
                    if let Err(e) = rusty_drm::commit(&lease, TEST, &tested) {
                        why = Some(e);
                        continue;
                    }
                    let off = set(crtc, &at_crtc, "ACTIVE", 0)?;
                    let shown = buffer(&lease, gpu, width, height, dumb, fb)?;
                    let (dumb, fb) = framebuffer(&lease, width, height)?;
                    let buffers = [shown, buffer(&lease, gpu, width, height, dumb, fb)?];
                    let display = Display {
                        card: card.to_owned(),
                        lease,
                        connector: wired.name(),
                        crtc: (crtc, bit),
                        primary,
                        buffers,
                        next: 0,
                        committed: None,
                        apart: None,
                        off,
                        modeset: Some(modeset),
                        mode,
                        edid,
                        blob,
                        offered,
                    };
                    return Ok(Found::Display(Box::new(display)));
                }
            }
            free(&lease, dumb, fb)?;
            rusty_drm::destroy_blob(&lease, blob).map_err(failed("freeing the mode's blob"))?;
            offered.retain(|&offer| offer != [width, height]);
            refused.push(format!("{mode}{}", why.map(|e| format!(": {e}")).unwrap_or_default()));
        }
        Ok(Found::Refused(format!("no CRTC and primary plane of the lease shows {}", refused.join(", nor "))))
    }

    /// Turns it off, frees all that was made for it, and returns its lease, on which one can be found afresh: nothing
    /// of it shows or is read there any more. The world its frames showed is not its own, and stays.
    pub fn close(self, gpu: &Gpu) -> Result<OwnedFd> {
        let Display { lease, crtc: (crtc, _), apart, buffers, blob, .. } = self;
        let (planes, rest) = released(&lease, crtc)?;
        // One after the other: the planes are off from the next frame on, which the kernel waits for only while the
        // display is on. Else its engine may go on to read what is freed here, and its faults stop the system.
        for changes in [planes, rest] {
            rusty_drm::commit(&lease, rusty_drm::ALLOW_MODESET, &changes).map_err(failed("turning the display off"))?;
        }
        // The last frames were shown by then: what the lease says of them isn't of the next display's.
        while poll(&mut [PollFd::new(&lease, PollFlags::IN)], Some(&Timespec::default()))? > 0 {
            rustix::io::read(&lease, &mut [0; 256])?;
        }
        if let Some(apart) = apart.flatten() {
            apart.free(&lease)?;
        }
        for Buffer { dumb, fb, target } in buffers {
            gpu.free(target)?;
            free(&lease, dumb, fb)?;
        }
        rusty_drm::destroy_blob(&lease, blob).map_err(failed("freeing the mode's blob"))?;
        Ok(lease)
    }

    /// Whether nothing was shown on it yet.
    pub fn is_new(&self) -> bool {
        self.modeset.is_some()
    }

    /// Whether, found afresh for a mode of `size`, it would show another mode than
    /// it does.
    pub fn would_change(&self, size: [u32; 2]) -> bool {
        changes(self.mode.size(), &self.offered, size)
    }

    /// Whether it shows a mode of the size `name` gives, such as `1920x1080`.
    pub fn in_mode(&self, name: &str) -> bool {
        let [width, height] = self.mode.size();
        name == format!("{width}x{height}")
    }

    /// Whether it can show a world behind the panels. It is asked once, and only once the display
    /// is on, as a test commit says nothing before; if it can't, the log says why. One that can has its
    /// planes parted by its next frame, for good, whether a world is there by then or not. A new one counts as
    /// one that can until it is asked, so that the world of the display before keeps its things, though `show` draws none.
    pub fn shows_worlds(&mut self, gpu: &Gpu) -> Result<bool> {
        if self.modeset.is_none() && self.apart.is_none() {
            let size = self.mode.size();
            match Apart::new(&self.lease, gpu, self.crtc, &self.primary, &mut self.buffers, size) {
                Ok(apart) => self.apart = Some(Some(apart)),
                Err(e) => self.shows_no_world(gpu, e)?,
            }
        }
        Ok(self.is_new() || matches!(self.apart, Some(Some(_))))
    }

    /// It shows no world, as `why` says: all is in its frames again.
    fn shows_no_world(&mut self, gpu: &Gpu, why: impl std::fmt::Display) -> Result<()> {
        eprintln!("Display {} shows no world behind the panels: {why}", self.card);
        if let Some(apart) = self.apart.replace(None).flatten() {
            apart.free(&self.lease)?;
        }
        self.buffers.iter_mut().try_for_each(|buffer| gpu.whole(&mut buffer.target))
    }

    /// Draws `scene` into the buffer not shown and commits it, to be shown at the
    /// vblank after the GPU drew it; the lease reads a page-flip event then. The
    /// first commit sets the mode too, after one that turns the CRTC off: set again on
    /// a CRTC left on in it, a mode changes nothing, and a link that failed or was lost
    /// since, as by glasses unplugged, would stay off. A `world`, if any, is behind the scene,
    /// on a display that `shows_worlds`.
    pub fn show(&mut self, gpu: &Gpu, scene: &Scene, world: Option<&Arc<World>>) -> Result<()> {
        let apart = self.apart.as_mut().and_then(Option::as_mut);
        // A display that can't show a world apart shows none.
        let world = world.filter(|_| apart.is_some());
        let Buffer { fb, ref mut target, .. } = self.buffers[self.next];
        let frame = gpu.draw(target, scene, world)?;
        let mut flags = rusty_drm::NONBLOCK | rusty_drm::PAGE_FLIP_EVENT;
        if self.modeset.is_some() {
            rusty_drm::commit(&self.lease, rusty_drm::ALLOW_MODESET, &[self.off])
                .map_err(failed("turning the display off"))?;
            flags |= rusty_drm::ALLOW_MODESET;
        }
        let mut changes = self.modeset.take().unwrap_or_default();
        match &apart {
            Some(apart) => {
                changes.extend(&apart.parting);
                changes.extend(apart.shows(&self.primary, self.next, frame.as_ref()));
            }
            None => changes.extend(self.primary.shows(fb, frame.as_ref())),
        }
        let mut done = rusty_drm::commit(&self.lease, flags, &changes);
        if let Some(apart) = apart
            && !apart.parting.is_empty()
        {
            match &done {
                Ok(()) => {
                    apart.parting.clear();
                    eprintln!("Display {}: its planes are parted for a world behind the panels", self.card);
                }
                // Refused, though the test commit passed: the frame alone then, with the planes as
                // they still are. The kernel has this error for what a display can't do, and others
                // for what passes.
                Err(e) if e.kind() == ErrorKind::InvalidInput => {
                    self.shows_no_world(gpu, e)?;
                    let alone: Vec<_> = self.primary.shows(fb, frame.as_ref()).collect();
                    done = rusty_drm::commit(&self.lease, flags, &alone);
                }
                Err(_) => {}
            }
        }
        done.map_err(failed("showing a frame"))?;
        self.next ^= 1;
        self.committed = frame;
        Ok(())
    }

    /// How long the GPU took for the frame committed last, once drawn, if known.
    pub fn took(&self) -> Option<Duration> {
        self.committed.as_ref()?.took()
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
    let dumb = rusty_drm::create_dumb(lease, width.next_multiple_of(ROW_PIXELS), height.next_multiple_of(ROWS))
        .map_err(failed("allocating a display buffer"))?;
    let fb =
        rusty_drm::add_fb(lease, width, height, &dumb, Format::Xrgb8888).map_err(failed("making a framebuffer"))?;
    Ok((dumb, fb))
}

/// The changes that take the planes off `crtc`, and those that then turn it off, with its connectors. One left on it
/// would keep its encoder, and the kernel then refuses another connector that needs the same one.
fn released(lease: &OwnedFd, crtc: u32) -> Result<(Vec<Change>, Vec<Change>)> {
    let properties = |id| rusty_drm::properties(lease, id).map_err(failed("listing properties"));
    let at_crtc = properties(crtc)?;
    let mut planes = Vec::new();
    let mut rest = vec![set(crtc, &at_crtc, "ACTIVE", 0)?, set(crtc, &at_crtc, "MODE_ID", 0)?];
    for plane in rusty_drm::planes(lease).map_err(failed("listing the lease's planes"))? {
        let at_plane = properties(plane)?;
        if find(&at_plane, "CRTC_ID")?.value == u64::from(crtc) {
            planes.extend([set(plane, &at_plane, "CRTC_ID", 0)?, set(plane, &at_plane, "FB_ID", 0)?]);
        }
    }
    for connector in rusty_drm::resources(lease).map_err(failed("listing the lease's connectors"))?.connectors {
        let at_connector = properties(connector)?;
        if find(&at_connector, "CRTC_ID")?.value == u64::from(crtc) {
            rest.push(set(connector, &at_connector, "CRTC_ID", 0)?);
        }
    }
    Ok((planes, rest))
}

/// Frees `dumb`, a buffer of `lease`, and its framebuffer `fb`.
fn free(lease: &OwnedFd, dumb: Dumb, fb: u32) -> Result<()> {
    rusty_drm::remove_fb(lease, fb).map_err(failed(REMOVING))?;
    rusty_drm::destroy_dumb(lease, dumb).map_err(failed("freeing a display buffer"))
}

/// The dumb buffer `dumb` of `lease`, `width` by `height` pixels, and its
/// framebuffer `fb`, as a buffer `gpu` draws into through its dma-buf.
fn buffer(lease: &OwnedFd, gpu: &Gpu, width: u32, height: u32, dumb: Dumb, fb: u32) -> Result<Buffer> {
    let target = gpu.target(export(lease, &dumb)?, dumb.size, width, height, dumb.pitch)?;
    Ok(Buffer { dumb, fb, target })
}

/// The dma-buf of `dumb`, a buffer of `lease`.
fn export(lease: &OwnedFd, dumb: &Dumb) -> Result<OwnedFd> {
    rusty_drm::export(lease, dumb.handle).map_err(failed("exporting a display buffer"))
}

/// The first of `connectors` that is connected and has a mode, with its id.
fn connected(connectors: &[(u32, Connector)]) -> Option<&(u32, Connector)> {
    connectors.iter().find(|(_, connector)| connector.connected() && !connector.modes.is_empty())
}

/// The modes to try on a connector of `modes`, the one it prefers first, in turn:
/// its mode of `size`, if it has one, at the refresh of the one it prefers if it
/// has several; then the one it prefers.
fn tried(modes: &[ModeInfo], size: Option<[u32; 2]>) -> Vec<ModeInfo> {
    let Some(&preferred) = modes.first() else { return Vec::new() };
    let sized = |mode: &&ModeInfo| Some(mode.size()) == size && mode.size() != preferred.size();
    let at_rate = modes.iter().filter(sized).find(|mode| mode.vrefresh == preferred.vrefresh);
    at_rate.or_else(|| modes.iter().find(sized)).into_iter().chain([&preferred]).copied().collect()
}

/// Whether a display in a mode of size `shown`, on a connector with modes of
/// `offered` sizes, would be in another, found afresh for a mode of `size`.
fn changes(shown: [u32; 2], offered: &[[u32; 2]], size: [u32; 2]) -> bool {
    shown != size && offered.contains(&size)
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

    /// A mode `width` by `height` pixels at `refresh` Hz.
    fn mode(width: u16, height: u16, refresh: u32) -> ModeInfo {
        let mut mode = ModeInfo::default();
        (mode.hdisplay, mode.vdisplay, mode.vrefresh) = (width, height, refresh);
        mode
    }

    /// The first connector that is connected and has a mode is shown.
    #[test]
    fn the_first_connected_connector_with_a_mode_is_shown() {
        let connector = |connected, modes: &[ModeInfo]| Connector {
            kind: 10,
            kind_id: 1,
            connection: if connected { 1 } else { 2 },
            modes: modes.to_vec(),
        };
        let shown = |connectors: &[(u32, Connector)]| connected(connectors).map(|(id, _)| *id);
        let some = [mode(800, 600, 60)];
        assert_eq!(shown(&[]), None);
        assert_eq!(shown(&[(1, connector(false, &some)), (2, connector(true, &[]))]), None);
        let three = [(1, connector(false, &some)), (2, connector(true, &some)), (3, connector(true, &some))];
        assert_eq!(shown(&three), Some(2));
        assert_eq!(connected(&three).map(|(_, connector)| connector.name()).as_deref(), Some("DP-1"));
    }

    /// The mode of the size asked is tried first, at the preferred mode's refresh
    /// if there are several, then the preferred mode; that alone if it is of the
    /// size, or none is.
    #[test]
    fn a_mode_of_the_size_asked_is_tried_before_the_preferred() {
        let modes = [mode(1920, 1080, 60), mode(3840, 2160, 60), mode(3840, 1080, 90), mode(3840, 1080, 60)];
        let tried = |modes: &[ModeInfo], size| -> Vec<_> {
            tried(modes, size).iter().map(|mode| (mode.size(), mode.vrefresh)).collect()
        };
        let preferred = ([1920, 1080], 60);
        assert_eq!(tried(&modes, Some([3840, 1080])), [([3840, 1080], 60), preferred]);
        assert_eq!(tried(&modes, Some([3840, 2160])), [([3840, 2160], 60), preferred]);
        assert_eq!(tried(&modes[..3], Some([3840, 1080])), [([3840, 1080], 90), preferred]);
        for size in [None, Some([1920, 1080]), Some([3840, 1200])] {
            assert_eq!(tried(&modes, size), [preferred], "{size:?}");
        }
        assert!(tried(&[], Some([3840, 1080])).is_empty());
    }

    /// A display found before the size asked was known is found afresh if its
    /// connector offers a mode of that size, but not if it shows one already or
    /// the connector offers none.
    #[test]
    fn a_display_changes_for_a_size_it_offers() {
        let offered = [[1920, 1080], [3840, 1080]];
        assert!(changes([1920, 1080], &offered, [3840, 1080]));
        assert!(!changes([3840, 1080], &offered, [3840, 1080]));
        assert!(!changes([1920, 1080], &offered[..1], [3840, 1080]));
        assert!(!changes([1920, 1080], &offered, [3840, 2160]));
    }

    /// For a world, a primary plane that scales reads half of each side, and the overlay plane
    /// all of the mode, over the primary one and blended by its alpha alone. A primary plane that
    /// doesn't scale is refused.
    #[test]
    fn a_world_has_a_plane_of_its_own() {
        let names = ["CRTC_ID", "FB_ID", "SRC_X", "SRC_Y", "SRC_W", "SRC_H", "CRTC_X", "CRTC_Y", "CRTC_W", "CRTC_H"];
        let names: Vec<_> = names.into_iter().chain(["pixel blend mode", "alpha", "zpos"]).collect();
        let plane = |from: u32| -> Vec<_> {
            (from..).zip(&names).map(|(id, &name)| Property { id, name: name.into(), value: 0 }).collect()
        };
        let (mut primary, mut overlay) = (plane(100), plane(200));
        assert!(parted(3, (1, &primary), (2, &overlay), [3840, 1080]).is_err());
        primary.push(Property { id: 199, name: "SCALING_FILTER".into(), value: 0 });
        let changes = parted(3, (1, &primary), (2, &overlay), [3840, 1080]).unwrap();
        // The ids are from 100 and from 200 on, in the order of `names`.
        let told = |Change { object, property, value }: Change| (object, names[property as usize % 100], value);
        let changes: Vec<_> = changes.into_iter().map(told).collect();
        let whole = [("CRTC_ID", 3), ("SRC_X", 0), ("SRC_Y", 0), ("SRC_W", 3840 << 16), ("SRC_H", 1080 << 16)];
        let whole = whole.into_iter().chain([("CRTC_X", 0), ("CRTC_Y", 0), ("CRTC_W", 3840), ("CRTC_H", 1080)]);
        let half = [(1, "SRC_W", 1920 << 16), (1, "SRC_H", 540 << 16)];
        let whole = whole.chain([("pixel blend mode", PREMULTIPLIED), ("alpha", OPAQUE), ("zpos", 1)]);
        assert_eq!(changes, half.into_iter().chain(whole.map(|(name, value)| (2, name, value))).collect::<Vec<_>>());
        // Over the primary plane already, it stays where it is: 212 is its `zpos`.
        overlay[12].value = 1;
        let changes = parted(3, (1, &primary), (2, &overlay), [3840, 1080]).unwrap();
        assert!(changes.iter().all(|change| change.property != 212));
        // One that says nothing of blending or of `zpos` is set as far as it says: two changes of
        // the primary plane, and the nine that show it whole.
        let changes = parted(3, (1, &primary), (2, &overlay[..10]), [3840, 1080]).unwrap();
        assert_eq!(changes.len(), 11);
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
