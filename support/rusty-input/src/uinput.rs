//! Virtual input devices via `/dev/uinput`.
//!
//! Lets you create a virtual keyboard (or other device) from userspace, then
//! inject events that are indistinguishable from real hardware. Used by the
//! rusty-input test suite to exercise the full evdev reader pipeline without
//! physical devices.

use std::ffi::c_void;

use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::ioctl::{Direction, Ioctl, IoctlOutput, Opcode, opcode};

use crate::codes;
use crate::error::{Error, Result};
use crate::event::InputEvent;
use crate::sys;

const U: u8 = b'U';
const UINPUT_MAX_NAME_SIZE: usize = 80;

/// `struct input_id` (also used by uinput_setup).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

/// `struct uinput_setup` — name is a fixed 80-byte buffer.
#[repr(C)]
#[derive(Clone, Copy)]
struct UinputSetup {
    id: InputId,
    name: [u8; UINPUT_MAX_NAME_SIZE],
    ff_effects_max: u32,
}

impl Default for UinputSetup {
    fn default() -> Self {
        Self { id: InputId::default(), name: [0; UINPUT_MAX_NAME_SIZE], ff_effects_max: 0 }
    }
}

// UI_DEV_CREATE  _IO('U', 1)
const UI_DEV_CREATE: Opcode = opcode::none(U, 1);
// UI_DEV_DESTROY _IO('U', 2)
const UI_DEV_DESTROY: Opcode = opcode::none(U, 2);
// UI_DEV_SETUP   _IOW('U', 3, struct uinput_setup)
const UI_DEV_SETUP: Opcode = opcode::write::<UinputSetup>(U, 3);
// UI_SET_EVBIT  _IOW('U', 100, int)
//
// Despite the `_IOW` declaration, the uinput driver reads the value directly
// from the ioctl `arg` register (not via pointer indirection). We still
// encode the opcode as "writes an i32" so the encoded size matches what
// the kernel expects, but pass the integer value inline rather than via a
// pointer-to-int. See [`UinputIntArg`].
const UI_SET_EVBIT: Opcode = opcode::write::<i32>(U, 100);
const UI_SET_KEYBIT: Opcode = opcode::write::<i32>(U, 101);

/// Pass an `i32` as the raw ioctl `arg` value instead of via pointer.
///
/// # Safety
///
/// This is **only** valid for a very small set of uinput ioctls whose
/// kernel implementation reads the arg as an immediate integer rather than
/// dereferencing it as a pointer:
///
/// - `UI_SET_EVBIT`
/// - `UI_SET_KEYBIT`
/// - (other `UI_SET_*BIT` variants, if ever needed)
///
/// Using this wrapper with **any other opcode** is undefined behavior, so
/// it is crate-private and only reachable through
/// [`VirtualKeyboard::create`], which hard-codes the two allowed opcodes
/// above.
struct UinputIntArg<const OPCODE: Opcode> {
    value: i32,
}

impl<const OPCODE: Opcode> UinputIntArg<OPCODE> {
    fn new(value: i32) -> Self {
        Self { value }
    }
}

unsafe impl<const OPCODE: Opcode> Ioctl for UinputIntArg<OPCODE> {
    type Output = ();
    const IS_MUTATING: bool = false;

    fn opcode(&self) -> Opcode {
        OPCODE
    }

    fn as_ptr(&mut self) -> *mut c_void {
        // Smuggle the integer value through the pointer slot — the kernel
        // reads it as an immediate for the opcodes listed in this type's
        // safety contract.
        self.value as usize as *mut c_void
    }

    unsafe fn output_from_ptr(out: IoctlOutput, _ptr: *mut c_void) -> rustix::io::Result<()> {
        if out < 0 { Err(Errno::from_raw_os_error(-out)) } else { Ok(()) }
    }
}

/// Variable-length read ioctl `UI_GET_SYSNAME(len)` — returns the evdev
/// node name (e.g. `"input7/event5"`) for the just-created virtual device.
/// We use it to resolve the virtual device back to its `/dev/input/eventN`.
struct UiGetSysname<'a> {
    opcode: Opcode,
    buf: &'a mut [u8],
}

