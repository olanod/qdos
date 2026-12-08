//! Framing and the hello: what the decoder returns from a dirty stream.

mod common;

use common::{decode, hello, reference_cobs, reference_crc32, reference_wire, wire, Got, Rng, BOOT_TEXT};
use link::{encode, Frame, Hello, TooLong, BODY_MAX, VERSION, WIRE_MAX};
use std::num::NonZeroU32;

const HELLO: u8 = 1;
const MESSAGE: u8 = 2;

/// Frames to break: a hello, and messages empty, short, full of zeros and full length.
fn samples() -> Vec<Got> {
    let mut rng = Rng(1);
    vec![
        Got::Hello(hello(0x1234_5678, 0)),
        Got::Hello(hello(0x0000_0100, 0x00FF_0000)),
        Got::Message(vec![]),
        Got::Message(vec![0x42]),
        Got::Message(vec![0; 40]),
        Got::Message(rng.bytes(BODY_MAX)),
    ]
}

fn next() -> Got {
    Got::Message(b"next".to_vec())
}

/// Every length round trips, as the reference encodes it; a longer body is refused,
/// with nothing written.
#[test]
fn every_length_round_trips_and_a_longer_body_is_refused() {
    let mut rng = Rng(2);
    for len in 0..=BODY_MAX {
        for body in [vec![0; len], vec![0xFF; len], rng.bytes(len)] {
            let wire = wire(Frame::Message(&body));
            assert!(wire.len() <= WIRE_MAX, "{len}: {} bytes", wire.len());
            assert_eq!(wire, reference_wire(MESSAGE, &body), "{len}: not the reference encoding");
            assert_eq!(decode(&wire), [Got::Message(body)], "{len}");
            assert_eq!(decode(&wire[..wire.len() - 1]), [], "{len}: out before its closing zero");
        }
    }
    for len in [BODY_MAX + 1, BODY_MAX + 5, 4096] {
        let mut out = [0xAA; WIRE_MAX];
        assert_eq!(encode(Frame::Message(&vec![1; len]), &mut out), Err(TooLong));
        assert_eq!(out, [0xAA; WIRE_MAX], "{len}: written");
    }
}

/// The hello is frozen: any change to these bytes is a change of what every firmware
/// ever shipped understands.
#[test]
fn the_hello_is_frozen() {
    let identity: [u8; 32] = std::array::from_fn(|i| 0xA0 + i as u8);
    let hello = Hello {
        version: 1,
        session: NonZeroU32::new(0x1234_5678).unwrap(),
        heard: NonZeroU32::new(0x9ABC_DEF0),
        identity,
    };
    #[rustfmt::skip]
    let body = [
        b'Q', b'D', b'L', b'K',
        0x01, 0x00, // version
        0x78, 0x56, 0x34, 0x12, // session
        0xF0, 0xDE, 0xBC, 0x9A, // heard
        0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAF,
        0xB0, 0xB1, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF,
    ];
    #[rustfmt::skip]
    let expected = [
        0x00,
        // COBS code, kind 1, then the body up to the version's high byte, which is 0
        0x07, 0x01, b'Q', b'D', b'L', b'K', 0x01,
        // COBS code, then the rest of the body
        0x2D, 0x78, 0x56, 0x34, 0x12, 0xF0, 0xDE, 0xBC, 0x9A,
        0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAF,
        0xB0, 0xB1, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF,
        // CRC-32 of kind and body, little-endian
        0x05, 0x6B, 0x8A, 0x4C,
        0x00,
    ];
    assert_eq!(reference_crc32(&[&[HELLO][..], &body].concat()), 0x4C8A_6B05);
    assert_eq!(reference_wire(HELLO, &body), expected, "the literal is not the reference encoding");
    assert_eq!(wire(Frame::Hello(hello)), expected);
    assert_eq!(decode(&expected), [Got::Hello(hello)]);
}

/// Of any version, and with 0 as "none heard".
#[test]
fn a_hello_of_any_version_is_read() {
    assert_eq!(hello(7, 0).heard, None);
    for version in [0, VERSION, VERSION + 1, u16::MAX] {
        let h = Hello { version, ..hello(7, 0) };
        assert_eq!(decode(&wire(Frame::Hello(h))), [Got::Hello(h)]);
    }
}

