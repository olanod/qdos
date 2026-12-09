//! Input devices: each `eventN` is announced on the bus with its name and kind.
//! The daemon reads none of them: the connection of an app granted input opens
//! each one for it and sends it the descriptor.

use qdos_system_api::{Event, input as api};
use rusty_input::{Device, DeviceId, DeviceKind};
use tracing::{info, warn};

use crate::bus::Bus;

/// Announces device `id`, retained as its `DeviceAdded`, unless it is known
/// already. It is opened only to read its name and kind; one that fails to open
/// stays unknown.
pub fn add(bus: &Bus, id: DeviceId) {
    let key = key(id);
    if bus.lock().retains(&key) {
        return;
    }
    let info = match Device::open(id) {
        Ok(device) => device.info().clone(),
        Err(e) => return warn!("Input {id} failed to open: {e}"),
    };
    info!("Input {id} ready: {} {:?}", format!("{:?}", info.kind).to_lowercase(), info.name);
    let info = api::DeviceInfo { id: api::DeviceId(id.0), name: info.name, kind: wire_kind(info.kind) };
    bus.lock().retain(key, api::Event::DeviceAdded(info));
}

/// Publishes `DeviceRemoved` for a known device.
pub fn remove(bus: &Bus, id: DeviceId) {
    let key = key(id);
    let mut bus = bus.lock();
    if bus.retains(&key) {
        bus.forget(&key, api::Event::DeviceRemoved(api::DeviceId(id.0)));
    }
}

/// Takes back every device announced, for the scan to announce what exists
/// afresh: after lost uevents one may have gone, or another taken its number.
pub fn forget_all(bus: &Bus) {
    let mut bus = bus.lock();
    for event in bus.snapshot().1 {
        if let Event::Input(api::Event::DeviceAdded(info)) = event {
            bus.forget(&key(DeviceId(info.id.0)), api::Event::DeviceRemoved(info.id));
        }
    }
}

/// Where the bus retains device `id`.
fn key(id: DeviceId) -> String {
    format!("input/{id}")
}

/// The id of an `eventN` device name.
pub fn device_id(name: &str) -> Option<DeviceId> {
    name.strip_prefix("event")?.parse().ok().map(DeviceId)
}

fn wire_kind(kind: DeviceKind) -> api::DeviceKind {
    match kind {
        DeviceKind::Keyboard => api::DeviceKind::Keyboard,
        DeviceKind::Mouse => api::DeviceKind::Mouse,
        DeviceKind::Touchpad => api::DeviceKind::Touchpad,
        DeviceKind::Touchscreen => api::DeviceKind::Touchscreen,
        DeviceKind::Gamepad => api::DeviceKind::Gamepad,
        DeviceKind::Buttons => api::DeviceKind::Buttons,
        DeviceKind::Other => api::DeviceKind::Other,
    }
}
