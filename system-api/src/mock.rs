use std::collections::{HashSet, VecDeque};
use std::io;

use conduits::Channel;

use crate::msg::{ClientMsg, Envelope, Msg, ServerMsg};

/// Handler that produces a response for a given publish.
type PublishHandler = Box<dyn FnMut(&Envelope) -> Option<ServerMsg> + Send>;

/// Handler that fires on an interval.
type IntervalHandler = Box<dyn FnMut(&IntervalContext) -> Option<Envelope> + Send>;

/// Context passed to interval callbacks.
pub struct IntervalContext<'a> {
    /// How many times this specific interval has fired.
    pub tick: usize,
    /// Total `recv` calls since the mock was created.
    pub total_recv: usize,
    /// Currently active subscription patterns.
    pub subscriptions: &'a HashSet<String>,
    /// Read-only view of all sent messages.
    pub sent: &'a [ClientMsg],
}

struct Interval {
    every: usize,
    handler: IntervalHandler,
    fires: usize,
}

/// A reusable mock transport. Configure once, use across many test sequences.
///
/// - Subscribes/unsubscribes are auto-acked and tracked.
/// - Events live in a reusable sequence with a cursor — call `reset()` to replay.
/// - `loop_events` makes the cursor wrap around instead of stopping.
/// - `push()` injects events at runtime for dynamic scenarios.
/// - Publish handlers fire on every publish and can queue responses.
/// - Interval handlers fire every N recv calls with full context.
///
/// ```rust,no_run
/// use qdos_system_api::{mock::MockTransport, Transport};
/// use qdos_system_api::{Envelope, device};
///
/// # async fn example() -> std::io::Result<()> {
/// let mut client = MockTransport::builder()
///     .event("device.added", device::Event::Added(device::Info {
///         path: "/dev/sda".into(),
///         modalias: None,
///         subsystem: None,
///         devname: None,
///     }))
///     .on_interval(3, |ctx| {
///         Some(Envelope::new(
///             "device.changed",
///             device::Event::Changed(device::Info {
///                 path: format!("/dev/sensor{}", ctx.tick),
///                 modalias: None,
///                 subsystem: None,
///                 devname: None,
///             }),
///         ))
///     })
///     .build();
///
/// client.subscribe("device.*").await?;
/// # Ok(())
/// # }
/// ```
pub struct MockTransport {
    /// Auto-ack subscribe/unsubscribe messages.
    auto_ack: bool,
    /// Active subscription patterns.
    pub subscriptions: HashSet<String>,
    /// Reusable event sequence.
    events: Vec<Envelope>,
    /// Current position in the event sequence.
    cursor: usize,
    /// Wrap cursor to 0 when exhausted instead of returning None.
    loop_events: bool,
    /// Handlers invoked when a `Publish` message is sent.
    publish_handlers: Vec<PublishHandler>,
    /// Interval-based event generators.
    intervals: Vec<Interval>,
    /// Total recv calls.
    total_recv: usize,
    /// Priority queue — pushed events and handler responses drain first.
    pending: VecDeque<ServerMsg>,
    /// Log of all sent `ClientMsg`s for assertions.
    pub sent: Vec<ClientMsg>,
}

impl MockTransport {
    pub fn builder() -> MockBuilder {
        MockBuilder::default()
    }

    /// Reset the event cursor to the beginning, allowing the same sequence
    /// to be consumed again.
    pub fn reset(&mut self) {
        self.cursor = 0;
    }

    /// Inject an event at runtime. It will be delivered before the next
    /// event from the configured sequence.
    pub fn push(&mut self, topic: &str, msg: impl Into<Msg>) {
        self.pending
            .push_back(ServerMsg::Delivery(Envelope::new(topic, msg.into())));
    }

    /// Inject a raw `ServerMsg` into the pending queue.
    pub fn push_raw(&mut self, msg: ServerMsg) {
        self.pending.push_back(msg);
    }

    fn next_event(&mut self) -> Option<ServerMsg> {
        if self.cursor >= self.events.len() {
            if self.loop_events && !self.events.is_empty() {
                self.cursor = 0;
            } else {
                return None;
            }
        }
        let envelope = self.events[self.cursor].clone();
        self.cursor += 1;
        Some(ServerMsg::Delivery(envelope))
    }

    fn run_intervals(&mut self) {
        // Build context with borrows that don't conflict with `intervals`.
        let ctx_subscriptions = &self.subscriptions;
        let ctx_sent = &self.sent;
        let total_recv = self.total_recv;

        for interval in &mut self.intervals {
            if total_recv > 0 && total_recv.is_multiple_of(interval.every) {
                let ctx = IntervalContext {
                    tick: interval.fires,
                    total_recv,
                    subscriptions: ctx_subscriptions,
                    sent: ctx_sent,
                };
                if let Some(envelope) = (interval.handler)(&ctx) {
                    self.pending.push_back(ServerMsg::Delivery(envelope));
                }
                interval.fires += 1;
            }
        }
    }
}

impl Channel for MockTransport {
    type Send = ClientMsg;
    type Recv = ServerMsg;

