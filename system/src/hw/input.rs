//! Input subsystem: evdev devices → key events on the broker.
//!
//! Uses [`rusty_input`] for kernel access (no libudev/libinput/udevd) and
//! publishes translated [`qdos_system_api::input::KeyEvent`]s to `input/*`
//! topics. A small hardcoded keymap handles ASCII; xkb support comes later.

use std::collections::HashMap;

use qdos_system_api::{Envelope, input as api};

use crate::BrokerRef;
use rusty_input::{Device, DeviceId, DeviceKind, KeyState as RawKeyState, codes};
use tokio::io::unix::AsyncFd;
use tokio::task::{AbortHandle, JoinSet};
use tracing::{debug, info, warn};

pub mod keymap;

/// The input devices, and a reader for each keyboard. Dropping it stops the readers.
pub struct Inputs {
    broker: BrokerRef,
    /// Known devices, with the reader of each keyboard.
    devices: HashMap<DeviceId, Option<AbortHandle>>,
    readers: JoinSet<()>,
}

impl Inputs {
    pub fn new(broker: BrokerRef) -> Self {
        Inputs { broker, devices: HashMap::new(), readers: JoinSet::new() }
    }

    /// Opens a new device, publishes `input/device_added` and starts reading it if it
    /// is a keyboard. A device that fails to open stays unknown.
    pub fn add(&mut self, id: DeviceId) -> rusty_input::Result<()> {
        while self.readers.try_join_next().is_some() {}
        // A keyboard whose reader ended is gone, even if its remove uevent was
        // lost: the number may now belong to another device.
        if self.devices.get(&id).is_some_and(|r| r.as_ref().is_none_or(|r| !r.is_finished())) {
            return Ok(());
        }
        let device = Device::open(id).inspect_err(|e| warn!("Input {id} failed to open: {e}"))?;
        let info = device.info().clone();
        info!("Input {id} ready: {} {:?}", format!("{:?}", info.kind).to_lowercase(), info.name);
        let api_id = api::DeviceId(id.0);
        let api_info = api::DeviceInfo { id: api_id, name: info.name, kind: wire_kind(info.kind) };
        publish(&self.broker, "input/device_added", api::Event::DeviceAdded(api_info));
        // Only keyboards are read today; other devices are announced.
        let reader = (info.kind == DeviceKind::Keyboard).then(|| {
            let broker = self.broker.clone();
            self.readers.spawn(async move {
                if let Err(e) = read_keyboard_loop(device, api_id, broker).await {
                    debug!("Input {id} reader ended: {e}");
                }
            })
        });
        self.devices.insert(id, reader);
        Ok(())
    }

    /// Stops reading a known device and publishes `input/device_removed`.
    pub fn remove(&mut self, id: DeviceId) {
        let Some(reader) = self.devices.remove(&id) else { return };
        if let Some(reader) = reader {
            reader.abort();
        }
        publish(&self.broker, "input/device_removed", api::Event::DeviceRemoved(api::DeviceId(id.0)));
    }
}

/// The id of an `eventN` device name.
pub fn device_id(name: &str) -> Option<DeviceId> {
    name.strip_prefix("event")?.parse().ok().map(DeviceId)
}

async fn read_keyboard_loop(
    device: Device,
    api_id: api::DeviceId,
    broker: BrokerRef,
) -> std::io::Result<()> {
    let async_fd = AsyncFd::with_interest(device, tokio::io::Interest::READABLE)?;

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
