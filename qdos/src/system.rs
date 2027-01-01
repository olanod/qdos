use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Ready,
    Stopping,
    /// The device goes to sleep: whoever holds a display lets go of it at once. The apps stand still
    /// soon after, and go on where they were when it wakes, or if it can't sleep after all. What was
    /// plugged in goes and comes as ever. It isn't in the state.
    Sleeping,
    /// A time server has set the clock. Until then it can be wrong, but is never earlier than
    /// the image's date. Told once, and in the state from then on: not when it is set again,
    /// which can be backwards. It may never come, as without a network, though the clock may
    /// be right: don't wait for it for ever.
    ClockSet,
}
