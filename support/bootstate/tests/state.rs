use bootstate::env::{Blob, SIZE};
use bootstate::{Copies, Position, Seq, SeqExhausted, Slot, State};

use Position::{First, Second};
use Slot::{A, B};

fn state(seq: u32, slot: Slot, next: Slot) -> State {
    State { seq: Seq::new(seq).unwrap(), slot, next }
}

fn blob(seq: u32, slot: Slot, next: Slot) -> Blob {
    state(seq, slot, next).encode()
}

/// A blob with `data` after the header, zero padding and a matching CRC.
fn raw(data: &[u8]) -> Blob {
    let mut blob = [0; SIZE];
    blob[4..][..data.len()].copy_from_slice(data);
    let crc = crc32fast::hash(&blob[4..]);
    blob[..4].copy_from_slice(&crc.to_le_bytes());
    blob
}

/// Copy 1 as Alpine's U-Boot for QEMU wrote it when the boot script consumed a trial,
/// and copy 2 as a host tool wrote it for that run; U-Boot read the latter, and Linux
/// wrote byte-identical copies.
#[test]
fn copies_written_by_uboot_and_the_host() {
    let copies = [
        ([0xd4, 0xd6, 0x26, 0x3d], b"next=A\0seq=3\0slot=A\0\0", state(3, A, A)),
        ([0xf2, 0x3e, 0x41, 0x09], b"next=B\0seq=4\0slot=B\0\0", state(4, B, B)),
    ];
    for (crc, data, state) in copies {
        let mut copy = [0; SIZE];
        copy[..4].copy_from_slice(&crc);
        copy[4..][..21].copy_from_slice(data);
        assert_eq!(state.encode(), copy);
        assert_eq!(State::decode(&copy), Some(state));
    }
}

/// A damaged copy: one data byte (blob offset 6) of a valid blob XORed.
fn flipped(seq: u32, slot: Slot, next: Slot) -> Blob {
    let mut blob = blob(seq, slot, next);
    blob[6] ^= 0x01;
    blob
}

/// 15 cases of newer, tied and damaged copies, as the boot script decided them on
/// Alpine's U-Boot for QEMU, 2026.04 and 2026.10.
#[test]
fn choice_agrees_with_the_script() {
    let (zero, ff) = ([0; SIZE], [0xff; SIZE]);
    let at = |position, seq, slot, next| Some((position, state(seq, slot, next)));
    let cases = [
        ("newer2", blob(1, A, A), blob(2, B, B), at(Second, 2, B, B)),
        ("newer1", blob(5, B, B), blob(4, A, A), at(First, 5, B, B)),
        ("hex", blob(9, A, A), blob(0xa, B, B), at(Second, 0xa, B, B)),
        ("hex2", blob(0xf, A, A), blob(0x10, B, B), at(Second, 0x10, B, B)),
        ("tie", blob(3, A, A), blob(3, B, B), at(First, 3, A, A)),
        ("flip1", flipped(5, A, A), blob(4, B, B), at(Second, 4, B, B)),
        ("zero1", zero, blob(4, B, B), at(Second, 4, B, B)),
        ("ff1", ff, blob(4, B, B), at(Second, 4, B, B)),
        ("flip2", blob(5, B, B), flipped(6, A, A), at(First, 5, B, B)),
        ("zero2", blob(5, B, B), zero, at(First, 5, B, B)),
        ("ff2", blob(5, B, B), ff, at(First, 5, B, B)),
        ("bothflip", flipped(1, A, A), flipped(2, B, B), None),
        ("bothzero", zero, zero, None),
        ("bothff", ff, ff, None),
        ("lost-noA", zero, ff, None),
    ];
    for (name, first, second, current) in cases {
        assert_eq!(Copies::read(&first, &second).current(), current, "{name}");
    }
}

