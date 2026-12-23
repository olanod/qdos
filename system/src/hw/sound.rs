//! Sound streams: each way of a sound card's PCM devices is announced on the bus, with
//! the glasses it is part of, if any. The daemon hears and plays none of them: the
//! connection of an app granted `microphone` or `speaker` opens each one for it and
//! sends it the descriptor.

use std::{fs, path::Path};

use qdos::{
    Event,
    sound::{self as api, StreamId},
};
use tracing::info;

use super::glasses;
use crate::bus::Bus;

/// Where sysfs lists the sound cards and their nodes.
const CLASS: &str = "/sys/class/sound";

/// Announces the stream whose node `name` is, retained as its `Added`, unless it is
/// known already, or `name` is another node's, such as a card's controls.
pub fn add(bus: &Bus, name: &str) {
    let Ok(id) = name.parse() else { return };
    if bus.lock().retains(&key(id)) {
        return;
    }
    let glasses = glasses(Path::new(CLASS), id.card);
    let of = glasses.as_ref().map(|name| format!(", of glasses {name}")).unwrap_or_default();
    info!("Sound {id} ready: {}{of}", format!("{:?}", id.way).to_lowercase());
    bus.lock().retain(key(id), api::Event::Added(api::StreamInfo { id, glasses }));
}

/// Publishes `Removed` for a known stream.
pub fn remove(bus: &Bus, name: &str) {
    let Ok(id) = name.parse() else { return };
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

/// The glasses, if any, that the card numbered `card` is part of, in sysfs, whose sound
/// class is the directory `class`. A USB card's device is the interface of its controls,
/// in the USB device's directory.
fn glasses(class: &Path, card: u32) -> Option<String> {
    let interface = fs::canonicalize(class.join(format!("card{card}/device"))).ok()?;
    glasses::known(interface.parent()?).map(|(glasses, _)| glasses.name)
}

/// Where the bus retains the stream `id`.
fn key(id: StreamId) -> String {
    format!("sound/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A stream is announced once until it is taken back, by its removal or with all
    /// others, and a card's other nodes are not. The card has a number no machine has.
    #[test]
    fn a_stream_is_there_until_it_is_taken_back() {
        let bus = Bus::new(16);
        let there = || bus.lock().snapshot().1.len();
        let mut events = bus.subscribe();
        for name in ["pcmC999D0c", "pcmC999D0c", "controlC999", "pcmC999D0p"] {
            add(&bus, name);
        }
        assert_eq!(there(), 2);
        remove(&bus, "pcmC999D0c");
        remove(&bus, "pcmC999D0c");
        remove(&bus, "controlC999");
        assert_eq!(there(), 1);
        forget_all(&bus);
        assert_eq!(there(), 0);
        let told = std::iter::from_fn(|| events.try_recv().ok()).count();
        assert_eq!(told, 4, "each came and went once");
    }

    /// A card is of the glasses whose USB device it is an interface of, in a sysfs laid
    /// out under `target/`.
    #[test]
    fn a_stream_of_glasses_says_so() {
        let sys = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-sound");
        let _ = fs::remove_dir_all(&sys);
        for (card, device, product) in [(0, "1-1", "0432"), (1, "1-2", "ffff")] {
            let (class, usb) = (sys.join(format!("class/card{card}")), sys.join("devices").join(device));
            fs::create_dir_all(&class).unwrap();
            fs::create_dir_all(usb.join(format!("{device}:1.0"))).unwrap();
            fs::write(usb.join("idVendor"), "3318\n").unwrap();
            fs::write(usb.join("idProduct"), format!("{product}\n")).unwrap();
            symlink(usb.join(format!("{device}:1.0")), class.join("device")).unwrap();
        }
        let of = |card| glasses(&sys.join("class"), card);
        assert_eq!(of(0), Some("1-1".into()));
        assert_eq!(of(1), None);
        assert_eq!(of(2), None);
    }
}
