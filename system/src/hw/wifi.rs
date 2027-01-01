//! Wi-Fi: listens for the networks that we know, on each wireless interface, and joins one.
//! What access points send, anyone in reach can make up, so a process without rights reads it
//! (`wifi/`): one for each look, and one for each connection.
//!
//! A look listens: that sends nothing, so it is allowed on every channel that the rules
//! for the radio leave open, and tells nobody that we are there. One is made only for a
//! network that we know, or as an app asks what there is. Only for a known network that hides
//! its name does it ask too, if it heard one that does: that tells all in reach the name.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    future::pending,
    io::{self, ErrorKind},
    os::fd::{AsFd, AsRawFd},
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

use conduits::{
    Conduit, Message,
    tokio::{recv, send},
};
use qdos::{
    Reply,
    network::InterfaceInfo,
    wifi::{Event, Failure, Network as Listed, Password, Request},
};
use rustix::thread::UnshareFlags;
use tokio::{
    io::unix::AsyncFd,
    sync::{Mutex, mpsc, oneshot, watch},
    task::{AbortHandle, spawn_blocking},
    time::{Instant, sleep, timeout},
};
use tracing::{debug, info, warn};
use wifi::{Answer, ELEMENTS_MAX, Name, Network, SYSTEM_FD, Security, SystemEnd};
use wpa2::Address;

use self::{
    join::{Ended, Entrance, is_of_password, is_silent, join},
    nl80211::{AccessPoint, Nl80211},
};
use super::{
    confined_cgroup, link,
    secrets::{Secret, Secrets},
};
use crate::{
    app::{AboutWifi, Writing},
    bus::Bus,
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
/// A byte of marks is kept before a password if any is set. No password begins with one so low.
const HIDDEN: u8 = 1;
/// The mark of a network that was joined by WPA3.
const WPA3: u8 = 2;

/// How long the entries of a scan may take to be read, all together.
const READ: Duration = Duration::from_secs(5);
/// How many entries of a scan are read, the strongest: the kernel keeps up to 1000.
const ENTRIES_MAX: usize = 512;

/// How many access points of each network that we know are tried after one look: anyone can take the
/// name, and each takes up to 30 s to fail. No less than there are bands.
const TRIES: usize = 3;

/// After a connection at least this long, the waits between looks start over. A shorter one counts as
/// a failure, and the next access point is tried: an access point may let us in only to send us away.
const SETTLED: Duration = Duration::from_secs(10);

/// The most networks that are listed, besides those that we know.
const LISTED: usize = 64;

/// The wireless interfaces, each with the task that keeps it in a network we know.
pub struct Wifi {
    bus: Bus,
    /// Held for writing in a sleep, in which no network is looked for.
    writing: Writing,
    /// Whether `/qdos` is there, with what we know.
    mounted: watch::Sender<bool>,
    attended: BTreeMap<String, Attended>,
}

struct Attended {
    task: AbortHandle,
    asked: mpsc::Sender<AboutWifi>,
}

impl Wifi {
    /// None if the image lacks the program that reads what is heard.
    pub fn new(bus: Bus, writing: Writing) -> Option<Self> {
        Path::new(PROGRAM).exists().then(|| {
            let (mounted, attended) = (watch::Sender::default(), BTreeMap::new());
            Self { bus, writing, mounted, attended }
        })
    }

    /// Learns that `/qdos` is there.
    pub fn root_mounted(&self) {
        self.mounted.send_replace(true);
    }

    pub fn added(&mut self, info: &InterfaceInfo) {
        let (tell, asked) = mpsc::channel(4);
        let (bus, writing) = (self.bus.clone(), self.writing.clone());
        let (info, mounted) = (info.clone(), self.mounted.subscribe());
        let name = info.name.clone();
        let attendant = Attendant { bus, writing, info, mounted, asked, radio: Radio::default() };
        let task = tokio::spawn(attendant.attend()).abort_handle();
        self.attended.insert(name, Attended { task, asked: tell });
    }

    pub fn removed(&mut self, name: &str) {
        if let Some(attended) = self.attended.remove(name) {
            attended.task.abort();
        }
    }

    /// Does what an app asks, with the first interface if there are several. But each forgets a
    /// network, as each may be in it.
    pub fn ask(&self, AboutWifi { request, answer }: AboutWifi) {
        let Some(first) = self.attended.values().next() else {
            let _ = answer.send(Reply::Wifi(Failure::NoRadio));
            return;
        };
        // If there is no room the answer is dropped, which refuses it.
        if !matches!(request, Request::Forget(_)) {
            let _ = first.asked.try_send(AboutWifi { request, answer });
            return;
        }
        let ask = |attended: &Attended| {
            let (answer, answered) = oneshot::channel();
            let _ = attended.asked.try_send(AboutWifi { request: request.clone(), answer });
            answered
        };
        let answers: Vec<_> = self.attended.values().map(ask).collect();
        tokio::spawn(async move {
            let mut all = Reply::Ok;
            for answered in answers {
                let reply = answered.await.unwrap_or(Reply::Refused);
                if matches!(all, Reply::Ok) {
                    all = reply;
                }
            }
            let _ = answer.send(all);
        });
    }
}

/// What the tasks of an interface share.
#[derive(Clone, Default)]
struct Radio {
    /// Held while the radio listens, or lets itself in: it can't do both at once.
    air: Arc<Mutex<()>>,
    /// The network that we are in.
    joined: watch::Sender<Option<Network>>,
}

/// Keeps an interface in a network that we know.
struct Attendant {
    bus: Bus,
    writing: Writing,
    info: InterfaceInfo,
    mounted: watch::Receiver<bool>,
    asked: mpsc::Receiver<AboutWifi>,
    radio: Radio,
}

/// That the `radio` of an interface is in a network, for as long as this is there: told to the app that chooses the
/// networks.
struct InNetwork<'a> {
    bus: &'a Bus,
    interface: &'a str,
    radio: &'a Radio,
}

impl<'a> InNetwork<'a> {
    fn new(bus: &'a Bus, interface: &'a str, radio: &'a Radio, network: &Network) -> Self {
        radio.joined.send_replace(Some(network.clone()));
        let joined = Event::Joined { interface: interface.into(), name: network.name.clone() };
        bus.lock().retain(joined_key(interface), joined);
        Self { bus, interface, radio }
    }
}

impl Drop for InNetwork<'_> {
    fn drop(&mut self) {
        self.radio.joined.send_replace(None);
        self.bus.lock().forget(&joined_key(self.interface), Event::Left { interface: self.interface.into() });
    }
}

/// Where the bus retains that `interface` is in a network.
fn joined_key(interface: &str) -> String {
    format!("wifi/{interface}/joined")
}

/// Has the kernel drop the radio `device` in a deep sleep, if it is on USB, and find it anew after that. It has lost its
/// firmware by then, but the kernel would first try to bring it back as it was, while all else waits: 0.7 s on the A7Z.
fn goes_in_a_sleep(device: &Path) -> io::Result<()> {
    let device = fs::canonicalize(device)?;
    let stays = device.ancestors().map(|of| of.join("power/persist")).find(|stays| stays.exists());
    stays.map_or(Ok(()), |stays| fs::write(stays, "0"))
}

