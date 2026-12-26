//! Wi-Fi: listens for the networks that we know, on each wireless interface, and joins one.
//! What access points send, anyone in reach can make up, so a process without rights reads it
//! (`wifi/`): one for each look, and one for each connection.
//!
//! A look only listens: it sends nothing, so it is allowed on every channel that the rules
//! for the radio leave open, and tells nobody that we are there. None is made without a
//! network that we know.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    io,
    os::fd::{AsFd, AsRawFd},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use conduits::{
    Conduit, Message,
    tokio::{recv, send},
};
use qdos::network::InterfaceInfo;
use rustix::thread::UnshareFlags;
use tokio::{
    io::unix::AsyncFd,
    sync::watch,
    task::AbortHandle,
    time::{sleep, timeout},
};
use tracing::{info, warn};
use wifi::{ELEMENTS_MAX, Name, Network, SYSTEM_FD, Security, SystemEnd};

use self::{
    join::{Ended, join},
    nl80211::{AccessPoint, Nl80211},
};
use super::{confined_cgroup, link, secrets::Secrets};
use crate::{
    child::{Backoff, Child, Exit, STABLE},
    network::link::set_link_up,
};

mod join;
mod nl80211;

const PROGRAM: &str = "/wifi";
/// The uid and gid of the process that reads a scan, as the companion's are: no other process's.
const ID: u32 = 997;
/// The owner of the passwords, each by its network's name: those are the networks that we know.
const SECRETS: &str = "wifi";

/// How long the entries of a scan may take to be read, all together.
const READ: Duration = Duration::from_secs(5);
/// How many entries of a scan are read, the strongest: the kernel keeps up to 1000.
const ENTRIES_MAX: usize = 512;

/// How many access points of each network that we know are tried after one look, the strongest:
/// anyone can take the name, and each takes up to 20 s to fail.
const TRIES: usize = 3;

/// The wireless interfaces, each with the task that keeps it in a network we know.
pub struct Wifi {
    known: watch::Sender<Vec<Name>>,
    attended: HashMap<String, AbortHandle>,
}

impl Wifi {
    /// None if the image lacks the program that reads what is heard.
    pub fn new() -> Option<Self> {
        Path::new(PROGRAM).exists().then(|| Self { known: watch::Sender::default(), attended: HashMap::new() })
    }

    /// Learns which networks we know, now that `/qdos` is there.
    pub fn root_mounted(&self) {
        match Secrets::of(SECRETS).names() {
            Ok(names) => _ = self.known.send_replace(names.into_iter().flat_map(Name::try_from).collect()),
            Err(e) => warn!("No Wi-Fi network is known: {e}"),
        }
    }

    pub fn added(&mut self, info: &InterfaceInfo) {
        let task = tokio::spawn(attend(info.clone(), self.known.subscribe()));
        self.attended.insert(info.name.clone(), task.abort_handle());
    }

    pub fn removed(&mut self, name: &str) {
        if let Some(task) = self.attended.remove(name) {
            task.abort();
        }
    }
}

/// Once there are networks that are known, looks for one and joins it, again and again: after a
/// look without one, and after a connection that ended, it waits, up to 32 s.
async fn attend(info: InterfaceInfo, mut known: watch::Receiver<Vec<Name>>) {
    let interface = &info.name;
    let (mut backoff, mut told) = (Backoff::default(), None);
    // Fails once the devices' task has ended, as the system stops.
    let Ok(known) = known.wait_for(|known| !known.is_empty()).await.map(|known| known.clone()) else { return };
    info!("{interface}: listens for {} known network(s)", known.len());
    loop {
        // A task of its own, which ends its process also if this one is aborted.
        let looked = tokio::spawn(look(interface.clone(), info.index)).await.map_err(io::Error::other).flatten();
        let mut lasted = Duration::ZERO;
        match looked {
            Ok(heard) => {
                let networks = heard.iter().map(|heard| &heard.network).collect::<HashSet<_>>().len();
                let known: Vec<_> = heard.into_iter().filter(|heard| heard.is_one_of(&known)).collect();
                // Their names would tell where we are, and can hold anything.
                match known.first() {
                    Some(strongest) => {
                        let signal = strongest.access_point.signal / 100;
                        info!("{interface}: {networks} network(s) heard, a known one among them, at {signal} dBm");
                    }
                    None if told != Some(networks) => {
                        info!("{interface}: {networks} network(s) heard, no known one among them");
                    }
                    None => {}
                }
                told = Some(networks);
                lasted = join_one(&info, known).await;
            }
            Err(e) => warn!("{interface}: no networks heard: {e}"),
        }
        sleep(backoff.next(lasted, false)).await;
    }
}

