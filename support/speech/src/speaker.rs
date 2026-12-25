//! What the shell and the process that speaks, `speaker`, say to each other over a conduit: the shell
//! gives it a text, and hears once that is said, or why not. The sound itself never crosses.
//!
//! One text is said at a time: a newer one cuts the older. Each has one [`FromSpeaker`], and once that
//! has come it is silent: the shell may then open a microphone.

use conduits::{Conduit, Message};
use serde::{Deserialize, Serialize};

use crate::{LINE_MAX, Line};

/// The shell's end.
pub type ShellEnd = Conduit<ToSpeaker, FromSpeaker>;
/// The end of the process that speaks.
pub type SpeakerEnd = Conduit<FromSpeaker, ToSpeaker>;

/// What the shell asks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToSpeaker {
    /// Say this from now on. Each has an id of its own.
    Say { id: u32, voice: Voice, text: Line },
    /// Be silent. Changes nothing if it is already.
    Stop,
}

impl Message for ToSpeaker {
    /// The longest, a `Say`: two tags, an id of five bytes, and a line with a length of two.
    const MAX_LEN: usize = 2 + 5 + 2 + LINE_MAX;
}

/// What came of the text with this id.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FromSpeaker {
    pub id: u32,
    pub said: Said,
}

impl Message for FromSpeaker {
    /// An id of five bytes and a tag.
    const MAX_LEN: usize = 5 + 1;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Said {
    /// All of it.
    Spoken,
    /// Not to its end: the shell had it stop, or has another, or the sound failed.
    Cut,
    /// None of it: it is too long, or there is nothing to say in it, or no model or speaker to say it.
    Refused,
}

/// A voice: all are grown-ups'.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Voice {
    /// A woman.
    Plain,
    /// The same, slower in her melody and lower.
    Calm,
    /// A man, light and quick.
    Light,
    /// A big body, with a second voice below its own.
    Deep,
    /// Not quite a human: out of a small box.
    Thin,
}

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::{decode, encode};

    #[test]
    fn messages_come_back_as_they_went() {
        let say = ToSpeaker::Say { id: u32::MAX, voice: Voice::Thin, text: Line::new(&"x".repeat(LINE_MAX)).unwrap() };
        assert_eq!(encode(&say).unwrap().len(), ToSpeaker::MAX_LEN);
        for ask in [say, ToSpeaker::Stop] {
            assert_eq!(decode(&encode(&ask).unwrap()), Ok(ask));
        }
        let longest = FromSpeaker { id: u32::MAX, said: Said::Refused };
        assert_eq!(encode(&longest).unwrap().len(), FromSpeaker::MAX_LEN);
        for said in [Said::Spoken, Said::Cut, Said::Refused] {
            let answer = FromSpeaker { id: 7, said };
            assert_eq!(decode(&encode(&answer).unwrap()), Ok(answer));
        }
    }
}