/// A network that the user chose.
struct Choice {
    name: Name,
    /// None if it is kept.
    password: Option<Password>,
    /// It hides its name.
    hidden: bool,
    answer: oneshot::Sender<Reply>,
    /// Why the first look had nothing to try, if so. A look easily misses an access point that is there.
    missed: Option<Failure>,
    /// Why each access point that was tried didn't let us in, by its key.
    tried: Vec<((Address, u32), io::Error)>,
}

/// What requests have a connection end for.
#[derive(Default)]
struct Next {
    /// Its network is forgotten: these are answered once we are out of it.
    forgotten: Vec<oneshot::Sender<Reply>>,
    join: Option<Choice>,
}

impl Next {
    fn is_some(&self) -> bool {
        self.join.is_some() || !self.forgotten.is_empty()
    }

    /// The password of `name` is deleted, while we are in the network `current` or try to.
    fn forget(&mut self, name: &Name, current: Option<&Name>, answer: oneshot::Sender<Reply>) {
        // It would be kept again.
        self.join.take_if(|choice| choice.name == *name);
        if current == Some(name) {
            self.forgotten.push(answer);
        } else {
            let _ = answer.send(Reply::Ok);
        }
    }
}

impl Attendant {
    /// Looks for a network that is known, or was chosen, and joins it, again and again: after a look
    /// without one, and after a connection that ended, it waits, up to 32 s. While there is none it
    /// waits until there is. If what is known can't be read, it reads that anew after such a wait, but if it is
    /// damaged only once a network is chosen. For one that was chosen the next look follows at once, if the first had
    /// nothing to try, or some that didn't answer.
    async fn attend(mut self) {
        let (mut backoff, mut told, mut listens_for) = (Backoff::default(), None, 0);
        let mut choice = None;
        let mut failed = Failed::new();
        let interface = &self.info.name;
        if let Err(e) = goes_in_a_sleep(&Path::new("/sys/class/net").join(interface).join("device")) {
            warn!("{interface}: its radio may hold up the end of a sleep: {e}");
        }
        loop {
            // Not in a sleep, and let go of at once, as another may begin meanwhile.
            drop(self.writing.read().await);
            let known = match known_or_refused(known().await, &mut choice) {
                Ok(known) => known,
                Err(why) => {
                    let wait = (why != Failure::Damaged).then(|| wait_after(Duration::ZERO, &mut backoff));
                    choice = self.rest(wait).await;
                    continue;
                }
            };
            if known.names.is_empty() && choice.is_none() {
                choice = self.rest(None).await;
                continue;
            }
            let interface = &self.info.name;
            if known.names.len() != listens_for {
                listens_for = known.names.len();
                info!("{interface}: listens for {listens_for} known network(s)");
            }
            let hidden = match &mut choice {
                Some(chosen) => {
                    chosen.hidden |= known.hidden.contains(&chosen.name);
                    chosen.hidden.then(|| chosen.name.clone()).into_iter().collect()
                }
                None => known.hidden,
            };
            let air = self.radio.air.lock().await;
            // A task of its own, which ends its process also if this one is aborted.
            let looked = tokio::spawn(look(interface.clone(), self.info.index, hidden)).await.map_err(io::Error::other).flatten();
            drop(air);
            let looked = looked.map(|mut heard| (leave_out_wpa2(&mut heard, &known.wpa3), heard));
            let mut lasted = Duration::ZERO;
            match (looked, choice.take()) {
                (Ok((only_wpa2, heard)), Some(chosen)) => {
                    let (joinable, other): (Vec<_>, Vec<_>) = heard
                        .into_iter()
                        .filter(|heard| heard.network.name == chosen.name)
                        .partition(|heard| has_password(heard.network.security));
                    if !joinable.is_empty() || !chosen.tried.is_empty() {
                        (lasted, choice) = self.join_one(joinable, Some(chosen), &mut failed).await;
                    } else {
                        let why = match only_wpa2.contains(&chosen.name) {
                            true => Failure::OnlyWpa2,
                            false if other.is_empty() => Failure::NotHeard,
                            false => Failure::Unsupported,
                        };
                        match chosen.missed {
                            Some(_) => chosen.failed(why),
                            None => choice = Some(Choice { missed: Some(why), ..chosen }),
                        }
                    }
                    backoff = Backoff::default();
                }
                (Ok((only_wpa2, heard)), None) => {
                    if !only_wpa2.is_empty() {
                        warn!("{interface}: a known network is not joined: it has only WPA2 here, and had WPA3 before");
                    }
                    let networks = heard.iter().map(|heard| &heard.network).collect::<HashSet<_>>().len();
                    let known: Vec<_> = heard.into_iter().filter(|heard| heard.is_one_of(&known.names)).collect();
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
                    (lasted, choice) = self.join_one(known, None, &mut failed).await;
                }
                (Err(e), chosen) => {
                    warn!("{interface}: no networks heard: {e}");
                    if let Some(chosen) = chosen {
                        // The look before tells more.
                        let why = chosen.verdict().unwrap_or(Failure::NoRadio);
                        chosen.failed(why);
                    }
                }
            }
            if choice.is_none() {
                choice = self.rest(Some(wait_after(lasted, &mut backoff))).await;
            }
        }
    }

    /// Joins the first of the networks, those of `choice` if there is one, that keeps us for
    /// `SETTLED`. Returns once we are out of it, or a request ended any, with how long we were in it and
    /// what the user chose instead. The time is zero if all were shorter and ended by themselves. If some
    /// didn't answer, the `choice` itself is returned, once: after another look those alone are tried again.
    async fn join_one(
        &mut self,
        mut heard: Vec<Heard>,
        mut choice: Option<Choice>,
        failed: &mut Failed,
    ) -> (Duration, Option<Choice>) {
        failed.retain(|key, _| heard.iter().any(|heard| heard.access_point.key() == *key));
        let before = choice.as_ref().filter(|choice| !choice.tried.is_empty());
        if let Some(choice) = before {
            heard.retain(|heard| choice.was_silent(heard.access_point.key()));
        }
        let tried_before = before.is_some();
        in_order(&mut heard, failed);
        let mut once_wpa3 = None;
        for Heard { network, wpa2_too, access_point } in heard {
            if network.security == Security::Wpa2 && once_wpa3.as_ref() == Some(&network.name) {
                continue;
            }
            let (mut lasted, mut again) = (Duration::ZERO, false);
            let next = loop {
                let (Ended { after, why }, next) = self.join(&network, &access_point, &mut choice).await;
                if after.is_zero() {
                    let too = if wpa2_too { "; it has WPA2 too, which isn't tried" } else { "" };
                    warn!("{}: a known network is not joined: {why}{too}", self.info.name);
                    if let Some(choice) = &mut choice {
                        choice.failed_at(access_point.key(), why);
                    }
                    break next;
                }
                warn!("{}: out of the network after {} s: {why}", self.info.name, after.as_secs());
                lasted = lasted.max(after);
                if network.security == Security::Wpa3 {
                    once_wpa3 = Some(network.name.clone());
                }
                // At the same access point, without a look: if that lets us in soon, the interface
                // still has its addresses. But one that ends us each time is not to keep us from the
                // others.
                if next.is_some() || again && after < STABLE {
                    break next;
                }
                again = true;
            };
            // Before any other network, so that no address of this one is left. Not while a list is
            // made, which that would cut short.
            let air = self.radio.air.lock().await;
            if let Err(e) = link::set_down(self.info.index).await {
                warn!("{}: not taken down after the connection: {e}", self.info.name);
            }
            drop(air);
            let ends = next.is_some();
            for answer in next.forgotten {
                let _ = answer.send(Reply::Ok);
            }
            if lasted >= SETTLED {
                failed.remove(&access_point.key());
            }
            if ends || lasted >= SETTLED {
                return (lasted, next.join);
            }
            failed.insert(access_point.key(), Instant::now());
        }
        let Some(choice) = choice else { return (Duration::ZERO, None) };
        // They may only have been slow, and nothing tries later what the user chose. The kernel forgets one that
        // doesn't answer, so it has to be heard anew.
        if !tried_before && choice.tried.iter().any(|(_, why)| is_silent(why)) {
            return (Duration::ZERO, Some(choice));
        }
        let why = choice.verdict().unwrap_or(Failure::NoAnswer);
        choice.failed(why);
        (Duration::ZERO, None)
    }

