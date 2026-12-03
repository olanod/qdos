//! `rusty-drm`: the few DRM mode-setting ioctls qdos calls, by hand, with the
//! layouts of the kernel's `drm.h` and `drm_mode.h`. No `libdrm`.
//!
//! The ioctls that fill arrays take two calls: the counts, then the arrays, and
//! again if a count grew in between.

use std::{
    io,
    os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd},
    path::Path,
};

use rustix::{
    fs::{FileType, Mode, OFlags},
    io::Errno,
    ioctl::{Opcode, Updater, opcode},
};

/// Opens a card read-write and close-on-exec, and refuses a symbolic link or
/// anything but a character device. The first open of a card that has no
/// master is its master.
pub fn open(path: impl AsRef<Path>) -> io::Result<OwnedFd> {
    let card = rustix::fs::open(path.as_ref(), OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW, Mode::empty())?;
    if FileType::from_raw_mode(rustix::fs::fstat(&card)?.st_mode) != FileType::CharacterDevice {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a character device"));
    }
    Ok(card)
}

/// What `card` may use: through a lease, only what it holds.
pub struct Resources {
    pub crtcs: Vec<u32>,
    pub connectors: Vec<u32>,
}

pub fn resources(card: impl AsFd) -> io::Result<Resources> {
    let (mut crtcs, mut connectors) = (Vec::new(), Vec::new());
    loop {
        let mut res = CardRes {
            crtc_id_ptr: crtcs.as_mut_ptr() as u64,
            connector_id_ptr: connectors.as_mut_ptr() as u64,
            count_crtcs: crtcs.len() as u32,
            count_connectors: connectors.len() as u32,
            ..Default::default()
        };
        // SAFETY: the kernel writes at most the counts given into the arrays.
        unsafe { update::<GETRESOURCES, _>(card.as_fd(), &mut res)? };
        let (n_crtcs, n_connectors) = (res.count_crtcs as usize, res.count_connectors as usize);
        if n_crtcs <= crtcs.len() && n_connectors <= connectors.len() {
            crtcs.truncate(n_crtcs);
            connectors.truncate(n_connectors);
            return Ok(Resources { crtcs, connectors });
        }
        crtcs.resize(n_crtcs, 0);
        connectors.resize(n_connectors, 0);
    }
}

/// Leases `objects` of `card`, its master, and returns the lessee: a new open
/// file of the card, close-on-exec, that is master of those objects alone. It
/// lasts as long as the master's open file.
pub fn create_lease(card: impl AsFd, objects: &[u32]) -> io::Result<OwnedFd> {
    let mut lease = CreateLease {
        object_ids: objects.as_ptr() as u64,
        object_count: objects.len() as u32,
        flags: OFlags::CLOEXEC.bits(),
        ..Default::default()
    };
    // SAFETY: the kernel reads `object_count` ids.
    unsafe { update::<CREATE_LEASE, _>(card.as_fd(), &mut lease)? };
    // SAFETY: the kernel installed it for us, and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(lease.fd as i32) })
}

pub struct Connector {
    /// `DRM_MODE_CONNECTOR_*`.
    pub kind: u32,
    /// Its number among the card's connectors of that kind, from 1.
    pub kind_id: u32,
    /// 1 connected, 2 disconnected, 3 unknown (`enum drm_connector_status`).
    pub connection: u32,
    /// The first is the preferred one, if the connector has one.
    pub modes: Vec<ModeInfo>,
}

impl Connector {
    pub fn connected(&self) -> bool {
        self.connection == 1
    }

    /// As the kernel names it, e.g. `Virtual-1` (`drm_connector_enum_list`).
    pub fn name(&self) -> String {
        const KINDS: [&str; 21] = [
            "Unknown", "VGA", "DVI-I", "DVI-D", "DVI-A", "Composite", "SVIDEO", "LVDS", "Component", "DIN", "DP",
            "HDMI-A", "HDMI-B", "TV", "eDP", "Virtual", "DSI", "DPI", "Writeback", "SPI", "USB",
        ];
        format!("{}-{}", KINDS.get(self.kind as usize).unwrap_or(&"(unknown)"), self.kind_id)
    }
}

