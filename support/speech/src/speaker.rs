//! What the shell and the process that speaks, `speaker`, say to each other over a conduit: the shell
//! gives it a text, and hears how far that is. The sound itself never crosses.
//!
//! One text is said at a time: a newer one cuts the older. Of each it hears that its sound begins, unless
//! that never does, and then once how it ended. By then the process has closed its stream to the speakers:
//! only what the sound server and the device still hold sounds on, for a moment.

use std::fmt;

use conduits::{Conduit, Message};
use serde::{Deserialize, Serialize};

/// The most characters of a [`Text`]: about a minute.
pub const TEXT_MAX: usize = 1000;

/// The shell's end.
pub type ShellEnd = Conduit<ToSpeaker, FromSpeaker>;
/// The end of the process that speaks.
pub type SpeakerEnd = Conduit<FromSpeaker, ToSpeaker>;

/// What the shell asks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToSpeaker {
    /// Say this from now on. Each has an id of its own.
    Say { id: u32, voice: Voice, text: Text },
    /// Be silent. Changes nothing if it is already.
    Stop,
}

impl Message for ToSpeaker {
    /// The longest, a `Say`: two tags, an id of five bytes, and a text with a length of two.
    const MAX_LEN: usize = 2 + 5 + 2 + 4 * TEXT_MAX;
}

/// A text to say, of at most [`TEXT_MAX`] characters: whatever an app sent, in lines or not. The one that
/// speaks makes of it what can be said. Its `Debug` doesn't tell it, so that no log does.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Text(String);

impl Text {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Text {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text.chars().count() > TEXT_MAX { Err("a text that is too long") } else { Ok(Self(text)) }
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Text(..)")
    }
}

/// How far the text with this id is.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FromSpeaker {
    pub id: u32,
    pub said: Said,
}

impl Message for FromSpeaker {
    /// An id of five bytes and a tag.
    const MAX_LEN: usize = 5 + 1;
}

/// How far a text is: all but the first are its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Said {
    /// Its sound begins now.
    Begun,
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
        assert!(Text::try_from("x".repeat(TEXT_MAX + 1)).is_err());
        let text = Text::try_from("\u{10000}".repeat(TEXT_MAX)).unwrap();
        let say = ToSpeaker::Say { id: u32::MAX, voice: Voice::Thin, text };
        assert_eq!(encode(&say).unwrap().len(), ToSpeaker::MAX_LEN);
        for ask in [say, ToSpeaker::Stop] {
            assert_eq!(decode(&encode(&ask).unwrap()), Ok(ask));
        }
        let longest = FromSpeaker { id: u32::MAX, said: Said::Refused };
        assert_eq!(encode(&longest).unwrap().len(), FromSpeaker::MAX_LEN);
        for said in [Said::Begun, Said::Spoken, Said::Cut, Said::Refused] {
            let answer = FromSpeaker { id: 7, said };
            assert_eq!(decode(&encode(&answer).unwrap()), Ok(answer));
        }
    }
}
