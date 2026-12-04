//! The client against a fake ROM that works: what it writes, what it sends, and what it
//! refuses to send.

mod common;

use common::*;
use esprom::{Error, Op, Port, Region, Rom};
use std::time::Duration;

const SIZES: [u32; 5] = [MIB, 2 * MIB, 4 * MIB, 8 * MIB, 16 * MIB];

/// Up to four images in distinct sectors of a flash of `size`, of lengths that include
/// a single byte, whole blocks, and a last block shorter than 1 KiB.
fn images(rng: &mut Rng, size: u32) -> Vec<Image> {
    let sectors = (size / 4096) as usize;
    let mut out: Vec<Image> = vec![];
    let mut taken = vec![];
    for _ in 0..1 + rng.below(4) {
        let len = match rng.below(5) {
            0 => 1,
            1 => 1024 * (1 + rng.below(8)),
            2 => 1024 * rng.below(8) + 1 + rng.below(1023),
            3 => 4096,
            _ => 1 + rng.below(20_000),
        };
        let first = rng.below(sectors);
        let span = first..first + len.div_ceil(4096);
        if span.end > sectors || taken.iter().any(|t: &std::ops::Range<usize>| t.start < span.end && span.start < t.end)
        {
            continue;
        }
        taken.push(span);
        out.push(Image { offset: first as u32 * 4096, data: rng.bytes(len) });
    }
    if out.is_empty() {
        out.push(Image { offset: 0, data: vec![0x5A] });
    }
    out
}

/// The property: against a ROM that works, and fills what it may with noise, `flash`
/// succeeds, and the flash then holds exactly the images.
#[test]
fn random_regions_are_written_exactly() {
    let mut rng = Rng(1);
    for case in 0..300 {
        let size = SIZES[rng.below(SIZES.len())];
        let images = images(&mut rng, size);
        let mut fake = FakeRom::noisy(case);
        let result = session(&mut fake, size, &images);
        assert!(result.is_ok(), "case {case}: {result:?}");
        assert!(
            fake.holds(&images),
            "case {case}: {size:#x} {:?}",
            images.iter().map(|i| (i.offset, i.data.len())).collect::<Vec<_>>()
        );
        // The same again, with a fault at some request: `Ok` only if the flash holds them.
        let fault = (rng.below(fake.requests.len()), FAULTS[rng.below(FAULTS.len())]);
        let mut fake = FakeRom::noisy(case);
        fake.fault = Some(fault);
        if session(&mut fake, size, &images).is_ok() {
            assert!(fake.holds(&images), "case {case}: {fault:?}");
        }
    }
}

#[test]
fn a_rom_that_never_answers_gets_eight_syncs_and_nothing_else() {
    let mut deaf = Deaf(0);
    assert!(matches!(Rom::connect(&mut deaf).map(drop), Err(Error::NoSync)));
    assert_eq!(deaf.0, 8);
}

/// Takes every request and answers none: counts the SYNCs, and fails on anything else.
struct Deaf(usize);

impl Port for Deaf {
    fn write_all(&mut self, bytes: &[u8], _: std::time::Instant) -> std::io::Result<()> {
        assert_eq!(bytes[..2], [0xC0, 0x00]);
        assert_eq!(bytes[2], SYNC);
        self.0 += 1;
        Ok(())
    }

    fn read(&mut self, _: &mut [u8], _: std::time::Instant) -> std::io::Result<usize> {
        Ok(0)
    }
}

/// With our firmware's RTC watchdog armed, the writes come before it fires, and the
/// session lives.
#[test]
fn an_armed_watchdog_is_turned_off_in_time() {
    let images = [Image { offset: 0x1_0000, data: Rng(5).bytes(3000) }];
    // GET_SECURITY_INFO, the key, then the write that turns it off: the third request
    // after the sync.
    let mut fake = FakeRom::armed(1, 3);
    session(&mut fake, 4 * MIB, &images).unwrap();
    assert!(fake.holds(&images));
    assert_eq!(fake.regs[&WDTCONFIG0], 0);
    assert_eq!(fake.regs[&SWD_CONF], 0x84B0_0000);
}

/// One request sooner and the chip resets itself: the tty hangs up, and the client
/// ends in an error, not a hang.
#[test]
fn a_chip_that_resets_mid_session_ends_in_an_error() {
    let mut fake = FakeRom::armed(1, 2);
    let result = Rom::connect(&mut fake).map(drop);
    assert!(matches!(&result, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof), "{result:?}");
    assert_eq!(fake.requests.last().unwrap().word(0), WDTCONFIG0);
}

