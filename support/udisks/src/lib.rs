//! The disks one can take out of this PC, listed and opened without root through
//! UDisks2, as GNOME Disks does: UDisks opens a disk for us once polkit allows it,
//! asking the user first if its rules say so.

#![deny(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use rustbus::{
    Marshal, MessageBuilder, MessageType, RpcConn, Signature,
    connection::{Timeout, ll_conn::force_finish_on_error},
    message_builder::{HeaderFlags, MarshalledMessage, MarshalledMessageBody},
    wire::{
        ObjectPath, UnixFd,
        errors::MarshalError,
        unmarshal::traits::{Unmarshal, Variant},
    },
};
use rustix::fs::{Advice, OFlags, fadvise};
use std::{
    collections::HashMap,
    error::Error,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::fd::{FromRawFd, OwnedFd},
};

const UDISKS: &str = "org.freedesktop.UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";

/// A disk that can be taken out, and what UDisks knows of its partitions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Disk {
    /// Such as `sdb`.
    pub name: String,
    pub model: String,
    pub size: u64,
    pub partitions: Vec<Partition>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Partition {
    /// Such as `sdb1`.
    pub name: String,
    pub size: u64,
    /// Its name in the partition table, or else its filesystem's label. It can be empty.
    pub label: String,
    pub mounted: bool,
}

/// UDisks2, reached over the system bus.
pub struct UDisks(RpcConn);

impl UDisks {
    pub fn connect() -> Result<Self, Box<dyn Error>> {
        Ok(Self(RpcConn::system_conn(Timeout::Infinite)?))
    }

    /// The disks that can be taken out and written, by name. It opens none.
    pub fn disks(&mut self) -> Result<Vec<Disk>, Box<dyn Error>> {
        let reply =
            self.call("/org/freedesktop/UDisks2", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", |_| Ok(()))?;
        let objects: HashMap<ObjectPath<&str>, Interfaces> = reply.body.parser().get()?;
        let (mut drives, mut blocks) = (HashMap::new(), Vec::new());
        for (path, interfaces) in &objects {
            let path = path.as_ref();
            if let Some(drive) = interfaces.get(DRIVE) {
                let removable = get(drive, "Removable").unwrap_or_default();
                let words: [String; 2] = ["Vendor", "Model"].map(|key| get(drive, key).unwrap_or_default());
                drives.insert(path.to_owned(), Drive { removable, model: words.join(" ").trim().to_owned() });
            }
            if let Some(block) = interfaces.get(BLOCK) {
                blocks.push(Block::read(path, block, interfaces));
            }
        }
        Ok(removable(&drives, blocks))
    }

    /// Opens the whole disk `name` to be read and written by nobody else, which fails
    /// while a partition of it is mounted. It must have `size` bytes, so that neither a
    /// wrong name nor one that has moved to another disk opens that one.
    pub fn open(&mut self, name: &str, size: u64) -> Result<Device, Box<dyn Error>> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(format!("{name}: not a disk's name, such as sdb").into());
        }
        let object = format!("/org/freedesktop/UDisks2/block_devices/{name}");
        let reply = self.call(&object, BLOCK, "OpenDevice", read_write)?;
        let mut file = File::from(own(reply.body.parser().get()?)?);
        let actual = file.seek(SeekFrom::End(0))?;
        if actual != size {
            return Err(format!("{name} is {actual} bytes, not {size}: it is left alone").into());
        }
        file.rewind()?;
        Ok(Device(file))
    }

    /// A method call that may ask the user to authorise it.
    fn call(
        &mut self,
        object: &str,
        interface: &str,
        method: &str,
        args: impl FnOnce(&mut MarshalledMessageBody) -> Result<(), MarshalError>,
    ) -> Result<MarshalledMessage, Box<dyn Error>> {
        let mut msg = MessageBuilder::new().call(method).with_interface(interface).on(object).at(UDISKS).build();
        HeaderFlags::AllowInteractiveAuthorization.set(&mut msg.flags);
        args(&mut msg.body)?;
        let serial = self.0.send_message(&mut msg)?.write_all().map_err(force_finish_on_error)?;
        let reply = self.0.wait_response(serial, Timeout::Infinite)?;
        if reply.typ == MessageType::Error {
            let text = reply.body.parser().get::<String>().unwrap_or_default();
            let name = reply.dynheader.error_name.as_deref().unwrap_or("an error");
            return Err(format!("{method}: {name}: {text}").into());
        }
        Ok(reply)
    }
}

/// A disk open to be read and written, or a file in its place. A flush puts what was
/// written on the medium, and what is read after it comes from there, not from memory.
pub struct Device(File);

impl From<File> for Device {
    fn from(file: File) -> Self {
        Self(file)
    }
}

impl Read for Device {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Device {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.sync_all()?;
        Ok(fadvise(&self.0, 0, None, Advice::DontNeed)?)
    }
}

