//! The hardware watchdog, which resets the machine unless it is fed. What it does
//! at each ending: docs/research/watchdog.md.

use std::{ffi::{CStr, c_int}, time::Duration};

use rustix::{
    fd::OwnedFd,
    fs::{Mode, OFlags, open as open_file},
    io::write,
    ioctl::{Getter, Opcode, Updater, ioctl, opcode},
};
use tracing::{info, warn};

/// Asked of the driver: inside the range of every board's.
const TIMEOUT: c_int = 10;

/// `struct watchdog_info`, and the requests of `linux/watchdog.h` used here.
#[repr(C)]
struct Info {
    _options: u32,
    _firmware_version: u32,
    identity: [u8; 32],
}
const GET_SUPPORT: Opcode = opcode::read::<Info>(b'W', 0);
const GET_BOOT_STATUS: Opcode = opcode::read::<c_int>(b'W', 2);
const SET_TIMEOUT: Opcode = opcode::read_write::<c_int>(b'W', 6);
const GET_TIMEOUT: Opcode = opcode::read::<c_int>(b'W', 7);
/// In the boot status: the watchdog reset the machine.
const CARD_RESET: c_int = 0x20;

/// The open watchdog, which runs from the open on. Closing it without `stop` leaves
/// it running: a killed or crashed system process resets the machine unless the
/// supervisor ends it within one timeout.
pub struct Device {
    fd: OwnedFd,
    timeout: Duration,
}

/// Opens the watchdog with a timeout of 10 s if the driver grants it, else its own.
/// None if there is none.
pub fn open() -> Option<Device> {
    // Close-on-exec: the user process must not inherit it.
    let fd = match open_file("/dev/watchdog", OFlags::WRONLY | OFlags::CLOEXEC, Mode::empty()) {
        Ok(fd) => fd,
        Err(e) => {
            warn!("No watchdog: a hang will not reset the machine ({e})");
            return None;
        }
    };
    // SAFETY: WDIOC_GETBOOTSTATUS writes an int.
    let status = unsafe { ioctl(&fd, Getter::<GET_BOOT_STATUS, c_int>::new()) };
    if status.is_ok_and(|status| status & CARD_RESET != 0) {
        warn!("The last boot ended in a watchdog reset");
    }
    // The driver writes back what it granted; if it refuses, it keeps its own.
    let mut granted = TIMEOUT;
    // SAFETY: WDIOC_SETTIMEOUT reads and writes an int.
    let set = unsafe { ioctl(&fd, Updater::<SET_TIMEOUT, c_int>::new(&mut granted)) };
    // SAFETY: WDIOC_GETTIMEOUT writes an int.
    let timeout = set.map(|()| granted).or_else(|_| unsafe { ioctl(&fd, Getter::<GET_TIMEOUT, c_int>::new()) });
    let Some(secs) = timeout.ok().and_then(|secs| u64::try_from(secs).ok()).filter(|&secs| secs > 0) else {
        stop(fd);
        warn!("No watchdog: a hang will not reset the machine (its timeout is unknown)");
        return None;
    };
    // SAFETY: WDIOC_GETSUPPORT writes a `struct watchdog_info`.
    let info = unsafe { ioctl(&fd, Getter::<GET_SUPPORT, Info>::new()) };
    let identity = info.map_or(String::new(), |info| {
        let name = CStr::from_bytes_until_nul(&info.identity).map_or(&info.identity[..], CStr::to_bytes);
        String::from_utf8_lossy(name).into_owned()
    });
    info!("Watchdog {identity}: {secs} s");
    Some(Device { fd, timeout: Duration::from_secs(secs) })
}

/// Writes the magic character, which has the driver stop the timer at the close.
fn stop(fd: OwnedFd) {
    if let Err(e) = write(&fd, b"V") {
        warn!("Stopping the watchdog failed, it runs on: {e}");
    }
}

impl crate::system::Watchdog for Device {
    fn timeout(&self) -> Duration {
        self.timeout
    }

    fn feed(&self) {
        // Any byte but the magic one.
        if let Err(e) = write(&self.fd, &[0]) {
            warn!("Feeding the watchdog failed: {e}");
        }
    }

    fn stop(self) {
        stop(self.fd);
    }
}
