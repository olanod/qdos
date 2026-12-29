//! `rusty-usb`: the few usbfs ioctls qdos calls, by hand, with the layouts of the
//! kernel's `usbdevice_fs.h`. No `libusb`.
//!
//! A file of a device, `/dev/bus/usb/<bus>/<device>`, claims interfaces from their
//! kernel drivers, and may then drop the privilege to claim any other: the system
//! hands such a file to an app. Claims and privileges belong to the open file, and
//! so to every copy of it.

#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    collections::BTreeMap,
    ffi::c_void,
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::Path,
    ptr::{self, NonNull},
    time::Duration,
};

use rustix::{
    fs::{FileType, Mode, OFlags},
    io::Errno,
    ioctl::{Opcode, Updater, opcode},
};

/// Opens a device read-write and close-on-exec, and refuses a symbolic link or
/// anything but a character device.
pub fn open(path: impl AsRef<Path>) -> io::Result<OwnedFd> {
    let device = rustix::fs::open(path.as_ref(), OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW, Mode::empty())?;
    if FileType::from_raw_mode(rustix::fs::fstat(&device)?.st_mode) != FileType::CharacterDevice {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a character device"));
    }
    Ok(device)
}

/// Claims `interface` for `device`'s open file, from the driver that has it, if any.
pub fn claim(device: impl AsFd, interface: u8) -> io::Result<()> {
    let mut claim = DisconnectClaim { interface: interface.into(), flags: 0, driver: [0; 256] };
    // SAFETY: the struct DISCONNECT_CLAIM takes.
    unsafe { update::<DISCONNECT_CLAIM, _>(device.as_fd(), &mut claim) }
}

/// Lets the open file of `device` claim no interface but `interfaces`, for good:
/// no other ioctl that detaches a driver, and no `USBDEVFS_IOCTL`. A second call
/// narrows the interfaces further.
pub fn drop_privileges(device: impl AsFd, interfaces: &[u8]) -> io::Result<()> {
    let mut mask = 0u32;
    for &interface in interfaces {
        mask |= 1u32.checked_shl(interface.into()).ok_or(io::ErrorKind::InvalidInput)?;
    }
    // SAFETY: the u32 DROP_PRIVILEGES takes.
    unsafe { update::<DROP_PRIVILEGES, _>(device.as_fd(), &mut mask) }
}

/// Releases `interface`, which the open file of `device` claimed: its transfers end.
pub fn release(device: impl AsFd, interface: u8) -> io::Result<()> {
    let mut interface = u32::from(interface);
    // SAFETY: the u32 RELEASEINTERFACE takes.
    unsafe { update::<RELEASEINTERFACE, _>(device.as_fd(), &mut interface) }
}

/// Whether an open file of usbfs, not another driver nor none, has `interface` of `device`: no more, once the kernel
/// has reset the device, as at the end of a deep sleep. Waits until such a reset is over.
pub fn is_claimed(device: impl AsFd, interface: u8) -> io::Result<bool> {
    let mut has = GetDriver { interface: interface.into(), driver: [0; 256] };
    // SAFETY: the struct GETDRIVER takes, and writes the driver's name into.
    match unsafe { update::<GETDRIVER, _>(device.as_fd(), &mut has) } {
        Err(e) if Errno::from_io_error(&e) == Some(Errno::NODATA) => Ok(false),
        done => done.map(|()| has.driver.starts_with(b"usbfs\0")),
    }
}

/// The device's descriptors: its device descriptor, then each configuration's, as
/// the device gave them.
pub fn descriptors(device: impl AsFd) -> io::Result<Vec<u8>> {
    let mut descriptors = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        match rustix::io::pread(device.as_fd(), &mut chunk, descriptors.len() as u64)? {
            0 => return Ok(descriptors),
            read => descriptors.extend(chunk.get(..read).unwrap_or_default()),
        }
    }
}

/// Sends `data` to the OUT endpoint `endpoint`, waiting at most `timeout`.
pub fn write(device: impl AsFd, endpoint: u8, data: &[u8], timeout: Duration) -> io::Result<()> {
    let mut transfer = BulkTransfer {
        endpoint: endpoint.into(),
        length: u32::try_from(data.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?,
        timeout: u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX),
        data: data.as_ptr().cast_mut().cast(),
    };
    // SAFETY: the struct BULK takes; the kernel only reads `data`, of `length` bytes.
    unsafe { update::<BULK, _>(device.as_fd(), &mut transfer) }
}

