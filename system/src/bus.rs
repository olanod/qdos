//! The daemon's events for IPC clients, and the state a client that subscribes
//! late needs: the last event of each thing that has one, by key.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use qdos_system_api::{Envelope, Msg};
use tokio::sync::broadcast;

/// An event and its sequence number, which orders it against a snapshot.
pub type Sent = (u64, Arc<Envelope>);

/// Cheap to clone: every clone is the same bus.
#[derive(Clone)]
pub struct Bus(Arc<Mutex<Topics>>);

/// The bus while locked: what is published and what is retained change together,
/// so a snapshot never disagrees with the events sent before it.
pub struct Topics {
    tx: broadcast::Sender<Sent>,
    seq: u64,
    retained: BTreeMap<String, Arc<Envelope>>,
}

impl Bus {
    /// A bus whose receivers hold at most `capacity` events before they lag.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Bus(Arc::new(Mutex::new(Topics { tx, seq: 0, retained: BTreeMap::new() })))
    }

    pub fn lock(&self) -> MutexGuard<'_, Topics> {
        self.0.lock().expect("bus lock")
    }

    /// Receives the events published from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Sent> {
        self.lock().tx.subscribe()
    }
}

impl Topics {
    /// An event with no state.
    pub fn publish(&mut self, topic: &str, msg: impl Into<Msg>) {
        self.send(Arc::new(Envelope::new(topic, msg)));
    }

    /// An event that is also the current state of `key`.
    pub fn retain(&mut self, key: impl Into<String>, topic: &str, msg: impl Into<Msg>) {
        let envelope = Arc::new(Envelope::new(topic, msg));
        self.retained.insert(key.into(), envelope.clone());
        self.send(envelope);
    }

    /// The state of `key`, changed without an event of its own.
    pub fn update(&mut self, key: impl Into<String>, topic: &str, msg: impl Into<Msg>) {
        self.retained.insert(key.into(), Arc::new(Envelope::new(topic, msg)));
    }

    /// `key` has no state any more, and the event that says so.
    pub fn forget(&mut self, key: &str, topic: &str, msg: impl Into<Msg>) {
        self.retained.remove(key);
        self.publish(topic, msg);
    }

    /// Whether `key` has a state.
    pub fn retains(&self, key: &str) -> bool {
        self.retained.contains_key(key)
    }

    /// The retained envelopes, and the sequence number of the last event sent.
    pub fn snapshot(&self) -> (u64, Vec<Arc<Envelope>>) {
        (self.seq, self.retained.values().cloned().collect())
    }

    fn send(&mut self, envelope: Arc<Envelope>) {
        self.seq += 1;
        // Fails only when nobody listens.
        let _ = self.tx.send((self.seq, envelope));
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

    fn topics(bus: &Bus) -> Vec<String> {
        bus.lock().snapshot().1.iter().map(|e| e.topic.clone()).collect()
    }

    #[test]
    fn retain_update_forget() {
        let bus = Bus::new(8);
        let mut rx = bus.subscribe();
        bus.lock().retain("display/card0", "display/ready", ready());
        bus.lock().update("system/ready", "system/ready", system::Event::Ready);
        assert_eq!(topics(&bus), ["display/ready", "system/ready"]);
        assert!(bus.lock().retains("display/card0"));
        bus.lock().forget("display/card0", "display/lost", display::Event::Lost { card: "card0".into() });
        assert_eq!(topics(&bus), ["system/ready"]);
        assert!(!bus.lock().retains("display/card0"));
        assert!(bus.lock().retains("system/ready"));

        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let sent: Vec<_> = sent.iter().map(|(seq, e)| (*seq, e.topic.as_str())).collect();
        assert_eq!(sent, [(1, "display/ready"), (2, "display/lost")], "update sends nothing");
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
                    bus.lock().retain("display/card0", "display/ready", ready());
                    let lost = display::Event::Lost { card: "card0".into() };
                    bus.lock().forget("display/card0", "display/lost", lost);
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
                ready_seen = event.topic == "display/ready";
            }
            assert_eq!(!state.is_empty(), ready_seen, "snapshot at {seq} disagrees");
            if done {
                break;
            }
        }
    }
}
