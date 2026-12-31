//! An app's connection: a conduit of `qdos`'s messages. The app is less
//! privileged than the daemon, so whatever it sends is checked, and nothing it does
//! or fails to do can block the daemon or make it hold more than the bus's capacity
//! of events.
//!
//! An app gets no event of a kind it was not granted. Each input device's
//! `DeviceAdded` goes to an app granted `input` as an `Update::Input`, with a
//! descriptor of the device, each display card's `Ready` to one granted `display`
//! as an `Update::Display`, with a lease, each glasses' `Added` to one granted
//! `glasses` as an `Update::Glasses`, with a file of their device, and each sound
//! stream's to one granted `microphone` or `speaker`, by its way, as an
//! `Update::Sound`, with the stream's file. The connection
//! holds an open file of each to take it back. The root's `Root` goes to one granted
//! `keep` as an `Update::Folder`, with its folder on it.
//!
//! The app's ends of new conduits to other apps come through its [`Mailbox`], under
//! the rules in `qdos::apps` ("Conduits"). No other app hears of them,
//! and the connection holds an end only until it is out; but for an app granted `microphone`,
//! whose ends it keeps copies of, for the app to be ended as soon as one of its conduits is.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    future::poll_fn,
    io,
    os::fd::OwnedFd,
    task::Poll,
};

use conduits::{
    Datagram, Error, TrySend,
    tokio::{recv, send_datagram},
};
use qdos::{
    Event, FromUser, Power, Reply, Request, SystemEnd, ToUser, Update, VERSION,
    apps::{App, Grant, Name},
    display,
    files::NoFile,
    glasses, input, sound, storage, system,
};
use rustix::fs::fstat;
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{
        broadcast::{
            Receiver,
            error::{RecvError, TryRecvError},
        },
        mpsc, oneshot, watch,
    },
    task::JoinSet,
};
use tracing::{error, info, warn};

use super::{
    About, Essential, Requests,
    mailboxes::{Mailbox, Mailboxes},
};
use crate::{
    bus::{Bus, Sent},
    system::Outcome,
};

/// A device an app can be given, or the app's own folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Device {
    Input(input::DeviceId),
    Card(String),
    /// Glasses, by their device's name.
    Glasses(String),
    Sound(sound::StreamId),
    /// This app's folder.
    Folder(Name),
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Device::Input(id) => write!(f, "input event{}", id.0),
            Device::Card(card) => write!(f, "display {card}"),
            Device::Glasses(name) => write!(f, "glasses {name}"),
            Device::Sound(id) => write!(f, "sound {id}"),
            Device::Folder(app) => write!(f, "folder {app}"),
        }
    }
}

/// Opens a device for an app: returns the open file the connection holds, and
/// the descriptor to send. Given to the connection, so that tests can hand out
/// pipes.
pub type Open = Box<dyn FnMut(&Device) -> io::Result<(OwnedFd, OwnedFd)> + Send>;

/// A device the app `app` was given: an open file of it the daemon keeps, and
/// drops to take it back.
///
/// - An input device's descriptor is a copy of this open file. Dropped, it is
///   revoked (`EVIOCREVOKE`): every copy, in the app or its children, fails
///   with `ENODEV` from then on.
///
///   The daemon never reads it: the app shares its file status flags and could
///   clear `O_NONBLOCK`, and the read would block. An open file of the daemon's
///   own would not do either: it gets nothing while the app holds a grab. A
///   device the daemon is to read, such as one with the power key, is one no app
///   is given.
/// - A card's is a lease, which this open file, the card's master, made. Closed,
///   it ends the lease and leaves the card without a master.
/// - Glasses' is a copy of this open file, which claimed their model's interfaces.
///   Dropped, it releases them, and no copy may claim one again.
/// - A sound stream's is a copy of this open file. The kernel has no revoke for it, only
///   the card's end, and refuses a second open of most, USB's among them, while any copy
///   is open. So this one is kept as long as the stream is there ([`Held::stays`]), for
///   the app to be sent a copy of it again. Dropped, at the end of the app's run, it
///   leaves the app's own copy to the kill that follows; one passed on to another app
///   keeps the stream busy.
/// - The app's folder's is its mount, and the descriptor is not taken back: it is good for
///   as long as the app has it.
struct Held {
    app: Name,
    device: Device,
    file: OwnedFd,
}

impl Held {
    /// Whether it cannot be taken back: a sound stream, whose card is there as long as
    /// its node is.
    fn stays(&self) -> bool {
        matches!(self.device, Device::Sound(_)) && fstat(&self.file).is_ok_and(|stat| stat.st_nlink > 0)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // A card's lease ends as its file closes, after this.
        let revoked = match &self.device {
            Device::Input(_) => match rusty_input::revoke(&self.file) {
                // Already revoked, or the device is gone: no copy can read it.
                Ok(()) | Err(rusty_input::Error::Disconnected) => Ok(()),
                Err(e) => Err(e.to_string()),
            },
            Device::Card(_) | Device::Sound(_) | Device::Folder(_) => Ok(()),
            Device::Glasses(_) => super::glasses::revoke(&self.file).map_err(|e| e.to_string()),
        };
        if let Err(e) = revoked {
            warn!("Taking back app {}'s {} failed: {e}", self.app, self.device);
        }
    }
}

/// Why the daemon gave up on the app.
#[derive(Debug)]
pub enum Fault {
    /// What the app sent, or the end of its connection, failed a receive.
    Received(Error),
    /// A message of the daemon's failed to go.
    NotSent(Error),
    NoHello,
    Version(u32),
    SecondHello,
    /// A conduit of its own ended, and it has the microphone.
    LeftListening,
}

impl Fault {
    /// Whether the app closed its connection, as it does when it ends.
    pub fn closed(&self) -> bool {
        matches!(self, Fault::Received(Error::Closed) | Fault::NotSent(Error::Closed))
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fault::Received(Error::Closed) | Fault::NotSent(Error::Closed) => write!(f, "closed its connection"),
            Fault::Received(Error::Io(e)) | Fault::NotSent(Error::Io(e)) => write!(f, "broke its connection: {e}"),
            Fault::Received(e) => write!(f, "sent {e}"),
            Fault::NotSent(e) => write!(f, "was not sent a message: {e}"),
            Fault::NoHello => write!(f, "sent a message before its Hello"),
            Fault::Version(version) => write!(f, "speaks version {version}, not {VERSION}"),
            Fault::SecondHello => write!(f, "sent a second Hello"),
            Fault::LeftListening => write!(f, "lost a conduit, and may still have the microphone open"),
        }
    }
}

/// The most requests of an app that wait for an answer.
const ASKED: usize = 4;

/// The daemon's end of an app's connection.
pub struct Connection {
    conduit: AsyncFd<SystemEnd>,
    /// The events since the Hello; before it, the app gets none.
    events: Option<Receiver<Sent>>,
    /// The sequence number of the last state sent: the events up to it are in it.
    since: u64,
    /// Datagrams that must go out, in order, before any further event: `Hello`, a
    /// reply, `Lagged`, the state and new conduits. While any is queued nothing
    /// more is read from the app, the bus or its mailbox, so this holds one reply,
    /// or one state, and one conduit to each other app, at most.
    out: VecDeque<Datagram<ToUser>>,
    /// `Stopping` is queued: once it is out, there is nothing more to send.
    stopping: bool,
    /// The devices the app holds, or is about to. One is opened when its
    /// `DeviceAdded` or `Ready` is about to go out, and none is held past its
    /// event: it is dropped before its `DeviceRemoved` or `Lost` goes out,
    /// when the event is dropped, at `Lagged`, and at the connection's end. Only a sound
    /// stream that is still there stays past its event and `Lagged`.
    held: HashMap<Device, Held>,
    open: Open,
    /// Whether the kernel took glasses' file its interfaces.
    lost: fn(&OwnedFd) -> bool,
    /// The app, and what its distro grants it.
    app: App,
    /// Where it says when the app is ready.
    essential: watch::Sender<Essential>,
    mailboxes: Mailboxes,
    /// The app's mailbox among `mailboxes`, from its Hello.
    mailbox: Option<Mailbox>,
    /// Its requests that are not answered yet, each with its id: `ASKED` at most.
    asked: JoinSet<(u32, Reply)>,
    /// Copies of its ends of its conduits, if it is granted `microphone`. The kernel takes no
    /// sound stream back, so only the app's end closes the microphone for sure. Whoever is at the
    /// other end shows the user that it is open: once that has gone, or let go of the app as it
    /// hangs, nobody does, and the app is ended.
    listening: Vec<AsyncFd<OwnedFd>>,
}

impl Drop for Connection {
    /// What it holds is dropped before the socket closes: the app learns of
    /// the end from its socket, and finds its devices taken back by then.
    fn drop(&mut self) {
        self.held.clear();
    }
}

impl Connection {
    pub fn new(
        conduit: SystemEnd,
        open: Open,
        app: App,
        essential: watch::Sender<Essential>,
        mailboxes: Mailboxes,
    ) -> io::Result<Self> {
        Ok(Connection {
            conduit: AsyncFd::new(conduit)?,
            events: None,
            since: 0,
            out: VecDeque::new(),
            stopping: false,
            held: HashMap::new(),
            open,
            lost: super::glasses::lost,
            app,
            essential,
            mailboxes,
            mailbox: None,
            asked: JoinSet::new(),
            listening: Vec::new(),
        })
    }

