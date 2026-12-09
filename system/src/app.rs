//! The apps: the less-privileged processes the daemon starts, those the image's
//! manifest declares (B5). Each gets one end of a socket pair as fd 3, its
//! connection, and nothing else of the daemon's, and its stderr is logged. Each runs
//! as a user of its own, in a cgroup of its own, and is killed with whatever it
//! started.

use std::{
    collections::BTreeSet,
    fmt, io, mem,
    os::fd::{AsFd, OwnedFd, RawFd},
    process::{Command, Stdio},
    time::Duration,
};

use qdos_system_api::{
    Request,
    apps::{self, App, Name},
    decode,
};
use rustix::{
    fs::{Mode, OFlags, openat},
    net::{AddressFamily, SocketFlags, SocketType, socketpair},
    process::{Signal, WaitIdStatus},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    net::unix::pipe,
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tracing::{error, info, warn};

use crate::{
    bus::Bus,
    child::{Child, how},
};
use connection::{Connection, Device};

mod connection;

/// The first app's uid and gid, and the next app's the next, in name order. They own
/// nothing on the device. An app's id follows from its place in the distro, so one
/// added or removed shifts the others': nothing holds files by them until apps are
/// granted storage.
const FIRST_ID: u32 = 1000;
/// The descriptor its end of the connection gets.
const CONNECTION: RawFd = 3;
/// Its stderr is cut into lines of at most this many bytes.
const MAX_LINE: usize = 4096;
/// What the apps may log together: `LOG_BURST` bytes at once, then `LOG_RATE` a
/// second, each an equal share. Their log is the serial console, which is slow and
/// written as each line comes, and the ring kept for a failure. The burst is what a
/// stop can have ahead of its own lines on a console of 115200 baud and still end in
/// time: it took 0.9 s of its 2 s at most, in a VM whose console was read at that
/// speed.
const LOG_BURST: u32 = 8 << 10;
const LOG_RATE: u32 = 2 << 10;
/// What the logger puts before a line: its time, level and target.
const LOG_PREFIX: u32 = 32;
/// How long it has to end once told the system is stopping, and then after SIGTERM.
const GRACE: Duration = Duration::from_millis(200);
/// How long a stop waits for the kill to end it. Its end closes what it holds,
/// and the kernel takes milliseconds over each input device: past this it is the
/// supervisor that reaps it.
const KILLED: Duration = Duration::from_millis(100);

/// The running apps, stopped when this is stopped or dropped.
#[derive(Default)]
pub struct Apps(Vec<(oneshot::Sender<()>, JoinHandle<()>)>);

impl Apps {
    /// Stops them all at once. Each gets what it was not sent yet and its
    /// connection's end, `GRACE` to end, SIGTERM and `GRACE` again, then the kill;
    /// each is reaped.
    pub async fn stop(self) {
        // Each stop begins as its sender is dropped, all before any is waited for.
        let tasks: Vec<_> = self.0.into_iter().map(|(_, task)| task).collect();
        for task in tasks {
            let _ = task.await;
        }
    }
}

/// What the essential apps of the manifest, those not optional, have told since the
/// start: a trial commits once none is waiting, and rolls back if one failed before.
#[derive(Debug, PartialEq)]
pub struct Essential {
    /// Those not ready yet.
    pub waiting: BTreeSet<Name>,
    /// What failed first.
    pub failed: Option<Failed>,
}

/// What can fail a trial.
#[derive(Clone, Debug, PartialEq)]
pub enum Failed {
    /// An essential app, ready or not: it did not start, or it ended or broke the
    /// protocol before a stop.
    App(Name),
    /// The image has a manifest that cannot be read, decoded or checked.
    Manifest,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Failed::App(name) => write!(f, "essential app {name} failed"),
            Failed::Manifest => write!(f, "the apps' manifest is broken"),
        }
    }
}

impl Essential {
    /// At the start of the apps of `manifest`, none if it is broken: each essential
    /// one waited for.
    pub fn of(manifest: Option<&[App]>) -> Self {
        let Some(apps) = manifest else {
            return Essential { waiting: BTreeSet::new(), failed: Some(Failed::Manifest) };
        };
        let waiting = apps.iter().filter(|app| !app.optional).map(|app| app.name.clone()).collect();
        Essential { waiting, failed: None }
    }

