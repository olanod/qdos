//! What the shell and the process that speaks, `speaker`, say to each other over a conduit: the shell
//! gives it a text, and hears how far that is. The sound itself never crosses.
//!
//! A sound may take longer to make than to hear. So the process can make that of a text ahead and keep it
//! ([`ToSpeaker::Keep`]), and on a device, where one made meanwhile would hold up the frames, it says no other.
//!
//! One text is said at a time: a newer one, or a [`Sign`], cuts the older. Of each it hears that its sound
//! begins, unless that never does, and then once how it ended. By then the process has closed its stream to the
//! speakers: only what the sound server and the device still hold sounds on, for a moment.

use std::fmt;

use conduits::{Conduit, Message};
use serde::{Deserialize, Serialize};

/// The most characters of a [`Text`]: about a minute.
pub const TEXT_MAX: usize = 1000;
/// And of one to [keep](ToSpeaker::Keep): some seven seconds. A device can take half a minute to make those, and then
/// makes no other.
pub const KEEP_MAX: usize = 120;
/// The most bytes of the name of an [`App`].
pub const APP_MAX: usize = 32;

/// The shell's end.
pub type ShellEnd = Conduit<ToSpeaker, FromSpeaker>;
/// The end of the process that speaks.
pub type SpeakerEnd = Conduit<FromSpeaker, ToSpeaker>;

/// What the shell asks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToSpeaker {
    /// Say this from now on. Each has an id of its own.
    Say { id: u32, what: Utterance },
    /// Be silent. Changes nothing if it is already.
    Stop,
    /// Play this, without a word, in place of what is said. Its id is of those of `Say`, and it is answered as one.
    Sign { id: u32, sign: Sign },
    /// Make the sound of this, of at most [`KEEP_MAX`] characters, and keep it, for when it is to be said. Its id is
    /// of those of `Keep` alone. One is made after the other, beside what is said, and each is answered once, by
    /// [`FromSpeaker::Kept`].
    Keep { id: u32, what: Utterance },
}

impl Message for ToSpeaker {
    /// The longest, a `Say` or a `Keep`: two tags, an id of five bytes, a name with a length of one, and a text with
    /// one of two.
    const MAX_LEN: usize = 2 + 5 + 1 + APP_MAX + 2 + 4 * TEXT_MAX;
}

/// What the device says of itself by a sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sign {
    /// It begins, or wakes. The speakers may be of glasses that are there only just, and so it waits a few seconds for
    /// them. Later it isn't played.
    On,
    /// It is about to end, or to sleep.
    Off,
}

/// A text in a voice, and the app that it is of: what is kept for one is not there for another.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Utterance {
    pub app: App,
    pub voice: Voice,
    pub text: Text,
}

/// The name of an app, or how it begins if it is longer than [`APP_MAX`]: on a device none is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct App(String);

impl App {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for App {
    fn from(name: &str) -> Self {
        Self(name.get(..name.floor_char_boundary(APP_MAX)).unwrap_or_default().to_owned())
    }
}

impl TryFrom<String> for App {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        if name.len() > APP_MAX { Err("a name that is too long") } else { Ok(Self(name)) }
    }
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

/// What the shell hears.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum FromSpeaker {
    /// How far the text to say, or the sign, with this id is.
    Said { id: u32, said: Said },
    /// Whether the sound of the text to keep with this id is there now.
    Kept { id: u32, kept: Kept },
}

impl Message for FromSpeaker {
    /// Two tags and an id of five bytes.
    const MAX_LEN: usize = 2 + 5;
}

/// Whether the sound of a text is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kept {
    /// It is there now.
    Yes,
    /// It is longer than any that is: of more than [`KEEP_MAX`] characters, or far longer said than written.
    TooLong,
    /// Nor will it be: there is nothing to say in it, or nothing to make it, or too much waits for that.
    No,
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
    /// None of it: on this device a text is said only once its sound is kept, and this one's isn't.
    NotKept,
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
        assert!(App::try_from("x".repeat(APP_MAX + 1)).is_err());
        let app = App::from(&*"\u{10000}".repeat(APP_MAX));
        let say = ToSpeaker::Say { id: u32::MAX, what: Utterance { app, voice: Voice::Thin, text } };
        assert_eq!(encode(&say).unwrap().len(), ToSpeaker::MAX_LEN);
        let text = Text::try_from("Hello".to_owned()).unwrap();
        let keep = ToSpeaker::Keep { id: 7, what: Utterance { app: "notes".into(), voice: Voice::Calm, text } };
        let signs = [Sign::On, Sign::Off].map(|sign| ToSpeaker::Sign { id: u32::MAX, sign });
        for ask in [say, ToSpeaker::Stop, keep].into_iter().chain(signs) {
            assert_eq!(decode(&encode(&ask).unwrap()), Ok(ask));
        }
        let said = [Said::Begun, Said::Spoken, Said::Cut, Said::Refused, Said::NotKept];
        let said = said.map(|said| FromSpeaker::Said { id: u32::MAX, said });
        let kept = [Kept::Yes, Kept::TooLong, Kept::No].map(|kept| FromSpeaker::Kept { id: u32::MAX, kept });
        for answer in said.into_iter().chain(kept) {
            let bytes = encode(&answer).unwrap();
            assert_eq!((bytes.len(), decode(&bytes)), (FromSpeaker::MAX_LEN, Ok(answer)));
        }
    }
}