/// A write to the watchdog without its key first is ignored, as the chip's write
/// protection does: the fake cannot be turned off by accident.
#[test]
fn the_fake_watchdog_needs_its_key() {
    let mut fake = FakeRom::armed(1, 100);
    fake.write_all(&request(WRITE_REG, &words(&[WDTCONFIG0, 0, !0, 0]), 0), std::time::Instant::now()).unwrap();
    assert_ne!(fake.regs[&WDTCONFIG0], 0);
}

#[test]
fn a_one_byte_region_and_one_just_past_a_block() {
    for len in [1, 1023, 1024, 1025, 4095, 4096, 4097] {
        let images = [Image { offset: 0x20_0000, data: Rng(len as u64).bytes(len) }];
        let mut fake = FakeRom::new(len as u64);
        session(&mut fake, 4 * MIB, &images).unwrap();
        assert!(fake.holds(&images), "{len}");
        let blocks = fake.requests.iter().filter(|r| r.op == FLASH_DATA).count();
        assert_eq!(blocks, len.div_ceil(1024), "{len}");
    }
}

#[test]
fn regions_are_checked_before_anything_is_sent() {
    let data = vec![1; 5000];
    let at = |offset, len| Region { offset, data: &data[..len] };
    let cases: &[(u32, &[Region])] = &[
        (4 * MIB, &[]),
        (4 * MIB, &[at(0x1000, 0)]),
        (4 * MIB, &[at(0x1800, 10)]),
        (4 * MIB, &[at(4 * MIB - 4096, 4097)]),
        (4 * MIB, &[at(4 * MIB, 1)]),
        (4 * MIB, &[at(0xFFFF_F000, 4097)]),
        (4 * MIB, &[at(0x1000, 10), at(0x1000, 10)]),
        // The first ends in the sector where the second starts.
        (4 * MIB, &[at(0x2000, 10), at(0x1000, 4097)]),
        (0, &[at(0, 1)]),
        (32 * MIB, &[at(0, 1)]),
        (MIB + 1, &[at(0, 1)]),
    ];
    for (size, regions) in cases {
        let mut fake = FakeRom::new(1);
        let mut rom = Rom::connect(&mut fake).unwrap();
        let result = rom.flash(*size, regions);
        assert!(matches!(result, Err(Error::Invalid(_))), "{size:#x} {regions:?}: {result:?}");
        drop(rom);
        // SYNC, GET_SECURITY_INFO and the watchdogs' seven.
        assert_eq!(fake.requests.len(), 9, "{size:#x} {regions:?}: sent after connecting");
    }
    // Adjacent sectors are fine, and so is the end of the flash.
    let mut fake = FakeRom::new(1);
    let ok = [at(0x1000, 4096), at(0x2000, 1), at(4 * MIB - 4096, 4096)];
    Rom::connect(&mut fake).unwrap().flash(4 * MIB, &ok).unwrap();
}

/// Every frame of a session: only the nine commands, WRITE_REG and READ_REG only to the
/// four watchdog registers and only right after GET_SECURITY_INFO, never an encrypted
/// write.
#[test]
fn only_the_closed_set_is_sent() {
    let images = [Image { offset: 0x1000, data: vec![7; 3000] }, Image { offset: 0x30_0000, data: vec![9; 10] }];
    let mut fake = FakeRom::noisy(9);
    session(&mut fake, 4 * MIB, &images).unwrap();
    let ops: Vec<u8> = fake.requests.iter().map(|r| r.op).collect();
    let closed = [
        SYNC,
        WRITE_REG,
        READ_REG,
        SPI_SET_PARAMS,
        SPI_ATTACH,
        SPI_FLASH_MD5,
        GET_SECURITY_INFO,
        FLASH_BEGIN,
        FLASH_DATA,
    ];
    assert!(ops.iter().all(|op| closed.contains(op)), "{ops:02x?}");
    let registers = [0x6000_8098, 0x6000_80B0, 0x6000_80B4, 0x6000_80B8];
    for (i, r) in fake.requests.iter().enumerate() {
        match r.op {
            WRITE_REG | READ_REG => {
                assert!(registers.contains(&r.word(0)), "{:#x}", r.word(0));
                assert!((2..9).contains(&i) && ops[..2] == [SYNC, GET_SECURITY_INFO], "{ops:02x?}");
            }
            FLASH_BEGIN => assert_eq!((r.body.len(), r.word(4)), (20, 0), "encrypted"),
            FLASH_DATA => {}
            _ => assert_eq!(r.checksum, 0),
        }
    }
    // esptool's disable_watchdogs, and nothing else written.
    assert_eq!(
        fake.requests
            .iter()
            .filter(|r| r.op == WRITE_REG)
            .map(|r| (r.word(0), r.word(1), r.word(2)))
            .collect::<Vec<_>>(),
        [
            (WDTWPROTECT, 0x50D8_3AA1, !0),
            (WDTCONFIG0, 0, !0),
            (WDTWPROTECT, 0, !0),
            (SWD_WPROTECT, 0x8F1D_312A, !0),
            (SWD_CONF, 0x84B0_0000 | 1 << 31, !0),
            (SWD_WPROTECT, 0, !0),
        ]
    );
}

