//! The companion process (`companion/`): it owns the MCU's serial device and runs
//! the link, with its privileges dropped, and tells the daemon what it learns as
//! [`Report`]s. The daemon starts it on the board's device when that is there, and
//! again after it ends, with a backoff; whatever it or the MCU do, the system runs on.
//! Once the slot has committed, the daemon has it flash the firmware the image
//! carries when the MCU runs another or none ([`firmware`]).

mod firmware;
mod record;

use std::{
    fmt,
    io::{self, IoSlice},
    mem::MaybeUninit,
    os::fd::{AsFd, OwnedFd},
    path::Path,
    process::Stdio,
    time::Duration,
};

use companion::{COMMAND_MAX, Command, Device, REPORT_MAX, Report, SYSTEM_FD, TTY_FD};
use qdos_system_api::{DecodeError, decode};
use rustix::net::{
    self, AddressFamily, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
    sendmsg, socketpair,
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{oneshot, watch},
    task::{JoinHandle, block_in_place},
    time::{Instant, sleep, sleep_until, timeout},
};
use tracing::{info, warn};

use crate::child::{Child, how};
use firmware::{Carried, Firmware, Hand, OutOfTurn};

const PROGRAM: &str = "/companion";
/// The board's MCU device, which the image names if it has a companion.
const CONFIG: &str = "/etc/qdos/companion";
/// Its uid and gid: not root's, and below the apps', from 1000, which can then
/// neither signal nor trace it. They own nothing on the device.
const ID: u32 = 999;
/// The wait before it is started again: from `RESTART`, doubled after each run
/// shorter than `STABLE`, up to `RESTART_MAX`. A crash loop then costs a start
/// every half a minute, and a device that cannot be opened a line as often.
const RESTART: Duration = Duration::from_secs(1);
const RESTART_MAX: Duration = Duration::from_secs(32);
const STABLE: Duration = Duration::from_secs(60);
/// How long a stop waits for the kill to end it.
const KILLED: Duration = Duration::from_millis(100);
/// The daemon reads a report at most this often: what a companion sends faster
/// waits in its socket, and the companion with it. It sends a few a second at most.
const GAP: Duration = Duration::from_millis(100);

/// The board's MCU device, if the image has a companion.
pub fn device() -> Option<Device> {
    match std::fs::read_to_string(CONFIG) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            info!("No companion in this image");
            None
        }
        Err(e) => {
            warn!("{CONFIG}: {e}: no companion");
            None
        }
        Ok(text) => text.trim().parse().inspect_err(|e| warn!("{CONFIG}: {e}: no companion")).ok(),
    }
}

/// The task that keeps the companion running.
pub struct Companion {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Companion {
    /// Starts the companion on the tty `device` names whenever it names one, in the
    /// cgroup whose directory is `cgroup`, if any. The MCU is flashed only once
    /// `committed` holds: the slot committed, and its root is mounted.
    pub fn start(device: watch::Receiver<Option<String>>, committed: watch::Receiver<bool>, cgroup: Option<OwnedFd>) -> Self {
        let (stop, stopped) = oneshot::channel();
        let firmware = Firmware::new(Carried::load(), firmware::DIR);
        Self { stop, task: tokio::spawn(supervise(device, committed, firmware, cgroup, stopped)) }
    }

