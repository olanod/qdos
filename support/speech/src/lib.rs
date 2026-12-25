//! What the shell and the process that hears, `voice`, say to each other over a conduit ([`speaker`]
//! has what it says to the one that speaks): the shell asks it to listen, and gets what was said as text. The sound
//! itself never crosses.
//!
//! The shell gives each [`ToVoice::Listen`] an id, and every answer carries it. It goes on over any
//! silence, until the shell ends it or it can't go on, and gives what is said sentence by sentence:
//! levels, the words so far, and the text as a [`Heard::Sentence`], in the order they were spoken. The
//! microphone stays open meanwhile. [`Heard::Ended`] comes once, and nothing with that id after it.
//! One `Listen` runs at a time: a newer one ends the older as [`Stopped::Cancelled`].
//! There is no hello, as both ends come in one image.
//!
//! The process that hears runs a model over what a microphone picks up, so the shell
//! trusts it no further than a device: each message is bounded, and its text checked
//! as it is decoded ([`Line`]). How often they come is only the sender's promise.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod speaker;

use std::{fmt, time::Duration};

use conduits::{Conduit, Message, is_hidden};
use serde::{Deserialize, Serialize};

/// The shell's end.
pub type ShellEnd = Conduit<ToVoice, FromVoice>;
/// The end of the process that hears.
pub type VoiceEnd = Conduit<FromVoice, ToVoice>;

/// The least sound between two levels, and between two times the words so far. By the clock
/// they can come later, and levels several at once, while words or the text are written.
pub const LEVEL_EVERY: Duration = Duration::from_millis(100);
pub const WORDS_EVERY: Duration = Duration::from_secs(1);

/// The longest [`Line`], in bytes: 20 s of quick speech are some 400.
pub const LINE_MAX: usize = 2048;

/// What the shell asks.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToVoice {
    /// Listen from now on. A pause ends a sentence, and not the `Listen`.
    Listen { id: u32, language: Language },
    /// End the sentence here, as if the pause had come, and listen on, in this language. Each has
    /// its [`Heard::Next`]. Changes nothing if `id` ended already, or is to finish.
    Next { id: u32, language: Language },
    /// Stop now, and write what was said until now. Changes nothing if `id` ended already.
    Finish { id: u32 },
    /// Stop, and forget the sentence that is not written yet. Changes nothing if `id` ended already.
    Cancel { id: u32 },
}

impl Message for ToVoice {
    /// The longest, a `Listen` or `Next`: its tag, an id of five bytes and a language.
    const MAX_LEN: usize = 1 + 5 + 2;
}

/// What the process that hears answers to the `Listen` of the same id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FromVoice {
    pub id: u32,
    pub heard: Heard,
}

impl Message for FromVoice {
    /// The longest, a sentence: an id of five bytes, two tags, and a line with a length of two.
    const MAX_LEN: usize = 5 + 2 + 2 + LINE_MAX;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Heard {
    /// How loud it is, from 0 to 255: at most one each [`LEVEL_EVERY`] of sound, in silence too and
    /// while a sentence is written. The first says that the microphone is open.
    Level(u8),
    /// The words so far of the sentence that is not written yet, instead of those before, each
    /// [`WORDS_EVERY`] or less often: later ones may change any of them, and a slow or busy
    /// processor leaves them out, as it does all later ones of a sentence once they take too long
    /// to write.
    Words(Line),
    /// The sentence is over, by a pause or as it is too long, and this is its text, which nothing
    /// changes any more, or none if no word was made out. There is one for each that had `Words`, and
    /// what comes after it is of the next.
    Sentence(Option<Line>),
    /// The answer to a [`ToVoice::Next`]: the sentences said before it have all come, and what comes
    /// after this is of its language. Each has one, unless the `Listen` ends before.
    Next,
    /// The microphone is closed, and the last sentence is being written, which can take seconds.
    Closed,
    /// Nothing more comes, and the microphone is closed: as the shell had it finish, or why else.
    Ended(Result<(), Stopped>),
}

/// Why a `Listen` ended before the shell had it finish.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Stopped {
    /// The shell cancelled it, or asked for another.
    Cancelled,
    /// There is no microphone, or it went away.
    NoMicrophone,
    /// Sound was lost, or too much waits, as the processor had no time for it. What was heard before
    /// that is written.
    Behind,
    /// There is no model for the language, or its files are not the right ones.
    NoModel,
    /// There is no model at all, or none of the revisions that are looked for.
    NotSetUp,
}

