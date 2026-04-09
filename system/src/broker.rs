//! Lightweight topic-based pub-sub broker.
//!
//! Replaces `kameo_actors::Broker<Envelope>` with a zero-spawn, Arc-shared
//! design that avoids the OOM caused by per-subscriber task spawning under
//! eyra's allocator.
//!
//! # Design
//!
//! - **Two-tier routing**: exact `HashMap` for literal topics (O(1)), glob
//!   `Vec` fallback for patterns like `space/*` (small N).
//! - **Arc sharing**: published messages are wrapped in `Arc<Envelope>` once;
//!   subscribers receive an Arc clone (pointer-sized, no payload copy).
//! - **Bounded channels**: each subscriber gets a `tokio::sync::mpsc` channel.
//!   `try_send` drops the message if the channel is full — backpressure
//!   without blocking the publisher.
//! - **No tokio::spawn**: delivery is synchronous try_send in a loop.
//!
//! The broker is a plain struct behind `Arc<RwLock<_>>`. Publish takes a
//! read lock (concurrent publishes OK); subscribe/unsubscribe take a write
//! lock (rare, fast).

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use glob::{MatchOptions, Pattern};
use qdos_system_api::Envelope;
use tokio::sync::mpsc;

/// Default subscriber channel capacity.
const DEFAULT_CAPACITY: usize = 256;

/// Opaque subscriber identity, used for unsubscribe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubscriberId(u64);

/// Receiving end of a subscription.
pub struct Subscription {
    pub(crate) rx: mpsc::Receiver<Arc<Envelope>>,
    id: SubscriberId,
}

impl Subscription {
    /// Wait for the next message matching this subscription's pattern.
    pub async fn recv(&mut self) -> Option<Arc<Envelope>> {
        self.rx.recv().await
    }

    pub fn id(&self) -> SubscriberId {
        self.id
    }

    /// Non-blocking receive.
    pub fn try_recv(&mut self) -> Option<Arc<Envelope>> {
        self.rx.try_recv().ok()
    }
}

struct SubEntry {
    id: SubscriberId,
    tx: mpsc::Sender<Arc<Envelope>>,
}

struct Inner {
    /// Exact topic → subscribers. Checked first on publish (O(1)).
    exact: HashMap<String, Vec<SubEntry>>,
    /// Glob patterns → subscribers. Scanned only if the topic has no exact
    /// subscribers or is explicitly a wildcard subscription.
    globs: Vec<(Pattern, Vec<SubEntry>)>,
    next_id: u64,
}

/// A lightweight, zero-spawn topic router.
///
/// Clone is cheap (Arc). All methods take `&self` and lock internally.
/// Uses `std::sync::RwLock` (not tokio's) — publish is a fast try_send
/// loop that never yields, so a sync lock avoids scheduler overhead.
#[derive(Clone)]
pub struct QdosBroker {
    inner: Arc<RwLock<Inner>>,
}

static MATCH_OPTS: MatchOptions = MatchOptions {
    case_sensitive: true,
    require_literal_separator: true,
    require_literal_leading_dot: false,
};

