use rkyv::Archive;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub enum Msg {
    Event(Event),
}

impl From<Event> for Msg {
    fn from(e: Event) -> Self {
        Self::Event(e)
    }
}

#[derive(Clone, Debug, PartialEq, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub enum Event {
    Ready,
    Stopping,
}