    /// Serves the app: its Hello, then its requests, its `Ready` and the events.
    /// Returns once `Stopping` is out, or why the app cannot be served.
    pub async fn serve(&mut self, bus: &Bus, requests: &Requests) -> Result<(), Fault> {
        if self.events.is_none() {
            match recv(&self.conduit).await.map_err(Fault::Received)? {
                FromUser::Hello { version: VERSION } => {}
                FromUser::Hello { version } => return Err(Fault::Version(version)),
                FromUser::Request { .. } | FromUser::Ready => return Err(Fault::NoHello),
            }
            self.out.extend(self.datagram(&ToUser::Hello { version: VERSION }));
            self.mailbox = Some(self.mailboxes.connect(&self.app.name));
            self.queue_opened(bus);
            self.events = Some(bus.subscribe());
            self.queue_state(bus);
        }
        loop {
            if self.stopping && self.out.is_empty() {
                return Ok(());
            }
            let idle = self.out.is_empty();
            let events = self.events.as_mut().expect("subscribed at the Hello");
            let mailbox = self.mailbox.as_ref().expect("connected at the Hello");
            tokio::select! {
                sent = send_when_writable(&self.conduit, self.out.front()) => {
                    sent.map_err(Fault::NotSent)?;
                    self.out.pop_front();
                }
                received = recv(&self.conduit), if idle => match received.map_err(Fault::Received)? {
                    FromUser::Hello { .. } => return Err(Fault::SecondHello),
                    FromUser::Request { id, request } => {
                        if let Some(reply) = self.ask(id, request, requests) {
                            self.queue(Update::Reply { id, reply });
                        }
                    }
                    // Only an essential app is waited for; a second changes nothing.
                    FromUser::Ready => {
                        if self.essential.send_if_modified(|essential| essential.mark_ready(&self.app.name)) {
                            info!("Essential app {} is ready", self.app.name);
                        }
                    }
                },
                Some(Ok((id, reply))) = self.asked.join_next(), if idle => self.queue(Update::Reply { id, reply }),
                sent = events.recv(), if idle => match sent {
                    Ok((seq, _)) if seq <= self.since => {}
                    Ok((_, event)) => self.send_event(event, bus)?,
                    Err(RecvError::Lagged(_)) => self.queue_lagged(bus),
                    Err(RecvError::Closed) => return Ok(()),
                },
                () = mailbox.changed(), if idle => self.queue_opened(bus),
                // Whatever waits to go out: an app that hangs takes nothing.
                () = one_ended(&self.listening) => return Err(Fault::LeftListening),
            }
        }
    }

    /// Passes `request` on to who takes it, if the app may ask that. None if the answer comes later.
    fn ask(&mut self, id: u32, request: Request, requests: &Requests) -> Option<Reply> {
        let granted = |grant| self.app.grants.contains(&grant);
        match request {
            Request::Power(power) if granted(Grant::Power) => {
                let end = match power {
                    Power::Shutdown => Outcome::Stop,
                    Power::Reboot => Outcome::Reboot,
                    Power::Sleep => return self.pass_on(id, (), &requests.sleep),
                };
                // One is enough: the system stops either way.
                Some(requests.stop.try_send(end).map_or(Reply::Refused, |()| Reply::Ok))
            }
            Request::File(_) => Some(Reply::File(Err(NoFile::NoPicker))),
            Request::Wifi(request) if granted(Grant::Wifi) => self.pass_on(id, request, &requests.wifi),
            Request::Sound(request) if granted(Grant::Loudness) => self.pass_on(id, request, &requests.sound),
            Request::Power(_) | Request::Wifi(_) | Request::Sound(_) => Some(Reply::Refused),
        }
    }

    fn pass_on<R>(&mut self, id: u32, request: R, to: &mpsc::Sender<About<R>>) -> Option<Reply> {
        if self.asked.len() >= ASKED {
            return Some(Reply::Refused);
        }
        let (answer, answered) = oneshot::channel();
        // If there is no room the answer is dropped at once.
        let _ = to.try_send(About { request, answer });
        self.asked.spawn(async move { (id, answered.await.unwrap_or(Reply::Refused)) });
        None
    }

    /// At a stop, what is queued and the events not sent yet, up to `Stopping`, go
    /// out as far as the socket takes them without waiting.
    pub fn finish(&mut self) {
        // The last use of the events: the connection ends after this.
        if let Some(mut events) = self.events.take() {
            while !self.stopping {
                match events.try_recv() {
                    Ok((seq, event)) if seq > self.since => self.queue(Update::Event(event)),
                    Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        }
        while let Some(datagram) = self.out.front()
            && let Ok(TrySend::Sent) = self.conduit.get_ref().try_send_datagram(datagram)
        {
            self.out.pop_front();
        }
    }

    /// Sends `event` now, or drops it if the socket is full: the app then gets
    /// `Lagged` and the state instead. `Stopping` is never dropped.
    fn send_event(&mut self, event: Event, bus: &Bus) -> Result<(), Fault> {
        let update = Update::Event(event);
        if stops(&update) {
            self.queue(update);
            return Ok(());
        }
        let Some(datagram) = self.outgoing(update) else { return Ok(()) };
        // If it is full, neither the message nor its descriptor goes, and `Lagged`
        // drops all the connection holds, so the device just opened for it too.
        if self.conduit.get_ref().try_send_datagram(&datagram).map_err(Fault::NotSent)? == TrySend::Full {
            self.queue_lagged(bus);
        }
        Ok(())
    }

    fn queue(&mut self, update: Update) {
        self.stopping |= stops(&update);
        let datagram = self.outgoing(update);
        self.out.extend(datagram);
    }

    fn queue_lagged(&mut self, bus: &Bus) {
        // While events were dropped a device may have gone and another taken its
        // number: the state opens each afresh, once all that can be is dropped.
        self.held.retain(|_, held| held.stays());
        self.queue(Update::Lagged);
        self.queue_state(bus);
    }

    /// The state as of now; the events up to it are skipped.
    fn queue_state(&mut self, bus: &Bus) {
        let (seq, state) = bus.lock().snapshot();
        self.since = seq;
        for event in state {
            self.queue(Update::Event(event));
        }
    }

    /// The new conduits that wait in its mailbox. Once the system is stopping they
    /// are left: `Stopping` is the last the app gets. The bus is held across the
    /// take, so that none is taken once the stop is in it.
    fn queue_opened(&mut self, bus: &Bus) {
        let opened = {
            let bus = bus.lock();
            if bus.retains("system/stopping") {
                return;
            }
            self.mailbox.as_ref().expect("connected at the Hello").take()
        };
        for update in opened {
            if let Update::Conduit { app, socket, .. } = &update
                && self.app.grants.contains(&Grant::Microphone)
            {
                // Of urgent data there is none here: it is ready once the conduit ends, and no message wakes it.
                match socket.try_clone().and_then(|end| AsyncFd::with_interest(end, Interest::PRIORITY)) {
                    Ok(end) => self.listening.push(end),
                    Err(e) => {
                        error!("App {} is given no conduit to {app}, whose end would go unseen: {e}", self.app.name);
                        continue;
                    }
                }
            }
            self.queue(update);
        }
    }

    /// `msg` as one datagram, or none, logged, if it is over the limit: the app
    /// would refuse it, and it is never cut.
    fn datagram(&self, msg: &ToUser) -> Option<Datagram<ToUser>> {
        Datagram::new(msg).inspect_err(|e| error!("Not sent to app {}: {e}", self.app.name)).ok()
    }

    /// `update` as one datagram, with what goes with it: a device announced is
    /// opened and held, and goes as `Input`, for one, with its descriptor; one
    /// taken back is dropped before the event goes out. None if it is not to be
    /// sent:
    ///
    /// - an event of a kind the app was not granted;
    /// - a message over the limit, which the app would refuse and is never cut;
    /// - a device that cannot be opened, which is not announced (without the folder, the
    ///   root still is);
    /// - a device the app was not given, which is not taken back;
    /// - glasses announced again whose file the app can go on with, or that are unplugged, as `Removed` will tell.
    ///
    /// A device whose announcement does not encode (over `MAX_LEN`, a bug of this
    /// build, or `EMFILE` as its descriptor is copied) is not held, and the one it
    /// replaces is gone already, but for one that stays. That is only logged, and not
    /// tried again: the state after a `Lagged` would fail the same way.
    fn outgoing(&mut self, update: Update) -> Option<Datagram<ToUser>> {
        // First: an app not granted a card must not open it, which would make it
        // the card's master.
        if let Update::Event(event) = &update
            && let Some(grant) = event_needs(event)
            && !self.app.grants.contains(&grant)
        {
            return None;
        }
        if let Some(device) = taken(&update) {
            if !self.held.get(&device)?.stays() {
                self.held.remove(&device);
            }
        }
        let (update, held) = match update {
            Update::Event(Event::Input(input::Event::DeviceAdded(info))) => {
                let (held, fd) = self.give(Device::Input(info.id))?;
                (Update::Input { info, fd }, held)
            }
            Update::Event(Event::Display(display::Event::Ready(info))) => {
                let (held, lease) = self.give(Device::Card(info.card.clone()))?;
                (Update::Display { info, lease }, held)
            }
            Update::Event(Event::Glasses(glasses::Event::Added(info))) => {
                let device = Device::Glasses(info.name.clone());
                if self.held.get(&device).is_some_and(|held| !(self.lost)(&held.file)) {
                    return None;
                }
                let (held, fd) = self.give(device)?;
                (Update::Glasses { info, fd }, held)
            }
            Update::Event(Event::Sound(sound::Event::Added(info))) => {
                let (held, fd) = self.give(Device::Sound(info.id))?;
                (Update::Sound { info, fd }, held)
            }
            Update::Event(Event::Storage(storage::Event::Root(root))) if self.app.grants.contains(&Grant::Keep) => {
                match self.give(Device::Folder(self.app.name.clone())) {
                    Some((held, folder)) => (Update::Folder { root, folder }, held),
                    None => (Update::Event(storage::Event::Root(root).into()), None),
                }
            }
            update => (update, None),
        };
        // One that cannot be announced is dropped, not held.
        let datagram = self.datagram(&ToUser::Update(update))?;
        if let Some(held) = held {
            self.held.insert(held.device.clone(), held);
        }
        Some(datagram)
    }

    /// Opens `device` for the app: the file to hold, and the descriptor to send.
    /// What it replaces is dropped first: an input device's number may be
    /// another's by now, and a card's second open would not be its master. One that
    /// stays is held on whatever comes of this, and only a copy of it is given.
    fn give(&mut self, device: Device) -> Option<(Option<Held>, OwnedFd)> {
        let app = &self.app.name;
        let opened = match self.held.get(&device).filter(|held| held.stays()) {
            Some(held) => held.file.try_clone().map(|sent| (None, sent)),
            None => {
                self.held.remove(&device);
                (self.open)(&device)
                    .map(|(file, sent)| (Some(Held { app: app.clone(), device: device.clone(), file }), sent))
            }
        };
        opened.inspect_err(|e| warn!("App {app} is not given {device}: {e}")).ok()
    }
}

/// The device `update` takes back from the app, if any.
fn taken(update: &Update) -> Option<Device> {
    match update {
        Update::Event(Event::Input(input::Event::DeviceRemoved(id))) => Some(Device::Input(*id)),
        Update::Event(Event::Display(display::Event::Lost { card })) => Some(Device::Card(card.clone())),
        Update::Event(Event::Glasses(glasses::Event::Removed { name })) => Some(Device::Glasses(name.clone())),
        Update::Event(Event::Sound(sound::Event::Removed(id))) => Some(Device::Sound(*id)),
        _ => None,
    }
}

/// The grant an app needs to get `event`, if any.
fn event_needs(event: &Event) -> Option<Grant> {
    match event {
        Event::Display(_) => Some(Grant::Display),
        Event::Input(_) => Some(Grant::Input),
        Event::Glasses(_) => Some(Grant::Glasses),
        Event::Sound(sound::Event::Added(sound::StreamInfo { id, .. }) | sound::Event::Removed(id)) => {
            Some(id.way.into())
        }
        Event::Sound(_) => Some(Grant::Loudness),
        Event::Wifi(_) => Some(Grant::Wifi),
        Event::Battery(_) => Some(Grant::Power),
        Event::System(_) | Event::Storage(_) | Event::Network(_) | Event::Apps(_) => None,
    }
}

/// Whether `update` is the last: the system is stopping. It is also the state then,
/// so that an app that lagged gets it too.
fn stops(update: &Update) -> bool {
    matches!(update, Update::Event(Event::System(system::Event::Stopping)))
}

/// Waits until one of these `ends` of conduits sees the other close.
async fn one_ended(ends: &[AsyncFd<OwnedFd>]) {
    poll_fn(|cx| match ends.iter().any(|end| end.poll_read_ready(cx).is_ready()) {
        true => Poll::Ready(()),
        false => Poll::Pending,
    })
    .await
}

/// Waits until the socket takes `datagram`; never, if there is none.
async fn send_when_writable(conduit: &AsyncFd<SystemEnd>, datagram: Option<&Datagram<ToUser>>) -> Result<(), Error> {
    let Some(datagram) = datagram else { return std::future::pending().await };
    send_datagram(conduit, datagram).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        io::{IoSlice, Write},
        iter,
        mem::MaybeUninit,
        os::fd::{AsFd, BorrowedFd},
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
        time::Duration,
    };

    use conduits::{DecodeError, Message, encode};
    use qdos::{AppEnd, apps, battery, sound::Way, wifi};
    use rustix::fs::{CWD, FileType, Mode, OFlags, mknodat};
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, Shutdown, sendmsg, shutdown};
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    use tokio::{task::JoinHandle, time::timeout};