    /// Whether every essential app is ready, or what failed.
    pub fn ready(&self) -> Result<bool, &Failed> {
        match &self.failed {
            Some(failed) => Err(failed),
            None => Ok(self.waiting.is_empty()),
        }
    }

    /// `app` failed: kept if it is essential and nothing failed before. Tells
    /// whether it was.
    pub fn fail(&mut self, app: &App) -> bool {
        let first = !app.optional && self.failed.is_none();
        if first {
            self.failed = Some(Failed::App(app.name.clone()));
        }
        first
    }
}

/// Starts the apps of the image's manifest, each in the cgroup `cgroup` makes for
/// it, if any, from its name and how many apps there are. Each gets the events of
/// `bus` its grants allow, and sends its requests to `requests`. Warns when one
/// ends: it is not restarted. Returns them, and what their essential ones tell.
pub fn start(
    bus: Bus,
    requests: mpsc::Sender<Request>,
    mut cgroup: impl FnMut(&str, usize) -> Option<OwnedFd>,
) -> (Apps, watch::Receiver<Essential>) {
    let manifest = manifest(std::fs::read(apps::MANIFEST));
    let (essential, told) = watch::channel(Essential::of(manifest.as_deref()));
    let apps = manifest.unwrap_or_default();
    let shares = u32::try_from(apps.len()).unwrap_or(u32::MAX);
    let mut running = Vec::new();
    for (app, id) in apps.iter().zip(FIRST_ID..) {
        match spawn(app, id, cgroup(&app.name, apps.len()), essential.clone()) {
            Ok(process) => {
                let (stop, stopped) = oneshot::channel();
                let task = tokio::spawn(process.watch(bus.clone(), requests.clone(), shares, stopped));
                running.push((stop, task));
            }
            Err(e) => {
                error!("Starting app {} failed: {e}", app.name);
                essential.send_if_modified(|told| told.fail(app));
            }
        }
    }
    (Apps(running), told)
}

/// The apps the image's manifest names, as `read`, if they pass `apps::check`;
/// none without one. Nothing, logged, if it cannot be read, decoded or checked.
fn manifest(read: io::Result<Vec<u8>>) -> Option<Vec<App>> {
    let manifest = match read {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            info!("No apps in this image");
            return Some(Vec::new());
        }
        read => read.map_err(|e| e.to_string()).and_then(|bytes| {
            let apps: Vec<App> = decode(&bytes).map_err(|e| e.to_string())?;
            apps::check(&apps).map_err(|e| e.to_string())?;
            Ok(apps)
        }),
    };
    manifest.inspect_err(|e| error!("No app is started: {}: {e}", apps::MANIFEST)).ok()
}

/// What the daemon holds of an app's process.
struct Process {
    name: Name,
    child: Child,
    /// The `memory.events` of its cgroup and of that of all apps, if they have the
    /// memory controller.
    memory_events: Option<(OwnedFd, OwnedFd)>,
    stderr: pipe::Receiver,
    connection: Connection,
}

/// Starts `app` as uid and gid `id`, in the cgroup whose directory is `cgroup` if
/// there is one; its connection tells `essential` whether it is ready or failed.
/// Fails, and the program never runs, if it cannot join the cgroup or any privilege
/// cannot be dropped.
fn spawn(app: &App, id: u32, cgroup: Option<OwnedFd>, essential: watch::Sender<Essential>) -> io::Result<Process> {
    let (theirs, ours) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC;
    let read = |name| openat(cgroup.as_ref()?, name, flags, Mode::empty()).ok();
    let memory_events = read("memory.events").zip(read("../memory.events"));
    let mut command = Command::new(format!("{}/{}", apps::DIR, app.name));
    command.env_clear().current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = Child::spawn(&mut command, id, cgroup.as_ref(), &[(theirs.as_fd(), CONNECTION)])?;
    let stderr = child.stderr.take().expect("stderr is piped");
    let opened = pipe::Receiver::from_owned_fd(stderr.into())
        .and_then(|stderr| Ok((stderr, Connection::new(ours, Box::new(open), app.clone(), essential)?)));
    match opened {
        Ok((stderr, connection)) => {
            info!("Started app {} (pid {}, uid {id})", app.name, child.pid);
            Ok(Process { name: app.name.clone(), child, memory_events, stderr, connection })
        }
        // Not left running unwatched.
        Err(e) => {
            child.kill();
            Err(e)
        }
    }
}

