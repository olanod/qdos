//! An app's connection: one message per datagram, as `system-api` has them. The
//! app is less privileged than the daemon, so whatever it sends is checked, and
//! nothing it does or fails to do can block the daemon or make it hold more than
//! the bus's capacity of events.
//!
//! An app gets no event of a kind it was not granted. Each input device goes to an
//! app granted `input` as a descriptor, sent with its `DeviceAdded`, and each display
//! card to one granted `display` as a lease, sent with its `Ready`. The connection
//! holds an open file of each to take it back.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    io::{self, IoSlice},
    mem::MaybeUninit,
    os::fd::{AsFd, OwnedFd},
};

use qdos_system_api::{
    DecodeError, Event, FromUser, MAX_FROM_USER, MAX_TO_USER, Reply, Request, ToUser, VERSION,
    apps::{App, Grant, Name},
    decode, display, encode, input, system,
};
use rustix::net::{self, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{
        broadcast::{
            Receiver,
            error::{RecvError, TryRecvError},
        },
        mpsc, watch,
    },
};
use tracing::{error, info, warn};

use super::Essential;
use crate::bus::{Bus, Sent};

/// A device an app can be given.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Device {
    Input(input::DeviceId),
    Card(String),
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Device::Input(id) => write!(f, "input event{}", id.0),
            Device::Card(card) => write!(f, "display {card}"),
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
struct Held {
    app: Name,
    device: Device,
    file: OwnedFd,
}

impl Drop for Held {
    fn drop(&mut self) {
        // A card's lease ends as its file closes, after this.
        let Device::Input(id) = &self.device else { return };
        match rusty_input::revoke(&self.file) {
            // Already revoked, or the device is gone: no copy can read it.
            Ok(()) | Err(rusty_input::Error::Disconnected) => {}
            Err(e) => warn!("Revoking app {}'s input event{} failed: {e}", self.app, id.0),
        }
    }
}

/// A message as one datagram, and the descriptor sent with it.
type Datagram = (Vec<u8>, Option<OwnedFd>);

/// Why the daemon gave up on the app.
#[derive(Debug)]
pub enum Fault {
    Closed,
    Oversized(usize),
    Undecodable(DecodeError),
    NoHello,
    Version(u32),
    SecondHello,
    Io(io::Error),
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fault::Closed => write!(f, "closed its connection"),
            Fault::Oversized(len) => write!(f, "sent a message of {len} bytes, over {MAX_FROM_USER}"),
            Fault::Undecodable(e) => write!(f, "sent a message that does not decode: {e}"),
            Fault::NoHello => write!(f, "sent a message before its Hello"),
            Fault::Version(version) => write!(f, "speaks version {version}, not {VERSION}"),
            Fault::SecondHello => write!(f, "sent a second Hello"),
            Fault::Io(e) => write!(f, "broke its connection: {e}"),
        }
    }
}

/// The daemon's end of an app's connection.
pub struct Connection {
    socket: AsyncFd<OwnedFd>,
    /// The events since the Hello; before it, the app gets none.
    events: Option<Receiver<Sent>>,
    /// The sequence number of the last state sent: the events up to it are in it.
    since: u64,
    /// Datagrams that must go out, in order, before any further event: `Hello`, a
    /// reply, `Lagged` and the state. While any is queued nothing more is read
    /// from the app or the bus, so this holds one reply or one state at most.
    out: VecDeque<Datagram>,
    /// `Stopping` is queued: once it is out, there is nothing more to send.
    stopping: bool,
    /// The devices the app holds, or is about to. One is opened when its
    /// `DeviceAdded` or `Ready` is about to go out, and none is held past its
    /// event: it is dropped before its `DeviceRemoved` or `Lost` goes out,
    /// when the event is dropped, at `Lagged`, and at the connection's end.
    held: HashMap<Device, Held>,
    open: Open,
    /// The app, and what its distro grants it.
    app: App,
    /// Where it says when the app is ready.
    essential: watch::Sender<Essential>,
}

