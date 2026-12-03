//! evdev device: opens `/dev/input/eventN`, queries capabilities, classifies.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use rustix::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use rustix::fs::{FileType, Mode, OFlags};

use crate::codes;
use crate::error::{Error, Result};
use crate::sys::{self, ReadBytes, read_bytes};

/// Stable identifier for an open device. Currently the kernel `eventN` index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub u32);

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "event{}", self.0)
    }
}

/// Coarse classification used to decide what events a device emits and
/// where they should be routed (keyboard input vs pointer vs touch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Keyboard,
    Mouse,
    Touchpad,
    Touchscreen,
    Gamepad,
    /// Has EV_KEY but doesn't fit any narrower category — power button,
    /// lid switch, etc.
    Buttons,
    /// Nothing recognizable.
    Other,
}

/// Static metadata about a device. Cheap to clone.
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: String,
    pub kind: DeviceKind,
}

/// An opened evdev device.
pub struct Device {
    info: DeviceInfo,
    fd: OwnedFd,
}

impl Device {
    /// Open `/dev/input/eventN`, as [`open`] does, and read its name and kind.
    pub fn open(id: DeviceId) -> Result<Self> {
        Self::from_fd(id, open(id)?)
    }

    /// The device `fd` is open on, which the caller knows as `id`: its name
    /// and kind are read through `fd`.
    pub fn from_fd(id: DeviceId, fd: OwnedFd) -> Result<Self> {
        let name = read_name(fd.as_fd())?;
        let kind = classify(fd.as_fd())?;

        Ok(Self {
            info: DeviceInfo { id, name, kind },
            fd,
        })
    }

    pub fn info(&self) -> &DeviceInfo {
        &self.info
    }

    /// Drain pending events. Returns the events read in this call; an empty
    /// slice means the device is currently quiet (EAGAIN).
    ///
    /// `Device` implements [`AsFd`] so you can register it with an async
    /// reactor (e.g. `tokio::io::unix::AsyncFd`) for readiness notifications,
    /// then call this method to drain the socket.
    pub fn read_pending(&self, out: &mut [sys::InputEvent]) -> Result<usize> {
        let mut n = 0;
        while n < out.len() {
            match sys::read_event(&self.fd)? {
                Some(ev) => {
                    out[n] = ev;
                    n += 1;
                }
                None => break,
            }
        }
        Ok(n)
    }
}