/// Opens `device` for an app; returns the open file the daemon keeps and the
/// descriptor to send. An input device is opened read-only and non-blocking, and a
/// copy of that open file is sent. A card's open file is its master, which leases
/// every CRTC and connector the card has, and the lessee is sent.
fn open(device: &Device) -> io::Result<(OwnedFd, OwnedFd)> {
    match device {
        Device::Input(id) => {
            let file = rusty_input::open(rusty_input::DeviceId(id.0)).map_err(io::Error::other)?;
            Ok((file.try_clone()?, file))
        }
        Device::Card(card) => {
            let master = rusty_drm::open(format!("/dev/dri/{card}"))?;
            let rusty_drm::Resources { crtcs, connectors } = rusty_drm::resources(&master)?;
            let lessee = rusty_drm::create_lease(&master, &[crtcs, connectors].concat())?;
            Ok((master, lessee))
        }
    }
}

impl Process {
    /// Logs its stderr, at its share of the log, one of `shares`, and serves its
    /// connection until it ends, breaks the protocol, or `stop`. However it ended,
    /// nothing it started outlives it.
    async fn watch(self, bus: Bus, requests: mpsc::Sender<Request>, shares: u32, stop: oneshot::Receiver<()>) {
        let Process { name, child, memory_events, stderr, connection } = self;
        let prefix = format!("{name}: ");
        tokio::spawn(async move { read_lines(stderr, shares, &prefix, |line| info!(target: "app", "{line}")).await });
        serve(&name, &child, connection, &bus, &requests, stop).await;
        let read = |events| io::read_to_string(std::fs::File::from(events)).ok();
        let events = memory_events.and_then(|(own, all)| Some((read(own)?, read(all)?)));
        if let Some(why) = events.and_then(|(own, all)| oom_kill(&own, &all)) {
            warn!("App {name} was killed for want of memory: {why}");
        }
        child.kill();
    }
}

/// Serves the connection until the app ends, breaks the protocol, or `stop`, and
/// stops it then. Its connection tells as soon as it ends or breaks the protocol
/// before a stop: it failed.
async fn serve(
    name: &Name,
    child: &Child,
    mut connection: Connection,
    bus: &Bus,
    requests: &mpsc::Sender<Request>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut stopped = false;
    tokio::select! {
        ended = child.exited() => {
            warn!("App {name} ended: {}", how(ended));
            return connection.failed();
        },
        served = connection.serve(bus, requests) => if let Err(fault) = served {
            // A live process with no connection is worse than a dead one.
            warn!("App {name} {fault}: killing it");
            connection.failed();
            // Its devices are revoked now, not after the kill.
            drop(connection);
            child.kill();
            // However long its end takes, but a stop does not wait for it.
            return tokio::select! {
                biased;
                ended = child.exited() => warn!("App {name} ended: {}", how(ended)),
                _ = &mut stop => warn!("App {name} did not end"),
            };
        },
        _ = &mut stop => stopped = true,
    }
    if !stopped {
        // `Stopping` is out: the stop follows.
        tokio::select! {
            ended = child.exited() => return info!("App {name} stopped: {}", how(ended)),
            _ = stop => {}
        }
    }
    connection.finish();
    drop(connection);
    match end(child).await {
        Some(ended) => info!("App {name} stopped: {}", how(ended)),
        None => warn!("App {name} did not stop"),
    }
}

/// Gives the process `GRACE` to end, SIGTERM and `GRACE` again, then kills it
/// and gives that `KILLED`. Reaps it; nothing if it is still running then.
async fn end(child: &Child) -> Option<io::Result<WaitIdStatus>> {
    if let Ok(ended) = timeout(GRACE, child.exited()).await {
        return Some(ended);
    }
    child.signal(Signal::TERM);
    if let Ok(ended) = timeout(GRACE, child.exited()).await {
        return Some(ended);
    }
    child.kill();
    timeout(KILLED, child.exited()).await.ok()
}

