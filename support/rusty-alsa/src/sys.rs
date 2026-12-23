//! The kernel's side, `include/uapi/sound/asound.h`: its structs, as they are on 64 bits,
//! and its calls. `snd_pcm_uframes_t` is `usize` here.

use rustix::{
    fd::AsFd,
    io,
    ioctl::{self, NoArg, Opcode, Updater, opcode},
};

#[cfg(target_endian = "big")]
compile_error!("the sample formats here are little-endian");

/// Calls that take nothing.
macro_rules! bare {
    ($($name:ident: $call:expr),* $(,)?) => {
        $(pub fn $name(file: &impl AsFd) -> io::Result<()> {
            // SAFETY: the call takes nothing.
            unsafe { ioctl::ioctl(file, NoArg::<{ $call }>::new()) }
        })*
    };
}

/// Calls that take plain numbers, and may change them.
macro_rules! updates {
    ($($name:ident: $value:ty = $call:expr),* $(,)?) => {
        $(pub fn $name(file: &impl AsFd, value: &mut $value) -> io::Result<()> {
            // SAFETY: the call takes this struct, which points to nothing.
            unsafe { ioctl::ioctl(file, Updater::<{ $call }, $value>::new(value)) }
        })*
    };
}

bare! {
    prepare: opcode::none(b'A', 0x40),
    start: opcode::none(b'A', 0x42),
    drop: opcode::none(b'A', 0x43),
    drain: opcode::none(b'A', 0x44),
}

updates! {
    hw_refine: HwParams = opcode::read_write::<HwParams>(b'A', 0x10),
    hw_params: HwParams = opcode::read_write::<HwParams>(b'A', 0x11),
    sw_params: SwParams = opcode::read_write::<SwParams>(b'A', 0x13),
    elem_info: ElemInfo = opcode::read_write::<ElemInfo>(b'U', 0x11),
    elem_read: ElemValue = opcode::read_write::<ElemValue>(b'U', 0x12),
    elem_write: ElemValue = opcode::read_write::<ElemValue>(b'U', 0x13),
}

/// # Safety
/// `ids` may be written for `space` ids.
pub unsafe fn elem_list(file: &impl AsFd, list: &mut ElemList) -> io::Result<()> {
    const CALL: Opcode = opcode::read_write::<ElemList>(b'U', 0x10);
    // SAFETY: the call takes an `ElemList`, and the caller vouches for its ids.
    unsafe { ioctl::ioctl(file, Updater::<CALL, ElemList>::new(list)) }
}

/// `struct snd_mask`: a set of numbers below 256.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Mask([u32; 8]);

impl Mask {
    const NONE: Mask = Mask([0; 8]);
    const ANY: Mask = Mask([u32::MAX; 8]);

    /// `bit` alone. One past 255 gives an empty set, which the kernel refuses.
    pub fn only(bit: u32) -> Mask {
        let mut mask = Mask::NONE;
        if let Some(word) = mask.0.get_mut((bit / 32) as usize) {
            *word = 1 << (bit % 32);
        }
        mask
    }

    pub fn has(&self, bit: u32) -> bool {
        self.0.get((bit / 32) as usize).is_some_and(|word| word & 1 << (bit % 32) != 0)
    }
}

/// `struct snd_interval`.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Interval {
    pub min: u32,
    pub max: u32,
    /// Whether either end is outside, whether it is of whole numbers, and whether it is
    /// empty: the first four bits.
    flags: u32,
}

impl Interval {
    const NONE: Interval = Interval { min: 0, max: 0, flags: 0 };
    const WHOLE: u32 = 1 << 2;

    pub const fn between(min: u32, max: u32) -> Interval {
        Interval { min, max, flags: 0 }
    }

    pub const fn exact(value: u32) -> Interval {
        Interval { min: value, max: value, flags: Interval::WHOLE }
    }
}

/// `struct snd_pcm_hw_params`: what a stream may be, which each call narrows.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct HwParams {
    flags: u32,
    pub access: Mask,
    pub format: Mask,
    _subformat: Mask,
    _masks: [Mask; 5],
    _sample_bits: Interval,
    _frame_bits: Interval,
    pub channels: Interval,
    pub rate: Interval,
    /// In microseconds, as `buffer_time`.
    pub period_time: Interval,
    /// In frames, as `buffer_size`.
    pub period_size: Interval,
    _period_bytes: Interval,
    _periods: Interval,
    pub buffer_time: Interval,
    pub buffer_size: Interval,
    _buffer_bytes: Interval,
    _tick_time: Interval,
    _intervals: [Interval; 9],
    /// Which of them the caller changed.
    pub requested: u32,
    _changed: u32,
    _info: u32,
    _msbits: u32,
    _rate_num: u32,
    _rate_den: u32,
    _fifo_size: usize,
    _sync: [u8; 16],
    _reserved: [u8; 48],
}