impl<'a> UiGetSysname<'a> {
    /// At most `sys::MAX_SIZE` bytes of `buf`, which its opcode says.
    fn new(buf: &'a mut [u8]) -> Self {
        let len = buf.len().min(sys::MAX_SIZE);
        let buf = buf.get_mut(..len).unwrap_or_default();
        // UI_GET_SYSNAME(len) = _IOC(_IOC_READ, 'U', 44, len)
        Self { opcode: opcode::from_components(Direction::Read, U, 44, buf.len()), buf }
    }
}

unsafe impl<'a> Ioctl for UiGetSysname<'a> {
    type Output = usize;
    const IS_MUTATING: bool = true;

    fn opcode(&self) -> Opcode {
        self.opcode
    }

    fn as_ptr(&mut self) -> *mut c_void {
        self.buf.as_mut_ptr().cast()
    }

    unsafe fn output_from_ptr(out: IoctlOutput, _ptr: *mut c_void) -> rustix::io::Result<usize> {
        if out < 0 { Err(Errno::from_raw_os_error(-out)) } else { Ok(out as usize) }
    }
}

/// A virtual keyboard. Destroyed automatically on drop.
pub struct VirtualKeyboard {
    fd: OwnedFd,
    /// The `eventN` index the kernel allocated for this device, or `None` if
    /// we couldn't parse it from `UI_GET_SYSNAME`.
    event_index: Option<u32>,
}

