//! The user process's connection: one message per datagram, as `system-api` has
//! them. The process is less privileged than the daemon, so whatever it sends is
//! checked, and nothing it does or fails to do can block the daemon or make it
//! hold more than the bus's capacity of events.
//!
//! Each input device goes to the process as a descriptor, sent with its
//! `DeviceAdded`, and the connection keeps a grant of it to take it back.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    io::{self, IoSlice},
    mem::MaybeUninit,
    os::fd::{AsFd, OwnedFd},
};

use qdos_system_api::{
    DecodeError, Event, FromUser, MAX_FROM_USER, MAX_TO_USER, Reply, Request, ToUser, VERSION, decode, encode,
    input, system,
};
use rustix::net::{self, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{
        broadcast::{
            Receiver,
            error::{RecvError, TryRecvError},
        },
        mpsc,
    },
};
use tracing::{error, warn};

use crate::bus::{Bus, Sent};

/// Opens an input device for the process: a new open file, read-only and
/// non-blocking. Given to the connection, so that tests can hand out pipes.
pub type Open = Box<dyn FnMut(input::DeviceId) -> io::Result<OwnedFd> + Send>;

/// An input device the process was given: the daemon's own descriptor of the
/// open file it sent. Dropped, it is revoked (`EVIOCREVOKE`): every copy, in the
/// process or its children, fails with `ENODEV` from then on.
///
/// The daemon never reads it, nor any copy of it: the process shares its file
/// status flags and could clear `O_NONBLOCK`, and the read would block. An open
/// file of the daemon's own would not do either: it gets nothing while the
/// process holds a grab. A device the daemon is to read, such as one with the
/// power key, is one the process is not given.
struct Grant {
    id: input::DeviceId,
    file: OwnedFd,
}

impl Drop for Grant {
    fn drop(&mut self) {
        match rusty_input::revoke(&self.file) {
            // Already revoked, or the device is gone: no copy can read it.
            Ok(()) | Err(rusty_input::Error::Disconnected) => {}
            Err(e) => warn!("Revoking the user process's input event{} failed: {e}", self.id.0),
        }
    }
}

/// A message as one datagram, and the descriptor sent with it: a copy of a grant.
type Datagram = (Vec<u8>, Option<OwnedFd>);

/// Why the daemon gave up on the process.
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
            Fault::NoHello => write!(f, "sent a request before its Hello"),
            Fault::Version(version) => write!(f, "speaks version {version}, not {VERSION}"),
            Fault::SecondHello => write!(f, "sent a second Hello"),
            Fault::Io(e) => write!(f, "broke its connection: {e}"),
        }
    }
}

/// The daemon's end of the connection.
pub struct Connection {
    socket: AsyncFd<OwnedFd>,
    /// The events since the Hello; before it, the process gets none.
    events: Option<Receiver<Sent>>,
    /// The sequence number of the last state sent: the events up to it are in it.
    since: u64,
    /// Datagrams that must go out, in order, before any further event: `Hello`, a
    /// reply, `Lagged` and the state. While any is queued nothing more is read
    /// from the process or the bus, so this holds one reply or one state at most.
    out: VecDeque<Datagram>,
    /// `Stopping` is queued: once it is out, there is nothing more to send.
    stopping: bool,
    /// The input devices the process holds, or is about to, by id. A grant is
    /// opened when its `DeviceAdded` is about to go out, and no grant outlives
    /// its event: it is revoked when its `DeviceRemoved` goes out, when the
    /// event is dropped, at `Lagged`, and at the connection's end.
    grants: HashMap<input::DeviceId, Grant>,
    open: Open,
}

impl Drop for Connection {
    /// The grants are revoked before the socket closes: the process learns of
    /// the end from its socket, and finds its devices dead by then.
    fn drop(&mut self) {
        self.grants.clear();
    }
}

impl Connection {
    pub fn new(socket: OwnedFd, open: Open) -> io::Result<Self> {
        Ok(Connection {
            socket: AsyncFd::new(socket)?,
            events: None,
            since: 0,
            out: VecDeque::new(),
            stopping: false,
            grants: HashMap::new(),
            open,
        })
    }

