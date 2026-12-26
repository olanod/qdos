//! Input devices: each `eventN` is announced on the bus with its name and kind, and the glasses it is part of.
//! The daemon reads none of them: the connection of an app granted input opens
//! each one for it and sends it the descriptor.

use std::{fs, path::Path};

use qdos::{Event, input as api};
use rusty_input::{Device, DeviceId, DeviceKind};
use tracing::{info, warn};

use super::glasses;
use crate::bus::Bus;

const CLASS: &str = "/sys/class/input";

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
    let glasses = glasses(Path::new(CLASS), id);
    let info = api::DeviceInfo { id: api::DeviceId(id.0), name: info.name, kind: wire_kind(info.kind), glasses };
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

/// The glasses that device `id` is part of, by the USB device nearest above it.
fn glasses(class: &Path, id: DeviceId) -> Option<String> {
    let device = fs::canonicalize(class.join(id.to_string())).ok()?;
    let usb = device.ancestors().find(|dir| dir.join("idVendor").exists())?;
    glasses::known(usb).map(|(glasses, _)| glasses.name)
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

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A device is of the glasses if the USB device nearest above it is theirs, in a sysfs laid out under
    /// `target/`: a keyboard at a hub in glasses is not.
    #[test]
    fn a_device_of_glasses_says_so() {
        let sys = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-input");
        let _ = fs::remove_dir_all(&sys);
        fs::create_dir_all(sys.join("class")).unwrap();
        for (n, usb, product) in [(0, "1-1", "0432"), (1, "1-1/1-1.2", "ffff")] {
            let usb = sys.join("devices").join(usb);
            let event = usb.join(format!("interface/input/input{n}/event{n}"));
            fs::create_dir_all(&event).unwrap();
            fs::write(usb.join("idVendor"), "3318\n").unwrap();
            fs::write(usb.join("idProduct"), format!("{product}\n")).unwrap();
            symlink(&event, sys.join(format!("class/event{n}"))).unwrap();
        }
        fs::create_dir_all(sys.join("devices/virtual/event2")).unwrap();
        symlink(sys.join("devices/virtual/event2"), sys.join("class/event2")).unwrap();
        let of = |n| glasses(&sys.join("class"), DeviceId(n));
        assert_eq!([0, 1, 2, 3].map(of), [Some("1-1".into()), None, None, None]);
    }
}
