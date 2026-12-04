//! The user process: the one less-privileged process the daemon starts (B5). It
//! gets one end of a socket pair as fd 3, its connection, and nothing else of the
//! daemon's, and its stderr is logged. In a cgroup of its own, it is killed with
//! whatever it started.

use std::{
    io,
    mem::ManuallyDrop,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::process::CommandExt,
    },
    process::{Command, Stdio},
    time::Duration,
};

use qdos_system_api::Request;
use rustix::{
    fs::{Mode, OFlags, openat},
    io::{Errno, FdFlags, dup2, fcntl_setfd, write},
    net::{AddressFamily, SocketFlags, SocketType, socketpair},
    process::{
        Gid, Pid, PidfdFlags, Signal, Uid, WaitId, WaitIdOptions, WaitIdStatus, pidfd_open,
        pidfd_send_signal, waitid,
    },
    thread::{
        CapabilitySet, remove_capability_from_bounding_set, set_no_new_privs, set_thread_groups,
        set_thread_res_gid, set_thread_res_uid,
    },
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, Interest, unix::AsyncFd},
    net::unix::pipe,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tracing::{error, info, warn};

use crate::bus::Bus;
use connection::{Connection, Device};

mod connection;

const PROGRAM: &str = "/user";
/// Its uid and gid, which own nothing on the device.
const ID: u32 = 1000;
/// The descriptor its end of the connection gets.
const CONNECTION: RawFd = 3;
/// Its stderr is cut into lines of at most this many bytes.
const MAX_LINE: usize = 4096;
/// What it may log: `LOG_BURST` bytes at once, then `LOG_RATE` a second. Its log is
/// the serial console, which is slow and written as each line comes, and the ring
/// kept for a failure. The burst is what a stop can have ahead of its own lines on
/// a console of 115200 baud and still end in time: it took 0.9 s of its 2 s at most,
/// in a VM whose console was read at that speed.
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