impl Drop for Connection {
    /// What it holds is dropped before the socket closes: the app learns of
    /// the end from its socket, and finds its devices taken back by then.
    fn drop(&mut self) {
        self.held.clear();
    }
}

impl Connection {
    pub fn new(socket: OwnedFd, open: Open, app: App, essential: watch::Sender<Essential>) -> io::Result<Self> {
        Ok(Connection {
            socket: AsyncFd::new(socket)?,
            events: None,
            since: 0,
            out: VecDeque::new(),
            stopping: false,
            held: HashMap::new(),
            open,
            app,
            essential,
        })
    }

    /// Serves the app: its Hello, then its requests, its `Ready` and the events.
    /// Returns once `Stopping` is out, or why the app cannot be served.
    pub async fn serve(&mut self, bus: &Bus, requests: &mpsc::Sender<Request>) -> Result<(), Fault> {
        if self.events.is_none() {
            match recv(&self.socket).await? {
                FromUser::Hello { version: VERSION } => {}
                FromUser::Hello { version } => return Err(Fault::Version(version)),
                FromUser::Request { .. } | FromUser::Ready => return Err(Fault::NoHello),
            }
            self.queue(&ToUser::Hello { version: VERSION });
            self.events = Some(bus.subscribe());
            self.queue_state(bus);
        }
        loop {
            if self.stopping && self.out.is_empty() {
                return Ok(());
            }
            let idle = self.out.is_empty();
            let events = self.events.as_mut().expect("subscribed at the Hello");
            tokio::select! {
                sent = send_when_writable(&self.socket, self.out.front()) => {
                    sent.map_err(broken)?;
                    self.out.pop_front();
                }
                received = recv(&self.socket), if idle => match received? {
                    FromUser::Hello { .. } => return Err(Fault::SecondHello),
                    FromUser::Request { id, request } => {
                        // One is enough: the system stops either way.
                        let granted = self.app.grants.contains(&request_needs(request));
                        let taken = granted && requests.try_send(request).is_ok();
                        let reply = if taken { Reply::Ok } else { Reply::Refused };
                        self.queue(&ToUser::Reply { id, reply });
                    }
                    // Only an essential app is waited for; a second changes nothing.
                    FromUser::Ready => {
                        if self.essential.send_if_modified(|essential| essential.mark_ready(&self.app.name)) {
                            info!("Essential app {} is ready", self.app.name);
                        }
                    }
                },
                sent = events.recv(), if idle => match sent {
                    Ok((seq, _)) if seq <= self.since => {}
                    Ok((_, event)) => self.send_event(event, bus)?,
                    Err(RecvError::Lagged(_)) => self.queue_lagged(bus),
                    Err(RecvError::Closed) => return Ok(()),
                },
            }
        }
    }