    /// One connection, until it ends or a request ends it. Answers `choice` once we are in.
    async fn join(&mut self, network: &Network, to: &AccessPoint, choice: &mut Option<Choice>) -> (Ended, Next) {
        let (told, mut entered) = mpsc::channel(1);
        let (leave, left) = oneshot::channel();
        let mut leave = Some(leave);
        let password = choice.as_ref().and_then(|choice| choice.password.clone());
        let entrance = Entrance { told, air: self.radio.air.clone().lock_owned().await };
        // A task of its own, as above.
        let mut joined = tokio::spawn(join(self.info.clone(), network.clone(), password, to.clone(), entrance, left));
        let mut next = Next::default();
        // Gone with this too, as the interface is.
        let mut in_network = None;
        let ended = loop {
            tokio::select! {
                // First that we got in, then that we are out.
                biased;
                Some(()) = entered.recv() => {
                    // Before we say that we are in, so that a stop right after that loses nothing. The task above
                    // goes on with the connection meanwhile.
                    let answer = keep(network, choice.take()).await;
                    info!("{}: joined a known network", self.info.name);
                    in_network = Some(InNetwork::new(&self.bus, &self.info.name, &self.radio, network));
                    // After that, as it may say of the network that its password is not kept. An app may still
                    // hear the two in the other order.
                    if let Some((answer, reply)) = answer {
                        let _ = answer.send(reply);
                    }
                }
                ended = &mut joined => break ended,
                Some(asked) = self.asked.recv() => {
                    self.handle(asked, Some(&network.name), &mut next).await;
                    if next.is_some() {
                        // Not kept either, should we get in at this moment.
                        *choice = None;
                        leave = None;
                    }
                }
            }
        };
        drop((leave, in_network));
        (ended.unwrap_or_else(|e| Ended { after: Duration::ZERO, why: io::Error::other(e) }), next)
    }

    /// Does what is asked for `wait`, or until `/qdos` is there. Returns earlier if a network is
    /// chosen, with that.
    async fn rest(&mut self, wait: Option<Duration>) -> Option<Choice> {
        let over = async {
            match wait {
                Some(wait) => sleep(wait).await,
                None => pending().await,
            }
        };
        tokio::pin!(over);
        loop {
            tokio::select! {
                () = &mut over => return None,
                Ok(()) = self.mounted.changed() => return None,
                Some(asked) = self.asked.recv() => {
                    let mut next = Next::default();
                    self.handle(asked, None, &mut next).await;
                    if next.join.is_some() {
                        return next.join;
                    }
                }
            }
        }
    }

    /// Does what an app asks, while we are in the network `current` or try to. `next` becomes what
    /// that is to end for.
    async fn handle(&self, AboutWifi { request, answer }: AboutWifi, current: Option<&Name>, next: &mut Next) {
        match request {
            Request::List => _ = tokio::spawn(list(self.info.clone(), self.radio.clone(), answer)),
            Request::Join { name, password, hidden } => {
                let choice = Choice { name, password, hidden, answer, missed: None, tried: Vec::new() };
                // Before we leave the network that we are in.
                match known().await {
                    Err(e) => choice.failed(failure(&e)),
                    Ok(known) if choice.password.is_none() && !known.names.contains(&choice.name) => {
                        choice.failed(Failure::NoPassword);
                    }
                    Ok(_) => next.join = Some(choice),
                }
            }
            Request::Forget(name) => {
                let forgotten = name.clone();
                match secrets(move |secrets| secrets.remove(forgotten.as_ref())).await {
                    Ok(()) => next.forget(&name, current, answer),
                    failed => _ = answer.send(reply(failed)),
                }
            }
            Request::StartOver => _ = answer.send(reply(secrets(Secrets::start_over).await)),
        }
    }
}

impl Choice {
    /// The access point of this `key` was tried, perhaps not for the first time.
    fn failed_at(&mut self, key: (Address, u32), why: io::Error) {
        match self.tried.iter_mut().find(|(tried, _)| *tried == key) {
            Some((_, before)) => *before = why,
            None => self.tried.push((key, why)),
        }
    }

    /// What to tell the user of those that were tried, or of a look that had nothing to try.
    fn verdict(&self) -> Option<Failure> {
        match self.tried.is_empty() {
            true => self.missed,
            false => Some(likeliest(self.tried.iter().map(|(_, why)| why))),
        }
    }

    fn was_silent(&self, key: (Address, u32)) -> bool {
        self.tried.iter().any(|(tried, why)| *tried == key && is_silent(why))
    }

    fn failed(self, why: Failure) {
        let _ = self.answer.send(Reply::Wifi(why));
    }
}

/// We are in the `network`, that of `choice` if there is one: the password was right, and is kept, with
/// what the next try has to know. Returns what to answer the `choice`.
async fn keep(network: &Network, choice: Option<Choice>) -> Option<(oneshot::Sender<Reply>, Reply)> {
    let Network { name, security } = network.clone();
    let (password, hidden, answer) = match choice {
        Some(Choice { password, hidden, answer, .. }) => (password, hidden, Some(answer)),
        None => (None, false, None),
    };
    let make = move |kept: Option<&Secret>| to_keep(kept, password.as_ref(), hidden, security);
    let kept = secrets(move |secrets| secrets.set(name.as_ref(), make)).await;
    if let (None, Err(e)) = (&answer, &kept) {
        warn!("That a network was joined by WPA3 is not kept: {e}");
        return None;
    }
    Some((answer?, reply(kept)))
}

/// The networks whose password we have.
#[derive(Default)]
struct Known {
    names: Vec<Name>,
    /// Those of them that hide it.
    hidden: Vec<Name>,
    /// Those of them that were joined by WPA3.
    wpa3: Vec<Name>,
}

