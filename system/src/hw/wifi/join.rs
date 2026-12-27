//! Joining a network, and staying in it: WPA3's exchange, the handshake, and new keys whenever the
//! access point wants them. A process without rights reads the access point's frames (`wifi/`) and
//! knows what the password makes, which it needs for that, but never the password. This side passes
//! the frames between the two, and installs the keys.
//!
//! The kernel lets nothing but the handshake through before that is done, and the link counts as
//! dormant until then, so that nobody asks for an address too early.

use std::{
    convert::Infallible,
    ffi::c_int,
    io::{self, ErrorKind},
    ops::RangeInclusive,
    os::fd::{AsFd, OwnedFd},
    time::Duration,
};

use conduits::tokio::{recv, send};
use qdos::{network::InterfaceInfo, wifi::Password};
use rustix::{
    ioctl::{Getter, Opcode, ioctl},
    net::{self, RecvFlags, SendFlags, SocketType},
};
use tokio::{
    io::unix::AsyncFd,
    sync::{OwnedMutexGuard, mpsc, oneshot},
    task::{JoinSet, spawn_blocking},
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};
use tracing::{debug, info, warn};
use wifi::{CONFIRM, FRAME_MAX, JOIN, Join, Joining, Network, Reply, Secret, Security, SystemJoinEnd};
use wpa2::{Address, GroupKey, Keys, Refused, Step, Way};

use super::{
    Confined, SECRETS,
    nl80211::{AccessPoint, Change, Changes, Nl80211},
    marks_and_password, within,
};
use crate::{
    hw::{link, secrets::Secrets},
    network::{link::set_link_up, packet, parse_mac},
    random, read_sysfs,
};

/// The uid and gid of the process: no other process's, as it knows the network's key.
const ID: u32 = 996;

/// How long the access point may take for WPA3's exchange, to let us connect, and then for the
/// handshake. It asks again after 1 s if it gets no answer, and gives up after a few times.
const EXCHANGE: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_secs(10);
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long the radio may take to send an answer, before the key that came with it is installed.
const SENT: Duration = Duration::from_millis(200);
/// How long the kernel may take to end a connection.
const DISCONNECT: Duration = Duration::from_secs(2);
/// How long goodbyes without proof change nothing, once the access point has shown that it still
/// knows us: anyone can send them, as often as they like.
const KNOWN: Duration = Duration::from_secs(10);
/// How long the process may take for a frame.
const REPLY: Duration = Duration::from_secs(5);
/// What it did if it answers something else.
const OUT_OF_TURN: &str = "spoke out of its turn";
/// How long the kernel may take to notice that the link is there.
const LINK: Duration = Duration::from_secs(5);

/// The kind of the handshake's packets (ethertype), and their Ethernet header.
const EAPOL: u16 = 0x888e;
const HEADER: usize = 14;

/// `SIOCOUTQ`: how much of what went into a socket isn't sent yet.
const UNSENT: Opcode = 0x5411;

/// A connection that ended, or never was.
pub struct Ended {
    /// How long we were in the network: not at all if we didn't get in.
    pub after: Duration,
    pub why: io::Error,
}

/// Whether the password may be wrong, by why we didn't get in. The kernel can refuse something by
/// the same kind of error, but gives a number with it.
pub fn is_of_password(why: &io::Error) -> bool {
    why.kind() == ErrorKind::PermissionDenied && why.raw_os_error().is_none()
}

/// Whether we didn't get in as the access point didn't answer.
pub fn is_silent(why: &io::Error) -> bool {
    why.kind() == ErrorKind::TimedOut
}

/// What is done once we are in: `told` is, and then others may use the radio again.
pub struct Entrance {
    pub told: mpsc::Sender<()>,
    pub air: OwnedMutexGuard<()>,
}

/// Joins the `network` at the access point `to`, with `password` or else the one that is kept,
/// and returns once we are out of it: at the latest soon after `leave` is dropped.
pub async fn join(
    info: InterfaceInfo,
    network: Network,
    password: Option<Password>,
    to: AccessPoint,
    entrance: Entrance,
    leave: oneshot::Receiver<Infallible>,
) -> Ended {
    let mut since = None;
    let Err(why) = stay(&info, network, password, to, entrance, leave, &mut since).await;
    Ended { after: since.map_or(Duration::ZERO, |since: Instant| since.elapsed()), why }
}