    /// At a stop, what is queued and the events not sent yet, up to `Stopping`, go
    /// out as far as the socket takes them without waiting.
    pub fn finish(&mut self) {
        // The last use of the events: the connection ends after this.
        if let Some(mut events) = self.events.take() {
            while !self.stopping {
                match events.try_recv() {
                    Ok((seq, event)) if seq > self.since => self.queue(&ToUser::Event(event)),
                    Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        }
        while let Some(datagram) = self.out.front() {
            if try_send(self.socket.get_ref(), datagram).is_err() {
                break;
            }
            self.out.pop_front();
        }
    }

    /// Sends `event` now, or drops it if the socket is full: the app then gets
    /// `Lagged` and the state instead. `Stopping` is never dropped.
    fn send_event(&mut self, event: Event, bus: &Bus) -> Result<(), Fault> {
        let msg = ToUser::Event(event);
        if stops(&msg) {
            self.queue(&msg);
            return Ok(());
        }
        let Some(datagram) = self.datagram(&msg) else { return Ok(()) };
        match try_send(self.socket.get_ref(), &datagram) {
            Ok(()) => Ok(()),
            // `Lagged` drops all it holds, and so the device just opened for this.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.queue_lagged(bus);
                Ok(())
            }
            Err(e) => Err(broken(e)),
        }
    }

    fn queue(&mut self, msg: &ToUser) {
        self.stopping |= stops(msg);
        let datagram = self.datagram(msg);
        self.out.extend(datagram);
    }

    fn queue_lagged(&mut self, bus: &Bus) {
        // While events were dropped a device may have gone and another taken its
        // number: the state opens each afresh, once all it holds is dropped.
        self.held.clear();
        self.queue(&ToUser::Lagged);
        self.queue_state(bus);
    }

    /// The state as of now; the events up to it are skipped.
    fn queue_state(&mut self, bus: &Bus) {
        let (seq, state) = bus.lock().snapshot();
        self.since = seq;
        for event in state {
            self.queue(&ToUser::Event(event));
        }
    }

    /// `msg` as one datagram, with what goes with it: a device announced is opened
    /// and held, and its descriptor is sent; one taken back is dropped before the
    /// event goes out. None if it is not to be sent: an event of a kind the app
    /// was not granted, a device that cannot be opened, which is not announced,
    /// and one the app was not given, which is not taken back.
    fn datagram(&mut self, msg: &ToUser) -> Option<Datagram> {
        // First: an app not granted a card must not open it, which would make it
        // the card's master.
        if let ToUser::Event(event) = msg
            && let Some(grant) = event_needs(event)
            && !self.app.grants.contains(&grant)
        {
            return None;
        }
        let datagram = datagram(msg).inspect_err(|e| error!("Not sent to app {}: {e}", self.app.name)).ok()?;
        let fd = match change(msg) {
            Some(Change::Given(device)) => Some(self.give(device)?),
            Some(Change::Taken(device)) => {
                drop(self.held.remove(&device)?);
                None
            }
            None => None,
        };
        Some((datagram, fd))
    }

    /// Opens `device` for the app and holds it; returns the descriptor to send.
    /// What it replaces is dropped first: an input device's number may be
    /// another's by now, and a card's second open would not be its master.
    fn give(&mut self, device: Device) -> Option<OwnedFd> {
        self.held.remove(&device);
        let app = &self.app.name;
        let opened = (self.open)(&device).inspect_err(|e| warn!("App {app} is not given {device}: {e}"));
        let (file, sent) = opened.ok()?;
        self.held.insert(device.clone(), Held { app: app.clone(), device, file });
        Some(sent)
    }
}

/// What a message does with a device the app holds.
enum Change {
    Given(Device),
    Taken(Device),
}

/// The device `msg` gives the app or takes back, if any.
fn change(msg: &ToUser) -> Option<Change> {
    let ToUser::Event(event) = msg else { return None };
    Some(match event {
        Event::Input(input::Event::DeviceAdded(info)) => Change::Given(Device::Input(info.id)),
        Event::Input(input::Event::DeviceRemoved(id)) => Change::Taken(Device::Input(*id)),
        Event::Display(display::Event::Ready(info)) => Change::Given(Device::Card(info.card.clone())),
        Event::Display(display::Event::Lost { card }) => Change::Taken(Device::Card(card.clone())),
        _ => return None,
    })
}

/// The grant an app needs to get `event`, if any.
fn event_needs(event: &Event) -> Option<Grant> {
    match event {
        Event::Display(_) => Some(Grant::Display),
        Event::Input(_) => Some(Grant::Input),
        Event::System(_) | Event::Storage(_) | Event::Network(_) | Event::Apps(_) => None,
    }
}

/// The grant an app needs for the system to take `request`.
fn request_needs(request: Request) -> Grant {
    match request {
        Request::Shutdown | Request::Reboot => Grant::Power,
    }
}

/// Whether `msg` is the last: the system is stopping. It is also the state then,
/// so that an app that lagged gets it too.
fn stops(msg: &ToUser) -> bool {
    matches!(msg, ToUser::Event(Event::System(system::Event::Stopping)))
}

/// A send that failed: the app closed its end, or something else.
fn broken(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => Fault::Closed,
        _ => Fault::Io(e),
    }
}

