//! The less-privileged processes the daemon starts, the user process and the
//! companion: each as a user of its own with no capabilities, in a cgroup of its
//! own, with only the descriptors it is given, watched through a pidfd.

use std::{
    io,
    mem::ManuallyDrop,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::process::CommandExt,
    },
    process::{ChildStderr, Command},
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
use tokio::io::{Interest, unix::AsyncFd};
use tracing::warn;

/// Where the descriptors to pass are moved before the fork: above every number
/// they are passed as, so that no `dup2` in the child replaces another's source.
const ABOVE: RawFd = 10;

/// A started process, which nobody else reaps.
pub struct Child {
    pub pid: u32,
    pidfd: AsyncFd<OwnedFd>,
    /// Its cgroup's `cgroup.kill`, which kills it and whatever it started.
    cgroup_kill: Option<OwnedFd>,
    pub stderr: Option<ChildStderr>,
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
            Ok(pidfd) => Ok(Child { pid: child.id(), pidfd, cgroup_kill, stderr: child.stderr.take() }),
            // Not left running unwatched.
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
            }
        }
    }

    /// Waits for it to end and reaps it.
    pub async fn exited(&self) -> io::Result<WaitIdStatus> {
        loop {
            let mut ready = self.pidfd.readable().await?;
            if let Some(status) =
                waitid(WaitId::PidFd(self.pidfd.as_fd()), WaitIdOptions::EXITED | WaitIdOptions::NOHANG)?
            {
                return Ok(status);
            }
            ready.clear_ready();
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
pub fn how(ended: io::Result<WaitIdStatus>) -> String {
    match ended.map(|status| (status.exit_status(), status.terminating_signal())) {
        Ok((Some(code), _)) => format!("exit code {code}"),
        Ok((_, Some(signal))) => format!("signal {signal}"),
        Ok(_) => "unknown".into(),
        Err(e) => format!("waiting for it failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Off root, the groups cannot be dropped: the spawn fails before the exec.
    #[test]
    fn a_spawn_that_cannot_drop_privileges_fails() {
        let Err(e) = Child::spawn(&mut Command::new("/nonexistent"), 1000, None, &[]) else { panic!("spawned") };
        let expected = if rustix::process::geteuid().is_root() { Errno::NOENT } else { Errno::PERM };
        assert_eq!(e.raw_os_error(), Some(expected.raw_os_error()), "{e}");
    }
}
