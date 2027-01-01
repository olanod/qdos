//! The companion process (`companion/`): it owns the MCU's serial device and runs
//! the link, with its privileges dropped, and tells the daemon what it learns as
//! [`Report`]s. The daemon starts it on the board's device when that is there, and
//! again after it ends, with a backoff; whatever it or the MCU do, the system runs on.
//! Once the slot has committed, the daemon has it flash the firmware the image
//! carries when the MCU runs another or none ([`firmware`]).

mod firmware;
mod record;

use std::{
    fmt, io,
    os::fd::{AsFd, OwnedFd},
    path::Path,
    process::Stdio,
    time::Duration,
};

use companion::{Device, Report, SYSTEM_FD, SystemEnd, TTY_FD};
use conduits::{Error, TrySend, tokio::recv};
use rustix::thread::UnshareFlags;
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{oneshot, watch},
    task::{JoinHandle, block_in_place},
    time::{Instant, sleep, sleep_until, timeout},
};
use tracing::{info, warn};

use crate::{
    app::Writing,
    child::{Backoff, Child, Failure, KILLED},
};
use firmware::{Carried, Firmware, OutOfTurn};

const PROGRAM: &str = "/companion";
/// The board's MCU device, which the image names if it has a companion.
const CONFIG: &str = "/etc/qdos/companion";
/// Its uid and gid: not root's, and below the apps', from 10000, which can then
/// neither signal nor trace it. They own nothing on the device.
const ID: u32 = 999;
/// How long it may take to end once it has closed its socket.
const CLOSED: Duration = Duration::from_millis(100);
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
    /// `committed` holds: the slot committed, and its root is mounted. No sleep cuts a flash short, by `writing`.
    pub fn start(
        device: watch::Receiver<Option<String>>,
        committed: watch::Receiver<bool>,
        writing: Writing,
        cgroup: Option<OwnedFd>,
    ) -> Self {
        let (stop, stopped) = oneshot::channel();
        let firmware = Firmware::new(Carried::load(), firmware::DIR);
        Self { stop, task: tokio::spawn(supervise(device, committed, firmware, writing, cgroup, stopped)) }
    }

    /// Stops its task: the running companion is killed and given `KILLED` to end,
    /// and none is started again.
    pub async fn stop(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

/// Starts the companion on the tty `device` names, and once it did not start or
/// its run failed, says why and starts it again after a wait, until `stop`.
async fn supervise(
    mut device: watch::Receiver<Option<String>>,
    mut committed: watch::Receiver<bool>,
    mut firmware: Firmware,
    writing: Writing,
    cgroup: Option<OwnedFd>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut backoff = Backoff::default();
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
            Err(e) => warn!("Companion did not start on {name}: {e}"),
            Ok(running) => {
                let ran = running.run(&mut firmware, &mut committed, &writing, &mut stop).await;
                firmware.ended();
                let Err(why) = ran else { return };
                warn!("Companion {why}");
                if let Failure::Fault(_) = why {
                    running.child.kill();
                    let Some(ended) = running.child.killed(&mut stop).await else {
                        running.stop().await;
                        return;
                    };
                    warn!("Companion ended: {ended}");
                }
            }
        }
        let wait = backoff.next(started.elapsed(), false);
        info!("Companion: starting again in {} s if its device is there", wait.as_secs());
        tokio::select! {
            biased;
            _ = &mut stop => return,
            () = sleep(wait) => {}
        }
    }
}

struct Running {
    child: Child,
    socket: AsyncFd<SystemEnd>,
}

/// Opens the tty `name`, raw, and starts the companion with it and a socket of
/// ours, and nothing else.
fn spawn(name: &str, cgroup: Option<&OwnedFd>) -> io::Result<Running> {
    let tty = OwnedFd::from(tty::Tty::open(Path::new("/dev").join(name))?);
    let (ours, theirs) = SystemEnd::pair()?;
    let socket = AsyncFd::with_interest(ours, Interest::READABLE)?;
    let mut command = std::process::Command::new(PROGRAM);
    command.env_clear().current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let fds = [(tty.as_fd(), TTY_FD), (theirs.as_fd(), SYSTEM_FD)];
    let child = Child::spawn(&mut command, ID, cgroup, UnshareFlags::NEWNET, &fds)?;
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
    /// Serves it until it ends, breaks the protocol or `stop`. Ok once `stop` came
    /// and it was stopped. Otherwise why its run failed; one that broke the
    /// protocol is left running.
    async fn run(
        &self,
        firmware: &mut Firmware,
        committed: &mut watch::Receiver<bool>,
        writing: &Writing,
        stop: &mut oneshot::Receiver<()>,
    ) -> Result<(), Failure<Fault>> {
        let fault = tokio::select! {
            biased;
            _ = &mut *stop => {
                self.stop().await;
                return Ok(());
            }
            ended = self.child.exited() => return Err(Failure::Exited(ended)),
            fault = serve(&self.socket, firmware, committed, writing) => fault,
        };
        // It closes its descriptors as it ends: what ended it follows.
        if let Fault::Received(Error::Closed) | Fault::NotSent(Error::Closed) = fault
            && let Ok(ended) = timeout(CLOSED, self.child.exited()).await
        {
            return Err(Failure::Exited(ended));
        }
        Err(Failure::Fault(fault))
    }

    /// Kills it, and logs how it ended if it does within `KILLED`.
    async fn stop(&self) {
        self.child.kill();
        match timeout(KILLED, self.child.exited()).await {
            Ok(ended) => info!("Companion stopped: {ended}"),
            Err(_) => warn!("Companion did not stop"),
        }
    }
}

