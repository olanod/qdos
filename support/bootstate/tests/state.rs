use bootstate::env::{Blob, SIZE};
use bootstate::{Copies, Position, Seq, SeqExhausted, Slot, State};

use Position::{First, Second};
use Slot::{A, B};

fn state(seq: u32, slot: Slot, next: Slot) -> State {
    State {
        seq: Seq::new(seq).unwrap(),
        slot,
        next,
    }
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
    let mut uboot = [0; SIZE];
    uboot[..4].copy_from_slice(&[0xd4, 0xd6, 0x26, 0x3d]);
    uboot[4..][..21].copy_from_slice(b"next=A\0seq=3\0slot=A\0\0");
    assert_eq!(blob(3, A, A), uboot);
    assert_eq!(State::decode(&uboot), Some(state(3, A, A)));

    let mut host = [0; SIZE];
    host[..4].copy_from_slice(&[0xf2, 0x3e, 0x41, 0x09]);
    host[4..][..21].copy_from_slice(b"next=B\0seq=4\0slot=B\0\0");
    assert_eq!(blob(4, B, B), host);
    assert_eq!(State::decode(&host), Some(state(4, B, B)));
}

/// A damaged copy: one data byte (blob offset 6) of a valid blob XORed.
fn flipped(seq: u32, slot: Slot, next: Slot) -> Blob {
    let mut blob = blob(seq, slot, next);
    blob[6] ^= 0x01;
    blob
}

type Current = Option<(Position, State)>;

fn at(position: Position, seq: u32, slot: Slot, next: Slot) -> Current {
    Some((position, state(seq, slot, next)))
}

/// 15 cases of newer, tied and damaged copies, as the boot script decided them on
/// Alpine's U-Boot for QEMU, 2026.04 and 2026.10.
#[test]
fn choice_agrees_with_the_script() {
    let zero = [0; SIZE];
    let ff = [0xff; SIZE];
    let cases: [(&str, Blob, Blob, Current); 15] = [
        ("newer2", blob(1, A, A), blob(2, B, B), at(Second, 2, B, B)),
        ("newer1", blob(5, B, B), blob(4, A, A), at(First, 5, B, B)),
        ("hex", blob(9, A, A), blob(0xa, B, B), at(Second, 0xa, B, B)),
        (
            "hex2",
            blob(0xf, A, A),
            blob(0x10, B, B),
            at(Second, 0x10, B, B),
        ),
        ("tie", blob(3, A, A), blob(3, B, B), at(First, 3, A, A)),
        (
            "flip1",
            flipped(5, A, A),
            blob(4, B, B),
            at(Second, 4, B, B),
        ),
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
fn seq_hex() {
    assert_eq!(Seq::from_hex("0"), Seq::new(0));
    assert_eq!(Seq::from_hex("9"), Seq::new(9));
    assert_eq!(Seq::from_hex("a"), Seq::new(0xa));
    assert_eq!(Seq::from_hex("A"), Seq::new(0xa));
    assert_eq!(Seq::from_hex("10"), Seq::new(0x10));
    assert_eq!(Seq::from_hex("AbCdEf"), Seq::new(0xabcdef));
    assert_eq!(Seq::from_hex("000000000001"), Seq::new(1));
    assert_eq!(Seq::from_hex("7fffffff"), Some(Seq::MAX));
    for bad in [
        "",
        "g",
        "0x1",
        "+1",
        "-1",
        " 1",
        "1 ",
        "80000000",
        "100000000",
    ] {
        assert_eq!(Seq::from_hex(bad), None, "{bad:?}");
    }
    assert_eq!(Seq::new(0x8000_0000), None);

    assert_eq!(&blob(0xa, A, A)[4..20], b"next=A\0seq=a\0slo");
    assert_eq!(&blob(0x10, A, A)[4..21], b"next=A\0seq=10\0slo");
    assert_eq!(&blob(0xabcdef, A, A)[4..25], b"next=A\0seq=abcdef\0slo");
    assert_eq!(
        State::decode(&raw(b"next=A\0seq=1F\0slot=A\0\0")),
        Some(state(0x1f, A, A))
    );
}

#[test]
fn round_trip_every_slot_pair() {
    for slot in [A, B] {
        for next in [A, B] {
            for seq in [0, 1, 0xa, 0x10, Seq::MAX.get()] {
                let s = state(seq, slot, next);
                assert_eq!(State::decode(&s.encode()), Some(s));
            }
        }
    }
}

#[test]
fn rejects_invalid_copies() {
    for data in [
        &b"seq=1\0slot=A\0\0"[..],
        b"next=A\0slot=A\0\0",
        b"next=A\0seq=1\0\0",
        b"next=A\0seq=1\0slot=C\0\0",
        b"next=a\0seq=1\0slot=A\0\0",
        b"next=AB\0seq=1\0slot=A\0\0",
        b"next=A\0seq=x\0slot=A\0\0",
        b"next=A\0seq=80000000\0slot=A\0\0",
    ] {
        assert_eq!(
            State::decode(&raw(data)),
            None,
            "{:?}",
            data.escape_ascii().to_string()
        );
    }
    let mut bad_crc = blob(1, A, A);
    bad_crc[0] ^= 0x01;
    assert_eq!(State::decode(&bad_crc), None);
}

/// The script imports `seq slot next` only, and U-Boot stops at the terminator.
#[test]
fn ignores_other_variables_and_bytes_after_the_terminator() {
    let blob = raw(b"bootargs=x\0next=B\0seq=2\0slot=A\0zz=1\0\0junk\xff");
    assert_eq!(State::decode(&blob), Some(state(2, A, B)));

    // A whitelisted import takes the first of a repeated variable (`drop_var_from_set`).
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
        assert_eq!(
            Copies::read(&copies[0], &copies[1]).current(),
            Some((position, write.state))
        );
    }

    // A tie is current in copy 1, so the write goes to copy 2.
    let tie = Copies::read(&blob(3, A, A), &blob(3, B, B))
        .write(B, B)
        .unwrap();
    assert_eq!((tie.position, tie.state), (Second, state(4, B, B)));
}

#[test]
fn lost_state_writes_the_first_copy_with_seq_1() {
    let write = Copies::read(&[0; SIZE], &[0xff; SIZE]).write(A, A).unwrap();
    assert_eq!((write.position, write.state), (First, state(1, A, A)));
}

#[test]
fn no_write_past_the_maximum_seq() {
    let below = Copies::read(&blob(Seq::MAX.get() - 1, A, A), &[0; SIZE])
        .write(A, B)
        .unwrap();
    assert_eq!(below.state.seq, Seq::MAX);
    let at_max = Copies::read(&blob(Seq::MAX.get(), A, A), &[0; SIZE]);
    assert_eq!(at_max.write(A, B), Err(SeqExhausted));
}
