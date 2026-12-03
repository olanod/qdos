use std::future::Future;
use std::io;
use std::time::Duration;

use qdos_system_api::{Request, system as sys_msg};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tracing::{error, info, warn};

use crate::bus::Bus;
use crate::{hw, network, user_process::{self, User}};

/// How the system ended.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stop,
    Reboot,
    /// Startup failed, or the named service ended before a stop was asked for.
    Failure(&'static str),
}

/// The services that run until the system stops.
struct Services {
    devices: JoinHandle<io::Result<()>>,
    network: JoinHandle<()>,
    /// Not a service: its end is not the system's.
    user: Option<User>,
}

/// Starts the services, announces the system ready and runs until a signal, a
/// request of the user process or a service ending on its own, then stops them
/// in order.
pub async fn run() -> Outcome {
    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(sigterm) => sigterm,
        Err(e) => {
            error!("Registering SIGTERM failed: {e}");
            return Outcome::Failure("SIGTERM registration");
        }
    };
    let bus = Bus::new(256);
    // The device task reports network interfaces to the network task, which
    // stops once the devices are dropped.
    let (net_tx, net_rx) = mpsc::channel(16);
    let network = tokio::spawn(network::run(net_rx, bus.clone()));
    // Mounts /dev, /proc, /sys and /run, and loads the drivers needed first.
    let devices = match hw::start(bus.clone(), net_tx).await {
        Ok(devices) => devices,
        Err(e) => {
            error!("Hardware init failed: {e}");
            return Outcome::Failure("hardware init");
        }
    };
    let devices = tokio::spawn(devices.run());
    // Requests of the user process: one is enough, so the queue holds one.
    let (requests_tx, mut requests) = mpsc::channel(1);
    let user = user_process::start(bus.clone(), requests_tx);
    ready(&bus);

    let stop_signal = async {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    };
    let services = Services { devices, network, user };
    wait_and_stop(services, &bus, &mut requests, stop_signal).await
}

fn ready(bus: &Bus) {
    bus.lock().retain("system/ready", sys_msg::Event::Ready);
    info!("System ready");

    // Container builds: /qdos is already a writable bind mount or tmpfs from
    // the host.
    #[cfg(not(feature = "distro-linux"))]
    {
        use qdos_system_api::storage;
        let root = storage::MountInfo {
            part: storage::PartInfo { name: "host".into(), dev_path: "/qdos".into(), size_bytes: 0 },
            label: "qdos".into(),
            fs_uuid: String::new(),
            mount_point: "/qdos".into(),
        };
        bus.lock().retain("storage/root", storage::Event::Root(root));
        info!("system: container mode, /qdos is the persistent root");
    }
}

async fn wait_and_stop(
    mut services: Services,
    bus: &Bus,
    requests: &mut mpsc::Receiver<Request>,
    stop_signal: impl Future<Output = ()>,
) -> Outcome {
    let outcome = tokio::select! {
        // In this order: the device task takes the network task's inbox with it,
        // and the one to report is the cause.
        biased;
        () = stop_signal => Outcome::Stop,
        Some(request) = requests.recv() => match request {
            Request::Shutdown => Outcome::Stop,
            Request::Reboot => Outcome::Reboot,
        },
        ended = &mut services.devices => failed("device task", ended),
        ended = &mut services.network => failed("network task", ended.map(Ok)),
    };

    info!("System shutting down");
    stopping(bus);
    // Every wait is bounded, and together they end before the supervisor kills
    // this process: 2 s after ctrl-alt-del, 1 s after a SIGTERM to PID 1. The user
    // process gets GRACE twice and KILLED (200 + 200 + 100 ms), the device task
    // 300 ms and the network task 100 ms: 900 ms at most.
    if let Some(user) = services.user {
        user.stop().await;
    }
    services.devices.abort();
    stopped("device task", &mut services.devices, Duration::from_millis(300)).await;
    // Dropping the devices closed the network task's inbox.
    stopped("network task", &mut services.network, Duration::from_millis(100)).await;
    outcome
}

/// The system is not ready any more but stopping: an event, and the state, so
/// that the user process learns it even after it lagged.
pub(crate) fn stopping(bus: &Bus) {
    let mut bus = bus.lock();
    bus.forget("system/ready", sys_msg::Event::Stopping);
    bus.update("system/stopping", sys_msg::Event::Stopping);
}