impl VirtualKeyboard {
    /// Create a virtual keyboard that supports a broad set of keys.
    ///
    /// Returns after the device has been registered with the kernel, but the
    /// corresponding `/dev/input/eventN` node may take a few milliseconds to
    /// appear — callers should give it a brief grace period before opening.
    pub fn create(name: &str) -> Result<Self> {
        let fd = rustix::fs::open("/dev/uinput", OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
            .map_err(Error::from)?;

        // Enable EV_KEY capability
        unsafe {
            rustix::ioctl::ioctl(&fd, UinputIntArg::<{ UI_SET_EVBIT }>::new(codes::EV_KEY as i32))
                .map_err(Error::from)?;
        }

        // Enable the full set of keys rusty-input's classifier looks for,
        // plus the text keys.
        let keys: &[u16] = &[
            codes::KEY_ESC,
            codes::KEY_1,
            codes::KEY_2,
            codes::KEY_3,
            codes::KEY_4,
            codes::KEY_5,
            codes::KEY_6,
            codes::KEY_7,
            codes::KEY_8,
            codes::KEY_9,
            codes::KEY_0,
            codes::KEY_MINUS,
            codes::KEY_EQUAL,
            codes::KEY_BACKSPACE,
            codes::KEY_TAB,
            codes::KEY_Q,
            codes::KEY_W,
            codes::KEY_E,
            codes::KEY_R,
            codes::KEY_T,
            codes::KEY_Y,
            codes::KEY_U,
            codes::KEY_I,
            codes::KEY_O,
            codes::KEY_P,
            codes::KEY_LEFTBRACE,
            codes::KEY_RIGHTBRACE,
            codes::KEY_ENTER,
            codes::KEY_LEFTCTRL,
            codes::KEY_A,
            codes::KEY_S,
            codes::KEY_D,
            codes::KEY_F,
            codes::KEY_G,
            codes::KEY_H,
            codes::KEY_J,
            codes::KEY_K,
            codes::KEY_L,
            codes::KEY_SEMICOLON,
            codes::KEY_APOSTROPHE,
            codes::KEY_GRAVE,
            codes::KEY_LEFTSHIFT,
            codes::KEY_BACKSLASH,
            codes::KEY_Z,
            codes::KEY_X,
            codes::KEY_C,
            codes::KEY_V,
            codes::KEY_B,
            codes::KEY_N,
            codes::KEY_M,
            codes::KEY_COMMA,
            codes::KEY_DOT,
            codes::KEY_SLASH,
            codes::KEY_RIGHTSHIFT,
            codes::KEY_LEFTALT,
            codes::KEY_SPACE,
            codes::KEY_CAPSLOCK,
            codes::KEY_F1,
            codes::KEY_F2,
            codes::KEY_F3,
            codes::KEY_F4,
            codes::KEY_F5,
            codes::KEY_F6,
            codes::KEY_F7,
            codes::KEY_F8,
            codes::KEY_F9,
            codes::KEY_F10,
            codes::KEY_F11,
            codes::KEY_F12,
            codes::KEY_RIGHTCTRL,
            codes::KEY_RIGHTALT,
            codes::KEY_HOME,
            codes::KEY_UP,
            codes::KEY_PAGEUP,
            codes::KEY_LEFT,
            codes::KEY_RIGHT,
            codes::KEY_END,
            codes::KEY_DOWN,
            codes::KEY_PAGEDOWN,
            codes::KEY_INSERT,
            codes::KEY_DELETE,
            codes::KEY_LEFTMETA,
            codes::KEY_RIGHTMETA,
        ];
        for &key in keys {
            unsafe {
                rustix::ioctl::ioctl(&fd, UinputIntArg::<{ UI_SET_KEYBIT }>::new(key as i32)).map_err(Error::from)?;
            }
        }

        // Populate uinput_setup and register
        let mut setup = UinputSetup {
            id: InputId {
                bustype: 0x03, // BUS_USB
                vendor: 0xdead,
                product: 0xbeef,
                version: 1,
            },
            ..UinputSetup::default()
        };
        // At most all but the last byte, which stays NUL.
        for (to, from) in setup.name.iter_mut().take(UINPUT_MAX_NAME_SIZE - 1).zip(name.bytes()) {
            *to = from;
        }

        unsafe {
            rustix::ioctl::ioctl(&fd, rustix::ioctl::Setter::<{ UI_DEV_SETUP }, UinputSetup>::new(setup))
                .map_err(Error::from)?;

            rustix::ioctl::ioctl(&fd, rustix::ioctl::NoArg::<{ UI_DEV_CREATE }>::new()).map_err(Error::from)?;
        }

        // Resolve the /dev/input/eventN index
        let event_index = sys_name_to_event_index(&fd);

        Ok(Self { fd, event_index })
    }

    /// The `eventN` index the kernel allocated, if resolvable.
    pub fn event_index(&self) -> Option<u32> {
        self.event_index
    }

    /// Emit a single `EV_KEY` event followed by an `EV_SYN` report.
    pub fn press(&self, key: u16) -> Result<()> {
        self.write_event(codes::EV_KEY, key, 1)?;
        self.write_event(codes::EV_SYN, codes::SYN_REPORT, 0)
    }

    /// Emit a key release + sync.
    pub fn release(&self, key: u16) -> Result<()> {
        self.write_event(codes::EV_KEY, key, 0)?;
        self.write_event(codes::EV_SYN, codes::SYN_REPORT, 0)
    }

    /// Press and then release a key. Each action ends with a sync report.
    pub fn tap(&self, key: u16) -> Result<()> {
        self.press(key)?;
        self.release(key)
    }

    fn write_event(&self, kind: u16, code: u16, value: i32) -> Result<()> {
        let ev = InputEvent { tv_sec: 0, tv_usec: 0, kind, code, value };
        rustix::io::write(self.fd.as_fd(), &ev.to_bytes()).map(|_| ()).map_err(Error::from)
    }
}

impl Drop for VirtualKeyboard {
    fn drop(&mut self) {
        unsafe {
            let _ = rustix::ioctl::ioctl(self.fd.as_fd(), rustix::ioctl::NoArg::<{ UI_DEV_DESTROY }>::new());
        }
    }
}

fn sys_name_to_event_index(fd: &impl AsFd) -> Option<u32> {
    // UI_GET_SYSNAME returns e.g. "input7\0" — the leaf directory under
    // /sys/devices/virtual/input/. From there the corresponding eventN is
    // the single `eventN` child directory.
    let mut buf = [0u8; 128];
    let n = unsafe { rustix::ioctl::ioctl(fd.as_fd(), UiGetSysname::new(&mut buf)) }.ok()?;
    let sys_name = std::str::from_utf8(buf.get(..n)?.split(|&b| b == 0).next()?).ok()?;

    // Find the eventN entry under /sys/devices/virtual/input/<sys_name>/
    let path = String::from("/sys/devices/virtual/input/") + sys_name;
    let dir_fd =
        rustix::fs::open(&path[..], OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).ok()?;
    for entry in rustix::fs::Dir::read_from(&dir_fd).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().to_bytes();
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        if let Some(idx) = name.strip_prefix("event")
            && let Ok(idx) = idx.parse::<u32>()
        {
            return Some(idx);
        }
    }
    None
}
