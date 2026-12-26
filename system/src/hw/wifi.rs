//! Wi-Fi: listens for the networks that we know, on each wireless interface. What access
//! points send, anyone in reach can make up, so a process without rights reads it
//! (`wifi/`), started for one look and ended after it. Joining a network comes next.
//!
//! A look only listens: it sends nothing, so it is allowed on every channel that the rules
//! for the radio leave open, and tells nobody that we are there. None is made without a
//! network that we know.

use std::{
    collections::{HashMap, HashSet},
    io,
    os::fd::AsFd,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use conduits::tokio::{recv, send};
use qdos::network::InterfaceInfo;
use rustix::{net::netlink::GENERIC, thread::UnshareFlags};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::watch,
    task::AbortHandle,
    time::{sleep, timeout},
};
use tracing::{info, warn};
use wifi::{ELEMENTS_MAX, Entry, Name, Network, SYSTEM_FD, Security, SystemEnd};

use super::{confined_cgroup, link, storage};
use crate::{
    child::{Backoff, Child},
    netlink::{DUMP, attr, attrs, messages, request},
    network::link::set_link_up,
};

const PROGRAM: &str = "/wifi";
/// Its uid and gid, as the companion's are: no other process's.
const ID: u32 = 997;
/// The names of the networks that we know: a record, if there are any.
const DIR: &str = "/qdos/wifi";
const KNOWN: &str = "known";

/// How long a scan may take: with every channel of three bands, 110 ms each, about 7 s.
const SCAN: Duration = Duration::from_secs(30);
/// How long the entries of a scan may take to be read, all together.
const READ: Duration = Duration::from_secs(5);
/// How many entries of a scan are read, the strongest: the kernel keeps up to 1000.
const ENTRIES_MAX: usize = 512;

/// The wireless interfaces, each with the task that looks for the networks we know.
pub struct Wifi {
    known: watch::Sender<Vec<Name>>,
    looking: HashMap<String, AbortHandle>,
}

impl Wifi {
    /// None if the image lacks the program that reads what is heard.
    pub fn new() -> Option<Self> {
        Path::new(PROGRAM).exists().then(|| Self { known: watch::Sender::default(), looking: HashMap::new() })
    }

    /// Learns which networks we know, now that `/qdos` is there.
    pub fn root_mounted(&self) {
        self.known.send_replace(storage::load(Path::new(DIR), KNOWN, "The record of the known networks"));
    }

    pub fn added(&mut self, info: &InterfaceInfo) {
        let task = tokio::spawn(find_known(info.name.clone(), info.index, self.known.subscribe()));
        self.looking.insert(info.name.clone(), task.abort_handle());
    }

    pub fn removed(&mut self, name: &str) {
        if let Some(task) = self.looking.remove(name) {
            task.abort();
        }
    }
}

/// Looks for the networks that are known, once there are any, until one is heard: after each
/// look without one it waits, up to 32 s.
async fn find_known(interface: String, index: u32, mut known: watch::Receiver<Vec<Name>>) {
    let (mut backoff, mut told) = (Backoff::default(), None);
    // Fails once the devices' task has ended, as the system stops.
    let Ok(known) = known.wait_for(|known| !known.is_empty()).await.map(|known| known.clone()) else { return };
    info!("{interface}: listens for {} known network(s)", known.len());
    loop {
        // A task of its own, which ends its process also if this one is aborted.
        let heard = match tokio::spawn(look(interface.clone(), index)).await.map_err(io::Error::other).flatten() {
            Ok(heard) => heard,
            Err(e) => {
                let wait = backoff.next(Duration::ZERO, false);
                warn!("{interface}: no networks heard: {e}; tried again in {} s", wait.as_secs());
                sleep(wait).await;
                continue;
            }
        };
        let networks = heard.iter().map(|heard| &heard.network).collect::<HashSet<_>>().len();
        let strongest = heard.iter().filter(|heard| heard.is_one_of(&known)).map(|heard| heard.signal).max();
        // Their names would tell where we are, and can hold anything.
        match strongest {
            Some(signal) => {
                return info!("{interface}: {networks} network(s) heard, a known one among them, at {} dBm", signal / 100);
            }
            None if told != Some(networks) => info!("{interface}: {networks} network(s) heard, no known one among them"),
            None => {}
        }
        told = Some(networks);
        sleep(backoff.next(Duration::ZERO, false)).await;
    }
}

