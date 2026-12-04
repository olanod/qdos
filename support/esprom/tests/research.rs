//! The research file's bytes and behaviours (`docs/research/t4-s3.md`): what the client
//! sends is what was sent to the chip, and what the fake answers is what the chip
//! answered.

mod common;

use common::*;
use esprom::Port;
use md5::{Digest, Md5};
use std::time::Instant;

const SYNC_TX: &str = "c0 00 08 2400 00000000 07071220 \
    55555555 55555555 55555555 55555555 55555555 55555555 55555555 55555555 c0";

/// The watchdogs turned off on the board (2026-12-04, after the research file): the RTC
/// watchdog's key, WDTCONFIG0 = 0, the lock; the super watchdog's key, SWD_CONF read
/// and written back with bit 31, the lock.
const WATCHDOG_TX: [&str; 7] = [
    "c0 00 09 1000 00000000 b0800060 a13ad850 ffffffff 00000000 c0",
    "c0 00 09 1000 00000000 98800060 00000000 ffffffff 00000000 c0",
    "c0 00 09 1000 00000000 b0800060 00000000 ffffffff 00000000 c0",
    "c0 00 09 1000 00000000 b8800060 2a311d8f ffffffff 00000000 c0",
    "c0 00 0a 0400 00000000 b4800060 c0",
    "c0 00 09 1000 00000000 b4800060 0000b084 ffffffff 00000000 c0",
    "c0 00 09 1000 00000000 b8800060 00000000 ffffffff 00000000 c0",
];

/// The frames of "Exchanges, as bytes" and "Writing flash" the client sends, literally.
#[test]
fn the_client_sends_the_captured_requests() {
    let image = Image { offset: 0x81_0000, data: pattern(2, 0x2000) };
    let mut fake = FakeRom::new(1);
    session(&mut fake, 16 * MIB, std::slice::from_ref(&image)).unwrap();
    let sent = |op| fake.requests.iter().find(|r| r.op == op).unwrap().clone();
    assert_eq!(sent(SYNC).wire, hex(SYNC_TX));
    assert_eq!(sent(GET_SECURITY_INFO).wire, hex("c0 00 14 0000 00000000 c0"));
    // The watchdog writes as sent to the board, right after GET_SECURITY_INFO.
    let watchdogs: Vec<Vec<u8>> = fake.requests[2..9].iter().map(|r| r.wire.clone()).collect();
    assert_eq!(watchdogs, WATCHDOG_TX.map(hex));
    assert_eq!(
        sent(SPI_SET_PARAMS).wire,
        hex("c0 00 0b 1800 00000000 00000000 00000001 00000100 00100000 00010000 ffff0000 c0")
    );
    assert_eq!(sent(SPI_ATTACH).wire, hex("c0 00 0d 0800 00000000 00000000 00000000 c0"));
    assert_eq!(sent(FLASH_BEGIN).wire, hex("c0 00 02 1400 00000000 00200000 08000000 00040000 00008100 00000000 c0"));
    // The block holds bytes that are escaped: only the header is compared on the wire.
    let data = sent(FLASH_DATA);
    assert_eq!(data.wire[..25], hex("c0 00 03 1004 45000000 00040000 00000000 00000000 00000000"));
    assert_eq!(data.body[16..], image.data[..1024]);

    // The captured MD5 is of 64 KiB at 0.
    let mut fake = FakeRom::new(2);
    session(&mut fake, 16 * MIB, &[Image { offset: 0, data: vec![0x42; 0x1_0000] }]).unwrap();
    let md5 = fake.requests.iter().find(|r| r.op == SPI_FLASH_MD5).unwrap();
    assert_eq!(md5.wire, hex("c0 00 13 1000 00000000 00000000 00000100 00000000 00000000 c0"));
}

fn ask(fake: &mut FakeRom, wire: &[u8]) -> Vec<u8> {
    fake.write_all(wire, Instant::now()).unwrap();
    fake.take_output()
}

