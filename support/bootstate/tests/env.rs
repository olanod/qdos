use bootstate::env::{self, Blob, EncodeError, SIZE};

/// A blob with `data` after the header, zero padding and a matching CRC.
fn raw(data: &[u8]) -> Blob {
    let mut blob = [0; SIZE];
    blob[4..][..data.len()].copy_from_slice(data);
    let crc = crc32fast::hash(&blob[4..]);
    blob[..4].copy_from_slice(&crc.to_le_bytes());
    blob
}

fn pairs(blob: &Blob) -> Option<Vec<(&str, &str)>> {
    env::decode(blob).map(Iterator::collect)
}

/// Written by U-Boot's `env export -c` when the boot script consumed a trial, on
/// Alpine's U-Boot for QEMU (copy 1, `seq=3`).
#[test]
fn a_copy_written_by_uboot() {
    let mut uboot = [0; SIZE];
    uboot[..4].copy_from_slice(&[0xd4, 0xd6, 0x26, 0x3d]);
    uboot[4..][..21].copy_from_slice(b"next=A\0seq=3\0slot=A\0\0");

    assert_eq!(
        env::encode(&[("next", "A"), ("seq", "3"), ("slot", "A")]),
        Ok(uboot)
    );
    assert_eq!(
        pairs(&uboot).unwrap(),
        [("next", "A"), ("seq", "3"), ("slot", "A")]
    );
}

/// Written by U-Boot's `env export -c` on Alpine's U-Boot for QEMU, with the
/// variables of an earlier scheme: a tries counter per slot.
#[test]
fn counters_written_by_uboot_round_trip() {
    let mut uboot = [0; SIZE];
    uboot[..4].copy_from_slice(&[0x86, 0xcb, 0x9b, 0x3e]);
    uboot[4..][..44].copy_from_slice(b"BOOT_A_LEFT=3\0BOOT_B_LEFT=3\0BOOT_ORDER=A B\0\0");
    let decoded = pairs(&uboot).unwrap();
    assert_eq!(
        decoded,
        [
            ("BOOT_A_LEFT", "3"),
            ("BOOT_B_LEFT", "3"),
            ("BOOT_ORDER", "A B")
        ]
    );
    assert_eq!(env::encode(&decoded).unwrap(), uboot);
}

#[test]
fn empty_environment() {
    let blob = env::encode(&[]).unwrap();
    assert_eq!(blob, raw(&[]));
    assert_eq!(pairs(&blob).unwrap(), []);
}

#[test]
fn encode_rejects_keys_and_values_outside_the_character_set() {
    for key in ["", "a=b", "a b", "#a", "a\\b", "ä"] {
        assert_eq!(
            env::encode(&[(key, "x")]),
            Err(EncodeError::InvalidKey),
            "{key:?}"
        );
    }
    for value in ["", "a=b", "a\\b", "a\nb", "a\0b", "ä"] {
        assert_eq!(
            env::encode(&[("k", value)]),
            Err(EncodeError::InvalidValue),
            "{value:?}"
        );
    }
}

#[test]
fn encode_rejects_keys_out_of_order_or_repeated() {
    for pairs in [[("b", "1"), ("a", "2")], [("a", "1"), ("a", "2")]] {
        assert_eq!(env::encode(&pairs), Err(EncodeError::Unsorted));
    }
}

#[test]
fn encode_needs_room_for_the_terminator() {
    // "k=" + value + "\0" + "\0" in the 4092 data bytes.
    let fits = "v".repeat(SIZE - 4 - 4);
    let blob = env::encode(&[("k", &fits)]).unwrap();
    assert_eq!(pairs(&blob).unwrap(), [("k", fits.as_str())]);

    let too_long = "v".repeat(SIZE - 4 - 3);
    assert_eq!(env::encode(&[("k", &too_long)]), Err(EncodeError::TooLarge));
}

#[test]
fn decode_rejects_a_wrong_crc() {
    let good = env::encode(&[("a", "1")]).unwrap();
    for at in [0, 3, 4, 6, SIZE - 1] {
        let mut bad = good;
        bad[at] ^= 0x01;
        assert!(env::decode(&bad).is_none(), "byte {at}");
    }
}

/// U-Boot would accept this one (it NUL-terminates its copy of the data); we do not.
#[test]
fn decode_rejects_content_without_terminator() {
    let mut data = b"k=".to_vec();
    data.resize(SIZE - 4 - 1, b'v');
    data.push(0);
    assert!(env::decode(&raw(&data)).is_none());
}

/// Each of these is something U-Boot's import parses (as a comment, a deletion, an
/// escape or an error), and which the codec rejects.
#[test]
fn decode_rejects_malformed_entries() {
    for data in [
        &b"a\0\0"[..],
        b"a=\0\0",
        b"=1\0\0",
        b" a=1\0\0",
        b"#a=1\0\0",
        b"a=1\\2\0\0",
        b"a=1=2\0\0",
        b"a=1\0b\0\0",
        b"a=1\0\xff\0\0",
    ] {
        assert!(
            env::decode(&raw(data)).is_none(),
            "{:?}",
            data.escape_ascii().to_string()
        );
    }
}

/// U-Boot stops at the first empty entry and never looks at the rest.
#[test]
fn decode_ignores_bytes_after_the_terminator() {
    let blob = raw(b"a=1\0\0junk\xff\0b=2\0");
    assert_eq!(pairs(&blob).unwrap(), [("a", "1")]);
}

/// U-Boot's import takes entries in any order, and repeated keys.
#[test]
fn decode_yields_entries_in_stored_order() {
    let blob = raw(b"b=2\0a=1\0b=3\0\0");
    assert_eq!(pairs(&blob).unwrap(), [("b", "2"), ("a", "1"), ("b", "3")]);
}
