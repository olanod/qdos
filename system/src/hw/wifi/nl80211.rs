//! The kernel's interface to Wi-Fi, nl80211: as Wi-Fi uses it.

use std::{
    collections::{BTreeSet, VecDeque},
    io,
    os::fd::OwnedFd,
    time::Duration,
};

use rustix::net::{
    self, SendFlags,
    netlink::{GENERIC, SocketAddrNetlink},
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    time::{sleep, timeout},
};
use wifi::{Entry, Name};
use wpa2::{Address, GroupKey, Key, Way};

use crate::{
    hw::{link, recv},
    netlink::{self, DUMP, ERROR, REQUEST, attr, attrs, messages, request},
    random,
};

/// How long a scan may take: with every channel of three bands, 110 ms each, about 7 s.
const SCAN: Duration = Duration::from_secs(30);

/// How often an access point is asked whether it still knows us, and how long it has for each.
const QUERIES: usize = 5;
const QUERY: Duration = Duration::from_millis(200);

/// Generic netlink's own family, its question for another by name, and what it answers.
const CONTROL: u16 = 16;
const GET_FAMILY: u8 = 3;
const FAMILY_ID: u16 = 1;
const FAMILY_NAME: u16 = 2;
const FAMILY_GROUPS: u16 = 7;
const GROUP_NAME: u16 = 1;
const GROUP_ID: u16 = 2;

/// The commands of nl80211, `linux/nl80211.h`.
const GET_WIPHY: u8 = 1;
const GET_SCAN: u8 = 32;
const TRIGGER_SCAN: u8 = 33;
const NEW_SCAN_RESULTS: u8 = 34;
const SCAN_ABORTED: u8 = 35;
const NEW_KEY: u8 = 11;
const SET_STATION: u8 = 18;
const AUTHENTICATE: u8 = 37;
const ASSOCIATE: u8 = 38;
const CONNECT: u8 = 46;
const ROAM: u8 = 47;
const DISCONNECT: u8 = 48;
const REGISTER_FRAME: u8 = 58;
const SEND_FRAME: u8 = 59;
const UNPROT_DEAUTHENTICATE: u8 = 70;
const UNPROT_DISASSOCIATE: u8 = 71;

/// Its attributes, and those within `BSS`, a band, and a channel of that.
const IFINDEX: u16 = 3;
const MAC: u16 = 6;
const KEY_DATA: u16 = 7;
const KEY_IDX: u16 = 8;
const KEY_CIPHER: u16 = 9;
const KEY_SEQ: u16 = 10;
const WIPHY_BANDS: u16 = 22;
const WIPHY_FREQ: u16 = 38;
const IE: u16 = 42;
const SCAN_FREQUENCIES: u16 = 44;
const SCAN_SSIDS: u16 = 45;
const BSS: u16 = 47;
const SUPPORTED_COMMANDS: u16 = 50;
const SSID: u16 = 52;
const FRAME: u16 = 51;
const AUTH_TYPE: u16 = 53;
const REASON_CODE: u16 = 54;
const TIMED_OUT: u16 = 65;
const CIPHER_SUITES: u16 = 57;
const USE_MFP: u16 = 66;
const STA_FLAGS2: u16 = 67;
const BY_ACCESS_POINT: u16 = 71;
const CONTROL_PORT: u16 = 68;
const PRIVATE: u16 = 70;
const STATUS_CODE: u16 = 72;
const CIPHER_SUITES_PAIRWISE: u16 = 73;
const CIPHER_SUITE_GROUP: u16 = 74;
const WPA_VERSIONS: u16 = 75;
const AKM_SUITES: u16 = 76;
const FRAME_MATCH: u16 = 91;
const FEATURE_FLAGS: u16 = 143;
const AUTH_DATA: u16 = 156;
const SPLIT_WIPHY_DUMP: u16 = 174;
const BSS_BSSID: u16 = 1;
const BSS_FREQUENCY: u16 = 2;
const BSS_CAPABILITY: u16 = 5;
const BSS_ELEMENTS: u16 = 6;
const BSS_SIGNAL: u16 = 7;
const BAND_CHANNELS: u16 = 1;
const CHANNEL_FREQUENCY: u16 = 1;
const CHANNEL_DISABLED: u16 = 2;
/// Nothing is to be sent there before an access point is heard.
const CHANNEL_NO_IR: u16 = 3;
const CHANNEL_RADAR: u16 = 5;

