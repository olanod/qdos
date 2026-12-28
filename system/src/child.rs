//! The less-privileged processes the daemon starts, the apps and the
//! companion: each as a user of its own with no capabilities, in a cgroup of its
//! own, with only the descriptors it is given, in a network namespace of its own but
//! for an app granted ours, watched through a pidfd. Their supervisors share
//! [`Backoff`] and [`Failure`] to start them again.

use std::{
    fmt, io,
    mem::ManuallyDrop,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd},
        unix::process::CommandExt,
    },
    process::Command,
    time::Duration,
};

use rustix::{
    fs::{Mode, OFlags, fstat, open, openat},
    io::{Errno, dup2, fcntl_dupfd_cloexec, pread, write},
    process::{
        Gid, Pid, PidfdFlags, Signal, Uid, WaitId, WaitIdOptions, WaitIdStatus, pidfd_open, pidfd_send_signal, waitid,
    },
    thread::{
        CapabilitySet, UnshareFlags, remove_capability_from_bounding_set, set_no_new_privs, set_thread_groups,
        set_thread_res_gid, set_thread_res_uid, unshare_unsafe,
    },
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::oneshot,
    time::timeout,
};
use tracing::warn;

/// The first number no descriptor is passed at. The descriptors to pass are moved
/// here or above before the fork, so that no `dup2` in the child replaces
/// another's source; and `hold_numbers` keeps every number below open in the
/// daemon, so that std's channel for spawn errors lies here or above too.
const ABOVE: RawFd = 10;

/// The group of a process that stays in our network namespace, for what of the network
/// lies in files. No process's own id: those are 996, 997, 999 and from 10000.
pub const NETWORK_GROUP: u32 = 998;

/// The wait before a process that ended is started again: from `WAIT`, doubled
/// after each run shorter than `STABLE`, up to `WAIT_MAX`. A crash loop then costs
/// a start every half a minute, and a start that fails a line as often. A run that
/// ended by asking to be started afresh waits what is left of `WAIT` since its start and
/// doubles nothing: one that ran is back at once, and one that always asks costs a start a
/// second. So does that of an app with the microphone that is killed as a conduit of its own
/// ended.
const WAIT: Duration = Duration::from_secs(1);
const WAIT_MAX: Duration = Duration::from_secs(32);
pub const STABLE: Duration = Duration::from_secs(60);

/// How long a stop waits for the kill to end a process. Its end closes what it holds,
/// and the kernel takes milliseconds over each input device, or longer on a busy
/// machine: past this it is the supervisor that reaps it. As long, after a run, for what it
/// started to be gone.
pub const KILLED: Duration = Duration::from_secs(1);

/// The wait before each start again, `WAIT` at first.
pub struct Backoff(Duration);

impl Default for Backoff {
    fn default() -> Self {
        Self(WAIT)
    }
}

impl Backoff {
    /// The wait after a run of `ran`. One that is to be started `afresh`, as its end was no failure,
    /// waits until `WAIT` after its start and leaves the next wait as it was; any other doubles it. A run of
    /// `STABLE` or longer starts the wait over from `WAIT`.
    pub fn next(&mut self, ran: Duration, afresh: bool) -> Duration {
        if ran >= STABLE {
            self.0 = WAIT;
        }
        if afresh {
            return WAIT.saturating_sub(ran);
        }
        let wait = self.0;
        self.0 = (wait * 2).min(WAIT_MAX);
        wait
    }
}

/// Why a run ended before a stop: the process ended, or it broke its protocol, `F`.
#[derive(Debug)]
pub enum Failure<F> {
    Exited(Exit),
    Fault(F),
}

impl<F: fmt::Display> fmt::Display for Failure<F> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Failure::Exited(ended) => write!(f, "ended: {ended}"),
            Failure::Fault(fault) => write!(f, "{fault}"),
        }
    }
}

/// A started process, which nobody else reaps. Dropped, it kills the process and
/// whatever it started.
pub struct Child {
    pub pid: u32,
    pidfd: AsyncFd<OwnedFd>,
    /// Its cgroup's `cgroup.kill`, which kills it and whatever it started.
    cgroup_kill: Option<OwnedFd>,
    /// Its cgroup's `cgroup.events`, which say whether anything still runs in it.
    cgroup_events: Option<AsyncFd<OwnedFd>>,
}