/// Whether `e`, of a call on a device's file, says the device or the interface is
/// gone: unplugged, taken back, or reset by the kernel, which takes the claims. A transfer queued after
/// that has the kernel try to claim the interface again, which the file may not any more: `EACCES`; or
/// another driver has it by then: `EBUSY`.
pub fn gone(e: &io::Error) -> bool {
    matches!(Errno::from_io_error(e), Some(Errno::NODEV | Errno::SHUTDOWN | Errno::NOENT | Errno::ACCESS | Errno::BUSY))
}

/// How many transfers in a row of an endpoint may fail before a `Reader` gives up.
const FAILURES: u32 = 100;

/// Reads interrupt IN endpoints through transfers kept queued, so that as many can
/// complete as there are before any is read. A transfer ends with a packet shorter
/// than its endpoint's, or once full. Once one has, `poll` reports `POLLOUT` on its
/// file; `POLLHUP` once the device is gone.
///
/// It must be the only submitter of transfers on its open file: the kernel writes a
/// transfer's result through the pointers its submitter gave, and hands any of the
/// file's transfers to whoever reaps.
pub struct Reader {
    /// Closed before `urbs` is freed. The kernel writes into a transfer's memory
    /// only as it is reaped, which only this file does here: no other copy of it
    /// in this process is made, and the system's never reaps.
    device: OwnedFd,
    urbs: Urbs,
    /// The transfers that failed in a row, by endpoint.
    failures: BTreeMap<u8, u32>,
}

/// The transfers a [`Reader`] keeps queued on an interrupt IN endpoint: the
/// endpoint's address, how many, and of how many bytes.
pub struct Queue {
    pub address: u8,
    pub transfers: usize,
    pub length: usize,
}

/// The transfers' memory, from `Box::into_raw`: the kernel holds their addresses
/// while they are queued.
struct Urbs(Vec<NonNull<Slot>>);

impl Drop for Urbs {
    fn drop(&mut self) {
        for slot in self.0.drain(..) {
            // SAFETY: from `Box::into_raw`, and the file that could reap it is closed.
            drop(unsafe { Box::from_raw(slot.as_ptr()) });
        }
    }
}

/// A transfer, at the address the kernel gives back when it is reaped, and the
/// memory it reads into.
#[repr(C)]
struct Slot {
    urb: Urb,
    buffer: Box<[u8]>,
}

impl Reader {
    /// Queues the transfers of each of `queues`, on interrupt IN endpoints of
    /// `device`.
    pub fn new(device: OwnedFd, queues: &[Queue]) -> io::Result<Reader> {
        let mut urbs = Urbs(Vec::new());
        for &Queue { address, transfers, length } in queues {
            i32::try_from(length).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            urbs.0.extend((0..transfers).map(|_| {
                let urb = Urb { endpoint: address, ..Urb::default() };
                NonNull::from(Box::leak(Box::new(Slot { urb, buffer: vec![0; length].into() })))
            }));
        }
        let reader = Reader { device, urbs, failures: BTreeMap::new() };
        for &slot in &reader.urbs.0 {
            reader.submit(slot)?;
        }
        Ok(reader)
    }

    /// Hands the endpoint and the data of each transfer done to `each`, in order,
    /// and queues the transfer again. One that failed is queued again too, up to
    /// `FAILURES` in a row of its endpoint. Fails once the device is gone
    /// ([`gone`]), or that many of an endpoint failed.
    pub fn read(&mut self, mut each: impl FnMut(u8, &[u8])) -> io::Result<()> {
        loop {
            let mut done: *mut c_void = ptr::null_mut();
            // SAFETY: the pointer REAPURBNDELAY writes; it writes a transfer's
            // status and data into its slot.
            match unsafe { update::<REAPURBNDELAY, _>(self.device.as_fd(), &mut done) } {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                reaped => reaped?,
            }
            let slot = *self.urbs.0.iter().find(|slot| slot.as_ptr().cast::<c_void>() == done).ok_or_else(|| {
                io::Error::other("the kernel reaped a transfer that is not this reader's")
            })?;
            // SAFETY: reaped, the slot is the process's again until it is queued.
            let Slot { urb, buffer } = unsafe { slot.as_ref() };
            let failures = self.failures.entry(urb.endpoint).or_default();
            if urb.status == 0 {
                *failures = 0;
                each(urb.endpoint, buffer.get(..usize::try_from(urb.actual_length).unwrap_or(0)).unwrap_or_default());
            } else {
                let failed = io::Error::from_raw_os_error(-urb.status);
                *failures += 1;
                if gone(&failed) || *failures >= FAILURES {
                    return Err(failed);
                }
            }
            self.submit(slot)?;
        }
    }

