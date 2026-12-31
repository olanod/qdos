//! A device on an I2C bus, whose registers of a byte are read and written beside the kernel's driver, if it has one.

use std::{fs, fs::File, io, path::Path};

use rustix::ioctl::{Opcode, Updater, ioctl};

pub struct Device {
    bus: File,
    address: u16,
}

/// `struct i2c_msg` of `linux/i2c.h`.
#[repr(C)]
struct Message {
    address: u16,
    flags: u16,
    len: u16,
    bytes: *mut u8,
}

/// `struct i2c_rdwr_ioctl_data` of `linux/i2c-dev.h`.
#[repr(C)]
struct Messages {
    messages: *mut Message,
    count: u32,
}

const I2C_RDWR: Opcode = 0x0707;
const I2C_M_RD: u16 = 1;

impl Device {
    /// The one that the kernel names so, after its bus and address: `0-0057`.
    pub fn open(name: &str) -> io::Result<Self> {
        let (bus, address) = name.split_once('-').ok_or(io::ErrorKind::InvalidInput)?;
        let address = u16::from_str_radix(address, 16).map_err(io::Error::other)?;
        let bus = File::options().read(true).write(true).open(format!("/dev/i2c-{bus}"))?;
        Ok(Self { bus, address })
    }

    /// Reads a register: all that is written is its number.
    pub fn read(&self, mut register: u8) -> io::Result<u8> {
        let mut value = 0;
        let mut messages = [
            Message { address: self.address, flags: 0, len: 1, bytes: &mut register },
            Message { address: self.address, flags: I2C_M_RD, len: 1, bytes: &mut value },
        ];
        // SAFETY: each has the one byte that it says, a local of its own.
        unsafe { self.transfer(&mut messages) }?;
        Ok(value)
    }

    pub fn write(&self, register: u8, value: u8) -> io::Result<()> {
        let mut bytes = [register, value];
        let mut messages = [Message { address: self.address, flags: 0, len: 2, bytes: bytes.as_mut_ptr() }];
        // SAFETY: it has the two bytes that it says, a local.
        unsafe { self.transfer(&mut messages) }
    }

    /// # Safety
    ///
    /// Each message must have as many bytes as it says, which nothing else uses until this returns.
    unsafe fn transfer(&self, messages: &mut [Message]) -> io::Result<()> {
        let mut all = Messages { messages: messages.as_mut_ptr(), count: messages.len() as u32 };
        // SAFETY: I2C_RDWR takes such a `Messages`, whose messages and their bytes live on until it returns.
        Ok(unsafe { ioctl(&self.bus, Updater::<I2C_RDWR, Messages>::new(&mut all)) }?)
    }
}

/// Whether the device tree names the `device` of the kernel's so.
pub fn is_compatible(device: &Path, name: &str) -> bool {
    let names = fs::read_to_string(device.join("of_node/compatible")).unwrap_or_default();
    names.split('\0').any(|compatible| compatible == name)
}
