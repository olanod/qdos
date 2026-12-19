//! Events as a device's file gives them: `struct input_event`, read and parsed
//! from its bytes. What a device sends is untrusted: any record parses, as some
//! event, and a read fails only if it is not whole records.

#![forbid(unsafe_code)]

use rustix::{fd::AsFd, io::Errno};

use crate::error::{Error, Result};

/// `struct input_event` from `<linux/input.h>`, with the 64-bit time that
/// `__kernel_long_t` gives on x86_64 and aarch64: 24 bytes, in the machine's
/// byte order, its fields in this order.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub tv_sec: i64,
    pub tv_usec: i64,
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

pub const INPUT_EVENT_SIZE: usize = 24;

/// The most events a [`read`] takes.
const BATCH: usize = 64;

impl InputEvent {
    /// The event whose record starts `bytes`, if they hold a whole one.
    fn parse(bytes: &[u8]) -> Option<Self> {
        let (tv_sec, bytes) = bytes.split_first_chunk()?;
        let (tv_usec, bytes) = bytes.split_first_chunk()?;
        let (kind, bytes) = bytes.split_first_chunk()?;
        let (code, bytes) = bytes.split_first_chunk()?;
        let (value, _) = bytes.split_first_chunk()?;
        Some(InputEvent {
            tv_sec: i64::from_ne_bytes(*tv_sec),
            tv_usec: i64::from_ne_bytes(*tv_usec),
            kind: u16::from_ne_bytes(*kind),
            code: u16::from_ne_bytes(*code),
            value: i32::from_ne_bytes(*value),
        })
    }

    /// Its record, as the kernel gives and takes it, such as on `/dev/uinput`.
    pub fn to_bytes(self) -> [u8; INPUT_EVENT_SIZE] {
        let Self { tv_sec, tv_usec, kind, code, value } = self;
        let fields = tv_sec.to_ne_bytes().into_iter().chain(tv_usec.to_ne_bytes()).chain(kind.to_ne_bytes());
        let mut bytes = [0; INPUT_EVENT_SIZE];
        for (byte, field) in bytes.iter_mut().zip(fields.chain(code.to_ne_bytes()).chain(value.to_ne_bytes())) {
            *byte = field;
        }
        bytes
    }
}

/// The events waiting on `fd`, a device's file opened non-blocking, at most 64,
/// in one read; none if none wait. A read of no bytes is
/// [`Error::Disconnected`], and one that is not whole records, as no device
/// gives, [`Error::ShortRead`].
pub fn read(fd: impl AsFd) -> Result<Vec<InputEvent>> {
    let mut bytes = [0; BATCH * INPUT_EVENT_SIZE];
    match rustix::io::read(fd, &mut bytes) {
        Ok(0) => Err(Error::Disconnected),
        Ok(read) if read % INPUT_EVENT_SIZE != 0 => Err(Error::ShortRead),
        Ok(read) => {
            let records = bytes.get(..read).unwrap_or_default().chunks_exact(INPUT_EVENT_SIZE);
            Ok(records.filter_map(InputEvent::parse).collect())
        }
        Err(Errno::AGAIN) => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::pipe::{PipeFlags, pipe_with};

    /// What `read` makes of `bytes` written to a pipe.
    fn read_from(bytes: &[u8]) -> Result<Vec<InputEvent>> {
        let (reader, writer) = pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC).unwrap();
        if !bytes.is_empty() {
            assert_eq!(rustix::io::write(&writer, bytes).unwrap(), bytes.len());
        }
        read(&reader)
    }

    /// The record's layout: the seconds at 0, the microseconds at 8, the type at
    /// 16, the code at 18 and the value at 20.
    #[test]
    fn a_record_is_laid_out_as_the_kernel_s() {
        let event = InputEvent { tv_sec: -1, tv_usec: 999_999, kind: 1, code: 28, value: -2 };
        let mut record = [0; INPUT_EVENT_SIZE];
        let mut put = |at: usize, field: &[u8]| record[at..at + field.len()].copy_from_slice(field);
        put(0, &(-1i64).to_ne_bytes());
        put(8, &999_999i64.to_ne_bytes());
        put(16, &1u16.to_ne_bytes());
        put(18, &28u16.to_ne_bytes());
        put(20, &(-2i32).to_ne_bytes());
        assert_eq!(event.to_bytes(), record);
        assert_eq!(InputEvent::parse(&record), Some(event));
    }

    /// Any bytes of a record's length parse, as some event; fewer do not.
    #[test]
    fn any_bytes_are_an_event() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        for _ in 0..1000 {
            let bytes: [u8; INPUT_EVENT_SIZE] = std::array::from_fn(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            });
            assert_eq!(InputEvent::parse(&bytes).unwrap().to_bytes(), bytes);
            assert_eq!(InputEvent::parse(&bytes[..INPUT_EVENT_SIZE - 1]), None);
        }
    }

    /// A read takes whole records only, at most 64 at once; none waiting is none
    /// read, and a closed file is disconnected.
    #[test]
    fn a_read_takes_whole_records() {
        let events = [InputEvent { kind: 1, code: 28, value: 1, ..InputEvent::default() }, InputEvent::default()];
        assert_eq!(read_from(&events.map(InputEvent::to_bytes).concat()), Ok(events.to_vec()));
        let records = vec![0x5a; 100 * INPUT_EVENT_SIZE];
        assert_eq!(read_from(&records).map(|events| events.len()), Ok(BATCH));
        assert_eq!(read_from(&records[..INPUT_EVENT_SIZE + 5]), Err(Error::ShortRead));
        assert_eq!(read_from(&[]), Ok(Vec::new()));
        let (reader, writer) = pipe_with(PipeFlags::NONBLOCK).unwrap();
        drop(writer);
        assert_eq!(read(&reader), Err(Error::Disconnected));
    }
}
