//! V4L2 ioctl opcodes.

use super::abi::*;
use rustix::ioctl::{Opcode, opcode};

// V4L2 ioctl type letter
const V: u8 = b'V';

pub const QUERYCAP: Opcode = opcode::read::<V4l2Capability>(V, 0);
pub const G_FMT: Opcode = opcode::read_write::<V4l2Format>(V, 4);
pub const S_FMT: Opcode = opcode::read_write::<V4l2Format>(V, 5);
pub const REQBUFS: Opcode = opcode::read_write::<V4l2RequestBuffers>(V, 8);
pub const QUERYBUF: Opcode = opcode::read_write::<V4l2Buffer>(V, 9);
pub const QBUF: Opcode = opcode::read_write::<V4l2Buffer>(V, 15);
pub const DQBUF: Opcode = opcode::read_write::<V4l2Buffer>(V, 17);
pub const STREAMON: Opcode = opcode::write::<StreamType>(V, 18);
pub const STREAMOFF: Opcode = opcode::write::<StreamType>(V, 19);
