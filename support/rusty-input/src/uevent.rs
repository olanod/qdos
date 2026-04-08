//! Kernel uevent watcher (NETLINK_KOBJECT_UEVENT).
//!
//! Listens for hotplug events directly from the kernel — no udevd needed.
//! Each datagram is a sequence of NUL-terminated `KEY=VALUE` strings, with a
//! summary line first (e.g. `add@/devices/.../input/event5`).

use alloc::string::String;
use alloc::vec::Vec;

use rustix::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::{
    AddressFamily, RecvFlags, SocketAddrAny, SocketFlags, SocketType, bind, recvfrom,
    socket_with,
};

use crate::device::DeviceId;
use crate::error::{Error, Result};

/// Kernel uevent socket. Read with [`Self::recv`] to get one event at a time.
pub struct UeventSocket {
    fd: OwnedFd,
}

impl UeventSocket {
    /// Open and bind to the kernel uevent group.
    pub fn open() -> Result<Self> {
        let fd = socket_with(
            AddressFamily::NETLINK,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            Some(netlink::KOBJECT_UEVENT),
        )
        .map_err(Error::from)?;

        // pid = 0 (kernel assigns), groups = 1 (kernel uevent group)
        let addr = SocketAddrNetlink::new(0, 1);
        bind(&fd, &addr).map_err(Error::from)?;

        Ok(Self { fd })
    }


    /// Read the next pending event. Returns `None` on EAGAIN, or when the
    /// datagram is rejected (spoofed, truncated, or unparseable) — callers
    /// should loop and try again from their async reactor.
    ///
    /// Only kernel-sent uevents are accepted (sender pid == 0). A userspace
    /// process with `CAP_NET_ADMIN` could otherwise inject fake hotplug
    /// notifications to trick us into opening arbitrary devices.
    pub fn recv(&self) -> Result<Option<Uevent>> {
        // 32 KiB — matches libudev's receive buffer. Uevents are usually a
        // few hundred bytes; TRUNC lets us detect anything larger.
        let mut buf = [0u8; 32 * 1024];
        let (n, sender) = match recvfrom(&self.fd, &mut buf[..], RecvFlags::TRUNC) {
            Ok((_, n, sender)) => (n, sender),
            Err(rustix::io::Errno::AGAIN) => return Ok(None),
            Err(e) => return Err(Error::from(e)),
        };

        // Reject spoofed uevents: only the kernel (nl_pid == 0) is trusted.
        if !sender_is_kernel(sender.as_ref()) {
            return Ok(None);
        }

        // Reject truncated datagrams: recvfrom with `MSG_TRUNC` returns the
        // real datagram length even if larger than the buffer, so compare
        // against buffer capacity to detect partial reads we can't trust.
        if n > buf.len() {
            return Ok(None);
        }

        Ok(parse_uevent(&buf[..n]))
    }
}

