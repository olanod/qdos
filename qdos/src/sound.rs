use std::fmt;

use serde::{Deserialize, Serialize};

/// One way of a sound device, where the kernel numbers it. Printed, it is its node's
/// name in `/dev/snd`: `pcmC0D0c`, or with a `p` at the end for a speaker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamId {
    pub card: u32,
    pub device: u32,
    pub way: Way,
}

/// What an app does with a stream, and the grant it needs for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Way {
    Microphone,
    Speaker,
}

impl fmt::Display for StreamId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let way = match self.way {
            Way::Microphone => 'c',
            Way::Speaker => 'p',
        };
        write!(f, "pcmC{}D{}{way}", self.card, self.device)
    }
}

/// An app is given every stream its grants allow, and chooses: the glasses' first,
/// unless it has a reason for another.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub id: StreamId,
    /// The card's short name, such as `Pro`: letters, digits, `_` and `-`.
    pub card: String,
    /// The glasses it is part of, by their [`GlassesInfo::name`](crate::glasses::GlassesInfo).
    pub glasses: Option<String>,
}

/// The sound itself reaches an app only through descriptors.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// An app is sent it as [`Update::Sound`](crate::Update::Sound), with the
    /// stream's descriptor.
    Added(StreamInfo),
    /// Its card is gone. After lost events, one that is still there is `Added` again.
    Removed(StreamId),
}