/// A bad frame is skipped, and the frame after it still comes through: a hello of the
/// wrong length or magic, or from session 0; an unknown kind; a frame over the limit,
/// which is on the decoded frame (kind, body and CRC take at most 254 bytes: all of
/// those encode within 256, but not every 256-byte encoding is within the limit); one
/// too short for a kind and a CRC; and a run longer than any frame.
#[test]
fn bad_frames_are_skipped() {
    let mut bad: Vec<(String, Vec<u8>)> = vec![];
    let h = hello(7, 9);
    let body = [&b"QDLK"[..], &VERSION.to_le_bytes(), &7u32.to_le_bytes(), &9u32.to_le_bytes(), &h.identity].concat();
    assert_eq!(reference_wire(HELLO, &body), wire(Frame::Hello(h)));
    let mut hellos = vec![body[..45].to_vec(), [&body[..], &[1]].concat(), vec![], body[..4].to_vec()];
    for (at, value) in [(0, b'q'), (3, b'L'), (2, 0)] {
        hellos.push(body.clone());
        hellos.last_mut().unwrap()[at] = value;
    }
    hellos.push(body.clone());
    hellos.last_mut().unwrap()[6..10].fill(0); // session 0
    bad.extend(hellos.iter().map(|b| (format!("hello {b:02x?}"), reference_wire(HELLO, b))));

    for kind in [0, 3, 0x7F, 0xFF] {
        for body in [&b""[..], b"x", &[0; 46], &wire(Frame::Hello(hello(1, 2)))[2..48]] {
            bad.push((format!("kind {kind}, {} bytes", body.len()), reference_wire(kind, body)));
        }
    }

    let mut rng = Rng(3);
    let nonzero = |rng: &mut Rng, n| (0..n).map(|_| rng.byte() | 1).collect::<Vec<u8>>();
    let body = nonzero(&mut rng, BODY_MAX);
    assert_eq!(reference_wire(MESSAGE, &body), wire(Frame::Message(&body)));
    assert_eq!(decode(&reference_wire(MESSAGE, &body)), [Got::Message(body)]);
    // One byte over, without a zero: 257 bytes encoded.
    let over = nonzero(&mut rng, BODY_MAX + 1);
    bad.push(("over".into(), reference_wire(MESSAGE, &over)));
    // One byte over, with a zero: 256 bytes encoded, as long as the longest good frame.
    let mut with_zero = over;
    with_zero[100] = 0;
    assert!(reference_crc32(&[&[MESSAGE][..], &with_zero].concat()).to_le_bytes().iter().all(|&b| b != 0));
    bad.push(("over, with a zero".into(), reference_wire(MESSAGE, &with_zero)));
    assert_eq!(bad.last().unwrap().1.len(), 256 + 2);

    let crc_of_nothing = reference_crc32(&[]).to_le_bytes();
    let mut short = vec![vec![0, 0], vec![0, 1, 0], [vec![0], reference_cobs(&crc_of_nothing), vec![0]].concat()];
    short.extend((1..5).map(|n| [vec![0], reference_cobs(&vec![MESSAGE; n]), vec![0]].concat()));
    bad.extend(short.into_iter().map(|s| (format!("short {s:02x?}"), s)));

    for len in [255, 256, 257, 1000, 5000] {
        let run: Vec<u8> = (0..len).map(|i| (i % 255) as u8 + 1).collect();
        // Without the zero in front, the next frame's own zero ends the run.
        bad.push((format!("a run of {len}"), [&[0][..], &run].concat()));
        bad.push((format!("a run of {len}, no zero first"), run));
    }

    for (what, b) in bad {
        assert_eq!(decode(&[b, wire(next().frame())].concat()), [next()], "{what}");
    }
}

/// A frame cut anywhere yields nothing, and does not spoil the frame after it. Cut
/// before its closing zero only, it is whole: the next frame's zero closes it.
#[test]
fn every_prefix_yields_nothing() {
    for frame in samples() {
        let bytes = wire(frame.frame());
        for n in 0..bytes.len() {
            assert_eq!(decode(&bytes[..n]), [], "{frame:?} cut at {n}");
            let expected = if n == bytes.len() - 1 { vec![frame.clone(), next()] } else { vec![next()] };
            assert_eq!(decode(&[&bytes[..n], &wire(next().frame())].concat()), expected, "{frame:?} cut at {n}");
        }
    }
}

