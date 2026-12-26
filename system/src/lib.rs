use std::{
    io,
    process::exit,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rustix::{
    fs::sync,
    process::{Signal, WaitOptions, getpid, kill_process, wait},
    system::{RebootCommand, reboot, uname},
    thread::Pid,
};
use signal_hook::{
    consts::{SIGCHLD, SIGINT, SIGTERM},
    iterator::Signals,
};
use tokio::runtime::Builder;
use tracing::{error, info, trace, warn};

use crate::{line_ring::LineRing, system::Outcome};

#[cfg(not(feature = "distro-linux"))]
#[path = "hw/container.rs"]
pub mod hw;
#[cfg(feature = "distro-linux")]
pub mod hw;
pub mod bus;
mod child;
pub mod logs;
mod line_ring;
mod netlink;
mod network;
mod system;
mod app;

/// The sysfs attribute at `path`, trimmed; empty if it cannot be read.
pub(crate) async fn read_sysfs(path: impl AsRef<std::path::Path>) -> String {
    tokio::fs::read_to_string(path).await.map(|s| s.trim().to_owned()).unwrap_or_default()
}

/// Bytes that nobody can guess.
pub(crate) fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(bytes)
}

unsafe extern "C" {
    fn fork() -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
}

/// Entry point: fork a supervisor (PID1) and run the system in the child.
pub fn boot() -> ! {
    trace!("Booting qdos");
    // Inherited by the system process, where tokio task panics would otherwise
    // go unseen on the serial console.
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or("<non-string panic>");
        error!("PANIC at {location}: {payload}");
    }));

    let signals = match Signals::new([SIGINT, SIGTERM, SIGCHLD]) {
        Ok(signals) => signals,
        Err(e) => {
            error!("supervisor: installing the signal handlers failed: {e}");
            end(1, RebootCommand::PowerOff);
        }
    };
    // The system process's lines, shared so that they outlive its failure.
    let lines = LineRing::new(256 << 10, 4 << 10)
        .inspect_err(|e| warn!("supervisor: no failure log: {e}"))
        .ok();
    let started = Instant::now();
    // SAFETY: see https://github.com/bytecodealliance/rustix/blob/v1.1.3/src/runtime.rs#L335
    let pid = unsafe { fork() };
    if pid == -1 {
        error!("supervisor: fork failed: {}", io::Error::last_os_error());
        end(1, RebootCommand::PowerOff);
    }
    let Some(sys_pid) = Pid::from_raw(pid) else {
        // child (pid == 0)
        if let Some(lines) = lines {
            logs::write_lines_to(lines);
        }
        run_system();
    };
    supervise(sys_pid, started, signals, lines)
}

/// PID1 supervisor: reap the children, relay signals with escalation, and end
/// the machine when the system process, started at `started`, ends. If it
/// failed, keeps the `lines` it logged.
fn supervise(sys_pid: Pid, started: Instant, mut signals: Signals, lines: Option<LineRing>) -> ! {
    // Have the kernel send ctrl-alt-del to us as SIGINT instead of rebooting.
    // Not permitted in a container or as an unprivileged user.
    let _ = reboot(RebootCommand::CadOff);
    let mut shutdown_started = false;
    loop {
        for signal in signals.wait() {
            match Signal::from_named_raw(signal) {
                // Every child that ended; one that merely stopped is not reported.
                Some(Signal::CHILD) => {
                    while let Ok(Some((pid, status))) = wait(WaitOptions::NOHANG) {
                        info!("supervisor: reaped child {pid} (sys_pid={sys_pid}) status={status:?}");
                        if pid != sys_pid {
                            continue;
                        }
                        let (exit_status, signal) = (status.exit_status(), status.terminating_signal());
                        if let Some(c) = exit_status {
                            warn!("supervisor: system stopped with exit code {c}");
                        }
                        if let Some(s) = signal {
                            warn!("supervisor: system stopped by signal {s}");
                        }
                        let ran = started.elapsed();
                        let ended = ending(exit_status, signal, ran, shutdown_started, consumed_trial());
                        if let Some((code, cmd)) = ended {
                            if !matches!(code, 0 | 42) {
                                let log = lines.as_ref().map(LineRing::tail).unwrap_or_default();
                                hw::keep_failure_log(&failure_header(exit_status, signal, ran), &log);
                            }
                            end(code, cmd);
                        }
                    }
                }
                Some(sig @ Signal::INT) | Some(sig @ Signal::TERM) => {
                    trace!("got {sig:?}");
                    if shutdown_started {
                        trace!("Repeated signal, forcing kill");
                        let _ = kill_process(sys_pid, Signal::KILL);
                        continue;
                    }
                    shutdown_started = true;
                    thread::spawn(move || {
                        const GRACE: Duration = Duration::from_secs(2);
                        if sig == Signal::INT {
                            let _ = kill_process(sys_pid, Signal::INT);
                            thread::sleep(GRACE);
                        }
                        let _ = kill_process(sys_pid, Signal::TERM);
                        thread::sleep(GRACE);
                        trace!("Timed out, DIE {sys_pid}!");
                        let _ = kill_process(sys_pid, Signal::KILL);
                    });
                }
                _ => {}
            }
        }
    }
}