/// `since` is when we got in.
async fn stay(
    info: &InterfaceInfo,
    network: Network,
    password: Option<Password>,
    to: AccessPoint,
    entrance: Entrance,
    leave: oneshot::Receiver<Infallible>,
    since: &mut Option<Instant>,
) -> io::Result<Infallible> {
    let (ours, theirs) = (parse_mac(&info.mac)?, to.address);
    let nl80211 = Nl80211::of(info.index).await?;
    if way(&network) == Way::Wpa3 && !nl80211.has_wpa3().await? {
        return Err(io::Error::new(ErrorKind::Unsupported, "its radio can't do WPA3, or not as we do"));
    }
    // It was taken down after another network, and a socket of an interface that is down fails.
    set_link_up(info.index).await?;
    // Both before we connect, so that nothing is missed.
    let changes = nl80211.changes()?;
    let frames = AsyncFd::new(packet::bind(SocketType::RAW, EAPOL, info.index)?)?;
    link::set_dormant(info.index).await?;
    // The kernel may take a moment to notice that the link of the connection before is gone, and
    // would take the new one for that.
    wait_for_link(info, false).await?;
    let secret = secret(network.clone(), password).await?;
    let process = Confined::start(&format!("wifi-join-{}", info.name), ID, &[JOIN])?;
    let mut connection = Connection {
        info,
        network,
        ours,
        theirs,
        nl80211,
        changes,
        frames,
        process,
        since,
        entrance: Some(entrance),
        connected: false,
        begun: false,
    };
    let ended = tokio::select! {
        ended = connection.run(to, secret) => ended,
        _ = leave => Err(io::Error::other("we leave it, as we were asked")),
    };
    connection.end().await;
    connection.process.end().await;
    ended
}

/// What `password` makes for the `network`, or the password that is kept. Neither goes any further.
async fn secret(network: Network, password: Option<Password>) -> io::Result<Secret> {
    let made = spawn_blocking(move || match password {
        Some(password) => secret_of(&network, password.expose().as_bytes()),
        None => {
            let kept = Secrets::of(SECRETS).get(network.name.as_ref())?;
            let kept = kept.ok_or_else(|| io::Error::other("its password is not known any more"))?;
            secret_of(&network, marks_and_password(&kept).1)
        }
    });
    made.await.map_err(io::Error::other)?
}

fn secret_of(network: &Network, password: &[u8]) -> io::Result<Secret> {
    let name = network.name.as_ref();
    let secret = match way(network) {
        Way::Wpa2 => wpa2::NetworkKey::new(password, name).map(Secret::Wpa2),
        Way::Wpa3 => {
            let random = [random()?, random()?, random()?].into();
            sae::NetworkKey::new(password, name).map(|key| Secret::Wpa3(key, random))
        }
    };
    secret.ok_or_else(|| io::Error::other("what is kept as its password can be none"))
}

fn way(network: &Network) -> Way {
    if network.security == Security::Wpa3 { Way::Wpa3 } else { Way::Wpa2 }
}

struct Connection<'a> {
    info: &'a InterfaceInfo,
    network: Network,
    ours: Address,
    theirs: Address,
    nl80211: Nl80211,
    changes: Changes,
    frames: AsyncFd<OwnedFd>,
    process: Confined<SystemJoinEnd>,
    since: &'a mut Option<Instant>,
    /// Until we are in.
    entrance: Option<Entrance>,
    /// Whether the kernel has a connection.
    connected: bool,
    /// Whether the access point has begun the handshake.
    begun: bool,
}

