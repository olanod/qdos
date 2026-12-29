//! Glasses given to an app: a usbfs file of their USB device that holds the
//! interfaces their model names (`glasses::Model::interfaces`), opened for the app,
//! and taken back.

use std::{fs, io, os::fd::OwnedFd, path::Path, thread, time::Duration};

use glasses::Model;

/// Where sysfs lists the USB devices and their interfaces.
pub const DEVICES: &str = "/sys/bus/usb/devices";

/// Opens the glasses whose device is `name` in sysfs: the file to hold, and a copy
/// of it to send.
///
/// The file claims the model's interfaces, from the drivers that have them, and
/// drops the privileges to claim any other, to detach a driver (`USBDEVFS_IOCTL`,
/// `USBDEVFS_DISCONNECT_CLAIM`) and to reset the device while another driver holds
/// one of its interfaces. usbfs still lets it send the device any control request
/// not to an interface or endpoint it does not hold: a vendor's requests, and
/// standard ones to the device itself, `SET_CONFIGURATION` and `SET_ADDRESS` among
/// them; and reset the device while no other driver holds an interface.
///
/// A file of a usbfs device signals the thread that opened it when the device goes
/// (`USBDEVFS_DISCSIGNAL`, with any signal, the opener's credentials, and no check
/// of dropped privileges). So it is opened on a thread of its own, whose task is
/// gone when this returns: the kernel finds none for its pid, and sends nothing
/// (`kill_pid_usb_asyncio`, `-ESRCH`).
pub fn open(name: &str) -> io::Result<(OwnedFd, OwnedFd)> {
    let device = Path::new(DEVICES).join(name);
    let number = |file: &str| -> io::Result<u16> {
        let read = fs::read_to_string(device.join(file))?;
        read.trim().parse().map_err(|_| io::ErrorKind::InvalidData.into())
    };
    let path = format!("/dev/bus/usb/{:03}/{:03}", number("busnum")?, number("devnum")?);
    let opener = thread::spawn(move || -> io::Result<(OwnedFd, i32)> {
        let file = rusty_usb::open(path)?;
        let interfaces = model(&file)?.interfaces();
        for interface in interfaces {
            rusty_usb::claim(&file, interface)?;
        }
        rusty_usb::drop_privileges(&file, &interfaces)?;
        Ok((file, rustix::thread::gettid().as_raw_nonzero().get()))
    });
    let (file, tid) = opener.join().map_err(|_| io::Error::other("the thread that opens glasses panicked"))??;
    // A joined thread's task can outlive the join by a moment: its pid goes with it.
    let task = format!("/proc/self/task/{tid}");
    for _ in 0..1000 {
        if !Path::new(&task).exists() {
            return Ok((file.try_clone()?, file));
        }
        thread::sleep(Duration::from_millis(1));
    }
    Err(io::Error::other("the thread that opened glasses did not go"))
}

/// Takes the interfaces of the glasses `file`, from [`open`], back from it, and so
/// from every copy of it: the file may claim none any more, and releases them.
pub fn revoke(file: &OwnedFd) -> io::Result<()> {
    // The privileges first, whatever the device says it is, so that no interface is
    // claimed again; then each interface, whatever another's release did. The
    // first error is told.
    let dropped = tolerated(rusty_usb::drop_privileges(file, &[]));
    let released = model(file).and_then(|model| {
        let released = model.interfaces().map(|interface| tolerated(rusty_usb::release(file, interface)));
        released.into_iter().collect()
    });
    dropped.and(tolerated(released))
}

/// Whether the interfaces of the glasses `file`, from [`open`], were taken from it though they are still plugged in, as
/// the kernel does to reset them: at the end of a deep sleep, or if their port fails. Only
/// another file can claim them then: a driver of the kernel's has them again, and this one may push none out any more.
pub fn lost(file: &OwnedFd) -> bool {
    model(file).is_ok_and(|model| {
        model.interfaces().iter().any(|&interface| matches!(rusty_usb::is_claimed(file, interface), Ok(false)))
    })
}

/// `done`, but for a device gone, or an interface released already.
fn tolerated(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(e) if rusty_usb::gone(&e) || e.raw_os_error() == Some(rustix::io::Errno::INVAL.raw_os_error()) => Ok(()),
        done => done,
    }
}

/// The model of the device of `file`, by the ids in its device descriptor: the
/// device at a bus and number may not be the one sysfs named a moment before.
fn model(file: &OwnedFd) -> io::Result<&'static Model> {
    let ids = glasses::usb::ids(&rusty_usb::descriptors(file)?);
    ids.and_then(|(vendor, product)| glasses::model(vendor, product))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not glasses of a known model"))
}
