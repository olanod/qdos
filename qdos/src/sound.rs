use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::apps::Grant;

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

impl From<Way> for Grant {
    fn from(way: Way) -> Grant {
        match way {
            Way::Microphone => Grant::Microphone,
            Way::Speaker => Grant::Speaker,
        }
    }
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

#[derive(Debug, PartialEq)]
pub struct NotAStream;

/// Of a node's name, as printed. A card's other nodes, such as its controls, are none.
impl FromStr for StreamId {
    type Err = NotAStream;

    fn from_str(name: &str) -> Result<StreamId, NotAStream> {
        let (card, rest) = name.strip_prefix("pcmC").and_then(|name| name.split_once('D')).ok_or(NotAStream)?;
        let (device, way) = match (rest.strip_suffix('c'), rest.strip_suffix('p')) {
            (Some(device), _) => (device, Way::Microphone),
            (_, Some(device)) => (device, Way::Speaker),
            _ => return Err(NotAStream),
        };
        let number = |digits: &str| digits.parse().map_err(|_| NotAStream);
        Ok(StreamId { card: number(card)?, device: number(device)?, way })
    }
}

/// An app is given every stream its grants allow, and chooses: the glasses' first,
/// unless it has a reason for another.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub id: StreamId,
    /// Its card's short name, such as `Pro`: letters, digits, `_` and `-`.
    pub name: String,
    /// The glasses it is part of, by their [`GlassesInfo::name`](crate::glasses::GlassesInfo).
    pub glasses: Option<String>,
}

/// The sound itself reaches an app only through descriptors.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// An app is sent it as [`Update::Sound`](crate::Update::Sound), with the
    /// stream's descriptor. One that is busy as it comes, as another process has it open,
    /// is not announced to the app until it comes again.
    Added(StreamInfo),
    /// Its card is gone. After lost events, one that is still there is `Added` again.
    Removed(StreamId),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_names_its_stream_and_no_other_does() {
        let id = |card, device, way| StreamId { card, device, way };
        for (name, stream) in [("pcmC0D0c", id(0, 0, Way::Microphone)), ("pcmC12D3p", id(12, 3, Way::Speaker))] {
            assert_eq!(name.parse(), Ok(stream));
            assert_eq!(stream.to_string(), name);
        }
        for not in
            ["card0", "controlC0", "timer", "pcmC0D0", "pcmC0c", "pcmCxD0c", "pcmC0D0cp", "pcmC0D0é", ""]
        {
            assert_eq!(not.parse::<StreamId>(), Err(NotAStream), "{not}");
        }
    }
}