/// Leaves the first `TRIES` of each network.
fn keep_first(known: &mut Vec<Heard>) {
    let mut tries = HashMap::new();
    known.retain(|heard| {
        let tries = tries.entry(heard.network.clone()).or_insert(0);
        *tries += 1;
        *tries <= TRIES
    });
}

/// Joins the first of the networks that can be, and returns once we are out of it, with how long
/// we were in it.
async fn join_one(info: &InterfaceInfo, mut known: Vec<Heard>) -> Duration {
    keep_first(&mut known);
    for Heard { network, access_point } in known {
        let (mut lasted, mut again) = (Duration::ZERO, false);
        loop {
            // A task of its own, as above.
            let joined = tokio::spawn(join(info.clone(), network.name.clone(), access_point.clone())).await;
            let Ended { after, why } = joined.unwrap_or_else(|e| Ended { after: Duration::ZERO, why: io::Error::other(e) });
            if after.is_zero() {
                warn!("{}: a known network is not joined: {why}", info.name);
                break;
            }
            warn!("{}: out of the network after {} s: {why}", info.name, after.as_secs());
            lasted = after;
            // At the same access point, without a look: if that lets us in soon, the interface still
            // has its addresses. But one that ends us each time is not to keep us from the others.
            if again && after < STABLE {
                break;
            }
            again = true;
        }
        // Before any other network, so that no address of this one is left.
        if let Err(e) = link::set_down(info.index).await {
            warn!("{}: not taken down after the connection: {e}", info.name);
        }
        if !lasted.is_zero() {
            return lasted;
        }
    }
    Duration::ZERO
}

/// An access point that was heard, and its network.
///
/// The network comes from the process that read it, which
/// an access point may have taken over: then it can be any other, and we may try to join
/// that access point as one that we know. No more than if it had simply given itself that
/// name, as each can: the handshake fails where the password isn't known. The name serves for
/// nothing but to tell the networks that we know, and later for the user to choose by.
struct Heard {
    network: Network,
    access_point: AccessPoint,
}

impl Heard {
    /// Whether it is of a network that we know. Never if it needs no password, as nothing
    /// would then show that it isn't.
    fn is_one_of(&self, known: &[Name]) -> bool {
        self.network.security == Security::Wpa2 && known.contains(&self.network.name)
    }
}

/// Listens once on every channel, and has a process read what the kernel has heard then, and
/// in the 30 s before: the strongest first.
async fn look(interface: String, index: u32) -> io::Result<Vec<Heard>> {
    set_link_up(index).await?;
    let nl80211 = Nl80211::of(index).await?;
    nl80211.scan().await?;
    let mut heard = nl80211.access_points().await?;
    let all = heard.len();
    keep_readable(&mut heard);
    if heard.len() < all {
        warn!("{interface}: {} of {all} access points are not read: too many, or they say too much", all - heard.len());
    }
    if heard.is_empty() {
        return Ok(vec![]);
    }
    let process = Confined::start(&format!("wifi-{interface}"), ID, &[])?;
    match read(&process.socket, heard).await {
        Ok(heard) => {
            process.end().await;
            Ok(heard)
        }
        Err(what) => Err(process.fault(&what).await),
    }
}

/// A run of the program, with no rights, and nothing but a socket to us, of which this end is
/// a `C`.
struct Confined<C: AsRawFd> {
    socket: AsyncFd<C>,
    child: Child,
}

impl<S: Message, R: Message> Confined<Conduit<S, R>> {
    /// With `args`, as uid and gid `id`, in the cgroup `cgroup`.
    fn start(cgroup: &str, id: u32, args: &[&str]) -> io::Result<Self> {
        let (ours, theirs) = Conduit::pair()?;
        let mut command = Command::new(PROGRAM);
        command.args(args).env_clear().current_dir("/");
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let cgroup = confined_cgroup(cgroup);
        let fds = [(theirs.as_fd(), SYSTEM_FD)];
        let child = Child::spawn(&mut command, id, cgroup.as_ref(), UnshareFlags::NEWNET, &fds)?;
        Ok(Self { socket: AsyncFd::new(ours)?, child })
    }

    /// Ends it, or finds that it has ended.
    async fn end(&self) -> Exit {
        self.child.kill();
        self.child.exited().await
    }

    /// Ends it for `what` it did.
    async fn fault(&self, what: &str) -> io::Error {
        io::Error::other(format!("the process that reads what is sent {what} (ended: {})", self.end().await))
    }
}

/// What came of an `exchange` with the process, or what that did instead.
async fn within<T>(limit: Duration, exchange: impl Future<Output = Result<T, conduits::Error>>) -> Result<T, String> {
    match timeout(limit, exchange).await {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(conduits::Error::Closed)) => Err("closed its connection".into()),
        Ok(Err(e)) => Err(format!("sent, or was sent, {e}")),
        Err(_) => Err(format!("took over {} s", limit.as_secs())),
    }
}