impl Drop for Child {
    fn drop(&mut self) {
        self.kill();
    }
}

impl Child {
    /// Spawns `command` as uid and gid `id`, with no capabilities and no group but
    /// [`NETWORK_GROUP`], and that only without `NEWNET` in `own`,
    /// once it joined the cgroup whose directory is `cgroup`, if any, has a namespace of
    /// its own of each kind in `own`, and has each of `fds` at the number paired with it
    /// and no other descriptor of the daemon's but its standard ones. Fails, and the
    /// program never runs, if any of that cannot be done, if a number in `fds` is not in
    /// `3..ABOVE`, or if what the daemon had at one of them changed before the fork (`EBUSY`).
    pub fn spawn(
        command: &mut Command,
        id: u32,
        cgroup: Option<&OwnedFd>,
        own: UnshareFlags,
        fds: &[(BorrowedFd, RawFd)],
    ) -> io::Result<Child> {
        if let Some((_, to)) = fds.iter().find(|(_, to)| !(3..ABOVE).contains(to)) {
            let message = format!("descriptor number {to} is not in 3..{ABOVE}");
            return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
        }
        hold_numbers()?;
        let file = |dir, name, mode| openat(dir, name, mode | OFlags::CLOEXEC, Mode::empty());
        let procs = cgroup.map(|dir| file(dir, "cgroup.procs", OFlags::WRONLY)).transpose()?;
        let events = cgroup.map(|dir| file(dir, "cgroup.events", OFlags::RDONLY)).transpose()?;
        let cgroup_events = events.map(|events| AsyncFd::with_interest(events, Interest::PRIORITY)).transpose()?;
        // Since Linux 5.14.
        let cgroup_kill = cgroup.and_then(|dir| {
            let kill = file(dir, "cgroup.kill", OFlags::WRONLY);
            kill.inspect_err(|e| warn!("No cgroup.kill: what {} starts can outlive it: {e}", command.get_program().display())).ok()
        });
        let moved = fds
            .iter()
            .map(|&(fd, to)| Ok((fcntl_dupfd_cloexec(fd, ABOVE)?, to)))
            .collect::<rustix::io::Result<Vec<_>>>()?;
        let raw = moved
            .iter()
            .map(|(fd, to)| Ok((fd.as_raw_fd(), *to, identity(*to).map_err(|_| Errno::BUSY)?)))
            .collect::<rustix::io::Result<Vec<_>>>()?;
        let procs_fd = procs.as_ref().map(|procs| procs.as_raw_fd());
        // SAFETY: runs in the child between fork and exec, where only raw system calls
        // are safe: nothing in it allocates or takes a lock. `moved` and `procs` are
        // open until this function returns, which is after the exec.
        unsafe {
            command.pre_exec(move || {
                let procs = procs_fd.map(|fd| BorrowedFd::borrow_raw(fd));
                Ok(drop_privileges(procs, own, &raw, id)?)
            })
        };
        let mut child = command.spawn().map_err(|e| namespace_error(own).unwrap_or(e))?;
        // Nobody else reaps it, so its pid is its own until it is waited for.
        let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())
            .map_err(io::Error::from)
            .and_then(|pidfd| AsyncFd::with_interest(pidfd, Interest::READABLE));
        match pidfd {
            Ok(pidfd) => Ok(Child { pid: child.id(), pidfd, cgroup_kill, cgroup_events }),
            // Not left running unwatched.
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
            }
        }
    }

    /// Waits for it to end and reaps it.
    pub async fn exited(&self) -> Exit {
        let reaped = async {
            loop {
                let mut ready = self.pidfd.readable().await?;
                let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG;
                if let Some(status) = waitid(WaitId::PidFd(self.pidfd.as_fd()), options)? {
                    return Ok(status);
                }
                ready.clear_ready();
            }
        };
        Exit(reaped.await)
    }

    /// Once it was killed: its end, or none if `stop` comes first.
    pub async fn killed(&self, stop: &mut oneshot::Receiver<()>) -> Option<Exit> {
        tokio::select! {
            biased;
            ended = self.exited() => Some(ended),
            _ = stop => None,
        }
    }

    /// Kills it and whatever it started, and waits until all of it is gone, `KILLED` at most:
    /// only then can its cgroup be removed.
    pub async fn cleared(&self) {
        self.kill();
        let empty = async {
            loop {
                let Some(events) = &self.cgroup_events else { return Ok(()) };
                let mut text = [0; 64];
                let len = pread(events, &mut text, 0)?;
                if text[..len].starts_with(b"populated 0") {
                    return io::Result::Ok(());
                }
                events.ready(Interest::PRIORITY).await?.clear_ready();
            }
        };
        // What goes wrong here the next start says.
        let _ = timeout(KILLED, empty).await;
    }

    pub fn signal(&self, signal: Signal) {
        let _ = pidfd_send_signal(&self.pidfd, signal);
    }

    /// Kills it and whatever it started through its cgroup; without one, only it.
    pub fn kill(&self) {
        if self.cgroup_kill.as_ref().is_none_or(|cgroup| write(cgroup, b"1").is_err()) {
            self.signal(Signal::KILL);
        }
    }
}