/// How long the system process must have run for its failure to reboot the
/// machine. An earlier failure powers off, so a system that cannot run does not loop.
const SETTLED: Duration = Duration::from_secs(30);

/// The supervisor's exit code and what becomes of the machine, for a system
/// process that ran for `ran` and exited with `exit_status` or was killed by
/// `signal`: 0 powers off, 42 restarts, and any other code is a failure, which
/// restarts once the system has settled, or at once in a `trial` the boot script
/// consumed, since the next boot is the committed slot. A system that fails while
/// it is `stopping` was asked to stop, so the machine powers off. Nothing if it
/// has not ended.
fn ending(
    exit_status: Option<i32>,
    signal: Option<i32>,
    ran: Duration,
    stopping: bool,
    trial: bool,
) -> Option<(i32, RebootCommand)> {
    let code = exit_status.or(signal.map(|s| 128 + s))?;
    let cmd = match code {
        0 => RebootCommand::PowerOff,
        42 => RebootCommand::Restart,
        _ if (ran >= SETTLED || trial) && !stopping => RebootCommand::Restart,
        _ => RebootCommand::PowerOff,
    };
    Some((code, cmd))
}

/// Whether the boot script consumed a trial for this boot (`qd.trial`), so that
/// rebooting boots another slot. Without `/proc/cmdline` it is not: the system
/// process mounts `/proc`, and one that dies before powers off, the side that
/// cannot loop.
fn consumed_trial() -> bool {
    std::fs::read_to_string("/proc/cmdline").is_ok_and(|c| c.split_ascii_whitespace().any(|w| w == "qd.trial"))
}

/// The failure log's header: when the system process, which ran for `ran`,
/// ended, on which kernel, and how.
fn failure_header(exit_status: Option<i32>, signal: Option<i32>, ran: Duration) -> String {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let uname = uname();
    let kernel = String::from_utf8_lossy(uname.release().to_bytes());
    let ended = match (exit_status, signal) {
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "unknown".into(),
    };
    let ran = ran.as_secs_f64();
    format!("time: {time}\nkernel: {kernel}\nended: {ended}\nran: {ran:.3} s\n\n")
}

/// Kills what is left, syncs, unmounts the root and runs `cmd`: a restart is the
/// emergency restart with the watchdog armed, else `reboot(2)`. Exits with `code`
/// where neither is permitted.
fn end(code: i32, cmd: RebootCommand) -> ! {
    // First, so that what they wrote last is synced too.
    kill_the_rest();
    sync();
    hw::unmount_root();
    match (cmd, code) {
        (RebootCommand::Restart, 42) => warn!("supervisor: restart requested by system"),
        (RebootCommand::Restart, _) => warn!("supervisor: rebooting after a failure (code={code})"),
        _ => warn!("supervisor: powering off (code={code})"),
    }
    // Linux's restart can hang: on the A7Z it did until `boot.scr` started the ARISC,
    // through which it now resets the board. `reboot(2)` stops the watchdog first, in
    // the core's reboot notifier and in the driver's shutdown hook; the emergency
    // restart runs neither, so the timer resets the board if the restart hangs all the
    // same (docs/how-it-works.md, "Health and the watchdog"). Skipping the shutdown hooks
    // loses nothing relied on: the filesystems are synced and the root unmounted. The
    // timer is armed only now, since the sync has no bound.
    if cmd == RebootCommand::Restart {
        hw::watchdog::arm_for_restart();
        hw::emergency_restart();
    }
    let _ = reboot(cmd);
    exit(code)
}