/// An access point that was heard.
///
/// Its signal comes from the kernel. The network comes from the process that read it, which
/// an access point may have taken over: then it can be any other, and we may try to join
/// that access point as one that we know. No more than if it had simply given itself that
/// name, as each can: the handshake fails where the password isn't known. The name serves for
/// nothing but to tell the networks that we know, and later for the user to choose by.
#[derive(Debug, PartialEq)]
struct Heard {
    network: Network,
    /// In hundredths of a dBm.
    signal: i32,
}

impl Heard {
    /// Whether it is of a network that we know. Never if it needs no password, as nothing
    /// would then show that it isn't.
    fn is_one_of(&self, known: &[Name]) -> bool {
        self.network.security == Security::Wpa2 && known.contains(&self.network.name)
    }
}

/// Listens once on every channel, and has a process read what the kernel has heard then, and
/// in the 30 s before.
async fn look(interface: String, index: u32) -> io::Result<Vec<Heard>> {
    set_link_up(index).await?;
    let nl80211 = Nl80211::find().await?;
    nl80211.scan(index).await?;
    let mut entries = nl80211.entries(index).await?;
    let all = entries.len();
    keep_readable(&mut entries);
    if entries.len() < all {
        warn!("{interface}: {} of {all} access points are not read: too many, or they say too much", all - entries.len());
    }
    if entries.is_empty() {
        return Ok(vec![]);
    }
    let (ours, theirs) = SystemEnd::pair()?;
    let socket = AsyncFd::new(ours)?;
    let mut command = Command::new(PROGRAM);
    command.env_clear().current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let cgroup = confined_cgroup(&format!("wifi-{interface}"));
    let child = Child::spawn(&mut command, ID, cgroup.as_ref(), UnshareFlags::NEWNET, &[(theirs.as_fd(), SYSTEM_FD)])?;
    drop(theirs);
    let read = read(&socket, entries).await;
    child.kill();
    let ended = child.exited().await;
    read.map_err(|e| io::Error::other(format!("the process that reads them {e} (ended: {ended})")))
}

/// Leaves the strongest entries, `ENTRIES_MAX` at most, each no longer than may be sent.
fn keep_readable(entries: &mut Vec<(Entry, i32)>) {
    entries.retain(|(entry, _)| entry.elements.len() <= ELEMENTS_MAX);
    entries.sort_by_key(|&(_, signal)| std::cmp::Reverse(signal));
    entries.truncate(ENTRIES_MAX);
}

/// Has the process at the other end of `socket` read `entries`, one after the other, or says
/// what it did instead. Those that tell no name are left out.
async fn read(socket: &AsyncFd<SystemEnd>, entries: Vec<(Entry, i32)>) -> Result<Vec<Heard>, String> {
    let read = async {
        let mut heard = vec![];
        for (entry, signal) in entries {
            send(socket, &entry).await?;
            heard.extend(recv(socket).await?.0.map(|network| Heard { network, signal }));
        }
        Ok(heard)
    };
    match timeout(READ, read).await {
        Ok(Ok(heard)) => Ok(heard),
        Ok(Err(conduits::Error::Closed)) => Err("closed its connection".into()),
        Ok(Err(e)) => Err(format!("sent, or was sent, {e}")),
        Err(_) => Err(format!("took over {} s", READ.as_secs())),
    }
}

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

/// The kernel's interface to Wi-Fi, whose numbers it gives out as it boots.
struct Nl80211 {
    family: u16,
    /// The group that is told of scans.
    scans: u32,
}