/// The bit of the capabilities that says that no frame goes in the clear.
const PRIVACY: u16 = 1 << 4;

/// What we join with, as `Way::elements` tells the access point: WPA2 or later, AES-CCMP, and a
/// password as WPA2 or WPA3 has it. With WPA3 orders are proven, those to all by AES-CMAC.
const RSN: u32 = 2;
const CCMP: u32 = 0x000f_ac04;
const PSK: u32 = 0x000f_ac02;
const SAE: u32 = 0x000f_ac08;
const CMAC: u32 = 0x000f_ac06;
const PROTECTED: u32 = 1;
/// The kind of authentication that is WPA3's exchange, and the feature of a radio that does it.
const SAE_EXCHANGE: u32 = 4;
const FEATURE_SAE: u32 = 1 << 5;
/// The flag of a station whose data goes through.
const AUTHORIZED: u32 = 1 << 1;

/// How the question whether the other still knows us begins (an SA Query), and its answer. A number
/// follows that is the same in both.
const QUESTION: [u8; 2] = [8, 0];
const ANSWER: [u8; 2] = [8, 1];
/// The kind of frame that they are, first in its header: an action.
const ACTION: [u8; 2] = [0xd0, 0];
/// How long the header is.
const HEADER: usize = 24;

/// An access point as a scan heard it, as far as the kernel tells.
#[derive(Clone)]
pub struct AccessPoint {
    pub address: Address,
    /// In MHz.
    pub frequency: u32,
    /// In hundredths of a dBm.
    pub signal: i32,
    /// What it says of itself, not looked at.
    pub entry: Entry,
}

impl AccessPoint {
    /// What the kernel tells it from others by: its address and its frequency. Anyone can send with the address
    /// of another on another channel.
    pub fn key(&self) -> (Address, u32) {
        (self.address, self.frequency)
    }
}

/// A wireless interface.
#[derive(Clone)]
pub struct Nl80211 {
    index: u32,
    /// Its numbers, which the kernel gives out as it boots: its own, and those of the groups that
    /// are told of scans and of connections.
    family: u16,
    scans: u32,
    connections: u32,
}

impl Nl80211 {
    /// The interface `index`.
    pub async fn of(index: u32) -> io::Result<Self> {
        let answers = request(Some(GENERIC), CONTROL, 0, message(GET_FAMILY, &attr(FAMILY_NAME, b"nl80211\0"))).await?;
        let numbers = answers.first().and_then(|answer| {
            let answer = answer.get(4..)?;
            let family = u16::from_ne_bytes(*find(answer, FAMILY_ID)?.first_chunk()?);
            let groups = find(answer, FAMILY_GROUPS)?;
            let group = |name: &[u8]| {
                let (_, group) = attrs(groups).find(|(_, group)| find(group, GROUP_NAME) == Some(name))?;
                Some(u32::from_ne_bytes(*find(group, GROUP_ID)?.first_chunk()?))
            };
            Some(Self { index, family, scans: group(b"scan\0")?, connections: group(b"mlme\0")? })
        });
        numbers.ok_or_else(|| io::Error::other("the kernel's nl80211 lacks its groups"))
    }

    /// Sends a command about the interface.
    async fn ask(&self, command: u8, flags: u16, attrs: &[Vec<u8>]) -> io::Result<Vec<Vec<u8>>> {
        let body = [attr(IFINDEX, &self.index.to_ne_bytes()), attrs.concat()].concat();
        request(Some(GENERIC), self.family, flags, message(command, &body)).await
    }

