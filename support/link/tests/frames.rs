//! Framing and the hello: what the decoder returns from a dirty stream.

mod common;

use common::{decode, hello, reference_cobs, reference_crc32, reference_wire, wire, Got, Rng, BOOT_TEXT};
use link::{encode, Decoder, Frame, Hello, TooLong, BODY_MAX, VERSION, WIRE_MAX};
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

/// Every frame in `stream`, with the index of the byte that ended it.
fn frames_at(stream: &[u8]) -> Vec<(usize, Got)> {
    let mut decoder = Decoder::new();
    stream.iter().enumerate().filter_map(|(i, &b)| decoder.push(b).map(|f| (i, Got::from(f)))).collect()
}

#[test]
fn every_length_round_trips() {
    let mut rng = Rng(2);
    for len in 0..=BODY_MAX {
        for body in [vec![0; len], vec![0xFF; len], rng.bytes(len)] {
            let wire = wire(Frame::Message(&body));
            assert!(wire.len() <= WIRE_MAX, "{len}: {} bytes", wire.len());
            assert_eq!(wire, reference_wire(MESSAGE, &body), "{len}: not the reference encoding");
            assert_eq!(frames_at(&wire), [(wire.len() - 1, Got::Message(body))], "{len}");
        }
    }
}

#[test]
fn a_body_too_long_is_refused() {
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

#[test]
fn a_hello_of_any_version_is_read() {
    for version in [0, VERSION + 1, u16::MAX] {
        let h = Hello { version, ..hello(7, 0) };
        assert_eq!(decode(&wire(Frame::Hello(h))), [Got::Hello(h)]);
    }
    // 0 is "none heard".
    assert_eq!(hello(7, 0).heard, None);
    assert_eq!(decode(&wire(Frame::Hello(hello(7, 0)))), [Got::Hello(hello(7, 0))]);
}

/// A hello of the wrong length or magic, or from session 0, is skipped, and the frame
/// after it still comes through.
#[test]
fn a_bad_hello_is_skipped() {
    let h = hello(7, 9);
    let body = [&b"QDLK"[..], &VERSION.to_le_bytes(), &7u32.to_le_bytes(), &9u32.to_le_bytes(), &h.identity].concat();
    assert_eq!(reference_wire(HELLO, &body), wire(Frame::Hello(h)));
    let mut bad = vec![body[..45].to_vec(), [&body[..], &[1]].concat(), vec![], body[..4].to_vec()];
    for (at, value) in [(0, b'q'), (3, b'L'), (2, 0)] {
        let mut b = body.clone();
        b[at] = value;
        bad.push(b);
    }
    // Session 0.
    let mut b = body.clone();
    b[6..10].fill(0);
    bad.push(b);
    for b in &bad {
        let next = wire(Frame::Message(b"next"));
        assert_eq!(decode(&[reference_wire(HELLO, b), next].concat()), [Got::Message(b"next".to_vec())], "{b:02x?}");
    }
}

#[test]
fn unknown_kinds_are_skipped() {
    let next = wire(Frame::Message(b"next"));
    for kind in [0, 3, 0x7F, 0xFF] {
        for body in [&b""[..], b"x", &[0; 46], &wire(Frame::Hello(hello(1, 2)))[2..48]] {
            let stream = [reference_wire(kind, body), next.clone()].concat();
            assert_eq!(decode(&stream), [Got::Message(b"next".to_vec())], "kind {kind}");
        }
    }
}

/// The limit is on the decoded frame: kind, body and CRC take at most 254 bytes. All of
/// those encode within 256, but not every 256-byte encoding is within the limit.
#[test]
fn the_limit_is_on_the_decoded_frame() {
    let next = wire(Frame::Message(b"next"));
    let mut rng = Rng(3);
    let nonzero = |rng: &mut Rng, n| (0..n).map(|_| rng.byte() | 1).collect::<Vec<u8>>();

    let body = nonzero(&mut rng, BODY_MAX);
    assert_eq!(reference_wire(MESSAGE, &body), wire(Frame::Message(&body)));
    assert_eq!(decode(&reference_wire(MESSAGE, &body)), [Got::Message(body)]);

    // One byte over, without a zero: 257 bytes encoded.
    let over = nonzero(&mut rng, BODY_MAX + 1);
    let mut bad = vec![reference_wire(MESSAGE, &over)];
    // One byte over, with a zero: 256 bytes encoded, as long as the longest good frame.
    let mut with_zero = over.clone();
    with_zero[100] = 0;
    bad.push(reference_wire(MESSAGE, &with_zero));
    assert!(reference_crc32(&[&[MESSAGE][..], &with_zero].concat()).to_le_bytes().iter().all(|&b| b != 0));
    assert_eq!(bad[1].len(), 256 + 2);
    for b in &bad {
        assert_eq!(decode(&[&b[..], &next].concat()), [Got::Message(b"next".to_vec())]);
    }
}

#[test]
fn short_frames_are_skipped() {
    let next = wire(Frame::Message(b"next"));
    let crc_of_nothing = reference_crc32(&[]).to_le_bytes();
    let mut short = vec![vec![0, 0], vec![0, 1, 0], [vec![0], reference_cobs(&crc_of_nothing), vec![0]].concat()];
    for n in 1..5 {
        short.push([vec![0], reference_cobs(&vec![MESSAGE; n]), vec![0]].concat());
    }
    for s in &short {
        assert_eq!(decode(&[&s[..], &next].concat()), [Got::Message(b"next".to_vec())], "{s:02x?}");
    }
}

/// A frame cut anywhere yields nothing, and does not spoil the frame after it. Cut
/// before its closing zero only, it is whole: the next frame's zero closes it.
#[test]
fn every_prefix_yields_nothing() {
    let next = Got::Message(b"next".to_vec());
    for frame in samples() {
        let wire = wire(frame.frame());
        for n in 0..wire.len() {
            assert_eq!(decode(&wire[..n]), [], "{frame:?} cut at {n}");
            let expected = if n == wire.len() - 1 { vec![frame.clone(), next.clone()] } else { vec![next.clone()] };
            assert_eq!(decode(&[&wire[..n], &wire_of(&next)].concat()), expected, "{frame:?} cut at {n}");
        }
    }
}

fn wire_of(got: &Got) -> Vec<u8> {
    wire(got.frame())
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
    let next = Got::Message(b"next".to_vec());
    let mut frames = samples();
    // A body that, with its kind and CRC, has no zero.
    let mut rng = Rng(6);
    let full = std::iter::repeat_with(|| (0..BODY_MAX).map(|_| rng.byte() | 1).collect::<Vec<u8>>())
        .find(|b| reference_crc32(&[&[MESSAGE][..], b].concat()).to_le_bytes().iter().all(|&x| x != 0))
        .unwrap();
    frames.push(Got::Message(full));
    let (mut tried, mut reread) = (0, vec![]);
    for (n, frame) in frames.iter().enumerate() {
        let wire = wire_of(frame);
        for i in 0..wire.len() {
            for flip in 1..=255u8 {
                let mut changed = wire.clone();
                changed[i] ^= flip;
                changed.extend(wire_of(&next));
                let out = decode(&changed);
                if out == [frame.clone(), next.clone()] {
                    reread.push((n, i, flip));
                } else {
                    assert_eq!(out, std::slice::from_ref(&next), "{frame:?}: byte {i} ^ {flip:#x}");
                }
                tried += 1;
            }
        }
    }
    println!("{tried} changed frames, read again unchanged: {reread:?}");
    let one_full_block = |n: &usize| wire_of(&frames[*n])[1] == 0xFF;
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

#[test]
fn an_overlong_run_then_a_good_frame() {
    let good = wire(Frame::Message(b"next"));
    for len in [255, 256, 257, 1000, 5000] {
        let run: Vec<u8> = (0..len).map(|i| (i % 255) as u8 + 1).collect();
        assert_eq!(decode(&[&[0][..], &run, &good].concat()), [Got::Message(b"next".to_vec())], "{len}");
        // Without the zero in front, the good frame's own zero ends the run.
        assert_eq!(decode(&[&run[..], &good].concat()), [Got::Message(b"next".to_vec())], "{len}");
    }
}

/// Runs between zeros that are short enough to reach the CRC check: an upper bound on
/// how many chances `input` gave a false frame.
fn crc_trials(input: &[u8]) -> usize {
    input.split(|&b| b == 0).filter(|run| (2..=256).contains(&run.len())).count()
}

/// Random bytes, some of them dense in zeros, never panic and never make a frame.
#[test]
fn random_bytes_yield_nothing() {
    let mut rng = Rng(4);
    let (mut inputs, mut bytes, mut trials) = (0, 0, 0);
    for _ in 0..20_000 {
        let len = rng.below(600);
        let zeros = [0, 2, 8, 64][rng.below(4)];
        let input: Vec<u8> = (0..len).map(|_| if zeros > 0 && rng.one_in(zeros) { 0 } else { rng.byte() }).collect();
        assert_eq!(decode(&input), [], "{input:02x?}");
        (inputs, bytes, trials) = (inputs + 1, bytes + len, trials + crc_trials(&input));
    }
    println!("{inputs} inputs, {bytes} bytes, at most {trials} reached the CRC");
}

/// Streams of good frames with random edits: what comes out is some of what went in, in
/// order, and a clean frame after the damage still comes through.
#[test]
fn edited_streams_yield_only_what_was_sent() {
    let mut rng = Rng(5);
    let (mut streams, mut sent, mut got, mut trials) = (0, 0, 0, 0);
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
        let next = Got::Message(b"next".to_vec());
        let out = decode(&[stream.clone(), wire(next.frame())].concat());
        assert_eq!(out.last(), Some(&next));
        let out = &out[..out.len() - 1];
        // A subsequence of what was sent.
        let mut rest = frames.iter();
        for f in out {
            assert!(rest.any(|s| s == f), "not sent, or out of order: {f:?}\nsent {frames:?}");
        }
        (streams, sent, got, trials) =
            (streams + 1, sent + frames.len(), got + out.len(), trials + crc_trials(&stream));
    }
    println!("{streams} streams, {sent} frames sent, {got} came through, at most {trials} runs reached the CRC");
}
