use std::{process::exit, thread, time::Duration};

use kameo::actor::Spawn;
use rustix::{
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

// Audio capture gated behind a dedicated feature — requires working
// ALSA hardware (not available in qemu dev builds).
// #[cfg(feature = "audio-capture")]
// mod audio_capture;
#[cfg(feature = "distro")]
pub mod installer;
pub mod aipe;
pub mod container;
pub mod surface;
#[cfg(not(feature = "distro"))]
#[path = "hw/container.rs"]
pub mod hw;
#[cfg(feature = "distro")]
pub mod hw;
pub mod logs;
#[cfg(feature = "eyra")]
mod libc_shim;
mod ipc;
mod machine_adapter;
mod network;
#[cfg(feature = "p2p")]
mod p2p;
#[cfg(not(feature = "p2p"))]
mod p2p {
    use qdos_system_api::msg::H3Cell;
    /// Stub for space module compatibility when p2p is disabled.
    pub enum SwarmCmd {
        Subscribe(H3Cell),
        Unsubscribe(H3Cell),
        Publish { cell: H3Cell, data: Vec<u8> },
    }
}
mod sandbox;
mod space;
mod system;
#[cfg(feature = "vos")]
pub mod vos;

/// Broker actor ref used throughout the system.
pub type BrokerRef = kameo::prelude::ActorRef<qdos_broker::Broker<qdos_system_api::Envelope>>;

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
    let _ = reboot(RebootCommand::Halt);
}

#[cfg(feature = "distro")]
async fn wait_for_drm() {
    use tokio::fs;
    for _ in 0..100 {
        if let Ok(mut entries) = fs::read_dir("/dev/dri").await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                if let Some(name) = entry.file_name().to_str() {
                    if name.starts_with("card") {
                        return;
                    }
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tracing::warn!("No DRM device found after 5s, launching UI anyway");
}

#[cfg(feature = "distro")]
fn launch_ui() {
    use tracing::info;
    match std::process::Command::new("/bin/qdos-ui-system")
        .env_clear()
        .env("HOME", "/run/qdos")
        .env("XDG_RUNTIME_DIR", "/run/qdos")
        .env("XDG_CACHE_HOME", "/run/qdos/cache")
        .env("MESA_SHADER_CACHE_DIR", "/run/qdos/cache")
        .env("PATH", "/bin:/sbin")
        .spawn()
    {
        Ok(mut child) => {
            info!("Launched qdos-ui-system (pid {})", child.id());
            std::thread::spawn(move || {
                if let Ok(status) = child.wait() {
                    if !status.success() {
                        tracing::warn!("qdos-ui-system exited: {status}");
                    }
                }
            });
        }
        Err(e) => tracing::warn!("Failed to launch qdos-ui-system: {e}"),
    }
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
        let broker = qdos_broker::Broker::spawn(qdos_broker::Broker::new());
        let broker_table = space::BrokerTable::new();

        // hw must start first — it mounts /dev, /proc, /sys, /run, /data
        // and loads kernel modules (including GPU drivers).
        let hw = hw::device_manager(broker.clone()).await;
        if tokio::time::timeout(
            std::time::Duration::from_secs(30),
            hw.wait_for_startup(),
        )
        .await
        .is_err()
        {
            tracing::warn!("Hardware init timed out after 30s — continuing with partial boot");
        }

        // /data is now mounted — attach the persistent log store and drain
        // the early-boot ring buffer into it.



        // P2P needs /proc and network interfaces, so it must start after HW.
        #[cfg(feature = "p2p")]
        let swarm_tx = {
            let (tx, rx) = p2p::spawn_swarm().await;
            p2p::drain_swarm_events(rx, broker.clone(), broker_table.clone());
            Some(tx)
        };
        #[cfg(not(feature = "p2p"))]
        let swarm_tx: Option<tokio::sync::mpsc::UnboundedSender<p2p::SwarmCmd>> = None;

        // Wait for a DRM device to appear (GPU module loaded), then launch UI.
        // Only on real hardware — containers have no GPU or system UI.
        #[cfg(feature = "distro")]
        tokio::spawn(async {
            wait_for_drm().await;
            launch_ui();
        });

        // These actors need /run and /data to be mounted
        #[cfg(feature = "distro")]
        let _audio = hw::audio::audio_manager(broker.clone());
        // Audio capture: mic → ring buffer, activated on card detection.
        // Disabled until ALSA trait bounds are resolved for the container build.
        // #[cfg(feature = "audio-capture")]
        // let _audio_capture = audio_capture::AudioCapture::spawn(
        //     audio_capture::AudioCapture::new(broker.clone()),
        // );
        // Input devices: read /dev/input/event* directly, publish to input/*.
        // Only meaningful on real hardware where /dev/input exists.
        #[cfg(feature = "distro")]
        let _input = hw::input::input_manager(broker.clone());

        let net = network::network_manager(broker.clone());

        let containers = container::container_manager(broker.clone());
        // Spawn the surface manager before IpcBridge so each ClientProxy
        // can hold its ActorRef and route surface/request directly to it
        // (bypassing the broker for fd-bearing responses).
        let surfaces = surface::SurfaceManager::spawn(surface::SurfaceManager::new(broker.clone()));
        let ipc = ipc::IpcBridge::spawn((broker.clone(), broker_table.clone(), surfaces.clone()));

        let spaces = space::space_manager(broker.clone(), containers.clone(), swarm_tx.clone(), broker_table.clone());
        let _machine_adapter = machine_adapter::MachineAdapter::spawn(
            machine_adapter::MachineAdapter::new(broker.clone(), broker_table.clone()),
        );
        #[cfg(feature = "p2p")]
        let _p2p_handler = p2p::handler::P2pHandler::spawn(p2p::handler::P2pHandler::new(
            broker.clone(),
            swarm_tx.unwrap(),
            broker_table,
        ));
        #[cfg(feature = "distro")]
        let _installer = installer::Installer::spawn(installer::Installer::new(broker.clone()));
        let _surfaces = surfaces;
        let sys = System::spawn(System::new(broker, hw, net, containers, ipc, spaces));
        let _ = sys.tell(Cmd::Init).await;

        // Wait for SIGINT or SIGTERM, then initiate orderly shutdown.
        let sys_ref = sys.clone();
        tokio::spawn(async move {
            let mut sigterm =
                unix::signal(unix::SignalKind::terminate()).expect("register SIGTERM");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = sigterm.recv() => {},
            }
            let _ = sys_ref.tell(Cmd::Stop).await;
        });

        sys.wait_for_shutdown().await;
    });

    // If the System actor asked for a reboot, exit with a sentinel code
    // so the supervisor maps it to RebootCommand::Restart.
    if system::REBOOT_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
        exit(42);
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::sync::Arc;
    use kameo::prelude::*;
    use qdos_system_api::Envelope;

    /// Test actor that forwards received envelopes to an unbounded channel.
    #[derive(Actor)]
    pub struct Sink(pub tokio::sync::mpsc::UnboundedSender<Envelope>);

    impl Message<Arc<Envelope>> for Sink {
        type Reply = ();
        async fn handle(&mut self, msg: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
            let _ = self.0.send(Arc::unwrap_or_clone(msg));
        }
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