    use super::super::{
        AboutSleep, AboutWifi,
        mailboxes::tests::{AppToApp, app, closed, conduit, joined, name},
    };
    use crate::system::stopping;

    /// The app's end, and the descriptors it received, in their order.
    struct Peer {
        conduit: AsyncFd<AppEnd>,
        fds: RefCell<Vec<OwnedFd>>,
    }

    /// Every grant there is.
    const ALL: [Grant; 13] = [
        Grant::Display,
        Grant::Input,
        Grant::Power,
        Grant::Network,
        Grant::Gpu,
        Grant::Glasses,
        Grant::Microphone,
        Grant::Speaker,
        Grant::Say,
        Grant::World,
        Grant::Keep,
        Grant::Wifi,
        Grant::Loudness,
    ];

    fn pair(open: Open, granted: &[Grant]) -> (Connection, Peer) {
        connected(open, granted, watch::channel(Essential::of(&[])).0)
    }

    /// The app `test`, which tells `essential` when it is ready, and has no conduits.
    fn connected(open: Open, granted: &[Grant], essential: watch::Sender<Essential>) -> (Connection, Peer) {
        let app = App { grants: granted.to_vec(), ..app("test", &[]) };
        connection(open, app, essential, Mailboxes::new(&[]))
    }

    /// `app`'s connection, which takes its mailbox among `mailboxes`, and the app's end.
    fn connection(
        open: Open,
        app: App,
        essential: watch::Sender<Essential>,
        mailboxes: Mailboxes,
    ) -> (Connection, Peer) {
        let (ours, theirs) = SystemEnd::pair().unwrap();
        let peer = Peer { conduit: AsyncFd::new(theirs).unwrap(), fds: RefCell::default() };
        (Connection::new(ours, open, app, essential, mailboxes).unwrap(), peer)
    }

    /// The writing end of each pipe an opener of `pipes` handed out as a held
    /// file, and the device it was for.
    type Opened = Arc<Mutex<Vec<(Device, io::PipeWriter)>>>;

    /// An opener that hands out, for every device but the `broken`, the reading
    /// end of a new pipe as the held file, and keeps the writing end. It sends a
    /// copy of that file for an input device, and for a card the reading end of
    /// another pipe, as a lease is another open file. As the kernel would, it
    /// fails a card whose last held file is still open: it has a master; and a sound
    /// stream of which any copy is: it is busy. A stream's pipe is a named one, whose
    /// name goes with the device, as a node's. It cannot
    /// revoke a pipe: these tests show which copies are left open, not that a
    /// revoke works.
    fn pipes(broken: &[Device]) -> (Open, Opened) {
        let (opened, broken) = (Opened::default(), broken.to_vec());
        let keep = opened.clone();
        let open = move |device: &Device| {
            if broken.contains(device) {
                return Err(io::ErrorKind::NotFound.into());
            }
            let mut opened = keep.lock().unwrap();
            let once = matches!(device, Device::Card(_) | Device::Sound(_));
            let last = opened.iter_mut().rev().find(|(d, _)| once && d == device);
            if last.is_some_and(|(_, writer)| !closed_soon(writer)) {
                return Err(io::Error::other("it has a master, or is busy"));
            }
            let (file, writer): (OwnedFd, io::PipeWriter) = match device {
                Device::Sound(id) => {
                    let node = node(*id);
                    std::fs::create_dir_all(node.parent().unwrap())?;
                    let _ = std::fs::remove_file(&node);
                    mknodat(CWD, &node, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0)?;
                    let flags = OFlags::NONBLOCK | OFlags::CLOEXEC;
                    let open = |way| rustix::fs::open(&node, way | flags, Mode::empty());
                    (open(OFlags::RDONLY)?, open(OFlags::WRONLY)?.into())
                }
                _ => io::pipe().map(|(file, writer)| (file.into(), writer))?,
            };
            let sent = match device {
                Device::Card(_) => io::pipe()?.0.into(),
                _ => file.try_clone()?,
            };
            opened.push((device.clone(), writer));
            Ok((file, sent))
        };
        (Box::new(open), opened)
    }

