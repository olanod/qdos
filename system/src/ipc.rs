//! The IPC socket: clients subscribe to the bus's events by pattern, and send
//! requests.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::pin::pin;
use std::time::Duration;
use std::{fs, io};

use conduits::channel::ScmChannel;
use glob::{MatchOptions, Pattern};
use qdos_system_api::{ClientMsg, Envelope, Msg, ServerMsg, msg::log};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::{debug, warn};

use crate::bus::{Bus, Sent};

/// SCM_RIGHTS-aware channel from the daemon's side: we send `ServerMsg` and
/// receive `ClientMsg`.
type IpcChannel = ScmChannel<ServerMsg, ClientMsg>;

const MAX_IPC_CLIENTS: usize = 64;
const MAX_PATTERNS: usize = 32;
const MAX_PATTERN_LEN: usize = 128;
/// How long the clients get to receive `system/stopping` before they are dropped.
const STOP_GRACE: Duration = Duration::from_millis(500);
const STOPPING: &str = "system/stopping";
/// `*` matches within a level, `**` any number of whole levels.
const MATCH: MatchOptions = MatchOptions {
    case_sensitive: true,
    require_literal_separator: true,
    require_literal_leading_dot: false,
};

/// What a client may ask of the daemon besides log queries, which are answered
/// on its connection.
#[derive(Debug, PartialEq)]
pub enum Request {
    Shutdown,
    Reboot,
}

/// Serves clients on `path` until `system/stopping` is published, then gives
/// them a moment to receive it and removes the socket.
pub async fn run(path: &Path, bus: Bus, requests: mpsc::Sender<Request>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let _ = fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    // Owner and group only: a process must be in the owning group to connect.
    fs::set_permissions(path, fs::Permissions::from_mode(0o660))?;
    debug!("IPC listening on {}", path.display());

    let mut events = bus.subscribe();
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                while clients.try_join_next().is_some() {}
                match accepted {
                    Ok((stream, _)) if clients.len() < MAX_IPC_CLIENTS => {
                        clients.spawn(serve(stream, bus.subscribe(), bus.clone(), requests.clone()));
                    }
                    Ok(_) => warn!("IPC connection rejected: max clients ({MAX_IPC_CLIENTS}) reached"),
                    Err(e) => warn!("IPC accept error: {e}"),
                }
            }
            event = events.recv() => match event {
                Ok((_, envelope)) if envelope.topic == STOPPING => break,
                Err(RecvError::Closed) => break,
                _ => {}
            },
        }
    }
    drop(listener);
    let _ = timeout(STOP_GRACE, async { while clients.join_next().await.is_some() {} }).await;
    let _ = fs::remove_file(path);
    Ok(())
}

/// Serves one client. `events` is created when it connects, so nothing published
/// after that escapes its patterns.
async fn serve(
    stream: UnixStream,
    events: broadcast::Receiver<Sent>,
    bus: Bus,
    requests: mpsc::Sender<Request>,
) {
    let chan = IpcChannel::from_stream(stream);
    if let Err(e) = client(&chan, events, &bus, &requests).await
        && !benign(&e)
    {
        warn!("IPC connection error: {e}");
    }
}

/// A client's pattern, and the sequence number of the snapshot it was sent:
/// the events up to it are in that state.
type Subscription = (String, Pattern, u64);