/// Kills and reaps every process left, such as an app when the system process
/// died first: it could keep the root busy. The count logged is of those
/// reaped, which includes any already dead. Only as PID 1, where `kill(-1)`
/// spares the caller; off it, that kills every process of the user, which is why no
/// host test may reach this function, nor `end`. In a container, the supervisor is
/// PID 1 of its own pid namespace, and kills what is in it.
fn kill_the_rest() {
    if !getpid().is_init() {
        return;
    }
    // SAFETY: a system call with no pointers.
    unsafe { kill(-1, Signal::KILL.as_raw()) };
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut reaped = 0;
    while Instant::now() < deadline {
        match wait(WaitOptions::NOHANG) {
            Ok(Some(_)) => reaped += 1,
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            // No child left.
            Err(_) => break,
        }
    }
    if reaped > 0 {
        warn!("supervisor: reaped what was left: {reaped} process(es)");
    }
}

fn run_system() -> ! {
    let rt = match Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            error!("Building the runtime failed: {e}");
            exit(1);
        }
    };
    let code = match rt.block_on(system::run()) {
        Outcome::Stop => 0,
        // The supervisor restarts the machine on this code.
        Outcome::Reboot => 42,
        Outcome::Failure(_) => 1,
    };
    // Without waiting for the runtime: a blocking call still running, such as a
    // driver being loaded, must not hold up the power-off.
    exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_and_restart_requests_hold_whenever_they_come() {
        for (ran, trial) in [(Duration::ZERO, false), (SETTLED, false), (Duration::ZERO, true)] {
            assert_eq!(ending(Some(0), None, ran, false, trial), Some((0, RebootCommand::PowerOff)));
            assert_eq!(ending(Some(42), None, ran, false, trial), Some((42, RebootCommand::Restart)));
        }
    }

    #[test]
    fn a_failure_powers_off_before_the_system_settles_and_reboots_after() {
        let early = SETTLED - Duration::from_millis(1);
        assert_eq!(ending(Some(1), None, early, false, false), Some((1, RebootCommand::PowerOff)));
        assert_eq!(ending(None, Some(9), early, false, false), Some((137, RebootCommand::PowerOff)));
        assert_eq!(ending(Some(1), None, SETTLED, false, false), Some((1, RebootCommand::Restart)));
        assert_eq!(ending(None, Some(9), SETTLED, false, false), Some((137, RebootCommand::Restart)));
    }

    /// The next boot is the committed slot, without `qd.trial`: this cannot loop.
    #[test]
    fn a_failure_in_a_consumed_trial_reboots_at_once() {
        assert_eq!(ending(Some(1), None, Duration::ZERO, false, true), Some((1, RebootCommand::Restart)));
        assert_eq!(ending(None, Some(9), Duration::ZERO, false, true), Some((137, RebootCommand::Restart)));
    }

    /// The supervisor kills a system that does not stop when asked: that is the
    /// stop the user wanted, not a reason to start again.
    #[test]
    fn a_failure_while_stopping_powers_off() {
        for trial in [false, true] {
            assert_eq!(ending(None, Some(9), SETTLED, true, trial), Some((137, RebootCommand::PowerOff)));
            assert_eq!(ending(Some(1), None, SETTLED, true, trial), Some((1, RebootCommand::PowerOff)));
        }
    }

    #[test]
    fn nothing_while_the_system_runs() {
        assert_eq!(ending(None, None, SETTLED, false, false), None);
        assert_eq!(ending(None, None, Duration::ZERO, false, true), None);
    }
}