impl Seek for Device {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

type Properties<'fds, 'buf> = HashMap<&'buf str, Variant<'fds, 'buf>>;
type Interfaces<'fds, 'buf> = HashMap<&'buf str, Properties<'fds, 'buf>>;

fn get<'fds, 'buf, T: Unmarshal<'buf, 'fds>>(properties: &Properties<'fds, 'buf>, key: &str) -> Option<T> {
    properties.get(key)?.get().ok()
}

struct Drive {
    removable: bool,
    model: String,
}

/// A block device as UDisks tells of it: a whole disk, a partition or neither.
#[derive(Default)]
struct Block {
    name: String,
    size: u64,
    /// The object of the drive it is on.
    drive: String,
    /// It belongs to this PC or cannot be written.
    fixed: bool,
    /// The name of the disk it is a partition of.
    on: Option<String>,
    label: String,
    mounted: bool,
}

impl Block {
    fn read(path: &str, block: &Properties, interfaces: &Interfaces) -> Self {
        let object = |properties, key| get::<ObjectPath<&str>>(properties, key).map(|path| path.as_ref().to_owned());
        let partition = interfaces.get(PARTITION);
        let label = partition.and_then(|partition| get(partition, "Name")).filter(|name: &String| !name.is_empty());
        let mounts = interfaces.get(FILESYSTEM).and_then(|filesystem| get::<Vec<Vec<u8>>>(filesystem, "MountPoints"));
        Self {
            name: last(path),
            size: get(block, "Size").unwrap_or_default(),
            drive: object(block, "Drive").unwrap_or_default(),
            // What is not told counts as fixed.
            fixed: ["HintSystem", "ReadOnly"].iter().any(|key| get(block, key).unwrap_or(true)),
            on: partition.and_then(|partition| object(partition, "Table")).map(|disk| last(&disk)),
            label: label.or_else(|| get(block, "IdLabel")).unwrap_or_default(),
            mounted: mounts.is_some_and(|mounts| !mounts.is_empty()),
        }
    }
}

/// The last part of an object's path, a block device's name.
fn last(path: &str) -> String {
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

/// The whole disks among `blocks` that hold a medium, can be written, and are on one of
/// `drives` that can be taken out, by name.
fn removable(drives: &HashMap<String, Drive>, blocks: Vec<Block>) -> Vec<Disk> {
    let (partitions, disks): (Vec<_>, Vec<_>) = blocks.into_iter().partition(|block| block.on.is_some());
    let mut found: Vec<_> = disks
        .into_iter()
        .filter(|disk| !disk.fixed && disk.size > 0)
        .filter_map(|disk| {
            let drive = drives.get(&disk.drive).filter(|drive| drive.removable)?;
            let on_it = partitions.iter().filter(|partition| partition.on.as_ref() == Some(&disk.name));
            let mut partitions: Vec<_> = on_it
                .map(|Block { name, size, label, mounted, .. }| Partition {
                    name: name.clone(),
                    size: *size,
                    label: label.clone(),
                    mounted: *mounted,
                })
                .collect();
            // sdb2 before sdb10.
            partitions.sort_by_key(|partition| (partition.name.len(), partition.name.clone()));
            Some(Disk { name: disk.name, model: drive.model.clone(), size: disk.size, partitions })
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The value of an option, a variant.
#[derive(Marshal, Signature)]
enum Value {
    Flags(i32),
}

/// `OpenDevice`'s arguments, `sa{sv}`: the mode, and the flag by which nobody else has it.
fn read_write(body: &mut MarshalledMessageBody) -> Result<(), MarshalError> {
    let flags = (OFlags::EXCL | OFlags::CLOEXEC).bits().cast_signed();
    body.push_param2("rw", HashMap::from([("flags", Value::Flags(flags))]))
}

#[expect(unsafe_code, reason = "rustbus hands over a descriptor the bus passed as a raw one")]
fn own(fd: UnixFd) -> io::Result<OwnedFd> {
    let raw = fd.take_raw_fd().ok_or_else(|| io::Error::other("the reply carried no descriptor"))?;
    // SAFETY: `take_raw_fd` gave up rustbus's ownership of a descriptor received with
    // the reply, open and owned by nothing else.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_is_opened_with_a_mode_and_a_dict_of_variants() {
        let mut msg = MessageBuilder::new().call("OpenDevice").on("/").build();
        read_write(&mut msg.body).unwrap();
        assert_eq!(msg.get_sig(), "sa{sv}");
    }

    /// This PC's own disks are never listed, nor a reader without a card, a partition by
    /// itself, a disk that can't be written, or one whose drive isn't known.
    #[test]
    fn only_disks_that_can_be_taken_out_are_listed() {
        let drives = [("stick", true), ("reader", true), ("nvme", false)]
            .map(|(name, removable)| (name.to_owned(), Drive { removable, model: format!("A {name}") }));
        let block = |name: &str, drive: &str, size, on: Option<&str>| Block {
            name: name.into(),
            size,
            drive: drive.into(),
            on: on.map(str::to_owned),
            ..Block::default()
        };
        let blocks = vec![
            block("sdb10", "stick", 1, Some("sdb")),
            Block { mounted: true, label: "PHOTOS".into(), ..block("sdb2", "stick", 5, Some("sdb")) },
            block("sdb", "stick", 100, None),
            block("sdc", "reader", 0, None),
            block("nvme0n1", "nvme", 100, None),
            block("nvme0n1p1", "nvme", 100, Some("nvme0n1")),
            Block { fixed: true, ..block("sdd", "stick", 100, None) },
            block("loop0", "/", 100, None),
        ];
        let partitions = vec![
            Partition { name: "sdb2".into(), size: 5, label: "PHOTOS".into(), mounted: true },
            Partition { name: "sdb10".into(), size: 1, ..Partition::default() },
        ];
        let sdb = Disk { name: "sdb".into(), model: "A stick".into(), size: 100, partitions };
        assert_eq!(removable(&drives.into(), blocks), [sdb]);
    }
}
