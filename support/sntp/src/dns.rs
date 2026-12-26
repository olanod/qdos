//! The IPv4 addresses of a name, asked of a name server (RFC 1035).

use std::net::Ipv4Addr;

use crate::Error;

/// The port of a name server.
pub const PORT: u16 = 53;
/// The type A, an IPv4 address, in the class IN.
const A_IN: [u8; 4] = [0, 1, 0, 1];

/// The request for the addresses of `name`, such as `time.example.org`. The answer has the
/// same `id`, which is to be random.
pub fn request(id: [u8; 2], name: &str) -> Result<Vec<u8>, Error> {
    let [a, b] = id;
    // Recursion is asked for; one question, and no records.
    let mut request = vec![a, b, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        let len = u8::try_from(label.len()).ok().filter(|len| (1..64).contains(len)).ok_or("not a host's name")?;
        request.push(len);
        request.extend(label.as_bytes());
    }
    request.push(0);
    request.extend(A_IN);
    Ok(request)
}

/// The addresses in the `answer` to `request`: at least one. They are those of its name or,
/// if that is another's alias, of that one: the server follows it.
pub fn addresses(answer: &[u8], request: &[u8]) -> Result<Vec<Ipv4Addr>, Error> {
    const OTHER: Error = "not the answer to our request for an address";
    let (Some((asked, question)), Some((head, rest))) = (request.split_first_chunk::<12>(), answer.split_first_chunk::<12>())
    else {
        return Err(OTHER);
    };
    let &[id0, id1, flags, code, _, _, count0, count1, ..] = head;
    let repeated = rest.split_at_checked(question.len()).filter(|(repeated, _)| repeated.eq_ignore_ascii_case(question));
    let Some((_, mut records)) = repeated.filter(|_| asked.starts_with(&[id0, id1]) && flags & 0x80 != 0) else {
        return Err(OTHER);
    };
    if code & 15 != 0 {
        return Err("the name server knows no address of the time server");
    }
    let mut found = Vec::new();
    // Cut short, it still has the addresses before the cut.
    for _ in 0..u16::from_be_bytes([count0, count1]) {
        let Some((kind, data, rest)) = record(records) else { break };
        records = rest;
        if kind == A_IN && let Ok(address) = <[u8; 4]>::try_from(data) {
            found.push(address.into());
        }
    }
    if found.is_empty() { Err("the name server gave no address of the time server") } else { Ok(found) }
}

/// The type and class of the first of `records`, its data, and the records after it.
fn record(mut records: &[u8]) -> Option<([u8; 4], &[u8], &[u8])> {
    // Its name: labels, up to an empty one or to a pointer to the rest, which isn't followed.
    loop {
        let (&len, rest) = records.split_first()?;
        records = match len {
            0 => break records = rest,
            1..64 => rest.get(len.into()..)?,
            0xc0.. => break records = rest.get(1..)?,
            _ => return None,
        };
    }
    let (&[a, b, c, d, _, _, _, _, len0, len1], rest) = records.split_first_chunk()?;
    let (data, rest) = rest.split_at_checked(u16::from_be_bytes([len0, len1]).into())?;
    Some(([a, b, c, d], data, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &[u8] = b"\x04time\x02ex\x00";

    fn asked() -> Vec<u8> {
        request([7, 9], "time.ex").unwrap()
    }

    /// The answer to it with `records`, each its type and data, all named by a pointer.
    fn answer(records: &[(u8, &[u8])]) -> Vec<u8> {
        let mut answer = [&[7, 9, 0x81, 0x80, 0, 1, 0, records.len() as u8, 0, 0, 0, 0], NAME, &A_IN].concat();
        for (kind, data) in records {
            answer.extend([0xc0, 12, 0, *kind, 0, 1, 0, 0, 0, 60, 0, data.len() as u8]);
            answer.extend(*data);
        }
        answer
    }

    #[test]
    fn a_name_is_asked_for() {
        assert_eq!(asked(), [&[7, 9, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0], NAME, &[0, 1, 0, 1]].concat());
        for bad in ["", "time..ex", "time.ex.", &"a".repeat(64)] {
            assert_eq!(request([7, 9], bad), Err("not a host's name"), "{bad:?}");
        }
    }

    /// The addresses are found behind an alias, whatever other records there are; and an
    /// answer cut short anywhere gives those before the cut.
    #[test]
    fn its_addresses_are_read() {
        let records: [(u8, &[u8]); 5] = [(5, b"\x01a\xc0\x0c"), (1, &[10, 0, 2, 2]), (28, &[0; 16]), (1, &[1; 5]), (1, &[10, 0, 2, 3])];
        let whole = answer(&records);
        let (first, second) = (Ipv4Addr::new(10, 0, 2, 2), Ipv4Addr::new(10, 0, 2, 3));
        assert_eq!(addresses(&whole, &asked()), Ok(vec![first, second]));
        // A name written out, in other letters.
        let named = [&answer(&[])[..7], &[1, 0, 0, 0, 0], b"\x04TIME\x02ex\x00", &A_IN, NAME, &A_IN, &[0, 0, 0, 60, 0, 4, 10, 0, 2, 2]].concat();
        assert_eq!(addresses(&named, &asked()), Ok(vec![first]));
        for len in 0..whole.len() {
            match addresses(&whole[..len], &asked()) {
                Ok(found) => assert_eq!(found, [first], "{len} bytes"),
                Err(e) => assert!(!e.is_empty()),
            }
        }
    }

    #[test]
    fn what_does_not_check_is_refused() {
        let good = answer(&[(1, &[10, 0, 2, 2])]);
        let with = |at: usize, byte: u8| {
            let mut answer = good.clone();
            answer[at] = byte;
            addresses(&answer, &asked()).err().unwrap_or("accepted")
        };
        // Another id, a request, another name; no such name; a name neither label nor pointer.
        assert_eq!([with(0, 0), with(2, 1), with(13, b'x')], ["not the answer to our request for an address"; 3]);
        assert_eq!(with(3, 0x83), "the name server knows no address of the time server");
        assert_eq!(with(12 + NAME.len() + 4, 0x40), "the name server gave no address of the time server");
        assert_eq!(addresses(&good, b"short"), Err("not the answer to our request for an address"));
    }
}
