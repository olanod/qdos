//! Kernel ABI structs for ALSA control interface (sound/asound.h).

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
        let len = self.name.iter().position(|&b| b == 0).unwrap_or(ELEM_NAME_MAXLEN);
        core::str::from_utf8(&self.name[..len]).unwrap_or("")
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
/// typed accessors.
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
        let longs: &[i64; 3] = unsafe { &*(self.value.as_ptr() as *const [i64; 3]) };
        (longs[0], longs[1], longs[2])
    }

    /// For integer64 type: extract (min, max, step).
    /// Layout: 3 × `long long` (i64).
    pub fn integer64_range(&self) -> (i64, i64, i64) {
        let vals: &[i64; 3] = unsafe { &*(self.value.as_ptr() as *const [i64; 3]) };
        (vals[0], vals[1], vals[2])
    }

    /// For enumerated type: number of items.
    /// Layout: items: u32, item: u32, name: [u8; 64], ...
    pub fn enum_items(&self) -> u32 {
        u32::from_ne_bytes([self.value[0], self.value[1], self.value[2], self.value[3]])
    }

    /// Set the item index for querying an enum item name.
    pub fn set_enum_item(&mut self, item: u32) {
        let bytes = item.to_ne_bytes();
        self.value[4..8].copy_from_slice(&bytes);
    }

    /// For enumerated type: item name (after ELEM_INFO ioctl with item set).
    pub fn enum_item_name(&self) -> &str {
        let name_bytes = &self.value[8..72]; // 64 bytes starting at offset 8
        let len = name_bytes.iter().position(|&b| b == 0).unwrap_or(64);
        core::str::from_utf8(&name_bytes[..len]).unwrap_or("")
    }
}

/// `struct snd_ctl_elem_value`
///
/// The value union is 512+ bytes. We use raw bytes and typed accessors.
#[repr(C)]
pub struct SndCtlElemValue {
    pub id: SndCtlElemId,
    pub indirect: u32, // bitfield: bit 0 = indirect (obsoleted)
    pub value: [u8; 1024], // union { integer, integer64, enumerated, bytes }
    pub reserved: [u8; 128],
}

impl SndCtlElemValue {
    pub fn zeroed() -> Self {
        Self {
            id: SndCtlElemId::zeroed(),
            indirect: 0,
            value: [0; 1024],
            reserved: [0; 128],
        }
    }

    /// Get integer value at channel index.
    /// Layout: long value[128] → 128 × i64 on 64-bit.
    pub fn get_integer(&self, channel: u32) -> i64 {
        let vals = unsafe { &*(self.value.as_ptr() as *const [i64; 128]) };
        vals[channel as usize]
    }

    /// Set integer value at channel index.
    pub fn set_integer(&mut self, channel: u32, val: i64) {
        let vals = unsafe { &mut *(self.value.as_mut_ptr() as *mut [i64; 128]) };
        vals[channel as usize] = val;
    }

    /// Get enumerated item index at channel.
    /// Layout: unsigned int item[128] → 128 × u32.
    pub fn get_enum(&self, channel: u32) -> u32 {
        let vals = unsafe { &*(self.value.as_ptr() as *const [u32; 128]) };
        vals[channel as usize]
    }

    /// Set enumerated item index at channel.
    pub fn set_enum(&mut self, channel: u32, item: u32) {
        let vals = unsafe { &mut *(self.value.as_mut_ptr() as *mut [u32; 128]) };
        vals[channel as usize] = item;
    }

    /// Get byte data slice.
    pub fn bytes(&self) -> &[u8; 512] {
        unsafe { &*(self.value.as_ptr() as *const [u8; 512]) }
    }

    /// Get mutable byte data slice.
    pub fn bytes_mut(&mut self) -> &mut [u8; 512] {
        unsafe { &mut *(self.value.as_mut_ptr() as *mut [u8; 512]) }
    }
}