impl Nl80211 {
    async fn find() -> io::Result<Self> {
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
    async fn scan(&self, index: u32) -> io::Result<()> {
        // Before the scan begins, so that its end is not missed.
        let events = AsyncFd::with_interest(link::listen(Some(GENERIC), self.scans)?, Interest::READABLE)?;
        request(Some(GENERIC), self.family, 0, message(TRIGGER_SCAN, &attr(IFINDEX, &index.to_ne_bytes()))).await?;
        let ended = async {
            let mut buf = vec![0; 64 << 10];
            loop {
                let (ends, lost) = super::recv(&events, &mut buf, |event| scan_end(event, index)).await?;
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
    async fn entries(&self, index: u32) -> io::Result<Vec<(Entry, i32)>> {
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
    use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, socketpair};
    use std::os::fd::OwnedFd;

    fn named(name: &[u8]) -> Vec<u8> {
        [&[0, name.len() as u8], name].concat()
    }

    /// Our end of a socket to a reader, and the reader's.
    fn sockets() -> (AsyncFd<SystemEnd>, OwnedFd) {
        let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        (AsyncFd::new(SystemEnd::try_from(ours).unwrap()).unwrap(), theirs)
    }

    #[tokio::test]
    async fn what_was_heard_keeps_its_own_signal() {
        let (socket, theirs) = sockets();
        let reader = wifi::ReaderEnd::try_from(theirs).unwrap();
        let reading = std::thread::spawn(move || while reader.recv().is_ok_and(|entry| reader.send(&entry.read()).is_ok()) {});
        let entries = [&b"one"[..], b"", b"two"].into_iter().zip([-3000, -4000, -5000]);
        let entries = entries.map(|(name, signal)| (Entry { private: false, elements: named(name) }, signal)).collect();
        let heard = read(&socket, entries).await.unwrap();
        let heard: Vec<_> = heard.into_iter().map(|heard| (heard.network.name, heard.signal)).collect();
        let name = |name: &str| Name::try_from(name.as_bytes().to_vec()).unwrap();
        assert_eq!(heard, [(name("one"), -3000), (name("two"), -5000)]);
        drop(socket);
        reading.join().unwrap();
    }

    /// A reader that ends, sends nonsense or says nothing fails the look, and only that.
    #[tokio::test(start_paused = true)]
    async fn a_reader_that_does_not_answer_fails_the_look() {
        let entries = || vec![(Entry { private: false, elements: named(b"one") }, 0)];
        let (socket, theirs) = sockets();
        assert_eq!(read(&socket, entries()).await.unwrap_err(), "took over 5 s");
        rustix::net::send(&theirs, &[1, 0, 0], SendFlags::empty()).unwrap();
        let nonsense = read(&socket, entries()).await.unwrap_err();
        assert!(nonsense.starts_with("sent, or was sent, "), "{nonsense}");
        drop(theirs);
        assert_eq!(read(&socket, entries()).await.unwrap_err(), "closed its connection");
    }

    /// An access point that takes the name of a network that we know, but no password, isn't it.
    #[test]
    fn a_known_network_has_its_name_and_a_password() {
        let name = |name: &[u8]| Name::try_from(name.to_vec()).unwrap();
        let known = [name(b"one"), name(b"two")];
        let is_known = |named, security| {
            Heard { network: Network { name: name(named), security }, signal: 0 }.is_one_of(&known)
        };
        assert!(is_known(b"two", Security::Wpa2));
        assert!(!is_known(b"two", Security::Open));
        assert!(!is_known(b"two", Security::Other));
        assert!(!is_known(b"three", Security::Wpa2));
    }

    #[test]
    fn the_strongest_entries_are_read_that_are_not_too_long() {
        let entry = |len, signal| (Entry { private: false, elements: vec![0; len] }, signal);
        let mut entries: Vec<_> = (0..600).map(|n| entry(0, -n)).rev().collect();
        entries.push(entry(ELEMENTS_MAX, 1));
        entries.push(entry(ELEMENTS_MAX + 1, 2));
        keep_readable(&mut entries);
        let signals: Vec<_> = entries.iter().map(|(_, signal)| *signal).collect();
        assert_eq!(signals, (0..512).map(|n| 1 - n).collect::<Vec<_>>());
    }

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