async fn client(
    chan: &IpcChannel,
    mut events: broadcast::Receiver<Sent>,
    bus: &Bus,
    requests: &mpsc::Sender<Request>,
) -> io::Result<()> {
    let mut subs: Vec<Subscription> = Vec::new();
    // Not cancel safe: kept across iterations, and armed again only once it is done.
    let mut frame = pin!(chan.recv_with_fds());
    loop {
        tokio::select! {
            received = &mut frame => {
                let Some((msg, fds)) = received? else { return Ok(()) };
                frame.set(chan.recv_with_fds());
                if !fds.is_empty() {
                    warn!("ipc: dropping {} fd(s) attached to a client frame", fds.len());
                }
                match msg {
                    ClientMsg::Subscribe { pattern } => {
                        subs.retain(|(p, ..)| *p != pattern);
                        match parse(&pattern, subs.len()) {
                            Ok(glob) => {
                                let (seq, state) = bus.lock().snapshot();
                                chan.send(&ServerMsg::Ack).await?;
                                for envelope in state.iter().filter(|e| glob.matches_with(&e.topic, MATCH)) {
                                    deliver(chan, envelope).await?;
                                }
                                subs.push((pattern, glob, seq));
                            }
                            Err(e) => chan.send(&ServerMsg::Error(e)).await?,
                        }
                    }
                    ClientMsg::Unsubscribe { pattern } => {
                        subs.retain(|(p, ..)| *p != pattern);
                        chan.send(&ServerMsg::Ack).await?;
                    }
                    ClientMsg::Publish(envelope) => {
                        if let Some(reply) = answer(envelope, requests) {
                            chan.send(&reply).await?;
                        }
                    }
                }
            }
            received = events.recv() => match received {
                Ok((seq, envelope)) => {
                    // Once, however many patterns match.
                    if subs.iter().any(|(_, glob, since)| seq > *since && glob.matches_with(&envelope.topic, MATCH)) {
                        deliver(chan, &envelope).await?;
                    }
                    if envelope.topic == STOPPING {
                        return Ok(());
                    }
                }
                Err(RecvError::Lagged(missed)) => {
                    chan.send(&ServerMsg::Error(format!("lagged: {missed} events missed"))).await?;
                    let (seq, state) = bus.lock().snapshot();
                    for envelope in &state {
                        if subs.iter().any(|(_, glob, _)| glob.matches_with(&envelope.topic, MATCH)) {
                            deliver(chan, envelope).await?;
                        }
                    }
                    for (.., since) in &mut subs {
                        *since = seq;
                    }
                }
                Err(RecvError::Closed) => return Ok(()),
            },
        }
    }
}

/// A client's new pattern, given how many it has.
fn parse(pattern: &str, count: usize) -> Result<Pattern, String> {
    if count >= MAX_PATTERNS {
        return Err(format!("too many patterns (max {MAX_PATTERNS})"));
    }
    if pattern.len() > MAX_PATTERN_LEN {
        return Err(format!("pattern longer than {MAX_PATTERN_LEN} bytes"));
    }
    Pattern::new(pattern).map_err(|_| format!("bad pattern: {pattern}"))
}

async fn deliver(chan: &IpcChannel, envelope: &Envelope) -> io::Result<()> {
    chan.send(&ServerMsg::Delivery(envelope.clone())).await
}

/// Turns a client's publish into a request; it never reaches the bus. A
/// shutdown or reboot gets no reply (one is enough, so a full queue drops it), a
/// log query is answered to this client only, anything else is denied.
fn answer(envelope: Envelope, requests: &mpsc::Sender<Request>) -> Option<ServerMsg> {
    let request = match (envelope.topic.as_str(), envelope.msg) {
        ("system/shutdown", _) => Request::Shutdown,
        ("system/reboot", _) => Request::Reboot,
        ("log/request", Msg::Log(log::Msg::Request(log::Request::Query(filter)))) => {
            let entries = crate::logs::query(&filter);
            let response = log::Msg::Response(log::Response::Entries(entries));
            return Some(ServerMsg::Delivery(Envelope::new("log/response", response)));
        }
        (topic, _) => {
            warn!("ipc: publish denied for topic {topic}");
            return Some(ServerMsg::Error(format!("publish denied: topic {topic:?}")));
        }
    };
    let _ = requests.try_send(request);
    None
}

