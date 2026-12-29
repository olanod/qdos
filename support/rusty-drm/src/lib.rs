//! `rusty-drm`: the few DRM mode-setting ioctls qdos calls, by hand, with the
//! layouts of the kernel's `drm.h` and `drm_mode.h`, and a sync file's, of
//! `sync_file.h`. No `libdrm`.
//!
//! The ioctls that fill arrays take two calls: the counts, then the arrays, and
//! again if a count grew in between, but for a sync file's fences, which do not
//! change.

#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    fmt, io,
    os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd},
    path::Path,
    time::Duration,
};

use rustix::{
    fs::{FileType, Mode, OFlags},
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
    /// The pixel clock, in kHz.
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
    pub vrefresh: u32,
    flags: u32,
    kind: u32,
    name: [u8; 32],
}

impl ModeInfo {
    /// Its width and height, in pixels.
    pub fn size(&self) -> [u32; 2] {
        [self.hdisplay, self.vdisplay].map(u32::from)
    }
}

impl fmt::Display for ModeInfo {
    /// Its size, rate and pixel clock: `1920x1080 at 60 Hz (148.5 MHz)`.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mhz = f64::from(self.clock) / 1000.0;
        write!(f, "{}x{} at {} Hz ({mhz} MHz)", self.hdisplay, self.vdisplay, self.vrefresh)
    }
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

/// What the pixels of a framebuffer are, as `drm_fourcc.h` names them.
#[derive(Clone, Copy, Debug)]
pub enum Format {
    /// Opaque.
    Xrgb8888,
    /// With alpha, which a plane blends by.
    Argb8888,
}

/// `buffer` as a framebuffer of `width` by `height`, its pixels of `format`.
pub fn add_fb(card: impl AsFd, width: u32, height: u32, buffer: &Dumb, format: Format) -> io::Result<u32> {
    let (pitch, handle) = (buffer.pitch, buffer.handle);
    // The bits of a pixel that say something: how this ioctl tells the two apart.
    let depth = match format {
        Format::Xrgb8888 => 24,
        Format::Argb8888 => 32,
    };
    let mut fb = FbCmd { width, height, pitch, bpp: 32, depth, handle, ..Default::default() };
    // SAFETY: no pointer in it.
    unsafe { update::<ADDFB, _>(card.as_fd(), &mut fb)? };
    Ok(fb.fb_id)
}

/// Removes framebuffer `fb`, which `card` made.
pub fn remove_fb(card: impl AsFd, fb: u32) -> io::Result<()> {
    let mut fb = fb;
    // SAFETY: the u32 RMFB takes.
    unsafe { update::<RMFB, _>(card.as_fd(), &mut fb) }
}