    /// Kills it, and waits `KILLED` for its end.
    pub async fn stop(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

async fn supervise(
    mut device: watch::Receiver<Option<String>>,
    mut committed: watch::Receiver<bool>,
    mut firmware: Firmware,
    cgroup: Option<OwnedFd>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut wait = Backoff::default();
    loop {
        let name = tokio::select! {
            name = device.wait_for(Option::is_some) => match name {
                Ok(name) => name.clone().unwrap_or_default(),
                // The device task ended: the system is stopping.
                Err(_) => return,
            },
            _ = &mut stop => return,
        };
        let started = Instant::now();
        match spawn(&name, cgroup.as_ref()) {
            Ok(running) => {
                let stopped = running.run(&mut firmware, &mut committed, &mut stop).await;
                firmware.ended();
                if stopped {
                    return;
                }
            }
            Err(e) => warn!("Starting the companion on {name} failed: {e}"),
        }
        let wait = wait.after(started.elapsed());
        info!("Companion: starting again in {} s if its device is there", wait.as_secs());
        tokio::select! {
            () = sleep(wait) => {}
            _ = &mut stop => return,
        }
    }
}

/// The wait before each start.
struct Backoff(Duration);

impl Default for Backoff {
    fn default() -> Self {
        Self(RESTART)
    }
}

impl Backoff {
    /// The wait after a run of `ran`.
    fn after(&mut self, ran: Duration) -> Duration {
        if ran >= STABLE {
            self.0 = RESTART;
        }
        let wait = self.0;
        self.0 = (wait * 2).min(RESTART_MAX);
        wait
    }
}

struct Running {
    child: Child,
    socket: AsyncFd<OwnedFd>,
}

/// Opens the tty `name`, raw, and starts the companion with it and a socket of
/// ours, and nothing else.
fn spawn(name: &str, cgroup: Option<&OwnedFd>) -> io::Result<Running> {
    let tty = OwnedFd::from(tty::Tty::open(Path::new("/dev").join(name))?);
    let (theirs, ours) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
    let mut command = std::process::Command::new(PROGRAM);
    command.env_clear().current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let fds = [(tty.as_fd(), TTY_FD), (theirs.as_fd(), SYSTEM_FD)];
    let child = Child::spawn(&mut command, ID, cgroup, &fds)?;
    let socket = AsyncFd::with_interest(ours, Interest::READABLE).inspect_err(|_| child.kill())?;
    info!("Started the companion on {name} (pid {}, {})", child.pid, credentials(child.pid));
    Ok(Running { child, socket })
}

/// Its uids and effective capabilities, as the kernel has them.
fn credentials(pid: u32) -> String {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let field = |key| {
        let values = status.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':'));
        values.map_or("unknown".into(), |values| values.split_whitespace().collect::<Vec<_>>().join(" "))
    };
    format!("uid {}, capabilities {}", field("Uid"), field("CapEff"))
}

impl Running {
    /// Serves it until it ends, breaks the protocol or `stop`, and then kills it.
    /// True if stopped.
    async fn run(self, firmware: &mut Firmware, committed: &mut watch::Receiver<bool>, stop: &mut oneshot::Receiver<()>) -> bool {
        let fault = tokio::select! {
            biased;
            _ = &mut *stop => return self.stop().await,
            ended = self.child.exited() => {
                warn!("Companion ended: {}", how(ended));
                return false;
            }
            fault = serve(&self.socket, firmware, committed) => fault,
        };
        // It closes its descriptors as it ends: what ended it follows.
        if let Fault::Closed = fault
            && let Ok(ended) = timeout(KILLED, self.child.exited()).await
        {
            warn!("Companion ended: {}", how(ended));
            return false;
        }
        warn!("Companion {fault}: killing it");
        self.child.kill();
        tokio::select! {
            _ = stop => self.stop().await,
            ended = self.child.exited() => {
                warn!("Companion ended: {}", how(ended));
                false
            }
        }
    }

    async fn stop(self) -> bool {
        self.child.kill();
        match timeout(KILLED, self.child.exited()).await {
            Ok(ended) => info!("Companion stopped: {}", how(ended)),
            Err(_) => warn!("Companion did not stop"),
        }
        true
    }
}

/// Logs each report, at most one each `GAP`, and hands the companion a firmware to
/// flash when `firmware` decides so, on a report, on the MCU's silence or on the
/// commit, until the first fault. Its decisions read and write `/qdos`, briefly,
/// in the runtime's thread.
async fn serve(socket: &AsyncFd<OwnedFd>, firmware: &mut Firmware, committed: &mut watch::Receiver<bool>) -> Fault {
    firmware.started(std::time::Instant::now());
    loop {
        let silence = firmware.deadline().map(Instant::from_std);
        let hand = tokio::select! {
            report = recv(socket) => {
                let report = match report {
                    Ok(report) => report,
                    Err(fault) => return fault,
                };
                log(report);
                let hand = block_in_place(|| firmware.report(report, std::time::Instant::now()));
                sleep(GAP).await;
                match hand {
                    Ok(hand) => hand,
                    Err(OutOfTurn(report)) => return Fault::OutOfTurn(report),
                }
            }
            () = sleep_until(silence.unwrap_or_else(Instant::now)), if silence.is_some() => {
                block_in_place(|| firmware.expired(std::time::Instant::now()))
            }
            true = async { committed.wait_for(|committed| *committed).await.is_ok() }, if !firmware.committed() => {
                block_in_place(|| firmware.commit())
            }
        };
        if let Some(hand) = hand
            && let Err(e) = send(socket, &hand)
        {
            return Fault::Io(e);
        }
    }
}

fn log(report: Report) {
    match report {
        Report::Hello { version, identity: [a, b, c, d, ..] } => {
            info!("Companion: hello version {version}, identity {a:02x}{b:02x}{c:02x}{d:02x}")
        }
        Report::Up => info!("Companion up"),
        Report::Down => warn!("Companion down"),
        Report::Silent => warn!("Companion silent"),
        Report::Flashing => info!("Companion: flashing"),
        Report::Flashed => info!("Companion: flashed"),
        Report::FlashFailed(fault) => warn!("Companion: the flash failed: {fault}"),
    }
}

/// The flash command, with the firmware's descriptor. Never waits: the companion
/// reads its commands, and one fits a socket's buffer many times.
fn send(socket: &AsyncFd<OwnedFd>, hand: &Hand) -> io::Result<()> {
    let mut buf = [0; COMMAND_MAX];
    let command = postcard::to_slice(&Command::Flash { flash_size: hand.flash_size }, &mut buf).map_err(io::Error::other)?;
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let fds = [hand.file.as_fd()];
    control.push(SendAncillaryMessage::ScmRights(&fds));
    sendmsg(socket.get_ref(), &[IoSlice::new(command)], &mut control, SendFlags::DONTWAIT | SendFlags::NOSIGNAL)?;
    Ok(())
}

/// Why the daemon gave up on the companion.
#[derive(Debug)]
enum Fault {
    Closed,
    Oversized(usize),
    Undecodable(DecodeError),
    OutOfTurn(Report),
    Io(io::Error),
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fault::Closed => write!(f, "closed its connection"),
            Fault::Oversized(len) => write!(f, "sent a message of {len} bytes, over {REPORT_MAX}"),
            Fault::Undecodable(e) => write!(f, "sent a message that does not decode: {e}"),
            Fault::OutOfTurn(report) => write!(f, "sent {report:?} out of turn"),
            Fault::Io(e) => write!(f, "broke its connection: {e}"),
        }
    }
}