impl Connection<'_> {
    async fn run(&mut self, to: AccessPoint, secret: Secret) -> io::Result<Infallible> {
        self.exchange(&to, secret).await?;
        self.nl80211.connect(&self.network.name, &to, way(&self.network)).await?;
        timeout(CONNECT, self.connected()).await.map_err(|_| silent())??;
        let deadline = Instant::now() + HANDSHAKE;
        // Asks the access point whether it still knows us, one at a time.
        let (mut asks, mut asked) = (JoinSet::new(), false);
        loop {
            tokio::select! {
                change = self.changes.next() => match change? {
                    Change::Unproven if asks.is_empty() => {
                        asks.spawn(self.ask_whether_known(asked));
                        asked = true;
                    }
                    Change::Unproven => {}
                    change => return Err(self.ended(change)),
                },
                Some(known) = asks.join_next() => {
                    if !known.map_err(io::Error::other)? {
                        return Err(io::Error::other("the access point does not know us any more"));
                    }
                }
                frame = receive(&self.frames, &self.ours, &self.theirs) => self.answer(frame?).await?,
                () = sleep_until(deadline), if self.since.is_none() => {
                    return Err(self.unfinished("the handshake took too long"));
                }
            }
        }
    }

    /// Whether the access point still knows us, after a goodbye without proof. If it does, that is
    /// told after `KNOWN`. The log says it once, not when it was `asked` before.
    fn ask_whether_known(&self, asked: bool) -> impl Future<Output = bool> + use<> {
        let (nl80211, interface, ours, theirs) = (self.nl80211.clone(), self.info.name.clone(), self.ours, self.theirs);
        async move {
            let what = match nl80211.is_known_to(&theirs, &ours).await {
                Ok(false) => return false,
                Ok(true) => "but the access point still knows us".to_owned(),
                Err(e) => format!("and the access point can't be asked: {e}"),
            };
            match asked {
                false => info!("{interface}: a goodbye came without proof, {what}"),
                true => debug!("{interface}: a goodbye came without proof again, {what}"),
            }
            sleep(KNOWN).await;
            true
        }
    }

    /// Ends it, or the try, and waits until the driver has, before that is asked for more.
    async fn end(&mut self) {
        let ended = async {
            self.nl80211.disconnect().await?;
            while self.connected {
                self.connected = !matches!(self.changes.next().await?, Change::Ended(_));
            }
            Ok(())
        };
        let ended = timeout(DISCONNECT, ended).await;
        if let Err(e) = ended.unwrap_or_else(|_| Err(io::Error::other("the driver does not say that it has"))) {
            warn!("{}: the connection did not end: {e}", self.info.name);
        }
    }

    /// Tells the process of the network, and passes the messages of WPA3's exchange between it and
    /// the access point `to`. There are none with WPA2.
    async fn exchange(&mut self, to: &AccessPoint, secret: Secret) -> io::Result<()> {
        let deadline = Instant::now() + EXCHANGE;
        let elements = to.entry.elements.clone();
        let mut told = Joining::Network(Join { secret, ours: self.ours, theirs: self.theirs, elements, nonce: random()? });
        loop {
            let message = match self.tell(told).await? {
                Reply::Exchange(Ok(Some(message))) => message,
                Reply::Exchange(Ok(None)) => return Ok(()),
                Reply::Exchange(Err(why)) if why.is_of_password() => {
                    return Err(io::Error::new(ErrorKind::PermissionDenied, format!("{why}, as with a wrong password")));
                }
                Reply::Exchange(Err(why)) => return Err(io::Error::other(why.to_string())),
                Reply::Handshake(_) => return Err(self.process.fault(OUT_OF_TURN).await),
            };
            self.nl80211.exchange(&self.network.name, to, &message).await?;
            // Whoever got the last message has what tests one password: then it doesn't count as silent, to get no other.
            let silent = || match message.starts_with(&CONFIRM.to_le_bytes()) {
                true => {
                    let why = "the access point does not answer the last message of WPA3's exchange";
                    io::Error::other(format!("{why}: the password may be wrong"))
                }
                false => silent(),
            };
            told = loop {
                match timeout_at(deadline, self.changes.next()).await.map_err(|_| silent())?? {
                    Change::Exchanged(frame) => break Joining::Exchange(frame),
                    // One before this one.
                    Change::Ended(_) | Change::Unproven => {}
                    Change::Connected(_) | Change::Refused(_) => return Err(silent()),
                }
            };
        }
    }

    /// Tells the process something, and returns what it says to that.
    async fn tell(&self, what: Joining) -> io::Result<Reply> {
        let told = async {
            send(&self.process.socket, &what).await?;
            recv(&self.process.socket).await
        };
        match within(REPLY, told).await {
            Ok(reply) => Ok(reply),
            Err(what) => Err(self.process.fault(&what).await),
        }
    }

    /// Waits until the access point has let us connect.
    async fn connected(&mut self) -> io::Result<()> {
        loop {
            let change = self.changes.next().await?;
            self.connected = matches!(change, Change::Connected(_));
            return Err(match change {
                Change::Connected(to) if to == self.theirs => return Ok(()),
                Change::Connected(_) => io::Error::other("it was connected to another access point"),
                // "Unspecified": the A7Z's chip seems to say it too if no answer came.
                Change::Refused(Some(1)) => {
                    let why = "the access point does not answer, or refuses us without a reason (status 1)";
                    io::Error::new(ErrorKind::TimedOut, why)
                }
                Change::Refused(Some(status)) => io::Error::other(format!("the access point refused it (status {status})")),
                Change::Refused(None) => silent(),
                // One before this one.
                Change::Ended(_) | Change::Exchanged(_) | Change::Unproven => continue,
            });
        }
    }

    /// Why it is over, now that `change` came.
    fn ended(&mut self, change: Change) -> io::Error {
        self.connected = !matches!(change, Change::Ended(_));
        let why = match change {
            Change::Ended(Some(reason)) => format!("the access point ended it (reason {reason})"),
            _ => "the connection is gone".into(),
        };
        match self.since {
            Some(_) => io::Error::other(why),
            None => self.unfinished(&why),
        }
    }

    fn unfinished(&self, why: &str) -> io::Error {
        unfinished(way(&self.network), self.begun, why)
    }

    /// Does what the process says about a frame of the access point.
    async fn answer(&mut self, frame: Vec<u8>) -> io::Result<()> {
        let Step { answer, keys } = match self.tell(Joining::Handshake { frame, nonce: random()? }).await? {
            Reply::Handshake(Ok(step)) => {
                self.begun = true;
                step
            }
            Reply::Handshake(Err(refused @ Refused::Downgraded)) => {
                return Err(io::Error::other(format!("the access point {refused}")));
            }
            // Anyone can send one.
            Reply::Handshake(Err(refused)) => {
                debug!("{}: a frame of the handshake {refused}", self.info.name);
                return Ok(());
            }
            Reply::Exchange(_) => return Err(self.process.fault(OUT_OF_TURN).await),
        };
        let packet = [&self.theirs[..], &self.ours, &EAPOL.to_be_bytes(), &answer].concat();
        net::send(&self.frames, &packet, SendFlags::empty())?;
        // Any failure from here on ends the connection, and with it the keys: one that may be
        // there is never installed again.
        self.install(keys).await
    }

    async fn install(&mut self, keys: Keys) -> io::Result<()> {
        if let Some(key) = &keys.pair {
            // A driver may take the answer and the key by different ways. With the key there first the
            // answer would go out encrypted, which the access point can't read yet.
            let begun = Instant::now();
            match timeout(SENT, sent(&self.frames)).await {
                Ok(sent) => {
                    sent?;
                    debug!("{}: the handshake's last answer was sent after {} µs", self.info.name, begun.elapsed().as_micros());
                }
                Err(_) => warn!("{}: the radio doesn't say that it has sent the handshake's last answer", self.info.name),
            }
            self.nl80211.set_key(&self.theirs, key).await?;
        }
        let fits = |key: &Option<GroupKey>, numbers| key.iter().all(|key| RangeInclusive::contains(&numbers, &key.index));
        if !fits(&keys.group, 1..=3) || !fits(&keys.orders, 4..=5) {
            return Err(self.process.fault("gave a key a number that there isn't").await);
        }
        if let Some(group) = &keys.group {
            self.nl80211.set_group_key(group).await?;
        }
        if let Some(orders) = &keys.orders {
            self.nl80211.set_orders_key(orders).await?;
        }
        if keys.pair.is_some() && self.since.is_none() {
            self.nl80211.open(&self.theirs).await?;
            // Which has the interface configured.
            wait_for_link(self.info, true).await?;
            *self.since = Some(Instant::now());
            info!("{}: joined a known network", self.info.name);
            if let Some(Entrance { told, air }) = self.entrance.take() {
                let _ = told.try_send(());
                drop(air);
            }
        }
        Ok(())
    }
}

