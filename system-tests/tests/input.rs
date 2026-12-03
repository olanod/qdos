//! The daemon's announcements of input devices, driven with virtual keyboards
//! from `/dev/uinput`: each test adds its keyboard and checks the input events a
//! bus receiver gets. The daemon reads no device: the keys are the user
//! process's, through the descriptor its connection sends.
//!
//! Skips when `/dev/uinput` is not writable.

use std::time::Duration;

use qdos_system::{bus::Bus, hw::input};
use qdos_system_api::{Event, input as api};
use rusty_input::DeviceId;
use rusty_input::uinput::VirtualKeyboard;
use tokio::sync::broadcast;
use tokio::time::{Instant, sleep, timeout};

struct Harness {
    bus: Bus,
    rx: broadcast::Receiver<qdos_system::bus::Sent>,
}

/// `None` when `/dev/uinput` is not writable.
fn setup() -> Option<Harness> {
    if std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_err() {
        eprintln!("SKIP: /dev/uinput not writable");
        return None;
    }
    let bus = Bus::new(256);
    Some(Harness { rx: bus.subscribe(), bus })
}

impl Harness {
    /// The next input event on the bus, if one comes soon.
    async fn event(&mut self) -> Option<api::Event> {
        loop {
            if let (_, Event::Input(event)) = timeout(Duration::from_millis(300), self.rx.recv()).await.ok()?.ok()? {
                return Some(event);
            }
        }
    }

    /// Creates a virtual keyboard, adds it and waits for its `DeviceAdded`.
    async fn add_keyboard(&mut self, name: &str) -> (VirtualKeyboard, DeviceId) {
        let (kbd, id) = keyboard(name);
        self.added(id, name).await;
        (kbd, id)
    }

    /// Adds keyboard `id` and waits for its `DeviceAdded`, as `name`.
    async fn added(&mut self, id: DeviceId, name: &str) {
        // udev on a dev host sets the node's permissions a moment after it appears.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            input::add(&self.bus, id);
            if let Some(api::Event::DeviceAdded(info)) = self.event().await {
                assert_eq!((info.id.0, info.name.as_str(), info.kind), (id.0, name, api::DeviceKind::Keyboard));
                return;
            }
            assert!(Instant::now() < deadline, "{name} was never added");
            sleep(Duration::from_millis(10)).await;
        }
    }
}

/// A virtual keyboard and its event number.
fn keyboard(name: &str) -> (VirtualKeyboard, DeviceId) {
    let kbd = VirtualKeyboard::create(name).expect("create virtual keyboard");
    let id = DeviceId(kbd.event_index().expect("event number of the virtual keyboard"));
    (kbd, id)
}

/// A number already announced is not announced again: the scan at boot and the
/// uevents of the drivers loaded before it both report each device.
#[tokio::test]
async fn a_keyboard_is_announced_once() {
    let Some(mut h) = setup() else { return };
    let (_kbd, id) = h.add_keyboard("qdos-input-once").await;
    input::add(&h.bus, id);
    assert!(h.event().await.is_none(), "announced again");
}

#[tokio::test]
async fn remove_publishes_device_removed_once() {
    let Some(mut h) = setup() else { return };
    let (_kbd, id) = h.add_keyboard("qdos-input-remove").await;
    input::remove(&h.bus, id);
    match h.event().await {
        Some(api::Event::DeviceRemoved(removed)) => assert_eq!(removed.0, id.0),
        other => panic!("expected DeviceRemoved, got {other:?}"),
    }
    input::remove(&h.bus, id);
    assert!(h.event().await.is_none(), "an unknown device removed");
}

/// After lost uevents every device is taken back, for the scan to announce what
/// exists: a keyboard that went unseen, its number taken by another, comes back
/// as the new one.
#[tokio::test]
async fn after_lost_uevents_a_replaced_keyboard_is_announced_afresh() {
    let Some(mut h) = setup() else { return };
    let (gone, first) = h.add_keyboard("qdos-input-gone").await;
    // No `remove` reaches the daemon: the number stays known.
    drop(gone);
    let (_back, second) = keyboard("qdos-input-back");
    assert_eq!(first, second, "the kernel gave the new keyboard another number");

    input::forget_all(&h.bus);
    assert!(matches!(h.event().await, Some(api::Event::DeviceRemoved(id)) if id.0 == first.0), "not taken back");
    h.added(second, "qdos-input-back").await;
}