/// The next report, all of it: a datagram larger than the buffer is reported at
/// its full length (`MSG_TRUNC`).
async fn recv(socket: &AsyncFd<OwnedFd>) -> Result<Report, Fault> {
    let mut buf = [0; REPORT_MAX];
    let flags = RecvFlags::DONTWAIT | RecvFlags::TRUNC;
    let read = socket.async_io(Interest::READABLE, |fd| Ok(net::recv(fd, &mut buf, flags)?.1)).await;
    match read.map_err(Fault::Io)? {
        // End of file, or an empty datagram.
        0 => Err(Fault::Closed),
        len if len > buf.len() => Err(Fault::Oversized(len)),
        len => decode(&buf[..len]).map_err(Fault::Undecodable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{SendFlags, send};

    #[test]
    fn the_wait_doubles_to_its_limit_and_starts_over_after_a_stable_run() {
        let mut wait = Backoff::default();
        let short = Duration::from_millis(10);
        let waits: Vec<_> = (0..8).map(|_| wait.after(short).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32]);
        assert_eq!(wait.after(STABLE), RESTART);
        assert_eq!(wait.after(STABLE - short), RESTART * 2);
    }

    /// Each report as the companion sends it is read; anything else is a fault.
    #[tokio::test]
    async fn reports_are_read_and_anything_else_is_a_fault() {
        let (theirs, ours) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let ours = AsyncFd::with_interest(ours, Interest::READABLE).unwrap();
        let mut buf = [0; REPORT_MAX];
        let hello = Report::Hello { version: u16::MAX, identity: [0xff; 32] };
        for report in [hello, Report::Up, Report::Down, Report::Silent] {
            send(&theirs, postcard::to_slice(&report, &mut buf).unwrap(), SendFlags::empty()).unwrap();
            assert_eq!(recv(&ours).await.unwrap(), report);
        }
        let largest = postcard::to_slice(&hello, &mut buf).unwrap().to_vec();
        let bad: [(&[u8], fn(&Fault) -> bool); 4] = [
            (&[&largest[..], &[0]].concat(), |f| matches!(f, Fault::Oversized(37))),
            (&[0; 4096], |f| matches!(f, Fault::Oversized(4096))),
            (&[9], |f| matches!(f, Fault::Undecodable(_))),
            (&[1, 0], |f| matches!(f, Fault::Undecodable(DecodeError::Trailing(1)))),
        ];
        for (datagram, expected) in bad {
            send(&theirs, datagram, SendFlags::empty()).unwrap();
            let fault = recv(&ours).await.unwrap_err();
            assert!(expected(&fault), "{datagram:02x?}: {fault}");
        }
        drop(theirs);
        assert!(matches!(recv(&ours).await, Err(Fault::Closed)));
    }
}
