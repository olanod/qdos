use std::{io, process::exit, thread, time::Duration};

use rustix::{
    fs::sync,
    process::{Signal, WaitOptions, kill_process, wait},
    system::{RebootCommand, reboot},
    thread::Pid,
};
use signal_hook::{
    consts::{SIGCHLD, SIGINT, SIGTERM},
    iterator::Signals,
};
use tokio::runtime::Builder;
use tracing::{error, info, trace, warn};

use crate::system::Outcome;

#[cfg(not(feature = "distro"))]
#[path = "hw/container.rs"]
pub mod hw;
#[cfg(feature = "distro")]
pub mod hw;
pub mod bus;
pub mod logs;
mod ipc;
mod network;
mod system;

unsafe extern "C" {
    fn fork() -> i32;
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
    // SAFETY: see https://github.com/bytecodealliance/rustix/blob/v1.1.3/src/runtime.rs#L335
    let pid = unsafe { fork() };
    if pid == -1 {
        error!("supervisor: fork failed: {}", io::Error::last_os_error());
        end(1, RebootCommand::PowerOff);
    }
    let Some(sys_pid) = Pid::from_raw(pid) else {
        run_system(); // child (pid == 0)
    };
    supervise(sys_pid, signals)
}

/// PID1 supervisor: reap the children, relay signals with escalation, and end
/// the machine when the system process ends.
fn supervise(sys_pid: Pid, mut signals: Signals) -> ! {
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
                        if let Some((code, cmd)) = ending(exit_status, signal) {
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
                        const GRACE: Duration = Duration::from_secs(1);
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

/// The supervisor's exit code and what becomes of the machine, for a system
/// process that exited with `exit_status` or was killed by `signal`: exit code 42
/// restarts it, anything else powers it off. Nothing if it has not ended.
fn ending(exit_status: Option<i32>, signal: Option<i32>) -> Option<(i32, RebootCommand)> {
    let code = exit_status.or(signal.map(|s| 128 + s))?;
    let cmd = if code == 42 { RebootCommand::Restart } else { RebootCommand::PowerOff };
    Some((code, cmd))
}

/// Syncs, unmounts the root and runs `cmd`; exits with `code` where that is not
/// permitted.
fn end(code: i32, cmd: RebootCommand) -> ! {
    sync();
    hw::unmount_root();
    if cmd == RebootCommand::Restart {
        warn!("supervisor: restart requested by system");
    } else {
        warn!("supervisor: powering off (code={code})");
    }
    let _ = reboot(cmd);
    exit(code)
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
    fn exit_code_42_restarts_anything_else_powers_off() {
        assert_eq!(ending(Some(42), None), Some((42, RebootCommand::Restart)));
        assert_eq!(ending(Some(0), None), Some((0, RebootCommand::PowerOff)));
        assert_eq!(ending(Some(1), None), Some((1, RebootCommand::PowerOff)));
        assert_eq!(ending(None, Some(9)), Some((137, RebootCommand::PowerOff)));
        assert_eq!(ending(None, None), None);
    }
}