async fn known() -> io::Result<Known> {
    let mut known = Known::default();
    for (name, secret) in secrets(Secrets::all).await? {
        let Ok(name) = Name::try_from(name) else { continue };
        let (marks, _) = marks_and_password(&secret);
        for (mark, marked) in [(HIDDEN, &mut known.hidden), (WPA3, &mut known.wpa3)] {
            if marks & mark != 0 {
                marked.push(name.clone());
            }
        }
        known.names.push(name);
    }
    Ok(known)
}

/// What is known, as it was `read` before a look, or why it can't be: then we can't tell which networks were joined by
/// WPA3, so that of the `choice` isn't looked for either, and the user hears why.
fn known_or_refused(read: io::Result<Known>, choice: &mut Option<Choice>) -> Result<Known, Failure> {
    read.map_err(|e| {
        let why = failure(&e);
        if let Some(choice) = choice.take() {
            choice.failed(why);
        }
        why
    })
}

/// What to keep of a network that has let us in: the `password` that was given, or the one `kept`; that
/// it is `hidden`, and that it was joined by WPA3, for as long as it is kept. None if that is there
/// already, or was forgotten meanwhile.
fn to_keep(kept: Option<&Secret>, password: Option<&Password>, hidden: bool, by: Security) -> Option<Secret> {
    let (before, kept) = kept.map(marks_and_password).unzip();
    let mut marks = before.unwrap_or(0);
    if hidden {
        marks |= HIDDEN;
    }
    if by == Security::Wpa3 {
        marks |= WPA3;
    }
    let password = password.map(|password| password.expose().as_bytes()).or(kept)?;
    if (before, kept) == (Some(marks), Some(password)) {
        return None;
    }
    let marks = Some(marks).filter(|marks| *marks != 0);
    Some(Secret::new([marks.as_slice(), password].concat()))
}

fn marks_and_password(kept: &Secret) -> (u8, &[u8]) {
    match kept.expose().split_first() {
        Some((marks, password)) if *marks < b' ' => (*marks, password),
        _ => (0, kept.expose()),
    }
}

/// Does something with the passwords, on a thread that may wait for the disk.
async fn secrets<T: Send + 'static>(work: impl FnOnce(&Secrets) -> io::Result<T> + Send + 'static) -> io::Result<T> {
    spawn_blocking(move || work(&Secrets::of(SECRETS))).await.map_err(io::Error::other)?
}

/// What an app is told of a change of the passwords.
fn reply(changed: io::Result<()>) -> Reply {
    match changed {
        Ok(()) => Reply::Ok,
        Err(e) => Reply::Wifi(failure(&e)),
    }
}

/// What an app is told of the passwords' failure, which is logged.
fn failure(e: &io::Error) -> Failure {
    warn!("The Wi-Fi passwords: {e}");
    match e.kind() {
        ErrorKind::InvalidData => Failure::Damaged,
        _ => Failure::Store,
    }
}

/// Listens, also while we are in a network, and answers with what is heard and known.
async fn list(info: InterfaceInfo, radio: Radio, answer: oneshot::Sender<Reply>) {
    let _air = radio.air.lock().await;
    // The app may have gone while others used the radio.
    if answer.is_closed() {
        return;
    }
    let reply = match (look(info.name.clone(), info.index, vec![]).await, known().await) {
        (Ok(heard), known) => Reply::Networks(listed(heard, &known.unwrap_or_default().names, radio.joined.borrow().as_ref())),
        (Err(e), _) => {
            warn!("{}: no networks heard: {e}", info.name);
            Reply::Wifi(Failure::NoRadio)
        }
    };
    let _ = answer.send(reply);
}

/// Each network of those `heard`, the strongest first, then the others that are `known`; but before
/// all the one that we have `joined`.
fn listed(heard: Vec<Heard>, known: &[Name], joined: Option<&Network>) -> Vec<Listed> {
    let mut seen = HashSet::new();
    let heard = heard.into_iter().filter(|heard| seen.insert(heard.network.clone())).take(LISTED);
    let heard = heard.map(|heard| (Some(strength(heard.access_point.signal)), heard.network));
    let mut all: Vec<_> = heard.collect();
    if let Some(joined) = joined.filter(|joined| all.iter().all(|(_, heard)| heard != *joined)) {
        all.push((None, joined.clone()));
    }
    let is_known = |network: &Network| has_password(network.security) && known.contains(&network.name);
    for name in known {
        if !all.iter().any(|(_, heard)| heard.name == *name && is_known(heard)) {
            // Perhaps it has WPA3, but only itself would tell.
            all.push((None, Network { name: name.clone(), security: Security::Wpa2 }));
        }
    }
    let listed = all.into_iter().map(|(strength, network)| Listed {
        strength,
        known: is_known(&network),
        joined: joined == Some(&network),
        name: network.name,
        security: network.security,
    });
    let mut listed: Vec<_> = listed.collect();
    listed.sort_by_key(|network| !network.joined);
    listed
}

/// Of a signal in hundredths of a dBm, from 1 to 4.
fn strength(signal: i32) -> u8 {
    match signal / 100 {
        -60.. => 4,
        -70.. => 3,
        -80.. => 2,
        _ => 1,
    }
}

/// How long to wait after a look: longer each time, but short again after a connection that `lasted`.
fn wait_after(lasted: Duration, backoff: &mut Backoff) -> Duration {
    if lasted >= SETTLED {
        *backoff = Backoff::default();
    }
    backoff.next(lasted, false)
}

/// Leaves out the access points with WPA2 of the networks that were joined by WPA3 before (`once_wpa3`),
/// and returns those of them that are heard only so. Anyone can pretend to be one, to get something to
/// test passwords on.
fn leave_out_wpa2(heard: &mut Vec<Heard>, once_wpa3: &[Name]) -> Vec<Name> {
    let mut only_wpa2 = Vec::new();
    for name in once_wpa3 {
        let is = |heard: &Heard, security| heard.network.name == *name && heard.network.security == security;
        let has_wpa3 = heard.iter().any(|heard| is(heard, Security::Wpa3));
        if heard.extract_if(.., |heard| is(heard, Security::Wpa2)).count() > 0 && !has_wpa3 {
            only_wpa2.push(name.clone());
        }
    }
    only_wpa2
}

/// When each access point last failed to let us in, by its key.
type Failed = HashMap<(Address, u32), Instant>;

