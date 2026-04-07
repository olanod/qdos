//! Kernel uevent watcher (NETLINK_KOBJECT_UEVENT).
//!
//! Listens for hotplug events directly from the kernel — no udevd needed.
//! Each datagram is a sequence of NUL-terminated `KEY=VALUE` strings, with a
//! summary line first (e.g. `add@/devices/.../input/event5`).

use alloc::string::String;
use alloc::vec::Vec;

use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::{
    AddressFamily, RecvFlags, SocketFlags, SocketType, bind, recv, socket_with,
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

    /// Borrow the underlying fd for async reactor registration.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Read the next pending event. Returns `None` on EAGAIN.
    pub fn recv(&self) -> Result<Option<Uevent>> {
        let mut buf = [0u8; 8192];
        let n = match recv(&self.fd, &mut buf[..], RecvFlags::empty()) {
            Ok((_, n)) => n,
            Err(rustix::io::Errno::AGAIN) => return Ok(None),
            Err(e) => return Err(Error::from(e)),
        };
        Ok(parse_uevent(&buf[..n]))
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

impl Uevent {
    /// If this event refers to an `/dev/input/eventN` device, returns its id.
    pub fn input_event_id(&self) -> Option<DeviceId> {
        if self.subsystem != "input" {
            return None;
        }
        let n = self.devname.strip_prefix("input/event")?;
        n.parse::<u32>().ok().map(DeviceId)
    }
}

fn parse_uevent(buf: &[u8]) -> Option<Uevent> {
    // First record is a summary like "add@/devices/.../input/event5"; we
    // ignore it and rely on the KEY=VALUE records that follow.
    let mut records = buf.split(|&b| b == 0).filter(|s| !s.is_empty());
    // Skip the summary
    records.next()?;

    let mut action = None;
    let mut subsystem = None;
    let mut devname = None;

    for rec in records {
        let Ok(s) = core::str::from_utf8(rec) else { continue };
        if let Some(v) = s.strip_prefix("ACTION=") {
            action = Some(UeventAction::from_str(v));
        } else if let Some(v) = s.strip_prefix("SUBSYSTEM=") {
            subsystem = Some(String::from(v));
        } else if let Some(v) = s.strip_prefix("DEVNAME=") {
            devname = Some(String::from(v));
        }
    }

    Some(Uevent {
        action: action?,
        subsystem: subsystem?,
        devname: devname?,
    })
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