/// Connector `id` and its modes. The first call, with no room for modes, is
/// the one that makes the kernel probe it, and only for a master.
pub fn connector(card: impl AsFd, id: u32) -> io::Result<Connector> {
    let mut modes = Vec::new();
    loop {
        let mut conn = GetConnector {
            connector_id: id,
            modes_ptr: modes.as_mut_ptr() as u64,
            count_modes: modes.len() as u32,
            ..Default::default()
        };
        // SAFETY: the kernel writes at most `count_modes` modes, and no other
        // array, as their counts are 0.
        unsafe { update::<GETCONNECTOR, _>(card.as_fd(), &mut conn)? };
        let n = conn.count_modes as usize;
        if n <= modes.len() {
            modes.truncate(n);
            let (kind, kind_id, connection) = (conn.connector_type, conn.connector_type_id, conn.connection);
            return Ok(Connector { kind, kind_id, connection, modes });
        }
        modes.resize(n, ModeInfo::default());
    }
}

/// A display mode, as the kernel gives it and takes it back.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ModeInfo {
    clock: u32,
    pub hdisplay: u16,
    hsync_start: u16,
    hsync_end: u16,
    htotal: u16,
    hskew: u16,
    pub vdisplay: u16,
    vsync_start: u16,
    vsync_end: u16,
    vtotal: u16,
    vscan: u16,
    vrefresh: u32,
    flags: u32,
    kind: u32,
    name: [u8; 32],
}

/// A buffer in kernel memory that any card can scan out.
pub struct Dumb {
    pub handle: u32,
    pub pitch: u32,
    pub size: u64,
}

/// A dumb buffer of `width` by `height` pixels of 32 bits.
pub fn create_dumb(card: impl AsFd, width: u32, height: u32) -> io::Result<Dumb> {
    let mut dumb = CreateDumb { width, height, bpp: 32, ..Default::default() };
    // SAFETY: no pointer in it.
    unsafe { update::<CREATE_DUMB, _>(card.as_fd(), &mut dumb)? };
    Ok(Dumb { handle: dumb.handle, pitch: dumb.pitch, size: dumb.size })
}

/// `buffer` as a framebuffer of `width` by `height`, its pixels XRGB8888.
pub fn add_fb(card: impl AsFd, width: u32, height: u32, buffer: &Dumb) -> io::Result<u32> {
    let (pitch, handle) = (buffer.pitch, buffer.handle);
    let mut fb = FbCmd { width, height, pitch, bpp: 32, depth: 24, handle, ..Default::default() };
    // SAFETY: no pointer in it.
    unsafe { update::<ADDFB, _>(card.as_fd(), &mut fb)? };
    Ok(fb.fb_id)
}

/// Shows framebuffer `fb` on `crtc` in `mode`, driving `connectors`.
pub fn set_crtc(card: impl AsFd, crtc: u32, fb: u32, connectors: &[u32], mode: &ModeInfo) -> io::Result<()> {
    let mut set = Crtc {
        set_connectors_ptr: connectors.as_ptr() as u64,
        count_connectors: connectors.len() as u32,
        crtc_id: crtc,
        fb_id: fb,
        mode_valid: 1,
        mode: *mode,
        ..Default::default()
    };
    // SAFETY: the kernel reads `count_connectors` ids.
    unsafe { update::<SETCRTC, _>(card.as_fd(), &mut set) }
}

/// Runs ioctl `OPCODE`, which reads and writes `value`, again if interrupted,
/// as `libdrm` does.
///
/// # Safety
/// `T` is the struct `OPCODE` takes, and its pointers are valid for its counts.
unsafe fn update<const OPCODE: Opcode, T>(card: BorrowedFd, value: &mut T) -> io::Result<()> {
    loop {
        // SAFETY: as the caller ensures.
        match unsafe { rustix::ioctl::ioctl(card, Updater::<OPCODE, T>::new(value)) } {
            Err(Errno::INTR | Errno::AGAIN) => continue,
            done => return Ok(done?),
        }
    }
}