/// Leaves `TRIES` of each network, in the order that they are tried in: name by name, and of each name those
/// with WPA3 before those with WPA2. First the strongest, then one of each other band, and then the rest.
/// Those that haven't `failed` go before those that have, the last to fail at the end; but the strongest is always first,
/// as the password may have been wrong.
fn in_order(known: &mut Vec<Heard>, failed: &Failed) {
    // Where the first of each name is, and the strongest of each network.
    let places: HashMap<_, _> = known.iter().enumerate().rev().map(|(place, heard)| (heard.network.name.clone(), place)).collect();
    let strongest: HashMap<_, _> = known.iter().rev().map(|heard| (heard.network.clone(), heard.access_point.key())).collect();
    known.sort_by_key(|Heard { network, access_point, .. }| {
        let key = access_point.key();
        (strongest.get(network) != Some(&key), failed.get(&key).copied())
    });
    let mut bands = HashSet::new();
    let (mut tried, rest): (Vec<_>, Vec<_>) =
        known.drain(..).partition(|heard| bands.insert((heard.network.clone(), band(heard.access_point.frequency))));
    tried.extend(rest);
    tried.sort_by_key(|heard| (places.get(&heard.network.name).copied(), heard.network.security != Security::Wpa3));
    let mut tries = HashMap::new();
    tried.retain(|heard| {
        let tries = tries.entry(heard.network.clone()).or_insert(0);
        *tries += 1;
        *tries <= TRIES
    });
    *known = tried;
}

/// The band of a frequency in MHz, by where it begins in GHz.
fn band(frequency: u32) -> u8 {
    match frequency {
        ..5000 => 2,
        ..5925 => 5,
        _ => 6,
    }
}

/// Why none of the access points that were tried has let us in, by what each did, the strongest first. The password is
/// the likeliest reason if that one shows it, or at least half do. A weak one may be silent for being far away, and
/// one of several may be another's, or have lost our answer.
fn likeliest<'a>(whys: impl IntoIterator<Item = &'a io::Error>) -> Failure {
    // Not those with WPA3, if the radio can't do it, or not as we do: they weren't asked.
    let (asked, not_asked): (Vec<_>, Vec<_>) = whys.into_iter().partition(|why| why.kind() != ErrorKind::Unsupported);
    let shown = asked.iter().filter(|why| is_of_password(why)).count();
    match asked.first() {
        Some(strongest) if is_of_password(strongest) || shown * 2 >= asked.len() => Failure::WrongPassword,
        None if !not_asked.is_empty() => Failure::Unsupported,
        _ => Failure::NoAnswer,
    }
}

/// An access point that was heard, and its network.
///
/// The network comes from the process that read it, which
/// an access point may have taken over: then it can be any other, and we may try to join
/// that access point as one that we know. No more than if it had simply given itself that
/// name, as each can: the handshake fails where the password isn't known. The name serves for
/// nothing but to tell the networks that we know, and for the user to choose by.
struct Heard {
    network: Network,
    /// It is joined by WPA3, and has WPA2 too.
    wpa2_too: bool,
    access_point: AccessPoint,
}

impl Heard {
    /// Whether it is of a network that we know. Never if it needs no password, as nothing
    /// would then show that it isn't.
    fn is_one_of(&self, known: &[Name]) -> bool {
        has_password(self.network.security) && known.contains(&self.network.name)
    }
}

/// Whether it is secured by a password, in a way that we can join by.
fn has_password(security: Security) -> bool {
    matches!(security, Security::Wpa2 | Security::Wpa3)
}

/// Listens once on every channel, and has a process read what the kernel has heard then, and
/// in the 30 s before: the strongest first. If some hide their name, it asks there for each network
/// of `hidden`, as they may be of one, if the rules let it send there now.
async fn look(interface: String, index: u32, hidden: Vec<Name>) -> io::Result<Vec<Heard>> {
    set_link_up(index).await?;
    let nl80211 = Nl80211::of(index).await?;
    nl80211.listen().await?;
    let Looked { heard, nameless } = read_all(&nl80211, &interface).await?;
    if hidden.is_empty() || nameless.is_empty() {
        return Ok(heard);
    }
    // The access points that were just heard may have opened some.
    let open = match nl80211.open_channels().await {
        Ok(open) => open,
        Err(e) => {
            warn!("{interface}: no hidden network is asked for, as the rules can't be read: {e}");
            return Ok(heard);
        }
    };
    let nameless = nameless.into_iter().map(|(_, frequency)| frequency);
    let (frequencies, closed): (BTreeSet<_>, BTreeSet<_>) = nameless.partition(|frequency| open.contains(frequency));
    debug!(
        "{interface}: asks for {} hidden network(s) on {} channel(s), and not on {} where it may only listen",
        hidden.len(),
        frequencies.len(),
        closed.len(),
    );
    if frequencies.is_empty() {
        return Ok(heard);
    }
    for name in &hidden {
        if let Err(e) = nl80211.ask_for(name, &frequencies).await {
            warn!("{interface}: a hidden network is not asked for: {e}");
        }
    }
    Ok(read_all(&nl80211, &interface).await?.heard)
}

/// What a look heard.
#[derive(Default)]
struct Looked {
    heard: Vec<Heard>,
    /// The access points that hide the name of a network with a password, and haven't told it in an
    /// answer either, by their keys.
    nameless: BTreeSet<(Address, u32)>,
}