/// The running user process, stopped when this is stopped or dropped.
pub struct User {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl User {
    /// What it was not sent yet and the connection's end, `GRACE` to end, SIGTERM
    /// and `GRACE` again, then the kill; it is reaped.
    pub async fn stop(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

/// Starts the image's user process, if it has one, in the cgroup `cgroup` makes,
/// if any. It gets the events of `bus` and sends its requests to `requests`.
/// Warns when it ends: it is not restarted, and its end is not the system's.
pub fn start(bus: Bus, requests: mpsc::Sender<Request>, cgroup: impl FnOnce() -> Option<OwnedFd>) -> Option<User> {
    if let Ok(false) = std::fs::exists(PROGRAM) {
        info!("No user process in this image");
        return None;
    }
    let process = spawn(PROGRAM, cgroup()).inspect_err(|e| error!("Starting the user process failed: {e}")).ok()?;
    let (stop, stopped) = oneshot::channel();
    Some(User { stop, task: tokio::spawn(process.watch(bus, requests, stopped)) })
}

/// What the daemon holds of the process.
struct Process {
    pidfd: AsyncFd<OwnedFd>,
    /// Its cgroup's `cgroup.kill`, which kills it and whatever it started.
    cgroup_kill: Option<OwnedFd>,
    /// Its cgroup's `memory.events`, if it has the memory controller.
    memory_events: Option<OwnedFd>,
    stderr: pipe::Receiver,
    connection: Connection,
}

/// Starts `program` as the user process, in the cgroup whose directory is
/// `cgroup` if there is one. Fails, and the program never runs, if it cannot
/// join it or any privilege cannot be dropped.
fn spawn(program: &str, cgroup: Option<OwnedFd>) -> io::Result<Process> {
    let (theirs, ours) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
    let theirs_fd = theirs.as_raw_fd();
    let file = |dir, name| openat(dir, name, OFlags::WRONLY | OFlags::CLOEXEC, Mode::empty());
    let procs = cgroup.as_ref().map(|dir| file(dir, "cgroup.procs")).transpose()?;
    let procs_fd = procs.as_ref().map(|procs| procs.as_raw_fd());
    // Since Linux 5.14.
    let cgroup_kill = cgroup.as_ref().and_then(|dir| {
        let kill = file(dir, "cgroup.kill");
        kill.inspect_err(|e| warn!("No cgroup.kill: what the user process starts can outlive it: {e}")).ok()
    });
    let read = |dir, name| openat(dir, name, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty());
    let memory_events = cgroup.as_ref().and_then(|dir| read(dir, "memory.events").ok());
    let mut command = Command::new(program);
    command.env_clear().current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    // SAFETY: runs in the child between fork and exec, where only raw system calls
    // are safe: nothing in it allocates or takes a lock. `theirs` and `procs` are
    // open until `spawn` returns, which is after the exec.
    unsafe {
        command.pre_exec(move || {
            let procs = procs_fd.map(|fd| BorrowedFd::borrow_raw(fd));
            Ok(drop_privileges(procs, BorrowedFd::borrow_raw(theirs_fd))?)
        })
    };
    let mut child = command.spawn()?;
    let stderr = child.stderr.take().expect("stderr is piped");
    // Nobody else reaps it, so its pid is its own until it is waited for.
    let process = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())
        .map_err(io::Error::from)
        .and_then(|pidfd| {
            Ok(Process {
                pidfd: AsyncFd::with_interest(pidfd, Interest::READABLE)?,
                cgroup_kill,
                memory_events,
                stderr: pipe::Receiver::from_owned_fd(stderr.into())?,
                connection: Connection::new(ours, Box::new(open))?,
            })
        });
    match &process {
        Ok(_) => info!("Started the user process (pid {})", child.id()),
        // Not left running unwatched.
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    process
}

/// Opens `device` for the process; returns the open file its grant keeps and
/// the descriptor to send. An input device is opened read-only and
/// non-blocking, and a copy of that open file is sent. A card's open file is
/// its master, which leases every CRTC and connector the card has, and the
/// lessee is sent.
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

/// In the child, between fork and exec, in this order: joins the cgroup whose
/// `cgroup.procs` is `procs`, if any, makes `connection` its fd 3, then drops every
/// privilege for good. Raw system calls only.
fn drop_privileges(procs: Option<BorrowedFd>, connection: BorrowedFd) -> rustix::io::Result<()> {
    // While it may: `0` is the writer itself.
    if let Some(procs) = procs {
        write(procs, b"0")?;
    }
    if connection.as_raw_fd() == CONNECTION {
        // `dup2` onto itself would leave it close-on-exec.
        fcntl_setfd(connection, FdFlags::empty())?;
    } else {
        // Replaces the child's fd 3: in the system process the supervisor's signal
        // socket, which it inherited, and never std's channel for spawn errors.
        // SAFETY: only replaced, never closed here: the child execs or exits.
        let mut fd = ManuallyDrop::new(unsafe { OwnedFd::from_raw_fd(CONNECTION) });
        dup2(connection, &mut fd)?;
    }
    set_thread_groups(&[])?;
    // Needs CAP_SETPCAP, so before the uid changes. EINVAL past the last capability.
    for cap in 0..u64::BITS {
        match remove_capability_from_bounding_set(CapabilitySet::from_bits_retain(1 << cap)) {
            Err(Errno::INVAL) => break,
            dropped => dropped?,
        }
    }
    let (uid, gid) = (Uid::from_raw(ID), Gid::from_raw(ID));
    set_thread_res_gid(gid, gid, gid)?;
    set_thread_res_uid(uid, uid, uid)?;
    set_no_new_privs(true)
}

impl Process {
    /// Logs its stderr and serves its connection until it ends, breaks the
    /// protocol, or `stop`. However it ended, nothing it started outlives it.
    async fn watch(self, bus: Bus, requests: mpsc::Sender<Request>, stop: oneshot::Receiver<()>) {
        tokio::spawn(read_lines(self.stderr, |line| info!(target: "user", "{line}")));
        let (pidfd, cgroup) = (self.pidfd, self.cgroup_kill.as_ref());
        serve(&pidfd, cgroup, self.connection, &bus, &requests, stop).await;
        let events = self.memory_events.and_then(|events| io::read_to_string(std::fs::File::from(events)).ok());
        if let Some(why) = events.as_deref().and_then(oom_kill) {
            warn!("User process was killed for want of memory: {why}");
        }
        kill(&pidfd, cgroup);
    }
}

/// Serves the connection until the process ends, breaks the protocol, or `stop`,
/// and stops it then.
async fn serve(
    pidfd: &AsyncFd<OwnedFd>,
    cgroup: Option<&OwnedFd>,
    mut connection: Connection,
    bus: &Bus,
    requests: &mpsc::Sender<Request>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut stopped = false;
    tokio::select! {
        ended = exited(pidfd) => return warn!("User process ended: {}", how(ended)),
        served = connection.serve(bus, requests) => if let Err(fault) = served {
            // A live process with no connection is worse than a dead one.
            warn!("User process {fault}: killing it");
            // Its devices are revoked now, not after the kill.
            drop(connection);
            kill(pidfd, cgroup);
            // However long its end takes, but a stop does not wait for it.
            return tokio::select! {
                biased;
                ended = exited(pidfd) => warn!("User process ended: {}", how(ended)),
                _ = &mut stop => warn!("User process did not end"),
            };
        },
        _ = &mut stop => stopped = true,
    }
    if !stopped {
        // `Stopping` is out: the stop follows.
        tokio::select! {
            ended = exited(pidfd) => return info!("User process stopped: {}", how(ended)),
            _ = stop => {}
        }
    }
    connection.finish();
    drop(connection);
    match end(pidfd, cgroup).await {
        Some(ended) => info!("User process stopped: {}", how(ended)),
        None => warn!("User process did not stop"),
    }
}

/// Gives the process `GRACE` to end, SIGTERM and `GRACE` again, then kills it
/// and gives that `KILLED`. Reaps it; nothing if it is still running then.
async fn end(pidfd: &AsyncFd<OwnedFd>, cgroup: Option<&OwnedFd>) -> Option<io::Result<WaitIdStatus>> {
    if let Ok(ended) = timeout(GRACE, exited(pidfd)).await {
        return Some(ended);
    }
    let _ = pidfd_send_signal(pidfd, Signal::TERM);
    if let Ok(ended) = timeout(GRACE, exited(pidfd)).await {
        return Some(ended);
    }
    kill(pidfd, cgroup);
    timeout(KILLED, exited(pidfd)).await.ok()
}

/// Kills the process and whatever it started through `cgroup`, its cgroup's
/// `cgroup.kill`; without one, only the process.
fn kill(pidfd: &AsyncFd<OwnedFd>, cgroup: Option<&OwnedFd>) {
    if cgroup.is_none_or(|cgroup| write(cgroup, b"1").is_err()) {
        let _ = pidfd_send_signal(pidfd, Signal::KILL);
    }
}

/// Waits for the process to end and reaps it.
async fn exited(pidfd: &AsyncFd<OwnedFd>) -> io::Result<WaitIdStatus> {
    loop {
        let mut ready = pidfd.readable().await?;
        if let Some(status) = waitid(WaitId::PidFd(pidfd.as_fd()), WaitIdOptions::EXITED | WaitIdOptions::NOHANG)? {
            return Ok(status);
        }
        ready.clear_ready();
    }
}

/// How long `bytes` of its log take at `LOG_RATE`.
fn log_time(bytes: u32) -> Duration {
    Duration::from_secs(1) * bytes / LOG_RATE
}

fn how(ended: io::Result<WaitIdStatus>) -> String {
    match ended.map(|status| (status.exit_status(), status.terminating_signal())) {
        Ok((Some(code), _)) => format!("exit code {code}"),
        Ok((_, Some(signal))) => format!("signal {signal}"),
        Ok(_) => "unknown".into(),
        Err(e) => format!("waiting for it failed: {e}"),
    }
}

/// Passes each line `from` sends to `each`, as untrusted bytes: decoded lossily,
/// control characters escaped, and cut every `MAX_LINE` bytes. Past `LOG_BURST` it
/// reads at `LOG_RATE`: the rest waits in the pipe, and its writer with it.
async fn read_lines(from: impl AsyncRead + Unpin, mut each: impl FnMut(String)) {
    let mut from = BufReader::new(from);
    let mut line = Vec::with_capacity(MAX_LINE);
    // When what was read so far is paid for at `LOG_RATE`.
    let mut paid = Instant::now();
    loop {
        let owed = paid.saturating_duration_since(Instant::now());
        if let Some(over) = owed.checked_sub(log_time(LOG_BURST)) {
            sleep(over).await;
        }
        line.clear();
        match (&mut from).take(MAX_LINE as u64).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let line = escape(line.strip_suffix(b"\n").unwrap_or(&line));
                paid = paid.max(Instant::now()) + log_time(line.len() as u32 + LOG_PREFIX);
                each(line);
            }
        }
    }
}

/// Why the kernel's OOM killer took processes of the cgroup whose `memory.events`
/// is `events`; nothing if it took none. `oom` counts only the cgroup's own limit.
fn oom_kill(events: &str) -> Option<&'static str> {
    let count = |key| events.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(' ')?.parse::<u64>().ok());
    match (count("oom_kill"), count("oom")) {
        (None | Some(0), _) => None,
        (_, None | Some(0)) => Some("the system ran out of memory"),
        _ => Some("it reached its memory limit"),
    }
}

