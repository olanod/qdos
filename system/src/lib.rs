use std::{process::exit, thread, time::Duration};

use kameo::actor::Spawn;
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
use tokio::{runtime::Builder, signal::unix};
use tracing::{trace, warn};

use crate::system::{Cmd, System};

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
    rt.block_on(async {
        let bus = bus::Bus::new(256);

        // hw reports network interfaces to the network task; the task stops
        // once hw has stopped and dropped its sender.
        let (net_tx, net_rx) = tokio::sync::mpsc::channel(16);
        let net = tokio::spawn(network::run(net_rx, bus.clone()));

        // hw must start next — it mounts /dev, /proc, /sys, /run
        // and loads kernel modules (including GPU drivers).
        let devices = hw::start(bus.clone(), net_tx).await.unwrap_or_else(|e| {
            tracing::error!("Hardware init failed: {e}");
            exit(1)
        });
        let hw = tokio::spawn(async move {
            if let Err(e) = devices.run().await {
                tracing::error!("Device manager stopped: {e}");
            }
        });

        // The socket lives in /run, mounted by hw. Requests from clients: one is
        // enough, so the queue holds one.
        let (requests_tx, mut requests) = tokio::sync::mpsc::channel(1);
        let ipc = tokio::spawn({
            let bus = bus.clone();
            async move {
                let path = qdos_system_api::socket_path();
                if let Err(e) = ipc::run(path.as_ref(), bus, requests_tx).await {
                    tracing::error!("IPC stopped: {e}");
                }
            }
        });
        let sys = System::spawn(System::new(bus, hw, net, ipc));
        let _ = sys.tell(Cmd::Init).await;

        // Wait for SIGINT, SIGTERM or a client's request, then stop or reboot.
        let sys_ref = sys.clone();
        tokio::spawn(async move {
            let mut sigterm =
                unix::signal(unix::SignalKind::terminate()).expect("register SIGTERM");
            let cmd = tokio::select! {
                _ = tokio::signal::ctrl_c() => Cmd::Stop,
                _ = sigterm.recv() => Cmd::Stop,
                Some(request) = requests.recv() => match request {
                    ipc::Request::Shutdown => Cmd::Stop,
                    ipc::Request::Reboot => Cmd::Reboot,
                },
            };
            let _ = sys_ref.tell(cmd).await;
        });

        sys.wait_for_shutdown().await;
    });

    // If the System actor asked for a reboot, exit with a sentinel code
    // so the supervisor maps it to RebootCommand::Restart.
    if system::REBOOT_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
        exit(42);
    }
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
