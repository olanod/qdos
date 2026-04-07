//! Input subsystem: evdev devices → key events on the broker.
//!
//! Uses [`rusty_input`] for kernel access (no libudev/libinput/udevd) and
//! publishes translated [`qdos_system_api::input::KeyEvent`]s to `input/*`
//! topics. A small hardcoded keymap handles ASCII; xkb support comes later.

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::sync::Arc;

use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, input as api};
use rusty_input::{
    Device, DeviceId, KeyState as RawKeyState, UeventAction, UeventSocket, codes,
    enumerate_input_devices,
};
use tokio::io::unix::AsyncFd;
use tokio::sync::Mutex;
use tokio::task::AbortHandle;
use tracing::{debug, info, warn};

pub mod keymap;

/// Manages all input devices and publishes events to the broker.
pub struct InputManager {
    broker: ActorRef<Broker<Envelope>>,
    /// Per-device reader task handles, keyed by raw evdev id.
    devices: Arc<Mutex<HashMap<DeviceId, AbortHandle>>>,
}

impl InputManager {
    pub fn new(broker: ActorRef<Broker<Envelope>>) -> Self {
        Self {
            broker,
            devices: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

/// Spawn the input manager actor.
pub fn input_manager(broker: ActorRef<Broker<Envelope>>) -> ActorRef<InputManager> {
    InputManager::spawn(InputManager::new(broker))
}

impl Actor for InputManager {
    type Args = Self;
    type Error = std::io::Error;

    async fn on_start(
        this: Self::Args,
        _actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        // Enumerate currently-present devices and start reader tasks.
        match enumerate_input_devices() {
            Ok(ids) => {
                debug!("input: found {} pre-existing device(s)", ids.len());
                for id in ids {
                    spawn_device_reader(&this, id).await;
                }
            }
            Err(e) => warn!("input: enumerate failed: {e}"),
        }

        // Hotplug watcher.
        match UeventSocket::open() {
            Ok(sock) => {
                let this_clone = InputManager {
                    broker: this.broker.clone(),
                    devices: Arc::clone(&this.devices),
                };
                tokio::spawn(async move {
                    if let Err(e) = run_uevent_loop(sock, this_clone).await {
                        warn!("input: uevent loop exited: {e}");
                    }
                });
            }
            Err(e) => warn!("input: uevent socket open failed: {e}"),
        }

        info!("input manager started");
        Ok(this)
    }
}

/// Open a device, classify, and (if it's a keyboard for now) spawn a reader task.
async fn spawn_device_reader(mgr: &InputManager, id: DeviceId) {
    let device = match Device::open(id) {
        Ok(d) => d,
        Err(e) => {
            debug!("input: open {id}: {e}");
            return;
        }
    };

    let info = device.info().clone();
    let api_kind = wire_kind(info.kind);
    let api_id = api::DeviceId(id.0);
    let api_info = api::DeviceInfo {
        id: api_id,
        name: info.name.clone(),
        kind: api_kind,
    };

    publish(&mgr.broker, "input/device_added", api::Event::DeviceAdded(api_info)).await;

    // For now we only read from keyboards. Pointer/touch devices we still
    // announce so consumers can see them, but we don't drain events yet.
    if !matches!(info.kind, rusty_input::DeviceKind::Keyboard) {
        debug!("input: {} ({:?}) — discovered, no reader yet", info.name, info.kind);
        return;
    }

    let broker = mgr.broker.clone();
    let devices = Arc::clone(&mgr.devices);
    let handle = tokio::spawn(async move {
        if let Err(e) = read_keyboard_loop(device, api_id, broker).await {
            debug!("input: keyboard reader for {id} exited: {e}");
        }
        // Clean up our entry on exit.
        devices.lock().await.remove(&id);
    });

    mgr.devices.lock().await.insert(id, handle.abort_handle());
}

async fn read_keyboard_loop(
    device: Device,
    api_id: api::DeviceId,
    broker: ActorRef<Broker<Envelope>>,
) -> std::io::Result<()> {
    // SAFETY: AsyncFd takes ownership semantics for readiness; we need to
    // hand it a RawFd that lives as long as `device`. Use the device fd directly.
    let fd = device.fd().as_raw_fd();
    // Wrap in AsyncFd via a borrowed fd shim.
    let async_fd = AsyncFd::with_interest(
        BorrowedRawFd(fd),
        tokio::io::Interest::READABLE,
    )?;

    let mut mods = api::Modifiers::default();
    let mut buf = [rusty_input::InputEvent::default(); 32];

    loop {
        let mut guard = async_fd.readable().await?;
        match device.read_pending(&mut buf) {
            Ok(n) => {
                for ev in &buf[..n] {
                    if ev.kind != codes::EV_KEY {
                        continue;
                    }
                    let state = RawKeyState::from_value(ev.value);
                    update_modifier(&mut mods, ev.code, state);
                    let text = keymap::translate(ev.code, mods);
                    let api_state = wire_state(state);
                    let key = api::KeyEvent {
                        device: api_id,
                        code: ev.code,
                        text,
                        mods,
                        state: api_state,
                    };
                    publish(&broker, "input/key", api::Event::Key(key)).await;
                }
                guard.clear_ready();
            }
            Err(rusty_input::Error::WouldBlock) => {
                guard.clear_ready();
            }
            Err(rusty_input::Error::Disconnected) => return Ok(()),
            Err(e) => {
                warn!("input: read failed: {e}");
                return Err(std::io::Error::other(e.to_string()));
            }
        }
    }
}

async fn run_uevent_loop(sock: UeventSocket, mgr: InputManager) -> std::io::Result<()> {
    let async_fd = AsyncFd::with_interest(
        BorrowedRawFd(sock.fd().as_raw_fd()),
        tokio::io::Interest::READABLE,
    )?;
    loop {
        let mut guard = async_fd.readable().await?;
        loop {
            match sock.recv() {
                Ok(Some(evt)) => {
                    let Some(id) = evt.input_event_id() else { continue };
                    match evt.action {
                        UeventAction::Add => {
                            // Tiny delay so /dev/input/eventN exists by the time we open it.
                            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            spawn_device_reader(&mgr, id).await;
                        }
                        UeventAction::Remove => {
                            if let Some(h) = mgr.devices.lock().await.remove(&id) {
                                h.abort();
                            }
                            publish(
                                &mgr.broker,
                                "input/device_removed",
                                api::Event::DeviceRemoved(api::DeviceId(id.0)),
                            )
                            .await;
                        }
                        _ => {}
                    }
                }
                Ok(None) => break,
                Err(rusty_input::Error::WouldBlock) => break,
                Err(e) => {
                    warn!("input: uevent recv: {e}");
                    return Err(std::io::Error::other(e.to_string()));
                }
            }
        }
        guard.clear_ready();
    }
}

async fn publish(broker: &ActorRef<Broker<Envelope>>, topic: &str, event: api::Event) {
    let _ = broker
        .tell(Publish {
            topic: topic.into(),
            message: Envelope::new(topic, api::Msg::Event(event)),
        })
        .await
        .inspect_err(|e| warn!("broker publish input: {e}"));
}

fn wire_kind(k: rusty_input::DeviceKind) -> api::DeviceKind {
    use rusty_input::DeviceKind as K;
    match k {
        K::Keyboard => api::DeviceKind::Keyboard,
        K::Mouse => api::DeviceKind::Mouse,
        K::Touchpad => api::DeviceKind::Touchpad,
        K::Touchscreen => api::DeviceKind::Touchscreen,
        K::Gamepad => api::DeviceKind::Gamepad,
        K::Buttons => api::DeviceKind::Buttons,
        K::Other => api::DeviceKind::Other,
    }
}

fn wire_state(s: RawKeyState) -> api::KeyState {
    match s {
        RawKeyState::Released => api::KeyState::Released,
        RawKeyState::Pressed => api::KeyState::Pressed,
        RawKeyState::Repeat => api::KeyState::Repeat,
    }
}

fn update_modifier(mods: &mut api::Modifiers, code: u16, state: RawKeyState) {
    let bit = match code {
        codes::KEY_LEFTSHIFT | codes::KEY_RIGHTSHIFT => api::MOD_SHIFT,
        codes::KEY_LEFTCTRL | codes::KEY_RIGHTCTRL => api::MOD_CTRL,
        codes::KEY_LEFTALT | codes::KEY_RIGHTALT => api::MOD_ALT,
        codes::KEY_LEFTMETA | codes::KEY_RIGHTMETA => api::MOD_META,
        _ => return,
    };
    match state {
        RawKeyState::Released => *mods &= !bit,
        RawKeyState::Pressed => *mods |= bit,
        RawKeyState::Repeat => {}
    }
}

/// `BorrowedFd` doesn't impl `AsRawFd` for `tokio::io::unix::AsyncFd`'s
/// trait bound (`AsRawFd + 'static`), so wrap a raw fd in a tiny shim.
/// This is safe because the device that owns the fd outlives the AsyncFd.
struct BorrowedRawFd(std::os::fd::RawFd);

impl AsRawFd for BorrowedRawFd {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.0
    }
}