/// The status, error and last two bytes of the one reply in `wire`.
fn outcome(wire: &[u8]) -> [u8; 4] {
    assert_eq!((wire[0], wire[wire.len() - 1]), (0xC0, 0xC0));
    let content = unslip(&wire[1..wire.len() - 1]);
    assert_eq!(usize::from(u16::from_le_bytes([content[2], content[3]])), content.len() - 8);
    content[content.len() - 4..].try_into().unwrap()
}

fn block(fake: &mut FakeRom, seq: u32, data: &[u8], checksum_ok: bool) -> [u8; 4] {
    let sum = u32::from(data.iter().fold(0xEF, |c, b| c ^ b)) ^ u32::from(!checksum_ok);
    let body = [words(&[data.len() as u32, seq, 0, 0]), data.to_vec()].concat();
    outcome(&ask(fake, &request(FLASH_DATA, &body, sum)))
}

fn begin(fake: &mut FakeRom, offset: u32, size: u32) -> [u8; 4] {
    outcome(&ask(fake, &request(FLASH_BEGIN, &words(&[size, size.div_ceil(1024), 1024, offset, 0]), 0)))
}

fn params(fake: &mut FakeRom, size: u32) {
    let body = words(&[0, size, 0x1_0000, 0x1000, 0x100, 0xFFFF]);
    assert_eq!(outcome(&ask(fake, &request(SPI_SET_PARAMS, &body, 0)))[0], 0);
}

fn md5(fake: &mut FakeRom, offset: u32, size: u32) -> Vec<u8> {
    ask(fake, &request(SPI_FLASH_MD5, &words(&[offset, size, 0, 0]), 0))
}

#[test]
fn the_fake_answers_as_the_chip_did() {
    let mut fake = FakeRom::new(3);
    assert_eq!(ask(&mut fake, &hex(SYNC_TX)), hex("c0 01 08 0400 07071220 00000000 c0").repeat(8));
    assert_eq!(ask(&mut fake, &hex(WATCHDOG_TX[0])), hex("c0 01 09 0400 00000000 00000000 c0"));
    assert_eq!(ask(&mut fake, &hex(WATCHDOG_TX[4])), hex("c0 01 0a 0400 0000b084 00000000 c0"));
    assert_eq!(ask(&mut fake, &hex("c0 00 0a 0400 00000000 44700060 c0")), hex("c0 01 0a 0400 b0d564e6 00000000 c0"));
    assert_eq!(
        ask(&mut fake, &hex("c0 00 14 0000 00000000 c0")),
        hex("c0 01 14 1800 00000000 00000000 00 0000000000000c 09000000 00000000 00000000 c0")
    );
    let params = "c0 00 0b 1800 00000000 00000000 00000001 00000100 00100000 00010000 ffff0000 c0";
    assert_eq!(ask(&mut fake, &hex(params)), hex("c0 01 0b 0400 07071220 00000000 c0"));
    assert_eq!(
        ask(&mut fake, &hex("c0 00 0d 0800 00000000 00000000 00000000 c0")),
        hex("c0 01 0d 0400 07071220 00000000 c0")
    );

    let md5_tx = hex("c0 00 13 1000 00000000 00000000 00000100 00000000 00000000 c0");
    let digest: String = Md5::digest(fake.read_flash(0, 0x1_0000)).iter().map(|b| format!("{b:02x}")).collect();
    let expected = [hex("c0 01 13 2400 07071220"), digest.into_bytes(), hex("00000000 c0")].concat();
    assert_eq!(ask(&mut fake, &md5_tx), expected);

    let begin_tx = hex("c0 00 02 1400 00000000 00200000 08000000 00040000 00008100 00000000 c0");
    assert_eq!(ask(&mut fake, &begin_tx), hex("c0 01 02 0400 07071220 0000ffff c0"));
    let first = &pattern(2, 0x2000)[..1024];
    assert_eq!(
        ask(&mut fake, &request(FLASH_DATA, &[words(&[1024, 0, 0, 0]), first.to_vec()].concat(), 0x45)),
        hex("c0 01 03 0400 07071220 0000ffff c0")
    );
    assert_eq!(block(&mut fake, 0, first, true), hex("01053839")[..], "the same block again is out of sequence");
    assert_eq!(block(&mut fake, 1, first, false), hex("0107ffff")[..], "a bad checksum");

    // Refused, with a body of the usual length and the status at the same place.
    let refused = md5(&mut fake, 0xFF_F000, 0x2000);
    assert_eq!(refused[..9], hex("c0 01 13 2400 07071220"));
    assert_eq!(outcome(&refused), hex("0109ffff")[..]);
}