/// Frees dumb buffer `buffer`, which `card` made, once nothing holds it.
pub fn destroy_dumb(card: impl AsFd, buffer: Dumb) -> io::Result<()> {
    let mut handle = buffer.handle;
    // SAFETY: `struct drm_mode_destroy_dumb`, its handle alone.
    unsafe { update::<DESTROY_DUMB, _>(card.as_fd(), &mut handle) }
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

/// Turns on the atomic API for this open file of `card`, which shows it every plane
/// as well: needed before [`planes`] lists the primary ones and before [`commit`].
pub fn enable_atomic(card: impl AsFd) -> io::Result<()> {
    let mut cap = ClientCap { capability: CLIENT_CAP_ATOMIC, value: 1 };
    // SAFETY: no pointer in it.
    unsafe { update::<SET_CLIENT_CAP, _>(card.as_fd(), &mut cap) }
}

/// The planes `card` may use: all of them once [`enable_atomic`] was called on it, before
/// that the overlay planes alone.
pub fn planes(card: impl AsFd) -> io::Result<Vec<u32>> {
    let mut planes = Vec::new();
    loop {
        let mut res = PlaneRes { plane_id_ptr: planes.as_mut_ptr() as u64, count_planes: planes.len() as u32 };
        // SAFETY: the kernel writes at most `count_planes` ids.
        unsafe { update::<GETPLANERESOURCES, _>(card.as_fd(), &mut res)? };
        let n = res.count_planes as usize;
        if n <= planes.len() {
            planes.truncate(n);
            return Ok(planes);
        }
        planes.resize(n, 0);
    }
}

/// The CRTCs plane `id` can show on, a bit for each by its index in
/// [`Resources::crtcs`].
pub fn plane_crtcs(card: impl AsFd, id: u32) -> io::Result<u32> {
    let mut plane = GetPlane { plane_id: id, ..Default::default() };
    // SAFETY: no format array is asked for: its count is 0.
    unsafe { update::<GETPLANE, _>(card.as_fd(), &mut plane)? };
    Ok(plane.possible_crtcs)
}

/// A property of an object, and its value there.
#[derive(Debug, PartialEq)]
pub struct Property {
    pub id: u32,
    pub name: String,
    pub value: u64,
}

/// The properties of object `id`, a CRTC, connector or plane: the kernel finds an
/// object by its id alone.
pub fn properties(card: impl AsFd, id: u32) -> io::Result<Vec<Property>> {
    let (mut ids, mut values) = (Vec::<u32>::new(), Vec::<u64>::new());
    loop {
        let mut props = ObjProperties {
            props_ptr: ids.as_mut_ptr() as u64,
            prop_values_ptr: values.as_mut_ptr() as u64,
            count_props: ids.len() as u32,
            obj_id: id,
            obj_type: OBJECT_ANY,
        };
        // SAFETY: the kernel writes at most `count_props` ids and values, and both
        // arrays have that many.
        unsafe { update::<OBJ_GETPROPERTIES, _>(card.as_fd(), &mut props)? };
        let n = props.count_props as usize;
        if n <= ids.len() {
            let property = |(&id, &value)| Ok(Property { id, name: property_name(&card, id)?, value });
            return ids.iter().zip(&values).take(n).map(property).collect();
        }
        ids.resize(n, 0);
        values.resize(n, 0);
    }
}

/// The name of property `id`.
fn property_name(card: impl AsFd, id: u32) -> io::Result<String> {
    let mut prop = GetProperty { prop_id: id, ..Default::default() };
    // SAFETY: no value or enum array is asked for: their counts are 0.
    unsafe { update::<GETPROPERTY, _>(card.as_fd(), &mut prop)? };
    let name = prop.name.split(|&b| b == 0).next().unwrap_or_default();
    Ok(String::from_utf8_lossy(name).into_owned())
}

/// `mode` as a blob, the value of a CRTC's `MODE_ID`.
pub fn mode_blob(card: impl AsFd, mode: &ModeInfo) -> io::Result<u32> {
    let (data, length) = ((mode as *const ModeInfo) as u64, size_of::<ModeInfo>() as u32);
    let mut blob = CreateBlob { data, length, blob_id: 0 };
    // SAFETY: the kernel reads `length` bytes, the mode.
    unsafe { update::<CREATEPROPBLOB, _>(card.as_fd(), &mut blob)? };
    Ok(blob.blob_id)
}

/// What the blob `blob` holds, the value of a property as a connector's `EDID`, which is whatever the display says.
pub fn blob(card: impl AsFd, blob: u32) -> io::Result<Vec<u8>> {
    let mut held = Vec::new();
    loop {
        let mut get = GetBlob { blob_id: blob, length: held.len() as u32, data: held.as_mut_ptr() as u64 };
        // SAFETY: the kernel writes `length` bytes, which `held` has, or none if the blob isn't as long.
        unsafe { update::<GETPROPBLOB, _>(card.as_fd(), &mut get)? };
        if get.length as usize == held.len() {
            return Ok(held);
        }
        held.resize(get.length as usize, 0);
    }
}

/// Frees blob `blob`, which `card` made, once nothing holds it.
pub fn destroy_blob(card: impl AsFd, blob: u32) -> io::Result<()> {
    let mut blob = blob;
    // SAFETY: `struct drm_mode_destroy_blob`, its id alone.
    unsafe { update::<DESTROYPROPBLOB, _>(card.as_fd(), &mut blob) }
}

/// [`commit`] only checks the changes.
pub const TEST_ONLY: u32 = 0x100;
/// [`commit`] returns before the changes are shown.
pub const NONBLOCK: u32 = 0x200;
/// [`commit`] may set a mode.
pub const ALLOW_MODESET: u32 = 0x400;
/// [`commit`] has the card read an event once the changes are shown, which [`flips`]
/// counts.
pub const PAGE_FLIP_EVENT: u32 = 0x1;

/// A change of an object's property.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub object: u32,
    pub property: u32,
    pub value: u64,
}