const D: u8 = b'd';
const GETRESOURCES: Opcode = opcode::read_write::<CardRes>(D, 0xA0);
const SETCRTC: Opcode = opcode::read_write::<Crtc>(D, 0xA2);
const GETCONNECTOR: Opcode = opcode::read_write::<GetConnector>(D, 0xA7);
const ADDFB: Opcode = opcode::read_write::<FbCmd>(D, 0xAE);
const CREATE_DUMB: Opcode = opcode::read_write::<CreateDumb>(D, 0xB2);
const CREATE_LEASE: Opcode = opcode::read_write::<CreateLease>(D, 0xC6);

/// `struct drm_mode_card_res`.
#[repr(C)]
#[derive(Default)]
struct CardRes {
    fb_id_ptr: u64,
    crtc_id_ptr: u64,
    connector_id_ptr: u64,
    encoder_id_ptr: u64,
    count_fbs: u32,
    count_crtcs: u32,
    count_connectors: u32,
    count_encoders: u32,
    min_width: u32,
    max_width: u32,
    min_height: u32,
    max_height: u32,
}

/// `struct drm_mode_crtc`.
#[repr(C)]
#[derive(Default)]
struct Crtc {
    set_connectors_ptr: u64,
    count_connectors: u32,
    crtc_id: u32,
    fb_id: u32,
    x: u32,
    y: u32,
    gamma_size: u32,
    mode_valid: u32,
    mode: ModeInfo,
}

/// `struct drm_mode_get_connector`.
#[repr(C)]
#[derive(Default)]
struct GetConnector {
    encoders_ptr: u64,
    modes_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    connector_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

/// `struct drm_mode_fb_cmd`.
#[repr(C)]
#[derive(Default)]
struct FbCmd {
    fb_id: u32,
    width: u32,
    height: u32,
    pitch: u32,
    bpp: u32,
    depth: u32,
    handle: u32,
}

/// `struct drm_mode_create_dumb`.
#[repr(C)]
#[derive(Default)]
struct CreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

/// `struct drm_mode_create_lease`.
#[repr(C)]
#[derive(Default)]
struct CreateLease {
    object_ids: u64,
    object_count: u32,
    flags: u32,
    lessee_id: u32,
    fd: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    /// The values the C macros give on x86_64 and aarch64, from the host's
    /// `/usr/include/drm`.
    #[test]
    fn opcodes_are_the_kernels() {
        assert_eq!(GETRESOURCES, 0xc040_64a0);
        assert_eq!(SETCRTC, 0xc068_64a2);
        assert_eq!(GETCONNECTOR, 0xc050_64a7);
        assert_eq!(ADDFB, 0xc01c_64ae);
        assert_eq!(CREATE_DUMB, 0xc020_64b2);
        assert_eq!(CREATE_LEASE, 0xc018_64c6);
    }

    #[test]
    fn structs_are_the_kernels_size() {
        assert_eq!(size_of::<CardRes>(), 64);
        assert_eq!(size_of::<Crtc>(), 104);
        assert_eq!(size_of::<GetConnector>(), 80);
        assert_eq!(size_of::<ModeInfo>(), 68);
        assert_eq!(size_of::<FbCmd>(), 28);
        assert_eq!(size_of::<CreateDumb>(), 32);
        assert_eq!(size_of::<CreateLease>(), 24);
    }

    #[test]
    fn connectors_are_named_as_the_kernel_does() {
        let named = |kind, kind_id| Connector { kind, kind_id, connection: 1, modes: vec![] }.name();
        assert_eq!(named(15, 1), "Virtual-1");
        assert_eq!(named(11, 2), "HDMI-A-2");
        assert_eq!(named(99, 1), "(unknown)-1");
    }
}
