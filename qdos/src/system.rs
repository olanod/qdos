use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Ready,
    Stopping,
    /// A time server has set the clock. Until then it can be wrong, but is never earlier than
    /// the image's date. Told once, and in the state from then on.
    ClockSet,
}
