//! Glasses: each USB device of a model the crate `glasses` knows is announced on the
//! bus by its name in sysfs, such as `1-1`, once its motion sensor's interface is
//! there. The daemon reads none of them: the connection of an app granted
//! `glasses` opens the device for it (`app::glasses`).

use std::{fs, path::Path};

use glasses::Model;
use qdos::{Event, glasses as api};
use tracing::info;

use crate::{app::glasses::DEVICES, bus::Bus};

/// Announces the glasses whose interface `name` is, retained as their `Added`, if it
/// is the motion sensor's of a known model and they are not known already.
pub fn add(bus: &Bus, name: &str) {
    let Some((info, model)) = find(Path::new(DEVICES), name) else { return };
    let key = key(&info.name);
    if bus.lock().retains(&key) {
        return;
    }
    info!("Glasses {} ready: {}", info.name, model.name);
    bus.lock().retain(key, api::Event::Added(info));
}

/// Announces known glasses again whose motion sensor's interface `name` lost its driver. If that was the app that has
/// them, its connection gives them to it anew (`app::connection`). That can't go round: the kernel tells nothing of the
/// connection's own claims and releases, but of a driver they push out, and then the connection sees that it has them.
pub fn unbound(bus: &Bus, name: &str) {
    let Some((info, _)) = find(Path::new(DEVICES), name) else { return };
    let mut bus = bus.lock();
    if bus.retains(&key(&info.name)) {
        bus.publish(api::Event::Added(info));
    }
}

/// Publishes `Removed` for known glasses whose device, or one of its interfaces,
/// `name` is.
pub fn remove(bus: &Bus, name: &str) {
    let device = name.split_once(':').map_or(name, |(device, _)| device);
    let key = key(device);
    let mut bus = bus.lock();
    if bus.retains(&key) {
        bus.forget(&key, api::Event::Removed { name: device.into() });
    }
}

/// Takes back all glasses announced, for the scan to announce what exists afresh.
pub fn forget_all(bus: &Bus) {
    let mut bus = bus.lock();
    for event in bus.snapshot().1 {
        if let Event::Glasses(api::Event::Added(info)) = event {
            bus.forget(&key(&info.name), api::Event::Removed { name: info.name });
        }
    }
}

/// The glasses whose interface `name`, `<device>:<configuration>.<interface>`,
/// under `devices` is their model's motion sensor's, and the model.
fn find(devices: &Path, name: &str) -> Option<(api::GlassesInfo, &'static Model)> {
    let (device, rest) = name.split_once(':')?;
    let interface: u8 = rest.split_once('.')?.1.parse().ok()?;
    known(&devices.join(device)).filter(|(_, model)| model.imu == interface)
}

/// The glasses whose USB device is the directory `device` in sysfs, and their model, if
/// it is a known one.
pub(super) fn known(device: &Path) -> Option<(api::GlassesInfo, &'static Model)> {
    let id = |file| u16::from_str_radix(fs::read_to_string(device.join(file)).ok()?.trim(), 16).ok();
    let (vendor, product) = (id("idVendor")?, id("idProduct")?);
    let name = device.file_name()?.to_str()?.into();
    Some((api::GlassesInfo { name, vendor, product }, glasses::model(vendor, product)?))
}

/// Where the bus retains the glasses of device `name`.
fn key(name: &str) -> String {
    format!("glasses/{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Glasses are a known model's device, seen through its motion sensor's
    /// interface, in a sysfs laid out under `target/`.
    #[test]
    fn a_known_models_imu_interface_makes_glasses() {
        let devices = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-usb-devices");
        let _ = fs::remove_dir_all(&devices);
        for (device, vendor, product) in [("1-1", "3318", "0432"), ("1-2", "303a", "1001")] {
            fs::create_dir_all(devices.join(device)).unwrap();
            fs::write(devices.join(device).join("idVendor"), format!("{vendor}\n")).unwrap();
            fs::write(devices.join(device).join("idProduct"), format!("{product}\n")).unwrap();
        }
        let (info, model) = find(&devices, "1-1:1.3").unwrap();
        assert_eq!((info.name.as_str(), info.vendor, info.product, model.name), ("1-1", 0x3318, 0x0432, "XREAL Air 2 Pro"));
        for not in ["1-1:1.4", "1-2:1.3", "1-1", "1-1:1", "1-1:1.x", "1-1:1.300", "1-3:1.3"] {
            assert!(find(&devices, not).is_none(), "{not}");
        }
    }
}
