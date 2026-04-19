//! Topic-based pub-sub broker built on the kameo actor framework.
//!
//! # Design
//!
//! The broker is a kameo [`Actor`] that receives [`Publish`] and
//! [`Subscribe`] messages. It uses [`BestEffort`](DeliveryMode::BestEffort)
//! delivery: subscribers receive messages via `try_send` on their kameo
//! mailbox — no task spawning, no blocking the publisher.
//!
//! Messages are wrapped in `Arc<M>` before delivery so each subscriber
//! gets a pointer-sized clone instead of a full copy. The publisher
//! allocates once; N subscribers share the same backing allocation.
//!
//! # Topic routing
//!
//! Two-tier lookup for fast dispatch:
//! - **Exact**: `HashMap<String, Vec<Sub>>` — O(1) for literal topics
//!   like `system/shutdown`. Covers ~80% of publish traffic.
//! - **Glob**: `Vec<(Pattern, Vec<Sub>)>` — scanned only for wildcard
//!   subscriptions like `space/*` or `aipe/**`. Small N (typically <15).
//!
//! [`require_literal_separator`](glob::MatchOptions) is enabled: `*`
//! matches within a level, `**` matches across levels.
//!
//! # Backpressure
//!
//! Slow subscribers don't block the broker. `try_send` returns
//! immediately; if the subscriber's mailbox is full, the message is
//! dropped for that subscriber. Dead subscribers (actor stopped) are
//! cleaned up on the next publish.

use std::collections::HashMap;
use std::sync::Arc;

use glob::{MatchOptions, Pattern};
use kameo::prelude::*;
use tokio::sync::mpsc;

/// Glob match options: case-sensitive, `/` is a literal separator.
static MATCH_OPTS: MatchOptions = MatchOptions {
    case_sensitive: true,
    require_literal_separator: true,
    require_literal_leading_dot: false,
};

/// Opaque subscriber ID for unsubscribe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

// ── Messages ────────────────────────────────────────────────────────

/// Publish a message to a topic.
pub struct Publish<M> {
    pub topic: String,
    pub message: M,
}

/// Delivery policy for a subscription.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    /// Drop on full mailbox. Zero-latency for fast consumers; good for
    /// high-frequency events where dropping old data is acceptable (input,
    /// status broadcasts, log events).
    #[default]
    BestEffort,
    /// Dedicated per-subscriber unbounded queue + drain task. Never drops;
    /// backpressure is absorbed in the per-subscriber queue. Use for
    /// request-response flows and critical state transitions.
    Reliable,
}

/// Subscribe to a topic pattern. Returns a [`SubscriptionId`].
pub struct Subscribe<M: Send + Sync + 'static> {
    pub pattern: String,
    pub recipient: Recipient<Arc<M>>,
    pub policy: Policy,
}

impl<M: Send + Sync + 'static> Subscribe<M> {
    /// Convenience constructor with default [`Policy::BestEffort`].
    pub fn new(pattern: impl Into<String>, recipient: Recipient<Arc<M>>) -> Self {
        Self { pattern: pattern.into(), recipient, policy: Policy::BestEffort }
    }

    /// Convenience constructor with [`Policy::Reliable`].
    pub fn reliable(pattern: impl Into<String>, recipient: Recipient<Arc<M>>) -> Self {
        Self { pattern: pattern.into(), recipient, policy: Policy::Reliable }
    }
}

/// Unsubscribe by ID.
pub struct Unsubscribe {
    pub id: SubscriptionId,
}

// ── Broker ──────────────────────────────────────────────────────────

enum DeliveryMech<M: Send + Sync + 'static> {
    /// Fast path: try_send directly to the actor's mailbox.
    BestEffort(Recipient<Arc<M>>),
    /// Reliable path: push to an unbounded channel; a dedicated task drains
    /// it and delivers to the actor with backpressure.
    Reliable(mpsc::UnboundedSender<Arc<M>>),
}

struct Sub<M: Send + Sync + 'static> {
    id: SubscriptionId,
    mech: DeliveryMech<M>,
}

/// A topic-routing pub-sub broker.
///
/// Generic over message type `M`. For qdos, `M = Envelope`.
pub struct Broker<M: Send + Sync + 'static> {
    exact: HashMap<String, Vec<Sub<M>>>,
    globs: Vec<(Pattern, Vec<Sub<M>>)>,
    next_id: u64,
}