    fn submit(&self, slot: NonNull<Slot>) -> io::Result<()> {
        let slot = slot.as_ptr();
        // SAFETY: the slot is not queued, and stays allocated until the file is
        // closed; the kernel copies the URB and keeps its address and its buffer's.
        unsafe {
            let buffer = &mut (*slot).buffer;
            (*slot).urb = Urb {
                kind: INTERRUPT,
                // Its endpoint since `new`: the kernel leaves it as it is.
                endpoint: (*slot).urb.endpoint,
                // Checked in `new`.
                buffer_length: buffer.len() as i32,
                buffer: NonNull::new(buffer.as_mut_ptr().cast()),
                ..Urb::default()
            };
            update::<SUBMITURB, _>(self.device.as_fd(), &mut (*slot).urb)
        }
    }
}

impl AsFd for Reader {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.device.as_fd()
    }
}

/// `struct usbdevfs_urb`, without isochronous packets.
#[derive(Default)]
#[repr(C)]
struct Urb {
    kind: u8,
    endpoint: u8,
    status: i32,
    flags: u32,
    buffer: Option<NonNull<c_void>>,
    buffer_length: i32,
    actual_length: i32,
    start_frame: i32,
    packets: i32,
    error_count: i32,
    signal: u32,
    context: Option<NonNull<c_void>>,
}

/// `USBDEVFS_URB_TYPE_INTERRUPT`.
const INTERRUPT: u8 = 1;

#[repr(C)]
struct BulkTransfer {
    endpoint: u32,
    length: u32,
    timeout: u32,
    data: *mut c_void,
}

#[repr(C)]
struct GetDriver {
    interface: u32,
    driver: [u8; 256],
}

#[repr(C)]
struct DisconnectClaim {
    interface: u32,
    flags: u32,
    driver: [u8; 256],
}

/// Runs ioctl `OPCODE` on `value`. Not repeated when interrupted.
///
/// # Safety
/// `T` is what `OPCODE` takes, and its pointers are valid for what the ioctl does
/// with them.
unsafe fn update<const OPCODE: Opcode, T>(device: BorrowedFd, value: &mut T) -> io::Result<()> {
    // SAFETY: as the caller ensures.
    match unsafe { rustix::ioctl::ioctl(device, Updater::<OPCODE, T>::new(value)) } {
        Err(Errno::AGAIN) => Err(io::ErrorKind::WouldBlock.into()),
        done => Ok(done?),
    }
}

const U: u8 = b'U';
const BULK: Opcode = opcode::read_write::<BulkTransfer>(U, 2);
const GETDRIVER: Opcode = opcode::write::<GetDriver>(U, 8);
const SUBMITURB: Opcode = opcode::read::<Urb>(U, 10);
const REAPURBNDELAY: Opcode = opcode::write::<*mut c_void>(U, 13);
const RELEASEINTERFACE: Opcode = opcode::read::<u32>(U, 16);
const DISCONNECT_CLAIM: Opcode = opcode::read::<DisconnectClaim>(U, 27);
const DROP_PRIVILEGES: Opcode = opcode::write::<u32>(U, 30);

#[cfg(test)]
mod tests {
    use super::*;

    /// The opcodes of `usbdevice_fs.h` on a 64-bit Linux.
    #[test]
    fn the_opcodes_are_the_kernels() {
        assert_eq!(
            [BULK, GETDRIVER, SUBMITURB, REAPURBNDELAY, RELEASEINTERFACE, DISCONNECT_CLAIM, DROP_PRIVILEGES],
            [0xC018_5502, 0x4104_5508, 0x8038_550A, 0x4008_550D, 0x8004_5510, 0x8108_551B, 0x4004_551E]
        );
    }
}