/// Commits `changes` at once, as `flags` say. Each goes as an object of its own: the
/// kernel looks each up and sets its property in the one new state.
pub fn commit(card: impl AsFd, flags: u32, changes: &[Change]) -> io::Result<()> {
    let objects: Vec<u32> = changes.iter().map(|change| change.object).collect();
    let counts = vec![1u32; changes.len()];
    let properties: Vec<u32> = changes.iter().map(|change| change.property).collect();
    let values: Vec<u64> = changes.iter().map(|change| change.value).collect();
    let mut atomic = Atomic {
        flags,
        count_objs: changes.len() as u32,
        objs_ptr: objects.as_ptr() as u64,
        count_props_ptr: counts.as_ptr() as u64,
        props_ptr: properties.as_ptr() as u64,
        prop_values_ptr: values.as_ptr() as u64,
        ..Default::default()
    };
    // SAFETY: the kernel reads `count_objs` objects and counts, and as many
    // properties and values as the counts add up to: `changes.len()` of each.
    unsafe { update::<ATOMIC, _>(card.as_fd(), &mut atomic) }
}

/// The dma-buf of dumb buffer `handle`, close-on-exec and writable, which a GPU can
/// import.
pub fn export(card: impl AsFd, handle: u32) -> io::Result<OwnedFd> {
    let mut prime = PrimeHandle { handle, flags: (OFlags::CLOEXEC | OFlags::RDWR).bits(), fd: -1 };
    // SAFETY: no pointer in it.
    unsafe { update::<PRIME_HANDLE_TO_FD, _>(card.as_fd(), &mut prime)? };
    // SAFETY: the kernel installed it for us, and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(prime.fd) })
}

/// How many page flips the events read from a card in `events` say are done: each
/// event is its type, its length and its payload. One cut short is not counted.
pub fn flips(mut events: &[u8]) -> usize {
    const FLIP_COMPLETE: u32 = 2;
    let mut flips = 0;
    while let (Some(kind), Some(length)) = (u32_at(events, 0), u32_at(events, 4)) {
        let Some(rest) = events.get(length.max(8) as usize..) else { break };
        flips += usize::from(kind == FLIP_COMPLETE);
        events = rest;
    }
    flips
}

/// When every fence of `sync_file` had signalled, on the monotonic clock, as the
/// kernel noted each: none while one has not, or if one failed. Of fences in a chain
/// the kernel keeps only the last once the others have signalled, so this may be when
/// that one had, before the others: as for a frame that copies and draws, where Mesa's
/// driver of PowerVR GPUs puts the copy last.
pub fn signalled_at(sync_file: impl AsFd) -> io::Result<Option<Duration>> {
    let mut info = SyncFileInfo::default();
    // SAFETY: no fences asked for, so no pointer: the kernel counts them.
    unsafe { update::<SYNC_FILE_INFO, _>(sync_file.as_fd(), &mut info)? };
    let mut fences = vec![FenceInfo::default(); info.num_fences as usize];
    info.sync_fence_info = fences.as_mut_ptr() as u64;
    // SAFETY: room for `num_fences` of them; the kernel fails with EINVAL rather
    // than write more than that.
    unsafe { update::<SYNC_FILE_INFO, _>(sync_file.as_fd(), &mut info)? };
    fences.truncate(info.num_fences as usize);
    Ok(latest(info.status, &fences))
}

/// When the last of `fences` signalled, if the sync file's `status` is 1: all
/// signalled, none failed.
fn latest(status: i32, fences: &[FenceInfo]) -> Option<Duration> {
    let at = fences.iter().map(|fence| fence.timestamp_ns).max()?;
    (status == 1).then_some(Duration::from_nanos(at))
}


fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at + 4)?.try_into().ok().map(u32::from_ne_bytes)
}

/// Runs ioctl `OPCODE`, which reads and writes `value`. Not repeated when
/// interrupted, as `libdrm` would: that is the caller's to decide.
///
/// # Safety
/// `T` is the struct `OPCODE` takes, and its pointers are valid for its counts.
unsafe fn update<const OPCODE: Opcode, T>(file: BorrowedFd, value: &mut T) -> io::Result<()> {
    // SAFETY: as the caller ensures.
    Ok(unsafe { rustix::ioctl::ioctl(file, Updater::<OPCODE, T>::new(value)) }?)
}