/// Logs each report, at most one each `GAP`, and hands the companion a firmware to
/// flash when `firmware` decides so, on a report, on the MCU's silence or on the
/// commit, until the first fault. Its decisions read and write `/qdos`, briefly,
/// in the runtime's thread.
async fn serve(
    socket: &AsyncFd<SystemEnd>,
    firmware: &mut Firmware,
    committed: &mut watch::Receiver<bool>,
    writing: &Writing,
) -> Fault {
    firmware.started(std::time::Instant::now());
    let mut flashing = None;
    loop {
        flashing.take_if(|_| !firmware.is_flashing());
        let silence = firmware.deadline().map(Instant::from_std);
        let command = tokio::select! {
            received = recv(socket) => {
                let report = match received {
                    Ok(report) => report,
                    Err(e) => return Fault::Received(e),
                };
                log(report);
                let command = block_in_place(|| firmware.report(report, std::time::Instant::now()));
                sleep(GAP).await;
                match command {
                    Ok(command) => command,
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
        // Never waits: the companion reads its commands, and one fits a socket's
        // buffer many times, so a full socket is its fault.
        if let Some(command) = command {
            flashing = Some(writing.read().await);
            match socket.get_ref().try_send(&command) {
                Ok(TrySend::Sent) => {}
                Ok(TrySend::Full) => return Fault::Unread,
                Err(e) => return Fault::NotSent(e),
            }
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

/// Why the daemon gave up on the companion.
#[derive(Debug)]
enum Fault {
    /// What it sent was refused, or its connection closed or broke as we received.
    Received(Error),
    /// Our flash command did not go.
    NotSent(Error),
    /// Its socket was full: it does not read its commands.
    Unread,
    OutOfTurn(Report),
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fault::Received(Error::Closed) | Fault::NotSent(Error::Closed) => write!(f, "closed its connection"),
            Fault::Received(Error::Io(e)) | Fault::NotSent(Error::Io(e)) => write!(f, "broke its connection: {e}"),
            Fault::Received(e) => write!(f, "sent {e}"),
            Fault::NotSent(e) => write!(f, "was not sent its command: {e}"),
            Fault::Unread => write!(f, "does not read its commands"),
            Fault::OutOfTurn(report) => write!(f, "sent {report:?} out of turn"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, send, socketpair};
    use std::path::PathBuf;

    /// A report the daemon refuses is the companion's fault, and so is its close.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_report_or_the_close_ends_its_service() {
        let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let ours = AsyncFd::with_interest(SystemEnd::try_from(ours).unwrap(), Interest::READABLE).unwrap();
        let mut firmware = Firmware::new(None, PathBuf::new());
        let (_commit, mut committed) = watch::channel(false);
        send(&theirs, &[9], SendFlags::empty()).unwrap();
        let fault = serve(&ours, &mut firmware, &mut committed, &Writing::default()).await;
        assert!(fault.to_string().starts_with("sent "), "{fault}");
        drop(theirs);
        let fault = serve(&ours, &mut firmware, &mut committed, &Writing::default()).await;
        assert_eq!(fault.to_string(), "closed its connection");
    }

    /// From before the firmware is handed over until its flash ended.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_sleep_begins_while_the_mcu_is_flashed() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-flash-or-sleep");
        let _ = std::fs::remove_dir_all(&dir);
        let (ours, theirs) = SystemEnd::pair().unwrap();
        let ours = AsyncFd::with_interest(ours, Interest::READABLE).unwrap();
        let theirs = AsyncFd::with_interest(theirs, Interest::READABLE).unwrap();
        let carried = Carried::new(std::fs::File::open("/dev/null").unwrap(), [2; 32], 1 << 24);
        let mut firmware = Firmware::new(Some(carried), dir);
        let (_commit, mut committed) = watch::channel(true);
        let writing = Writing::default();
        let companion = async {
            theirs.get_ref().send(&Report::Hello { version: 1, identity: [1; 32] }).unwrap();
            let _flash: companion::Command = recv(&theirs).await.unwrap();
            theirs.get_ref().send(&Report::Flashing).unwrap();
            sleep(2 * GAP).await;
            assert!(writing.try_write().is_err());
            theirs.get_ref().send(&Report::Flashed).unwrap();
            let _sleep = timeout(Duration::from_secs(5), writing.write()).await.unwrap();
        };
        tokio::select! {
            fault = serve(&ours, &mut firmware, &mut committed, &writing) => panic!("{fault}"),
            () = companion => {}
        }
    }
}