    /// The named pipe that stands for the stream `id`: a test uses cards of its own.
    fn node(id: sound::StreamId) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../target/test-{id}"))
    }

    /// Whether a copy of the pipe's reading end is still open: a write fails
    /// with `EPIPE` once none is.
    fn read_end_open(writer: &mut io::PipeWriter) -> bool {
        match writer.write(&[0]) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => false,
            Err(e) => panic!("{e}"),
        }
    }

    /// Whether no copy of the pipe's reading end is left within a second: a
    /// test that spawns a process, running beside, holds a copy of every
    /// descriptor from its fork to its exec.
    fn closed_soon(writer: &mut io::PipeWriter) -> bool {
        for _ in 0..100 {
            if !read_end_open(writer) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Requires, for each pipe handed out, whether a copy of its reading end is
    /// still open; one that is to be closed is given a second, as by `closed_soon`.
    fn assert_read_ends(opened: &Opened, expected: &[bool]) {
        let mut opened = opened.lock().unwrap();
        let open: Vec<_> = (opened.iter_mut().zip(expected))
            .map(|((_, writer), &open)| if open { read_end_open(writer) } else { !closed_soon(writer) })
            .collect();
        assert_eq!((open.as_slice(), opened.len()), (expected, expected.len()));
    }

    /// A connection served in a task, as the watcher does, with devices from
    /// `pipes(broken)`, and the requests that reach the system.
    struct Test {
        bus: Bus,
        rx: mpsc::Receiver<Outcome>,
        about_wifi: mpsc::Receiver<AboutWifi>,
        about_sleep: mpsc::Receiver<AboutSleep>,
        opened: Opened,
        peer: Peer,
        served: JoinHandle<Result<(), Fault>>,
    }

    /// The test of an app granted all there is.
    fn setup(broken: &[Device]) -> Test {
        granted(&ALL, broken)
    }

    fn granted(granted: &[Grant], broken: &[Device]) -> Test {
        served(App { grants: granted.to_vec(), ..app("test", &[]) }, broken, &Mailboxes::new(&[]))
    }

    /// `app`, which takes its mailbox among `mailboxes`, served on a bus of its own.
    fn served(app: App, broken: &[Device], mailboxes: &Mailboxes) -> Test {
        let (open, opened) = pipes(broken);
        let (bus, (stop, rx), (wifi, about_wifi)) = (Bus::new(16), mpsc::channel(1), mpsc::channel(ASKED));
        let (sleep, about_sleep) = mpsc::channel(1);
        let (connection, peer) = connection(open, app, watch::channel(Essential::of(&[])).0, mailboxes.clone());
        let served = serve(connection, &bus, &Requests { stop, wifi, sleep, ..nobody() });
        Test { bus, rx, about_wifi, about_sleep, opened, peer, served }
    }

    /// Takes no request.
    fn nobody() -> Requests {
        Requests {
            stop: mpsc::channel(1).0,
            wifi: mpsc::channel(1).0,
            sound: mpsc::channel(1).0,
            sleep: mpsc::channel(1).0,
        }
    }

    fn serve(mut connection: Connection, bus: &Bus, requests: &Requests) -> JoinHandle<Result<(), Fault>> {
        let (bus, requests) = (bus.clone(), requests.clone());
        tokio::spawn(async move { connection.serve(&bus, &requests).await })
    }

    /// An app that holds card0 and input devices 3 and 4, and has closed its
    /// copies of them.
    async fn holding() -> Test {
        let t = setup(&[]);
        ready(&t.bus, "card0");
        added(&t.bus, 3);
        added(&t.bus, 4);
        t.peer.hello();
        assert_eq!(t.peer.all().await, ["hello", "ready card0 +fd", "added 3 +fd", "added 4 +fd"]);
        t.peer.fds.borrow_mut().clear();
        t
    }

    impl Peer {
        /// Sends `datagram` as it is, with `fds`, as a broken app might: no app's end
        /// sends a descriptor.
        fn send(&self, datagram: &[u8], fds: &[BorrowedFd<'_>]) {
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            assert!(fds.is_empty() || control.push(SendAncillaryMessage::ScmRights(fds)));
            sendmsg(self.conduit.get_ref(), &[IoSlice::new(datagram)], &mut control, SendFlags::NOSIGNAL).unwrap();
        }

        fn say(&self, msg: &FromUser) {
            self.conduit.get_ref().send(msg).unwrap();
        }

        fn hello(&self) {
            self.say(&FromUser::Hello { version: VERSION });
        }

        fn request(&self, id: u32, power: Power) {
            self.say(&FromUser::Request { id, request: Request::Power(power) });
        }

        fn ready(&self) {
            self.say(&FromUser::Ready);
        }

        /// Closes the app's end, as the app does when it ends. It is shut down
        /// first: a test that spawns a process, running beside, holds a copy of
        /// every descriptor from its fork to its exec.
        fn close(self) {
            shutdown(self.conduit.get_ref(), Shutdown::Both).unwrap();
        }

        /// The next message, in short, if one comes soon: `closed` at the end.
        /// The descriptor that came in it adds ` +fd`, and is kept.
        async fn next(&self) -> Option<String> {
            let received = timeout(Duration::from_millis(300), recv(&self.conduit)).await.ok()?;
            let msg = match received {
                Ok(msg) => msg,
                Err(Error::Closed) => return Some("closed".into()),
                Err(e) => panic!("{e}"),
            };
            let short = short(&msg);
            let ToUser::Update(
                Update::Input { fd, .. }
                | Update::Display { lease: fd, .. }
                | Update::Glasses { fd, .. }
                | Update::Sound { fd, .. }
                | Update::Conduit { socket: fd, .. }
                | Update::Folder { folder: fd, .. },
            ) = msg
            else {
                return Some(short);
            };
            self.fds.borrow_mut().push(fd);
            Some(short + " +fd")
        }

        /// The messages until none comes.
        async fn all(&self) -> Vec<String> {
            let mut all = Vec::new();
            while all.last().is_none_or(|msg| msg != "closed")
                && let Some(msg) = self.next().await
            {
                all.push(msg);
            }
            all
        }
    }

    fn short(msg: &ToUser) -> String {
        let update = match msg {
            ToUser::Hello { version: VERSION } => return "hello".into(),
            ToUser::Hello { version } => return format!("hello {version}"),
            ToUser::Update(update) => update,
        };
        match update {
            Update::Reply { id, reply } => format!("reply {id} {reply:?}"),
            Update::Lagged => "lagged".into(),
            Update::Input { info, .. } => format!("added {}", info.id.0),
            Update::Display { info, .. } => format!("ready {}", info.card),
            Update::Glasses { info, .. } => format!("glasses {}", info.name),
            Update::Sound { info, .. } => format!("sound {}", info.id),
            Update::Conduit { app, .. } => format!("opened {app}"),
            Update::Folder { root, .. } => format!("folder on {}", root.part.name),
            Update::Event(Event::Storage(storage::Event::Root(root))) => format!("root {}", root.part.name),
            Update::Event(Event::Glasses(glasses::Event::Removed { name })) => format!("unplugged {name}"),
            Update::Event(Event::Sound(sound::Event::Removed(id))) => format!("silent {id}"),
            Update::Event(Event::System(event)) => format!("{event:?}"),
            Update::Event(Event::Display(display::Event::Lost { card })) => format!("lost {card}"),
            Update::Event(Event::Display(display::Event::ConnectorChanged(c))) => format!("changed {}", c.name),
            Update::Event(Event::Input(input::Event::DeviceRemoved(id))) => format!("removed {}", id.0),
            Update::Event(Event::Wifi(wifi::Event::Joined { .. })) => "in a network".into(),
            Update::Event(Event::Apps(apps::Event::Running(app))) => format!("running {app}"),
            Update::Event(Event::Apps(apps::Event::Ended(app))) => format!("ended {app}"),
            Update::Event(event) => format!("{event:?}"),
        }
    }

    fn in_network(bus: &Bus) {
        let (interface, name) = ("wlan0".into(), b"net".to_vec().try_into().unwrap());
        bus.lock().retain("wifi/wlan0/joined", wifi::Event::Joined { interface, name });
    }

    fn added(bus: &Bus, id: u32) {
        let (name, kind) = (String::new(), input::DeviceKind::Other);
        let info = input::DeviceInfo { id: input::DeviceId(id), name, kind, glasses: None };
        bus.lock().retain(format!("input/event{id}"), input::Event::DeviceAdded(info));
    }

    fn removed(bus: &Bus, id: u32) {
        bus.lock().forget(&format!("input/event{id}"), input::Event::DeviceRemoved(input::DeviceId(id)));
    }

    fn ready(bus: &Bus, card: &str) {
        let info = display::DisplayInfo { card: card.into(), connectors: vec![] };
        bus.lock().retain(format!("display/{card}"), display::Event::Ready(info));
    }

    fn lost(bus: &Bus, card: &str) {
        bus.lock().forget(&format!("display/{card}"), display::Event::Lost { card: card.into() });
    }

    fn plugged(bus: &Bus, name: &str) {
        let info = glasses::GlassesInfo { name: name.into(), vendor: 0x3318, product: 0x0432 };
        bus.lock().retain(format!("glasses/{name}"), glasses::Event::Added(info));
    }

    fn unplugged(bus: &Bus, name: &str) {
        bus.lock().forget(&format!("glasses/{name}"), glasses::Event::Removed { name: name.into() });
    }

    fn stream(card: u32, way: Way) -> sound::StreamId {
        sound::StreamId { card, device: 0, way }
    }

    fn sounds(bus: &Bus, id: sound::StreamId) {
        let info = sound::StreamInfo { id, glasses: None };
        bus.lock().retain(format!("sound/{id}"), sound::Event::Added(info));
    }

    fn silent(bus: &Bus, id: sound::StreamId) {
        bus.lock().forget(&format!("sound/{id}"), sound::Event::Removed(id));
    }

    /// `times` events that give or take back nothing.
    fn changed(bus: &Bus, times: usize) {
        let info = display::ConnectorInfo { name: "Virtual-1".into(), connected: true, preferred_mode: None };
        (0..times).for_each(|_| bus.lock().publish(display::Event::ConnectorChanged(info.clone())));
    }

    fn system_ready(bus: &Bus) {
        bus.lock().retain("system/ready", system::Event::Ready);
    }

    fn mounted(bus: &Bus) {
        let part = storage::PartInfo { name: "vda6".into(), dev_path: "/dev/vda6".into(), size_bytes: 0 };
        let (label, fs_uuid, mount_point) = ("data".into(), String::new(), "/qdos".into());
        bus.lock().retain("storage/root", storage::Event::Root(storage::MountInfo { part, label, fs_uuid, mount_point }));
    }

    fn running(bus: &Bus, app: &str) {
        bus.lock().retain(format!("apps/{app}"), apps::Event::Running(name(app)));
    }

    fn ended(bus: &Bus, app: &str) {
        bus.lock().retain(format!("apps/{app}"), apps::Event::Ended(name(app)));
    }

    /// Fills the socket of an app that reads nothing meanwhile.
    async fn flood(bus: &Bus) {
        for _ in 0..10_000 {
            changed(bus, 1);
            tokio::task::yield_now().await;
        }
    }

    /// The events sent between the subscription and the snapshot are in it, and
    /// are not sent again: the state is never followed by an older event.
    #[tokio::test]
    async fn no_event_older_than_the_state_follows_it() {
        let bus = Bus::new(16);
        let (mut connection, peer) = pair(pipes(&[]).0, &ALL);
        connection.events = Some(bus.subscribe());
        connection.mailbox = Some(connection.mailboxes.connect(&name("test")));
        ready(&bus, "card0");
        lost(&bus, "card0");
        connection.queue_state(&bus);
        ready(&bus, "card1");
        let served = serve(connection, &bus, &nobody());

        assert_eq!(peer.all().await, ["ready card1 +fd"]);
        served.abort();
    }

    /// Events the bus dropped bring `Lagged` and the state: its receiver holds 16
    /// events, and the task runs only once all 20 are sent. At `Lagged` every
    /// device held is dropped, one whose removal was among the events lost too,
    /// and the state opens each device afresh: the old one could be another device
    /// by now. A card's old file is closed before its new one is opened, which the
    /// opener requires.
    #[tokio::test]
    async fn events_the_bus_dropped_bring_lagged_then_the_state_which_opens_every_device_again() {
        let t = holding().await;
        removed(&t.bus, 4);
        changed(&t.bus, 20);
        ready(&t.bus, "card1");
        assert_eq!(t.peer.all().await, ["lagged", "ready card0 +fd", "ready card1 +fd", "added 3 +fd"]);
        t.peer.fds.borrow_mut().clear();
        assert_read_ends(&t.opened, &[false, false, false, true, true, true]);
        stopping(&t.bus);
        assert_eq!(t.peer.all().await, ["Stopping", "closed"]);
        assert!(t.served.await.unwrap().is_ok());
    }

    /// The app reads nothing until the socket is full: the daemon does not
    /// wait for it, and drops events until it can send `Lagged` and the state.
    #[tokio::test]
    async fn events_a_full_socket_dropped_bring_lagged_then_the_state() {
        let t = setup(&[]);
        system_ready(&t.bus);
        t.peer.hello();
        flood(&t.bus).await;
        ready(&t.bus, "card1");
        stopping(&t.bus);

        let all = t.peer.all().await;
        let full = all.iter().position(|msg| msg == "lagged").expect("lagged");
        assert!(full > 100, "only {full} sent before the socket was full");
        assert_eq!(all[..2], ["hello", "Ready"]);
        assert!(all[2..full].iter().all(|msg| msg == "changed Virtual-1"));
        // The state as of the first event dropped; the bus then dropped the events
        // the app did not read in time, and the state is sent again, now with
        // `Stopping` in it.
        assert_eq!(all[full..], ["lagged", "Ready", "lagged", "ready card1 +fd", "Stopping", "closed"]);
        assert!(t.served.await.unwrap().is_ok());
    }

    /// Requests sent while the socket is full wait, unread, until what is queued
    /// is out: the daemon holds one reply at most.
    #[tokio::test]
    async fn requests_wait_while_the_socket_is_full() {
        let mut t = setup(&[]);
        system_ready(&t.bus);
        t.peer.hello();
        flood(&t.bus).await;
        t.peer.request(1, Power::Shutdown);
        t.peer.request(2, Power::Reboot);
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(t.rx.try_recv().is_err(), "a request was read while the socket was full");

        let all = t.peer.all().await;
        let full = all.iter().position(|msg| msg == "lagged").expect("lagged");
        let replies: Vec<_> = all.iter().enumerate().filter(|(_, msg)| msg.starts_with("reply")).collect();
        assert!(replies.iter().all(|(at, _)| *at > full), "{all:?}");
        // The system takes one request at a time.
        assert_eq!(replies.iter().map(|(_, msg)| msg.as_str()).collect::<Vec<_>>(), ["reply 1 Ok", "reply 2 Refused"]);
        assert_eq!(t.rx.try_recv(), Ok(Outcome::Stop));
        t.served.abort();
    }

    /// The stop came before the connection's task had sent what the bus has:
    /// it goes out up to `Stopping`, which is the last.
    #[tokio::test]
    async fn at_a_stop_what_was_not_sent_goes_out() {
        let cases: [(&[Grant], &[&str]); 2] = [
            (&ALL, &["hello", "ready card1 +fd", "Stopping", "closed"]),
            (&[Grant::Input], &["hello", "Stopping", "closed"]),
        ];
        for (granted, expected) in cases {
            let bus = Bus::new(16);
            let (mut connection, peer) = pair(pipes(&[]).0, granted);
            peer.hello();
            assert!(timeout(Duration::from_millis(100), connection.serve(&bus, &nobody())).await.is_err());
            ready(&bus, "card1");
            stopping(&bus);
            // The devices run until they are stopped, after this.
            ready(&bus, "card2");
            connection.finish();
            drop(connection);
            assert_eq!(peer.all().await, expected);
        }
    }

    /// An app gets the events and devices of the kinds it was granted and no other:
    /// in the state at its Hello, live, and in the state after `Lagged`, which 20
    /// events bring to its receiver of 16. Nothing it was not granted is opened for
    /// it. The events of the system and of the apps reach every app.
    #[tokio::test]
    async fn an_app_gets_only_what_it_was_granted() {
        let cases: [(&[Grant], [&[&str]; 3], usize); 8] = [
            (&[], [&["hello", "running ui", "Ready"], &["ended ui"], &["lagged", "ended ui", "Ready"]], 0),
            (
                &[Grant::Power],
                [
                    &["hello", "running ui", "Battery(OnCharger)", "Ready"],
                    &["Battery(Gone)", "ended ui"],
                    &["lagged", "ended ui", "Ready"],
                ],
                0,
            ),
            (
                &[Grant::Input],
                [
                    &["hello", "running ui", "added 3 +fd", "Ready"],
                    &["added 4 +fd", "removed 3", "ended ui"],
                    &["lagged", "ended ui", "added 4 +fd", "Ready"],
                ],
                3,
            ),
            (
                &[Grant::Display],
                [
                    &["hello", "running ui", "ready card0 +fd", "Ready"],
                    &["ready card1 +fd", "changed Virtual-1", "lost card0", "ended ui"],
                    &["lagged", "ended ui", "ready card1 +fd", "Ready"],
                ],
                3,
            ),
            (
                &[Grant::Glasses],
                [
                    &["hello", "running ui", "glasses 1-1 +fd", "Ready"],
                    &["glasses 1-2 +fd", "unplugged 1-1", "ended ui"],
                    &["lagged", "ended ui", "glasses 1-2 +fd", "Ready"],
                ],
                3,
            ),
            // One still there is sent again, not opened again.
            (
                &[Grant::Microphone],
                [
                    &["hello", "running ui", "sound pcmC0D0c +fd", "Ready"],
                    &["sound pcmC1D0c +fd", "silent pcmC0D0c", "ended ui"],
                    &["lagged", "ended ui", "sound pcmC1D0c +fd", "Ready"],
                ],
                2,
            ),
            (
                &[Grant::Speaker],
                [
                    &["hello", "running ui", "sound pcmC0D0p +fd", "Ready"],
                    &["silent pcmC0D0p", "ended ui"],
                    &["lagged", "ended ui", "Ready"],
                ],
                1,
            ),
            (
                &[Grant::Wifi],
                [
                    &["hello", "running ui", "Ready", "in a network"],
                    &["ended ui"],
                    &["lagged", "ended ui", "Ready", "in a network"],
                ],
                0,
            ),
        ];
        for (granted, [initial, live, lagged], opened) in cases {
            let t = self::granted(granted, &[]);
            ready(&t.bus, "card0");
            added(&t.bus, 3);
            plugged(&t.bus, "1-1");
            sounds(&t.bus, stream(0, Way::Microphone));
            sounds(&t.bus, stream(0, Way::Speaker));
            system_ready(&t.bus);
            in_network(&t.bus);
            t.bus.lock().retain("battery", battery::Event::OnCharger);
            running(&t.bus, "ui");
            t.peer.hello();
            assert_eq!(t.peer.all().await, initial, "{granted:?}");
            ready(&t.bus, "card1");
            added(&t.bus, 4);
            plugged(&t.bus, "1-2");
            sounds(&t.bus, stream(1, Way::Microphone));
            changed(&t.bus, 1);
            removed(&t.bus, 3);
            unplugged(&t.bus, "1-1");
            silent(&t.bus, stream(0, Way::Microphone));
            silent(&t.bus, stream(0, Way::Speaker));
            lost(&t.bus, "card0");
            t.bus.lock().forget("battery", battery::Event::Gone);
            ended(&t.bus, "ui");
            assert_eq!(t.peer.all().await, live, "{granted:?}");
            changed(&t.bus, 20);
            assert_eq!(t.peer.all().await, lagged, "{granted:?}");
            assert_eq!(t.opened.lock().unwrap().len(), opened, "{granted:?}");
            t.served.abort();
        }
    }

    /// Glasses announced again are given anew, their old file closed first, only if the kernel took it its interfaces:
    /// not after the claim of the app's own file, which pushes another driver out and has them announced too.
    #[tokio::test]
    async fn glasses_that_were_reset_are_given_anew() {
        let (open, opened) = pipes(&[]);
        let (mut connection, _peer) = pair(open, &[Grant::Glasses]);
        let info = glasses::GlassesInfo { name: "1-1".into(), vendor: 0x3318, product: 0x0432 };
        for (lost, given, read_ends) in [
            (false, true, &[true][..]),
            (false, false, &[true]),
            (true, true, &[false, true]),
            (false, false, &[false, true]),
        ] {
            connection.lost = if lost { |_| true } else { |_| false };
            let sent = connection.outgoing(Update::Event(glasses::Event::Added(info.clone()).into()));
            assert_eq!(sent.is_some(), given);
            drop(sent);
            assert_read_ends(&opened, read_ends);
        }
    }

    /// A stream that stays is held on though a copy of it for the app fails, the first or
    /// the one its datagram holds, and comes again once there is room for them. The test
    /// uses up its process's descriptors, so it runs itself in one of its own.
    #[tokio::test]
    async fn a_sound_stream_is_held_on_without_room_for_a_copy() {
        const ALONE: &str = "QDOS_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let name = "app::connection::tests::a_sound_stream_is_held_on_without_room_for_a_copy";
            let mut alone = std::process::Command::new(std::env::current_exe().unwrap());
            let output = alone.args(["--exact", name]).env(ALONE, "1").output().unwrap();
            let output = String::from_utf8_lossy(&output.stdout);
            assert!(output.contains("1 passed"), "{output}");
            return;
        }
        let id = stream(8, Way::Microphone);
        let (open, opened) = pipes(&[]);
        let (mut connection, _peer) = pair(open, &[Grant::Microphone]);
        let mut sent = || {
            let info = sound::StreamInfo { id, glasses: None };
            connection.outgoing(Update::Event(sound::Event::Added(info).into())).is_some()
        };
        assert!(sent());
        let limit = Rlimit { current: Some(100), ..getrlimit(Resource::Nofile) };
        setrlimit(Resource::Nofile, limit).unwrap();
        let mut all: Vec<_> = std::iter::from_fn(|| opened.lock().unwrap()[0].1.try_clone().ok()).collect();
        assert_eq!([sent(), all.pop().is_some() && sent(), all.pop().is_some() && sent()], [false, false, true]);
        assert_read_ends(&opened, &[true]);
    }

    /// A busy sound stream does not open again, and nothing takes back the app's copy.
    /// While its node is there it comes again, after lost events, as the same open file,
    /// though the app still holds its copy. Once the node is gone, the daemon lets go of
    /// it, and the stream that comes next under its number is opened.
    #[tokio::test]
    async fn a_sound_stream_that_is_there_comes_again_as_the_same_file() {
        let id = stream(7, Way::Microphone);
        let t = granted(&[Grant::Microphone], &[]);
        sounds(&t.bus, id);
        t.peer.hello();
        assert_eq!(t.peer.all().await, ["hello", "sound pcmC7D0c +fd"]);
        // Taken back and announced afresh, as after lost uevents.
        silent(&t.bus, id);
        sounds(&t.bus, id);
        assert_eq!(t.peer.all().await, ["silent pcmC7D0c", "sound pcmC7D0c +fd"]);
        changed(&t.bus, 20);
        assert_eq!(t.peer.all().await, ["lagged", "sound pcmC7D0c +fd"]);
        assert_read_ends(&t.opened, &[true]);
        // Unplugged: the app lets go of its copies, and plugged in again.
        std::fs::remove_file(node(id)).unwrap();
        silent(&t.bus, id);
        assert_eq!(t.peer.all().await, ["silent pcmC7D0c"]);
        t.peer.fds.borrow_mut().clear();
        sounds(&t.bus, id);
        assert_eq!(t.peer.all().await, ["sound pcmC7D0c +fd"]);
        assert_read_ends(&t.opened, &[false, true]);
        // Its connection's end leaves only the app's copy.
        t.served.abort();
        let _ = t.served.await;
        assert_read_ends(&t.opened, &[false, true]);
        t.peer.fds.borrow_mut().clear();
        assert_read_ends(&t.opened, &[false, false]);
    }

    /// Without `power` a request is refused, and does not reach the system.
    #[tokio::test]
    async fn without_power_a_request_is_refused() {
        let mut t = granted(&[Grant::Display, Grant::Input], &[]);
        t.peer.hello();
        t.peer.request(1, Power::Shutdown);
        t.peer.request(2, Power::Reboot);
        t.peer.request(3, Power::Sleep);
        assert_eq!(t.peer.all().await, ["hello", "reply 1 Refused", "reply 2 Refused", "reply 3 Refused"]);
        assert!(t.rx.try_recv().is_err() && t.about_sleep.try_recv().is_err());
        t.served.abort();
    }

    /// A sleep is asked for apart, and answered once it is known whether it begins.
    #[tokio::test]
    async fn a_sleep_is_answered_later() {
        let mut t = granted(&[Grant::Power], &[]);
        t.peer.hello();
        t.peer.request(1, Power::Sleep);
        assert_eq!(t.peer.all().await, ["hello"]);
        let _ = t.about_sleep.try_recv().unwrap().answer.send(Reply::Ok);
        assert_eq!(t.peer.all().await, ["reply 1 Ok"]);
        t.peer.request(2, Power::Sleep);
        assert_eq!(t.peer.all().await.len(), 0);
        drop(t.about_sleep.try_recv());
        assert_eq!(t.peer.all().await, ["reply 2 Refused"]);
        t.served.abort();
    }

    /// Any app may ask for a file; the system lets the user choose none yet, and says so.
    #[tokio::test]
    async fn a_file_needs_no_grant_but_there_is_no_picker() {
        let t = granted(&[], &[]);
        t.peer.hello();
        t.peer.say(&FromUser::Request { id: 1, request: Request::File(Default::default()) });
        assert_eq!(t.peer.all().await, ["hello", "reply 1 File(Err(NoPicker))"]);
        t.served.abort();
    }

    #[tokio::test]
    async fn shutdown_and_reboot_reach_the_system_and_are_answered() {
        let mut t = setup(&[]);
        t.peer.hello();
        t.peer.request(7, Power::Shutdown);
        assert_eq!(t.peer.all().await, ["hello", "reply 7 Ok"]);
        assert_eq!(t.rx.try_recv(), Ok(Outcome::Stop));
        t.peer.request(8, Power::Reboot);
        assert_eq!(t.peer.all().await, ["reply 8 Ok"]);
        assert_eq!(t.rx.try_recv(), Ok(Outcome::Reboot));
        // The system takes one at a time: the next is refused while it waits.
        t.peer.request(9, Power::Reboot);
        t.peer.request(10, Power::Shutdown);
        assert_eq!(t.peer.all().await, ["reply 9 Ok", "reply 10 Refused"]);
        drop(t.rx);
        t.peer.request(11, Power::Shutdown);
        assert_eq!(t.peer.all().await, ["reply 11 Refused"]);
        t.served.abort();
    }

    /// Each is answered once its answer is there, up to four at a time. One that nobody answers is
    /// refused, as is an app without the grant.
    #[tokio::test]
    async fn requests_about_wifi_are_answered_later() {
        let list = |t: &Test, id| t.peer.say(&FromUser::Request { id, request: Request::Wifi(wifi::Request::List) });
        let mut t = granted(&[Grant::Network], &[]);
        t.peer.hello();
        list(&t, 1);
        assert_eq!(t.peer.all().await, ["hello", "reply 1 Refused"]);
        assert!(t.about_wifi.try_recv().is_err());
        t.served.abort();

        let mut t = granted(&[Grant::Wifi], &[]);
        t.peer.hello();
        (1..=5).for_each(|id| list(&t, id));
        assert_eq!(t.peer.all().await, ["hello", "reply 5 Refused"]);
        let mut asked: Vec<_> = iter::from_fn(|| t.about_wifi.try_recv().ok()).collect();
        assert_eq!(asked.len(), 4);
        asked.remove(1).answer.send(Reply::Ok).unwrap();
        assert_eq!(t.peer.all().await, ["reply 2 Ok"]);
        drop(asked.remove(0));
        assert_eq!(t.peer.all().await, ["reply 1 Refused"]);
        t.served.abort();
    }

    /// `Ready` takes the app off those waited for, if it is one of them, and is not
    /// answered; a second changes nothing. The reply to the request after each
    /// shows it was read.
    #[tokio::test]
    async fn ready_is_told_once_and_not_answered() {
        let cases = [("test", [true, false], vec![]), ("other", [false, false], vec![name("other")])];
        for (waited, changes, left) in cases {
            let (essential, mut rx) = watch::channel(Essential { waiting: [name(waited)].into(), failed: None });
            let (connection, peer) = connected(pipes(&[]).0, &[], essential);
            let served = serve(connection, &Bus::new(16), &nobody());
            peer.hello();
            assert_eq!(peer.all().await, ["hello"]);
            for (id, changed) in (1..).zip(changes) {
                peer.ready();
                peer.request(id, Power::Reboot);
                assert_eq!(peer.all().await, [format!("reply {id} Refused")], "{waited}");
                assert_eq!(rx.has_changed().unwrap(), changed, "{waited}: Ready {id}");
                rx.mark_unchanged();
            }
            assert_eq!(*rx.borrow(), Essential { waiting: left.into_iter().collect(), failed: None });
            served.abort();
        }
    }

    /// Each ends the connection, with the fault named, and reaches nothing.
    #[tokio::test]
    async fn a_forged_or_malformed_message_ends_the_connection() {
        let hello = encode(&FromUser::Hello { version: VERSION }).unwrap();
        let forged = encode(&ToUser::Update(Update::Lagged)).unwrap();
        let early = encode(&FromUser::Request { id: 1, request: Request::Power(Power::Reboot) }).unwrap();
        let ready = encode(&FromUser::Ready).unwrap();
        let newer = encode(&FromUser::Hello { version: VERSION + 1 }).unwrap();
        const OVER: usize = FromUser::MAX_LEN + 1;
        let cases: [(&[&[u8]], fn(&Fault) -> bool); 9] = [
            (&[&early], |f| matches!(f, Fault::NoHello)),
            (&[&ready], |f| matches!(f, Fault::NoHello)),
            (&[&newer], |f| matches!(f, Fault::Version(v) if *v == VERSION + 1)),
            (&[&hello, &hello], |f| matches!(f, Fault::SecondHello)),
            // It reads as a `Request` that is cut off.
            (&[&hello, &forged], |f| matches!(f, Fault::Received(Error::Decode(DecodeError::Invalid(_))))),
            (&[&[hello.as_slice(), &[0]].concat()], |f| {
                matches!(f, Fault::Received(Error::Decode(DecodeError::Trailing(1))))
            }),
            (&[&hello[..1]], |f| matches!(f, Fault::Received(Error::Decode(DecodeError::Invalid(_))))),
            (&[&[0; OVER]], |f| matches!(f, Fault::Received(Error::TooLarge { len: OVER, max: FromUser::MAX_LEN }))),
            (&[&hello, &[]], |f| matches!(f, Fault::Received(Error::Closed))),
        ];
        for (datagrams, expected) in cases {
            let mut t = setup(&[]);
            let mut events = t.bus.subscribe();
            for datagram in datagrams {
                t.peer.send(datagram, &[]);
            }
            let fault = t.served.await.unwrap().unwrap_err();
            assert!(expected(&fault), "{datagrams:?}: {fault}");
            assert!(t.rx.try_recv().is_err() && events.try_recv().is_err());
        }

        let t = setup(&[]);
        t.peer.hello();
        t.peer.close();
        // The daemon's Hello finds it closed.
        assert!(matches!(t.served.await.unwrap(), Err(Fault::NotSent(Error::Closed))));
    }

    /// An app that closes with the daemon's messages unread resets the connection:
    /// what it sent before it closed is still read, and its request is taken.
    #[tokio::test]
    async fn a_request_sent_before_a_reset_is_taken() {
        let mut t = setup(&[]);
        t.peer.hello();
        // The daemon's Hello has come, and is left unread.
        t.peer.conduit.readable().await.unwrap().retain_ready();
        t.peer.request(1, Power::Shutdown);
        t.peer.close();
        let fault = t.served.await.unwrap().unwrap_err();
        assert!(matches!(fault, Fault::NotSent(Error::Closed)), "{fault}");
        assert_eq!(t.rx.try_recv(), Ok(Outcome::Stop));
    }

    /// An app sends no descriptor: one sent with a message ends the connection, and
    /// is closed, not received nor kept past the connection: the last copy of a
    /// pipe's writing end goes, and its reading end ends.
    #[tokio::test]
    async fn a_descriptor_sent_with_a_message_ends_the_connection() {
        let t = setup(&[]);
        let (mut reader, writer) = io::pipe().unwrap();
        t.peer.send(&encode(&FromUser::Hello { version: VERSION }).unwrap(), &[writer.as_fd()]);
        drop(writer);
        let fault = t.served.await.unwrap().unwrap_err();
        assert!(matches!(fault, Fault::Received(Error::TooManyFds { max: 0 })), "{fault}");
        assert_eq!(io::Read::read(&mut reader, &mut [0; 1]).unwrap(), 0);
    }

    /// A device comes with its descriptor, in the state and after it, and nothing
    /// else comes with one: an input device's descriptor is a copy of the open file
    /// the opener gave, a card's is its lease, and the daemon keeps the card's
    /// file. Each held file is dropped before the device's removal goes out: once
    /// the app closes its copies, none is left. A card announced again gets a new
    /// lease, opened once its old file is closed, which the opener requires.
    #[tokio::test]
    async fn a_device_comes_with_its_descriptor_and_is_taken_back_before_its_removal_goes_out() {
        let t = setup(&[]);
        ready(&t.bus, "card0");
        added(&t.bus, 3);
        system_ready(&t.bus);
        t.peer.hello();
        assert_eq!(t.peer.all().await, ["hello", "ready card0 +fd", "added 3 +fd", "Ready"]);
        changed(&t.bus, 1);
        added(&t.bus, 4);
        ready(&t.bus, "card1");
        assert_eq!(t.peer.all().await, ["changed Virtual-1", "added 4 +fd", "ready card1 +fd"]);

        for input in [1, 2] {
            t.opened.lock().unwrap()[input].1.write_all(b"key").unwrap();
            let mut read = [0; 4];
            assert_eq!(rustix::io::read(&t.peer.fds.borrow()[input], &mut read), Ok(3));
            assert_eq!(&read[..3], b"key");
        }
        t.peer.fds.borrow_mut().clear();
        assert_read_ends(&t.opened, &[true; 4]);
        removed(&t.bus, 3);
        lost(&t.bus, "card0");
        assert_eq!(t.peer.all().await, ["removed 3", "lost card0"]);
        assert_read_ends(&t.opened, &[false, false, true, true]);
        ready(&t.bus, "card1");
        assert_eq!(t.peer.all().await, ["ready card1 +fd"]);
        assert_read_ends(&t.opened, &[false, false, true, false, true]);
        t.served.abort();
    }

    /// One that the opener fails is not announced, nor taken back; the changes of
    /// connectors still go out.
    #[tokio::test]
    async fn a_device_that_cannot_be_opened_is_not_announced() {
        let t = setup(&[Device::Input(input::DeviceId(4)), Device::Card("card1".into())]);
        added(&t.bus, 3);
        added(&t.bus, 4);
        ready(&t.bus, "card1");
        t.peer.hello();
        assert_eq!(t.peer.all().await, ["hello", "added 3 +fd"]);
        added(&t.bus, 4);
        changed(&t.bus, 1);
        removed(&t.bus, 4);
        lost(&t.bus, "card1");
        removed(&t.bus, 3);
        assert_eq!(t.peer.all().await, ["changed Virtual-1", "removed 3"]);
        assert_eq!(t.opened.lock().unwrap().len(), 1);
        t.served.abort();
    }

    /// The root comes to an app granted `keep` with its folder, in the state too, and anew
    /// after `Lagged`; to one without the grant, or whose folder cannot be opened, alone.
    #[tokio::test]
    async fn the_root_comes_with_the_apps_folder() {
        let folder = Device::Folder(name("test"));
        let cases: [(&[Grant], &[Device], &str, usize); 3] = [
            (&[Grant::Keep], &[], "folder on vda6 +fd", 3),
            (&[Grant::Power], &[], "root vda6", 0),
            (&[Grant::Keep], &[folder], "root vda6", 0),
        ];
        for (granted, broken, root, opened) in cases {
            let t = self::granted(granted, broken);
            mounted(&t.bus);
            t.peer.hello();
            assert_eq!(t.peer.all().await, ["hello", root]);
            mounted(&t.bus);
            assert_eq!(t.peer.all().await, [root]);
            changed(&t.bus, 20);
            assert_eq!(t.peer.all().await, ["lagged", root]);
            assert_eq!(t.opened.lock().unwrap().len(), opened);
            t.served.abort();
        }
    }

    /// A card whose `Ready` is over the limit is opened, and not held, as it is
    /// not announced.
    #[tokio::test]
    async fn a_device_announced_over_the_limit_is_not_held() {
        let t = setup(&[]);
        let connector = |i| display::ConnectorInfo { name: format!("DP-{i}"), connected: true, preferred_mode: None };
        let info = display::DisplayInfo { card: "card0".into(), connectors: (0..10_000).map(connector).collect() };
        t.bus.lock().retain("display/card0", display::Event::Ready(info));
        t.peer.hello();
        assert_eq!(t.peer.all().await, ["hello"]);
        assert_read_ends(&t.opened, &[false]);
        t.served.abort();
    }

    /// The device opened for a `DeviceAdded` or a `Ready` the full socket refused
    /// is dropped with it, by the `Lagged` that follows; the state opens the
    /// device again, and goes out once the app has read what filled its socket.
    #[tokio::test]
    async fn a_device_dropped_on_a_full_socket_is_not_held() {
        let cases: [(fn(&Bus), &str); 2] =
            [(|bus| added(bus, 3), "added 3 +fd"), (|bus| ready(bus, "card0"), "ready card0 +fd")];
        for (announce, announced) in cases {
            let (open, opened) = pipes(&[]);
            let bus = Bus::new(16);
            let (mut connection, peer) = pair(open, &ALL);
            let filler = ToUser::Update(Update::Reply { id: 0, reply: Reply::Ok });
            let mut filled = 0;
            while connection.conduit.get_ref().try_send(&filler).unwrap() == TrySend::Sent {
                filled += 1;
            }
            let mut events = bus.subscribe();
            announce(&bus);
            connection.send_event(events.try_recv().unwrap().1, &bus).unwrap();
            // `Lagged`, then the device.
            assert_eq!(connection.out.len(), 2);
            assert_read_ends(&opened, &[false, true]);

            assert!(filled > 0);
            assert_eq!(peer.all().await, vec!["reply 0 Ok"; filled]);
            connection.finish();
            assert_eq!(peer.all().await, ["lagged", announced]);
            peer.fds.borrow_mut().clear();
            drop(connection);
            assert_read_ends(&opened, &[false, false]);
        }
    }

    /// No device is held past the connection, whichever way it ends: a stop, a fault,
    /// the app closing its end.
    #[tokio::test]
    async fn no_device_is_held_past_the_connection() {
        for end in ["stop", "fault", "closed"] {
            let t = holding().await;
            assert_read_ends(&t.opened, &[true; 3]);
            match end {
                "stop" => stopping(&t.bus),
                "fault" => t.peer.hello(),
                _ => drop(t.peer),
            }
            let _ = t.served.await.unwrap();
            assert_read_ends(&t.opened, &[false; 3]);
        }
    }

    /// The apps `a`, `b` and `c`, of which `a` names a conduit to `b`, each served as
    /// by `up`, and their mailboxes.
    fn paired() -> (Mailboxes, [Test; 3]) {
        let apps = [app("a", &["b"]), app("b", &[]), app("c", &[])];
        let mailboxes = Mailboxes::new(&apps);
        let served = apps.map(|app| up(app, &mailboxes));
        (mailboxes, served)
    }

    /// `app`, which takes its mailbox among `mailboxes`, served on a bus of its own
    /// whose system is ready.
    fn up(app: App, mailboxes: &Mailboxes) -> Test {
        let t = served(app, &[], mailboxes);
        system_ready(&t.bus);
        t
    }

    /// `a` says Hello, then `b`: `a` gets the conduit as it comes, `b` before the
    /// state. Their ends.
    async fn opened(a: &Test, b: &Test) -> (AppToApp, AppToApp) {
        a.peer.hello();
        assert_eq!(a.peer.all().await, ["hello", "Ready"]);
        b.peer.hello();
        assert_eq!(b.peer.all().await, ["hello", "opened a +fd", "Ready"]);
        assert_eq!(a.peer.all().await, ["opened b +fd"]);
        (end(a), end(b))
    }

    /// The app's end of the conduit its last message came with.
    fn end(t: &Test) -> AppToApp {
        conduit(t.peer.fds.borrow_mut().pop().unwrap())
    }

    /// The two apps of a conduit get it, and no other app hears of it.
    #[tokio::test]
    async fn only_its_two_apps_get_a_conduit() {
        let (_, [a, b, c]) = paired();
        c.peer.hello();
        let (a_end, b_end) = opened(&a, &b).await;
        assert!(joined(&a_end, &b_end));
        assert_eq!(c.peer.all().await, ["hello", "Ready"]);
        assert!(c.peer.fds.borrow().is_empty());
    }

    /// An app with the microphone that hangs, and so reads nothing, is ended as soon as the other end of its
    /// conduit goes or lets go of it, whatever still waits to go out. Neither a message on it nor `Lagged` does that,
    /// nor does any other app end so, or one with the microphone and no conduit.
    #[tokio::test]
    async fn an_app_with_the_microphone_ends_with_its_conduit() {
        for (goes, floods) in [(true, false), (false, false), (false, true)] {
            let a = App { grants: vec![Grant::Microphone], ..app("a", &["b"]) };
            let alone = granted(&[Grant::Microphone], &[]);
            alone.peer.hello();
            let mailboxes = Mailboxes::new(&[a.clone(), app("b", &[])]);
            let (mut a, b) = (up(a, &mailboxes), up(app("b", &[]), &mailboxes));
            let (_a_end, b_end) = opened(&a, &b).await;
            b_end.send(&FromUser::Ready).unwrap();
            changed(&a.bus, 20);
            assert_eq!(a.peer.all().await, ["lagged", "Ready"]);
            if floods {
                flood(&a.bus).await;
            }
            assert!(timeout(Duration::from_millis(300), &mut a.served).await.is_err());
            if goes {
                drop(b_end);
            } else {
                shutdown(&b_end, Shutdown::Both).unwrap();
            }
            let ended = timeout(Duration::from_secs(1), a.served).await.expect("it goes on");
            assert!(matches!(ended.unwrap(), Err(Fault::LeftListening)));
            assert!(!b.served.is_finished() && !alone.served.is_finished());
        }
    }

    /// Whichever of the two ends, the other sees it, though the system has a copy of one end; and both get a new
    /// conduit as that one runs again, which ends neither.
    #[tokio::test]
    async fn an_app_with_the_microphone_gets_a_new_conduit() {
        let hears = App { grants: vec![Grant::Microphone], ..app("a", &["b"]) };
        let mailboxes = Mailboxes::new(&[hears.clone(), app("b", &[])]);
        let (a, b) = (up(hears.clone(), &mailboxes), up(app("b", &[]), &mailboxes));
        let (a_end, b_end) = opened(&a, &b).await;
        drop((a_end, a.peer));
        assert!(matches!(a.served.await.unwrap(), Err(Fault::Received(Error::Closed))));
        assert!(closed(&b_end));
        let a = up(hears, &mailboxes);
        a.peer.hello();
        assert_eq!(a.peer.all().await, ["hello", "opened b +fd", "Ready"]);
        assert_eq!(b.peer.all().await, ["opened a +fd"]);
        assert!(joined(&end(&a), &end(&b)) && !a.served.is_finished() && !b.served.is_finished());
    }

    /// When `b`'s run ends, `a` is sent nothing: its end reads the close, as the
    /// connections keep no copy of `b`'s, which has no microphone. A new run of `b` gets
    /// a new conduit, and so does `a`.
    #[tokio::test]
    async fn an_app_that_runs_again_gets_a_new_conduit() {
        let (mailboxes, [a, b, _]) = paired();
        let (old, b_end) = opened(&a, &b).await;
        drop((b_end, b.peer));
        assert!(matches!(b.served.await.unwrap(), Err(Fault::Received(Error::Closed))));
        assert!(closed(&old));
        assert!(a.peer.all().await.is_empty());

        let b = up(app("b", &[]), &mailboxes);
        b.peer.hello();
        assert_eq!(b.peer.all().await, ["hello", "opened a +fd", "Ready"]);
        assert_eq!(a.peer.all().await, ["opened b +fd"]);
        assert!(joined(&end(&a), &end(&b)));
    }

    /// A conduit is not an event: at `Lagged` it stays, and neither app hears of it.
    #[tokio::test]
    async fn at_lagged_a_conduit_stays() {
        let (_, [a, b, _]) = paired();
        let (a_end, b_end) = opened(&a, &b).await;
        changed(&a.bus, 20);
        assert_eq!(a.peer.all().await, ["lagged", "Ready"]);
        assert!(b.peer.all().await.is_empty());
        assert!(joined(&a_end, &b_end));
    }

    /// An app at the other end whose socket is full holds back nothing of the app's.
    #[tokio::test]
    async fn a_full_other_app_does_not_hold_the_app_back() {
        let (_, [a, b, _]) = paired();
        b.peer.hello();
        flood(&b.bus).await;
        a.peer.hello();
        assert_eq!(a.peer.all().await, ["hello", "opened b +fd", "Ready"]);
    }

    /// An app that says its Hello once the system is stopping gets no conduit,
    /// though the app at the other end is connected: `Stopping` is the last it gets.
    #[tokio::test]
    async fn once_the_system_is_stopping_no_conduit_goes_out() {
        let mailboxes = Mailboxes::new(&[app("a", &["b"]), app("b", &[])]);
        let _b = mailboxes.connect(&name("b"));
        let a = served(app("a", &["b"]), &[], &mailboxes);
        stopping(&a.bus);
        a.peer.hello();
        assert_eq!(a.peer.all().await, ["hello", "Stopping", "closed"]);
    }

    /// A new conduit is queued until the system is stopping, and is left from then
    /// on: `Stopping` is the last the app gets.
    #[tokio::test]
    async fn once_the_system_is_stopping_no_conduit_is_queued() {
        let mailboxes = Mailboxes::new(&[app("a", &["b"]), app("b", &[])]);
        let essential = watch::channel(Essential::of(&[])).0;
        let (mut connection, _peer) = connection(pipes(&[]).0, app("a", &["b"]), essential, mailboxes.clone());
        connection.mailbox = Some(mailboxes.connect(&name("a")));
        let bus = Bus::new(16);
        let b = mailboxes.connect(&name("b"));
        connection.queue_opened(&bus);
        assert_eq!(connection.out.len(), 1);
        connection.out.clear();
        drop(b);
        stopping(&bus);
        let _b = mailboxes.connect(&name("b"));
        connection.queue_opened(&bus);
        assert!(connection.out.is_empty());
    }
}
