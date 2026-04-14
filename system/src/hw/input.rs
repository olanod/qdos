//! Input subsystem: evdev devices → key events on the broker.
//!
//! Uses [`rusty_input`] for kernel access (no libudev/libinput/udevd) and
//! publishes translated [`qdos_system_api::input::KeyEvent`]s to `input/*`
//! topics. A small hardcoded keymap handles ASCII; xkb support comes later.

use std::collections::HashMap;
use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::{Envelope, input as api};

use crate::BrokerRef;
use rusty_input::{
    Device, DeviceId, KeyState as RawKeyState, UeventAction, UeventSocket, codes,
    enumerate_input_devices, trigger_input_coldplug,
};
use tokio::io::unix::AsyncFd;
use tokio::sync::Mutex;
use tokio::task::AbortHandle;
use tracing::{debug, info, warn};

pub mod keymap;

/// Manages all input devices and publishes events to the broker.
pub struct InputManager {
    broker: BrokerRef,
    /// Known devices keyed by raw evdev id. `Some(handle)` for devices
    /// we actively read from (keyboards today); `None` for devices we
    /// only announced (mice, touch, etc.). The presence of a key means
    /// "we've already handled this device, don't process it again".
    devices: Arc<Mutex<HashMap<DeviceId, Option<AbortHandle>>>>,
}