impl QdosBroker {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(Inner {
                exact: HashMap::new(),
                globs: Vec::new(),
                next_id: 1,
            })),
        }
    }

    /// Subscribe to a topic pattern. If the pattern contains glob characters
    /// (`*`, `?`, `[`), it's registered as a glob; otherwise as an exact match.
    pub fn subscribe(&self, pattern: &str) -> Subscription {
        self.subscribe_with_capacity(pattern, DEFAULT_CAPACITY)
    }

    pub fn subscribe_with_capacity(
        &self,
        pattern: &str,
        capacity: usize,
    ) -> Subscription {
        let (tx, rx) = mpsc::channel(capacity);
        let mut inner = self.inner.write().unwrap();
        let id = SubscriberId(inner.next_id);
        inner.next_id += 1;

        let entry = SubEntry { id, tx };

        if is_glob(pattern) {
            let pat = Pattern::new(pattern).expect("valid glob pattern");
            if let Some(existing) = inner.globs.iter_mut().find(|(p, _)| p.as_str() == pattern)
            {
                existing.1.push(entry);
            } else {
                inner.globs.push((pat, vec![entry]));
            }
        } else {
            inner.exact.entry(pattern.into()).or_default().push(entry);
        }

        Subscription { rx, id }
    }

    /// Create a channel pair for multi-pattern subscriptions. The caller
    /// passes the returned `tx` to [`subscribe_with_sender`] for each pattern
    /// and drains `rx` to receive all matching messages.
    pub fn channel(capacity: usize) -> (mpsc::Sender<Arc<Envelope>>, mpsc::Receiver<Arc<Envelope>>) {
        mpsc::channel(capacity)
    }

    /// Subscribe a pre-existing sender to a pattern. Multiple patterns can
    /// share the same sender (and thus the same receiver), which is how IPC
    /// clients subscribe to several topics on one socket.
    pub fn subscribe_with_sender(
        &self,
        pattern: &str,
        tx: mpsc::Sender<Arc<Envelope>>,
    ) -> SubscriberId {
        let mut inner = self.inner.write().unwrap();
        let id = SubscriberId(inner.next_id);
        inner.next_id += 1;
        let entry = SubEntry { id, tx };

        if is_glob(pattern) {
            let pat = Pattern::new(pattern).expect("valid glob pattern");
            if let Some(existing) = inner.globs.iter_mut().find(|(p, _)| p.as_str() == pattern)
            {
                existing.1.push(entry);
            } else {
                inner.globs.push((pat, vec![entry]));
            }
        } else {
            inner.exact.entry(pattern.into()).or_default().push(entry);
        }

        id
    }

    /// Remove a subscription by id. Searches both exact and glob maps.
    pub fn unsubscribe(&self, id: SubscriberId) {
        let mut inner = self.inner.write().unwrap();
        // Remove from exact.
        inner.exact.retain(|_, subs| {
            subs.retain(|s| s.id != id);
            !subs.is_empty()
        });
        // Remove from globs.
        inner.globs.retain_mut(|(_, subs)| {
            subs.retain(|s| s.id != id);
            !subs.is_empty()
        });
    }

    /// Publish a message to a topic. Returns the number of subscribers that
    /// received the message (i.e. whose channel wasn't full).
    pub fn publish(&self, topic: &str, envelope: Envelope) -> usize {
        let msg = Arc::new(envelope);
        let inner = self.inner.read().unwrap();
        let mut delivered = 0;

        // Exact subscribers for this topic.
        if let Some(subs) = inner.exact.get(topic) {
            for sub in subs {
                if sub.tx.try_send(Arc::clone(&msg)).is_ok() {
                    delivered += 1;
                }
            }
        }

        // Glob subscribers.
        for (pattern, subs) in &inner.globs {
            if pattern.matches_with(topic, MATCH_OPTS) {
                for sub in subs {
                    if sub.tx.try_send(Arc::clone(&msg)).is_ok() {
                        delivered += 1;
                    }
                }
            }
        }

        delivered
    }

    /// Publish a pre-wrapped Arc message (avoids double-Arc when the caller
    /// already has an Arc, e.g. from a relay).
    pub fn publish_arc(&self, topic: &str, msg: Arc<Envelope>) -> usize {
        let inner = self.inner.read().unwrap();
        let mut delivered = 0;

        if let Some(subs) = inner.exact.get(topic) {
            for sub in subs {
                if sub.tx.try_send(Arc::clone(&msg)).is_ok() {
                    delivered += 1;
                }
            }
        }

        for (pattern, subs) in &inner.globs {
            if pattern.matches_with(topic, MATCH_OPTS) {
                for sub in subs {
                    if sub.tx.try_send(Arc::clone(&msg)).is_ok() {
                        delivered += 1;
                    }
                }
            }
        }

        delivered
    }
}

/// True if the pattern contains glob metacharacters.
fn is_glob(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || pattern.contains('[')
}

#[cfg(test)]
mod tests {
    use super::*;
    use qdos_system_api::msg::{system, Msg};

    fn test_envelope(topic: &str) -> Envelope {
        Envelope::new(topic, Msg::System(system::Msg::Event(system::Event::Ready)))
    }