#[test]
fn a_chip_that_is_not_a_plain_esp32s3_gets_nothing_more() {
    // Chip id 5 (ESP32-S2 as esptool numbers it), secure boot on, flash encryption on,
    // and a count that is even but not zero.
    for (at, value) in [(12, 5), (0, 1), (4, 1), (4, 2), (1, 0x01)] {
        let mut fake = FakeRom::new(1);
        fake.security_info[at] = value;
        let result = Rom::connect(&mut fake).map(drop);
        assert!(matches!(result, Err(Error::Chip(_))), "{at} {value}: {result:?}");
        assert_eq!(fake.requests.len(), 2);
    }
}

#[test]
fn the_banner_before_the_first_frame_is_skipped() {
    let images = [Image { offset: 0, data: vec![1; 100] }];
    let mut fake = FakeRom::new(1);
    fake.print(BANNER);
    session(&mut fake, 2 * MIB, &images).unwrap();
    assert!(fake.holds(&images));
}

#[test]
fn endless_text_while_connecting_is_refused() {
    let mut fake = FakeRom::new(1);
    fake.print(&BANNER.repeat(40));
    assert!(matches!(Rom::connect(&mut fake).map(drop), Err(Error::Noise)));
}

#[test]
fn a_second_flash_starts_over() {
    let images = [Image { offset: 0x1_0000, data: Rng(3).bytes(5000) }];
    let mut fake = FakeRom::new(1);
    let mut rom = Rom::connect(&mut fake).unwrap();
    rom.flash(4 * MIB, &regions(&images)).unwrap();
    drop(rom);
    // A block the ROM refuses for its checksum, and counts: that makes no difference
    // to the next attempt. Before it: SYNC, GET_SECURITY_INFO, the watchdogs' seven,
    // SPI_SET_PARAMS, SPI_ATTACH, FLASH_BEGIN and block 0.
    let second_block = fake.requests.len() + 2 + 7 + 2 + 1 + 1;
    fake.fault = Some((second_block, Fault::BadChecksum));
    let images = [Image { offset: 0x1_0000, data: Rng(4).bytes(5000) }];
    let mut rom = Rom::connect(&mut fake).unwrap();
    let result = rom.flash(4 * MIB, &regions(&images));
    assert!(matches!(result, Err(Error::Refused { op: Op::FlashData, error: 7 })), "{result:?}");
    rom.flash(4 * MIB, &regions(&images)).unwrap();
    drop(rom);
    assert!(fake.holds(&images));
}

/// Each wait as long as the research file's measurements, with a margin, and no longer.
#[test]
fn the_deadlines() {
    let images = [Image { offset: 0, data: vec![3; MIB as usize] }];
    let mut fake = FakeRom::new(1);
    session(&mut fake, 4 * MIB, &images).unwrap();
    let longest = |op| {
        let index = fake.requests.iter().position(|r| r.op == op).unwrap() + 1;
        fake.waits.iter().filter(|(i, _)| *i == index).map(|(_, w)| *w).max().unwrap()
    };
    let near = |wait: Duration, secs: u64| {
        wait <= Duration::from_secs(secs) && wait > Duration::from_secs(secs) - Duration::from_millis(500)
    };
    assert!(near(longest(FLASH_BEGIN), 33), "{:?}", longest(FLASH_BEGIN));
    assert!(near(longest(SPI_FLASH_MD5), 11), "{:?}", longest(SPI_FLASH_MD5));
    assert!(near(longest(FLASH_DATA), 3));
    assert!(fake.waits.iter().all(|(_, w)| *w <= Duration::from_secs(33)));
}