/// Opens `/dev/null`, close-on-exec, at every free number below `ABOVE`, never
/// replacing a descriptor. Before every spawn, as a descriptor someone else had
/// at one of them may have been closed since.
fn hold_numbers() -> io::Result<()> {
    loop {
        let null = open("/dev/null", OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?;
        if null.as_raw_fd() >= ABOVE {
            return Ok(());
        }
        // Never closed.
        let _ = null.into_raw_fd();
    }
}

/// The device and inode of what is open at number `fd`.
fn identity(fd: RawFd) -> rustix::io::Result<(u64, u64)> {
    // SAFETY: only read; a number closed meanwhile fails with EBADF.
    let stat = fstat(unsafe { BorrowedFd::borrow_raw(fd) })?;
    Ok((stat.st_dev, stat.st_ino))
}

/// Fails with `EBUSY` unless each number of `fds` still has what the daemon had
/// there before the fork. Only then is none of them std's channel for spawn
/// errors, a socket pair it makes after its `/dev/null` opens: one another owner
/// closed between `hold_numbers` and the fork may be, and a `dup2` onto it would
/// have a failed spawn reported as started.
fn unchanged(fds: &[(RawFd, RawFd, (u64, u64))]) -> rustix::io::Result<()> {
    if fds.iter().all(|&(_, to, had)| identity(to) == Ok(had)) { Ok(()) } else { Err(Errno::BUSY) }
}

/// Why no namespaces of the kinds in `own` can be made, if so: of a spawn that failed the
/// child tells only the error's number. Tried in a thread, which leaves ours alone.
fn namespace_error(own: UnshareFlags) -> Option<io::Error> {
    // SAFETY: the thread ends right after, and uses nothing that it no longer shares.
    let tried = std::thread::spawn(move || unsafe { unshare_unsafe(own) }).join();
    let e = tried.ok()?.err()?;
    Some(io::Error::new(io::Error::from(e).kind(), format!("no namespace of its own, {own:?}: {e}")))
}

/// In the child, between fork and exec, in this order: joins the cgroup whose
/// `cgroup.procs` is `procs`, if any, leaves the daemon's namespaces of the kinds in
/// `own` for new ones, checks that the numbers of `fds` are `unchanged`, puts each of its
/// descriptors at the number paired with it, then drops every privilege for good, to uid
/// and gid `id`, and to no group but [`NETWORK_GROUP`] if it stays in our network. Raw
/// system calls only.
fn drop_privileges(
    procs: Option<BorrowedFd>,
    own: UnshareFlags,
    fds: &[(RawFd, RawFd, (u64, u64))],
    id: u32,
) -> rustix::io::Result<()> {
    // While it may: `0` is the writer itself.
    if let Some(procs) = procs {
        write(procs, b"0")?;
    }
    // SAFETY: the child has one thread, so no other sees what is no longer shared.
    unsafe { unshare_unsafe(own)? };
    unchanged(fds)?;
    for &(from, to, _) in fds {
        // Replaces what the child has there, such as the supervisor's signal socket
        // in the system process or a `/dev/null` of `hold_numbers`. The copy is not
        // close-on-exec, and its source, above, is.
        // SAFETY: `from` is open until the exec; `to` is only replaced, never
        // closed here: the child execs or exits.
        let mut fd = ManuallyDrop::new(unsafe { OwnedFd::from_raw_fd(to) });
        dup2(unsafe { BorrowedFd::borrow_raw(from) }, &mut fd)?;
    }
    let groups = [Gid::from_raw(NETWORK_GROUP)];
    set_thread_groups(if own.contains(UnshareFlags::NEWNET) { &[] } else { &groups })?;
    // Needs CAP_SETPCAP, so before the uid changes. EINVAL past the last capability.
    for cap in 0..u64::BITS {
        match remove_capability_from_bounding_set(CapabilitySet::from_bits_retain(1 << cap)) {
            Err(Errno::INVAL) => break,
            dropped => dropped?,
        }
    }
    let (uid, gid) = (Uid::from_raw(id), Gid::from_raw(id));
    set_thread_res_gid(gid, gid, gid)?;
    set_thread_res_uid(uid, uid, uid)?;
    set_no_new_privs(true)
}

/// How a process ended, as its reaper saw it.
#[derive(Debug)]
pub struct Exit(io::Result<WaitIdStatus>);

impl Exit {
    /// Whether the process asked to be started afresh (`qdos::RESTART`).
    pub fn restarts(&self) -> bool {
        self.0.as_ref().is_ok_and(|status| status.exit_status() == Some(qdos::RESTART.into()))
    }
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.0.as_ref().map(|status| (status.exit_status(), status.terminating_signal())) {
            Ok((Some(code), _)) => write!(f, "exit code {code}"),
            Ok((_, Some(signal))) => write!(f, "signal {signal}"),
            Ok(_) => write!(f, "unknown"),
            Err(e) => write!(f, "waiting for it failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs::File, os::unix::net::UnixStream};

    use super::*;

    #[test]
    fn the_wait_doubles_to_its_limit_and_starts_over_after_a_stable_run() {
        let mut backoff = Backoff::default();
        let short = Duration::from_millis(10);
        let waits: Vec<_> = (0..8).map(|_| backoff.next(short, false).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32]);
        assert_eq!(backoff.next(STABLE, false), WAIT);
        assert_eq!(backoff.next(STABLE - short, false), WAIT * 2);
        // Asking waits until a second after the start, and keeps what a crash after it waits.
        assert_eq!([backoff.next(short, true), backoff.next(short, false)], [WAIT - short, WAIT * 4]);
        assert_eq!([backoff.next(STABLE, true), backoff.next(short, false)], [Duration::ZERO, WAIT]);
    }

    /// Off root, there is no new namespace: the spawn fails before the exec, and says why.
    #[test]
    fn a_spawn_that_cannot_drop_privileges_fails() {
        let root = rustix::process::geteuid().is_root();
        let (kind, named) = if root { (io::ErrorKind::NotFound, false) } else { (io::ErrorKind::PermissionDenied, true) };
        let e = spawn_error(&[]);
        assert_eq!((e.kind(), e.to_string().starts_with("no namespace of its own")), (kind, named), "{e}");
    }

    /// Passed at every number from 3 to `ABOVE`, a descriptor replaces none of
    /// std's channel for spawn errors, wherever the free numbers are: the spawn
    /// is reported failed, if a number changed with `EBUSY`. Not in a runtime,
    /// whose descriptors would take the numbers that are free here.
    #[test]
    fn a_spawn_that_passes_every_number_still_reports_its_failure() {
        let null = File::open("/dev/null").unwrap();
        let fds: Vec<_> = (3..ABOVE).map(|to| (null.as_fd(), to)).collect();
        spawn_error(&fds);
    }

    #[test]
    fn a_number_out_of_range_is_refused() {
        let null = File::open("/dev/null").unwrap();
        for to in [2, ABOVE] {
            assert_eq!(spawn_error(&[(null.as_fd(), to)]).kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn a_number_whose_descriptor_changed_is_found() {
        let pair = UnixStream::pair().unwrap();
        let (a, b) = (pair.0.as_raw_fd(), pair.1.as_raw_fd());
        let had = identity(a).unwrap();
        assert_eq!(unchanged(&[(-1, a, had)]), Ok(()));
        assert_eq!(unchanged(&[(-1, b, had)]), Err(Errno::BUSY));
    }

    fn spawn_error(fds: &[(BorrowedFd, RawFd)]) -> io::Error {
        let Err(e) = Child::spawn(&mut Command::new("/nonexistent"), 1000, None, UnshareFlags::NEWNET, fds) else {
            panic!("spawned")
        };
        e
    }
}