    /// Has the interface listen on every channel that the rules leave open, and waits until
    /// it has. Without a network's name in the request, it sends nothing.
    pub async fn listen(&self) -> io::Result<()> {
        self.scan(&[]).await
    }

    /// The channels, by their frequencies in MHz, on which the rules let the radio ask for a network as they
    /// are now: without a known country the kernel lets it send on many only once an access point was heard there.
    pub async fn open_channels(&self) -> io::Result<BTreeSet<u32>> {
        Ok(open_channels(&self.ask(GET_WIPHY, DUMP, &[attr(SPLIT_WIPHY_DUMP, &[])]).await?))
    }

    /// Has the interface ask aloud for the network `name` on the channels of these `frequencies`, in
    /// MHz, and waits until it has. They are to be [`Self::open_channels`], as not every driver sees to that.
    pub async fn ask_for(&self, name: &Name, frequencies: &BTreeSet<u32>) -> io::Result<()> {
        let frequencies = frequencies.iter().zip(1..).flat_map(|(frequency, at)| attr(at, &frequency.to_ne_bytes()));
        let frequencies = attr(SCAN_FREQUENCIES, &frequencies.collect::<Vec<_>>());
        self.scan(&[attr(SCAN_SSIDS, &attr(1, name.as_ref())), frequencies]).await
    }

