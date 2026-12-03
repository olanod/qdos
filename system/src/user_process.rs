//! The user process: the one less-privileged process the daemon starts (B5). It
//! gets one end of a socket pair as fd 3 and nothing else of the daemon's, and its
//! stderr is logged. Nothing is said over the socket yet.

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

use rustix::{
    io::{Errno, FdFlags, dup2, fcntl_setfd},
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
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};
use tracing::{error, info, warn};

const PROGRAM: &str = "/user";
/// Its uid and gid, which own nothing on the device.
const ID: u32 = 1000;
/// The descriptor its end of the connection gets.
const CONNECTION: RawFd = 3;
/// Its stderr is cut into lines of at most this many bytes.
const MAX_LINE: usize = 4096;
/// How long it has to end after SIGTERM, and then after SIGKILL.
const GRACE: Duration = Duration::from_secs(1);

/// The running user process, stopped when this is stopped or dropped.
pub struct User {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl User {
    /// SIGTERM, then SIGKILL if it has not ended within a second; it is reaped.
    pub async fn stop(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

/// Starts the image's user process, if it has one, and warns when it ends: it is
/// not restarted, and its end is not the system's.
pub fn start() -> Option<User> {
    if let Ok(false) = std::fs::exists(PROGRAM) {
        info!("No user process in this image");
        return None;
    }
    let process = spawn(PROGRAM).inspect_err(|e| error!("Starting the user process failed: {e}")).ok()?;
    let (stop, stopped) = oneshot::channel();
    Some(User { stop, task: tokio::spawn(process.watch(stopped)) })
}

/// What the daemon holds of the process.
struct Process {
    pidfd: AsyncFd<OwnedFd>,
    stderr: pipe::Receiver,
    /// The daemon's end of the connection, held so that the process's stays open.
    _connection: OwnedFd,
}

/// Starts `program` as the user process. Fails, and the program never runs, if
/// any privilege cannot be dropped.
fn spawn(program: &str) -> io::Result<Process> {
    let (theirs, ours) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
    let theirs_fd = theirs.as_raw_fd();
    let mut command = Command::new(program);
    command.env_clear().current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    // SAFETY: runs in the child between fork and exec, where only raw system calls
    // are safe: nothing in it allocates or takes a lock. `theirs` is open until
    // `spawn` returns, which is after the exec.
    unsafe { command.pre_exec(move || Ok(drop_privileges(BorrowedFd::borrow_raw(theirs_fd))?)) };
    let mut child = command.spawn()?;
    let stderr = child.stderr.take().expect("stderr is piped");
    // Nobody else reaps it, so its pid is its own until it is waited for.
    let process = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())
        .map_err(io::Error::from)
        .and_then(|pidfd| {
            Ok(Process {
                pidfd: AsyncFd::with_interest(pidfd, Interest::READABLE)?,
                stderr: pipe::Receiver::from_owned_fd(stderr.into())?,
                _connection: ours,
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

/// In the child, between fork and exec, in this order: makes `connection` its
/// fd 3, then drops every privilege for good. Raw system calls only.
fn drop_privileges(connection: BorrowedFd) -> rustix::io::Result<()> {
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
    /// Logs its stderr and waits for it to end, or for `stop`.
    async fn watch(self, stop: oneshot::Receiver<()>) {
        tokio::spawn(read_lines(self.stderr, |line| info!(target: "user", "{line}")));
        tokio::select! {
            ended = exited(&self.pidfd) => warn!("User process ended: {}", how(ended)),
            _ = stop => {
                for signal in [Signal::TERM, Signal::KILL] {
                    let _ = pidfd_send_signal(&self.pidfd, signal);
                    if timeout(GRACE, exited(&self.pidfd)).await.is_ok() {
                        return info!("User process stopped");
                    }
                }
                warn!("User process did not stop");
            }
        }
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

fn how(ended: io::Result<WaitIdStatus>) -> String {
    match ended.map(|status| (status.exit_status(), status.terminating_signal())) {
        Ok((Some(code), _)) => format!("exit code {code}"),
        Ok((_, Some(signal))) => format!("signal {signal}"),
        Ok(_) => "unknown".into(),
        Err(e) => format!("waiting for it failed: {e}"),
    }
}

/// Passes each line `from` sends to `each`, as untrusted bytes: decoded lossily,
/// control characters escaped, and cut every `MAX_LINE` bytes.
async fn read_lines(from: impl AsyncRead + Unpin, mut each: impl FnMut(String)) {
    let mut from = BufReader::new(from);
    let mut line = Vec::with_capacity(MAX_LINE);
    loop {
        line.clear();
        match (&mut from).take(MAX_LINE as u64).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => each(escape(line.strip_suffix(b"\n").unwrap_or(&line))),
        }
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

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(escape(b"a\tb\x1b[2Jc\r\0\x7f"), r"a\tb\u{1b}[2Jc\r\0\u{7f}");
        assert_eq!(escape("é \u{85}".as_bytes()), r"é \u{85}");
        assert_eq!(escape(b"\xff\xfe!"), "\u{fffd}\u{fffd}!");
    }

    #[tokio::test]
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
        let Err(e) = spawn("/nonexistent") else { panic!("spawned") };
        let expected = if rustix::process::geteuid().is_root() { Errno::NOENT } else { Errno::PERM };
        assert_eq!(e.raw_os_error(), Some(expected.raw_os_error()), "{e}");
    }
}
