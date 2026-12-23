//! Kernel ABI structs for ALSA control interface (sound/asound.h).
//!
//! All value accessors use `from_ne_bytes`/`to_ne_bytes` instead of pointer
//! casts to avoid alignment UB on byte-aligned union buffers.

use crate::error::{Error, Result};
use crate::sys::{bytes_at, text};

pub const ELEM_NAME_MAXLEN: usize = 44;

/// `struct snd_ctl_card_info`
#[repr(C)]
pub struct SndCtlCardInfo {
    pub card: i32,
    pub pad: i32,
    pub id: [u8; 16],
    pub driver: [u8; 16],
    pub name: [u8; 32],
    pub longname: [u8; 80],
    pub reserved: [u8; 16],
    pub mixername: [u8; 80],
    pub components: [u8; 128],
}

impl SndCtlCardInfo {
    pub const fn zeroed() -> Self {
        Self {
            card: 0,
            pad: 0,
            id: [0; 16],
            driver: [0; 16],
            name: [0; 32],
            longname: [0; 80],
            reserved: [0; 16],
            mixername: [0; 80],
            components: [0; 128],
        }
    }
}

/// `struct snd_ctl_elem_id`
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SndCtlElemId {
    pub numid: u32,
    pub iface: i32, // snd_ctl_elem_iface_t
    pub device: u32,
    pub subdevice: u32,
    pub name: [u8; ELEM_NAME_MAXLEN],
    pub index: u32,
}

impl SndCtlElemId {
    pub const fn zeroed() -> Self {
        Self {
            numid: 0,
            iface: 0,
            device: 0,
            subdevice: 0,
            name: [0; ELEM_NAME_MAXLEN],
            index: 0,
        }
    }

    /// Extract name as a string slice (up to first NUL).
    pub fn name_str(&self) -> &str {
        text(&self.name)
    }
}

/// `struct snd_ctl_elem_list`
#[repr(C)]
pub struct SndCtlElemList {
    pub offset: u32,
    pub space: u32,
    pub used: u32,
    pub count: u32,
    pub pids: *mut SndCtlElemId,
    pub reserved: [u8; 50],
}

impl SndCtlElemList {
    pub fn zeroed() -> Self {
        Self {
            offset: 0,
            space: 0,
            used: 0,
            count: 0,
            pids: core::ptr::null_mut(),
            reserved: [0; 50],
        }
    }
}

// Element types
pub const ELEM_TYPE_NONE: i32 = 0;
pub const ELEM_TYPE_BOOLEAN: i32 = 1;
pub const ELEM_TYPE_INTEGER: i32 = 2;
pub const ELEM_TYPE_ENUMERATED: i32 = 3;
pub const ELEM_TYPE_BYTES: i32 = 4;
pub const ELEM_TYPE_IEC958: i32 = 5;
pub const ELEM_TYPE_INTEGER64: i32 = 6;

// Access flags
pub const ELEM_ACCESS_READ: u32 = 1 << 0;
pub const ELEM_ACCESS_WRITE: u32 = 1 << 1;
pub const ELEM_ACCESS_TLV_READ: u32 = 1 << 4;
pub const ELEM_ACCESS_TLV_WRITE: u32 = 1 << 5;

/// `struct snd_ctl_elem_info`
///
/// The union is 128 bytes. We store it as raw bytes and provide
/// typed accessors using `from_ne_bytes` to avoid alignment UB.
#[repr(C)]
pub struct SndCtlElemInfo {
    pub id: SndCtlElemId,
    pub elem_type: i32,
    pub access: u32,
    pub count: u32,
    pub owner: i32,
    pub value: [u8; 128], // union { integer, integer64, enumerated }
    pub reserved: [u8; 64],
}

impl SndCtlElemInfo {
    pub fn zeroed() -> Self {
        Self {
            id: SndCtlElemId::zeroed(),
            elem_type: 0,
            access: 0,
            count: 0,
            owner: 0,
            value: [0; 128],
            reserved: [0; 64],
        }
    }

    /// For integer type: extract (min, max, step).
    /// Layout: 3 × `long` (i64 on 64-bit).
    pub fn integer_range(&self) -> (i64, i64, i64) {
        let long = |at| bytes_at(&self.value, at).map_or(0, i64::from_ne_bytes);
        (long(0), long(8), long(16))
    }

    /// For integer64 type: extract (min, max, step).
    /// Layout: 3 × `long long` (i64).
    pub fn integer64_range(&self) -> (i64, i64, i64) {
        self.integer_range()
    }

    /// For enumerated type: number of items.
    /// Layout: items: u32, item: u32, name: [u8; 64], ...
    pub fn enum_items(&self) -> u32 {
        bytes_at(&self.value, 0).map_or(0, u32::from_ne_bytes)
    }

