//! The kernel's interface to Wi-Fi, nl80211: as Wi-Fi uses it.

use std::{io, time::Duration};

use rustix::net::netlink::GENERIC;
use tokio::{
    io::{Interest, unix::AsyncFd},
    time::timeout,
};
use wifi::Entry;

use crate::{
    hw::{link, recv},
    netlink::{DUMP, attr, attrs, messages, request},
};

/// How long a scan may take: with every channel of three bands, 110 ms each, about 7 s.
const SCAN: Duration = Duration::from_secs(30);

/// Generic netlink's own family, its question for another by name, and what it answers.
const CONTROL: u16 = 16;
const GET_FAMILY: u8 = 3;
const FAMILY_ID: u16 = 1;
const FAMILY_NAME: u16 = 2;
const FAMILY_GROUPS: u16 = 7;
const GROUP_NAME: u16 = 1;
const GROUP_ID: u16 = 2;

/// The commands of nl80211, `linux/nl80211.h`.
const GET_SCAN: u8 = 32;
const TRIGGER_SCAN: u8 = 33;
const NEW_SCAN_RESULTS: u8 = 34;
const SCAN_ABORTED: u8 = 35;

/// Its attributes, and those within `BSS`.
const IFINDEX: u16 = 3;
const BSS: u16 = 47;
const BSS_CAPABILITY: u16 = 5;
const BSS_ELEMENTS: u16 = 6;
const BSS_SIGNAL: u16 = 7;

/// The bit of the capabilities that says that no frame goes in the clear.
const PRIVACY: u16 = 1 << 4;

/// Its numbers, which the kernel gives out as it boots.
pub struct Nl80211 {
    family: u16,
    /// The group that is told of scans.
    scans: u32,
}

impl Nl80211 {
    pub async fn find() -> io::Result<Self> {
        let answers = request(Some(GENERIC), CONTROL, 0, message(GET_FAMILY, &attr(FAMILY_NAME, b"nl80211\0"))).await?;
        let numbers = answers.first().and_then(|answer| {
            let find = |bytes, kind| attrs(bytes).find_map(move |(k, body)| (k == kind).then_some(body));
            let answer = answer.get(4..)?;
            let family = u16::from_ne_bytes(*find(answer, FAMILY_ID)?.first_chunk()?);
            let group = attrs(find(answer, FAMILY_GROUPS)?).find(|(_, group)| find(group, GROUP_NAME) == Some(b"scan\0"))?.1;
            Some(Self { family, scans: u32::from_ne_bytes(*find(group, GROUP_ID)?.first_chunk()?) })
        });
        numbers.ok_or_else(|| io::Error::other("the kernel's nl80211 has no group for scans"))
    }

    /// Has the interface listen on every channel that the rules leave open, and waits until
    /// it has. Without a network's name in the request, it sends nothing.
    pub async fn scan(&self, index: u32) -> io::Result<()> {
        // Before the scan begins, so that its end is not missed.
        let events = AsyncFd::with_interest(link::listen(Some(GENERIC), self.scans)?, Interest::READABLE)?;
        request(Some(GENERIC), self.family, 0, message(TRIGGER_SCAN, &attr(IFINDEX, &index.to_ne_bytes()))).await?;
        let ended = async {
            let mut buf = vec![0; 64 << 10];
            loop {
                let (ends, lost) = recv(&events, &mut buf, |event| scan_end(event, index)).await?;
                match ends.first() {
                    Some(true) => return Ok(()),
                    Some(false) => return Err(io::Error::other("the scan was cut short")),
                    None if lost => return Err(io::Error::other("the end of the scan was missed")),
                    None => {}
                }
            }
        };
        timeout(SCAN, ended).await.unwrap_or_else(|_| Err(io::Error::other(format!("the scan took over {} s", SCAN.as_secs()))))
    }

    /// The access points that the kernel knows of, each with its signal.
    pub async fn entries(&self, index: u32) -> io::Result<Vec<(Entry, i32)>> {
        let wanted = message(GET_SCAN, &attr(IFINDEX, &index.to_ne_bytes()));
        let answers = request(Some(GENERIC), self.family, DUMP, wanted).await?;
        Ok(answers.iter().filter_map(|answer| entry(answer)).collect())
    }
}

/// A message of generic netlink: the command, version 1 and two bytes of nothing, then `attrs`.
fn message(command: u8, attrs: &[u8]) -> Vec<u8> {
    [&[command, 1, 0, 0], attrs].concat()
}

/// Whether `event` tells of the end of a scan on the interface `index`, and if so whether it
/// was whole.
fn scan_end(event: &[u8], index: u32) -> Option<bool> {
    let (_, message) = messages(event).next()?;
    let (&[command, ..], rest) = message.split_first_chunk::<4>()?;
    attrs(rest).any(|attr| attr == (IFINDEX, &index.to_ne_bytes())).then_some(())?;
    match command {
        NEW_SCAN_RESULTS => Some(true),
        SCAN_ABORTED => Some(false),
        _ => None,
    }
}

/// The access point that a message of the answer to `GET_SCAN` tells of, and its signal in
/// hundredths of a dBm. Its elements are not looked at.
fn entry(message: &[u8]) -> Option<(Entry, i32)> {
    let bss = attrs(message.get(4..)?).find_map(|(kind, bss)| (kind == BSS).then_some(bss))?;
    let (mut entry, mut signal) = (Entry { private: false, elements: vec![] }, i32::MIN);
    for (kind, body) in attrs(bss) {
        match kind {
            BSS_CAPABILITY => entry.private = u16::from_ne_bytes(*body.first_chunk()?) & PRIVACY != 0,
            BSS_ELEMENTS => entry.elements = body.to_vec(),
            BSS_SIGNAL => signal = i32::from_ne_bytes(*body.first_chunk()?),
            _ => {}
        }
    }
    Some((entry, signal))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_taken_from_the_kernels_message() {
        let bss = [
            attr(BSS_CAPABILITY, &0x0411u16.to_ne_bytes()),
            attr(BSS_ELEMENTS, b"\0\x03one"),
            attr(BSS_SIGNAL, &(-4200i32).to_ne_bytes()),
        ];
        let (heard, signal) = entry(&message(NEW_SCAN_RESULTS, &attr(BSS, &bss.concat()))).unwrap();
        assert_eq!((heard.private, &heard.elements[..], signal), (true, &b"\0\x03one"[..], -4200));
        assert!(entry(&message(NEW_SCAN_RESULTS, &[])).is_none());
    }

    #[test]
    fn only_the_end_of_our_own_scan_counts() {
        let event = |command, index: u32| {
            let body = message(command, &attr(IFINDEX, &index.to_ne_bytes()));
            [&(16 + body.len() as u32).to_ne_bytes()[..], &[0; 12], &body].concat()
        };
        assert_eq!(scan_end(&event(NEW_SCAN_RESULTS, 3), 3), Some(true));
        assert_eq!(scan_end(&event(SCAN_ABORTED, 3), 3), Some(false));
        assert_eq!(scan_end(&event(NEW_SCAN_RESULTS, 4), 3), None);
        assert_eq!(scan_end(&event(TRIGGER_SCAN, 3), 3), None);
        assert_eq!(scan_end(&event(TRIGGER_SCAN, 3)[..18], 3), None);
    }
}