    #[tokio::test]
    async fn exact_subscribe_and_publish() {
        let broker = QdosBroker::new();
        let mut sub = broker.subscribe("system/ready");
        let n = broker.publish("system/ready", test_envelope("system/ready"));
        assert_eq!(n, 1);
        let msg = sub.try_recv().unwrap();
        assert_eq!(msg.topic, "system/ready");
    }

    #[tokio::test]
    async fn glob_subscribe() {
        let broker = QdosBroker::new();
        let mut sub = broker.subscribe("system/*");
        let n = broker.publish("system/ready", test_envelope("system/ready"));
        assert_eq!(n, 1);
        let msg = sub.try_recv().unwrap();
        assert_eq!(msg.topic, "system/ready");

        // Non-matching topic.
        let n = broker.publish("network/up", test_envelope("network/up"));
        assert_eq!(n, 0);
        assert!(sub.try_recv().is_none());
    }

    #[tokio::test]
    async fn glob_does_not_cross_separator() {
        let broker = QdosBroker::new();
        let mut sub = broker.subscribe("aipe/*");
        // Single level matches.
        broker.publish("aipe/request", test_envelope("aipe/request"));
        assert!(sub.try_recv().is_some());
        // Nested level does not.
        broker.publish("aipe/123/log", test_envelope("aipe/123/log"));
        assert!(sub.try_recv().is_none());
    }

    #[tokio::test]
    async fn double_star_crosses_separator() {
        let broker = QdosBroker::new();
        let mut sub = broker.subscribe("aipe/**");
        broker.publish("aipe/123/log", test_envelope("aipe/123/log"));
        assert!(sub.try_recv().is_some());
    }

    #[tokio::test]
    async fn multiple_subscribers() {
        let broker = QdosBroker::new();
        let mut sub_a = broker.subscribe("topic");
        let mut sub_b = broker.subscribe("topic");
        let n = broker.publish("topic", test_envelope("topic"));
        assert_eq!(n, 2);
        assert!(sub_a.try_recv().is_some());
        assert!(sub_b.try_recv().is_some());
    }

    #[tokio::test]
    async fn unsubscribe_removes_subscriber() {
        let broker = QdosBroker::new();
        let sub = broker.subscribe("topic");
        let id = sub.id();
        broker.unsubscribe(id);
        let n = broker.publish("topic", test_envelope("topic"));
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn bounded_backpressure() {
        let broker = QdosBroker::new();
        let mut sub = broker.subscribe_with_capacity("topic", 2);
        // Fill the channel.
        broker.publish("topic", test_envelope("topic"));
        broker.publish("topic", test_envelope("topic"));
        // Third publish should be dropped (channel full).
        let n = broker.publish("topic", test_envelope("topic"));
        assert_eq!(n, 0);
        // Drain and verify we got 2.
        assert!(sub.try_recv().is_some());
        assert!(sub.try_recv().is_some());
        assert!(sub.try_recv().is_none());
    }

    #[tokio::test]
    async fn exact_and_glob_both_receive() {
        let broker = QdosBroker::new();
        let mut exact = broker.subscribe("system/ready");
        let mut glob = broker.subscribe("system/*");
        let n = broker.publish("system/ready", test_envelope("system/ready"));
        assert_eq!(n, 2);
        assert!(exact.try_recv().is_some());
        assert!(glob.try_recv().is_some());
    }

    #[test]
    fn double_star_glob_behavior() {
        // Verify that ** matches across path separators with our MatchOptions.
        let p = Pattern::new("**").unwrap();
        assert!(p.matches_with("aipe/created", MATCH_OPTS), "** should match aipe/created");
        assert!(p.matches_with("a/b/c", MATCH_OPTS), "** should match a/b/c");
    }

    #[tokio::test]
    async fn arc_sharing() {
        let broker = QdosBroker::new();
        let mut sub_a = broker.subscribe("topic");
        let mut sub_b = broker.subscribe("topic");
        broker.publish("topic", test_envelope("topic"));
        let a = sub_a.try_recv().unwrap();
        let b = sub_b.try_recv().unwrap();
        // Both point to the same allocation.
        assert!(Arc::ptr_eq(&a, &b));
    }
}
