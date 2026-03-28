//! Kernel ABI structs for PCM (sound/asound.h).
//!
//! All structs are `#[repr(C)]` and match the 64-bit Linux kernel layout.
//! `snd_pcm_uframes_t` = `usize`, `snd_pcm_sframes_t` = `isize`.

/// 256-bit mask for hardware parameters (formats, access types).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SndMask {
    pub bits: [u32; 8],
}

impl SndMask {
    pub const fn zero() -> Self {
        Self { bits: [0; 8] }
    }

    /// All bits set — "any value acceptable".
    pub const fn any() -> Self {
        Self {
            bits: [u32::MAX; 8],
        }
    }

    pub fn set(&mut self, bit: u32) {
        let idx = (bit / 32) as usize;
        assert!(idx < 8, "SndMask bit index out of range (max 255)");
        self.bits[idx] |= 1 << (bit % 32);
    }

    pub fn clear(&mut self, bit: u32) {
        let idx = (bit / 32) as usize;
        assert!(idx < 8, "SndMask bit index out of range (max 255)");
        self.bits[idx] &= !(1 << (bit % 32));
    }

    pub fn test(&self, bit: u32) -> bool {
        let idx = (bit / 32) as usize;
        if idx >= 8 {
            return false;
        }
        self.bits[idx] & (1 << (bit % 32)) != 0
    }

    /// Set exactly one bit, clear all others.
    pub fn set_only(&mut self, bit: u32) {
        self.bits = [0; 8];
        self.set(bit);
    }
}

/// Hardware parameter interval (min/max with open/integer/empty flags).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SndInterval {
    pub min: u32,
    pub max: u32,
    /// Bitfield: bit 0 = openmin, bit 1 = openmax, bit 2 = integer, bit 3 = empty
    pub flags: u32,
}

impl SndInterval {
    pub const fn any() -> Self {
        Self {
            min: 0,
            max: u32::MAX,
            flags: 0,
        }
    }

    pub const fn exact(val: u32) -> Self {
        Self {
            min: val,
            max: val,
            flags: 0b0100, // integer = 1
        }
    }
}

// -- Indices into hw_params masks and intervals --

pub const HW_PARAM_ACCESS: usize = 0;
pub const HW_PARAM_FORMAT: usize = 1;
pub const HW_PARAM_SUBFORMAT: usize = 2;

pub const HW_PARAM_SAMPLE_BITS: usize = 0;
pub const HW_PARAM_FRAME_BITS: usize = 1;
pub const HW_PARAM_CHANNELS: usize = 2;
pub const HW_PARAM_RATE: usize = 3;
pub const HW_PARAM_PERIOD_TIME: usize = 4;
pub const HW_PARAM_PERIOD_SIZE: usize = 5;
pub const HW_PARAM_PERIOD_BYTES: usize = 6;
pub const HW_PARAM_PERIODS: usize = 7;
pub const HW_PARAM_BUFFER_TIME: usize = 8;
pub const HW_PARAM_BUFFER_SIZE: usize = 9;
pub const HW_PARAM_BUFFER_BYTES: usize = 10;
pub const HW_PARAM_TICK_TIME: usize = 11;

/// `struct snd_pcm_hw_params` — hardware parameter negotiation.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SndPcmHwParams {
    pub flags: u32,
    pub masks: [SndMask; 3],          // access, format, subformat
    pub mres: [SndMask; 5],           // reserved masks
    pub intervals: [SndInterval; 12], // sample_bits..tick_time
    pub ires: [SndInterval; 9],       // reserved intervals
    pub rmask: u32,
    pub cmask: u32,
    pub info: u32,
    pub msbits: u32,
    pub rate_num: u32,
    pub rate_den: u32,
    pub fifo_size: usize, // snd_pcm_uframes_t
    pub sync: [u8; 16],
    pub reserved: [u8; 48],
}

