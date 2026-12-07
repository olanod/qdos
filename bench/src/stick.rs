//! A file written to the start of a removable disk without root, through UDisks2 as
//! GNOME Disks restores an image: UDisks opens the disk for us once polkit allows it,
//! asking the user first if its rules say so.

use rustbus::{
    MessageBuilder, MessageType, RpcConn,
    connection::{Timeout, ll_conn::force_finish_on_error},
    message_builder::{HeaderFlags, MarshalledMessage, MarshalledMessageBody},
    wire::{UnixFd, errors::MarshalError, marshal::traits::Variant as Arg, unmarshal::traits::Variant},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    error::Error,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::fd::{FromRawFd, OwnedFd},
    path::Path,
};

const UDISKS: &str = "org.freedesktop.UDisks2";

/// Writes `file` to the start of the disk `device` (`sdb`), whose size must be
/// `size` bytes, so that a wrong name cannot overwrite another disk, then reads it
/// back and compares the SHA-256s.
pub fn write(file: &Path, device: &str, size: u64) -> Result<(), Box<dyn Error>> {
    let name = device.strip_prefix("/dev/").unwrap_or(device);
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(format!("{device}: not a disk's name, such as sdb").into());
    }
    let object = format!("/org/freedesktop/UDisks2/block_devices/{name}");
    let mut bus = RpcConn::system_conn(Timeout::Infinite)?;
    let actual = disk_size(&mut bus, &object)?;
    if actual != size {
        return Err(format!("{name} is {actual} bytes, not {size}: not written").into());
    }
    let src = File::open(file)?;
    if src.metadata()?.len() > size {
        return Err(format!("{} is larger than {name}", file.display()).into());
    }
    let mut disk = open(&mut bus, &object, "OpenForRestore")?;
    // The size again, of what was opened: the name may have moved to another disk.
    if disk.seek(SeekFrom::End(0))? != size {
        return Err(format!("{name} changed before it was opened: not written").into());
    }
    disk.rewind()?;
    let mut want = Sha256::new();
    let len = crate::chunks(src, |chunk| {
        want.update(chunk);
        disk.write_all(chunk)
    })?;
    disk.sync_all()?;
    drop(disk);
    let want = hex(&want.finalize());
    println!("wrote {len} bytes, sha256 {want}");
    let mut got = Sha256::new();
    let read = crate::chunks(open(&mut bus, &object, "OpenForBackup")?.take(len), |chunk| {
        got.update(chunk);
        Ok(())
    })?;
    let got = hex(&got.finalize());
    if read < len {
        return Err(format!("read back only {read} bytes").into());
    }
    if got != want {
        return Err(format!("read back sha256 {got}: differs").into());
    }
    println!("read back, the same");
    Ok(())
}

/// The disk's size, read from UDisks alone: opens nothing.
fn disk_size(bus: &mut RpcConn, object: &str) -> Result<u64, Box<dyn Error>> {
    let reply = call(bus, object, "org.freedesktop.DBus.Properties", "Get", |body| {
        body.push_param2("org.freedesktop.UDisks2.Block", "Size")
    })?;
    Ok(reply.body.parser().get::<Variant>()?.get::<u64>()?)
}

/// The disk, opened by UDisks with `method` (`OpenForRestore` or `OpenForBackup`).
fn open(bus: &mut RpcConn, object: &str, method: &str) -> Result<File, Box<dyn Error>> {
    let reply = call(bus, object, "org.freedesktop.UDisks2.Block", method, no_options)?;
    Ok(File::from(own(reply.body.parser().get()?)?))
}

/// The methods' one argument, their options (`a{sv}`), empty.
fn no_options(body: &mut MarshalledMessageBody) -> Result<(), MarshalError> {
    body.push_param(HashMap::<String, Arg<u32>>::new())
}

/// A method call to UDisks that may ask the user to authorise it.
fn call(
    bus: &mut RpcConn,
    object: &str,
    interface: &str,
    method: &str,
    args: impl FnOnce(&mut MarshalledMessageBody) -> Result<(), MarshalError>,
) -> Result<MarshalledMessage, Box<dyn Error>> {
    let mut msg = MessageBuilder::new().call(method).with_interface(interface).on(object).at(UDISKS).build();
    HeaderFlags::AllowInteractiveAuthorization.set(&mut msg.flags);
    args(&mut msg.body)?;
    let serial = bus.send_message(&mut msg)?.write_all().map_err(force_finish_on_error)?;
    let reply = bus.wait_response(serial, Timeout::Infinite)?;
    if reply.typ == MessageType::Error {
        let text = reply.body.parser().get::<String>().unwrap_or_default();
        let name = reply.dynheader.error_name.as_deref().unwrap_or("an error");
        return Err(format!("{method}: {name}: {text}").into());
    }
    Ok(reply)
}

#[expect(unsafe_code, reason = "rustbus hands over a descriptor the bus passed as a raw one")]
fn own(fd: UnixFd) -> io::Result<OwnedFd> {
    let raw = fd.take_raw_fd().ok_or_else(|| io::Error::other("the reply carried no descriptor"))?;
    // SAFETY: `take_raw_fd` gave up rustbus's ownership of a descriptor received with
    // the reply, open and owned by nothing else.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_options_are_a_dict_of_variants() {
        let mut msg = rustbus::MessageBuilder::new().call("OpenForBackup").on("/").build();
        super::no_options(&mut msg.body).unwrap();
        assert_eq!(msg.get_sig(), "a{sv}");
    }
}
