//! The less-privileged processes the daemon starts, the apps and the
//! companion: each as a user of its own with no capabilities, in a cgroup of its
//! own, with only the descriptors it is given, watched through a pidfd. Their
//! supervisors share [`Backoff`] and [`Failure`] to start them again.

use std::{
    fmt, io,
    mem::ManuallyDrop,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::process::CommandExt,
    },
    process::Command,
    time::Duration,
};

use rustix::{
    fs::{Mode, OFlags, openat},
    io::{Errno, dup2, fcntl_dupfd_cloexec, write},
    process::{
        Gid, Pid, PidfdFlags, Signal, Uid, WaitId, WaitIdOptions, WaitIdStatus, pidfd_open, pidfd_send_signal, waitid,
    },
    thread::{
        CapabilitySet, remove_capability_from_bounding_set, set_no_new_privs, set_thread_groups, set_thread_res_gid,
        set_thread_res_uid,
    },
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::oneshot,
};
use tracing::warn;

/// Where the descriptors to pass are moved before the fork: above every number
/// they are passed as, so that no `dup2` in the child replaces another's source.
const ABOVE: RawFd = 10;

/// The wait before a process that ended is started again: from `WAIT`, doubled
/// after each run shorter than `STABLE`, up to `WAIT_MAX`. A crash loop then costs
/// a start every half a minute, and a start that fails a line as often.
const WAIT: Duration = Duration::from_secs(1);
const WAIT_MAX: Duration = Duration::from_secs(32);
const STABLE: Duration = Duration::from_secs(60);

/// The wait before each start again, `WAIT` at first.
pub struct Backoff(Duration);

impl Default for Backoff {
    fn default() -> Self {
        Self(WAIT)
    }
}

impl Backoff {
    /// The wait after a run of `ran`, which doubles the next; a run of `STABLE` or
    /// longer starts it over from `WAIT`.
    pub fn next(&mut self, ran: Duration) -> Duration {
        if ran >= STABLE {
            self.0 = WAIT;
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
}

impl Drop for Child {
    fn drop(&mut self) {
        self.kill();
    }
}

impl Child {
    /// Spawns `command` as uid and gid `id`, with no groups and no capabilities,
    /// once it joined the cgroup whose directory is `cgroup`, if any, and has each
    /// of `fds` at the number paired with it and no other descriptor of the
    /// daemon's but its standard ones. Fails, and the program never runs, if any of
    /// that cannot be done.
    pub fn spawn(command: &mut Command, id: u32, cgroup: Option<&OwnedFd>, fds: &[(BorrowedFd, RawFd)]) -> io::Result<Child> {
        let file = |dir, name| openat(dir, name, OFlags::WRONLY | OFlags::CLOEXEC, Mode::empty());
        let procs = cgroup.map(|dir| file(dir, "cgroup.procs")).transpose()?;
        // Since Linux 5.14.
        let cgroup_kill = cgroup.and_then(|dir| {
            let kill = file(dir, "cgroup.kill");
            kill.inspect_err(|e| warn!("No cgroup.kill: what {} starts can outlive it: {e}", command.get_program().display())).ok()
        });
        let moved = fds
            .iter()
            .map(|&(fd, to)| Ok((fcntl_dupfd_cloexec(fd, ABOVE)?, to)))
            .collect::<rustix::io::Result<Vec<_>>>()?;
        let raw: Vec<_> = moved.iter().map(|(fd, to)| (fd.as_raw_fd(), *to)).collect();
        let procs_fd = procs.as_ref().map(|procs| procs.as_raw_fd());
        // SAFETY: runs in the child between fork and exec, where only raw system calls
        // are safe: nothing in it allocates or takes a lock. `moved` and `procs` are
        // open until this function returns, which is after the exec.
        unsafe {
            command.pre_exec(move || {
                let procs = procs_fd.map(|fd| BorrowedFd::borrow_raw(fd));
                Ok(drop_privileges(procs, &raw, id)?)
            })
        };
        let mut child = command.spawn()?;
        // Nobody else reaps it, so its pid is its own until it is waited for.
        let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())
            .map_err(io::Error::from)
            .and_then(|pidfd| AsyncFd::with_interest(pidfd, Interest::READABLE));
        match pidfd {
            Ok(pidfd) => Ok(Child { pid: child.id(), pidfd, cgroup_kill }),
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

/// In the child, between fork and exec, in this order: joins the cgroup whose
/// `cgroup.procs` is `procs`, if any, puts each descriptor of `fds` at the number
/// paired with it, then drops every privilege for good, to uid and gid `id`. Raw
/// system calls only.
fn drop_privileges(procs: Option<BorrowedFd>, fds: &[(RawFd, RawFd)], id: u32) -> rustix::io::Result<()> {
    // While it may: `0` is the writer itself.
    if let Some(procs) = procs {
        write(procs, b"0")?;
    }
    for &(from, to) in fds {
        // Replaces what the child has there, such as the supervisor's signal socket
        // in the system process, and never std's channel for spawn errors. The
        // copy is not close-on-exec, and its source, above, is.
        // SAFETY: `from` is open until the exec; `to` is only replaced, never
        // closed here: the child execs or exits.
        let mut fd = ManuallyDrop::new(unsafe { OwnedFd::from_raw_fd(to) });
        dup2(unsafe { BorrowedFd::borrow_raw(from) }, &mut fd)?;
    }
    set_thread_groups(&[])?;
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
    use super::*;

    #[test]
    fn the_wait_doubles_to_its_limit_and_starts_over_after_a_stable_run() {
        let mut backoff = Backoff::default();
        let short = Duration::from_millis(10);
        let waits: Vec<_> = (0..8).map(|_| backoff.next(short).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32]);
        assert_eq!(backoff.next(STABLE), WAIT);
        assert_eq!(backoff.next(STABLE - short), WAIT * 2);
    }

    /// Off root, the groups cannot be dropped: the spawn fails before the exec.
    #[test]
    fn a_spawn_that_cannot_drop_privileges_fails() {
        let Err(e) = Child::spawn(&mut Command::new("/nonexistent"), 1000, None, &[]) else { panic!("spawned") };
        let expected = if rustix::process::geteuid().is_root() { Errno::NOENT } else { Errno::PERM };
        assert_eq!(e.raw_os_error(), Some(expected.raw_os_error()), "{e}");
    }
}