/// `msg` as one datagram, or why it cannot be sent: it does not encode, or it is
/// over the limit, which the app would refuse, and is never cut.
fn datagram(msg: &ToUser) -> Result<Vec<u8>, String> {
    let datagram = encode(msg).map_err(|e| e.to_string())?;
    if datagram.len() > MAX_TO_USER {
        return Err(format!("a message of {} bytes, over {MAX_TO_USER}", datagram.len()));
    }
    Ok(datagram)
}

/// The next message, all of it: a datagram larger than the buffer is reported
/// at its full length (`MSG_TRUNC`), not cut to fit. Descriptors sent with it are
/// closed by the kernel, as nothing receives them.
async fn recv(socket: &AsyncFd<OwnedFd>) -> Result<FromUser, Fault> {
    let mut buf = [0; MAX_FROM_USER];
    let flags = RecvFlags::DONTWAIT | RecvFlags::TRUNC;
    let read = socket.async_io(Interest::READABLE, |fd| Ok(net::recv(fd, &mut buf, flags)?.1)).await;
    match read.map_err(Fault::Io)? {
        // End of file, or an empty datagram.
        0 => Err(Fault::Closed),
        len if len > buf.len() => Err(Fault::Oversized(len)),
        len => decode(&buf[..len]).map_err(Fault::Undecodable),
    }
}

/// Waits until the socket takes `datagram`; never, if there is none.
async fn send_when_writable(socket: &AsyncFd<OwnedFd>, datagram: Option<&Datagram>) -> io::Result<()> {
    match datagram {
        Some(datagram) => socket.async_io(Interest::WRITABLE, |fd| try_send(fd, datagram)).await,
        None => std::future::pending().await,
    }
}