impl<M: Clone + Send + Sync + 'static> Broker<M> {
    pub fn new() -> Self {
        Broker {
            exact: HashMap::new(),
            globs: Vec::new(),
            next_id: 1,
        }
    }

    fn insert(&mut self, pattern: &str, sub: Sub<M>) {
        if is_glob(pattern) {
            let pat = Pattern::new(pattern).expect("valid glob");
            if let Some(entry) = self.globs.iter_mut().find(|(p, _)| p.as_str() == pattern) {
                entry.1.push(sub);
            } else {
                self.globs.push((pat, vec![sub]));
            }
        } else {
            self.exact.entry(pattern.into()).or_default().push(sub);
        }
    }

    fn remove(&mut self, id: SubscriptionId) {
        self.exact.retain(|_, subs| {
            subs.retain(|s| s.id != id);
            !subs.is_empty()
        });
        self.globs.retain_mut(|(_, subs)| {
            subs.retain(|s| s.id != id);
            !subs.is_empty()
        });
    }

    fn deliver(&mut self, topic: &str, msg: Arc<M>) {
        let mut dead: Vec<SubscriptionId> = Vec::new();

        let mut deliver_to = |sub: &Sub<M>, msg: Arc<M>| {
            match &sub.mech {
                DeliveryMech::BestEffort(recipient) => {
                    if let Err(SendError::ActorNotRunning(_)) =
                        recipient.tell(msg).try_send()
                    {
                        dead.push(sub.id);
                    }
                }
                DeliveryMech::Reliable(tx) => {
                    // Unbounded send never blocks; only fails if the drain
                    // task has exited (subscriber's actor stopped).
                    if tx.send(msg).is_err() {
                        dead.push(sub.id);
                    }
                }
            }
        };

        if let Some(subs) = self.exact.get(topic) {
            for sub in subs {
                deliver_to(sub, Arc::clone(&msg));
            }
        }

        for (pattern, subs) in &self.globs {
            if pattern.matches_with(topic, MATCH_OPTS) {
                for sub in subs {
                    deliver_to(sub, Arc::clone(&msg));
                }
            }
        }

        // Clean up dead subscribers.
        for id in dead {
            self.remove(id);
        }
    }
}

impl<M: Clone + Send + Sync + 'static> Default for Broker<M> {
    fn default() -> Self {
        Self::new()
    }
}

// ── Actor impl ──────────────────────────────────────────────────────

impl<M: Clone + Send + Sync + 'static> Actor for Broker<M> {
    type Args = Self;
    type Error = std::io::Error;

    async fn on_start(this: Self::Args, _ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(this)
    }
}

impl<M: Clone + Send + Sync + 'static> Message<Publish<M>> for Broker<M>
where
    Arc<M>: Send,
{
    type Reply = ();

    async fn handle(
        &mut self,
        Publish { topic, message }: Publish<M>,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        let msg = Arc::new(message);
        self.deliver(&topic, msg);
    }
}

impl<M: Clone + Send + Sync + 'static> Message<Subscribe<M>> for Broker<M>
where
    Arc<M>: Send,
{
    type Reply = std::io::Result<SubscriptionId>;

    async fn handle(
        &mut self,
        Subscribe { pattern, recipient, policy }: Subscribe<M>,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        let id = SubscriptionId(self.next_id);
        self.next_id += 1;

        let mech = match policy {
            Policy::BestEffort => DeliveryMech::BestEffort(recipient),
            Policy::Reliable => {
                // Spawn a drain task: reads from the per-subscriber unbounded
                // channel and delivers to the actor with backpressure. The
                // task exits when the channel closes (broker removes sub) or
                // when the recipient stops.
                let (tx, mut rx) = mpsc::unbounded_channel::<Arc<M>>();
                tokio::spawn(async move {
                    while let Some(msg) = rx.recv().await {
                        if recipient.tell(msg).send().await.is_err() {
                            break;
                        }
                    }
                });
                DeliveryMech::Reliable(tx)
            }
        };

        self.insert(&pattern, Sub { id, mech });
        Ok(id)
    }
}

impl<M: Clone + Send + Sync + 'static> Message<Unsubscribe> for Broker<M> {
    type Reply = ();

    async fn handle(
        &mut self,
        Unsubscribe { id }: Unsubscribe,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        self.remove(id);
    }
}

fn is_glob(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || pattern.contains('[')
}

// ── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // Simple test message.
    #[derive(Clone, Debug, PartialEq)]
    struct Msg(String);

    // Sink actor that collects messages.
    #[derive(Actor)]
    struct Sink {
        received: Vec<Arc<Msg>>,
    }

    impl Message<Arc<Msg>> for Sink {
        type Reply = ();
        async fn handle(&mut self, msg: Arc<Msg>, _ctx: &mut Context<Self, Self::Reply>) {
            self.received.push(msg);
        }
    }

    // Query to read collected messages.
    struct GetReceived;
    impl Message<GetReceived> for Sink {
        type Reply = Vec<Arc<Msg>>;
        async fn handle(&mut self, _: GetReceived, _ctx: &mut Context<Self, Self::Reply>) -> Vec<Arc<Msg>> {
            self.received.clone()
        }
    }

    async fn setup() -> ActorRef<Broker<Msg>> {
        Broker::spawn(Broker::new())
    }

    async fn sink() -> ActorRef<Sink> {
        Sink::spawn(Sink { received: Vec::new() })
    }

    #[tokio::test]
    async fn exact_subscribe_and_publish() {
        let broker = setup().await;
        let s = sink().await;

        let _id = broker.ask(Subscribe {
            pattern: "test/topic".into(),
            recipient: s.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.tell(Publish {
            topic: "test/topic".into(),
            message: Msg("hello".into()),
        }).await.unwrap();

        tokio::task::yield_now().await;
        let msgs = s.ask(GetReceived).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].0, "hello");
    }

    #[tokio::test]
    async fn glob_subscribe() {
        let broker = setup().await;
        let s = sink().await;

        broker.ask(Subscribe {
            pattern: "system/*".into(),
            recipient: s.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.tell(Publish {
            topic: "system/ready".into(),
            message: Msg("ready".into()),
        }).await.unwrap();

        // Non-matching topic.
        broker.tell(Publish {
            topic: "network/up".into(),
            message: Msg("up".into()),
        }).await.unwrap();

        tokio::task::yield_now().await;
        let msgs = s.ask(GetReceived).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].0, "ready");
    }

    #[tokio::test]
    async fn double_star_matches_nested() {
        let broker = setup().await;
        let s = sink().await;

        broker.ask(Subscribe {
            pattern: "aipe/**".into(),
            recipient: s.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.tell(Publish {
            topic: "aipe/123/log".into(),
            message: Msg("log line".into()),
        }).await.unwrap();

        tokio::task::yield_now().await;
        let msgs = s.ask(GetReceived).await.unwrap();
        assert_eq!(msgs.len(), 1);
    }

    #[tokio::test]
    async fn star_does_not_cross_separator() {
        let broker = setup().await;
        let s = sink().await;

        broker.ask(Subscribe {
            pattern: "aipe/*".into(),
            recipient: s.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.tell(Publish {
            topic: "aipe/123/log".into(),
            message: Msg("nested".into()),
        }).await.unwrap();

        tokio::task::yield_now().await;
        let msgs = s.ask(GetReceived).await.unwrap();
        assert_eq!(msgs.len(), 0);
    }

    #[tokio::test]
    async fn multiple_subscribers_share_arc() {
        let broker = setup().await;
        let s1 = sink().await;
        let s2 = sink().await;

        broker.ask(Subscribe {
            pattern: "topic".into(),
            recipient: s1.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.ask(Subscribe {
            pattern: "topic".into(),
            recipient: s2.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.tell(Publish {
            topic: "topic".into(),
            message: Msg("shared".into()),
        }).await.unwrap();

        tokio::task::yield_now().await;
        let m1 = s1.ask(GetReceived).await.unwrap();
        let m2 = s2.ask(GetReceived).await.unwrap();
        assert_eq!(m1.len(), 1);
        assert_eq!(m2.len(), 1);
        // Both point to the same allocation.
        assert!(Arc::ptr_eq(&m1[0], &m2[0]));
    }

    #[tokio::test]
    async fn unsubscribe() {
        let broker = setup().await;
        let s = sink().await;

        let id = broker.ask(Subscribe {
            pattern: "topic".into(),
            recipient: s.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.tell(Unsubscribe { id }).await.unwrap();

        broker.tell(Publish {
            topic: "topic".into(),
            message: Msg("gone".into()),
        }).await.unwrap();

        tokio::task::yield_now().await;
        let msgs = s.ask(GetReceived).await.unwrap();
        assert_eq!(msgs.len(), 0);
    }

    #[tokio::test]
    async fn exact_and_glob_both_receive() {
        let broker = setup().await;
        let exact_sink = sink().await;
        let glob_sink = sink().await;

        broker.ask(Subscribe {
            pattern: "system/ready".into(),
            recipient: exact_sink.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.ask(Subscribe {
            pattern: "system/*".into(),
            recipient: glob_sink.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        broker.tell(Publish {
            topic: "system/ready".into(),
            message: Msg("ready".into()),
        }).await.unwrap();

        tokio::task::yield_now().await;
        assert_eq!(exact_sink.ask(GetReceived).await.unwrap().len(), 1);
        assert_eq!(glob_sink.ask(GetReceived).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn dead_subscriber_cleaned_up() {
        let broker = setup().await;
        let s = sink().await;

        broker.ask(Subscribe {
            pattern: "topic".into(),
            recipient: s.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        // Kill the sink.
        s.stop_gracefully().await.unwrap();
        s.wait_for_shutdown().await;

        // Publish — should not panic, dead sub cleaned up.
        broker.tell(Publish {
            topic: "topic".into(),
            message: Msg("after death".into()),
        }).await.unwrap();

        // Publish again — subscription should be gone now.
        broker.tell(Publish {
            topic: "topic".into(),
            message: Msg("again".into()),
        }).await.unwrap();
    }
}
