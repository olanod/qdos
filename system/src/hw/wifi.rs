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
use rustix::thread::UnshareFlags;
use tokio::{
    io::unix::AsyncFd,
    sync::watch,
    task::AbortHandle,
    time::{sleep, timeout},
};
use tracing::{info, warn};
use wifi::{ELEMENTS_MAX, Entry, Name, Network, SYSTEM_FD, Security, SystemEnd};

use self::nl80211::Nl80211;
use super::{confined_cgroup, storage};
use crate::{
    child::{Backoff, Child},
    network::link::set_link_up,
};

mod nl80211;

const PROGRAM: &str = "/wifi";
/// Its uid and gid, as the companion's are: no other process's.
const ID: u32 = 997;
/// The names of the networks that we know: a record, if there are any.
const DIR: &str = "/qdos/wifi";
const KNOWN: &str = "known";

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
}
