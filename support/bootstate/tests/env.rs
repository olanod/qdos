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

/// Written by U-Boot's `env export -c` on Alpine's U-Boot for QEMU, with the
/// variables of an earlier scheme: a tries counter per slot. (The state's tests hold a
/// copy of the current scheme as U-Boot wrote it.)
#[test]
fn what_uboot_writes_round_trips() {
    let mut uboot = [0; SIZE];
    uboot[..4].copy_from_slice(&[0x86, 0xcb, 0x9b, 0x3e]);
    uboot[4..][..44].copy_from_slice(b"BOOT_A_LEFT=3\0BOOT_B_LEFT=3\0BOOT_ORDER=A B\0\0");
    let decoded = pairs(&uboot).unwrap();
    assert_eq!(decoded, [("BOOT_A_LEFT", "3"), ("BOOT_B_LEFT", "3"), ("BOOT_ORDER", "A B")]);
    assert_eq!(env::encode(&decoded).unwrap(), uboot);
    assert_eq!(env::encode(&[]), Ok(raw(&[])));
    assert_eq!(pairs(&raw(&[])).unwrap(), []);
}

/// Keys and values outside the character set, keys out of order or repeated, and
/// content with no room for the terminator.
#[test]
fn encode_refuses_what_uboot_would_read_otherwise() {
    use EncodeError::*;
    // "k=" + value + "\0" + "\0" in the 4092 data bytes.
    let fits = "v".repeat(SIZE - 4 - 4);
    assert_eq!(pairs(&env::encode(&[("k", &fits)]).unwrap()).unwrap(), [("k", fits.as_str())]);
    let too_long = "v".repeat(SIZE - 4 - 3);
    let mut cases = vec![(vec![("k", too_long.as_str())], TooLarge)];
    cases.extend(["", "a=b", "a b", "#a", "a\\b", "ä"].map(|key| (vec![(key, "x")], InvalidKey)));
    cases.extend(["", "a=b", "a\\b", "a\nb", "a\0b", "ä"].map(|value| (vec![("k", value)], InvalidValue)));
    cases.extend([[("b", "1"), ("a", "2")], [("a", "1"), ("a", "2")]].map(|pairs| (pairs.to_vec(), Unsorted)));
    for (pairs, error) in cases {
        assert_eq!(env::encode(&pairs), Err(error), "{pairs:?}");
    }
}

/// A wrong CRC; content without a terminator, which U-Boot would accept (it
/// NUL-terminates its copy of the data); and entries U-Boot's import parses as a
/// comment, a deletion, an escape or an error.
#[test]
fn decode_refuses_a_wrong_crc_and_malformed_entries() {
    let good = env::encode(&[("a", "1")]).unwrap();
    let mut bad: Vec<(String, Blob)> = [0, 3, 4, 6, SIZE - 1]
        .map(|at| {
            let mut blob = good;
            blob[at] ^= 0x01;
            (format!("byte {at} changed"), blob)
        })
        .into();
    let mut unterminated = b"k=".to_vec();
    unterminated.resize(SIZE - 4 - 1, b'v');
    unterminated.push(0);
    bad.push(("no terminator".into(), raw(&unterminated)));
    let malformed: [&[u8]; 9] = [
        b"a\0\0", b"a=\0\0", b"=1\0\0", b" a=1\0\0", b"#a=1\0\0", b"a=1\\2\0\0", b"a=1=2\0\0", b"a=1\0b\0\0",
        b"a=1\0\xff\0\0",
    ];
    bad.extend(malformed.map(|data| (data.escape_ascii().to_string(), raw(data))));
    for (what, blob) in &bad {
        assert!(env::decode(blob).is_none(), "{what}");
    }
}

/// As U-Boot's import: entries in any order, repeated keys, and nothing after the
/// first empty entry looked at.
#[test]
fn decode_yields_entries_in_stored_order_up_to_the_terminator() {
    assert_eq!(pairs(&raw(b"b=2\0a=1\0b=3\0\0")).unwrap(), [("b", "2"), ("a", "1"), ("b", "3")]);
    assert_eq!(pairs(&raw(b"a=1\0\0junk\xff\0b=2\0")).unwrap(), [("a", "1")]);
}
