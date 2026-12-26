//! Asking a time server for the time by SNTP (RFC 4330), and its address by DNS ([`dns`]):
//! the requests as bytes, and what their answers say. Sending them is up to the caller.
//!
//! An answer can come from anyone on the way: every field is checked before it is used, and
//! what does not check gives an [`Error`]. That does not make the time true: whoever sees
//! the request can answer it as the server would.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::time::Duration;

pub mod dns;

/// What is wrong with an answer.
pub type Error = &'static str;

/// The port of a time server.
pub const PORT: u16 = 123;
/// The seconds from 1900, which NTP counts from, to 1970.
const TO_1970: u64 = 2_208_988_800;

/// The request of a client of version 4. The server gives `nonce`, which must be random and
/// new each time, back in its answer: who can't see the request can't forge one.
pub fn request(nonce: [u8; 8]) -> [u8; 48] {
    let mut request = [0; 48];
    let [first, .., a, b, c, d, e, f, g, h] = &mut request;
    *first = 4 << 3 | 3;
    [*a, *b, *c, *d, *e, *f, *g, *h] = nonce;
    request
}

/// The time since 1970 that `answer` was sent at, by the server's clock, from 1968 to 2104.
pub fn time(answer: &[u8], nonce: [u8; 8]) -> Result<Duration, Error> {
    const SHORT: Error = "a time server's answer is too short";
    let &[first, stratum, ..] = answer else { return Err(SHORT) };
    let word = |at: usize| answer.get(at..)?.first_chunk().copied();
    let originate: [u8; 8] = word(24).ok_or(SHORT)?;
    let transmit = u64::from_be_bytes(word(40).ok_or(SHORT)?);
    if first & 7 != 4 || originate != nonce {
        return Err("not the answer to our request for the time");
    }
    if first >> 6 == 3 || !(1..16).contains(&stratum) || transmit == 0 {
        return Err("the time server doesn't know the time, or refuses to tell");
    }
    // 32 bits of seconds, which start again from 0 in 2036, and 32 of fractions.
    let (seconds, fraction) = (transmit >> 32, transmit & 0xffff_ffff);
    let seconds = if seconds >> 31 == 0 { seconds + (1 << 32) } else { seconds };
    let nanos = (fraction * 1_000_000_000) >> 32;
    let since_1900 = Duration::from_secs(seconds) + Duration::from_nanos(nanos);
    since_1900.checked_sub(Duration::from_secs(TO_1970)).ok_or("a time from before 1970")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: [u8; 8] = *b"01234567";

    /// A server's answer, sent `seconds` and a half after 1900.
    fn answer(seconds: u32) -> Vec<u8> {
        let mut answer = vec![4 << 3 | 4, 2];
        answer.resize(24, 0);
        answer.extend(NONCE);
        answer.resize(40, 0);
        answer.extend(seconds.to_be_bytes());
        answer.extend([0x80, 0, 0, 0]);
        answer
    }

    #[test]
    fn the_time_is_read() {
        let request = request(NONCE);
        assert_eq!((request[0], &request[1..40], &request[40..]), (0x23, &[0; 39][..], &NONCE[..]));
        // 1 January 1970, 1 January 2030, and 7 February 2036, 6:28:16, when NTP starts again.
        for (seconds, expected) in [(2_208_988_800, 0), (4_102_444_800, 1_893_456_000), (0, 2_085_978_496)] {
            assert_eq!(time(&answer(seconds), NONCE), Ok(Duration::new(expected, 500_000_000)));
        }
    }

    #[test]
    fn what_does_not_check_is_refused() {
        let good = answer(4_102_444_800);
        for len in 0..good.len() {
            assert!(time(&good[..len], NONCE).unwrap_err().contains("too short"), "{len} bytes");
        }
        let with = |at: usize, byte: u8| {
            let mut answer = good.clone();
            answer[at] = byte;
            time(&answer, NONCE).err().unwrap_or("accepted")
        };
        let (other, unknown) = ("not the answer to our request for the time", "the time server doesn't know the time, or refuses to tell");
        // A client's packet, another nonce; a clock never set, a refusal, a stratum for one not set.
        assert_eq!([with(0, 0x23), with(24, 0)], [other; 2]);
        assert_eq!([with(0, 0xe4), with(1, 0), with(1, 16)], [unknown; 3]);
        let mut zero = answer(0);
        zero[44] = 0;
        assert_eq!(time(&zero, NONCE), Err(unknown));
        assert_eq!(time(&answer(1 << 31), NONCE), Err("a time from before 1970"));
    }
}
