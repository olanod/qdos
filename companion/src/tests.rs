//! The link with a fake clock: every instant is the start plus a duration.

use super::*;
use link::{VERSION, encode};

const SBC: u32 = 0x5bc;
const MCU: [u8; 32] = [7; 32];

fn id(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A hello of the peer's.
fn hello(session: u32, heard: Option<u32>) -> Hello {
    Hello { version: VERSION, session: id(session), heard: heard.map(id), identity: MCU }
}

fn wire(hello: Hello) -> Vec<u8> {
    encode(Frame::Hello(hello), &mut [0; WIRE_MAX]).unwrap().to_vec()
}

/// The link, the start, and what it sent and reported so far.
struct Rig {
    link: Link,
    start: Instant,
    sent: Vec<(Duration, Hello)>,
    reports: Vec<Report>,
}

impl Rig {
    fn new() -> Self {
        let start = Instant::now();
        Rig { link: Link::new(id(SBC), start), start, sent: Vec::new(), reports: Vec::new() }
    }

    /// Ticks at each deadline up to `at`, and once at `at`.
    fn run(&mut self, at: Duration) {
        while self.link.deadline() <= self.start + at {
            let deadline = self.link.deadline();
            self.tick(deadline - self.start);
            assert!(self.link.deadline() > deadline, "a tick at the deadline left it where it was");
        }
        self.tick(at);
    }

    fn tick(&mut self, at: Duration) {
        let (mut out, reports) = ([0; WIRE_MAX], &mut self.reports);
        if let Some(bytes) = self.link.tick(self.start + at, &mut out, |r| reports.push(r)) {
            let mut decoder = Decoder::new();
            let mut hellos = bytes.iter().filter_map(|&b| match decoder.push(b) {
                Some(Frame::Hello(hello)) => Some(hello),
                _ => None,
            });
            let (Some(hello), None) = (hellos.next(), hellos.next()) else { panic!("not one hello: {bytes:02x?}") };
            self.sent.push((at, hello));
        }
    }

    /// Runs to `at`, then feeds `bytes` there.
    fn feed(&mut self, at: Duration, bytes: &[u8]) {
        self.run(at);
        self.link.receive(bytes, self.start + at, |r| self.reports.push(r));
    }

    fn reports(&mut self) -> Vec<Report> {
        std::mem::take(&mut self.reports)
    }
}

fn peer(version: u16) -> Report {
    Report::Hello { version, identity: MCU }
}

/// One at the start and one each period, whenever it is called: late, it keeps to
/// the periods, and after periods it was not called in at all it sends one and
/// starts again from there.
#[test]
fn a_hello_at_the_start_and_every_period() {
    let mut rig = Rig::new();
    for at in [0, 1, 999, 1000, 1001, 1500, 2999, 3000] {
        rig.tick(ms(at));
    }
    rig.tick(ms(7500));
    rig.run(ms(10_000));
    let times: Vec<_> = rig.sent.iter().map(|(at, _)| at.as_millis()).collect();
    assert_eq!(times, [0, 1000, 2999, 3000, 7500, 8500, 9500]);
    for (_, hello) in &rig.sent {
        assert_eq!(*hello, Hello { version: VERSION, session: id(SBC), heard: None, identity: IDENTITY });
    }
}

#[test]
fn a_peer_is_reported_then_up_and_heard() {
    let mut rig = Rig::new();
    rig.feed(ms(100), &wire(hello(9, None)));
    assert_eq!(rig.reports(), [peer(VERSION)]);
    rig.feed(ms(1100), &wire(hello(9, Some(SBC))));
    assert_eq!(rig.reports(), [Report::Up]);
    // A heartbeat says nothing new.
    rig.feed(ms(2100), &wire(hello(9, Some(SBC))));
    rig.run(ms(2500));
    assert_eq!(rig.reports(), []);
    assert_eq!(rig.sent.last().unwrap().1.heard, Some(id(9)));
}

/// It heard our first hello before we heard its own.
#[test]
fn a_peer_that_heard_us_first_is_up_at_once() {
    let mut rig = Rig::new();
    rig.feed(ms(100), &wire(hello(9, Some(SBC))));
    assert_eq!(rig.reports(), [peer(VERSION), Report::Up]);
}

#[test]
fn silence_is_reported_once_and_ends_with_the_next_hello() {
    let mut rig = Rig::new();
    rig.feed(ms(500), &wire(hello(9, Some(SBC))));
    assert_eq!(rig.reports(), [peer(VERSION), Report::Up]);
    rig.run(ms(3499));
    assert_eq!(rig.reports(), []);
    rig.run(ms(3500));
    assert_eq!(rig.reports(), [Report::Silent]);
    rig.run(ms(10_000));
    assert_eq!(rig.reports(), []);
    // The same peer, which went on hearing us: up again, though it says nothing new.
    rig.feed(ms(10_100), &wire(hello(9, Some(SBC))));
    assert_eq!(rig.reports(), [Report::Up]);
    rig.run(ms(20_000));
    assert_eq!(rig.reports(), [Report::Silent]);
    // A new one, up once it has heard us.
    rig.feed(ms(20_100), &wire(hello(10, None)));
    assert_eq!(rig.reports(), [peer(VERSION)]);
    rig.feed(ms(21_100), &wire(hello(10, Some(SBC))));
    assert_eq!(rig.reports(), [Report::Up]);
}

/// Our own hello, echoed by a tty not yet raw, is no peer's: it neither ends
/// silence nor puts it off, and is never reported.
#[test]
fn our_own_echoed_hello_is_not_heard() {
    let mut rig = Rig::new();
    let ours = wire(Hello { version: VERSION, session: id(SBC), heard: None, identity: IDENTITY });
    rig.feed(ms(2500), &ours);
    rig.run(ms(3000));
    assert_eq!(rig.reports(), [Report::Silent], "the echo put silence off");
    rig.feed(ms(4000), &ours);
    rig.run(ms(5000));
    assert_eq!(rig.reports(), [], "the echo ended silence");
    rig.feed(ms(5100), &wire(hello(9, Some(SBC))));
    assert_eq!(rig.reports(), [peer(VERSION), Report::Up]);
}

/// The system learns that the MCU says nothing, and when it speaks.
#[test]
fn a_peer_never_heard_is_silent() {
    let mut rig = Rig::new();
    rig.run(ms(2999));
    assert_eq!(rig.reports(), []);
    rig.run(ms(60_000));
    assert_eq!(rig.reports(), [Report::Silent]);
    rig.feed(ms(60_100), &wire(hello(9, None)));
    assert_eq!(rig.reports(), [peer(VERSION)]);
}

#[test]
fn another_version_is_reported_and_never_up() {
    let mut rig = Rig::new();
    let other = Hello { version: VERSION + 1, ..hello(9, Some(SBC)) };
    for at in 0..5 {
        rig.feed(ms(at * 1000 + 100), &wire(other));
    }
    assert_eq!(rig.reports(), [peer(VERSION + 1)]);
}

/// It restarted under the same session id, and its first hello was lost.
#[test]
fn a_peer_that_stops_hearing_us_is_down() {
    let mut rig = Rig::new();
    rig.feed(ms(100), &wire(hello(9, Some(SBC))));
    rig.feed(ms(1100), &wire(hello(9, Some(SBC + 1))));
    assert_eq!(rig.reports(), [peer(VERSION), Report::Up, Report::Down]);
}

/// Boot text, bytes at random and frames cut short, between heartbeats.
#[test]
fn noise_changes_nothing() {
    let mut rig = Rig::new();
    rig.feed(ms(100), &wire(hello(9, Some(SBC))));
    assert_eq!(rig.reports(), [peer(VERSION), Report::Up]);
    let boot = b"ESP-ROM:esp32s3-20210327\r\nrst:0x1 (POWERON),boot:0x8 (SPI_FAST_FLASH_BOOT)\r\n";
    let mut seed = 0x2545_f491_u32;
    let mut random = |n| -> Vec<u8> {
        (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect()
    };
    let heartbeat = wire(hello(9, Some(SBC)));
    for period in 1..200u64 {
        let cut = &heartbeat[..period as usize % heartbeat.len()];
        let other = wire(hello(10 + period as u32, None));
        let noise = [&boot[..], &random(300), cut, &other[1..other.len() - 1], &random(5), &heartbeat].concat();
        rig.feed(ms(period * 1000 + 100), &noise);
    }
    assert_eq!(rig.reports(), []);
    assert!(rig.link.session.is_up());
}

/// A peer that changes its identity with every frame gets the system no more than
/// the budget's reports a period, and the last says what it said last.
#[test]
fn a_flood_of_peers_is_coalesced() {
    let mut rig = Rig::new();
    let mut identity = [0; 32];
    for (n, at) in (0..1000u32).zip((0..).map(|i| ms(100 + i * 3))) {
        identity[..4].copy_from_slice(&n.to_le_bytes());
        rig.feed(at, &wire(Hello { identity, ..hello(9, Some(SBC)) }));
    }
    let mut reports = rig.reports();
    // The flood took three periods and a bit: one budget each, and one at the start.
    assert_eq!(reports.len(), 4 * BURST as usize);
    rig.run(ms(5000));
    reports.extend(rig.reports());
    assert_eq!(reports[reports.len() - 2..], [Report::Hello { version: VERSION, identity }, Report::Up]);
}

#[test]
fn reports_fit_their_limit() {
    let largest = Report::Hello { version: u16::MAX, identity: [0xff; 32] };
    assert_eq!(postcard::to_slice(&largest, &mut [0; 64]).unwrap().len(), REPORT_MAX);
    let reports = [largest, peer(VERSION), Report::Up, Report::Down, Report::Silent, Report::Flashing, Report::Flashed];
    for report in reports.into_iter().chain([Fault::Image, Fault::Tty].map(Report::FlashFailed)) {
        let mut buf = [0; REPORT_MAX];
        let bytes = postcard::to_slice(&report, &mut buf).unwrap();
        assert_eq!(postcard::from_bytes::<Report>(bytes), Ok(report));
    }
}
