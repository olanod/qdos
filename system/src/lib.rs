use std::{process::exit, thread, time::Duration};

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
use tracing::{trace, warn};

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
pub fn boot() {
    trace!("Booting qdos");
    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map(|l| l.to_string()).unwrap_or_default();
        let payload = info
            .payload()
            .downcast_ref::<&'static str>()
            .unwrap_or(&"🙈");
        tracing::error!("PANIC!!\n{payload}\n└─ at {location}");
    }));

    let signals = Signals::new([SIGINT, SIGTERM, SIGCHLD]).expect("install signal handle");
    // SAFETY: see https://github.com/bytecodealliance/rustix/blob/v1.1.3/src/runtime.rs#L335
    let pid = unsafe { fork() };
    if pid == -1 {
        warn!("fork() failed, running without supervisor");
        return run_system();
    }
    let Some(sys_pid) = Pid::from_raw(pid) else {
        return run_system(); // child (pid == 0)
    };

    supervise(sys_pid, signals);
}

/// PID1 supervisor: reap the system child, relay signals with escalation.
fn supervise(sys_pid: Pid, mut signals: Signals) {
    // Have the kernel send ctrl-alt-del to us as SIGINT instead of rebooting.
    // Not permitted in a container or as an unprivileged user.
    let _ = reboot(RebootCommand::CadOff);
    let mut shutdown_started = false;
    for signal in signals.forever() {
        match Signal::from_named_raw(signal) {
            Some(Signal::CHILD) => {
                let Ok(Some((pid, status))) = wait(WaitOptions::UNTRACED) else {
                    warn!("Failed to wait child process");
                    break;
                };
                tracing::info!("supervisor: reaped child {pid} (sys_pid={sys_pid}) status={status:?}");
                if pid == sys_pid {
                    let exit_code = status
                        .exit_status()
                        .inspect(|c| tracing::warn!("supervisor: system stopped with exit code {c}"))
                        .or_else(|| {
                            status
                                .terminating_signal()
                                .inspect(|s| tracing::warn!("supervisor: system stopped by signal {s}"))
                                .map(|s| 128 + s)
                        })
                        .unwrap_or(0);
                    let cmd = if status.exit_status() == Some(42) {
                        tracing::warn!("supervisor: restart requested by system");
                        RebootCommand::Restart
                    } else {
                        tracing::warn!("supervisor: powering off (code={exit_code})");
                        RebootCommand::PowerOff
                    };
                    sync();
                    let _ = reboot(cmd);
                    exit(exit_code);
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
    trace!("bye!");
    sync();
    let _ = reboot(RebootCommand::Halt);
}

fn run_system() {
    // Install a panic hook so tokio task panics are visible in the serial
    // console instead of being swallowed silently.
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
        tracing::error!("PANIC at {location}: {payload}");
    }));

    let rt = Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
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

#[cfg(feature = "distro-linux")]
mod kernel {
    use tokio::{fs, sync::OnceCell};

    static RELEASE: OnceCell<String> = OnceCell::const_new();
    pub async fn release() -> &'static str {
        RELEASE
            .get_or_init(async || match read_release().await {
                Ok(rel) => rel,
                Err(e) => {
                    tracing::warn!("Failed to read kernel release: {e}");
                    // Fall back to uname — always available after /proc is mounted.
                    rustix::system::uname()
                        .release()
                        .to_str()
                        .unwrap_or("unknown")
                        .to_owned()
                }
            })
            .await
            .as_str()
    }

    async fn read_release() -> std::io::Result<String> {
        let entry = fs::read_dir("/usr/share/kernel")
            .await?
            .next_entry()
            .await?
            .ok_or_else(|| std::io::Error::other("/usr/share/kernel is empty"))?;
        fs::read_to_string(entry.path().join("kernel.release"))
            .await
            .map(|s| s.trim().into())
    }
}