impl AsFd for UeventSocket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl AsRawFd for UeventSocket {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

/// True if the netlink sender is the kernel itself (pid 0).
fn sender_is_kernel(addr: Option<&SocketAddrAny>) -> bool {
    let Some(addr) = addr else { return false };
    match SocketAddrNetlink::try_from(addr.clone()) {
        Ok(nl) => nl.pid() == 0,
        Err(_) => false,
    }
}

/// A parsed uevent. We only extract the fields we care about — `ACTION`,
/// `SUBSYSTEM`, and `DEVNAME` — to keep allocations minimal.
#[derive(Debug, Clone)]
pub struct Uevent {
    pub action: UeventAction,
    pub subsystem: String,
    pub devname: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UeventAction {
    Add,
    Remove,
    Change,
    Move,
    Online,
    Offline,
    Bind,
    Unbind,
    Other,
}

impl UeventAction {
    fn from_str(s: &str) -> Self {
        match s {
            "add" => Self::Add,
            "remove" => Self::Remove,
            "change" => Self::Change,
            "move" => Self::Move,
            "online" => Self::Online,
            "offline" => Self::Offline,
            "bind" => Self::Bind,
            "unbind" => Self::Unbind,
            _ => Self::Other,
        }
    }
}

/// If a uevent refers to an `/dev/input/eventN` device, returns its id.
///
/// This lives as a free function rather than a method on [`Uevent`] because
/// it's input-subsystem-specific and `Uevent` is a generic container. Other
/// subsystems can grow their own `device_id_of` helpers without crowding
/// the core type.
pub fn input_device_id(u: &Uevent) -> Option<DeviceId> {
    if u.subsystem != "input" {
        return None;
    }
    let n = u.devname.strip_prefix("input/event")?;
    n.parse::<u32>().ok().map(DeviceId)
}

fn parse_uevent(buf: &[u8]) -> Option<Uevent> {
    // A kernel uevent is a sequence of NUL-terminated records. The first
    // record is normally a summary line like `add@/devices/.../input/event5`
    // (no `=`), followed by `KEY=VALUE` records. We identify the summary
    // by shape — records without `=` are skipped — so we don't rely on
    // position in case the kernel format ever changes.
    let mut action = None;
    let mut subsystem = None;
    let mut devname = None;

    for rec in buf.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let Ok(s) = core::str::from_utf8(rec) else { continue };
        let Some((key, value)) = s.split_once('=') else {
            continue;
        };
        match key {
            "ACTION" => action = Some(UeventAction::from_str(value)),
            "SUBSYSTEM" => subsystem = Some(String::from(value)),
            "DEVNAME" => devname = Some(String::from(value)),
            _ => {}
        }
    }

