//! The session's rules, case by case, and two endpoints over a dirty channel.

mod common;

use common::{decode, hello, wire, Got, Rng, BOOT_TEXT};
use link::{Decoder, Event, Frame, Hello, Session, BODY_MAX, VERSION};
use std::{collections::VecDeque, num::NonZeroU32};

fn id(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

/// A session with id 1 that is up with a peer of id 2.
fn up() -> Session {
    let mut a = Session::new(id(1), [0xA; 32]);
    a.receive(Frame::Hello(hello(2, 0)));
    assert_eq!(a.receive(Frame::Hello(hello(2, 1))), Some(Event::Up));
    a
}

fn peer(hello: Hello, up: bool) -> Option<Event<'static>> {
    Some(Event::Peer { hello, up })
}

#[test]
fn a_handshake() {
    let (mut a, mut b) = (Session::new(id(1), [0xA; 32]), Session::new(id(2), [0xB; 32]));
    assert_eq!(a.hello(), Hello { version: VERSION, session: id(1), heard: None, identity: [0xA; 32] });
    // No message before a hello is held; then delivered, before the peer has heard us.
    assert_eq!(b.receive(Frame::Message(b"x")), None);
    assert_eq!(b.receive(Frame::Hello(a.hello())), peer(a.hello(), false));
    assert_eq!(b.receive(Frame::Message(b"x")), Some(Event::Message(b"x")));
    assert_eq!(b.hello().heard, Some(id(1)));
    assert_eq!(a.receive(Frame::Hello(b.hello())), peer(b.hello(), true));
    assert!(a.is_up() && !b.is_up());
    assert_eq!(b.receive(Frame::Hello(a.hello())), Some(Event::Up));
    // Heartbeats change nothing.
    for _ in 0..3 {
        assert_eq!(b.receive(Frame::Hello(a.hello())), None);
        assert_eq!(a.receive(Frame::Hello(b.hello())), None);
    }
    assert!(a.is_up() && b.is_up());
    assert_eq!(a.receive(Frame::Message(b"x")), Some(Event::Message(b"x")));
}

/// A peer that heard us but is of another version is told, and not up; the same
/// session at our version is told, since it changed, and up.
#[test]
fn no_message_from_another_version() {
    let mut a = Session::new(id(1), [0xA; 32]);
    let other = Hello { version: VERSION + 1, ..hello(2, 1) };
    for (hello, up) in [(other, false), (hello(2, 1), true), (other, false)] {
        assert_eq!(a.receive(Frame::Hello(hello)), peer(hello, up), "version {}", hello.version);
        let message = up.then_some(Event::Message(b"x"));
        assert_eq!(a.receive(Frame::Message(b"x")), message, "version {}", hello.version);
        assert_eq!(a.hello().heard, Some(id(2)));
    }
}

/// The peer, up with this side, restarts: each case is the frames it then sends, and
/// the event each makes.
#[test]
fn each_restart_of_the_peer_makes_its_events() {
    let other = Hello { identity: [0x77; 32], ..hello(2, 1) };
    let h = |session, heard| Frame::Hello(hello(session, heard));
    let cases = [
        ("with a new id", vec![(h(3, 0), peer(hello(3, 0), false)), (h(3, 1), Some(Event::Up))]),
        // Its first hello was lost, and its second already echoes us: still a restart,
        // after which the caller resends its state.
        ("with a new id, its first hello lost", vec![(h(3, 1), peer(hello(3, 1), true))]),
        // A poor random source: its "heard" goes back to 0, so this side goes down, still
        // takes its messages, since its hello is held, and is up once the peer echoes it.
        ("under the same id", vec![
            (h(2, 0), Some(Event::Down)),
            (Frame::Message(b"x"), Some(Event::Message(b"x"))),
            (h(2, 1), Some(Event::Up)),
        ]),
        // A limit of the design: it looks like a heartbeat, so this side never resends
        // its state.
        ("under the same id, its first hello lost", vec![(h(2, 1), None)]),
        // Another identity is another peer, whatever its id: the SBC must not miss a new
        // firmware because the MCU's random source repeated.
        ("with another identity under the same id", vec![(Frame::Hello(other), peer(other, true))]),
    ];
    for (what, frames) in cases {
        let mut a = up();
        for (frame, event) in frames {
            assert_eq!(a.receive(frame), event, "{what}: {frame:?}");
            if let Frame::Hello(hello) = frame {
                assert_eq!(a.hello().heard, Some(hello.session), "{what}");
            }
        }
    }
    // This side restarted under the same id: it holds nothing, so the peer's hello is
    // new, and it is up at once, since the peer still holds a hello with this id.
    let mut a = Session::new(id(1), [0xA; 32]);
    assert_eq!(a.receive(h(2, 1)), peer(hello(2, 1), true));
}