/// How long `bytes` of the log take at `LOG_RATE`.
fn log_time(bytes: u32) -> Duration {
    Duration::from_secs(1) * bytes / LOG_RATE
}

/// Passes each line `from` sends to `each`, after `prefix`, as untrusted bytes:
/// decoded lossily, control characters escaped, and cut every `MAX_LINE` bytes,
/// before and after escaping. Its share of the log is one of `shares`: past
/// `LOG_BURST` and `LOG_RATE` shared so, a piece waits until it is paid for, and
/// the rest waits in the pipe, and its writer with it.
async fn read_lines(from: impl AsyncRead + Unpin, shares: u32, prefix: &str, mut each: impl FnMut(String)) {
    let mut from = BufReader::new(from);
    let mut line = Vec::with_capacity(MAX_LINE);
    // When what was logged so far, and the piece about to be, is paid for at its
    // share of `LOG_RATE`.
    let mut paid = Instant::now();
    loop {
        line.clear();
        match (&mut from).take(MAX_LINE as u64).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                for piece in escape(line.strip_suffix(b"\n").unwrap_or(&line)) {
                    let piece = prefix.to_owned() + &piece;
                    let cost = (piece.len() as u32 + LOG_PREFIX).saturating_mul(shares);
                    paid = paid.max(Instant::now()) + log_time(cost);
                    // At most its share of `LOG_BURST` ahead, the piece included.
                    let ahead = paid.saturating_duration_since(Instant::now());
                    if let Some(over) = ahead.checked_sub(log_time(LOG_BURST)) {
                        sleep(over).await;
                    }
                    each(piece);
                }
            }
        }
    }
}

/// Why the kernel's OOM killer took processes of an app, from the `memory.events`
/// of its cgroup, `own`, and of the cgroup of `all` apps; nothing if it took none.
/// `oom` counts only a cgroup's own limit. The apps' shares add up to the limit of
/// all, which an app that fills its share can reach first, so either counts.
fn oom_kill(own: &str, all: &str) -> Option<&'static str> {
    let count = |events: &str, key| {
        events.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(' ')?.parse::<u64>().ok()).unwrap_or(0)
    };
    match (count(own, "oom_kill"), count(own, "oom") + count(all, "oom")) {
        (0, _) => None,
        (_, 0) => Some("the system ran out of memory"),
        _ => Some("it reached its memory limit"),
    }
}