fn escape(bytes: &[u8]) -> String {
    let mut line = String::with_capacity(bytes.len());
    for c in String::from_utf8_lossy(bytes).chars() {
        if c.is_control() {
            line.extend(c.escape_debug());
        } else {
            line.push(c);
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn an_oom_kill_is_told_from_its_cgroup_events() {
        let events = |oom, kill| format!("low 0\nhigh 0\nmax 9\noom {oom}\noom_kill {kill}\noom_group_kill {oom}\n");
        assert_eq!(oom_kill(&events(0, 0)), None);
        assert_eq!(oom_kill(&events(1, 2)), Some("it reached its memory limit"));
        assert_eq!(oom_kill(&events(0, 1)), Some("the system ran out of memory"));
        assert_eq!(oom_kill(""), None);
    }

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(escape(b"a\tb\x1b[2Jc\r\0\x7f"), r"a\tb\u{1b}[2Jc\r\0\u{7f}");
        assert_eq!(escape("é \u{85}".as_bytes()), r"é \u{85}");
        assert_eq!(escape(b"\xff\xfe!"), "\u{fffd}\u{fffd}!");
    }

    /// Past its burst a process is read at its rate, however fast it writes and
    /// however long it was quiet before: what it did not log is not saved up.
    #[tokio::test(start_paused = true)]
    async fn a_flood_is_read_at_the_rate() {
        let (mut theirs, ours) = tokio::io::duplex(64);
        let flood = tokio::spawn(async move {
            sleep(Duration::from_secs(3600)).await;
            let started = Instant::now();
            theirs.write_all(&b"flood\n".repeat(10_000)).await.unwrap();
            started
        });
        let mut logged = 0;
        read_lines(ours, |line| logged += line.len() as u32 + LOG_PREFIX).await;
        let started = flood.await.unwrap();
        assert_eq!(logged, 10_000 * (5 + LOG_PREFIX));
        let (took, at_the_rate) = (started.elapsed(), log_time(logged - LOG_BURST));
        // The timer's grain is a millisecond.
        assert!(took.abs_diff(at_the_rate) < Duration::from_millis(2), "{took:?}, not {at_the_rate:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn lines_are_cut_at_the_limit() {
        let long = vec![b'x'; MAX_LINE * 2 + 1];
        let input = [b"one\n".as_slice(), b"\n", &long, b"\nlast"].concat();
        let mut lines = Vec::new();
        read_lines(input.as_slice(), |line| lines.push(line)).await;
        let x = |n| "x".repeat(n);
        assert_eq!(lines, ["one", "", &x(MAX_LINE), &x(MAX_LINE), "x", "last"]);
    }

    /// Off root, the groups cannot be dropped: the spawn fails before the exec.
    #[test]
    fn a_spawn_that_cannot_drop_privileges_fails() {
        let Err(e) = spawn("/nonexistent", None) else { panic!("spawned") };
        let expected = if rustix::process::geteuid().is_root() { Errno::NOENT } else { Errno::PERM };
        assert_eq!(e.raw_os_error(), Some(expected.raw_os_error()), "{e}");
    }
}