impl HwParams {
    /// Anything, all of it to be looked at.
    pub const ANY: HwParams = {
        let any = Interval::between(0, u32::MAX);
        HwParams {
            flags: 0,
            access: Mask::ANY,
            format: Mask::ANY,
            _subformat: Mask::ANY,
            _masks: [Mask::NONE; 5],
            _sample_bits: any,
            _frame_bits: any,
            channels: any,
            rate: any,
            period_time: any,
            period_size: any,
            _period_bytes: any,
            _periods: any,
            buffer_time: any,
            buffer_size: any,
            _buffer_bytes: any,
            _tick_time: any,
            _intervals: [Interval::NONE; 9],
            requested: u32::MAX,
            _changed: 0,
            _info: 0,
            _msbits: 0,
            _rate_num: 0,
            _rate_den: 0,
            _fifo_size: 0,
            _sync: [0; 16],
            _reserved: [0; 48],
        }
    };
}

/// `struct snd_pcm_sw_params`.
#[derive(Default)]
#[repr(C)]
pub struct SwParams {
    _tstamp_mode: i32,
    _period_step: u32,
    _sleep_min: u32,
    /// How many frames there must be, or room for how many, for a poll to end.
    pub avail_min: usize,
    _xfer_align: usize,
    /// A write that leaves as many frames as this starts a player.
    pub start_threshold: usize,
    /// Room for as many frames as this ends the stream: it ran out.
    pub stop_threshold: usize,
    _silence_threshold: usize,
    _silence_size: usize,
    _boundary: usize,
    _proto: u32,
    _tstamp_type: u32,
    _reserved: [u64; 7],
}

/// `SNDRV_PCM_ACCESS_RW_INTERLEAVED`: samples are read and written, those of a frame side
/// by side.
pub const RW_INTERLEAVED: u32 = 3;

/// `struct snd_ctl_elem_id`.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct ElemId {
    _numid: u32,
    pub iface: i32,
    _device: u32,
    _subdevice: u32,
    name: [u8; 44],
    _index: u32,
}

impl ElemId {
    pub const NONE: ElemId = ElemId { _numid: 0, iface: 0, _device: 0, _subdevice: 0, name: [0; 44], _index: 0 };

    /// Its name, up to the first NUL; empty if it is not UTF-8.
    pub fn name(&self) -> &str {
        let name = self.name.split(|&b| b == 0).next().unwrap_or_default();
        str::from_utf8(name).unwrap_or_default()
    }
}

/// `SNDRV_CTL_ELEM_IFACE_MIXER`: a volume, a switch or a choice, where others tell of
/// jacks and the places of channels.
pub const IFACE_MIXER: i32 = 2;

/// `struct snd_ctl_elem_list`.
#[repr(C)]
pub struct ElemList {
    pub offset: u32,
    /// How many `ids` has room for, how many the kernel wrote, and how many there are.
    pub space: u32,
    pub used: u32,
    pub count: u32,
    pub ids: *mut ElemId,
    pub _reserved: [u8; 50],
}

pub const TYPE_BOOLEAN: i32 = 1;
pub const TYPE_INTEGER: i32 = 2;

/// `struct snd_ctl_elem_info`, with the range of an integer's of its union.
#[repr(C)]
pub struct ElemInfo {
    pub id: ElemId,
    pub kind: i32,
    _access: u32,
    /// How many values it has, one for each channel.
    pub count: u32,
    _owner: i32,
    pub min: i64,
    pub max: i64,
    _value: [u64; 14],
    _reserved: [u8; 64],
}

impl ElemInfo {
    pub fn of(id: ElemId) -> ElemInfo {
        ElemInfo { id, kind: 0, _access: 0, count: 0, _owner: 0, min: 0, max: 0, _value: [0; 14], _reserved: [0; 64] }
    }
}

/// `struct snd_ctl_elem_value`, with the integers of its union, which a boolean has too.
#[repr(C)]
pub struct ElemValue {
    pub id: ElemId,
    _indirect: u32,
    pub values: [i64; 128],
    _reserved: [u8; 128],
}

impl ElemValue {
    pub fn of(id: ElemId) -> ElemValue {
        ElemValue { id, _indirect: 0, values: [0; 128], _reserved: [0; 128] }
    }
}

// The sizes that the calls' numbers hold.
const _: () = assert!(size_of::<HwParams>() == 608);
const _: () = assert!(size_of::<SwParams>() == 136);
const _: () = assert!(size_of::<ElemList>() == 80);
const _: () = assert!(size_of::<ElemInfo>() == 272);
const _: () = assert!(size_of::<ElemValue>() == 1224);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_ends_at_its_nul_or_its_end() {
        let mut id = ElemId::NONE;
        assert_eq!(id.name(), "");
        id.name[..4].copy_from_slice(b"Mic\0");
        assert_eq!(id.name(), "Mic");
        id.name = [b'x'; 44];
        assert_eq!(id.name().len(), 44);
        id.name = [0xff; 44];
        assert_eq!(id.name(), "");
    }

    #[test]
    fn a_mask_has_what_it_was_made_of() {
        assert!(Mask::only(32).has(32) && !Mask::only(32).has(0));
        assert!(!Mask::only(256).has(256));
    }
}