/// For these frames, every change of one byte, zeros included, to every other value
/// yields nothing but the next frame, with one exception. A frame of 254 non-zero bytes
/// (kind, body and CRC) encodes as one full block, and its closing zero changed to 1
/// adds an empty block: another encoding of the same bytes, which is read.
///
/// Observed, not guaranteed: a changed COBS code moves bytes around, which is not an
/// error a CRC always catches.
#[test]
fn every_byte_changed_yields_nothing() {
    let mut frames = samples();
    // A body that, with its kind and CRC, has no zero.
    let mut rng = Rng(6);
    let full = std::iter::repeat_with(|| (0..BODY_MAX).map(|_| rng.byte() | 1).collect::<Vec<u8>>())
        .find(|b| reference_crc32(&[&[MESSAGE][..], b].concat()).to_le_bytes().iter().all(|&x| x != 0))
        .unwrap();
    frames.push(Got::Message(full));
    let mut reread = vec![];
    for (n, frame) in frames.iter().enumerate() {
        let bytes = wire(frame.frame());
        for i in 0..bytes.len() {
            for flip in 1..=255u8 {
                let mut changed = bytes.clone();
                changed[i] ^= flip;
                changed.extend(wire(next().frame()));
                let out = decode(&changed);
                if out == [frame.clone(), next()] {
                    reread.push((n, i, flip));
                } else {
                    assert_eq!(out, [next()], "{frame:?}: byte {i} ^ {flip:#x}");
                }
            }
        }
    }
    let one_full_block = |n: &usize| wire(frames[*n].frame())[1] == 0xFF;
    let expected: Vec<_> = (0..frames.len()).filter(one_full_block).map(|n| (n, WIRE_MAX - 2, 1)).collect();
    assert!(expected.contains(&(frames.len() - 1, WIRE_MAX - 2, 1)));
    assert_eq!(reread, expected);
}

#[test]
fn boot_text_around_frames() {
    let (a, b) = (wire(Frame::Hello(hello(1, 2))), wire(Frame::Message(b"state")));
    let expected = [Got::Hello(hello(1, 2)), Got::Message(b"state".to_vec())];
    let text_with_zero = [BOOT_TEXT, &[0], BOOT_TEXT].concat();
    for text in [BOOT_TEXT, &text_with_zero, b"\xFF\xFE garbage"] {
        // Before, between, after, each touching a frame's zeros.
        assert_eq!(decode(&[text, &a, text, &b, text].concat()), expected);
    }
    // Two frames sharing a zero.
    assert_eq!(decode(&[&a[..], &b[1..]].concat()), expected);
    // Zeros in a row.
    assert_eq!(decode(&[&[0, 0, 0][..], &a, &[0, 0, 0, 0], &b, &[0, 0]].concat()), expected);
}

/// Random bytes, some of them dense in zeros, never panic and never make a frame.
#[test]
fn random_bytes_yield_nothing() {
    let mut rng = Rng(4);
    for _ in 0..20_000 {
        let len = rng.below(600);
        let zeros = [0, 2, 8, 64][rng.below(4)];
        let input: Vec<u8> = (0..len).map(|_| if zeros > 0 && rng.one_in(zeros) { 0 } else { rng.byte() }).collect();
        assert_eq!(decode(&input), [], "{input:02x?}");
    }
}

/// Streams of good frames with random edits: what comes out is some of what went in, in
/// order, and a clean frame after the damage still comes through.
#[test]
fn edited_streams_yield_only_what_was_sent() {
    let mut rng = Rng(5);
    for _ in 0..20_000 {
        let frames: Vec<Got> = (0..1 + rng.below(6))
            .map(|_| match rng.below(3) {
                0 => Got::Hello(Hello {
                    version: [VERSION, rng.byte() as u16][rng.below(2)],
                    session: NonZeroU32::new(rng.next() as u32 | 1).unwrap(),
                    heard: NonZeroU32::new([0, rng.next() as u32][rng.below(2)]),
                    identity: rng.bytes(32).try_into().unwrap(),
                }),
                1 => Got::Message(rng.some(BODY_MAX + 1)),
                _ => Got::Message(rng.some(8)),
            })
            .collect();
        let mut stream: Vec<u8> = frames.iter().flat_map(|f| wire(f.frame())).collect();
        for _ in 0..1 + rng.below(6) {
            let at = rng.below(stream.len() + 1);
            match rng.below(7) {
                0 if at < stream.len() => stream[at] ^= rng.byte() | 1,
                1 if at < stream.len() => stream[at] = 0,
                2 if at < stream.len() => drop(stream.remove(at)),
                3 => stream.insert(at, rng.byte()),
                4 => drop(stream.splice(at..at, BOOT_TEXT.iter().copied())),
                5 => {
                    let n = rng.below(16).min(stream.len() - at);
                    drop(stream.drain(at..at + n));
                }
                _ => drop(stream.splice(at..at, rng.some(300))),
            }
        }
        let out = decode(&[stream, wire(next().frame())].concat());
        let (last, out) = out.split_last().unwrap();
        assert_eq!(*last, next());
        // A subsequence of what was sent.
        let mut rest = frames.iter();
        for f in out {
            assert!(rest.any(|s| s == f), "not sent, or out of order: {f:?}\nsent {frames:?}");
        }
    }
}