#[test]
fn the_flash_is_2_mib_until_spi_set_params() {
    let mut fake = FakeRom::new(4);
    assert_eq!(begin(&mut fake, 0x80_0000, 1024)[..2], [1, 6]);
    assert!(fake.sectors_touched().is_empty(), "nothing is erased");
    assert_eq!(outcome(&md5(&mut fake, 0x80_0000, 1024))[..2], [1, 9]);
    assert_eq!(outcome(&md5(&mut fake, 0x1F_F000, 0x2000))[..2], [1, 9], "across the line");
    params(&mut fake, 16 * MIB);
    assert_eq!(outcome(&md5(&mut fake, 0x80_0000, 1024))[0], 0);
    assert_eq!(outcome(&md5(&mut fake, 0xFF_F000, 0x2000))[..2], [1, 9], "past 16 MiB");
}

/// `flashwrite.py badsum2`: the block after a refused one lands where it belonged.
#[test]
fn a_block_with_a_bad_checksum_is_refused_but_counted() {
    let mut fake = FakeRom::new(5);
    params(&mut fake, 16 * MIB);
    let image = pattern(9, 2048);
    let (b0, b1) = image.split_at(1024);
    assert_eq!(begin(&mut fake, 0x86_0000, 2048)[0], 0);
    assert_eq!(block(&mut fake, 0, b0, false), hex("0107ffff")[..]);
    // Accepted, with the refusal's error code, stale.
    assert_eq!(block(&mut fake, 1, b1, true), hex("0007ffff")[..]);
    assert_eq!(block(&mut fake, 0, b0, true)[..2], [1, 5]);
    assert_eq!(fake.read_flash(0x86_0000, 1024), b1);
    assert_eq!(fake.read_flash(0x86_0400, 1024), [0xFF; 1024]);
}

/// `flashwrite.py badseq`.
#[test]
fn a_block_out_of_sequence_is_refused_and_the_right_one_then_taken() {
    let mut fake = FakeRom::new(6);
    params(&mut fake, 16 * MIB);
    let image = pattern(5, 4096);
    assert_eq!(begin(&mut fake, 0x83_0000, 4096)[0], 0);
    assert_eq!(block(&mut fake, 2, &image[2048..3072], true)[..2], [1, 5]);
    for (seq, data) in image.chunks(1024).enumerate() {
        assert_eq!(block(&mut fake, seq as u32, data, true)[0], 0);
    }
    assert_eq!(fake.read_flash(0x83_0000, 4096), image);
}

/// `flashwrite.py unaligned`: a refused FLASH_BEGIN keeps its offset, and the next block
/// programs flash that was not erased.
#[test]
fn a_refused_flash_begin_keeps_its_offset() {
    let mut fake = FakeRom::new(7);
    params(&mut fake, 16 * MIB);
    let (first, second) = (pattern(6, 0x2000), pattern(7, 1024));
    assert_eq!(begin(&mut fake, 0x84_0000, 0x2000)[0], 0);
    for (seq, data) in first.chunks(1024).enumerate() {
        assert_eq!(block(&mut fake, seq as u32, data, true)[0], 0);
    }
    assert_eq!(begin(&mut fake, 0x84_0800, 1024)[..2], [1, 6]);
    assert_eq!(block(&mut fake, 0, &second, true)[..2], [1, 8]);
    let anded: Vec<u8> = first[0x800..0xC00].iter().zip(&second).map(|(a, b)| a & b).collect();
    assert_eq!(fake.read_flash(0x84_0800, 1024), anded);
    assert_eq!(fake.read_flash(0x84_0000, 0x800), first[..0x800]);
}