/// `bytes` decoded lossily, with control characters escaped, in lines of at most
/// `MAX_LINE` bytes: neither a character nor its escape is cut.
fn escape(bytes: &[u8]) -> Vec<String> {
    let (mut lines, mut line) = (Vec::new(), String::with_capacity(bytes.len().min(MAX_LINE)));
    for c in String::from_utf8_lossy(bytes).chars() {
        let escaped = c.is_control().then(|| c.escape_debug());
        if line.len() + escaped.as_ref().map_or(c.len_utf8(), ExactSizeIterator::len) > MAX_LINE {
            lines.push(mem::take(&mut line));
        }
        match escaped {
            Some(escaped) => line.extend(escaped),
            None => line.push(c),
        }
    }
    lines.push(line);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncWriteExt, time::sleep_until};

    fn name(name: &str) -> Name {
        Name::try_from(name.to_string()).unwrap()
    }

    fn app(app: &str, optional: bool) -> App {
        App { name: name(app), grants: vec![], optional }
    }

    /// Ready once every essential app is, none failed; what failed first, ready or
    /// not, or a broken manifest, is told instead.
    #[test]
    fn the_essential_apps_are_ready_once_each_is_and_none_failed() {
        let told = |waiting: &[&str], failed: Option<&str>| Essential {
            waiting: waiting.iter().map(|app| name(app)).collect(),
            failed: failed.map(|app| Failed::App(name(app))),
        };
        let vos = Failed::App(name("vos"));
        let cases = [
            ("no app", Essential::of(Some(&[])), Ok(true)),
            ("no essential app", Essential::of(Some(&[app("ui", true)])), Ok(true)),
            ("essential, not ready", Essential::of(Some(&[app("ui", true), app("vos", false)])), Ok(false)),
            ("essential, ready", told(&[], None), Ok(true)),
            ("essential, failed after it was ready", told(&[], Some("vos")), Err(&vos)),
            ("essential, failed before it was ready", told(&["vos"], Some("vos")), Err(&vos)),
            ("broken manifest", Essential::of(None), Err(&Failed::Manifest)),
        ];
        for (case, essential, expected) in cases {
            assert_eq!(essential.ready(), expected, "{case}");
        }
    }

    /// Only an essential app's failure is kept, and only the first.
    #[test]
    fn the_first_essential_app_to_fail_is_kept() {
        let mut essential = Essential::of(Some(&[app("a", false), app("b", false), app("ui", true)]));
        assert!(!essential.fail(&app("ui", true)));
        assert_eq!(essential.failed, None);
        assert!(essential.fail(&app("b", false)));
        assert!(!essential.fail(&app("a", false)));
        assert_eq!(essential.failed, Some(Failed::App(name("b"))));
    }

    /// No manifest is no apps; one that cannot be read, decoded or checked is
    /// broken, which fails a trial.
    #[test]
    fn no_manifest_is_no_apps_and_a_broken_one_fails() {
        let app = |name: &str| app(name, false);
        let encoded = |apps: &[App]| Ok(qdos_system_api::encode(&apps).unwrap());
        assert_eq!(manifest(Err(io::ErrorKind::NotFound.into())), Some(vec![]));
        assert_eq!(manifest(encoded(&[app("a"), app("b")])), Some(vec![app("a"), app("b")]));
        for broken in [Err(io::ErrorKind::PermissionDenied.into()), Ok(vec![0xff]), encoded(&[app("b"), app("a")])] {
            assert_eq!(manifest(broken), None);
        }
        assert_eq!(Essential::of(None).failed, Some(Failed::Manifest));
    }

    #[test]
    fn an_oom_kill_is_told_from_its_cgroup_events() {
        let events = |oom, kill| format!("low 0\nhigh 0\nmax 9\noom {oom}\noom_kill {kill}\noom_group_kill {oom}\n");
        let cases = [
            ((0, 0), (0, 0), None),
            ((0, 0), (1, 1), None),
            ((1, 2), (0, 2), Some("it reached its memory limit")),
            // One app, whose share is the limit of all, and that limit reached first.
            ((0, 2), (1, 2), Some("it reached its memory limit")),
            ((0, 1), (0, 1), Some("the system ran out of memory")),
        ];
        for ((own_oom, own_kill), (all_oom, all_kill), expected) in cases {
            assert_eq!(oom_kill(&events(own_oom, own_kill), &events(all_oom, all_kill)), expected);
        }
        assert_eq!(oom_kill("", ""), None);
    }

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(escape(b"a\tb\x1b[2Jc\r\0\x7f"), [r"a\tb\u{1b}[2Jc\r\0\u{7f}"]);
        assert_eq!(escape("é \u{85}".as_bytes()), [r"é \u{85}"]);
        assert_eq!(escape(b"\xff\xfe!"), ["\u{fffd}\u{fffd}!"]);
        assert_eq!(escape(b""), [""]);
    }

    /// A line of control characters grows sixfold escaped: it is cut again, between
    /// escapes, and so is one of characters that do not fill `MAX_LINE` evenly.
    #[test]
    fn an_escaped_line_is_cut_at_the_limit() {
        let lines = escape(&[0x1b; MAX_LINE]);
        assert_eq!(lines.len(), MAX_LINE.div_ceil(MAX_LINE / 6));
        assert!(lines.iter().all(|line| line.len() <= MAX_LINE && line.len() % 6 == 0), "{lines:?}");
        assert_eq!(lines.concat(), r"\u{1b}".repeat(MAX_LINE));
        let lines = escape("é".repeat(MAX_LINE / 2 + 1).as_bytes());
        assert_eq!(lines.iter().map(String::len).collect::<Vec<_>>(), [MAX_LINE, 2]);
    }

    /// The pieces of one line escaped are each paid for before they are logged:
    /// what was logged, each piece included, is never more than `LOG_BURST` ahead
    /// of the rate.
    #[tokio::test(start_paused = true)]
    async fn each_piece_of_an_escaped_line_is_paid_for() {
        let input = [[0x1b; MAX_LINE - 1].as_slice(), b"\n"].concat().repeat(4);
        let started = Instant::now();
        let mut logged = 0u32;
        read_lines(input.as_slice(), 1, "", |line| {
            logged += line.len() as u32 + LOG_PREFIX;
            let ahead = log_time(logged.saturating_sub(LOG_BURST)).saturating_sub(started.elapsed());
            assert!(ahead < Duration::from_millis(1), "{ahead:?} ahead of the rate after {logged} bytes");
        })
        .await;
        // Four lines of 4095 escapes of 6 bytes, each in 7 pieces.
        assert_eq!(logged, 4 * (6 * (MAX_LINE as u32 - 1) + 7 * LOG_PREFIX));
    }

    /// Past its burst an app is read at its rate, its share of the apps', however
    /// fast it writes and however long it was quiet before: what it did not log is
    /// not saved up.
    #[tokio::test(start_paused = true)]
    async fn a_flood_is_read_at_the_rate() {
        for shares in [1, 2] {
            let (mut theirs, ours) = tokio::io::duplex(64);
            let flood = tokio::spawn(async move {
                sleep(Duration::from_secs(3600)).await;
                let started = Instant::now();
                theirs.write_all(&b"flood\n".repeat(10_000)).await.unwrap();
                started
            });
            let mut logged = 0;
            read_lines(ours, shares, "", |line| logged += line.len() as u32 + LOG_PREFIX).await;
            assert_eq!(logged, 10_000 * (5 + LOG_PREFIX));
            let (took, at_the_rate) = (flood.await.unwrap().elapsed(), log_time(logged * shares - LOG_BURST));
            // The timer's grain is a millisecond.
            assert!(took.abs_diff(at_the_rate) < Duration::from_millis(2), "{shares}: {took:?}, not {at_the_rate:?}");
        }
    }

    /// Two apps: one floods, the other logs a short line a second, within its
    /// share. The flood does not hold the other's lines back, and neither ever
    /// logs more than half of `LOG_BURST` past half of `LOG_RATE`: both together,
    /// never more than `LOG_BURST` past `LOG_RATE`.
    #[tokio::test(start_paused = true)]
    async fn a_flood_holds_back_no_other_app() {
        let (mut flooding, flood) = tokio::io::duplex(64);
        let (mut quiet, calm) = tokio::io::duplex(64);
        tokio::spawn(async move { flooding.write_all(&[&[b'x'; 999][..], b"\n"].concat().repeat(1000)).await });
        let started = Instant::now();
        tokio::spawn(async move {
            for second in 0..60 {
                sleep_until(started + Duration::from_secs(second)).await;
                quiet.write_all(format!("{second}\n").as_bytes()).await.unwrap();
            }
        });
        let log = |logged: &mut u32, line: &str| {
            *logged += line.len() as u32 + LOG_PREFIX;
            let share = (f64::from(LOG_BURST) + f64::from(LOG_RATE) * started.elapsed().as_secs_f64()) / 2.0;
            assert!(f64::from(*logged) <= share + 1.0, "{logged} bytes logged after {:?}", started.elapsed());
        };
        let (mut flooded, mut calmed, mut late) = (0, 0, Duration::ZERO);
        let calm = read_lines(calm, 2, "", |line| {
            let second: u64 = line.parse().unwrap();
            late = late.max(started.elapsed() - Duration::from_secs(second));
            log(&mut calmed, &line);
        });
        tokio::join!(read_lines(flood, 2, "", |line| log(&mut flooded, &line)), calm);
        assert_eq!(late, Duration::ZERO);
        assert_eq!((flooded, calmed), (1000 * (999 + LOG_PREFIX), 10 * 33 + 50 * 34));
    }

    /// A line is cut at the limit, then each piece goes after the prefix.
    #[tokio::test(start_paused = true)]
    async fn lines_are_cut_at_the_limit() {
        let long = vec![b'x'; MAX_LINE * 2 + 1];
        let input = [b"one\n".as_slice(), b"\n", &long, b"\nlast"].concat();
        let mut lines = Vec::new();
        read_lines(input.as_slice(), 1, "test: ", |line| lines.push(line)).await;
        let x = |n| format!("test: {}", "x".repeat(n));
        assert_eq!(lines, ["test: one", "test: ", &x(MAX_LINE), &x(MAX_LINE), &x(1), "test: last"]);
    }
}
