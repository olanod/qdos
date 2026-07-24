//! Event pump: the single choke point translating supervisor/node happenings
//! into the stable `aipe::Event` contract on the space-local broker.
//!
//! The router thread and async methods both push `(topic, event)` through an
//! unbounded tokio channel (`send` is sync and runtime-independent, so it is
//! safe from the `on_tick` closure); one tokio task owns the kameo `tell`.
//! Topic table mirrors the retired `aipex_relay` exactly: `aipe/created`,
//! `aipe/removed`, per-aipe `aipe/{id}/log|exec|emit`.

use qdos_system_api::Envelope;
use qdos_system_api::msg::aipe;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::BrokerRef;

pub(super) type EventTx = UnboundedSender<(String, aipe::Event)>;

pub(super) fn channel() -> (EventTx, UnboundedReceiver<(String, aipe::Event)>) {
    unbounded_channel()
}

/// Spawn the pump task on the tokio runtime. Ends when every `EventTx` clone
/// is dropped (supervisor + router thread gone).
pub(super) fn spawn_pump(broker: BrokerRef, mut rx: UnboundedReceiver<(String, aipe::Event)>) {
    tokio::spawn(async move {
        while let Some((topic, event)) = rx.recv().await {
            let envelope = Envelope::new(&topic, aipe::Msg::Event(event));
            let _ = broker
                .tell(qdos_broker::Publish { topic, message: envelope })
                .try_send();
        }
    });
}

pub(super) fn emit(tx: &EventTx, topic: impl Into<String>, event: aipe::Event) {
    let _ = tx.send((topic.into(), event));
}