fn benign(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use qdos_system_api::{display, frame, network, storage, system as sys_msg};
    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::time::{Duration, sleep};

    struct Client {
        reader: OwnedReadHalf,
        writer: OwnedWriteHalf,
    }

    impl Client {
        fn new(stream: UnixStream) -> Self {
            let (reader, writer) = stream.into_split();
            Client { reader, writer }
        }

        /// A client served by its own task, as the accept loop would.
        fn connect(bus: &Bus, requests: &mpsc::Sender<Request>) -> Self {
            let (client, server) = UnixStream::pair().unwrap();
            tokio::spawn(serve(server, bus.subscribe(), bus.clone(), requests.clone()));
            Client::new(client)
        }

        async fn send(&mut self, msg: ClientMsg) {
            frame::write(&mut self.writer, &msg).await.unwrap();
        }

        async fn publish(&mut self, topic: &str, msg: impl Into<Msg>) {
            self.send(ClientMsg::Publish(Envelope::new(topic, msg))).await;
        }

        /// The next frame, if one arrives within `wait`.
        async fn read(&mut self, wait: Duration) -> Option<ServerMsg> {
            timeout(wait, frame::read(&mut self.reader)).await.ok().map(|r| r.unwrap().unwrap())
        }

        /// The topic of the next frame, which must be a delivery.
        async fn delivery(&mut self) -> String {
            match self.read(Duration::from_millis(500)).await {
                Some(ServerMsg::Delivery(envelope)) => envelope.topic,
                other => panic!("expected Delivery, got {other:?}"),
            }
        }

        async fn closed(&mut self) -> bool {
            let read = timeout(Duration::from_secs(1), frame::read::<_, ServerMsg>(&mut self.reader));
            matches!(read.await, Ok(Ok(None)))
        }

        async fn subscribe(&mut self, pattern: &str) {
            self.send(ClientMsg::Subscribe { pattern: pattern.into() }).await;
            let reply = self.read(Duration::from_millis(500)).await;
            assert!(matches!(reply, Some(ServerMsg::Ack)), "expected Ack, got {reply:?}");
        }

        async fn unsubscribe(&mut self, pattern: &str) {
            self.send(ClientMsg::Unsubscribe { pattern: pattern.into() }).await;
            let reply = self.read(Duration::from_millis(500)).await;
            assert!(matches!(reply, Some(ServerMsg::Ack)), "expected Ack, got {reply:?}");
        }
    }

    const QUIET: Duration = Duration::from_millis(200);

    fn setup() -> (Bus, mpsc::Sender<Request>, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(4);
        (Bus::new(64), tx, rx)
    }

    fn query() -> log::Msg {
        log::Msg::Request(log::Request::Query(log::Filter::default()))
    }

    #[test]
    fn patterns() {
        for (pattern, topic, matches) in [
            ("system/ready", "system/ready", true),
            ("system/*", "system/ready", true),
            ("system/*", "network/up", false),
            ("aipe/*", "aipe/123/log", false),
            ("aipe/**", "aipe/123/log", true),
            ("system/**", "system", false),
            ("**", "system/ready", true),
            ("**/ready", "a/b/ready", true),
        ] {
            let glob = parse(pattern, 0).unwrap();
            assert_eq!(glob.matches_with(topic, MATCH), matches, "{pattern} on {topic}");
        }
        assert!(parse("sys**", 0).is_err(), "** must be a whole level");
    }

    #[tokio::test]
    async fn state_on_subscribe() {
        let (bus, tx, _rx) = setup();
        let root = storage::MountInfo {
            part: storage::PartInfo { name: "vda2".into(), dev_path: "/dev/vda2".into(), size_bytes: 0 },
            label: "qdos".into(),
            fs_uuid: String::new(),
            mount_point: "/qdos".into(),
        };
        bus.lock().retain("storage/root", "storage/root", storage::Event::Root(root));
        let info = display::DisplayInfo { card: "card0".into(), dev_path: String::new(), connectors: vec![] };
        bus.lock().retain("display/card0", "display/ready", display::Event::Ready(info));
        let mut client = Client::connect(&bus, &tx);

        client.subscribe("**").await;
        assert_eq!(client.delivery().await, "display/ready");
        assert_eq!(client.delivery().await, "storage/root");
        client.subscribe("storage/*").await;
        assert_eq!(client.delivery().await, "storage/root");
        assert!(client.read(QUIET).await.is_none());
    }

    #[tokio::test]
    async fn overlapping_patterns_deliver_once() {
        let (bus, tx, _rx) = setup();
        let mut client = Client::connect(&bus, &tx);
        client.subscribe("system/*").await;
        client.subscribe("**").await;

        bus.lock().publish("system/ready", sys_msg::Event::Ready);

        assert_eq!(client.delivery().await, "system/ready");
        assert!(client.read(QUIET).await.is_none(), "delivered twice");
    }

    #[tokio::test]
    async fn unsubscribe_removes_that_pattern() {
        let (bus, tx, _rx) = setup();
        let mut client = Client::connect(&bus, &tx);
        client.subscribe("a/*").await;
        client.subscribe("b/*").await;
        client.unsubscribe("a/*").await;
        client.unsubscribe("never/subscribed").await;

        bus.lock().publish("a/x", sys_msg::Event::Ready);
        bus.lock().publish("b/x", sys_msg::Event::Ready);

        assert_eq!(client.delivery().await, "b/x");
        assert!(client.read(QUIET).await.is_none());
    }

    #[tokio::test]
    async fn pattern_count_and_length_are_limited() {
        let (bus, tx, _rx) = setup();
        let mut client = Client::connect(&bus, &tx);
        for i in 0..MAX_PATTERNS {
            client.subscribe(&format!("p/{i}")).await;
        }
        client.send(ClientMsg::Subscribe { pattern: "p/one-too-many".into() }).await;
        assert!(matches!(client.read(QUIET).await, Some(ServerMsg::Error(_))));

        let mut client = Client::connect(&bus, &tx);
        client.subscribe(&"x".repeat(MAX_PATTERN_LEN)).await;
        client.send(ClientMsg::Subscribe { pattern: "x".repeat(MAX_PATTERN_LEN + 1) }).await;
        assert!(matches!(client.read(QUIET).await, Some(ServerMsg::Error(_))));
    }

    /// The client's task runs only after all ten events are sent, by then six
    /// past what a receiver holds.
    #[tokio::test]
    async fn a_client_that_lags_is_told_and_gets_the_state_again() {
        let bus = Bus::new(4);
        let (tx, _rx) = mpsc::channel(4);
        bus.lock().retain("system/ready", "system/ready", sys_msg::Event::Ready);
        let mut client = Client::connect(&bus, &tx);
        client.subscribe("**").await;
        assert_eq!(client.delivery().await, "system/ready");

        for _ in 0..10 {
            bus.lock().publish("test/flood", sys_msg::Event::Ready);
        }

        match client.read(QUIET).await {
            Some(ServerMsg::Error(e)) => assert!(e.contains("6 events"), "{e}"),
            other => panic!("expected Error, got {other:?}"),
        }
        assert_eq!(client.delivery().await, "system/ready");
        assert!(client.read(QUIET).await.is_none(), "events covered by the state delivered");
    }

    #[tokio::test]
    async fn stopping_reaches_the_clients_and_closes_the_socket() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/ipc-test");
        let path = dir.join("stopping.sock");
        let bus = Bus::new(16);
        let (tx, _rx) = mpsc::channel(4);
        let server = tokio::spawn({
            let (path, bus) = (path.clone(), bus.clone());
            async move { run(&path, bus, tx).await }
        });
        while !path.exists() {
            sleep(Duration::from_millis(10)).await;
        }
        let mut subscribed = Client::new(UnixStream::connect(&path).await.unwrap());
        subscribed.subscribe("system/*").await;
        let mut other = Client::new(UnixStream::connect(&path).await.unwrap());
        other.unsubscribe("system/*").await;

        bus.lock().forget("system/ready", STOPPING, sys_msg::Event::Stopping);

        assert_eq!(subscribed.delivery().await, STOPPING);
        assert!(subscribed.closed().await);
        assert!(other.closed().await);
        server.await.unwrap().unwrap();
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn subscribe_then_receive_delivery() {
        let (bus, tx, _rx) = setup();
        let mut client = Client::connect(&bus, &tx);
        client.subscribe("system/*").await;

        bus.lock().publish("system/ready", sys_msg::Event::Ready);

        match client.read(Duration::from_millis(500)).await {
            Some(ServerMsg::Delivery(env)) => assert_eq!(env.topic, "system/ready"),
            other => panic!("expected Delivery, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn shutdown_and_reboot_are_requests_without_a_reply() {
        let (bus, tx, mut rx) = setup();
        let mut client = Client::connect(&bus, &tx);

        client.publish("system/shutdown", sys_msg::Event::Stopping).await;
        client.publish("system/reboot", query()).await;
        // Its Ack is the first frame: the requests sent nothing back.
        client.subscribe("system/*").await;

        assert_eq!(rx.try_recv(), Ok(Request::Shutdown));
        assert_eq!(rx.try_recv(), Ok(Request::Reboot));
    }

    #[tokio::test]
    async fn forged_event_on_a_request_topic_is_denied() {
        let (bus, tx, mut rx) = setup();
        let mut listener = Client::connect(&bus, &tx);
        listener.subscribe("**").await;
        let mut forger = Client::connect(&bus, &tx);

        let iface = network::InterfaceInfo {
            name: "eth0".into(),
            mac: String::new(),
            kind: network::InterfaceKind::Ethernet,
            link_state: network::LinkState::Up,
            index: 2,
            mtu: 1500,
        };
        let event = network::Msg::Event(network::Event::InterfaceUp(iface));
        forger.publish("network/request", event).await;

        let reply = forger.read(QUIET).await;
        assert!(matches!(reply, Some(ServerMsg::Error(_))), "expected Error, got {reply:?}");
        assert!(listener.read(QUIET).await.is_none(), "the forged event reached a client");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn log_query_is_answered_to_the_requester_only() {
        let (bus, tx, _rx) = setup();
        let mut listener = Client::connect(&bus, &tx);
        listener.subscribe("log/*").await;
        let mut client = Client::connect(&bus, &tx);

        client.publish("log/request", query()).await;

        match client.read(Duration::from_millis(500)).await {
            Some(ServerMsg::Delivery(env)) => {
                assert_eq!(env.topic, "log/response");
                assert!(matches!(env.msg, Msg::Log(log::Msg::Response(log::Response::Entries(_)))));
            }
            other => panic!("expected Delivery, got {other:?}"),
        }
        assert!(listener.read(QUIET).await.is_none(), "the reply reached another client");
    }

    #[tokio::test]
    async fn full_ring_reply_fits_in_a_frame() {
        for i in 0..crate::logs::RING_CAPACITY {
            crate::logs::record(log::LogEntry {
                ts_ns: i as u64,
                level: log::Level::Info,
                target: "test".into(),
                message: format!("{i:01000}"),
            });
        }
        let (bus, tx, _rx) = setup();
        let mut client = Client::connect(&bus, &tx);

        client.publish("log/request", query()).await;

        let Some(ServerMsg::Delivery(env)) = client.read(Duration::from_secs(2)).await else {
            panic!("no reply");
        };
        let Msg::Log(log::Msg::Response(log::Response::Entries(entries))) = env.msg else {
            panic!("not log entries");
        };
        assert!(entries.len() > 900, "only {} entries", entries.len());
        assert_eq!(entries.last().unwrap().ts_ns, crate::logs::RING_CAPACITY as u64 - 1);
    }

    #[tokio::test]
    async fn publish_to_event_topic_is_denied() {
        let (bus, tx, _rx) = setup();
        let mut client = Client::connect(&bus, &tx);

        client.publish("system/ready", sys_msg::Event::Ready).await;

        let reply = client.read(QUIET).await;
        assert!(matches!(reply, Some(ServerMsg::Error(_))), "expected Error, got {reply:?}");
    }
}