#[test]
fn seq_is_hex_without_a_prefix_up_to_the_maximum() {
    let good = [("0", 0), ("9", 9), ("a", 0xa), ("A", 0xa), ("10", 0x10), ("AbCdEf", 0xabcdef), ("000000000001", 1)];
    for (hex, n) in good {
        assert_eq!(Seq::from_hex(hex), Seq::new(n), "{hex:?}");
    }
    assert_eq!(Seq::from_hex("7fffffff"), Some(Seq::MAX));
    for bad in ["", "g", "0x1", "+1", "-1", " 1", "1 ", "80000000", "100000000"] {
        assert_eq!(Seq::from_hex(bad), None, "{bad:?}");
    }
    assert_eq!(Seq::new(0x8000_0000), None);

    assert_eq!(&blob(0xa, A, A)[4..20], b"next=A\0seq=a\0slo");
    assert_eq!(&blob(0x10, A, A)[4..21], b"next=A\0seq=10\0slo");
    assert_eq!(&blob(0xabcdef, A, A)[4..25], b"next=A\0seq=abcdef\0slo");
    assert_eq!(State::decode(&raw(b"next=A\0seq=1F\0slot=A\0\0")), Some(state(0x1f, A, A)));
}

#[test]
fn round_trip_every_slot_pair() {
    for (slot, next) in [(A, A), (A, B), (B, A), (B, B)] {
        for seq in [0, 1, 0xa, 0x10, Seq::MAX.get()] {
            let s = state(seq, slot, next);
            assert_eq!(State::decode(&s.encode()), Some(s));
        }
    }
}

#[test]
fn rejects_invalid_copies() {
    let mut bad_crc = blob(1, A, A);
    bad_crc[0] ^= 0x01;
    let bad = [
        &b"seq=1\0slot=A\0\0"[..],
        b"next=A\0slot=A\0\0",
        b"next=A\0seq=1\0\0",
        b"next=A\0seq=1\0slot=C\0\0",
        b"next=a\0seq=1\0slot=A\0\0",
        b"next=AB\0seq=1\0slot=A\0\0",
        b"next=A\0seq=x\0slot=A\0\0",
        b"next=A\0seq=80000000\0slot=A\0\0",
    ];
    for blob in bad.map(raw).into_iter().chain([bad_crc]) {
        assert_eq!(State::decode(&blob), None, "{:?}", blob[4..32].escape_ascii().to_string());
    }
}

/// The script imports `seq slot next` only, and U-Boot stops at the terminator. A
/// whitelisted import takes the first of a repeated variable (`drop_var_from_set`).
#[test]
fn ignores_other_variables_and_bytes_after_the_terminator() {
    let blob = raw(b"bootargs=x\0next=B\0seq=2\0slot=A\0zz=1\0\0junk\xff");
    assert_eq!(State::decode(&blob), Some(state(2, A, B)));
    let repeated = raw(b"next=A\0seq=1\0slot=A\0seq=zz\0\0");
    assert_eq!(State::decode(&repeated), Some(state(1, A, A)));
}

#[test]
fn writes_go_to_the_other_copy_with_the_next_seq() {
    let mut copies = [blob(9, A, A), [0; SIZE]];
    for (position, seq) in [(Second, 0xa), (First, 0xb), (Second, 0xc)] {
        let write = Copies::read(&copies[0], &copies[1]).write(A, B).unwrap();
        assert_eq!((write.position, write.state), (position, state(seq, A, B)));
        assert_eq!(write.blob, write.state.encode());
        copies[write.position as usize] = write.blob;
        assert_eq!(Copies::read(&copies[0], &copies[1]).current(), Some((position, write.state)));
    }
    // A tie is current in copy 1, so the write goes to copy 2.
    let tie = Copies::read(&blob(3, A, A), &blob(3, B, B)).write(B, B).unwrap();
    assert_eq!((tie.position, tie.state), (Second, state(4, B, B)));
}

#[test]
fn lost_state_writes_the_first_copy_with_seq_1() {
    let write = Copies::read(&[0; SIZE], &[0xff; SIZE]).write(A, A).unwrap();
    assert_eq!((write.position, write.state), (First, state(1, A, A)));
}

#[test]
fn no_write_past_the_maximum_seq() {
    let below = Copies::read(&blob(Seq::MAX.get() - 1, A, A), &[0; SIZE]).write(A, B).unwrap();
    assert_eq!(below.state.seq, Seq::MAX);
    assert_eq!(Copies::read(&blob(Seq::MAX.get(), A, A), &[0; SIZE]).write(A, B), Err(SeqExhausted));
}