impl AsFd for Device {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl AsRawFd for Device {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

/// Open `/dev/input/eventN` read-only, non-blocking and close-on-exec, and
/// nothing more: no ioctl, no read.
///
/// Uses `O_NOFOLLOW` to refuse symlinks and validates via `fstat` that
/// the opened fd points at a character device — this protects against
/// an attacker replacing a device node with a symlink or regular file
/// to get us to read arbitrary content.
pub fn open(id: DeviceId) -> Result<OwnedFd> {
    let mut path_buf = [0u8; EVENT_PATH_BUF];
    let path = format_event_path(&mut path_buf, id.0);
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(Error::from)?;

    // Confirm we actually opened a character device. Guards against
    // someone having replaced /dev/input/eventN with a regular file
    // or fifo between enumeration and open.
    let stat = rustix::fs::fstat(&fd).map_err(Error::from)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::CharacterDevice {
        return Err(Error::NotACharacterDevice);
    }
    Ok(fd)
}

/// `EVIOCREVOKE`: from now on every descriptor of the open file `fd` is on,
/// in any process, fails with `ENODEV`, and a grab through it is released.
/// Fails with [`Error::Disconnected`] if it was already revoked.
pub fn revoke(fd: impl AsFd) -> Result<()> {
    sys::revoke(fd.as_fd())
}

/// Prefix of every `/dev/input/eventN` path.
const EVENT_PATH_PREFIX: &[u8] = b"/dev/input/event";

/// Maximum decimal digits required for a `u32` (u32::MAX = 4294967295 → 10).
const U32_MAX_DIGITS: usize = 10;

/// Fixed buffer size sufficient for `EVENT_PATH_PREFIX` + the longest
/// decimal representation of a `u32`.
const EVENT_PATH_BUF: usize = EVENT_PATH_PREFIX.len() + U32_MAX_DIGITS;

/// Format `"/dev/input/eventN"` into a fixed-size buffer. The buffer is
/// sized exactly to the worst case, so the assert never fires in practice
/// but guards against future widening of [`DeviceId`]'s inner type.
fn format_event_path(buf: &mut [u8; EVENT_PATH_BUF], idx: u32) -> &str {
    buf[..EVENT_PATH_PREFIX.len()].copy_from_slice(EVENT_PATH_PREFIX);

    let mut tmp = [0u8; U32_MAX_DIGITS];
    let mut n = idx;
    let mut len = 0;
    if n == 0 {
        tmp[0] = b'0';
        len = 1;
    } else {
        while n > 0 {
            tmp[len] = b'0' + (n % 10) as u8;
            n /= 10;
            len += 1;
        }
    }
    for i in 0..len {
        buf[EVENT_PATH_PREFIX.len() + i] = tmp[len - 1 - i];
    }
    let total = EVENT_PATH_PREFIX.len() + len;
    // Safety: bytes written are ASCII (the prefix is ASCII, `tmp` contains
    // only `'0'..='9'`), so the slice is valid UTF-8.
    unsafe { core::str::from_utf8_unchecked(&buf[..total]) }
}

fn read_name(fd: BorrowedFd<'_>) -> Result<String> {
    let mut buf = [0u8; 256];
    let n = read_bytes(fd, ReadBytes::name(&mut buf))?;
    // The kernel includes a trailing NUL — strip it and any trailing zeroes.
    let end = buf[..n].iter().position(|&b| b == 0).unwrap_or(n);
    Ok(String::from_utf8_lossy(&buf[..end]).into_owned())
}

fn classify(fd: BorrowedFd<'_>) -> Result<DeviceKind> {
    // Supported event types
    let mut ev_bits = [0u8; 4]; // EV_MAX = 0x1f, fits in 4 bytes
    read_bytes(fd, ReadBytes::supported_event_types(&mut ev_bits))?;

    let has_key = sys::bit_set(&ev_bits, codes::EV_KEY as usize);
    let has_rel = sys::bit_set(&ev_bits, codes::EV_REL as usize);
    let has_abs = sys::bit_set(&ev_bits, codes::EV_ABS as usize);

    // Read EV_KEY bitmap if present
    if has_key {
        let mut key_bits = [0u8; (codes::KEY_CNT + 7) / 8];
        read_bytes(fd, ReadBytes::supported_codes(codes::EV_KEY as u8, &mut key_bits))?;

        let has_letters = sys::bit_set(&key_bits, codes::KEY_A as usize)
            && sys::bit_set(&key_bits, codes::KEY_Z as usize);
        let has_btn_left = sys::bit_set(&key_bits, codes::BTN_LEFT as usize);
        let has_btn_touch = sys::bit_set(&key_bits, codes::BTN_TOUCH as usize);
        let has_btn_finger = sys::bit_set(&key_bits, codes::BTN_TOOL_FINGER as usize);
        let has_btn_gamepad = sys::bit_set(&key_bits, codes::BTN_GAMEPAD as usize);

        if has_btn_gamepad {
            return Ok(DeviceKind::Gamepad);
        }
        if has_letters {
            return Ok(DeviceKind::Keyboard);
        }
        if has_btn_touch && has_abs {
            // Distinguish touchpad (has BTN_TOOL_FINGER) from touchscreen
            return Ok(if has_btn_finger {
                DeviceKind::Touchpad
            } else {
                DeviceKind::Touchscreen
            });
        }
        if has_btn_left && has_rel {
            return Ok(DeviceKind::Mouse);
        }
        return Ok(DeviceKind::Buttons);
    }

    Ok(DeviceKind::Other)
}

/// The `/dev/input/eventN` devices present, in order.
pub fn enumerate_input_devices() -> Result<Vec<DeviceId>> {
    use rustix::fs::{Dir, Mode, OFlags};

    let dir_fd = rustix::fs::open(
        "/dev/input",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(Error::from)?;

    let mut dir = Dir::read_from(&dir_fd).map_err(Error::from)?;
    let mut out = Vec::new();
    while let Some(entry) = dir.next() {
        let entry = entry.map_err(Error::from)?;
        let name = entry.file_name().to_bytes();
        let Ok(name) = core::str::from_utf8(name) else {
            continue;
        };
        if let Some(idx) = name.strip_prefix("event")
            && let Ok(idx) = idx.parse::<u32>()
        {
            out.push(DeviceId(idx));
        }
    }
    out.sort_unstable();
    Ok(out)
}