/// A tty that is not yet raw echoes what it receives: our own hello, read back, is
/// ignored, before a peer and after one.
#[test]
fn our_own_hello_echoed_is_ignored() {
    let mut a = Session::new(id(1), [0xA; 32]);
    assert_eq!(a.receive(Frame::Hello(a.hello())), None);
    assert_eq!(a.hello().heard, None);
    assert_eq!(a.receive(Frame::Message(b"x")), None);
    let mut a = up();
    let ours = a.hello();
    assert_eq!(a.receive(Frame::Hello(ours)), None);
    assert!(a.is_up());
    assert_eq!(a.hello(), ours);
    assert_eq!(a.receive(Frame::Message(b"x")), Some(Event::Message(b"x")));
}

// The model: two endpoints joined by two byte queues.

/// Steps between heartbeats.
const PERIOD: u64 = 16;

/// The frame a byte in a queue belongs to: the sender's, by its index in the sender's
/// `sent`, or the receiver's own, echoed back to it.
#[derive(Clone, Copy)]
enum Tag {
    Sent(usize),
    Echo(usize),
}

/// A byte in a queue, with the frame it belongs to, if any.
type Queue = VecDeque<(u8, Option<Tag>)>;

struct Sent {
    frame: Got,
    incarnation: usize,
}

struct Endpoint {
    identity: [u8; 32],
    session: Session,
    decoder: Decoder,
    /// The session id of each start.
    ids: Vec<u32>,
    next_hello: u64,
    periods: u64,
    /// Every frame written, by every start.
    sent: Vec<Sent>,
    /// Every byte written, before the channel touches it.
    written: Vec<u8>,
    /// The peer's frame the session holds, as an index into the peer's `sent`.
    held: Option<usize>,
    /// The frame the last non-zero byte belonged to.
    last_tag: Option<Tag>,
    /// The peer's messages delivered, as indices into its `sent`.
    delivered: Vec<usize>,
}

impl Endpoint {
    fn new(identity: [u8; 32], id: u32, out: &mut Queue) -> Self {
        let mut e = Endpoint {
            identity,
            session: Session::new(NonZeroU32::new(id).unwrap(), identity),
            decoder: Decoder::new(),
            ids: vec![],
            next_hello: 0,
            periods: 0,
            sent: vec![],
            written: vec![],
            held: None,
            last_tag: None,
            delivered: vec![],
        };
        e.start(id, 0, out);
        e
    }

    /// A start, or a reset: everything but the logs is lost.
    fn start(&mut self, id: u32, now: u64, out: &mut Queue) {
        self.ids.push(id);
        self.session = Session::new(NonZeroU32::new(id).unwrap(), self.identity);
        self.decoder = Decoder::new();
        (self.held, self.last_tag) = (None, None);
        self.next_hello = now + PERIOD;
        self.send(Got::Hello(self.session.hello()), out);
    }

    fn send(&mut self, frame: Got, out: &mut Queue) {
        let (tag, bytes) = (self.sent.len(), wire(frame.frame()));
        out.extend(bytes.iter().map(|&b| (b, Some(Tag::Sent(tag)))));
        self.written.extend(&bytes);
        self.sent.push(Sent { frame, incarnation: self.ids.len() - 1 });
    }

    /// The caller sends its state when it changes, and when the session comes up.
    fn send_state(&mut self, rng: &mut Rng, out: &mut Queue) {
        let body = if rng.one_in(8) { rng.some(BODY_MAX + 1) } else { rng.some(16) };
        self.send(Got::Message(body), out);
    }