    async fn scan(&self, how: &[Vec<u8>]) -> io::Result<()> {
        // Before the scan begins, so that its end is not missed.
        let events = AsyncFd::with_interest(link::listen(Some(GENERIC), self.scans)?, Interest::READABLE)?;
        self.ask(TRIGGER_SCAN, 0, how).await?;
        let ended = async {
            let mut buf = vec![0; 64 << 10];
            loop {
                let (ends, lost) = recv(&events, &mut buf, |event| scan_end(event, self.index)).await?;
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

    /// The access points that the kernel knows of.
    pub async fn access_points(&self) -> io::Result<Vec<AccessPoint>> {
        let wpa3 = self.has_wpa3().await?;
        Ok(self.ask(GET_SCAN, DUMP, &[]).await?.iter().filter_map(|answer| access_point(answer, wpa3)).collect())
    }

    /// Whether the radio can join by WPA3 as we do.
    pub async fn has_wpa3(&self) -> io::Result<bool> {
        Ok(has_wpa3(&self.ask(GET_WIPHY, DUMP, &[attr(SPLIT_WIPHY_DUMP, &[])]).await?))
    }

    /// What happens to the interface's connection from now on.
    pub fn changes(&self) -> io::Result<Changes> {
        let socket = AsyncFd::with_interest(link::listen(Some(GENERIC), self.connections)?, Interest::READABLE)?;
        Ok(Changes { socket, index: self.index, heard: VecDeque::new() })
    }

    /// Sends the access point `to` of the network `name` a message of WPA3's exchange. What that
    /// answers is one of the [`Changes`].
    pub async fn exchange(&self, name: &Name, to: &AccessPoint, message: &[u8]) -> io::Result<()> {
        let attrs = [attr(AUTH_TYPE, &SAE_EXCHANGE.to_ne_bytes()), attr(AUTH_DATA, message)];
        self.ask(AUTHENTICATE, 0, &[&target(name, to)[..], &attrs].concat()).await.map(drop)
    }

    /// Starts to connect to an access point of the network `name`: with WPA3 after its exchange.
    /// How that went is one of the [`Changes`]. Then only the frames of the handshake go through,
    /// until [`Self::open`].
    pub async fn connect(&self, name: &Name, to: &AccessPoint, way: Way) -> io::Result<()> {
        let (command, proof, protected) = match way {
            Way::Wpa2 => (CONNECT, PSK, vec![]),
            Way::Wpa3 => (ASSOCIATE, SAE, attr(USE_MFP, &PROTECTED.to_ne_bytes())),
        };
        let attrs = [
            attr(IE, way.elements()),
            attr(PRIVATE, &[]),
            attr(CONTROL_PORT, &[]),
            attr(WPA_VERSIONS, &RSN.to_ne_bytes()),
            attr(CIPHER_SUITES_PAIRWISE, &CCMP.to_ne_bytes()),
            attr(CIPHER_SUITE_GROUP, &CCMP.to_ne_bytes()),
            attr(AKM_SUITES, &proof.to_ne_bytes()),
            protected,
        ];
        self.ask(command, 0, &[&target(name, to)[..], &attrs].concat()).await.map(drop)
    }

    /// Installs the key of what goes between us and the access point `to`. Its frames are counted
    /// from 0 then, so it must never be the key that is there already.
    pub async fn set_key(&self, to: &Address, key: &Key) -> io::Result<()> {
        self.new_key(key, CCMP, &[attr(KEY_IDX, &[0]), attr(MAC, to)]).await
    }

    /// Installs the key of what the access point sends to all.
    pub async fn set_group_key(&self, group: &GroupKey) -> io::Result<()> {
        self.new_shared_key(group, CCMP).await
    }

    /// Installs the key that proves the access point's orders to all.
    pub async fn set_orders_key(&self, orders: &GroupKey) -> io::Result<()> {
        self.new_shared_key(orders, CMAC).await
    }

    async fn new_shared_key(&self, shared: &GroupKey, cipher: u32) -> io::Result<()> {
        self.new_key(&shared.key, cipher, &[attr(KEY_IDX, &[shared.index]), attr(KEY_SEQ, &shared.count)]).await
    }

    async fn new_key(&self, key: &Key, cipher: u32, attrs: &[Vec<u8>]) -> io::Result<()> {
        let key = [attr(KEY_DATA, key), attr(KEY_CIPHER, &cipher.to_ne_bytes())];
        self.ask(NEW_KEY, 0, &[&key, attrs].concat()).await.map(drop)
    }

    /// Lets all frames through between us and the access point `to`.
    pub async fn open(&self, to: &Address) -> io::Result<()> {
        // Which flags are meant, and those of them that are set.
        let flags = [AUTHORIZED.to_ne_bytes(); 2].concat();
        self.ask(SET_STATION, 0, &[attr(MAC, to), attr(STA_FLAGS2, &flags)]).await.map(drop)
    }

    /// Whether the access point `to` still knows us, `ours`, which it can prove. The kernel
    /// protects the question, and drops an answer that isn't.
    pub async fn is_known_to(&self, to: &Address, ours: &Address) -> io::Result<bool> {
        // The answer comes to the socket that wants it, until that is closed.
        let socket = AsyncFd::with_interest(link::listen(Some(GENERIC), self.connections)?, Interest::READABLE)?;
        let send = |command, what| {
            let message = message(command, &[attr(IFINDEX, &self.index.to_ne_bytes()), what].concat());
            let message = netlink::message(self.family, REQUEST, &message);
            net::sendto(&socket, &message, SendFlags::empty(), &SocketAddrNetlink::new(0, 0))
        };
        let number = random()?;
        let answered = async {
            let mut buf = vec![0; 16 << 10];
            loop {
                let (answers, _) = recv(&socket, &mut buf, |answer| knows(answer, self.index, to, number)).await?;
                if let Some(answer) = answers.into_iter().next() {
                    return answer.map(|()| true);
                }
            }
        };
        let asked = async {
            send(REGISTER_FRAME, attr(FRAME_MATCH, &ANSWER))?;
            for _ in 0..QUERIES {
                let question = [&ACTION[..], &[0; 2], to, ours, to, &[0; 2], &QUESTION, &number].concat();
                send(SEND_FRAME, attr(FRAME, &question))?;
                sleep(QUERY).await;
            }
            Ok(false)
        };
        tokio::select! {
            known = answered => known,
            known = asked => known,
        }
    }

    /// Ends the interface's connection, or the try with WPA2. The kernel forgets its keys. What there
    /// is of WPA3's exchange before a connection stays until the interface is taken down.
    pub async fn disconnect(&self) -> io::Result<()> {
        self.ask(DISCONNECT, 0, &[]).await.map(drop)
    }
}

/// What happens to a connection.
#[derive(Debug, PartialEq)]
pub enum Change {
    /// The access point answered a message of WPA3's exchange with this frame, not looked at.
    Exchanged(Vec<u8>),
    /// It is there, with this access point.
    Connected(Address),
    /// The access point refused it, for the standard's reason of this number, or did not answer.
    Refused(Option<u16>),
    /// It ended, for the standard's reason of this number if the access point ended it.
    Ended(Option<u16>),
    /// A goodbye came in the access point's name, but without proof: from anyone, or from the
    /// access point itself, if it has forgotten us.
    Unproven,
}

/// Tells of each change of an interface's connection, in their order.
pub struct Changes {
    socket: AsyncFd<OwnedFd>,
    index: u32,
    /// Those not told yet.
    heard: VecDeque<Change>,
}

impl Changes {
    /// The next one. Fails if one was missed. Cancel safe.
    pub async fn next(&mut self) -> io::Result<Change> {
        loop {
            if let Some(change) = self.heard.pop_front() {
                return Ok(change);
            }
            // The longest has the elements that both sides sent.
            let mut buf = vec![0; 16 << 10];
            let (heard, lost) = recv(&self.socket, &mut buf, |event| change(event, self.index)).await?;
            if lost {
                return Err(io::Error::other("what happened to the connection was missed"));
            }
            self.heard.extend(heard);
        }
    }
}

/// Which access point of which network is meant.
fn target(name: &Name, to: &AccessPoint) -> [Vec<u8>; 3] {
    [attr(SSID, name.as_ref()), attr(MAC, &to.address), attr(WIPHY_FREQ, &to.frequency.to_ne_bytes())]
}

/// A message of generic netlink: the command, version 1 and two bytes of nothing, then `attrs`.
fn message(command: u8, attrs: &[u8]) -> Vec<u8> {
    [&[command, 1, 0, 0], attrs].concat()
}

/// The command of an event about the interface `index`, and its attributes.
fn event(event: &[u8], index: u32) -> Option<(u8, &[u8])> {
    let (_, message) = messages(event).next()?;
    let (&[command, ..], rest) = message.split_first_chunk::<4>()?;
    find(rest, IFINDEX).is_some_and(|of| of == index.to_ne_bytes()).then_some((command, rest))
}

/// What the first attribute of `kind` holds.
fn find(bytes: &[u8], kind: u16) -> Option<&[u8]> {
    attrs(bytes).find_map(|(k, body)| (k == kind).then_some(body))
}

/// Whether the event tells of the end of a scan, and if so whether it was whole.
fn scan_end(bytes: &[u8], index: u32) -> Option<bool> {
    match event(bytes, index)?.0 {
        NEW_SCAN_RESULTS => Some(true),
        SCAN_ABORTED => Some(false),
        _ => None,
    }
}

/// What the event says of the connection.
fn change(bytes: &[u8], index: u32) -> Option<Change> {
    let (command, attrs) = event(bytes, index)?;
    let number = |kind| Some(u16::from_ne_bytes(*find(attrs, kind)?.first_chunk()?));
    Some(match command {
        AUTHENTICATE | ASSOCIATE | CONNECT if find(attrs, TIMED_OUT).is_some() => Change::Refused(None),
        AUTHENTICATE => Change::Exchanged(find(attrs, FRAME)?.to_vec()),
        CONNECT => match number(STATUS_CODE)? {
            0 => Change::Connected(*find(attrs, MAC)?.first_chunk()?),
            status => Change::Refused(Some(status)),
        },
        DISCONNECT => Change::Ended(find(attrs, BY_ACCESS_POINT).and_then(|_| number(REASON_CODE))),
        // To another access point, by the driver: the keys are not that one's.
        ROAM => Change::Ended(None),
        UNPROT_DEAUTHENTICATE | UNPROT_DISASSOCIATE => Change::Unproven,
        _ => return None,
    })
}

/// Whether the message is the answer of the access point `of` to the question with this
/// `number`; or else why the kernel refuses to ask.
fn knows(bytes: &[u8], index: u32, of: &Address, number: [u8; 2]) -> Option<io::Result<()>> {
    let (kind, body) = messages(bytes).next()?;
    if kind == ERROR {
        let error = i32::from_ne_bytes(*body.first_chunk()?);
        return (error != 0).then(|| Err(io::Error::from_raw_os_error(-error)));
    }
    let (command, attrs) = event(bytes, index)?;
    let (header, body) = find(attrs, FRAME)?.split_at_checked(HEADER)?;
    let answers = command == SEND_FRAME && header.get(10..16) == Some(of) && body.starts_with(&[ANSWER, number].concat());
    answers.then_some(Ok(()))
}

/// The frequencies of the channels where a radio may ask, by the answers to `GET_WIPHY`. Not where there may be
/// radar, though the kernel doesn't always say that it is only to listen there.
fn open_channels(answers: &[Vec<u8>]) -> BTreeSet<u32> {
    let bands = answers.iter().filter_map(|answer| find(answer.get(4..)?, WIPHY_BANDS)).flat_map(attrs);
    let channels = bands.filter_map(|(_, band)| find(band, BAND_CHANNELS)).flat_map(attrs);
    let open = channels.filter(|(_, channel)| {
        [CHANNEL_DISABLED, CHANNEL_NO_IR, CHANNEL_RADAR].iter().all(|closed| find(channel, *closed).is_none())
    });
    open.filter_map(|(_, channel)| Some(u32::from_ne_bytes(*find(channel, CHANNEL_FREQUENCY)?.first_chunk()?))).collect()
}

/// Whether a radio, by the answers to `GET_WIPHY`, can join by WPA3 as we do. It must do the exchange,
/// and leave it to us: a driver without `AUTHENTICATE` starts it itself, and asks for the messages.
/// And it must take the key that proves the orders to all, which some can't.
fn has_wpa3(answers: &[Vec<u8>]) -> bool {
    let find = |kind| answers.iter().find_map(|answer| find(answer.get(4..)?, kind));
    let features = find(FEATURE_FLAGS).and_then(|flags| flags.first_chunk()).map_or(0, |flags| u32::from_ne_bytes(*flags));
    let authenticate = u32::from(AUTHENTICATE).to_ne_bytes();
    let left = find(SUPPORTED_COMMANDS).is_some_and(|all| attrs(all).any(|(_, command)| command == authenticate));
    let proves = find(CIPHER_SUITES).is_some_and(|all| all.chunks(4).any(|cipher| cipher == CMAC.to_ne_bytes()));
    left && proves && features & FEATURE_SAE != 0
}

/// The access point that a message of the answer to `GET_SCAN` tells of, to a radio that can do
/// `wpa3` or not. Its elements are not looked at.
fn access_point(message: &[u8], wpa3: bool) -> Option<AccessPoint> {
    let bss = find(message.get(4..)?, BSS)?;
    Some(AccessPoint {
        address: *find(bss, BSS_BSSID)?.first_chunk()?,
        frequency: u32::from_ne_bytes(*find(bss, BSS_FREQUENCY)?.first_chunk()?),
        signal: find(bss, BSS_SIGNAL).and_then(|signal| signal.first_chunk()).map_or(i32::MIN, |s| i32::from_ne_bytes(*s)),
        entry: Entry {
            private: u16::from_ne_bytes(*find(bss, BSS_CAPABILITY)?.first_chunk()?) & PRIVACY != 0,
            wpa3,
            elements: find(bss, BSS_ELEMENTS)?.to_vec(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_access_point_is_taken_from_the_kernels_message() {
        let bss = [
            attr(BSS_BSSID, &[2, 0, 0, 0, 0, 2]),
            attr(BSS_FREQUENCY, &2437u32.to_ne_bytes()),
            attr(BSS_CAPABILITY, &0x0411u16.to_ne_bytes()),
            attr(BSS_ELEMENTS, b"\0\x03one"),
            attr(BSS_SIGNAL, &(-4200i32).to_ne_bytes()),
        ];
        let heard = access_point(&message(NEW_SCAN_RESULTS, &attr(BSS, &bss.concat())), true).unwrap();
        assert_eq!((heard.address, heard.frequency, heard.signal), ([2, 0, 0, 0, 0, 2], 2437, -4200));
        assert_eq!((heard.entry.private, heard.entry.wpa3, &heard.entry.elements[..]), (true, true, &b"\0\x03one"[..]));
        assert!(access_point(&message(NEW_SCAN_RESULTS, &[]), true).is_none());
    }

    /// Each channel is in a part of its own of the kernel's answer.
    #[test]
    fn only_open_channels_are_asked_on() {
        let channel = |frequency: u32, closed: &[u16]| {
            let closed = closed.iter().flat_map(|closed| attr(*closed, &[]));
            let channel = [attr(CHANNEL_FREQUENCY, &frequency.to_ne_bytes()), closed.collect()].concat();
            message(3, &attr(WIPHY_BANDS, &attr(1, &attr(BAND_CHANNELS, &attr(0, &channel)))))
        };
        let answers = [
            message(3, &attr(FEATURE_FLAGS, &[0; 4])),
            channel(2437, &[]),
            channel(2472, &[CHANNEL_NO_IR]),
            channel(2484, &[CHANNEL_DISABLED]),
            channel(5180, &[]),
            channel(5500, &[CHANNEL_RADAR]),
        ];
        assert_eq!(open_channels(&answers), [2437, 5180].into());
    }

    /// The kernel's answer is in several parts.
    #[test]
    fn a_radio_has_wpa3_if_its_driver_leaves_that_to_us() {
        let answers = |features: u32, commands: &[u8], ciphers: [u32; 2]| {
            let command = |(at, &command): (usize, &u8)| attr(at as u16 + 1, &u32::from(command).to_ne_bytes());
            let commands = commands.iter().enumerate().map(command).collect::<Vec<_>>().concat();
            let ciphers = attr(CIPHER_SUITES, &ciphers.map(u32::to_ne_bytes).concat());
            [vec![], ciphers, attr(SUPPORTED_COMMANDS, &commands), attr(FEATURE_FLAGS, &features.to_ne_bytes())]
                .map(|part| message(3, &part))
        };
        assert!(has_wpa3(&answers(FEATURE_SAE | 1, &[NEW_KEY, AUTHENTICATE, ASSOCIATE], [CCMP, CMAC])));
        assert!(!has_wpa3(&answers(!FEATURE_SAE, &[AUTHENTICATE], [CCMP, CMAC])));
        assert!(!has_wpa3(&answers(FEATURE_SAE, &[CONNECT], [CCMP, CMAC])));
        // It can't take the key that proves the orders to all.
        assert!(!has_wpa3(&answers(FEATURE_SAE, &[AUTHENTICATE], [CCMP, CCMP])));
        assert!(!has_wpa3(&[]));
    }

    /// An event of the kernel about the interface `index`.
    fn event(command: u8, index: u32, attrs: &[Vec<u8>]) -> Vec<u8> {
        let body = message(command, &[attr(IFINDEX, &index.to_ne_bytes()), attrs.concat()].concat());
        [&(16 + body.len() as u32).to_ne_bytes()[..], &[0; 12], &body].concat()
    }

    #[test]
    fn only_the_end_of_our_own_scan_counts() {
        assert_eq!(scan_end(&event(NEW_SCAN_RESULTS, 3, &[]), 3), Some(true));
        assert_eq!(scan_end(&event(SCAN_ABORTED, 3, &[]), 3), Some(false));
        assert_eq!(scan_end(&event(NEW_SCAN_RESULTS, 4, &[]), 3), None);
        assert_eq!(scan_end(&event(TRIGGER_SCAN, 3, &[]), 3), None);
        assert_eq!(scan_end(&event(TRIGGER_SCAN, 3, &[])[..18], 3), None);
    }

    #[test]
    fn a_change_of_our_own_connection_is_read() {
        let (address, number) = (attr(MAC, &[2, 0, 0, 0, 0, 2]), |kind, n: u16| attr(kind, &n.to_ne_bytes()));
        let of_ours = |command, attrs: &[Vec<u8>]| change(&event(command, 3, attrs), 3);
        let connected = [address.clone(), number(STATUS_CODE, 0)];
        assert_eq!(of_ours(CONNECT, &connected), Some(Change::Connected([2, 0, 0, 0, 0, 2])));
        assert_eq!(change(&event(CONNECT, 4, &connected), 3), None);
        assert_eq!(of_ours(CONNECT, &[number(STATUS_CODE, 17)]), Some(Change::Refused(Some(17))));
        assert_eq!(of_ours(CONNECT, &[number(STATUS_CODE, 1), attr(TIMED_OUT, &[])]), Some(Change::Refused(None)));
        let by_it = [number(REASON_CODE, 15), attr(BY_ACCESS_POINT, &[])];
        assert_eq!(of_ours(DISCONNECT, &by_it), Some(Change::Ended(Some(15))));
        // The kernel gave up, as it hears nothing any more.
        assert_eq!(of_ours(DISCONNECT, &by_it[..1]), Some(Change::Ended(None)));
        assert_eq!(of_ours(ROAM, &[address]), Some(Change::Ended(None)));
        assert_eq!(of_ours(AUTHENTICATE, &[attr(FRAME, b"a frame")]), Some(Change::Exchanged(b"a frame".to_vec())));
        for command in [AUTHENTICATE, ASSOCIATE] {
            assert_eq!(of_ours(command, &[attr(TIMED_OUT, &[])]), Some(Change::Refused(None)));
        }
        // `CONNECT` tells how it went.
        assert_eq!(of_ours(ASSOCIATE, &[attr(FRAME, b"a frame")]), None);
        assert_eq!(of_ours(UNPROT_DEAUTHENTICATE, &[attr(FRAME, b"a frame")]), Some(Change::Unproven));
        assert_eq!(of_ours(NEW_SCAN_RESULTS, &[]), None);
    }

    #[test]
    fn only_the_access_point_s_own_answer_shows_that_it_knows_us() {
        let theirs = [2, 0, 0, 0, 0, 2];
        let answer = |from: Address, body: [u8; 4]| {
            let frame = [&ACTION[..], &[0; 2], &[2, 0, 0, 0, 0, 1], &from, &from, &[0; 2], &body].concat();
            event(SEND_FRAME, 3, &[attr(FRAME, &frame)])
        };
        let knows = |message: &[u8]| knows(message, 3, &theirs, [7, 9]);
        assert!(knows(&answer(theirs, [8, 1, 7, 9])).unwrap().is_ok());
        // Another's, that to another question, and a question.
        assert!(knows(&answer([2, 0, 0, 0, 0, 3], [8, 1, 7, 9])).is_none());
        assert!(knows(&answer(theirs, [8, 1, 7, 8])).is_none());
        assert!(knows(&answer(theirs, [8, 0, 7, 9])).is_none());
        assert!(knows(&event(SEND_FRAME, 3, &[attr(FRAME, &[0; 23])])).is_none());
        let refusal = |error: i32| netlink::message(ERROR, 0, &error.to_ne_bytes());
        assert!(knows(&refusal(0)).is_none());
        assert_eq!(knows(&refusal(-107)).unwrap().unwrap_err().raw_os_error(), Some(107));
    }
}
