//! The apps: the less-privileged processes the daemon starts, those the image's
//! manifest declares (B5). Each gets one end of a socket pair as fd 3, its
//! connection, and nothing else of the daemon's, nor its network unless it is granted
//! `network`, and its stderr is logged. Each runs as a user of its own, in a cgroup of its
//! own, and is killed with whatever it started. One that ends is started again afresh,
//! after a wait ([`Backoff`]).
//! The apps the distro names get a conduit between them ([`Mailboxes`]).

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fmt,
    fs::File,
    io, mem,
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::lchown,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

use conduits::decode;
use qdos::{
    CONNECTION_FD, Reply, SystemEnd,
    apps::{self, App, Grant, Name},
    sound, wifi,
};
use rustix::{
    fs::{Mode, OFlags, openat},
    process::Signal,
    thread::UnshareFlags,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    net::unix::pipe,
    sync::{RwLock, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tracing::{error, info, warn};

use crate::{
    bus::Bus,
    child::{Backoff, Child, Exit, Failure, KILLED},
    system::Outcome,
};
use connection::{Connection, Device, Fault};
use mailboxes::Mailboxes;

mod connection;
mod folder;
pub(crate) mod glasses;
mod mailboxes;

/// Its stderr is cut into lines of at most this many bytes.
const MAX_LINE: usize = 4096;
/// What the apps may log together: `LOG_BURST` bytes at once, then `LOG_RATE` a
/// second, each an equal share. Their log is the serial console, which is slow and
/// written as each line comes, and the ring kept for a failure. The burst is what a
/// stop can have ahead of its own lines on a console of 115200 baud and still end in
/// time: it took 0.9 s at most, in a VM whose console was read at that speed.
const LOG_BURST: u32 = 8 << 10;
const LOG_RATE: u32 = 2 << 10;
/// What the logger puts before a line: its time, level and target.
const LOG_PREFIX: u32 = 32;
/// How long it has to end once told the system is stopping, and then after SIGTERM.
const GRACE: Duration = Duration::from_millis(200);

/// The apps' tasks, stopped when this is stopped or dropped.
#[derive(Default)]
pub struct Apps(Vec<(oneshot::Sender<()>, JoinHandle<()>)>);

impl Apps {
    /// Stops them all at once, and starts none again. Each running one gets what it
    /// was not sent yet and its connection's end, `GRACE` to end, SIGTERM and
    /// `GRACE` again, then the kill; each is reaped.
    pub async fn stop(self) {
        // Each stop begins as its sender is dropped, all before any is waited for.
        let tasks: Vec<_> = self.0.into_iter().map(|(_, task)| task).collect();
        for task in tasks {
            let _ = task.await;
        }
    }
}

/// What became of the essential apps of the manifest, those not optional, since
/// the start: a trial commits once none is waiting, and rolls back if one failed
/// before.
#[derive(Debug, PartialEq)]
pub struct Essential {
    /// Those not ready yet.
    waiting: BTreeSet<Name>,
    /// What failed first.
    failed: Option<Failed>,
}

/// Whether the essential apps are ready.
#[derive(Debug, PartialEq)]
pub enum Readiness {
    Ready,
    Waiting,
    Failed(Failed),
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
    /// At the start of `apps`: each essential one is waited for.
    pub fn of(apps: &[App]) -> Self {
        let waiting = apps.iter().filter(|app| !app.optional).map(|app| app.name.clone()).collect();
        Essential { waiting, failed: None }
    }

    /// At the start of the apps of a broken manifest: failed.
    pub fn broken() -> Self {
        Essential { waiting: BTreeSet::new(), failed: Some(Failed::Manifest) }
    }

    /// Ready once every essential app is, unless one failed first.
    pub fn ready(&self) -> Readiness {
        match &self.failed {
            Some(failed) => Readiness::Failed(failed.clone()),
            None if self.waiting.is_empty() => Readiness::Ready,
            None => Readiness::Waiting,
        }
    }

    /// The essential apps not ready yet.
    pub fn waiting(&self) -> impl Iterator<Item = &Name> {
        self.waiting.iter()
    }

    /// `app` said it is ready; true if it was waited for.
    fn mark_ready(&mut self, app: &Name) -> bool {
        self.waiting.remove(app)
    }

    /// `app` failed: kept if it is essential and nothing failed before, and then
    /// true.
    fn mark_failed(&mut self, app: &App) -> bool {
        let first = !app.optional && self.failed.is_none();
        if first {
            self.failed = Some(Failed::App(app.name.clone()));
        }
        first
    }
}

/// Those who take the apps' requests.
#[derive(Clone)]
pub struct Requests {
    pub stop: mpsc::Sender<Outcome>,
    pub wifi: mpsc::Sender<AboutWifi>,
    pub sound: mpsc::Sender<AboutSound>,
    pub sleep: mpsc::Sender<AboutSleep>,
}

/// A request, and where its answer goes: dropped, it is `Refused`.
pub struct About<R> {
    pub request: R,
    pub answer: oneshot::Sender<Reply>,
}

pub type AboutWifi = About<wifi::Request>;
pub type AboutSound = About<sound::Request>;
pub type AboutSleep = About<()>;

/// Starts the apps of the image's manifest, each in a cgroup that `cgroup` makes
/// afresh at each of its starts. Each gets the events of `bus` its grants allow, and sends
/// its requests to `requests`. One that ends is started again after a wait. None starts in a
/// sleep, by `writing`. Returns them, and a receiver of what became of their essential ones.
pub fn start(bus: Bus, requests: Requests, cgroup: Cgroup, writing: Writing) -> (Apps, watch::Receiver<Essential>) {
    let manifest = manifest(std::fs::read(apps::MANIFEST));
    let (essential, receiver) = watch::channel(manifest.as_deref().map_or_else(Essential::broken, Essential::of));
    let apps = manifest.unwrap_or_default();
    let count = u32::try_from(apps.len()).unwrap_or(u32::MAX);
    let shared = Shared { bus, requests, essential, cgroup, writing, mailboxes: Mailboxes::new(&apps), apps: count };
    let tasks = apps.into_iter().map(|app| {
        let (stop, stopped) = oneshot::channel();
        (stop, tokio::spawn(supervise(app, shared.clone(), stopped)))
    });
    (Apps(tasks.collect()), receiver)
}

/// Makes an app's cgroup afresh, from its name and how many apps there are: its
/// directory, or none if there can be no cgroup. Fails while the last run's cgroup
/// cannot be removed.
pub type Cgroup = fn(&str, u32) -> io::Result<Option<OwnedFd>>;

/// Held for reading by whoever does what a sleep must not cut short, as to write an update or start an app, and for
/// writing in one. Who only waits for its end lets go of it at once.
pub type Writing = Arc<RwLock<()>>;

/// What the tasks of the apps share.
#[derive(Clone)]
struct Shared {
    bus: Bus,
    requests: Requests,
    essential: watch::Sender<Essential>,
    cgroup: Cgroup,
    writing: Writing,
    mailboxes: Mailboxes,
    /// How many apps there are.
    apps: u32,
}

/// Runs `app` until `stop`: starts it and serves it. Once it
/// did not start or its run failed, says why, fails it if it is essential, tells
/// every app, and starts it afresh after a wait.
async fn supervise(app: App, shared: Shared, mut stop: oneshot::Receiver<()>) {
    let Shared { bus, requests, essential, cgroup, writing, mailboxes, apps } = shared;
    let (name, key) = (&app.name, format!("apps/{}", app.name));
    let (mut log, mut backoff) = (None, Backoff::default());
    loop {
        // In a sleep all apps stand still, and one started then would before its program begins, which its start waits
        // for: this thread would never get to end the sleep.
        let awake = tokio::select! {
            biased;
            _ = &mut stop => return,
            awake = writing.read() => awake,
        };
        let started = Instant::now();
        let spawned = log_writer(&mut log, name, apps)
            .and_then(|stderr| spawn(&app, cgroup(name, apps)?, stderr, essential.clone(), mailboxes.clone()));
        drop(awake);
        let afresh = match spawned {
            Err(e) => {
                error!("App {name} did not start: {e}");
                essential.send_if_modified(|essential| essential.mark_failed(&app));
                false
            }
            Ok((process, connection)) => {
                bus.lock().retain(key.clone(), apps::Event::Running(name.clone()));
                // Its connection is dropped as it returns: the devices it holds are
                // revoked before the kill.
                let Err(why) = process.run(connection, &bus, &requests, &mut stop).await else { return };
                // It is the other app that ended, perhaps to be started afresh, or that let go of it.
                let left = matches!(why, Failure::Fault(Fault::LeftListening));
                // Only an app that ended, or closed its connection as it does when it
                // ends, may ask to be started afresh.
                let (ended, asked) = match why {
                    Failure::Exited(ended) => {
                        let asked = ended.restarts();
                        (ended, asked)
                    }
                    Failure::Fault(fault) => {
                        let closed = fault.closed();
                        let ended = if closed { timeout(GRACE, process.child.exited()).await.ok() } else { None };
                        // A live process with no connection is worse than a dead one.
                        let ended = match ended {
                            Some(ended) => ended,
                            None => {
                                process.child.kill();
                                let Some(ended) = process.child.killed(&mut stop).await else {
                                    warn!("App {name} {fault}, and did not end");
                                    return;
                                };
                                ended
                            }
                        };
                        let asked = closed && ended.restarts();
                        if !asked {
                            warn!("App {name} {fault}");
                        }
                        (ended, asked)
                    }
                };
                if asked {
                    info!("App {name} asked to be started afresh");
                } else {
                    warn!("App {name} ended: {ended}");
                    essential.send_if_modified(|essential| !left && essential.mark_failed(&app));
                }
                // Nothing it started outlives the run, and the next one finds its cgroup empty.
                // An OOM kill of any of it is logged as it is dropped here.
                tokio::select! {
                    biased;
                    _ = &mut stop => return,
                    () = process.child.cleared() => {}
                }
                asked || left
            }
        };
        bus.lock().retain(key.clone(), apps::Event::Ended(name.clone()));
        let wait = backoff.next(started.elapsed(), afresh);
        info!("App {name}: starting again in {:.1} s", wait.as_secs_f32());
        tokio::select! {
            biased;
            _ = &mut stop => return,
            () = sleep(wait) => {}
        }
    }
}

/// A copy of the write end of the pipe that takes the stderr of every run of the
/// app `name`, kept in `log`. The first call makes the pipe and starts its reader,
/// which logs the lines at the app's share of the log, one of `shares`, and ends
/// once the daemon and every run have closed the write end.
fn log_writer(log: &mut Option<OwnedFd>, name: &Name, shares: u32) -> io::Result<OwnedFd> {
    let writer = match log {
        Some(writer) => writer,
        None => {
            let (reader, writer) = io::pipe()?;
            let reader = pipe::Receiver::from_owned_fd(reader.into())?;
            let prefix = format!("{name}: ");
            let each = |line| info!(target: "app", "{line}");
            tokio::spawn(async move { read_lines(reader, shares, &prefix, each).await });
            log.insert(writer.into())
        }
    };
    writer.try_clone()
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

/// What the daemon holds of an app's process. Dropped, it kills whatever the
/// process started, and says if the kernel's OOM killer took any of it.
struct Process {
    name: Name,
    child: Child,
    /// The `memory.events` of its cgroup and of that of all apps, if they have the
    /// memory controller.
    memory_events: Option<(File, File)>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let read = |events: &File| io::read_to_string(events).ok();
        let events = self.memory_events.as_ref().and_then(|(own, all)| Some((read(own)?, read(all)?)));
        if let Some(why) = events.and_then(|(own, all)| oom_kill(&own, &all)) {
            warn!("App {} was killed for want of memory: {why}", self.name);
        }
    }
}

/// Starts `app` as its user ([`Name::id`]), in the cgroup whose directory is `cgroup` if
/// there is one, with `stderr` as its stderr, and returns it with its connection,
/// which tells `essential` when it is ready and takes the app's mailbox among
/// `mailboxes` at its Hello. Fails, and the program never runs, if it cannot join
/// the cgroup, have a network of its own if it is not granted ours, or drop any privilege.
fn spawn(
    app: &App,
    cgroup: Option<OwnedFd>,
    stderr: OwnedFd,
    essential: watch::Sender<Essential>,
    mailboxes: Mailboxes,
) -> io::Result<(Process, Connection)> {
    let (ours, theirs) = SystemEnd::pair()?;
    let connection = Connection::new(ours, Box::new(open), app.clone(), essential, mailboxes)?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC;
    let read = |name| openat(cgroup.as_ref()?, name, flags, Mode::empty()).ok().map(File::from);
    let memory_events = read("memory.events").zip(read("../memory.events"));
    give_gpu(app, Path::new(DRI))?;
    let id = app.name.id();
    let mut command = Command::new(format!("{}/{}", apps::DIR, app.name));
    command.env_clear().current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(stderr);
    let own = if app.grants.contains(&Grant::Network) { UnshareFlags::empty() } else { UnshareFlags::NEWNET };
    let child = Child::spawn(&mut command, id, cgroup.as_ref(), own, &[(theirs.as_fd(), CONNECTION_FD)])?;
    info!("Started app {} (pid {}, uid {id})", app.name, child.pid);
    Ok((Process { name: app.name.clone(), child, memory_events }, connection))
}

/// Where the DRM nodes are.
const DRI: &str = "/dev/dri";

/// If `app` is granted `gpu`, makes the render nodes in `dri` its user's: the
/// kernel makes them root's, mode 0600, so they are that user's alone. A node that
/// appears later is given at the app's next start: its driver finds no GPU and it
/// ends. None is given back: no other process runs as that user.
fn give_gpu(app: &App, dri: &Path) -> io::Result<()> {
    if !app.grants.contains(&Grant::Gpu) {
        return Ok(());
    }
    let id = app.name.id();
    for node in render_nodes(dri)? {
        // The link itself, were one there; a node removed meanwhile is no GPU.
        match lchown(&node, Some(id), Some(id)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            given => given?,
        }
    }
    Ok(())
}

/// The render nodes in `dri`, `renderD<n>`: none without it.
fn render_nodes(dri: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dri) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let render_node = |name: &OsStr| name.to_str().is_some_and(|name| name.starts_with("renderD"));
    let names = entries.map(|entry| entry.map(|entry| entry.file_name()));
    names.filter(|name| name.as_ref().is_ok_and(|name| render_node(name))).map(|name| Ok(dri.join(name?))).collect()
}

/// Opens `device` for an app; returns the open file the daemon keeps and the
/// descriptor to send. An input device is opened read-only and non-blocking, and a
/// copy of that open file is sent. A card's open file is its master, which leases
/// every CRTC, connector and overlay plane the card has, and the lessee is sent: as
/// the master never turns the atomic API on, it is shown the overlay planes alone, and
/// the kernel leases a CRTC with its primary and cursor planes. Glasses' device is
/// opened read-write and claims its model's interfaces ([`glasses::open`]), and a copy
/// of that open file is sent. So is one of a sound stream's, opened read-write, and
/// non-blocking: a busy one fails at once, and does not hold the daemon up. An app's folder is
/// a mount of its own, and the folder at its top is sent ([`folder::open`]).
fn open(device: &Device) -> io::Result<(OwnedFd, OwnedFd)> {
    match device {
        Device::Input(id) => {
            let file = rusty_input::open(rusty_input::DeviceId(id.0)).map_err(io::Error::other)?;
            Ok((file.try_clone()?, file))
        }
        Device::Card(card) => {
            let master = rusty_drm::open(format!("/dev/dri/{card}"))?;
            let rusty_drm::Resources { crtcs, connectors } = rusty_drm::resources(&master)?;
            let overlays = rusty_drm::planes(&master)?;
            let lessee = rusty_drm::create_lease(&master, &[crtcs, connectors, overlays].concat())?;
            Ok((master, lessee))
        }
        Device::Glasses(name) => glasses::open(name),
        Device::Folder(app) => folder::open(app),
        Device::Sound(id) => {
            let flags = OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let file = rustix::fs::open(format!("/dev/snd/{id}"), flags, Mode::empty())?;
            Ok((file.try_clone()?, file))
        }
    }
}

impl Process {
    /// Serves `connection` until the app ends, breaks the protocol, or `stop`. Ok
    /// once the system stopped the app: `stop` came, or `Stopping` is out.
    /// Otherwise why its run failed, as soon as that is known; one that broke the
    /// protocol is left running.
    async fn run(
        &self,
        mut connection: Connection,
        bus: &Bus,
        requests: &Requests,
        stop: &mut oneshot::Receiver<()>,
    ) -> Result<(), Failure<Fault>> {
        let Process { name, child, .. } = self;
        tokio::select! {
            ended = child.exited() => return Err(Failure::Exited(ended)),
            served = connection.serve(bus, requests) => {
                served.map_err(Failure::Fault)?;
                // `Stopping` is out: the stop follows.
                tokio::select! {
                    ended = child.exited() => {
                        info!("App {name} stopped: {ended}");
                        return Ok(());
                    }
                    _ = &mut *stop => {}
                }
            }
            _ = &mut *stop => {}
        }
        connection.finish();
        drop(connection);
        match end(child).await {
            Some(ended) => info!("App {name} stopped: {ended}"),
            None => warn!("App {name} did not stop"),
        }
        Ok(())
    }
}

/// Gives the process `GRACE` to end, SIGTERM and `GRACE` again, then kills it
/// and gives that `KILLED`. Reaps it; nothing if it is still running then.
async fn end(child: &Child) -> Option<Exit> {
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
    use qdos::Event;
    use tokio::{io::AsyncWriteExt, time::sleep_until};

    fn name(name: &str) -> Name {
        Name::try_from(name.to_string()).unwrap()
    }

    fn app(app: &str, optional: bool) -> App {
        App { name: name(app), grants: vec![], optional, conduits: vec![] }
    }

    /// Ready once every essential app is, none failed; what failed first, ready or
    /// not, or a broken manifest, is told instead.
    #[test]
    fn the_essential_apps_are_ready_once_each_is_and_none_failed() {
        let essential = |waiting: &[&str], failed: Option<&str>| Essential {
            waiting: waiting.iter().map(|app| name(app)).collect(),
            failed: failed.map(|app| Failed::App(name(app))),
        };
        let vos = || Readiness::Failed(Failed::App(name("vos")));
        let cases = [
            ("no app", Essential::of(&[]), Readiness::Ready),
            ("no essential app", Essential::of(&[app("ui", true)]), Readiness::Ready),
            ("essential, not ready", Essential::of(&[app("ui", true), app("vos", false)]), Readiness::Waiting),
            ("essential, ready", essential(&[], None), Readiness::Ready),
            ("essential, failed after it was ready", essential(&[], Some("vos")), vos()),
            ("essential, failed before it was ready", essential(&["vos"], Some("vos")), vos()),
            ("broken manifest", Essential::broken(), Readiness::Failed(Failed::Manifest)),
        ];
        for (case, essential, expected) in cases {
            assert_eq!(essential.ready(), expected, "{case}");
        }
    }

    /// Only an essential app's failure is kept, and only the first.
    #[test]
    fn the_first_essential_app_to_fail_is_kept() {
        let mut essential = Essential::of(&[app("a", false), app("b", false), app("ui", true)]);
        assert!(!essential.mark_failed(&app("ui", true)));
        assert_eq!(essential.failed, None);
        assert!(essential.mark_failed(&app("b", false)));
        assert!(!essential.mark_failed(&app("a", false)));
        assert_eq!(essential.failed, Some(Failed::App(name("b"))));
    }

    /// No manifest is no apps; one that cannot be read, decoded or checked is
    /// broken, which fails a trial.
    #[test]
    fn no_manifest_is_no_apps_and_a_broken_one_fails() {
        let app = |name: &str| app(name, false);
        let encoded = |apps: &[App]| Ok(conduits::encode(&apps).unwrap());
        assert_eq!(manifest(Err(io::ErrorKind::NotFound.into())), Some(vec![]));
        assert_eq!(manifest(encoded(&[app("a"), app("b")])), Some(vec![app("a"), app("b")]));
        for broken in [Err(io::ErrorKind::PermissionDenied.into()), Ok(vec![0xff]), encoded(&[app("b"), app("a")])] {
            assert_eq!(manifest(broken), None);
        }
        assert_eq!(Essential::broken().failed, Some(Failed::Manifest));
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

    /// No start succeeds here: off root the privileges cannot be dropped, and as
    /// root there is no `/apps/vos`. Each is told to every app as `Ended`, under
    /// `apps/<name>`, fails the essential app, and is followed by a start after 1, 2
    /// and 4 s. A stop in the wait returns at once, and nothing is started again. The first waits for the end of
    /// a sleep, or for a stop, and between two of them a sleep can begin.
    #[tokio::test(start_paused = true)]
    async fn an_app_is_started_again_after_a_growing_wait_until_the_stop() {
        let bus = Bus::new(16);
        let (essential, receiver) = watch::channel(Essential::of(&[app("vos", false)]));
        let mut events = bus.subscribe();
        let requests = Requests {
            stop: mpsc::channel(1).0,
            wifi: mpsc::channel(1).0,
            sound: mpsc::channel(1).0,
            sleep: mpsc::channel(1).0,
        };
        let cgroup = |_: &str, _| Ok(None);
        let writing = Writing::default();
        let sleeps = writing.clone().write_owned().await;
        let (its, mailboxes) = (writing.clone(), Mailboxes::new(&[]));
        let shared = Shared { bus: bus.clone(), requests, essential, cgroup, writing: its, mailboxes, apps: 1 };
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(supervise(app("vos", false), shared.clone(), stopped));
        assert!(timeout(Duration::from_secs(60), events.recv()).await.is_err(), "it starts in a sleep");
        let (_, stopped) = oneshot::channel();
        let stops = supervise(app("vos", false), shared.clone(), stopped);
        assert!(timeout(Duration::from_secs(1), stops).await.is_ok(), "it doesn't stop in a sleep");
        drop(sleeps);
        let started = Instant::now();
        let mut ended = Vec::new();
        for _ in 0..4 {
            let (_, event) = events.recv().await.unwrap();
            assert!(matches!(event, Event::Apps(apps::Event::Ended(app)) if app == name("vos")));
            ended.push(started.elapsed().as_secs());
            assert!(writing.try_write().is_ok());
        }
        assert_eq!(ended, [0, 1, 3, 7]);
        assert!(bus.lock().retains("apps/vos"));
        assert_eq!(receiver.borrow().failed, Some(Failed::App(name("vos"))));
        drop(stop);
        task.await.unwrap();
        assert_eq!(started.elapsed(), Duration::from_secs(7));
        assert!(events.try_recv().is_err());
    }

    /// The render nodes are `renderD*` alone; no directory is no GPU.
    #[test]
    fn the_render_nodes_are_listed() {
        let dri = scratch_dri("test-dri-list");
        let mut nodes = render_nodes(&dri).unwrap();
        nodes.sort();
        assert_eq!(nodes, [dri.join("renderD128"), dri.join("renderD129")]);
        assert_eq!(render_nodes(&dri.join("none")).unwrap(), Vec::<PathBuf>::new());
    }

    /// Only an app granted `gpu` is given the render nodes, as its user's. Off root
    /// a chown to another user fails: then the app without the grant must not have
    /// tried, and the one with it must have. As root, the owner is checked, and the
    /// link `renderD129` is given itself, not what it points to.
    #[test]
    fn the_render_nodes_are_given_with_the_grant_alone() {
        use std::os::unix::fs::MetadataExt;
        let dri = scratch_dri("test-dri-give");
        let owner = |name: &str| std::fs::symlink_metadata(dri.join(name)).unwrap().uid();
        let mine = owner("card0");
        give_gpu(&app("ui", false), &dri).unwrap();
        assert_eq!((owner("renderD128"), owner("renderD129")), (mine, mine));
        let granted = App { grants: vec![Grant::Gpu], ..app("ui", false) };
        let given = give_gpu(&granted, &dri);
        if rustix::process::geteuid().is_root() {
            given.unwrap();
            let id = granted.name.id();
            assert_eq!([owner("renderD128"), owner("renderD129"), owner("card0")], [id, id, mine]);
        } else {
            assert_eq!(given.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
    }

    /// A fake `/dev/dri` under `target/`: two cards, a node and a link to a card,
    /// both named as render nodes, and a directory.
    fn scratch_dri(name: &str) -> PathBuf {
        let dri = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target").join(name);
        let _ = std::fs::remove_dir_all(&dri);
        std::fs::create_dir_all(dri.join("by-path")).unwrap();
        for name in ["card0", "card1", "renderD128"] {
            std::fs::write(dri.join(name), b"").unwrap();
        }
        std::os::unix::fs::symlink("card1", dri.join("renderD129")).unwrap();
        dri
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