impl InputManager {
    pub fn new(broker: BrokerRef) -> Self {
        Self {
            broker,
            devices: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

/// Spawn the input manager actor.
pub fn input_manager(broker: BrokerRef) -> ActorRef<InputManager> {
    InputManager::spawn(InputManager::new(broker))
}

impl Actor for InputManager {
    type Args = Self;
    type Error = std::io::Error;

    async fn on_start(
        this: Self::Args,
        _actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        // Hotplug watcher FIRST, so we catch every `add` uevent that follows
        // — including the ones we're about to trigger via the coldplug walk.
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

        // Coldplug: re-emit `add` uevents for every device already registered
        // in `/sys/class/input/`. Required because built-in devices (e.g.
        // virtio_input keyboards in qemu) are probed during kernel module
        // load, long before this actor starts — the original add uevents
        // have already been broadcast to nobody. The re-emit makes the
        // kernel broadcast fresh ones that our watcher picks up.
        //
        // Retry across a short window because the modalias-based module
        // load (which brings in `evdev` from ESSENTIAL_MODULES) runs in
        // parallel with this on_start and may not have completed yet.
        let mgr_retry = InputManager {
            broker: this.broker.clone(),
            devices: Arc::clone(&this.devices),
        };
        tokio::spawn(async move {
            for attempt in 0..50 {
                let _ = trigger_input_coldplug();
                match enumerate_input_devices() {
                    Ok(ids) if !ids.is_empty() => {
                        info!("input: coldplug found {} device(s) on attempt {attempt}", ids.len());
                        for id in ids {
                            spawn_device_reader(&mgr_retry, id).await;
                        }
                        break;
                    }
                    Ok(_) => {}
                    Err(e) if attempt % 10 == 0 => {
                        // Log periodically to track progress.
                        let dev_input_exists = std::path::Path::new("/dev/input").exists();
                        let sys_count = std::fs::read_dir("/sys/class/input")
                            .map(|d| d.count()).unwrap_or(0);
                        info!("input: coldplug attempt {attempt}: {e}, /dev/input={dev_input_exists}, /sys/class/input={sys_count} entries");
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        });

        info!("input manager started");
        Ok(this)
    }
}

/// Open a `/dev/input/eventN` with short retries.
///
/// On systems where udev is running (e.g. dev hosts running the test suite),
/// there's a brief window after the device node appears during which
/// ownership/mode are still being set by udev rules — opening in that window
/// returns EACCES. In qdos production there's no udev, but devtmpfs can also
/// lag a few ms between the uevent and the node being mknod'd. Either way, a
/// tight retry loop with a small backoff is much more robust than a single
/// fixed sleep.
async fn open_with_retry(id: DeviceId) -> rusty_input::Result<Device> {
    const MAX_ATTEMPTS: usize = 20;
    const BACKOFF: std::time::Duration = std::time::Duration::from_millis(25);

    let mut last_err = rusty_input::Error::DeviceNotFound;
    for _ in 0..MAX_ATTEMPTS {
        match Device::open(id) {
            Ok(d) => return Ok(d),
            Err(e @ (rusty_input::Error::PermissionDenied | rusty_input::Error::DeviceNotFound)) => {
                last_err = e;
                tokio::time::sleep(BACKOFF).await;
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err)
}

/// Open a device, classify, and (if it's a keyboard for now) spawn a reader task.
async fn spawn_device_reader(mgr: &InputManager, id: DeviceId) {
    info!("input: spawn_device_reader called for {id}");
    // Dedup: coldplug + hotplug + enumeration can all race to deliver the
    // same device. Atomically check-and-insert a sentinel before opening so
    // concurrent callers observe it and bail.
    {
        let mut guard = mgr.devices.lock().await;
        if guard.contains_key(&id) {
            info!("input: {id} already known, skipping");
            return;
        }
        guard.insert(id, None);
    }

    let device = match open_with_retry(id).await {
        Ok(d) => d,
        Err(e) => {
            warn!("input: open {id} failed: {e}");
            // Roll back the sentinel so a later retry (via hotplug) can try again.
            mgr.devices.lock().await.remove(&id);
            return;
        }
    };

    let info = device.info().clone();
    info!("input: opened {id} = {:?} {:?}", info.kind, info.name);

    let api_kind = wire_kind(info.kind);
    let api_id = api::DeviceId(id.0);
    let api_info = api::DeviceInfo {
        id: api_id,
        name: info.name.clone(),
        kind: api_kind,
    };

    publish(&mgr.broker, "input/device_added", api::Event::DeviceAdded(api_info));

    // For now we only read from keyboards. Pointer/touch devices we still
    // announce so consumers can see them, but we don't drain events yet.
    if !matches!(info.kind, rusty_input::DeviceKind::Keyboard) {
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

    // Upgrade the sentinel to the real abort handle.
    mgr.devices.lock().await.insert(id, Some(handle.abort_handle()));
}

async fn read_keyboard_loop(
    device: Device,
    api_id: api::DeviceId,
    broker: BrokerRef,
) -> std::io::Result<()> {
    info!("input: keyboard reader started for device {:?}", api_id);
    let async_fd = AsyncFd::with_interest(device, tokio::io::Interest::READABLE)?;
    info!("input: AsyncFd registered for {:?}", api_id);

    let mut mods = api::Modifiers::default();
    let mut buf = [rusty_input::InputEvent::default(); 32];

    loop {
        let mut guard = async_fd.readable().await?;
        match async_fd.get_ref().read_pending(&mut buf) {
            Ok(n) => {
                for ev in &buf[..n] {
                    if ev.kind != codes::EV_KEY {
                        continue;
                    }
                    let Some(state) = RawKeyState::from_value(ev.value) else {
                        // Skip unknown state values the kernel shouldn't emit.
                        continue;
                    };
                    update_modifier(&mut mods, ev.code, state);
                    let text = keymap::translate(ev.code, mods);
                    if matches!(state, RawKeyState::Pressed) {
                        info!("input: key code={} text={:?}", ev.code, text);
                    }
                    let api_state = wire_state(state);
                    let key = api::KeyEvent {
                        device: api_id,
                        code: ev.code,
                        text,
                        mods,
                        state: api_state,
                    };
                    publish(&broker, "input/key", api::Event::Key(key));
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
    let async_fd = AsyncFd::with_interest(sock, tokio::io::Interest::READABLE)?;
    loop {
        let mut guard = async_fd.readable().await?;
        loop {
            match async_fd.get_ref().recv() {
                Ok(Some(evt)) => {
                    let Some(id) = rusty_input::input_device_id(&evt) else { continue };
                    match evt.action {
                        UeventAction::Add => {
                            spawn_device_reader(&mgr, id).await;
                        }
                        UeventAction::Remove => {
                            // Device entries are Option<AbortHandle>; None
                            // means we knew about it but weren't actively
                            // reading (non-keyboard).
                            if let Some(Some(h)) = mgr.devices.lock().await.remove(&id) {
                                h.abort();
                            }
                            publish(
                                &mgr.broker,
                                "input/device_removed",
                                api::Event::DeviceRemoved(api::DeviceId(id.0)),
                            );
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

fn publish(broker: &BrokerRef, topic: &str, event: api::Event) {
    let _ = broker
        .tell(qdos_broker::Publish { topic: topic.into(), message: Envelope::new(topic, api::Msg::Event(event)) })
        .try_send();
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