/// A language, by its two letters in ISO 639-1. Any two letters are one here: which
/// have a model is for the process that hears to know, so a new one changes no
/// message.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "[u8; 2]")]
pub struct Language([u8; 2]);

impl Language {
    pub const ENGLISH: Self = Self(*b"en");
    pub const SPANISH: Self = Self(*b"es");
}

impl TryFrom<[u8; 2]> for Language {
    type Error = &'static str;

    fn try_from(letters: [u8; 2]) -> Result<Self, Self::Error> {
        match letters.iter().all(u8::is_ascii_lowercase) {
            true => Ok(Self(letters)),
            false => Err("a language is two small letters"),
        }
    }
}

impl fmt::Debug for Language {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0.escape_ascii())
    }
}

/// One line of text, of at most [`LINE_MAX`] bytes, with something to see in it and
/// nothing hidden ([`is_hidden`]). Neither its `Debug` nor its error tells the text, so
/// that no log does.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Line(String);

impl Line {
    /// The line that `text` makes: each run of blanks and hidden characters is one space,
    /// and what goes over the limit is cut off. `None` if there is nothing to see.
    pub fn new(text: &str) -> Option<Self> {
        let words = text.split(|c: char| c.is_whitespace() || is_hidden(c)).filter(|word| !word.is_empty());
        let mut line = words.collect::<Vec<_>>().join(" ");
        // Longer than a model makes of what it may hear, so the cut can be inside a word.
        line.truncate(line.floor_char_boundary(LINE_MAX));
        line.truncate(line.trim_end().len());
        Self::try_from(line).ok()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Line {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        // The joiners, the fillers of Korean, the empty braille and the selector of emoji show
        // nothing by themselves.
        let blank = |c: char| {
            let fillers = matches!(c, '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}');
            c.is_whitespace() || fillers || matches!(c, '\u{200c}' | '\u{200d}' | '\u{2800}' | '\u{fe0f}')
        };
        if text.len() > LINE_MAX {
            Err("a line that is too long")
        } else if text.contains(is_hidden) {
            Err("a line with a hidden character")
        } else if text.chars().all(blank) {
            Err("a line with nothing to see")
        } else {
            Ok(Self(text))
        }
    }
}

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Line(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::{Datagram, decode, encode};

    fn line(text: &str) -> Line {
        Line::try_from(text.to_owned()).unwrap()
    }

    fn answer(heard: Heard) -> FromVoice {
        FromVoice { id: u32::MAX, heard }
    }

    #[test]
    fn the_longest_messages_are_the_limit() {
        let longest = answer(Heard::Sentence(Some(line(&"x".repeat(LINE_MAX)))));
        assert_eq!(encode(&longest).unwrap().len(), FromVoice::MAX_LEN);
        assert!(Datagram::new(&longest).is_ok());
        let longest = ToVoice::Next { id: u32::MAX, language: Language::SPANISH };
        assert_eq!(encode(&longest).unwrap().len(), ToVoice::MAX_LEN);
        assert!(Datagram::new(&longest).is_ok());
    }

    #[test]
    fn messages_come_back_as_they_went() {
        let text = line("¿Qué hora es? 時計");
        let heard = [
            Heard::Level(255),
            Heard::Words(text.clone()),
            Heard::Sentence(Some(text)),
            Heard::Sentence(None),
            Heard::Next,
            Heard::Closed,
            Heard::Ended(Ok(())),
            Heard::Ended(Err(Stopped::Cancelled)),
            Heard::Ended(Err(Stopped::NoMicrophone)),
            Heard::Ended(Err(Stopped::Behind)),
            Heard::Ended(Err(Stopped::NoModel)),
            Heard::Ended(Err(Stopped::NotSetUp)),
        ];
        for message in heard.map(answer) {
            assert_eq!(decode(&encode(&message).unwrap()), Ok(message));
        }
        let language = Language::ENGLISH;
        let (listen, next) = (ToVoice::Listen { id: 7, language }, ToVoice::Next { id: 7, language });
        for message in [listen, next, ToVoice::Finish { id: 7 }, ToVoice::Cancel { id: 7 }] {
            assert_eq!(decode(&encode(&message).unwrap()), Ok(message));
        }
    }

    /// Texts and languages that a sender's `Line` or `Language` would refuse are refused
    /// as they are decoded too.
    #[test]
    fn what_breaks_the_rules_does_not_decode() {
        // As `Line` and `Language` encode, but with nothing checked.
        let text = |text: &str| decode::<Line>(&encode(&text).unwrap());
        assert_eq!(text("a line"), Ok(line("a line")));
        // Nothing to see, and what is hidden: `conduits` tests its whole list.
        for bad in
            ["", " ", "\u{a0}", "\u{200d}", "two\nlines", "\u{1b}[2J", "a\u{2028}b", "\u{202e}abc", "a\u{e0061}"]
        {
            assert!(text(bad).is_err(), "{bad:?}");
        }
        assert!(text(&"x".repeat(LINE_MAX)).is_ok());
        assert!(text(&"x".repeat(LINE_MAX + 1)).is_err());
        assert!(decode::<Line>(&[2, 0xc3, 0x28]).is_err(), "not UTF-8");
        assert_eq!(decode(b"en"), Ok(Language::ENGLISH));
        assert_eq!(format!("{:?}", Language::ENGLISH), "en");
        for bad in [b"EN", b"e ", b"\0\0", b"\xc3\xb1"] {
            assert!(decode::<Language>(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn any_text_makes_a_line_that_fits() {
        let made = |text: &str| Line::new(text).map(|line| line.as_str().to_owned());
        assert_eq!(made("  one\n two\u{2028}\tthree\u{202e} "), Some("one two three".to_owned()));
        assert_eq!(made(" \n\0 "), None);
        assert_eq!(made("\u{200d} \u{3164}\u{fe0f}\u{115f}\u{1160}\u{ffa0}\u{2800}"), None);
        assert_eq!(made(&"eight888 ".repeat(300)), Some("eight888 ".repeat(300)[..LINE_MAX].to_owned()));
        // The cut falls behind a space.
        assert_eq!(made(&"sixteen bytes16 ".repeat(300)), Some("sixteen bytes16 ".repeat(128).trim_end().to_owned()));
        // Characters of three bytes, 682 of which fit.
        assert_eq!(made(&"時".repeat(1000)), Some("時".repeat(682)));
    }

    #[test]
    fn a_text_is_told_to_no_log() {
        let message = answer(Heard::Sentence(Some(line("secret"))));
        assert!(!format!("{message:?}").contains("secret"));
        let error = decode::<Line>(&encode(&"secret\n").unwrap()).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("secret"));
    }

    /// Arbitrary datagrams, from a fixed seed: decoding them never panics.
    #[test]
    fn arbitrary_bytes_never_panic() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            // xorshift64
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut decoded = 0;
        for _ in 0..100_000 {
            let len = next() as usize % 24;
            // Small values half of the time, so that tags and lengths are often valid.
            let mask = if next() % 2 == 0 { 0x07 } else { 0xff };
            let bytes: Vec<u8> = (0..len).map(|_| next() as u8 & mask).collect();
            decoded += usize::from(decode::<FromVoice>(&bytes).is_ok());
            let _ = decode::<ToVoice>(&bytes);
        }
        assert!(decoded > 100, "only {decoded} inputs decoded: the generator misses the valid ones");
    }
}