/// The handshake failed. The password may be wrong then, if it was `begun`, but not with WPA3: its exchange proved it.
fn unfinished(way: Way, begun: bool, why: &str) -> io::Error {
    match way {
        Way::Wpa2 if begun => io::Error::new(ErrorKind::PermissionDenied, format!("{why}, as with a wrong password")),
        Way::Wpa2 => io::Error::other(format!("{why}, and it had not begun")),
        Way::Wpa3 => io::Error::other(format!("{why}, after WPA3's exchange")),
    }
}

fn silent() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "the access point does not answer")
}

/// Has the link count as one, or waits until the one there was is gone.
async fn wait_for_link(info: &InterfaceInfo, wanted: bool) -> io::Result<()> {
    let state = format!("/sys/class/net/{}/operstate", info.name);
    let changed = async {
        loop {
            if wanted {
                link::set_operational(info.index).await?;
            }
            if (read_sysfs(&state).await == "up") == wanted {
                return Ok(());
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    let late = if wanted { "the kernel sees no link" } else { "the kernel still sees the link before" };
    timeout(LINK, changed).await.unwrap_or_else(|_| Err(io::Error::other(late)))
}

/// The next frame of the handshake that `theirs` sent to `ours`, without its Ethernet header.
/// Cancel safe.
async fn receive(socket: &AsyncFd<OwnedFd>, ours: &Address, theirs: &Address) -> io::Result<Vec<u8>> {
    let mut packet = vec![0; HEADER + FRAME_MAX];
    loop {
        let mut ready = socket.readable().await?;
        let received = ready.try_io(|socket| Ok(net::recv(socket, &mut packet[..], RecvFlags::empty())?));
        let Ok(received) = received else { continue };
        let (len, _) = received?;
        if let Some(frame) = payload(&packet[..len], ours, theirs) {
            return Ok(frame.to_vec());
        }
    }
}

/// Waits until all that went into the socket is sent, as far as the driver tells.
async fn sent(socket: &impl AsFd) -> io::Result<()> {
    // SAFETY: SIOCOUTQ writes an int.
    while unsafe { ioctl(socket, Getter::<UNSENT, c_int>::new()) }? > 0 {
        sleep(Duration::from_millis(1)).await;
    }
    Ok(())
}

/// What is in a packet of the handshake, if `theirs` sent it to `ours`.
fn payload<'a>(packet: &'a [u8], ours: &Address, theirs: &Address) -> Option<&'a [u8]> {
    packet.strip_prefix(&ours[..])?.strip_prefix(&theirs[..])?.strip_prefix(&EAPOL.to_be_bytes()[..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{AddressFamily, SocketFlags, socketpair};

    const OURS: Address = [2, 0, 0, 0, 0, 1];
    const THEIRS: Address = [2, 0, 0, 0, 0, 2];

    /// A kernel that refuses something says nothing about the password.
    #[test]
    fn only_the_access_point_tells_of_a_wrong_password() {
        assert!(is_of_password(&io::Error::new(ErrorKind::PermissionDenied, "as with a wrong password")));
        assert!(!is_of_password(&rustix::io::Errno::PERM.into()));
        assert!(!is_of_password(&io::Error::other("the access point does not answer")));
        assert!(is_of_password(&unfinished(Way::Wpa2, true, "it took too long")));
        assert!(!is_of_password(&unfinished(Way::Wpa2, false, "it took too long")));
        assert!(!is_of_password(&unfinished(Way::Wpa3, true, "it took too long")));
    }

    /// Only what the access point sends to us is read. What it sends to all, another's, and what
    /// is too short are left out.
    #[tokio::test]
    async fn only_the_access_points_frames_are_received() {
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        let (socket, sender) = socketpair(AddressFamily::UNIX, SocketType::DGRAM, flags, None).unwrap();
        let packet = |to: Address, from: Address, frame: &[u8]| [&to[..], &from, &[0x88, 0x8e], frame].concat();
        for packet in [
            packet([0xff; 6], THEIRS, b"to all"),
            packet(OURS, [2, 0, 0, 0, 0, 3], b"another's"),
            packet(OURS, THEIRS, b"")[..13].to_vec(),
            packet(OURS, THEIRS, b"frame"),
        ] {
            net::send(&sender, &packet, SendFlags::empty()).unwrap();
        }
        let socket = AsyncFd::new(socket).unwrap();
        assert_eq!(receive(&socket, &OURS, &THEIRS).await.unwrap(), b"frame");
    }

    /// A socket pair holds what was sent until it is received, as a driver does until the radio has
    /// sent it.
    #[tokio::test]
    async fn an_answer_counts_as_sent_once_nothing_holds_it() {
        let (socket, radio) = socketpair(AddressFamily::UNIX, SocketType::DGRAM, SocketFlags::CLOEXEC, None).unwrap();
        sent(&socket).await.unwrap();
        net::send(&socket, b"answer", SendFlags::empty()).unwrap();
        timeout(Duration::from_millis(20), sent(&socket)).await.unwrap_err();
        net::recv(&radio, &mut [0; 6][..], RecvFlags::empty()).unwrap();
        sent(&socket).await.unwrap();
    }
}