/// Leaves the strongest, `ENTRIES_MAX` at most, whose entries are each no longer than may be sent.
fn keep_readable(heard: &mut Vec<AccessPoint>) {
    heard.retain(|access_point| access_point.entry.elements.len() <= ELEMENTS_MAX);
    heard.sort_by_key(|access_point| Reverse(access_point.signal));
    heard.truncate(ENTRIES_MAX);
}

/// Has the process at the other end of `socket` read the entries, one after the other, or says
/// what it did instead. Those that tell no name are left out.
async fn read(socket: &AsyncFd<SystemEnd>, access_points: Vec<AccessPoint>) -> Result<Vec<Heard>, String> {
    let read = async {
        let mut heard = vec![];
        for access_point in access_points {
            send(socket, &access_point.entry).await?;
            heard.extend(recv(socket).await?.0.map(|network| Heard { network, access_point }));
        }
        Ok(heard)
    };
    within(READ, read).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, socketpair};
    use std::os::fd::OwnedFd;
    use wifi::Entry;

    fn heard(elements: Vec<u8>, signal: i32) -> AccessPoint {
        AccessPoint { address: [0; 6], frequency: 2437, signal, entry: Entry { private: false, elements } }
    }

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
        let entries = entries.map(|(name, signal)| heard(named(name), signal)).collect();
        let heard = read(&socket, entries).await.ok().unwrap();
        let heard: Vec<_> = heard.into_iter().map(|heard| (heard.network.name, heard.access_point.signal)).collect();
        let name = |name: &str| Name::try_from(name.as_bytes().to_vec()).unwrap();
        assert_eq!(heard, [(name("one"), -3000), (name("two"), -5000)]);
        drop(socket);
        reading.join().unwrap();
    }

    /// A reader that ends, sends nonsense or says nothing fails the look, and only that.
    #[tokio::test(start_paused = true)]
    async fn a_reader_that_does_not_answer_fails_the_look() {
        let entries = || vec![heard(named(b"one"), 0)];
        let (socket, theirs) = sockets();
        assert_eq!(read(&socket, entries()).await.err().unwrap(), "took over 5 s");
        rustix::net::send(&theirs, &[1, 0, 0], SendFlags::empty()).unwrap();
        let nonsense = read(&socket, entries()).await.err().unwrap();
        assert!(nonsense.starts_with("sent, or was sent, "), "{nonsense}");
        drop(theirs);
        assert_eq!(read(&socket, entries()).await.err().unwrap(), "closed its connection");
    }

    /// An access point that takes the name of a network that we know, but no password, isn't it.
    #[test]
    fn a_known_network_has_its_name_and_a_password() {
        let name = |name: &[u8]| Name::try_from(name.to_vec()).unwrap();
        let known = [name(b"one"), name(b"two")];
        let is_known = |named, security| {
            Heard { network: Network { name: name(named), security }, access_point: heard(vec![], 0) }.is_one_of(&known)
        };
        assert!(is_known(b"two", Security::Wpa2));
        assert!(!is_known(b"two", Security::Open));
        assert!(!is_known(b"two", Security::Other));
        assert!(!is_known(b"three", Security::Wpa2));
    }

    /// Many of one name leave the others their chance.
    #[test]
    fn a_few_access_points_of_each_network_are_tried() {
        let of = |name: &[u8], signal| {
            let name = Name::try_from(name.to_vec()).unwrap();
            Heard { network: Network { name, security: Security::Wpa2 }, access_point: heard(vec![], signal) }
        };
        let mut known: Vec<_> = (0..5).map(|n| of(b"one", -n)).chain([of(b"two", -5), of(b"one", -6)]).collect();
        keep_first(&mut known);
        let signals: Vec<_> = known.iter().map(|heard| heard.access_point.signal).collect();
        assert_eq!(signals, [0, -1, -2, -5]);
    }

    #[test]
    fn the_strongest_entries_are_read_that_are_not_too_long() {
        let entry = |len, signal| heard(vec![0; len], signal);
        let mut entries: Vec<_> = (0..600).map(|n| entry(0, -n)).rev().collect();
        entries.push(entry(ELEMENTS_MAX, 1));
        entries.push(entry(ELEMENTS_MAX + 1, 2));
        keep_readable(&mut entries);
        let signals: Vec<_> = entries.iter().map(|entry| entry.signal).collect();
        assert_eq!(signals, (0..512).map(|n| 1 - n).collect::<Vec<_>>());
    }
}
