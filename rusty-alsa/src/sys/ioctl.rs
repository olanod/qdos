//! ALSA ioctl number computation and constants.

const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;

const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

const IOC_NONE: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> u32 {
    (dir << IOC_DIRSHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | ((size as u32) << IOC_SIZESHIFT)
}

const fn io(ty: u8, nr: u8) -> u32 {
    ioc(IOC_NONE, ty, nr, 0)
}
const fn ior(ty: u8, nr: u8, size: usize) -> u32 {
    ioc(IOC_READ, ty, nr, size)
}
const fn iow(ty: u8, nr: u8, size: usize) -> u32 {
    ioc(IOC_WRITE, ty, nr, size)
}
const fn iowr(ty: u8, nr: u8, size: usize) -> u32 {
    ioc(IOC_READ | IOC_WRITE, ty, nr, size)
}

use super::pcm_abi::*;
use super::ctl_abi::*;
use core::mem::size_of;

// -- PCM ioctls (type 'A') --

pub const PCM_HW_REFINE: u32 = iowr(b'A', 0x10, size_of::<SndPcmHwParams>());
pub const PCM_HW_PARAMS: u32 = iowr(b'A', 0x11, size_of::<SndPcmHwParams>());
pub const PCM_SW_PARAMS: u32 = iowr(b'A', 0x13, size_of::<SndPcmSwParams>());
pub const PCM_PREPARE: u32 = io(b'A', 0x40);
pub const PCM_START: u32 = io(b'A', 0x42);
pub const PCM_DROP: u32 = io(b'A', 0x43);
pub const PCM_DRAIN: u32 = io(b'A', 0x44);
pub const PCM_PAUSE: u32 = iow(b'A', 0x45, size_of::<i32>());
pub const PCM_RESUME: u32 = io(b'A', 0x47);
pub const PCM_WRITEI_FRAMES: u32 = iow(b'A', 0x50, size_of::<SndXferi>());
pub const PCM_READI_FRAMES: u32 = ior(b'A', 0x51, size_of::<SndXferi>());
pub const PCM_SYNC_PTR: u32 = iowr(b'A', 0x23, size_of::<SndPcmSyncPtr>());
pub const PCM_DELAY: u32 = ior(b'A', 0x21, size_of::<i64>()); // snd_pcm_sframes_t = isize
pub const PCM_HWSYNC: u32 = io(b'A', 0x22);

// -- Control ioctls (type 'U') --

pub const CTL_CARD_INFO: u32 = ior(b'U', 0x01, size_of::<SndCtlCardInfo>());
pub const CTL_ELEM_LIST: u32 = iowr(b'U', 0x10, size_of::<SndCtlElemList>());
pub const CTL_ELEM_INFO: u32 = iowr(b'U', 0x11, size_of::<SndCtlElemInfo>());
pub const CTL_ELEM_READ: u32 = iowr(b'U', 0x12, size_of::<SndCtlElemValue>());
pub const CTL_ELEM_WRITE: u32 = iowr(b'U', 0x13, size_of::<SndCtlElemValue>());
pub const CTL_SUBSCRIBE_EVENTS: u32 = iowr(b'U', 0x16, size_of::<i32>());
