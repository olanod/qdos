//! The daemon's events for the user process, and the state it needs when it
//! connects or falls behind: the last event of each thing that has one, by key.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use qdos_system_api::Event;
use tokio::sync::broadcast;

/// An event and its sequence number, which orders it against a snapshot.
pub type Sent = (u64, Event);

/// Cheap to clone: every clone is the same bus.
#[derive(Clone)]
pub struct Bus(Arc<Mutex<State>>);

/// The bus while locked: what is published and what is retained change together,
/// so a snapshot never disagrees with the events sent before it.
pub struct State {
    tx: broadcast::Sender<Sent>,
    seq: u64,
    retained: BTreeMap<String, Event>,
}

impl Bus {
    /// A bus whose receivers hold at most `capacity` events before they lag.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Bus(Arc::new(Mutex::new(State { tx, seq: 0, retained: BTreeMap::new() })))
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().expect("bus lock")
    }

    /// Receives the events published from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Sent> {
        self.lock().tx.subscribe()
    }
}

impl State {
    /// An event with no state.
    pub fn publish(&mut self, event: impl Into<Event>) {
        self.send(event.into());
    }

    /// An event that is also the current state of `key`.
    pub fn retain(&mut self, key: impl Into<String>, event: impl Into<Event>) {
        let event = event.into();
        self.retained.insert(key.into(), event.clone());
        self.send(event);
    }

    /// The state of `key`, changed without an event of its own.
    pub fn update(&mut self, key: impl Into<String>, event: impl Into<Event>) {
        self.retained.insert(key.into(), event.into());
    }

    /// `key` has no state any more, and the event that says so.
    pub fn forget(&mut self, key: &str, event: impl Into<Event>) {
        self.retained.remove(key);
        self.publish(event);
    }

    /// Whether `key` has a state.
    pub fn retains(&self, key: &str) -> bool {
        self.retained.contains_key(key)
    }

    /// The retained events, in the order of their keys, and the sequence number of
    /// the last event sent.
    pub fn snapshot(&self) -> (u64, Vec<Event>) {
        (self.seq, self.retained.values().cloned().collect())
    }

    fn send(&mut self, event: Event) {
        self.seq += 1;
        // Fails only when nobody listens.
        let _ = self.tx.send((self.seq, event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qdos_system_api::{display, system};

    fn ready() -> display::Event {
        let info = display::DisplayInfo { card: "card0".into(), dev_path: String::new(), connectors: vec![] };
        display::Event::Ready(info)
    }

    fn lost() -> display::Event {
        display::Event::Lost { card: "card0".into() }
    }

    /// An event, in short.
    fn name(event: &Event) -> &'static str {
        match event {
            Event::Display(display::Event::Ready(_)) => "display ready",
            Event::Display(display::Event::Lost { .. }) => "display lost",
            Event::System(system::Event::Ready) => "system ready",
            _ => "other",
        }
    }

    fn state(bus: &Bus) -> Vec<&'static str> {
        bus.lock().snapshot().1.iter().map(name).collect()
    }

    #[test]
    fn retain_update_forget() {
        let bus = Bus::new(8);
        let mut rx = bus.subscribe();
        bus.lock().retain("display/card0", ready());
        bus.lock().update("system/ready", system::Event::Ready);
        assert_eq!(state(&bus), ["display ready", "system ready"]);
        assert!(bus.lock().retains("display/card0"));
        bus.lock().forget("display/card0", lost());
        assert_eq!(state(&bus), ["system ready"]);
        assert!(!bus.lock().retains("display/card0"));
        assert!(bus.lock().retains("system/ready"));

        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let sent: Vec<_> = sent.iter().map(|(seq, e)| (*seq, name(e))).collect();
        assert_eq!(sent, [(1, "display ready"), (2, "display lost")], "update sends nothing");
        assert_eq!(bus.lock().snapshot().0, 2);
    }

    /// A subscriber that drops the events before its snapshot must find their
    /// outcome in it: a `lost` it dropped is never followed by a stale `ready`.
    #[test]
    fn snapshot_agrees_with_the_events_before_it() {
        let bus = Bus::new(1 << 16);
        let mut rx = bus.subscribe();
        let writer = std::thread::spawn({
            let bus = bus.clone();
            move || {
                for _ in 0..10_000 {
                    bus.lock().retain("display/card0", ready());
                    bus.lock().forget("display/card0", lost());
                }
            }
        });
        let (mut ready_seen, mut next) = (false, None);
        loop {
            let done = writer.is_finished();
            let (seq, state) = bus.lock().snapshot();
            while let Some((n, event)) = next.take().or_else(|| rx.try_recv().ok()) {
                if n > seq {
                    next = Some((n, event));
                    break;
                }
                ready_seen = name(&event) == "display ready";
            }
            assert_eq!(!state.is_empty(), ready_seen, "snapshot at {seq} disagrees");
            if done {
                break;
            }
        }
    }
}