    Some(Uevent {
        action: action?,
        subsystem: subsystem?,
        devname: devname?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_add_with_summary_and_devname() {
        // Exactly what the kernel sends for the char device side of a
        // uinput keyboard creation. First record is the summary without
        // an `=`, which the shape-based skip should ignore.
        let msg = b"add@/devices/virtual/input/input7/event5\0\
                    ACTION=add\0\
                    DEVPATH=/devices/virtual/input/input7/event5\0\
                    SUBSYSTEM=input\0\
                    MAJOR=13\0\
                    MINOR=69\0\
                    DEVNAME=input/event5\0\
                    SEQNUM=4242\0";

        let u = parse_uevent(msg).expect("should parse");
        assert_eq!(u.action, UeventAction::Add);
        assert_eq!(u.subsystem, "input");
        assert_eq!(u.devname, "input/event5");
        assert_eq!(input_device_id(&u), Some(DeviceId(5)));
    }

    #[test]
    fn parses_remove() {
        let msg = b"remove@/devices/virtual/input/input7/event5\0\
                    ACTION=remove\0\
                    SUBSYSTEM=input\0\
                    DEVNAME=input/event5\0";
        let u = parse_uevent(msg).expect("should parse");
        assert_eq!(u.action, UeventAction::Remove);
    }

    #[test]
    fn rejects_missing_devname() {
        // The class-device side of the same hotplug has no DEVNAME
        // (only the child event node does). We treat it as unparseable
        // so the caller retries and picks up the next datagram.
        let msg = b"add@/devices/virtual/input/input7\0\
                    ACTION=add\0\
                    SUBSYSTEM=input\0\
                    NAME=\"test-kbd\"\0";
        assert!(parse_uevent(msg).is_none());
    }

    #[test]
    fn rejects_missing_subsystem() {
        let msg = b"add@/something\0ACTION=add\0DEVNAME=foo\0";
        assert!(parse_uevent(msg).is_none());
    }

    #[test]
    fn skips_records_without_equals_regardless_of_position() {
        // Two summary-like records, both should be skipped.
        let msg = b"add@/a\0\
                    summary-line-two\0\
                    ACTION=add\0\
                    SUBSYSTEM=input\0\
                    DEVNAME=input/event9\0";
        let u = parse_uevent(msg).expect("should parse");
        assert_eq!(input_device_id(&u), Some(DeviceId(9)));
    }

    #[test]
    fn handles_value_with_embedded_equals() {
        // `MODALIAS=input:b0003vDEAD...` has no inner '=' but other values
        // in the wild can have `=` characters — we must only split on the
        // first one.
        let msg = b"add@/a\0\
                    ACTION=add\0\
                    SUBSYSTEM=input\0\
                    DEVNAME=input/event1\0\
                    VENDOR_META=a=b=c\0";
        let u = parse_uevent(msg).expect("should parse");
        assert_eq!(u.devname, "input/event1");
    }

    #[test]
    fn non_input_subsystem_has_no_device_id() {
        let msg = b"add@/a\0\
                    ACTION=add\0\
                    SUBSYSTEM=usb\0\
                    DEVNAME=bus/usb/001/002\0";
        let u = parse_uevent(msg).expect("should parse");
        assert_eq!(u.subsystem, "usb");
        assert_eq!(input_device_id(&u), None);
    }

    #[test]
    fn malformed_devname_not_an_input_event() {
        let msg = b"add@/a\0\
                    ACTION=add\0\
                    SUBSYSTEM=input\0\
                    DEVNAME=input/mice\0";
        let u = parse_uevent(msg).expect("should parse");
        assert_eq!(input_device_id(&u), None);
    }

    #[test]
    fn empty_buffer() {
        assert!(parse_uevent(b"").is_none());
    }

    #[test]
    fn only_summary() {
        assert!(parse_uevent(b"add@/devices/foo\0").is_none());
    }
}

/// Enumerate currently-present `/dev/input/eventN` devices by reading the
/// directory. Used at startup to discover devices that existed before we
/// began listening for uevents.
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

/// Ask the kernel to re-emit `add` uevents for every existing input device.
///
/// This is the "coldplug" pattern: after opening the uevent socket, we walk
/// `/sys/class/input/` and write `"add"` to each device's `uevent` file.
/// The kernel synthesizes and broadcasts a fresh add uevent for each, which
/// our [`UeventSocket`] then receives through the normal hotplug path.
///
/// Without this, devices registered by the kernel before our daemon started
/// listening (e.g. built-in keyboards probed during module load) are
/// invisible — we miss the original add uevent and have no other way to
/// discover them.
///
/// Best-effort: returns the number of devices we successfully triggered.
/// Silently ignores missing `/sys/class/input` (e.g. no input subsystem on
/// the board yet) and failures on individual entries.
pub fn trigger_input_coldplug() -> usize {
    use rustix::fs::{Dir, Mode, OFlags};

    let Ok(dir_fd) = rustix::fs::open(
        "/sys/class/input",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return 0;
    };

    let Ok(mut dir) = Dir::read_from(&dir_fd) else {
        return 0;
    };

    let mut triggered = 0;
    while let Some(entry) = dir.next() {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_bytes();
        let Ok(name) = core::str::from_utf8(name) else {
            continue;
        };
        // Only trigger on evdev nodes — `input*` entries are the upper-level
        // `input_dev` class devices that don't have a /dev node, and `mice`
        // is not a hotplug target.
        if !name.starts_with("event") {
            continue;
        }
        if write_add_to_sysfs_uevent(name).is_ok() {
            triggered += 1;
        }
    }
    triggered
}

/// Open `/sys/class/input/<name>/uevent` for writing and push `"add\n"`.
fn write_add_to_sysfs_uevent(name: &str) -> Result<()> {
    use alloc::string::String;
    use rustix::fs::{Mode, OFlags};

    let mut path = String::with_capacity(64);
    path.push_str("/sys/class/input/");
    path.push_str(name);
    path.push_str("/uevent");

    let fd = rustix::fs::open(
        &path[..],
        OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(Error::from)?;

    rustix::io::write(&fd, b"add\n").map_err(Error::from)?;
    Ok(())
}