    fn tick(&mut self, now: u64, rng: &mut Rng, out: &mut Queue) {
        if now == self.next_hello {
            self.periods += 1;
            self.next_hello += PERIOD;
            self.send(Got::Hello(self.session.hello()), out);
        }
        if self.session.is_up() && rng.one_in(4) {
            self.send_state(rng, out);
        }
    }

    /// Takes a byte from the peer, and checks what it makes.
    fn take(&mut self, (byte, tag): (u8, Option<Tag>), peer: &Endpoint, rng: &mut Rng, out: &mut Queue) {
        if byte != 0 {
            self.last_tag = tag;
        }
        let Some(frame) = self.decoder.push(byte) else { return };
        // A frame comes out at a zero, after its own last byte.
        let t = match self.last_tag.expect("a frame made of no sent byte") {
            Tag::Sent(t) => t,
            Tag::Echo(t) => {
                assert_eq!(Got::from(frame), self.sent[t].frame, "an echo of a frame that was not sent");
                let (hello, up) = (self.session.hello(), self.session.is_up());
                assert_eq!(self.session.receive(frame), None, "our own hello made an event");
                assert_eq!((self.session.hello(), self.session.is_up()), (hello, up), "our own hello changed the session");
                return;
            }
        };
        assert_eq!(Got::from(frame), peer.sent[t].frame, "a frame that was not sent");
        if let Frame::Hello(_) = frame {
            self.held = Some(t);
        }
        match self.session.receive(frame) {
            Some(Event::Message(_)) => {
                // 2: not sent before the hello held, and one is held.
                let held = self.held.expect("a message delivered with no hello held");
                assert!(t > held, "message {t} was sent before the hello held, {held}");
                // 1: in order, and once.
                assert!(self.delivered.last().is_none_or(|&last| t > last), "message {t} out of order or again");
                // From the start whose hello is held, or one the peer cannot tell from it.
                let (m, h) = (peer.sent[t].incarnation, peer.sent[held].incarnation);
                assert_eq!(peer.ids[m], peer.ids[h], "message {t} is from start {m}, the hello held from start {h}");
                self.delivered.push(t);
            }
            Some(Event::Up | Event::Peer { up: true, .. }) => self.send_state(rng, out),
            _ => {}
        }
    }
}

/// How dirty the channel is: one byte in `rate` is damaged.
#[derive(Clone, Copy)]
enum Channel {
    Clean,
    Dirty { rate: usize },
}

/// Carries what is queued from one endpoint to the other: all of it when clean, some
/// of it, damaged, when dirty: bytes changed, dropped, inserted, and boot text.
fn carry(from: &mut Queue, channel: Channel, rng: &mut Rng) -> Vec<(u8, Option<Tag>)> {
    let Channel::Dirty { rate } = channel else { return from.drain(..).collect() };
    let n = rng.below(from.len() + 1).min(96);
    let mut out = vec![];
    for (byte, tag) in from.drain(..n) {
        if !rng.one_in(rate) {
            out.push((byte, tag));
            continue;
        }
        match rng.below(5) {
            0 => out.push((byte ^ (rng.byte() | 1), None)),
            1 => {}
            2 => out.extend([(rng.byte(), None), (byte, tag)]),
            3 => out.extend([(0, None), (byte, tag)]),
            _ => out.extend(BOOT_TEXT.iter().map(|&b| (b, None)).chain([(byte, tag)])),
        }
    }
    out
}

struct Model {
    rng: Rng,
    now: u64,
    ends: [Endpoint; 2],
    /// `queues[i]` carries what `ends[i]` writes.
    queues: [Queue; 2],
}

impl Model {
    fn new(seed: u64) -> Self {
        let mut queues = [Queue::new(), Queue::new()];
        let a = Endpoint::new([0xA; 32], 1, &mut queues[0]);
        let b = Endpoint::new([0xB; 32], 2, &mut queues[1]);
        Model { rng: Rng(seed), now: 0, ends: [a, b], queues }
    }

