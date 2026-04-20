//! End-to-end test for the system daemon's InputManager:
//!
//!  1. Spawn a Kameo broker + a sink subscribed to `input/*`
//!  2. Start the real `InputManager`, which opens `/dev/input/event*` and
//!     installs a netlink uevent watcher
//!  3. Create a virtual keyboard via `/dev/uinput` — this fires an `add`
//!     uevent which the manager reacts to by opening the new device
//!  4. Learn the device id from the `DeviceAdded` broker event
//!  5. Inject key events and assert the broker receives them with correct
//!     translated text, filtered to just our virtual keyboard (multiple
//!     tests may run in parallel, each with its own virtual keyboard)
//!
//! Skips gracefully if `/dev/uinput` is not writable.

use std::time::Duration;

use kameo::prelude::*;
use qdos_broker::{Broker, Subscribe, Policy};
use qdos_system::hw::input::input_manager;
use qdos_system_api::{Envelope, Msg, input};
use rusty_input::codes;
use rusty_input::uinput::VirtualKeyboard;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

/// Actor that records all `input/*` events it receives.
#[derive(Actor)]
struct InputSink(mpsc::UnboundedSender<input::Event>);

impl Message<std::sync::Arc<Envelope>> for InputSink {
    type Reply = ();
    async fn handle(&mut self, msg: std::sync::Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        let envelope = std::sync::Arc::unwrap_or_clone(msg);
        if let Msg::Input(input::Msg::Event(event)) = envelope.msg {
            let _ = self.0.send(event);
        }
    }
}

fn uinput_available() -> bool {
    std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .is_ok()
}

/// Holds the broker/sink/manager ActorRefs so they live as long as the test.
/// Dropping this shuts everything down.
struct Harness {
    rx: mpsc::UnboundedReceiver<input::Event>,
    _broker: ActorRef<Broker<Envelope>>,
    _sink: ActorRef<InputSink>,
    _mgr: ActorRef<qdos_system::hw::input::InputManager>,
}

/// Set up broker + sink + InputManager. All actor refs are retained in the
/// returned `Harness` so the actors live for the duration of the test.
async fn setup() -> Harness {
    let broker = Broker::spawn(Broker::new());
    let (tx, rx) = mpsc::unbounded_channel();
    let sink = InputSink::spawn(InputSink(tx));
    broker
        .ask(Subscribe {
            pattern: "input/*".into(),
            recipient: sink.clone().recipient(),
            policy: Policy::Reliable,
        })
        .await
        .expect("subscribe sink");
    let mgr = input_manager(broker.clone());
    // Let the manager's uevent watcher get wired up before we create
    // the virtual keyboard.
    tokio::time::sleep(Duration::from_millis(50)).await;
    Harness {
        rx,
        _broker: broker,
        _sink: sink,
        _mgr: mgr,
    }
}

async fn next_event(
    rx: &mut mpsc::UnboundedReceiver<input::Event>,
    wait: Duration,
) -> Option<input::Event> {
    timeout(wait, rx.recv()).await.ok().flatten()
}

/// Create a virtual keyboard with `name` and wait for the `DeviceAdded`
/// event that matches it. Returns `(kbd, device_id)`.
async fn create_and_await_device(
    rx: &mut mpsc::UnboundedReceiver<input::Event>,
    name: &str,
) -> (VirtualKeyboard, input::DeviceId) {
    let kbd = VirtualKeyboard::create(name).expect("create virtual keyboard");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for DeviceAdded {name}");
        let Some(ev) = next_event(rx, remaining).await else {
            panic!("channel closed before DeviceAdded");
        };
        if let input::Event::DeviceAdded(info) = ev
            && info.name == name
        {
            assert_eq!(info.kind, input::DeviceKind::Keyboard);
            return (kbd, info.id);
        }
    }
}

/// Pull the next `KeyEvent` for a specific device, ignoring events from
/// other sources.
async fn next_key_for(
    rx: &mut mpsc::UnboundedReceiver<input::Event>,
    device: input::DeviceId,
    wait: Duration,
) -> Option<input::KeyEvent> {
    let deadline = Instant::now() + wait;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match next_event(rx, remaining).await? {
            input::Event::Key(k) if k.device == device => return Some(k),
            _ => continue,
        }
    }
}

#[tokio::test]
async fn enter_key_arrives_as_newline() {
    if !uinput_available() {
        eprintln!("SKIP: /dev/uinput not writable");
        return;
    }

    let mut h = setup().await;
    let (kbd, device) = create_and_await_device(&mut h.rx, "qdos-input-enter").await;

    kbd.tap(codes::KEY_ENTER).expect("tap KEY_ENTER");

    let press = next_key_for(&mut h.rx, device, Duration::from_secs(2))
        .await
        .expect("receive ENTER press");
    assert_eq!(press.code, codes::KEY_ENTER);
    assert_eq!(press.state, input::KeyState::Pressed);
    assert_eq!(press.text, "\n", "ENTER should translate to newline");

    let release = next_key_for(&mut h.rx, device, Duration::from_secs(1))
        .await
        .expect("receive ENTER release");
    assert_eq!(release.code, codes::KEY_ENTER);
    assert_eq!(release.state, input::KeyState::Released);
}

#[tokio::test]
async fn shift_plus_letter_produces_uppercase() {
    if !uinput_available() {
        eprintln!("SKIP: /dev/uinput not writable");
        return;
    }

    let mut h = setup().await;
    let (kbd, device) = create_and_await_device(&mut h.rx, "qdos-input-shift").await;

    // Shift down, A down, A up, Shift up.
    kbd.press(codes::KEY_LEFTSHIFT).expect("shift press");
    kbd.press(codes::KEY_A).expect("A press");
    kbd.release(codes::KEY_A).expect("A release");
    kbd.release(codes::KEY_LEFTSHIFT).expect("shift release");

    // Walk the event stream looking for the KEY_A press.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut found = false;
    while Instant::now() < deadline {
        let Some(key) = next_key_for(&mut h.rx, device, Duration::from_millis(500)).await else {
            continue;
        };
        if key.code == codes::KEY_A && key.state == input::KeyState::Pressed {
            assert_eq!(
                key.text, "A",
                "KEY_A with Shift down should translate to 'A' (mods={:08b})",
                key.mods
            );
            found = true;
            break;
        }
    }
    assert!(found, "never saw a KEY_A press for our device");
}

#[tokio::test]
async fn device_added_event_published_on_hotplug() {
    if !uinput_available() {
        eprintln!("SKIP: /dev/uinput not writable");
        return;
    }

    let mut h = setup().await;
    let (_kbd, _id) = create_and_await_device(&mut h.rx, "qdos-input-hotplug").await;
    // Reaching here means DeviceAdded was observed with the expected name
    // and classified as a Keyboard — the test is essentially the helper.
}
