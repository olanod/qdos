//! End-to-end loopback test: create a virtual keyboard via /dev/uinput,
//! open it as an evdev device through rusty-input, inject key events, and
//! verify the reader receives them.
//!
//! Requires `/dev/uinput` to be accessible (usually needs the `uinput`
//! kernel module loaded and the running user in the `input` group, or root).
//! The test gracefully skips if uinput is unavailable.

#![cfg(feature = "uinput")]

use std::thread;
use std::time::{Duration, Instant};

use rusty_input::{
    Device, DeviceId, DeviceKind, InputEvent, KeyState, codes,
    enumerate_input_devices,
    uinput::VirtualKeyboard,
};

/// Maximum time to wait for the `/dev/input/eventN` node to materialize
/// after `UI_DEV_CREATE`.
const DEVICE_APPEAR_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum time to wait for events after an injection.
const EVENT_WAIT_TIMEOUT: Duration = Duration::from_millis(500);

/// Skip the test if uinput is unavailable.
fn uinput_available() -> bool {
    std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .is_ok()
}

/// Open the rusty-input device for a given index, retrying briefly to cope
/// with the small delay between `UI_DEV_CREATE` and the node appearing.
fn open_device_with_retry(idx: u32) -> rusty_input::Result<Device> {
    let deadline = Instant::now() + DEVICE_APPEAR_TIMEOUT;
    let id = DeviceId(idx);
    loop {
        match Device::open(id) {
            Ok(d) => return Ok(d),
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn drain_events(device: &Device, timeout: Duration) -> Vec<InputEvent> {
    let mut buf = [InputEvent::default(); 64];
    let mut out = Vec::new();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match device.read_pending(&mut buf) {
            Ok(n) if n > 0 => out.extend_from_slice(&buf[..n]),
            _ => thread::sleep(Duration::from_millis(5)),
        }
        // Once we've seen at least one KEY event, wait a tiny bit more for
        // trailing SYN then return.
        if out.iter().any(|e| e.kind == codes::EV_KEY) {
            thread::sleep(Duration::from_millis(10));
            if let Ok(n) = device.read_pending(&mut buf) {
                out.extend_from_slice(&buf[..n]);
            }
            return out;
        }
    }
    out
}

#[test]
fn virtual_keyboard_roundtrip() {
    if !uinput_available() {
        eprintln!("SKIP: /dev/uinput not writable");
        return;
    }

    let kbd = VirtualKeyboard::create("rusty-input-test").expect("create uinput device");
    let idx = kbd
        .event_index()
        .expect("resolve eventN for virtual device");

    let device = open_device_with_retry(idx).expect("open virtual device as evdev");

    // Classification should identify this as a keyboard
    assert_eq!(
        device.info().kind,
        DeviceKind::Keyboard,
        "expected Keyboard, got {:?}",
        device.info().kind
    );

    // Inject a press+release of KEY_ENTER
    kbd.tap(codes::KEY_ENTER).expect("tap KEY_ENTER");

    let events = drain_events(&device, EVENT_WAIT_TIMEOUT);
    let key_events: Vec<_> = events.iter().filter(|e| e.kind == codes::EV_KEY).collect();

    assert!(
        key_events.len() >= 2,
        "expected at least press+release, got {} EV_KEY events: {:?}",
        key_events.len(),
        key_events
    );

    let press = key_events.iter().find(|e| e.value == 1);
    let release = key_events.iter().find(|e| e.value == 0);

    assert!(
        press.is_some(),
        "missing KEY_ENTER press; events={:?}",
        key_events
    );
    assert!(
        release.is_some(),
        "missing KEY_ENTER release; events={:?}",
        key_events
    );
    assert_eq!(press.unwrap().code, codes::KEY_ENTER);
    assert_eq!(release.unwrap().code, codes::KEY_ENTER);

    // Sanity-check the KeyState helper
    assert_eq!(
        KeyState::from_value(press.unwrap().value),
        Some(KeyState::Pressed)
    );
    assert_eq!(
        KeyState::from_value(release.unwrap().value),
        Some(KeyState::Released)
    );
}

#[test]
fn hotplug_appears_in_enumeration() {
    if !uinput_available() {
        eprintln!("SKIP: /dev/uinput not writable");
        return;
    }

    let before = enumerate_input_devices().unwrap_or_default();
    let kbd = VirtualKeyboard::create("rusty-input-hotplug").expect("create uinput device");
    let idx = kbd.event_index().expect("resolve eventN");

    // Give the kernel a moment for devtmpfs / udev to create the node, then
    // re-enumerate.
    thread::sleep(Duration::from_millis(100));
    let after = enumerate_input_devices().expect("enumerate after create");

    assert!(
        after.iter().any(|d| d.0 == idx),
        "virtual eventN ({idx}) not found after creation; before={before:?} after={after:?}",
    );

    drop(kbd);
}