/// Has a process read what the kernel has heard.
async fn read_all(nl80211: &Nl80211, interface: &str) -> io::Result<Looked> {
    let mut heard = nl80211.access_points().await?;
    let all = heard.len();
    keep_readable(&mut heard);
    if heard.len() < all {
        warn!("{interface}: {} of {all} access points are not read: too many, or they say too much", all - heard.len());
    }
    if heard.is_empty() {
        return Ok(Looked::default());
    }
    let process = Confined::start(&format!("wifi-{interface}"), ID, &[])?;
    match read(&process.socket, heard).await {
        Ok(looked) => {
            process.end().await;
            Ok(looked)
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
/// what it did instead.
async fn read(socket: &AsyncFd<SystemEnd>, access_points: Vec<AccessPoint>) -> Result<Looked, String> {
    let read = async {
        let mut looked = Looked::default();
        for access_point in access_points {
            send(socket, &access_point.entry).await?;
            let Answer { name, security, wpa2_too } = recv(socket).await?;
            match name {
                Some(name) => looked.heard.push(Heard { network: Network { name, security }, wpa2_too, access_point }),
                None if has_password(security) => _ = looked.nameless.insert(access_point.key()),
                None => {}
            }
        }
        // What one sends unasked and its answer are two entries.
        for heard in &looked.heard {
            looked.nameless.remove(&heard.access_point.key());
        }
        Ok(looked)
    };
    within(READ, read).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use qdos::network::{InterfaceKind, LinkState};
    use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, socketpair};
    use std::os::{fd::OwnedFd, unix::fs::symlink};
    use tokio::sync::oneshot::error::TryRecvError;
    use wifi::Entry;

    fn heard(elements: Vec<u8>, signal: i32) -> AccessPoint {
        AccessPoint { address: [0; 6], frequency: 2437, signal, entry: Entry { private: false, wpa3: true, elements } }
    }

    fn named(name: &[u8]) -> Vec<u8> {
        [&[0, name.len() as u8], name].concat()
    }

    /// Our end of a socket to a reader, and the reader's.
    fn sockets() -> (AsyncFd<SystemEnd>, OwnedFd) {
        let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        (AsyncFd::new(SystemEnd::try_from(ours).unwrap()).unwrap(), theirs)
    }

    /// That we are in a network is told and kept until we are not, also if the interface goes, which ends its task.
    #[tokio::test]
    async fn a_network_is_told_for_as_long_as_we_are_in_it() {
        let bus = Bus::new(4);
        let mut told = bus.subscribe();
        let radio = Radio::default();
        let named = |name: &str| Name::try_from(name.as_bytes().to_vec()).unwrap();
        let network = |name| Network { name: named(name), security: Security::Wpa2 };
        let mut heard = || match told.try_recv().map(|(_, event)| event) {
            Ok(qdos::Event::Wifi(Event::Joined { interface, name })) => Some((interface, Some(name))),
            Ok(qdos::Event::Wifi(Event::Left { interface })) => Some((interface, None)),
            Ok(event) => panic!("{event:?}"),
            Err(_) => None,
        };
        for name in ["one", "other"] {
            let in_network = InNetwork::new(&bus, "wlan0", &radio, &network(name));
            assert_eq!((bus.lock().snapshot().1.len(), heard()), (1, Some(("wlan0".into(), Some(named(name))))));
            assert!(radio.joined.borrow().as_ref().is_some_and(|joined| joined.name == named(name)));
            drop(in_network);
            assert_eq!((bus.lock().snapshot().1.len(), heard()), (0, Some(("wlan0".into(), None))));
            assert!(radio.joined.borrow().is_none());
        }
        let (on, of, one) = (bus.clone(), radio.clone(), network("one"));
        let task = tokio::spawn(async move {
            let _in_network = InNetwork::new(&on, "wlan0", &of, &one);
            pending::<()>().await;
        });
        tokio::task::yield_now().await;
        assert_eq!(heard(), Some(("wlan0".into(), Some(named("one")))));
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!((bus.lock().snapshot().1.len(), heard()), (0, Some(("wlan0".into(), None))));
    }

    /// A choice of the network `name`, and where its answer comes.
    fn choice(name: &str) -> (Choice, oneshot::Receiver<Reply>) {
        let (answer, answered) = oneshot::channel();
        let name = Name::try_from(name.as_bytes().to_vec()).unwrap();
        (Choice { name, password: None, hidden: false, answer, missed: None, tried: Vec::new() }, answered)
    }

    /// If the passwords can't be read, what was joined by WPA3 would be tried by WPA2.
    #[test]
    fn a_choice_is_refused_if_what_is_known_cannot_be_read() {
        for (e, why) in [(ErrorKind::InvalidData, Failure::Damaged), (ErrorKind::TimedOut, Failure::Store)] {
            let (ours, mut answered) = choice("ours");
            let mut chosen = Some(ours);
            assert!(known_or_refused(Ok(Known::default()), &mut chosen).is_ok() && chosen.is_some());
            assert!(matches!(answered.try_recv(), Err(TryRecvError::Empty)));
            // The second time there is none to refuse.
            for _ in 0..2 {
                assert_eq!(known_or_refused(Err(e.into()), &mut chosen).err(), Some(why));
                assert!(chosen.is_none());
            }
            assert!(matches!(answered.try_recv(), Ok(Reply::Wifi(told)) if told == why));
        }
    }

    /// An access point that is tried again keeps its place, by which the strongest counts.
    #[test]
    fn a_choice_knows_what_each_access_point_did_last() {
        let (mut choice, _) = choice("ours");
        assert_eq!(choice.verdict(), None);
        choice.missed = Some(Failure::OnlyWpa2);
        assert_eq!(choice.verdict(), Some(Failure::OnlyWpa2));
        let [strong, weak, far] = [1, 2, 3].map(|n| ([n; 6], 2437));
        let silent = || ErrorKind::TimedOut.into();
        for key in [strong, weak, far] {
            choice.failed_at(key, silent());
        }
        assert_eq!((choice.verdict(), choice.was_silent(strong)), (Some(Failure::NoAnswer), true));
        choice.failed_at(strong, ErrorKind::PermissionDenied.into());
        assert_eq!((choice.verdict(), choice.was_silent(strong)), (Some(Failure::WrongPassword), false));
        assert_eq!((choice.tried.len(), choice.was_silent(weak)), (3, true));
    }

    /// Whichever comes first: to join another network and to forget the one that we are in are both
    /// done.
    #[test]
    fn a_network_is_forgotten_and_another_joined() {
        for forgotten_first in [true, false] {
            let mut next = Next::default();
            let (ours, _) = choice("ours");
            let (other, mut joined) = choice("other");
            let (answer, mut forgotten) = oneshot::channel();
            if forgotten_first {
                next.forget(&ours.name, Some(&ours.name), answer);
                next.join = Some(other);
            } else {
                next.join = Some(other);
                next.forget(&ours.name, Some(&ours.name), answer);
            }
            assert!(next.join.is_some());
            assert!(matches!(joined.try_recv(), Err(TryRecvError::Empty)));
            // Told once we are out of it.
            assert!(matches!(forgotten.try_recv(), Err(TryRecvError::Empty)));
            assert_eq!(next.forgotten.len(), 1);
        }
    }

    /// One that we are not in is forgotten at once. If it was to be joined next, it isn't.
    #[test]
    fn a_forgotten_network_is_not_joined_next() {
        let (other, mut joined) = choice("other");
        let (name, (ours, _)) = (other.name.clone(), choice("ours"));
        let (answer, mut forgotten) = oneshot::channel();
        let mut next = Next { join: Some(other), ..Next::default() };
        next.forget(&name, Some(&ours.name), answer);
        assert!(!next.is_some());
        assert!(matches!(forgotten.try_recv(), Ok(Reply::Ok)));
        assert!(matches!(joined.try_recv(), Err(TryRecvError::Closed)));
    }

    /// The setting belongs to the device on USB, and the interface to it or to a part of it. Another radio has none.
    #[test]
    fn a_radio_on_usb_goes_in_a_sleep() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-radio");
        let _ = fs::remove_dir_all(&dir);
        let (usb, part, other) = (dir.join("usb/1-1"), dir.join("usb/1-1/1-1:1.0"), dir.join("mmc/mmc1:0001"));
        for made in [&usb.join("power"), &part.join("power"), &other.join("power")] {
            fs::create_dir_all(made).unwrap();
        }
        let stays = usb.join("power/persist");
        for radio in [&usb, &part] {
            fs::write(&stays, "1").unwrap();
            let device = dir.join("device");
            symlink(radio, &device).unwrap();
            goes_in_a_sleep(&device).unwrap();
            assert_eq!(fs::read_to_string(&stays).unwrap(), "0");
            fs::remove_file(device).unwrap();
        }
        goes_in_a_sleep(&other).unwrap();
        assert!(!other.join("power/persist").exists());
    }

    /// Nor is what is asked answered, until the sleep is over. Then another may begin.
    #[tokio::test(start_paused = true)]
    async fn no_network_is_looked_for_in_a_sleep() {
        let writing = Writing::default();
        let sleeps = writing.clone().write_owned().await;
        let (mounted, attended) = (watch::Sender::default(), BTreeMap::new());
        let mut wifi = Wifi { bus: Bus::new(1), writing: writing.clone(), mounted, attended };
        let (name, mac, kind) = ("wlan0".into(), String::new(), InterfaceKind::Wifi);
        wifi.added(&InterfaceInfo { name, mac, kind, link_state: LinkState::Down, index: 0, mtu: 1500 });
        let (Choice { name, .. }, _) = choice("ours");
        let (answer, mut answered) = oneshot::channel();
        wifi.ask(AboutWifi { request: Request::Join { name, password: None, hidden: false }, answer });
        assert!(timeout(Duration::from_secs(60), &mut answered).await.is_err());
        drop(sleeps);
        assert!(matches!(answered.await, Ok(Reply::Wifi(_))));
        assert!(writing.try_write().is_ok());
    }

    /// Each interface is asked to forget a network, and the answer is Ok only if each has. For the
    /// rest the first is asked.
    #[tokio::test]
    async fn every_interface_forgets_a_network() {
        let (mounted, attended) = (watch::Sender::default(), BTreeMap::new());
        let (mut wifi, mut asked) = (Wifi { bus: Bus::new(1), writing: Writing::default(), mounted, attended }, vec![]);
        for name in ["wlan0", "wlan1"] {
            let (tell, told) = mpsc::channel(1);
            let task = tokio::spawn(async {}).abort_handle();
            wifi.attended.insert(name.into(), Attended { task, asked: tell });
            asked.push(told);
        }
        let ask = |request| {
            let (answer, answered) = oneshot::channel();
            wifi.ask(AboutWifi { request, answer });
            answered
        };
        let (Choice { name, .. }, _) = choice("ours");
        for (second, all) in [(Reply::Ok, true), (Reply::Refused, false)] {
            let answered = ask(Request::Forget(name.clone()));
            for (asked, reply) in asked.iter_mut().zip([Reply::Ok, second]) {
                let AboutWifi { request, answer } = asked.try_recv().unwrap();
                assert_eq!(request, Request::Forget(name.clone()));
                answer.send(reply).unwrap();
            }
            assert_eq!(matches!(answered.await, Ok(Reply::Ok)), all);
        }
        drop(ask(Request::List));
        assert_eq!(asked[0].try_recv().unwrap().request, Request::List);
        assert!(asked[1].try_recv().is_err());
    }

    #[test]
    fn the_list_has_each_network_once_and_ours_first() {
        let name = |name: &str| Name::try_from(name.as_bytes().to_vec()).unwrap();
        let heard = |of: &str, security, signal| Heard {
            network: Network { name: name(of), security },
            wpa2_too: false,
            access_point: AccessPoint { signal, ..heard(vec![], 0) },
        };
        let all = vec![
            heard("near", Security::Open, -4000),
            // Has the name of ours, but not its security.
            heard("ours", Security::Open, -5000),
            heard("ours", Security::Wpa3, -6500),
            heard("ours", Security::Wpa2, -6800),
            heard("near", Security::Open, -7000),
            heard("far", Security::Other, -9000),
        ];
        let entry = |of, security, strength, known, joined| Listed { name: name(of), security, strength, known, joined };
        let joined = Network { name: name("ours"), security: Security::Wpa3 };
        assert_eq!(listed(all, &[name("away"), name("ours")], Some(&joined)), [
            entry("ours", Security::Wpa3, Some(3), true, true),
            entry("near", Security::Open, Some(4), false, false),
            entry("ours", Security::Open, Some(4), false, false),
            entry("ours", Security::Wpa2, Some(3), true, false),
            entry("far", Security::Other, Some(1), false, false),
            entry("away", Security::Wpa2, None, true, false),
        ]);
        let many = (0..100).map(|n| heard(&n.to_string(), Security::Wpa2, 0)).collect();
        assert_eq!(listed(many, &[name("99")], None).len(), LISTED + 1);
        // Ours isn't heard just now.
        assert_eq!(listed(vec![], &[name("ours")], Some(&joined)), [entry("ours", Security::Wpa3, None, true, true)]);
    }

    #[tokio::test]
    async fn what_was_heard_keeps_its_own_signal() {
        let (socket, theirs) = sockets();
        let reader = wifi::ReaderEnd::try_from(theirs).unwrap();
        let reading = std::thread::spawn(move || while reader.recv().is_ok_and(|entry| reader.send(&entry.read()).is_ok()) {});
        let entries = [&b"one"[..], b"", b"two"].into_iter().zip([-3000, -4000, -5000]);
        let mut entries: Vec<_> = entries.map(|(name, signal)| heard(named(name), signal)).collect();
        // Two others that hide their name, but have a password. One has told its name in an answer, the other is
        // copied on another channel.
        let wpa2 = [48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0];
        for (address, frequency) in [([1; 6], 2437), ([2; 6], 2437), ([1; 6], 2412)] {
            entries.push(AccessPoint { address, frequency, ..heard([&named(&[0; 4])[..], &wpa2].concat(), -6000) });
        }
        entries.push(AccessPoint { address: [2; 6], ..heard(named(b"three"), -7000) });
        let looked = read(&socket, entries).await.ok().unwrap();
        assert_eq!(looked.nameless, [([1; 6], 2412), ([1; 6], 2437)].into());
        let heard: Vec<_> = looked.heard.into_iter().map(|heard| (heard.network.name, heard.access_point.signal)).collect();
        let name = |name: &str| Name::try_from(name.as_bytes().to_vec()).unwrap();
        assert_eq!(heard, [(name("one"), -3000), (name("two"), -5000), (name("three"), -7000)]);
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
            let network = Network { name: name(named), security };
            Heard { network, wpa2_too: false, access_point: heard(vec![], 0) }.is_one_of(&known)
        };
        assert!(is_known(b"two", Security::Wpa2));
        assert!(is_known(b"two", Security::Wpa3));
        assert!(!is_known(b"two", Security::Open));
        assert!(!is_known(b"two", Security::Other));
        assert!(!is_known(b"three", Security::Wpa2));
    }

    #[test]
    fn only_a_connection_that_lasted_shortens_the_wait() {
        let mut backoff = Backoff::default();
        let mut wait_after = |millis| wait_after(Duration::from_millis(millis), &mut backoff).as_secs();
        assert_eq!([500; 7].map(&mut wait_after), [1, 2, 4, 8, 16, 32, 32]);
        assert_eq!([54_000, 9_999, 0, 10_000].map(&mut wait_after), [1, 2, 4, 1]);
    }

    #[test]
    fn a_password_is_kept_with_whether_wpa3_was_there() {
        let password = Password::try_from("only for tests".to_owned()).unwrap();
        let cases = [
            (&b"another one"[..], None, Security::Wpa3, Some(&b"\x02another one"[..])),
            (b"\x01another one", None, Security::Wpa3, Some(b"\x03another one")),
            (b"\x02another one", None, Security::Wpa3, None),
            (b"\x02another one", None, Security::Wpa2, None),
            (b"\x03another one", Some(&password), Security::Wpa2, Some(b"\x03only for tests")),
        ];
        for (kept, password, by, wanted) in cases {
            let secret = to_keep(Some(&Secret::new(kept.into())), password, false, by);
            assert_eq!(secret.as_ref().map(Secret::expose), wanted);
        }
    }

    #[test]
    fn a_network_once_joined_by_wpa3_is_not_joined_by_wpa2() {
        use Security::{Wpa2, Wpa3};
        let network = |&(name, security): &(&str, _)| Network { name: name.as_bytes().to_vec().try_into().unwrap(), security };
        let name = |name| network(&(name, Wpa3)).name;
        let cases: [(&[_], &[_], &[_]); 2] = [
            (&[("ours", Wpa2), ("other", Wpa2)], &[("other", Wpa2)], &["ours"]),
            (&[("ours", Wpa2), ("ours", Wpa3)], &[("ours", Wpa3)], &[]),
        ];
        for (all, left, only_wpa2) in cases {
            let of = |of| Heard { network: network(of), wpa2_too: false, access_point: heard(vec![], 0) };
            let mut all: Vec<_> = all.iter().map(of).collect();
            let out = leave_out_wpa2(&mut all, &["ours", "away"].map(name));
            assert_eq!(out, only_wpa2.iter().copied().map(name).collect::<Vec<_>>());
            assert!(all.iter().map(|heard| &heard.network).eq(&left.iter().map(network).collect::<Vec<_>>()));
        }
    }

    /// That it hides its name is set with a password given or kept, and stays with another password. What
    /// was kept before there were marks is only a password.
    #[test]
    fn a_password_is_kept_with_whether_its_network_hides() {
        let password = Password::try_from("only for tests".to_owned()).unwrap();
        let cases = [
            (None, Some(&password), false, Some(&b"only for tests"[..])),
            (None, Some(&password), true, Some(b"\x01only for tests")),
            (Some(&b"another one"[..]), None, true, Some(b"\x01another one")),
            (Some(b"\x01another one"), Some(&password), false, Some(b"\x01only for tests")),
            (Some(b"\x01another one"), None, false, None),
            (Some(b"another one"), None, false, None),
            (None, None, true, None),
        ];
        for (kept, password, hidden, wanted) in cases {
            let kept = kept.map(|kept| Secret::new(kept.into()));
            let secret = to_keep(kept.as_ref(), password, hidden, Security::Wpa2);
            assert_eq!(secret.as_ref().map(Secret::expose), wanted);
        }
        for (kept, read) in [(&b"another one"[..], (0, &b"another one"[..])), (b"\x01another one", (1, b"another one"))] {
            assert_eq!(marks_and_password(&Secret::new(kept.into())), read);
        }
    }

    /// One that is heard.
    fn of(name: &[u8], security: Security, address: u8, frequency: u32, signal: i32) -> Heard {
        let network = Network { name: Name::try_from(name.to_vec()).unwrap(), security };
        let access_point = AccessPoint { address: [address; 6], frequency, ..heard(vec![], signal) };
        Heard { network, wpa2_too: false, access_point }
    }

    /// Which of those `heard` are tried, by their addresses. All of them fail, one after the other.
    fn tried(mut heard: Vec<Heard>, failed: &mut Failed) -> Vec<u8> {
        in_order(&mut heard, failed);
        for heard in &heard {
            let now = failed.values().max().map_or_else(Instant::now, |last| *last + Duration::from_secs(1));
            failed.insert(heard.access_point.key(), now);
        }
        heard.iter().map(|heard| heard.access_point.address[0]).collect()
    }

    /// Many of one name leave the others their chance, and one that pretends to be a network with WPA3
    /// comes after that.
    #[test]
    fn a_few_access_points_of_each_network_are_tried() {
        use Security::{Wpa2, Wpa3};
        let ones = (0..5).map(|n| of(b"one", Wpa2, n, 2437, -i32::from(n)));
        let known = ones.chain([of(b"two", Wpa3, 5, 2437, -5), of(b"one", Wpa3, 6, 2437, -6)]).collect();
        assert_eq!(tried(known, &mut Failed::new()), [6, 0, 1, 2, 5]);
    }

    /// Of five on 5 GHz and two weaker ones on 2.4 GHz each try has the strongest, one at least of either band, and what
    /// hasn't failed yet, for as long as there is any.
    #[test]
    fn each_band_is_tried_and_not_the_same_again() {
        let heard = || {
            let of = |n: u8| of(b"one", Security::Wpa2, n, if n < 5 { 5180 } else { 2437 }, -i32::from(n));
            (0..7).map(of).collect::<Vec<_>>()
        };
        let mut failed = Failed::new();
        for wanted in [[0, 5, 1], [0, 6, 2], [0, 5, 3], [0, 6, 4], [0, 5, 1]] {
            assert_eq!(tried(heard(), &mut failed), wanted);
        }
    }

    /// Copies of an access point, stronger and on other channels, have its address. They take its turn once, not each time.
    #[test]
    fn copies_of_an_access_point_do_not_keep_us_from_it() {
        let heard = || {
            let of = |(frequency, signal)| of(b"one", Security::Wpa2, 1, frequency, signal);
            [(2412, 0), (2417, -1), (2422, -2), (2427, -3), (2437, -4)].map(of).into()
        };
        let (mut failed, mut second) = (Failed::new(), heard());
        assert_eq!(tried(heard(), &mut failed).len(), TRIES);
        in_order(&mut second, &failed);
        let frequencies: Vec<_> = second.iter().map(|heard| heard.access_point.frequency).collect();
        assert_eq!(frequencies, [2412, 2427, 2437]);
    }

    /// A wrong password at three access points with both bands, of which only the nearest is near enough to answer: each
    /// try says that it is wrong, whichever of the silent ones have their turn.
    #[test]
    fn a_wrong_password_is_told_each_time() {
        let mut failed = Failed::new();
        for _ in 0..6 {
            let of = |n: u8| of(b"one", Security::Wpa2, n, if n % 2 == 0 { 5180 } else { 2437 }, -i32::from(n));
            let tried = tried((0..6).map(of).collect(), &mut failed);
            let why = |n: &u8| if *n < 2 { ErrorKind::PermissionDenied.into() } else { silent() };
            assert_eq!(likeliest(&tried.iter().map(why).collect::<Vec<_>>()), Failure::WrongPassword, "{tried:?}");
        }
    }

    fn silent() -> io::Error {
        io::Error::other("the access point does not answer")
    }

    #[test]
    fn the_password_is_the_reason_if_the_strongest_or_half_show_it() {
        let password = || ErrorKind::PermissionDenied.into();
        let no_wpa3 = || ErrorKind::Unsupported.into();
        for (whys, wanted) in [
            (vec![password()], Failure::WrongPassword),
            (vec![silent()], Failure::NoAnswer),
            (vec![silent(), password()], Failure::WrongPassword),
            (vec![password(), silent(), silent()], Failure::WrongPassword),
            (vec![silent(), silent(), password()], Failure::NoAnswer),
            (vec![no_wpa3(), password(), silent(), silent()], Failure::WrongPassword),
            (vec![no_wpa3(), silent()], Failure::NoAnswer),
            (vec![no_wpa3()], Failure::Unsupported),
        ] {
            assert_eq!(likeliest(&whys), wanted, "{whys:?}");
        }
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
