//! ALSA ioctl opcodes computed via rustix.

use super::ctl_abi::*;
use super::pcm_abi::*;
use rustix::ioctl::{Opcode, opcode};

// -- PCM ioctls (type 'A') --

pub const PCM_HW_REFINE: Opcode = opcode::read_write::<SndPcmHwParams>(b'A', 0x10);
pub const PCM_HW_PARAMS: Opcode = opcode::read_write::<SndPcmHwParams>(b'A', 0x11);
pub const PCM_SW_PARAMS: Opcode = opcode::read_write::<SndPcmSwParams>(b'A', 0x13);
pub const PCM_PREPARE: Opcode = opcode::none(b'A', 0x40);
pub const PCM_START: Opcode = opcode::none(b'A', 0x42);
pub const PCM_DROP: Opcode = opcode::none(b'A', 0x43);
pub const PCM_DRAIN: Opcode = opcode::none(b'A', 0x44);
pub const PCM_WRITEI_FRAMES: Opcode = opcode::write::<SndXferi>(b'A', 0x50);
pub const PCM_READI_FRAMES: Opcode = opcode::read::<SndXferi>(b'A', 0x51);
pub const PCM_SYNC_PTR: Opcode = opcode::read_write::<SndPcmSyncPtr>(b'A', 0x23);
pub const PCM_DELAY: Opcode = opcode::read::<i64>(b'A', 0x21);

// -- Control ioctls (type 'U') --

pub const CTL_CARD_INFO: Opcode = opcode::read::<SndCtlCardInfo>(b'U', 0x01);
pub const CTL_ELEM_LIST: Opcode = opcode::read_write::<SndCtlElemList>(b'U', 0x10);
pub const CTL_ELEM_INFO: Opcode = opcode::read_write::<SndCtlElemInfo>(b'U', 0x11);
pub const CTL_ELEM_READ: Opcode = opcode::read_write::<SndCtlElemValue>(b'U', 0x12);
pub const CTL_ELEM_WRITE: Opcode = opcode::read_write::<SndCtlElemValue>(b'U', 0x13);
pub const CTL_SUBSCRIBE_EVENTS: Opcode = opcode::read_write::<i32>(b'U', 0x16);