    /// `ends[i]` resets: the tail of what it had queued is lost, likely mid-frame, as is
    /// a part of what was on its way to it, and any echo of its own frames; half the
    /// time its tty, opened again and not yet raw, echoes the peer's latest hello back
    /// whole; its ROM prints; it starts again, under the same id one time in four.
    fn reset(&mut self, i: usize) {
        let rng = &mut self.rng;
        let [q0, q1] = &mut self.queues;
        let (out, inbound) = if i == 0 { (q0, q1) } else { (q1, q0) };
        out.truncate(rng.below(out.len() + 1));
        inbound.drain(..rng.below(inbound.len() + 1));
        inbound.retain(|(_, tag)| !matches!(tag, Some(Tag::Echo(_))));
        if rng.one_in(2) {
            // A hello at each start: the peer's latest is of its current one.
            let peer = &self.ends[1 - i];
            let t = peer.sent.iter().rposition(|s| matches!(s.frame, Got::Hello(_))).unwrap();
            out.extend(wire(peer.sent[t].frame.frame()).into_iter().map(|b| (b, Some(Tag::Echo(t)))));
        }
        out.extend(BOOT_TEXT.iter().map(|&b| (b, None)));
        let end = &mut self.ends[i];
        let id = if rng.one_in(4) { *end.ids.last().unwrap() } else { rng.next() as u32 | 1 };
        end.start(id, self.now, out);
    }

    fn step(&mut self, channel: Channel) {
        self.now += 1;
        if let Channel::Dirty { .. } = channel {
            for i in 0..2 {
                if self.rng.one_in(200) {
                    self.reset(i);
                }
            }
        }
        for i in 0..2 {
            self.ends[i].tick(self.now, &mut self.rng, &mut self.queues[i]);
        }
        // Clean means prompt: everything written this step arrives this step, replies too.
        loop {
            for i in 0..2 {
                let bytes = carry(&mut self.queues[i], channel, &mut self.rng);
                let [a, b] = &mut self.ends;
                let (from, to) = if i == 0 { (&*a, b) } else { (&*b, a) };
                for byte in bytes {
                    to.take(byte, from, &mut self.rng, &mut self.queues[1 - i]);
                }
            }
            if matches!(channel, Channel::Dirty { .. }) || self.queues.iter().all(VecDeque::is_empty) {
                break;
            }
        }
    }

    fn both_up(&self) -> bool {
        self.ends.iter().all(|e| e.session.is_up())
    }
}

/// Two endpoints over a channel that, in each round, first damages, drops and inserts
/// bytes, injects boot text and resets either side, then is clean. Checked: every frame
/// read was sent, unchanged; properties 1 and 2 at each delivery; then, in each clean
/// spell, both up within two periods, every message sent from then on delivered once
/// and in order; and the hellos each side wrote.
#[test]
fn a_dirty_channel_then_a_clean_one() {
    let mut m = Model::new(7);
    for round in 0..2000 {
        let rate = [20, 100, 1000][m.rng.below(3)];
        for _ in 0..m.rng.below(400) {
            m.step(Channel::Dirty { rate });
        }

        // 3: up within two periods of the channel turning clean.
        for steps in 0.. {
            if m.both_up() {
                break;
            }
            assert!(steps < 2 * PERIOD, "round {round}: not up after two periods of a clean channel");
            m.step(Channel::Clean);
        }
        // Then every message is delivered once, in order.
        let marks = m.ends.each_ref().map(|e| e.sent.len());
        for _ in 0..3 * PERIOD {
            m.step(Channel::Clean);
            assert!(m.both_up(), "round {round}: down on a clean channel");
        }
        for (i, mark) in marks.into_iter().enumerate() {
            let (from, to) = (&m.ends[i], &m.ends[1 - i]);
            let sent: Vec<usize> =
                (mark..from.sent.len()).filter(|&t| matches!(from.sent[t].frame, Got::Message(_))).collect();
            let delivered: Vec<usize> = to.delivered.iter().copied().filter(|&t| t >= mark).collect();
            assert!(!sent.is_empty(), "round {round}: nothing sent");
            assert_eq!(delivered, sent, "round {round}: what {i} sent once up");
        }
    }
    // 4: no storm: the hellos each side wrote are its starts and its periods.
    for e in &m.ends {
        let hellos = decode(&e.written).iter().filter(|f| matches!(f, Got::Hello(_))).count() as u64;
        assert_eq!(hellos, e.ids.len() as u64 + e.periods);
    }
}