const D: u8 = b'd';
const GETRESOURCES: Opcode = opcode::read_write::<CardRes>(D, 0xA0);
const SETCRTC: Opcode = opcode::read_write::<Crtc>(D, 0xA2);
const GETCONNECTOR: Opcode = opcode::read_write::<GetConnector>(D, 0xA7);
const ADDFB: Opcode = opcode::read_write::<FbCmd>(D, 0xAE);
const RMFB: Opcode = opcode::read_write::<u32>(D, 0xAF);
const CREATE_DUMB: Opcode = opcode::read_write::<CreateDumb>(D, 0xB2);
const DESTROY_DUMB: Opcode = opcode::read_write::<u32>(D, 0xB4);
const CREATE_LEASE: Opcode = opcode::read_write::<CreateLease>(D, 0xC6);
const SET_CLIENT_CAP: Opcode = opcode::write::<ClientCap>(D, 0x0D);
const PRIME_HANDLE_TO_FD: Opcode = opcode::read_write::<PrimeHandle>(D, 0x2D);
const GETPROPERTY: Opcode = opcode::read_write::<GetProperty>(D, 0xAA);
const GETPROPBLOB: Opcode = opcode::read_write::<GetBlob>(D, 0xAC);
const GETPLANERESOURCES: Opcode = opcode::read_write::<PlaneRes>(D, 0xB5);
const GETPLANE: Opcode = opcode::read_write::<GetPlane>(D, 0xB6);
const OBJ_GETPROPERTIES: Opcode = opcode::read_write::<ObjProperties>(D, 0xB9);
const ATOMIC: Opcode = opcode::read_write::<Atomic>(D, 0xBC);
const CREATEPROPBLOB: Opcode = opcode::read_write::<CreateBlob>(D, 0xBD);
const DESTROYPROPBLOB: Opcode = opcode::read_write::<u32>(D, 0xBE);
const SYNC_FILE_INFO: Opcode = opcode::read_write::<SyncFileInfo>(b'>', 4);

/// `DRM_CLIENT_CAP_ATOMIC`.
const CLIENT_CAP_ATOMIC: u64 = 3;
/// `DRM_MODE_OBJECT_ANY`: an object of any kind.
const OBJECT_ANY: u32 = 0;

/// `struct drm_set_client_cap`.
#[repr(C)]
struct ClientCap {
    capability: u64,
    value: u64,
}

/// `struct drm_prime_handle`.
#[repr(C)]
struct PrimeHandle {
    handle: u32,
    flags: u32,
    fd: i32,
}

/// `struct drm_mode_get_property`.
#[repr(C)]
#[derive(Default)]
struct GetProperty {
    values_ptr: u64,
    enum_blob_ptr: u64,
    prop_id: u32,
    flags: u32,
    name: [u8; 32],
    count_values: u32,
    count_enum_blobs: u32,
}

/// `struct drm_mode_get_plane_res`.
#[repr(C)]
struct PlaneRes {
    plane_id_ptr: u64,
    count_planes: u32,
}

/// `struct drm_mode_get_plane`.
#[repr(C)]
#[derive(Default)]
struct GetPlane {
    plane_id: u32,
    crtc_id: u32,
    fb_id: u32,
    possible_crtcs: u32,
    gamma_size: u32,
    count_format_types: u32,
    format_type_ptr: u64,
}

/// `struct drm_mode_obj_get_properties`.
#[repr(C)]
struct ObjProperties {
    props_ptr: u64,
    prop_values_ptr: u64,
    count_props: u32,
    obj_id: u32,
    obj_type: u32,
}

/// `struct drm_mode_atomic`.
#[repr(C)]
#[derive(Default)]
struct Atomic {
    flags: u32,
    count_objs: u32,
    objs_ptr: u64,
    count_props_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    reserved: u64,
    user_data: u64,
}

/// `struct drm_mode_get_blob`.
#[repr(C)]
struct GetBlob {
    blob_id: u32,
    length: u32,
    data: u64,
}

/// `struct drm_mode_create_blob`.
#[repr(C)]
struct CreateBlob {
    data: u64,
    length: u32,
    blob_id: u32,
}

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

/// `struct sync_file_info`.
#[repr(C)]
#[derive(Default)]
struct SyncFileInfo {
    name: [u8; 32],
    status: i32,
    flags: u32,
    num_fences: u32,
    pad: u32,
    sync_fence_info: u64,
}

/// `struct sync_fence_info`.
#[repr(C)]
#[derive(Clone, Default)]
struct FenceInfo {
    obj_name: [u8; 32],
    driver_name: [u8; 32],
    status: i32,
    flags: u32,
    timestamp_ns: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn a_mode_reads_as_its_size_rate_and_clock() {
        let mode = ModeInfo { clock: 148_500, hdisplay: 1920, vdisplay: 1080, vrefresh: 60, ..Default::default() };
        assert_eq!(mode.to_string(), "1920x1080 at 60 Hz (148.5 MHz)");
    }

