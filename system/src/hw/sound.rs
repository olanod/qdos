//! Sound streams: each way of a sound card's PCM devices is announced on the bus, with
//! the glasses it is part of, if any. The daemon hears and plays none of them: the
//! connection of an app granted `microphone` or `speaker` opens each one for it and
//! sends it the descriptor.

use std::{fs, path::Path};

use qdos::{
    Event,
    sound::{self as api, StreamId, Way},
};
use tracing::info;

use super::glasses;
use crate::bus::Bus;

/// Where sysfs lists the sound cards and their nodes.
const CLASS: &str = "/sys/class/sound";

/// Announces the stream whose node `name` is, retained as its `Added`, unless it is
/// known already, or `name` is another node's, such as a card's controls.
pub fn add(bus: &Bus, name: &str) {
    let Some(id) = stream_id(name) else { return };
    if bus.lock().retains(&key(id)) {
        return;
    }
    let info = info(Path::new(CLASS), id);
    let of = info.glasses.as_ref().map(|name| format!(", of glasses {name}")).unwrap_or_default();
    info!("Sound {id} ready: {} of {:?}{of}", format!("{:?}", id.way).to_lowercase(), info.card);
    bus.lock().retain(key(id), api::Event::Added(info));
}

/// Publishes `Removed` for a known stream.
pub fn remove(bus: &Bus, name: &str) {
    let Some(id) = stream_id(name) else { return };
    let mut bus = bus.lock();
    if bus.retains(&key(id)) {
        bus.forget(&key(id), api::Event::Removed(id));
    }
}

/// Takes back all streams announced, for the scan to announce what exists afresh.
pub fn forget_all(bus: &Bus) {
    let mut bus = bus.lock();
    for event in bus.snapshot().1 {
        if let Event::Sound(api::Event::Added(info)) = event {
            bus.forget(&key(info.id), api::Event::Removed(info.id));
        }
    }
}

/// The stream whose node is `name`, `pcmC<card>D<device>` and `c` or `p`.
fn stream_id(name: &str) -> Option<StreamId> {
    let (card, rest) = name.strip_prefix("pcmC")?.split_once('D')?;
    let (device, way) = match (rest.strip_suffix('c'), rest.strip_suffix('p')) {
        (Some(device), _) => (device, Way::Microphone),
        (_, Some(device)) => (device, Way::Speaker),
        _ => return None,
    };
    Some(StreamId { card: card.parse().ok()?, device: device.parse().ok()?, way })
}

/// What sysfs, whose sound class is the directory `class`, says of the stream `id`. A
/// USB card's device is the interface of its controls, in the USB device's directory.
fn info(class: &Path, id: StreamId) -> api::StreamInfo {
    let card = class.join(format!("card{}", id.card));
    let interface = fs::canonicalize(card.join("device")).ok();
    let glasses = interface.and_then(|interface| glasses::known(interface.parent()?));
    api::StreamInfo {
        id,
        card: fs::read_to_string(card.join("id")).unwrap_or_default().trim().into(),
        glasses: glasses.map(|(glasses, _)| glasses.name),
    }
}

/// Where the bus retains the stream `id`.
fn key(id: StreamId) -> String {
    format!("sound/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_streams_node_names_it_and_no_other_does() {
        let id = |card, device, way| StreamId { card, device, way };
        for (name, stream) in [("pcmC0D0c", id(0, 0, Way::Microphone)), ("pcmC12D3p", id(12, 3, Way::Speaker))] {
            assert_eq!(stream_id(name), Some(stream));
            assert_eq!(stream.to_string(), name);
        }
        for not in ["card0", "controlC0", "timer", "seq", "pcmC0D0", "pcmC0c", "pcmCxD0c", "pcmC0D0cp", "pcmC0D0é", ""] {
            assert_eq!(stream_id(not), None, "{not}");
        }
    }

    /// A stream has its card's name, and the glasses' whose USB device its card is an
    /// interface of, in a sysfs laid out under `target/`.
    #[test]
    fn a_stream_of_glasses_says_so() {
        let sys = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-sound");
        let _ = fs::remove_dir_all(&sys);
        for (card, name, device, product) in [(0, "Pro", "1-1", "0432"), (1, "Headset", "1-2", "ffff")] {
            let (class, usb) = (sys.join(format!("class/card{card}")), sys.join("devices").join(device));
            fs::create_dir_all(&class).unwrap();
            fs::create_dir_all(usb.join(format!("{device}:1.0"))).unwrap();
            fs::write(class.join("id"), format!("{name}\n")).unwrap();
            fs::write(usb.join("idVendor"), "3318\n").unwrap();
            fs::write(usb.join("idProduct"), format!("{product}\n")).unwrap();
            symlink(usb.join(format!("{device}:1.0")), class.join("device")).unwrap();
        }
        let of = |card| {
            let api::StreamInfo { card, glasses, .. } =
                info(&sys.join("class"), StreamId { card, device: 0, way: Way::Speaker });
            (card, glasses)
        };
        assert_eq!(of(0), ("Pro".into(), Some("1-1".into())));
        assert_eq!(of(1), ("Headset".into(), None));
        assert_eq!(of(2), (String::new(), None));
    }
}
