//! A device that fails or lies: every operation ends in an error, at once, and never
//! in a `flash` that reports success without the flash holding the data.

mod common;

use common::*;
use esprom::{Error, Op, Port};
use std::{collections::VecDeque, io, time::Instant};

const SIZE: u32 = 4 * MIB;

/// Two regions, the second past the 2 MiB the ROM assumes without SPI_SET_PARAMS, each
/// with a last block shorter than 1 KiB.
fn images() -> Vec<Image> {
    vec![Image { offset: 0x1000, data: Rng(1).bytes(1500) }, Image { offset: 0x20_0000, data: Rng(2).bytes(2049) }]
}

#[test]
fn a_fault_at_every_step_ends_in_an_error() {
    let images = images();
    let mut clean = FakeRom::new(1);
    session(&mut clean, SIZE, &images).unwrap();
    let requests = clean.requests;
    let last = requests.len() - 1;
    for (at, request) in requests.iter().enumerate() {
        for fault in FAULTS {
            let mut fake = FakeRom::new(1);
            fake.fault = Some((at, fault));
            let result = session(&mut fake, SIZE, &images);
            let what = format!("{fault:?} at request {at} ({:#04x}): {result:?}", request.op);
            // A SYNC is tried again, unless the port fails; a fault that changes
            // nothing, or comes after the last reply, leaves the flash written.
            let harmless = (at == 0 && fault != Fault::Die)
                || ([Fault::CorruptWrite, Fault::BadChecksum].contains(&fault) && request.op != FLASH_DATA)
                || (fault == Fault::ResetAfter && at == last);
            if harmless {
                assert!(result.is_ok() && fake.holds(&images), "{what}");
                continue;
            }
            let expected = match fault {
                Fault::Silence | Fault::Cut => matches!(result, Err(Error::Timeout(_))),
                Fault::Garbage => matches!(result, Err(Error::Malformed(_) | Error::Timeout(_))),
                // The banner where a reply should be.
                Fault::WrongOp | Fault::Reset | Fault::ResetAfter => matches!(result, Err(Error::Malformed(_))),
                Fault::ErrorStatus => matches!(result, Err(Error::Refused { .. })),
                // The ROM's own refusal, from the fake's model of it.
                Fault::BadChecksum => matches!(result, Err(Error::Refused { op: Op::FlashData, error: 7 })),
                Fault::Die => matches!(result, Err(Error::Io(_))),
                Fault::CorruptWrite => {
                    let begun = requests[..at].iter().rev().find(|r| r.op == FLASH_BEGIN).unwrap().word(3);
                    matches!(result, Err(Error::Mismatch { offset }) if offset == begun)
                }
            };
            assert!(expected, "{what}");
            // Nothing after the failed request: no retry, no block after a refused one.
            let sent = match fault {
                Fault::CorruptWrite => fake.requests.len(),
                Fault::ResetAfter => at + 2,
                _ => at + 1,
            };
            assert_eq!(fake.requests.len(), sent, "{what}");
        }
    }
}

/// The fake's output, with the byte at `at` changed to `with`, or cut there if `None`.
struct Tamper<'a> {
    rom: &'a mut FakeRom,
    at: usize,
    with: Option<u8>,
    read: usize,
}

impl Port for Tamper<'_> {
    fn write_all(&mut self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
        self.rom.write_all(bytes, deadline)
    }

    fn read(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        if self.with.is_none() && self.read >= self.at {
            return Ok(0);
        }
        let n = self.rom.read(buf, deadline)?;
        let start = self.read;
        self.read += n;
        match (self.at.checked_sub(start).filter(|&i| i < n), self.with) {
            (Some(i), Some(with)) => buf[i] = with,
            (Some(i), None) => return Ok(i),
            (None, _) => {}
        }
        Ok(n)
    }
}

/// Every prefix of a session's replies, and changes of every byte. A byte the client is
/// meant to read fails the session; one it is meant to ignore does not; and whatever
/// happens, `Ok` means the flash holds the data.
#[test]
fn every_prefix_and_byte_change_of_the_replies() {
    let images = [Image { offset: 0x1000, data: Rng(3).bytes(1500) }];
    let mut clean = FakeRom::new(1);
    session(&mut clean, SIZE, &images).unwrap();
    let (mut ignored, mut refused) = (0, 0);
    for (at, &(original, ignorable)) in clean.sent.iter().enumerate() {
        let mut fake = FakeRom::new(1);
        let result = session(Tamper { rom: &mut fake, at, with: None, read: 0 }, SIZE, &images);
        assert!(result.is_err(), "cut at {at}");
        for with in [original ^ 0x01, original ^ 0x80, 0x00, 0xFF, 0xC0, 0xDB] {
            if with == original {
                continue;
            }
            let mut fake = FakeRom::new(1);
            let result = session(Tamper { rom: &mut fake, at, with: Some(with), read: 0 }, SIZE, &images);
            let what = format!("{original:#04x} at {at} to {with:#04x}: {result:?}");
            if result.is_ok() {
                assert!(fake.holds(&images), "{what}");
            }
            // Outside the sync replies, a `c0` or `db` breaks the frame wherever it is.
            if !ignorable {
                assert!(result.is_err(), "{what}");
                refused += 1;
            } else if ![0xC0, 0xDB].contains(&with) {
                assert!(result.is_ok(), "{what}");
                ignored += 1;
            }
        }
    }
    assert!(ignored > 300 && refused > 300, "{ignored} {refused}");
}

/// Answers each request with random bytes, `c0` among them often; after eight good
/// sync replies, if `synced`.
struct Babble {
    rng: Rng,
    out: VecDeque<u8>,
    synced: bool,
}

impl Port for Babble {
    fn write_all(&mut self, _: &[u8], _: Instant) -> io::Result<()> {
        if std::mem::take(&mut self.synced) {
            self.out.extend(hex("c0 01 08 0400 07071220 00000000 c0").repeat(8));
        }
        for _ in 0..self.rng.below(80) {
            let b = if self.rng.below(8) == 0 { 0xC0 } else { self.rng.byte() };
            self.out.push_back(b);
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], _: Instant) -> io::Result<usize> {
        let n = buf.len().min(self.out.len());
        buf.iter_mut().zip(self.out.drain(..n)).for_each(|(b, x)| *b = x);
        Ok(n)
    }
}

#[test]
fn random_bytes_never_flash() {
    for seed in 0..4000 {
        let port = Babble { rng: Rng(seed), out: VecDeque::new(), synced: seed % 2 == 0 };
        let result = session(port, SIZE, &images());
        assert!(result.is_err(), "{seed}");
    }
}