impl SndPcmHwParams {
    /// Start with "any" — all masks set, all intervals [0, MAX].
    /// Kernel will narrow during HW_REFINE/HW_PARAMS.
    pub fn any() -> Self {
        Self {
            flags: 0,
            masks: [SndMask::any(); 3],
            mres: [SndMask::zero(); 5],
            intervals: [SndInterval::any(); 12],
            ires: [SndInterval {
                min: 0,
                max: 0,
                flags: 0,
            }; 9],
            rmask: u32::MAX,
            cmask: 0,
            info: 0,
            msbits: 0,
            rate_num: 0,
            rate_den: 0,
            fifo_size: 0,
            sync: [0; 16],
            reserved: [0; 48],
        }
    }
}

/// `struct snd_pcm_sw_params` — software parameter configuration.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SndPcmSwParams {
    pub tstamp_mode: i32,
    pub period_step: u32,
    pub sleep_min: u32,
    pub avail_min: usize,  // snd_pcm_uframes_t
    pub xfer_align: usize, // obsolete
    pub start_threshold: usize,
    pub stop_threshold: usize,
    pub silence_threshold: usize,
    pub silence_size: usize,
    pub boundary: usize,
    pub proto: u32,
    pub tstamp_type: u32,
    pub reserved: [u8; 56],
}

impl SndPcmSwParams {
    pub const fn zeroed() -> Self {
        Self {
            tstamp_mode: 0,
            period_step: 0,
            sleep_min: 0,
            avail_min: 0,
            xfer_align: 0,
            start_threshold: 0,
            stop_threshold: 0,
            silence_threshold: 0,
            silence_size: 0,
            boundary: 0,
            proto: 0,
            tstamp_type: 0,
            reserved: [0; 56],
        }
    }
}

/// `struct snd_xferi` — interleaved transfer descriptor.
#[repr(C)]
pub struct SndXferi {
    pub result: isize,  // snd_pcm_sframes_t
    pub buf: *const u8, // kernel treats as void __user *
    pub frames: usize,  // snd_pcm_uframes_t
}

/// `struct snd_pcm_sync_ptr` — flat representation with proper padding.
///
/// The kernel struct has two 64-byte unions (status + control).
/// We represent them as raw byte arrays and provide typed accessors
/// to avoid alignment UB from pointer casts.
#[repr(C)]
pub struct SndPcmSyncPtr {
    pub flags: u32,
    pub _pad: u32,
    pub s: [u8; 64], // union { snd_pcm_mmap_status; reserved[64] }
    pub c: [u8; 64], // union { snd_pcm_mmap_control; reserved[64] }
}

impl SndPcmSyncPtr {
    pub fn zeroed() -> Self {
        Self {
            flags: 0,
            _pad: 0,
            s: [0; 64],
            c: [0; 64],
        }
    }

    /// Hardware pointer from the status union (offset 8: after state + pad1).
    pub fn hw_ptr(&self) -> usize {
        let start = 8;
        let end = start + core::mem::size_of::<usize>();
        usize::from_ne_bytes(self.s[start..end].try_into().unwrap())
    }

    /// Application pointer from the control union (offset 0).
    pub fn appl_ptr(&self) -> usize {
        let end = core::mem::size_of::<usize>();
        usize::from_ne_bytes(self.c[..end].try_into().unwrap())
    }
}

// -- Format constants matching SNDRV_PCM_FORMAT_* --

pub const FORMAT_S8: u32 = 0;
pub const FORMAT_U8: u32 = 1;
pub const FORMAT_S16_LE: u32 = 2;
pub const FORMAT_S16_BE: u32 = 3;
pub const FORMAT_S24_LE: u32 = 6;
pub const FORMAT_S24_BE: u32 = 7;
pub const FORMAT_S24_3LE: u32 = 32;
pub const FORMAT_S24_3BE: u32 = 33;
pub const FORMAT_S32_LE: u32 = 10;
pub const FORMAT_S32_BE: u32 = 11;
pub const FORMAT_FLOAT_LE: u32 = 14;
pub const FORMAT_FLOAT_BE: u32 = 15;

// Access type constants
pub const ACCESS_MMAP_INTERLEAVED: u32 = 0;
pub const ACCESS_MMAP_NONINTERLEAVED: u32 = 1;
pub const ACCESS_RW_INTERLEAVED: u32 = 3;
pub const ACCESS_RW_NONINTERLEAVED: u32 = 4;

// Compile-time size checks
const _: () = assert!(core::mem::size_of::<SndPcmSyncPtr>() == 136);