    /// Set the item index for querying an enum item name.
    pub fn set_enum_item(&mut self, item: u32) {
        self.value[4..8].copy_from_slice(&item.to_ne_bytes());
    }

    /// For enumerated type: item name (after ELEM_INFO ioctl with item set).
    pub fn enum_item_name(&self) -> &str {
        text(&self.value[8..72]) // 64 bytes starting at offset 8
    }
}

/// `struct snd_ctl_elem_value`
///
/// The value union is 512+ bytes. We use raw bytes and typed accessors
/// with `from_ne_bytes`/`to_ne_bytes` to avoid alignment UB.
#[repr(C)]
pub struct SndCtlElemValue {
    pub id: SndCtlElemId,
    pub indirect: u32, // bitfield: bit 0 = indirect (obsoleted)
    pub _pad: u32,
    pub value: [u8; 1024], // union { integer, integer64, enumerated, bytes }
    pub reserved: [u8; 128],
}

impl SndCtlElemValue {
    pub fn zeroed() -> Self {
        Self {
            id: SndCtlElemId::zeroed(),
            indirect: 0,
            _pad: 0,
            value: [0; 1024],
            reserved: [0; 128],
        }
    }

    /// Get integer value at channel index.
    /// Layout: long value[128] → 128 × i64 on 64-bit.
    pub fn get_integer(&self, channel: u32) -> Result<i64> {
        self.get(channel).map(i64::from_ne_bytes)
    }

    /// Set integer value at channel index.
    pub fn set_integer(&mut self, channel: u32, val: i64) -> Result<()> {
        self.set(channel, val.to_ne_bytes())
    }

    /// Get enumerated item index at channel.
    /// Layout: unsigned int item[128] → 128 × u32.
    pub fn get_enum(&self, channel: u32) -> Result<u32> {
        self.get(channel).map(u32::from_ne_bytes)
    }

    /// Set enumerated item index at channel.
    pub fn set_enum(&mut self, channel: u32, item: u32) -> Result<()> {
        self.set(channel, item.to_ne_bytes())
    }

    /// The value of `N` bytes at `channel`. How many channels an element has is what
    /// its device says, and may be more than the value holds.
    fn get<const N: usize>(&self, channel: u32) -> Result<[u8; N]> {
        bytes_at(&self.value, channel as usize * N).ok_or(Error::InvalidParam)
    }

    fn set<const N: usize>(&mut self, channel: u32, val: [u8; N]) -> Result<()> {
        let from = self.value.get_mut(channel as usize * N..);
        *from
            .and_then(<[u8]>::first_chunk_mut)
            .ok_or(Error::InvalidParam)? = val;
        Ok(())
    }

    /// Get byte data slice (first 512 bytes of the value union).
    pub fn bytes(&self) -> &[u8] {
        &self.value[..512]
    }

    /// Get mutable byte data slice (first 512 bytes of the value union).
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.value[..512]
    }
}

// The sizes that the requests' numbers hold.
const _: () = assert!(size_of::<SndCtlCardInfo>() == 376);
const _: () = assert!(size_of::<SndCtlElemList>() == 80);
const _: () = assert!(size_of::<SndCtlElemInfo>() == 272);
const _: () = assert!(size_of::<SndCtlElemValue>() == 1224);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_and_written_as_far_as_they_go() {
        let mut value = SndCtlElemValue::zeroed();
        assert_eq!(value.set_integer(127, -7), Ok(()));
        assert_eq!(value.get_integer(127), Ok(-7));
        assert_eq!(value.set_enum(255, 7), Ok(()));
        assert_eq!(value.get_enum(255), Ok(7));

        for channel in [256, u32::MAX] {
            assert_eq!(value.get_integer(channel), Err(Error::InvalidParam));
            assert_eq!(value.set_integer(channel, 1), Err(Error::InvalidParam));
            assert_eq!(value.get_enum(channel), Err(Error::InvalidParam));
            assert_eq!(value.set_enum(channel, 1), Err(Error::InvalidParam));
        }
    }

    #[test]
    fn a_name_ends_at_its_nul_or_its_end() {
        let mut id = SndCtlElemId::zeroed();
        assert_eq!(id.name_str(), "");
        id.name[..4].copy_from_slice(b"Mic\0");
        assert_eq!(id.name_str(), "Mic");
        id.name = [b'x'; ELEM_NAME_MAXLEN];
        assert_eq!(id.name_str().len(), ELEM_NAME_MAXLEN);
        id.name = [0xff; ELEM_NAME_MAXLEN];
        assert_eq!(id.name_str(), "");
    }
}