    /// Serves the process: its Hello, then its requests and the events. Returns
    /// once `Stopping` is out, or why the process cannot be served.
    pub async fn serve(&mut self, bus: &Bus, requests: &mpsc::Sender<Request>) -> Result<(), Fault> {
        if self.events.is_none() {
            match recv(&self.socket).await? {
                FromUser::Hello { version: VERSION } => {}
                FromUser::Hello { version } => return Err(Fault::Version(version)),
                FromUser::Request { .. } => return Err(Fault::NoHello),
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
                        let reply = if requests.try_send(request).is_ok() { Reply::Ok } else { Reply::Refused };
                        self.queue(&ToUser::Reply { id, reply });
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

    /// Sends `event` now, or drops it if the socket is full: the process then gets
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
            // `Lagged` revokes every grant, and so the one just opened for this.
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
        // number: the state opens each afresh.
        self.grants.clear();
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

    /// `msg` as one datagram, with what goes with it: an input device announced
    /// gets a new grant, and a copy of it is sent; one taken back is revoked
    /// before the event goes out. None if it is not to be sent: a device that
    /// cannot be opened is not announced, and one the process was not given is
    /// not taken back.
    fn datagram(&mut self, msg: &ToUser) -> Option<Datagram> {
        let datagram = datagram(msg)?;
        let fd = match msg {
            ToUser::Event(Event::Input(input::Event::DeviceAdded(info))) => Some(self.grant(info.id)?),
            ToUser::Event(Event::Input(input::Event::DeviceRemoved(id))) => {
                drop(self.grants.remove(id)?);
                None
            }
            _ => None,
        };
        Some((datagram, fd))
    }

    /// Opens device `id` for the process and keeps the grant; returns the copy
    /// to send. A grant it replaces is revoked: the number may be another
    /// device's by now.
    fn grant(&mut self, id: input::DeviceId) -> Option<OwnedFd> {
        let opened = (self.open)(id).and_then(|file| Ok((file.try_clone()?, file)));
        let (copy, file) = opened.inspect_err(|e| warn!("Input event{} not given to the user process: {e}", id.0)).ok()?;
        self.grants.insert(id, Grant { id, file });
        Some(copy)
    }
}

/// Whether `msg` is the last: the system is stopping. It is also the state then,
/// so that a process that lagged gets it too.
fn stops(msg: &ToUser) -> bool {
    matches!(msg, ToUser::Event(Event::System(system::Event::Stopping)))
}

/// A send that failed: the process closed its end, or something else.
fn broken(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => Fault::Closed,
        _ => Fault::Io(e),
    }
}

/// `msg` as one datagram, or none if it is over the limit, which the process
/// would refuse: never cut.
fn datagram(msg: &ToUser) -> Option<Vec<u8>> {
    let datagram = encode(msg);
    if datagram.len() > MAX_TO_USER {
        error!("Not sent to the user process: a message of {} bytes, over {MAX_TO_USER}", datagram.len());
        return None;
    }
    Some(datagram)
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

    use qdos_system_api::display;
    use rustix::net::{
        AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, SocketFlags, SocketType, recvmsg, socketpair,
    };
    use tokio::{task::JoinHandle, time::timeout};

    /// The process's end, and the descriptors it received, in their order.
    struct Peer {
        socket: AsyncFd<OwnedFd>,
        fds: RefCell<Vec<OwnedFd>>,
    }

    fn pair() -> (Connection, Peer) {
        pair_with(pipes(None).0)
    }

    fn pair_with(open: Open) -> (Connection, Peer) {
        let (ours, theirs) =
            socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let peer = Peer { socket: AsyncFd::new(theirs).unwrap(), fds: RefCell::default() };
        (Connection::new(ours, open).unwrap(), peer)
    }

    /// The writing end of each pipe an opener of `pipes` handed out.
    type Opened = Arc<Mutex<Vec<io::PipeWriter>>>;

    /// An opener that hands out, for every device but `broken`, the reading end
    /// of a new pipe, and keeps the writing end. It cannot revoke a pipe: these
    /// tests show which copies are left open, not that a revoke works.
    fn pipes(broken: Option<u32>) -> (Open, Opened) {
        let opened = Opened::default();
        let keep = opened.clone();
        let open = move |id: input::DeviceId| {
            if Some(id.0) == broken {
                return Err(io::ErrorKind::NotFound.into());
            }
            let (reader, writer) = io::pipe()?;
            keep.lock().unwrap().push(writer);
            Ok(reader.into())
        };
        (Box::new(open), opened)
    }

    /// Requires, for each pipe handed out, whether a copy of its reading end is
    /// still open: a write fails with `EPIPE` once none is. Waits up to a second,
    /// as a test that spawns a process, running beside, holds a copy of every
    /// descriptor from its fork to its exec.
    async fn assert_read_ends(opened: &Opened, expected: &[bool]) {
        let written = |writer: &mut io::PipeWriter| match writer.write(&[0]) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => false,
            Err(e) => panic!("{e}"),
        };
        let mut open = Vec::new();
        for _ in 0..100 {
            open = opened.lock().unwrap().iter_mut().map(written).collect();
            if open == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(open, expected);
    }

    /// As `setup`, with input devices from `pipes(broken)`.
    fn setup_input(broken: Option<u32>) -> (Bus, Opened, Peer, JoinHandle<Result<(), Fault>>) {
        let (open, opened) = pipes(broken);
        let bus = Bus::new(16);
        let (connection, peer) = pair_with(open);
        let served = serve(connection, &bus, &mpsc::channel(1).0);
        (bus, opened, peer, served)
    }

    fn setup() -> (Bus, mpsc::Sender<Request>, mpsc::Receiver<Request>, Peer, JoinHandle<Result<(), Fault>>) {
        let bus = Bus::new(16);
        let (requests, rx) = mpsc::channel(1);
        let (connection, peer) = pair();
        let served = serve(connection, &bus, &requests);
        (bus, requests, rx, peer, served)
    }

    /// Serves `connection` in a task, as the watcher does.
    fn serve(mut connection: Connection, bus: &Bus, requests: &mpsc::Sender<Request>) -> JoinHandle<Result<(), Fault>> {
        let (bus, requests) = (bus.clone(), requests.clone());
        tokio::spawn(async move { connection.serve(&bus, &requests).await })
    }

    impl Peer {
        fn send(&self, datagram: &[u8]) {
            net::send(self.socket.get_ref(), datagram, SendFlags::NOSIGNAL).unwrap();
        }

        fn hello(&self) {
            self.send(&encode(&FromUser::Hello { version: VERSION }));
        }

        fn request(&self, id: u32, request: Request) {
            self.send(&encode(&FromUser::Request { id, request }));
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
                let fds: Vec<OwnedFd> = control
                    .drain()
                    .flat_map(|msg| match msg {
                        RecvAncillaryMessage::ScmRights(fds) => fds.collect(),
                        _ => Vec::new(),
                    })
                    .collect();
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
            while let Some(msg) = self.next().await {
                let closed = msg == "closed";
                all.push(msg);
                if closed {
                    break;
                }
            }
            all
        }
    }

    fn short(msg: &ToUser) -> String {
        match msg {
            ToUser::Hello { version } => format!("hello {version}"),
            ToUser::Reply { id, reply } => format!("reply {id} {reply:?}"),
            ToUser::Lagged => "lagged".into(),
            ToUser::Event(Event::System(event)) => format!("{event:?}"),
            ToUser::Event(Event::Display(display::Event::Ready(info))) => format!("ready {}", info.card),
            ToUser::Event(Event::Display(display::Event::Lost { card })) => format!("lost {card}"),
            ToUser::Event(Event::Input(input::Event::DeviceAdded(info))) => format!("added {}", info.id.0),
            ToUser::Event(Event::Input(input::Event::DeviceRemoved(id))) => format!("removed {}", id.0),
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
        let info = display::DisplayInfo { card: card.into(), dev_path: String::new(), connectors: vec![] };
        bus.lock().retain(format!("display/{card}"), display::Event::Ready(info));
    }

    fn lost(bus: &Bus, card: &str) {
        bus.lock().forget(&format!("display/{card}"), display::Event::Lost { card: card.into() });
    }

    fn system_ready(bus: &Bus) {
        bus.lock().retain("system/ready", system::Event::Ready);
    }

    fn stopping(bus: &Bus) {
        crate::system::stopping(bus);
    }

    #[tokio::test]
    async fn the_state_at_the_hello_then_the_events_after_it() {
        let (bus, _requests, _rx, peer, served) = setup();
        system_ready(&bus);
        ready(&bus, "card0");
        peer.hello();
        assert_eq!(peer.all().await, ["hello 1", "ready card0", "Ready"]);

        lost(&bus, "card0");
        ready(&bus, "card1");
        assert_eq!(peer.all().await, ["lost card0", "ready card1"]);
        served.abort();
    }

    /// The events sent between the subscription and the snapshot are in it, and
    /// are not sent again: the state is never followed by an older event.
    #[tokio::test]
    async fn no_event_older_than_the_state_follows_it() {
        let bus = Bus::new(16);
        let (requests, _rx) = mpsc::channel(1);
        let (mut connection, peer) = pair();
        connection.events = Some(bus.subscribe());
        ready(&bus, "card0");
        lost(&bus, "card0");
        connection.queue_state(&bus);
        ready(&bus, "card1");
        let served = serve(connection, &bus, &requests);

        assert_eq!(peer.all().await, ["ready card1"]);
        served.abort();
    }

    /// Its receiver holds 16 events, and its task runs only once all 20 are sent.
    #[tokio::test]
    async fn events_the_bus_dropped_bring_lagged_then_the_state() {
        let (bus, _requests, _rx, peer, served) = setup();
        system_ready(&bus);
        peer.hello();
        assert_eq!(peer.all().await, ["hello 1", "Ready"]);

        for _ in 0..10 {
            ready(&bus, "card0");
            lost(&bus, "card0");
        }
        ready(&bus, "card1");
        assert_eq!(peer.all().await, ["lagged", "ready card1", "Ready"]);
        stopping(&bus);
        assert_eq!(peer.all().await, ["Stopping", "closed"]);
        assert!(served.await.unwrap().is_ok());
    }

    /// The process reads nothing until the socket is full: the daemon does not
    /// wait for it, and drops events until it can send `Lagged` and the state.
    #[tokio::test]
    async fn events_a_full_socket_dropped_bring_lagged_then_the_state() {
        let (bus, _requests, _rx, peer, served) = setup();
        system_ready(&bus);
        peer.hello();
        for _ in 0..10_000 {
            lost(&bus, "card0");
            tokio::task::yield_now().await;
        }
        ready(&bus, "card1");
        stopping(&bus);

        let all = peer.all().await;
        let full = all.iter().position(|msg| msg == "lagged").expect("lagged");
        assert!(full > 100, "only {full} sent before the socket was full");
        assert_eq!(all[..2], ["hello 1", "Ready"]);
        assert!(all[2..full].iter().all(|msg| msg == "lost card0"));
        // The state as of the first event dropped; the bus then dropped the events
        // the process did not read in time, and the state is sent again, now with
        // `Stopping` in it.
        assert_eq!(all[full..], ["lagged", "Ready", "lagged", "ready card1", "Stopping", "closed"]);
        assert!(served.await.unwrap().is_ok());
    }

    /// Requests sent while the socket is full wait, unread, until what is queued
    /// is out: the daemon holds one reply at most.
    #[tokio::test]
    async fn requests_wait_while_the_socket_is_full() {
        let (bus, _requests, mut rx, peer, served) = setup();
        system_ready(&bus);
        peer.hello();
        for _ in 0..10_000 {
            lost(&bus, "card0");
            tokio::task::yield_now().await;
        }
        peer.request(1, Request::Shutdown);
        peer.request(2, Request::Reboot);
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(rx.try_recv().is_err(), "a request was read while the socket was full");

        let all = peer.all().await;
        let full = all.iter().position(|msg| msg == "lagged").expect("lagged");
        let replies: Vec<_> = all.iter().enumerate().filter(|(_, msg)| msg.starts_with("reply")).collect();
        assert!(replies.iter().all(|(at, _)| *at > full), "{all:?}");
        // The system takes one request at a time.
        assert_eq!(replies.iter().map(|(_, msg)| msg.as_str()).collect::<Vec<_>>(), ["reply 1 Ok", "reply 2 Refused"]);
        assert_eq!(rx.try_recv(), Ok(Request::Shutdown));
        served.abort();
    }

    #[tokio::test]
    async fn stopping_then_the_end() {
        let bus = Bus::new(16);
        let (requests, _rx) = mpsc::channel(1);
        let (mut connection, peer) = pair();
        peer.hello();
        let served = async {
            connection.serve(&bus, &requests).await.unwrap();
            connection.finish();
            drop(connection);
        };
        let stop = async {
            assert_eq!(peer.all().await, ["hello 1"]);
            stopping(&bus);
        };
        tokio::join!(served, stop);
        assert_eq!(peer.all().await, ["Stopping", "closed"]);
    }

    /// The stop came before the connection's task had sent what the bus has:
    /// it goes out up to `Stopping`, which is the last.
    #[tokio::test]
    async fn at_a_stop_what_was_not_sent_goes_out() {
        let bus = Bus::new(16);
        let (requests, _rx) = mpsc::channel(1);
        let (mut connection, peer) = pair();
        peer.hello();
        assert!(timeout(Duration::from_millis(100), connection.serve(&bus, &requests)).await.is_err());
        ready(&bus, "card1");
        stopping(&bus);
        // The devices run until they are stopped, after this.
        ready(&bus, "card2");
        connection.finish();
        drop(connection);
        assert_eq!(peer.all().await, ["hello 1", "ready card1", "Stopping", "closed"]);
    }

    #[tokio::test]
    async fn shutdown_and_reboot_reach_the_system_and_are_answered() {
        let (_bus, requests, mut rx, peer, served) = setup();
        peer.hello();
        peer.request(7, Request::Shutdown);
        assert_eq!(peer.all().await, ["hello 1", "reply 7 Ok"]);
        assert_eq!(rx.try_recv(), Ok(Request::Shutdown));
        peer.request(8, Request::Reboot);
        assert_eq!(peer.all().await, ["reply 8 Ok"]);
        assert_eq!(rx.try_recv(), Ok(Request::Reboot));
        // The system takes one at a time: the next is refused while it waits.
        peer.request(9, Request::Reboot);
        peer.request(10, Request::Shutdown);
        assert_eq!(peer.all().await, ["reply 9 Ok", "reply 10 Refused"]);
        drop((rx, requests));
        peer.request(11, Request::Shutdown);
        assert_eq!(peer.all().await, ["reply 11 Refused"]);
        served.abort();
    }

    /// Each ends the connection, with the fault named, and reaches nothing.
    #[tokio::test]
    async fn a_forged_or_malformed_message_ends_the_connection() {
        let hello = encode(&FromUser::Hello { version: VERSION });
        let forged = encode(&ToUser::Event(Event::System(system::Event::Stopping)));
        let cases: [(&[&[u8]], fn(&Fault) -> bool); 8] = [
            (&[&encode(&FromUser::Request { id: 1, request: Request::Reboot })], |f| matches!(f, Fault::NoHello)),
            (&[&encode(&FromUser::Hello { version: VERSION + 1 })], |f| matches!(f, Fault::Version(2))),
            (&[&hello, &hello], |f| matches!(f, Fault::SecondHello)),
            (&[&hello, &forged], |f| matches!(f, Fault::Undecodable(DecodeError::Invalid(_)))),
            (&[&[hello.as_slice(), &[0]].concat()], |f| matches!(f, Fault::Undecodable(DecodeError::Trailing(1)))),
            (&[&hello[..1]], |f| matches!(f, Fault::Undecodable(DecodeError::Invalid(_)))),
            (&[&[0; MAX_FROM_USER + 1]], |f| matches!(f, Fault::Oversized(17))),
            (&[&hello, &[]], |f| matches!(f, Fault::Closed)),
        ];
        for (datagrams, expected) in cases {
            let (bus, _requests, mut rx, peer, served) = setup();
            let mut events = bus.subscribe();
            for datagram in datagrams {
                peer.send(datagram);
            }
            let fault = served.await.unwrap().unwrap_err();
            assert!(expected(&fault), "{datagrams:?}: {fault}");
            assert!(rx.try_recv().is_err() && events.try_recv().is_err());
        }

        let (_bus, _requests, _rx, peer, served) = setup();
        peer.hello();
        drop(peer);
        assert!(matches!(served.await.unwrap(), Err(Fault::Closed)));
    }

    /// Descriptors sent along a message are closed, not received: the last copy
    /// of a pipe's writing end goes, and its reading end ends.
    #[tokio::test]
    async fn descriptors_sent_with_a_message_are_dropped() {
        let (bus, _requests, _rx, peer, served) = setup();
        let (mut reader, writer) = io::pipe().unwrap();
        let hello = encode(&FromUser::Hello { version: VERSION });
        try_send(peer.socket.get_ref(), &(hello, Some(writer.into()))).unwrap();
        assert_eq!(peer.all().await, ["hello 1"]);
        assert_eq!(io::Read::read(&mut reader, &mut [0; 1]).unwrap(), 0);
        stopping(&bus);
        assert!(served.await.unwrap().is_ok());
    }

    /// The descriptor comes with its `DeviceAdded`, in the state and after it,
    /// and with nothing else, and it is a copy of the grant: the open file the
    /// opener gave.
    #[tokio::test]
    async fn an_input_device_comes_with_a_copy_of_its_grant() {
        let (bus, opened, peer, served) = setup_input(None);
        added(&bus, 3);
        system_ready(&bus);
        peer.hello();
        assert_eq!(peer.all().await, ["hello 1", "added 3 +fd", "Ready"]);
        added(&bus, 4);
        assert_eq!(peer.all().await, ["added 4 +fd"]);

        let fds = peer.fds.borrow();
        for (i, writer) in opened.lock().unwrap().iter_mut().enumerate() {
            writer.write_all(b"key").unwrap();
            let mut read = [0; 4];
            assert_eq!(rustix::io::read(&fds[i], &mut read), Ok(3));
            assert_eq!(&read[..3], b"key");
        }
        served.abort();
    }

    /// One that the opener fails is not announced, nor taken back.
    #[tokio::test]
    async fn a_device_that_cannot_be_opened_is_not_announced() {
        let (bus, opened, peer, served) = setup_input(Some(4));
        added(&bus, 3);
        added(&bus, 4);
        peer.hello();
        assert_eq!(peer.all().await, ["hello 1", "added 3 +fd"]);
        added(&bus, 4);
        removed(&bus, 4);
        removed(&bus, 3);
        assert_eq!(peer.all().await, ["removed 3"]);
        assert_eq!(opened.lock().unwrap().len(), 1);
        served.abort();
    }

    /// Its grant is dropped before its `DeviceRemoved` goes out: once the
    /// process closes its copy, none is left.
    #[tokio::test]
    async fn a_removed_device_is_taken_back() {
        let (bus, opened, peer, served) = setup_input(None);
        added(&bus, 3);
        peer.hello();
        assert_eq!(peer.all().await, ["hello 1", "added 3 +fd"]);
        peer.fds.borrow_mut().clear();
        assert_read_ends(&opened, &[true]).await;
        removed(&bus, 3);
        assert_eq!(peer.all().await, ["removed 3"]);
        assert_read_ends(&opened, &[false]).await;
        served.abort();
    }

    /// At `Lagged` every grant is dropped, that of a device whose removal was
    /// among the events lost too, and the state opens each device afresh: the
    /// old one could be another device by now.
    #[tokio::test]
    async fn lagged_takes_back_every_device_and_the_state_opens_them_again() {
        let (bus, opened, peer, served) = setup_input(None);
        added(&bus, 3);
        added(&bus, 4);
        peer.hello();
        assert_eq!(peer.all().await, ["hello 1", "added 3 +fd", "added 4 +fd"]);
        removed(&bus, 4);
        for _ in 0..10 {
            ready(&bus, "card0");
            lost(&bus, "card0");
        }
        assert_eq!(peer.all().await, ["lagged", "added 3 +fd"]);
        peer.fds.borrow_mut().clear();
        assert_read_ends(&opened, &[false, false, true]).await;
        served.abort();
    }

    /// The grant opened for a `DeviceAdded` the full socket refused is dropped
    /// with it, by the `Lagged` that follows; the state opens the device again.
    #[tokio::test]
    async fn a_device_dropped_on_a_full_socket_holds_no_grant() {
        let (open, opened) = pipes(None);
        let bus = Bus::new(16);
        let (mut connection, _peer) = pair_with(open);
        while try_send(connection.socket.get_ref(), &(vec![0], None)).is_ok() {}
        let mut events = bus.subscribe();
        added(&bus, 3);
        connection.send_event(events.try_recv().unwrap().1, &bus).unwrap();

        let queued = connection.out.iter().map(|(datagram, fd)| (short(&decode(datagram).unwrap()), fd.is_some()));
        assert_eq!(queued.collect::<Vec<_>>(), [("lagged".into(), false), ("added 3".into(), true)]);
        assert_read_ends(&opened, &[false, true]).await;
        drop(connection);
        assert_read_ends(&opened, &[false, false]).await;
    }

    /// No grant outlives the connection, whichever way it ends: a stop, a fault,
    /// the process closing its end.
    #[tokio::test]
    async fn no_grant_outlives_the_connection() {
        for end in ["stop", "fault", "closed"] {
            let (bus, opened, peer, served) = setup_input(None);
            added(&bus, 3);
            added(&bus, 4);
            peer.hello();
            assert_eq!(peer.all().await, ["hello 1", "added 3 +fd", "added 4 +fd"]);
            peer.fds.borrow_mut().clear();
            assert_read_ends(&opened, &[true, true]).await;
            match end {
                "stop" => stopping(&bus),
                "fault" => peer.hello(),
                _ => drop(peer),
            }
            let _ = served.await.unwrap();
            assert_read_ends(&opened, &[false, false]).await;
        }
    }
}
