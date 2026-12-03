//! The daemon's input devices, driven with virtual keyboards from `/dev/uinput`:
//! each test adds its keyboard to an `Inputs` and checks what a broker
//! subscriber to `input/*` receives. The tests run one at a time, so a freed
//! event number is the next one the kernel hands out.
//!
//! Skips when `/dev/uinput` is not writable.

use std::time::Duration;

use kameo::prelude::*;
use qdos_broker::{Broker, Policy, Subscribe};
use qdos_system::hw::input::Inputs;
use qdos_system_api::{Envelope, Msg, input};
use rusty_input::uinput::VirtualKeyboard;
use rusty_input::{DeviceId, codes};
use tokio::sync::{Mutex, MutexGuard, mpsc};
use tokio::time::{Instant, sleep, timeout};

static SERIAL: Mutex<()> = Mutex::const_new(());

/// Actor that forwards the `input/*` events it receives.
#[derive(Actor)]
struct InputSink(mpsc::UnboundedSender<input::Event>);

impl Message<std::sync::Arc<Envelope>> for InputSink {
    type Reply = ();
    async fn handle(&mut self, msg: std::sync::Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        if let Msg::Input(input::Msg::Event(event)) = std::sync::Arc::unwrap_or_clone(msg).msg {
            let _ = self.0.send(event);
        }
    }
}

struct Harness {
    inputs: Inputs,
    rx: mpsc::UnboundedReceiver<input::Event>,
    _sink: ActorRef<InputSink>,
    _serial: MutexGuard<'static, ()>,
}

/// `None` when `/dev/uinput` is not writable.
async fn setup() -> Option<Harness> {
    if std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_err() {
        eprintln!("SKIP: /dev/uinput not writable");
        return None;
    }
    let serial = SERIAL.lock().await;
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
    Some(Harness { inputs: Inputs::new(broker), rx, _sink: sink, _serial: serial })
}

impl Harness {
    /// Creates a virtual keyboard, adds it and waits for its `DeviceAdded`.
    async fn add_keyboard(&mut self, name: &str) -> (VirtualKeyboard, input::DeviceId) {
        let kbd = VirtualKeyboard::create(name).expect("create virtual keyboard");
        let id = DeviceId(kbd.event_index().expect("event number of the virtual keyboard"));
        // udev on a dev host sets the node's permissions a moment after it
        // appears, and the reader of a removed keyboard may still be ending.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let _ = self.inputs.add(id);
            match timeout(Duration::from_millis(20), self.rx.recv()).await {
                Ok(Some(input::Event::DeviceAdded(info))) if info.name == name => {
                    assert_eq!(info.kind, input::DeviceKind::Keyboard);
                    return (kbd, info.id);
                }
                Ok(Some(_)) => {}
                Ok(None) => panic!("sink closed"),
                Err(_) => assert!(Instant::now() < deadline, "{name} was never added"),
            }
            sleep(Duration::from_millis(10)).await;
        }
    }

    /// The next key event from `device` within `wait`.
    async fn next_key(&mut self, device: input::DeviceId, wait: Duration) -> Option<input::KeyEvent> {
        let deadline = Instant::now() + wait;
        loop {
            match timeout(deadline - Instant::now(), self.rx.recv()).await.ok()?? {
                input::Event::Key(key) if key.device == device => return Some(key),
                _ => {}
            }
        }
    }
}

#[tokio::test]
async fn enter_key_arrives_as_newline() {
    let Some(mut h) = setup().await else { return };
    let (kbd, device) = h.add_keyboard("qdos-input-enter").await;

    kbd.tap(codes::KEY_ENTER).expect("tap KEY_ENTER");

    let press = h.next_key(device, Duration::from_secs(2)).await.expect("ENTER press");
    assert_eq!(press.code, codes::KEY_ENTER);
    assert_eq!(press.state, input::KeyState::Pressed);
    assert_eq!(press.text, "\n", "ENTER should translate to newline");
    let release = h.next_key(device, Duration::from_secs(1)).await.expect("ENTER release");
    assert_eq!(release.code, codes::KEY_ENTER);
    assert_eq!(release.state, input::KeyState::Released);
}

#[tokio::test]
async fn shift_plus_letter_produces_uppercase() {
    let Some(mut h) = setup().await else { return };
    let (kbd, device) = h.add_keyboard("qdos-input-shift").await;

    kbd.press(codes::KEY_LEFTSHIFT).expect("shift press");
    kbd.tap(codes::KEY_A).expect("A tap");
    kbd.release(codes::KEY_LEFTSHIFT).expect("shift release");

    loop {
        let key = h.next_key(device, Duration::from_secs(2)).await.expect("a KEY_A press");
        if key.code == codes::KEY_A && key.state == input::KeyState::Pressed {
            assert_eq!(key.text, "A", "KEY_A with Shift down (mods={:08b})", key.mods);
            break;
        }
    }
}

#[tokio::test]
async fn remove_publishes_and_stops_the_reader() {
    let Some(mut h) = setup().await else { return };
    let (kbd, device) = h.add_keyboard("qdos-input-remove").await;

    h.inputs.remove(DeviceId(device.0));
    match timeout(Duration::from_secs(1), h.rx.recv()).await {
        Ok(Some(input::Event::DeviceRemoved(id))) => assert_eq!(id, device),
        other => panic!("expected DeviceRemoved, got {other:?}"),
    }
    kbd.tap(codes::KEY_ENTER).expect("tap KEY_ENTER");
    assert!(h.next_key(device, Duration::from_millis(300)).await.is_none(), "reader still running");
}

/// A keyboard that goes away without a remove uevent ends its reader; a new
/// keyboard given the same event number is still added.
#[tokio::test]
async fn number_of_a_vanished_keyboard_is_added_again() {
    let Some(mut h) = setup().await else { return };
    let (kbd, first) = h.add_keyboard("qdos-input-gone").await;
    drop(kbd);

    let (kbd, second) = h.add_keyboard("qdos-input-back").await;
    assert_eq!(first, second, "the kernel gave the new keyboard another number");
    kbd.tap(codes::KEY_ENTER).expect("tap KEY_ENTER");
    assert!(h.next_key(second, Duration::from_secs(2)).await.is_some(), "no reader for the new keyboard");
}