/// Never waits: a full socket is `WouldBlock`, and then nothing is sent, the
/// descriptor neither.
fn try_send(socket: &OwnedFd, (datagram, fd): &Datagram) -> io::Result<()> {
    let fds = fd.as_ref().map(|fd| [fd.as_fd()]);
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if let Some(fds) = &fds {
        control.push(SendAncillaryMessage::ScmRights(fds));
    }
    let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
    net::sendmsg(socket, &[IoSlice::new(datagram)], &mut control, flags)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        io::{IoSliceMut, Write},
        sync::{Arc, Mutex},
        time::Duration,
    };

    use qdos_system_api::apps;
    use rustix::net::{
        AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, SocketFlags, SocketType, recvmsg, socketpair,
    };
    use tokio::{task::JoinHandle, time::timeout};

    use crate::system::stopping;

    /// The app's end, and the descriptors it received, in their order.
    struct Peer {
        socket: AsyncFd<OwnedFd>,
        fds: RefCell<Vec<OwnedFd>>,
    }

    /// Every grant there is.
    const ALL: [Grant; 3] = [Grant::Display, Grant::Input, Grant::Power];

    fn pair(open: Open, granted: &[Grant]) -> (Connection, Peer) {
        connected(open, granted, watch::channel(Essential::of(&[])).0)
    }

    /// The app `test`, which tells `essential` when it is ready.
    fn connected(open: Open, granted: &[Grant], essential: watch::Sender<Essential>) -> (Connection, Peer) {
        let (ours, theirs) =
            socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let peer = Peer { socket: AsyncFd::new(theirs).unwrap(), fds: RefCell::default() };
        let app = App { name: name("test"), grants: granted.to_vec(), optional: false };
        (Connection::new(ours, open, app, essential).unwrap(), peer)
    }

    fn name(name: &str) -> Name {
        Name::try_from(name.to_string()).unwrap()
    }

    /// The writing end of each pipe an opener of `pipes` handed out as a held
    /// file, and the device it was for.
    type Opened = Arc<Mutex<Vec<(Device, io::PipeWriter)>>>;

    /// An opener that hands out, for every device but the `broken`, the reading
    /// end of a new pipe as the held file, and keeps the writing end. It sends a
    /// copy of that file for an input device, and for a card the reading end of
    /// another pipe, as a lease is another open file. As the kernel would, it
    /// fails a card whose last held file is still open: it has a master. It cannot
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
            let master = opened.iter_mut().rev().find(|(d, _)| matches!(d, Device::Card(_)) && d == device);
            if master.is_some_and(|(_, writer)| !closed_soon(writer)) {
                return Err(io::Error::other("the card has a master"));
            }
            let (file, writer) = io::pipe()?;
            let sent = match device {
                Device::Input(_) => file.try_clone()?,
                Device::Card(_) => io::pipe()?.0,
            };
            opened.push((device.clone(), writer));
            Ok((file.into(), sent.into()))
        };
        (Box::new(open), opened)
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
        rx: mpsc::Receiver<Request>,
        opened: Opened,
        peer: Peer,
        served: JoinHandle<Result<(), Fault>>,
    }

    /// The test of an app granted all there is.
    fn setup(broken: &[Device]) -> Test {
        granted(&ALL, broken)
    }

    fn granted(granted: &[Grant], broken: &[Device]) -> Test {
        let (open, opened) = pipes(broken);
        let (bus, (requests, rx)) = (Bus::new(16), mpsc::channel(1));
        let (connection, peer) = pair(open, granted);
        let served = serve(connection, &bus, &requests);
        Test { bus, rx, opened, peer, served }
    }

    fn serve(mut connection: Connection, bus: &Bus, requests: &mpsc::Sender<Request>) -> JoinHandle<Result<(), Fault>> {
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
        fn send(&self, datagram: &[u8]) {
            net::send(self.socket.get_ref(), datagram, SendFlags::NOSIGNAL).unwrap();
        }

        fn hello(&self) {
            self.send(&encode(&FromUser::Hello { version: VERSION }).unwrap());
        }

        fn request(&self, id: u32, request: Request) {
            self.send(&encode(&FromUser::Request { id, request }).unwrap());
        }

        fn ready(&self) {
            self.send(&encode(&FromUser::Ready).unwrap());
        }

        /// The next message, in short, if one comes soon: `closed` at the end.
        /// Each descriptor that came with it adds ` +fd`, and is kept.
        async fn next(&self) -> Option<String> {
            let mut buf = vec![0; MAX_TO_USER];
            // Room for two, to see that one comes, not more.
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
            let read = self.socket.async_io(Interest::READABLE, |fd| {
                let mut control = RecvAncillaryBuffer::new(&mut space);
                let flags = RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC;
                let len = recvmsg(fd, &mut [IoSliceMut::new(&mut buf)], &mut control, flags)?.bytes;
                let mut fds = Vec::new();
                for msg in control.drain() {
                    if let RecvAncillaryMessage::ScmRights(rights) = msg {
                        fds.extend(rights);
                    }
                }
                Ok((len, fds))
            });
            let (len, fds) = timeout(Duration::from_millis(300), read).await.ok()?.unwrap();
            let mut msg = if len == 0 { "closed".into() } else { short(&decode(&buf[..len]).unwrap()) };
            for fd in fds {
                msg += " +fd";
                self.fds.borrow_mut().push(fd);
            }
            Some(msg)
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
        match msg {
            ToUser::Hello { version: VERSION } => "hello".into(),
            ToUser::Hello { version } => format!("hello {version}"),
            ToUser::Reply { id, reply } => format!("reply {id} {reply:?}"),
            ToUser::Lagged => "lagged".into(),
            ToUser::Event(Event::System(event)) => format!("{event:?}"),
            ToUser::Event(Event::Display(display::Event::Ready(info))) => format!("ready {}", info.card),
            ToUser::Event(Event::Display(display::Event::Lost { card })) => format!("lost {card}"),
            ToUser::Event(Event::Display(display::Event::ConnectorChanged(c))) => format!("changed {}", c.name),
            ToUser::Event(Event::Input(input::Event::DeviceAdded(info))) => format!("added {}", info.id.0),
            ToUser::Event(Event::Input(input::Event::DeviceRemoved(id))) => format!("removed {}", id.0),
            ToUser::Event(Event::Apps(apps::Event::Running(app))) => format!("running {app}"),
            ToUser::Event(Event::Apps(apps::Event::Ended(app))) => format!("ended {app}"),
            ToUser::Event(event) => format!("{event:?}"),
        }
    }

    fn added(bus: &Bus, id: u32) {
        let info = input::DeviceInfo { id: input::DeviceId(id), name: String::new(), kind: input::DeviceKind::Other };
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

    /// `times` events that give or take back nothing.
    fn changed(bus: &Bus, times: usize) {
        let info = display::ConnectorInfo { name: "Virtual-1".into(), connected: true, preferred_mode: None };
        (0..times).for_each(|_| bus.lock().publish(display::Event::ConnectorChanged(info.clone())));
    }

    fn system_ready(bus: &Bus) {
        bus.lock().retain("system/ready", system::Event::Ready);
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
        ready(&bus, "card0");
        lost(&bus, "card0");
        connection.queue_state(&bus);
        ready(&bus, "card1");
        let served = serve(connection, &bus, &mpsc::channel(1).0);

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
        t.peer.request(1, Request::Shutdown);
        t.peer.request(2, Request::Reboot);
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
        assert_eq!(t.rx.try_recv(), Ok(Request::Shutdown));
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
            assert!(timeout(Duration::from_millis(100), connection.serve(&bus, &mpsc::channel(1).0)).await.is_err());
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
        let cases: [(&[Grant], [&[&str]; 3], usize); 4] = [
            (&[], [&["hello", "running ui", "Ready"], &["ended ui"], &["lagged", "ended ui", "Ready"]], 0),
            (&[Grant::Power], [&["hello", "running ui", "Ready"], &["ended ui"], &["lagged", "ended ui", "Ready"]], 0),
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
        ];
        for (granted, [initial, live, lagged], opened) in cases {
            let t = self::granted(granted, &[]);
            ready(&t.bus, "card0");
            added(&t.bus, 3);
            system_ready(&t.bus);
            running(&t.bus, "ui");
            t.peer.hello();
            assert_eq!(t.peer.all().await, initial, "{granted:?}");
            ready(&t.bus, "card1");
            added(&t.bus, 4);
            changed(&t.bus, 1);
            removed(&t.bus, 3);
            lost(&t.bus, "card0");
            ended(&t.bus, "ui");
            assert_eq!(t.peer.all().await, live, "{granted:?}");
            changed(&t.bus, 20);
            assert_eq!(t.peer.all().await, lagged, "{granted:?}");
            assert_eq!(t.opened.lock().unwrap().len(), opened, "{granted:?}");
            t.served.abort();
        }
    }

    /// Without `power` a request is refused, and does not reach the system.
    #[tokio::test]
    async fn without_power_a_request_is_refused() {
        let mut t = granted(&[Grant::Display, Grant::Input], &[]);
        t.peer.hello();
        t.peer.request(1, Request::Shutdown);
        t.peer.request(2, Request::Reboot);
        assert_eq!(t.peer.all().await, ["hello", "reply 1 Refused", "reply 2 Refused"]);
        assert!(t.rx.try_recv().is_err());
        t.served.abort();
    }

    #[tokio::test]
    async fn shutdown_and_reboot_reach_the_system_and_are_answered() {
        let mut t = setup(&[]);
        t.peer.hello();
        t.peer.request(7, Request::Shutdown);
        assert_eq!(t.peer.all().await, ["hello", "reply 7 Ok"]);
        assert_eq!(t.rx.try_recv(), Ok(Request::Shutdown));
        t.peer.request(8, Request::Reboot);
        assert_eq!(t.peer.all().await, ["reply 8 Ok"]);
        assert_eq!(t.rx.try_recv(), Ok(Request::Reboot));
        // The system takes one at a time: the next is refused while it waits.
        t.peer.request(9, Request::Reboot);
        t.peer.request(10, Request::Shutdown);
        assert_eq!(t.peer.all().await, ["reply 9 Ok", "reply 10 Refused"]);
        drop(t.rx);
        t.peer.request(11, Request::Shutdown);
        assert_eq!(t.peer.all().await, ["reply 11 Refused"]);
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
            let served = serve(connection, &Bus::new(16), &mpsc::channel(1).0);
            peer.hello();
            assert_eq!(peer.all().await, ["hello"]);
            for (id, changed) in (1..).zip(changes) {
                peer.ready();
                peer.request(id, Request::Reboot);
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
        let forged = encode(&ToUser::Event(Event::System(system::Event::Stopping))).unwrap();
        let early = encode(&FromUser::Request { id: 1, request: Request::Reboot }).unwrap();
        let ready = encode(&FromUser::Ready).unwrap();
        let newer = encode(&FromUser::Hello { version: VERSION + 1 }).unwrap();
        let cases: [(&[&[u8]], fn(&Fault) -> bool); 9] = [
            (&[&early], |f| matches!(f, Fault::NoHello)),
            (&[&ready], |f| matches!(f, Fault::NoHello)),
            (&[&newer], |f| matches!(f, Fault::Version(v) if *v == VERSION + 1)),
            (&[&hello, &hello], |f| matches!(f, Fault::SecondHello)),
            // Its tag is `Ready`'s, its body trailing bytes.
            (&[&hello, &forged], |f| matches!(f, Fault::Undecodable(DecodeError::Trailing(2)))),
            (&[&[hello.as_slice(), &[0]].concat()], |f| matches!(f, Fault::Undecodable(DecodeError::Trailing(1)))),
            (&[&hello[..1]], |f| matches!(f, Fault::Undecodable(DecodeError::Invalid(_)))),
            (&[&[0; MAX_FROM_USER + 1]], |f| matches!(f, Fault::Oversized(17))),
            (&[&hello, &[]], |f| matches!(f, Fault::Closed)),
        ];
        for (datagrams, expected) in cases {
            let mut t = setup(&[]);
            let mut events = t.bus.subscribe();
            for datagram in datagrams {
                t.peer.send(datagram);
            }
            let fault = t.served.await.unwrap().unwrap_err();
            assert!(expected(&fault), "{datagrams:?}: {fault}");
            assert!(t.rx.try_recv().is_err() && events.try_recv().is_err());
        }

        let t = setup(&[]);
        t.peer.hello();
        drop(t.peer);
        assert!(matches!(t.served.await.unwrap(), Err(Fault::Closed)));
    }

    /// Descriptors sent along a message are closed, not received: the last copy
    /// of a pipe's writing end goes, and its reading end ends.
    #[tokio::test]
    async fn descriptors_sent_with_a_message_are_dropped() {
        let t = setup(&[]);
        let (mut reader, writer) = io::pipe().unwrap();
        let hello = encode(&FromUser::Hello { version: VERSION }).unwrap();
        try_send(t.peer.socket.get_ref(), &(hello, Some(writer.into()))).unwrap();
        assert_eq!(t.peer.all().await, ["hello"]);
        assert_eq!(io::Read::read(&mut reader, &mut [0; 1]).unwrap(), 0);
        stopping(&t.bus);
        assert!(t.served.await.unwrap().is_ok());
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

    /// The device opened for a `DeviceAdded` or a `Ready` the full socket refused
    /// is dropped with it, by the `Lagged` that follows; the state opens the
    /// device again.
    #[tokio::test]
    async fn a_device_dropped_on_a_full_socket_is_not_held() {
        let cases: [(fn(&Bus), &str); 2] = [(|bus| added(bus, 3), "added 3"), (|bus| ready(bus, "card0"), "ready card0")];
        for (announce, announced) in cases {
            let (open, opened) = pipes(&[]);
            let bus = Bus::new(16);
            let (mut connection, _peer) = pair(open, &ALL);
            while try_send(connection.socket.get_ref(), &(vec![0], None)).is_ok() {}
            let mut events = bus.subscribe();
            announce(&bus);
            connection.send_event(events.try_recv().unwrap().1, &bus).unwrap();

            let queued = connection.out.iter().map(|(datagram, fd)| (short(&decode(datagram).unwrap()), fd.is_some()));
            assert_eq!(queued.collect::<Vec<_>>(), [("lagged".into(), false), (announced.into(), true)]);
            assert_read_ends(&opened, &[false, true]);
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
}