    /// The values the C macros give on x86_64 and aarch64, from the host's
    /// `/usr/include/drm`.
    #[test]
    fn opcodes_are_the_kernels() {
        assert_eq!(GETRESOURCES, 0xc040_64a0);
        assert_eq!(SETCRTC, 0xc068_64a2);
        assert_eq!(GETCONNECTOR, 0xc050_64a7);
        assert_eq!(ADDFB, 0xc01c_64ae);
        assert_eq!(RMFB, 0xc004_64af);
        assert_eq!(CREATE_DUMB, 0xc020_64b2);
        assert_eq!(DESTROY_DUMB, 0xc004_64b4);
        assert_eq!(CREATE_LEASE, 0xc018_64c6);
        assert_eq!(SET_CLIENT_CAP, 0x4010_640d);
        assert_eq!(PRIME_HANDLE_TO_FD, 0xc00c_642d);
        assert_eq!(GETPROPERTY, 0xc040_64aa);
        assert_eq!(GETPLANERESOURCES, 0xc010_64b5);
        assert_eq!(GETPLANE, 0xc020_64b6);
        assert_eq!(OBJ_GETPROPERTIES, 0xc020_64b9);
        assert_eq!(ATOMIC, 0xc038_64bc);
        assert_eq!(GETPROPBLOB, 0xc010_64ac);
        assert_eq!(CREATEPROPBLOB, 0xc010_64bd);
        assert_eq!(DESTROYPROPBLOB, 0xc004_64be);
        assert_eq!(SYNC_FILE_INFO, 0xc038_3e04);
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
        assert_eq!(size_of::<ClientCap>(), 16);
        assert_eq!(size_of::<PrimeHandle>(), 12);
        assert_eq!(size_of::<GetProperty>(), 64);
        assert_eq!(size_of::<PlaneRes>(), 16);
        assert_eq!(size_of::<GetPlane>(), 32);
        assert_eq!(size_of::<ObjProperties>(), 32);
        assert_eq!(size_of::<Atomic>(), 56);
        assert_eq!(size_of::<GetBlob>(), 16);
        assert_eq!(size_of::<CreateBlob>(), 16);
        assert_eq!(size_of::<SyncFileInfo>(), 56);
        assert_eq!(size_of::<FenceInfo>(), 80);
    }

    /// A sync file signalled when its last fence did, once all did, none failing.
    #[test]
    fn a_sync_file_signalled_with_its_last_fence() {
        let fence = |timestamp_ns| FenceInfo { timestamp_ns, ..Default::default() };
        let fences = [fence(3_000_000_007), fence(5_000), fence(4_000_000_000)];
        assert_eq!(latest(1, &fences), Some(Duration::from_nanos(4_000_000_000)));
        assert_eq!(latest(1, &fences[1..2]), Some(Duration::from_micros(5)));
        assert_eq!(latest(0, &fences), None);
        assert_eq!(latest(-5, &fences), None);
        assert_eq!(latest(1, &[]), None);
    }

    /// A vblank event is 32 bytes: its type, its length, then its payload. A short
    /// or empty read counts what is whole.
    #[test]
    fn flips_are_counted_from_the_events() {
        let event = |kind: u32| [&kind.to_ne_bytes()[..], &32u32.to_ne_bytes(), &[7; 24]].concat();
        let (flip, vblank) = (event(2), event(1));
        assert_eq!(flips(&flip), 1);
        assert_eq!(flips(&[flip.clone(), vblank.clone(), flip.clone()].concat()), 2);
        assert_eq!(flips(&vblank), 0);
        assert_eq!(flips(&[]), 0);
        assert_eq!(flips(&flip[..6]), 0);
        // Its payload cut short.
        assert_eq!(flips(&[&flip[..], &flip[..31]].concat()), 1);
        // A length too short to move on is read as the header's.
        let zero = [&2u32.to_ne_bytes()[..], &0u32.to_ne_bytes()].concat();
        assert_eq!(flips(&[zero, flip].concat()), 2);
    }

    #[test]
    fn connectors_are_named_as_the_kernel_does() {
        let named = |kind, kind_id| Connector { kind, kind_id, connection: 1, modes: vec![] }.name();
        assert_eq!(named(15, 1), "Virtual-1");
        assert_eq!(named(11, 2), "HDMI-A-2");
        assert_eq!(named(99, 1), "(unknown)-1");
    }
}