fn failed(service: &'static str, ended: Result<io::Result<()>, tokio::task::JoinError>) -> Outcome {
    match ended {
        Ok(Ok(())) => error!("{service} ended"),
        Ok(Err(e)) => error!("{service} failed: {e}"),
        Err(e) => error!("{service} failed: {e}"),
    }
    Outcome::Failure(service)
}

/// Waits up to `limit` for `task` to end, and warns when it does not. A task that
/// has ended is not polled again: its result may already be taken, and a second
/// poll panics.
async fn stopped<T>(name: &str, task: &mut JoinHandle<T>, limit: Duration) {
    if !task.is_finished() && timeout(limit, task).await.is_err() {
        warn!("{name} did not stop");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qdos_system_api::Event;
    use std::future::pending;
    use tokio::sync::{broadcast, oneshot};

    /// Services that run until aborted, except those replaced by the caller. The
    /// clock is paused in these tests, so waiting for them takes no time.
    fn running() -> Services {
        Services {
            devices: tokio::spawn(pending()),
            network: tokio::spawn(pending()),
            user: None,
        }
    }

    async fn outcome(services: Services, request: Option<Request>) -> Outcome {
        let (tx, mut rx) = mpsc::channel(1);
        if let Some(request) = request {
            tx.try_send(request).unwrap();
        }
        wait_and_stop(services, &Bus::new(16), &mut rx, pending()).await
    }

    /// The device task takes the network task with it: both have ended by the
    /// time anyone looks, and the cause is the one named.
    #[tokio::test(start_paused = true)]
    async fn a_service_error_is_a_failure_naming_it() {
        let devices = tokio::spawn(async { Err(io::Error::other("uevent socket closed")) });
        let network = tokio::spawn(async {});
        while !(devices.is_finished() && network.is_finished()) {
            tokio::task::yield_now().await;
        }
        let services = Services { devices, network, ..running() };
        assert_eq!(outcome(services, None).await, Outcome::Failure("device task"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_ending_on_its_own_is_a_failure() {
        let services = Services { devices: tokio::spawn(async { Ok(()) }), ..running() };
        assert_eq!(outcome(services, None).await, Outcome::Failure("device task"));
        let services = Services { network: tokio::spawn(async {}), ..running() };
        assert_eq!(outcome(services, None).await, Outcome::Failure("network task"));
    }

    #[tokio::test(start_paused = true)]
    async fn requests_stop_or_reboot() {
        assert_eq!(outcome(running(), Some(Request::Reboot)).await, Outcome::Reboot);
        assert_eq!(outcome(running(), Some(Request::Shutdown)).await, Outcome::Stop);
        let (_tx, mut rx) = mpsc::channel(1);
        let signal = async {};
        assert_eq!(wait_and_stop(running(), &Bus::new(16), &mut rx, signal).await, Outcome::Stop);
    }

    /// Tells, when the device task is aborted, whether `Stopping` was published
    /// before.
    struct Devices(broadcast::Receiver<crate::bus::Sent>, Option<oneshot::Sender<bool>>);

    impl Drop for Devices {
        fn drop(&mut self) {
            let stopping = std::iter::from_fn(|| self.0.try_recv().ok())
                .any(|(_, event)| matches!(event, Event::System(sys_msg::Event::Stopping)));
            let _ = self.1.take().unwrap().send(stopping);
        }
    }

    /// Asked for, or after a service ended on its own: either way the stop is
    /// announced before the devices go.
    #[tokio::test(start_paused = true)]
    async fn a_stop_announces_stopping_before_aborting_the_devices() {
        for network_ends in [false, true] {
            let bus = Bus::new(16);
            let (tx, stopping_first) = oneshot::channel();
            let devices = Devices(bus.subscribe(), Some(tx));
            let devices = tokio::spawn(async move {
                let _devices = devices;
                pending().await
            });
            let (requests, mut rx) = mpsc::channel(1);
            let (network, expected) = if network_ends {
                (tokio::spawn(async {}), Outcome::Failure("network task"))
            } else {
                requests.try_send(Request::Shutdown).unwrap();
                (tokio::spawn(pending()), Outcome::Stop)
            };
            let services = Services { devices, network, user: None };

            assert_eq!(wait_and_stop(services, &bus, &mut rx, pending()).await, expected);
            assert!(stopping_first.await.unwrap(), "devices aborted before stopping was published");
            assert!(matches!(bus.lock().snapshot().1[..], [Event::System(sys_msg::Event::Stopping)]));
        }
    }
}