    async fn send(&mut self, msg: &ClientMsg) -> io::Result<()> {
        self.sent.push(msg.clone());

        match msg {
            ClientMsg::Subscribe { pattern } if self.auto_ack => {
                self.subscriptions.insert(pattern.clone());
                self.pending.push_back(ServerMsg::Ack);
            }
            ClientMsg::Unsubscribe { pattern } if self.auto_ack => {
                self.subscriptions.remove(pattern);
                self.pending.push_back(ServerMsg::Ack);
            }
            ClientMsg::Publish(envelope) => {
                for handler in &mut self.publish_handlers {
                    if let Some(response) = handler(envelope) {
                        self.pending.push_back(response);
                    }
                }
            }
            ClientMsg::SetContext { space } if self.auto_ack => {
                self.pending.push_back(ServerMsg::ContextSet(*space));
            }
            _ => {}
        }

        Ok(())
    }

    async fn recv(&mut self) -> io::Result<Option<ServerMsg>> {
        self.total_recv += 1;

        // Run interval handlers.
        self.run_intervals();

        // Pending messages (acks, handler responses, pushed events, interval events) drain first.
        if let Some(msg) = self.pending.pop_front() {
            return Ok(Some(msg));
        }

        // Then advance through the reusable event sequence.
        Ok(self.next_event())
    }
}

/// Builder for constructing a [`MockTransport`].
pub struct MockBuilder {
    auto_ack: bool,
    events: Vec<Envelope>,
    loop_events: bool,
    publish_handlers: Vec<PublishHandler>,
    intervals: Vec<Interval>,
}

impl Default for MockBuilder {
    fn default() -> Self {
        Self {
            auto_ack: true,
            events: Vec::new(),
            loop_events: false,
            publish_handlers: Vec::new(),
            intervals: Vec::new(),
        }
    }
}

impl MockBuilder {
    /// Disable automatic acking of subscribe/unsubscribe.
    /// You'll need to manually `push_raw(ServerMsg::Ack)` for each one.
    pub fn no_auto_ack(mut self) -> Self {
        self.auto_ack = false;
        self
    }

    /// Add an event to the reusable sequence.
    pub fn event(mut self, topic: &str, msg: impl Into<Msg>) -> Self {
        self.events.push(Envelope::new(topic, msg.into()));
        self
    }

    /// Make the event sequence loop forever instead of returning None at the end.
    pub fn loop_events(mut self) -> Self {
        self.loop_events = true;
        self
    }

    /// Register a handler called on every `Publish`.
    /// If it returns `Some(msg)`, that msg is queued for the next recv.
    pub fn on_publish(
        mut self,
        handler: impl FnMut(&Envelope) -> Option<ServerMsg> + Send + 'static,
    ) -> Self {
        self.publish_handlers.push(Box::new(handler));
        self
    }

    /// Register a callback that fires every `every_n_recv` calls to `recv`.
    ///
    /// The callback receives an [`IntervalContext`] with the tick count,
    /// total recv calls, active subscriptions, and sent log.
    /// Return `Some(envelope)` to queue an event, or `None` to skip.
    pub fn on_interval(
        mut self,
        every_n_recv: usize,
        handler: impl FnMut(&IntervalContext) -> Option<Envelope> + Send + 'static,
    ) -> Self {
        self.intervals.push(Interval {
            every: every_n_recv,
            handler: Box::new(handler),
            fires: 0,
        });
        self
    }

    pub fn build(self) -> MockTransport {
        MockTransport {
            auto_ack: self.auto_ack,
            subscriptions: HashSet::new(),
            events: self.events,
            cursor: 0,
            loop_events: self.loop_events,
            publish_handlers: self.publish_handlers,
            intervals: self.intervals,
            total_recv: 0,
            pending: VecDeque::new(),
            sent: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Transport;
    use crate::msg::H3Cell;

    #[tokio::test]
    async fn set_context_auto_ack() {
        let mut mock = MockTransport::builder().build();
        let cell = H3Cell(0x8a2a1072b59ffff);
        let result = mock.set_context(cell).await.unwrap();
        assert_eq!(result, cell);
    }

    #[tokio::test]
    async fn set_context_no_auto_ack_requires_manual() {
        let mut mock = MockTransport::builder().no_auto_ack().build();
        let cell = H3Cell(0x8a2a1072b59ffff);

        // Manually queue the ContextSet response
        mock.push_raw(ServerMsg::ContextSet(cell));

        let result = mock.set_context(cell).await.unwrap();
        assert_eq!(result, cell);
    }

    #[tokio::test]
    async fn subscribe_tracks_pattern() {
        let mut mock = MockTransport::builder().build();
        mock.subscribe("aipe/**").await.unwrap();
        assert!(mock.subscriptions.contains("aipe/**"));

        mock.unsubscribe("aipe/**").await.unwrap();
        assert!(!mock.subscriptions.contains("aipe/**"));
    }

    #[tokio::test]
    async fn publish_handler_fires() {
        let mut mock = MockTransport::builder()
            .on_publish(|env| {
                if env.topic == "aipe/request" {
                    Some(ServerMsg::Delivery(Envelope::new(
                        "aipe/response",
                        crate::msg::aipe::Msg::Response(crate::msg::aipe::Response::Deleted),
                    )))
                } else {
                    None
                }
            })
            .build();

        mock.publish(
            "aipe/request",
            Msg::Aipe(crate::msg::aipe::Msg::Request(
                crate::msg::aipe::Request::List(None),
            )),
        )
        .await
        .unwrap();

        let resp = mock.recv_msg().await.unwrap().unwrap();
        assert_eq!(resp.topic, "aipe/response");
    }
}
