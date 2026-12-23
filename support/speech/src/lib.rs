//! What the shell and the process that hears, `voice`, say to each other over a
//! conduit: the shell asks it to listen, and gets what was said as text. The sound
//! itself never crosses.
//!
//! The shell gives each [`ToVoice::Listen`] an id, and every answer carries it. First
//! come levels and the words so far, then one [`Heard::Text`] or [`Heard::Ended`], and
//! nothing with that id after it. One `Listen` runs at a time: a newer one ends the
//! older as [`Why::Cancelled`].
//!
//! The process that hears runs a model over what a microphone picks up, so the shell
//! trusts it no further than a device: each message is bounded, and its text checked
//! as it is decoded ([`Line`]). How often they come is only the sender's promise.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{fmt, time::Duration};

use conduits::{Conduit, Message};
use serde::{Deserialize, Serialize};

/// The shell's end.
pub type ShellEnd = Conduit<ToVoice, FromVoice>;
/// The end of the process that hears.
pub type VoiceEnd = Conduit<FromVoice, ToVoice>;

/// The longest one `Listen` hears: then it ends, with the text of what it has.
pub const LISTEN_MAX: Duration = Duration::from_secs(20);

/// The longest [`Line`], in bytes: 20 s of quick speech are some 400.
pub const LINE_MAX: usize = 2048;

/// What the shell asks.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToVoice {
    /// Listen now, until the speaker pauses.
    Listen { id: u32, language: Language },
    /// Stop, and forget what was heard. Changes nothing if `id` ended already.
    Cancel { id: u32 },
}

impl Message for ToVoice {
    /// The longest, a `Listen`: its tag, an id of five bytes and a language.
    const MAX_LEN: usize = 1 + 5 + 2;
}

/// What the process that hears answers to the `Listen` of the same id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FromVoice {
    pub id: u32,
    pub heard: Heard,
}

impl Message for FromVoice {
    /// The longest, a line: an id of five bytes, a tag, and a length of two.
    const MAX_LEN: usize = 5 + 1 + 2 + LINE_MAX;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Heard {
    /// How loud it is, from 0 to 255: at most ten a second. The first says that the
    /// microphone is open.
    Level(u8),
    /// The words so far, instead of those before: about once a second. Later ones may
    /// change any of them, and a slow or busy processor leaves them out.
    Words(Line),
    /// All that was said.
    Text(Line),
    /// Nothing more comes, and there is no text.
    Ended(Why),
}

/// Why a `Listen` ended without a text.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Why {
    /// The shell cancelled it, or asked for another.
    Cancelled,
    /// Nobody spoke, or no word was made out.
    NothingHeard,
    /// There is no microphone, or it went away.
    NoMicrophone,
    /// There is no model for the language, or its files are not the right ones.
    NoModel,
}

/// A language, by its two letters in ISO 639-1. Any two letters are one here: which
/// have a model is for the process that hears to know, so a new one changes no
/// message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// One line of text, not empty, of at most [`LINE_MAX`] bytes, with nothing in it that
/// controls how text is laid out. Neither its `Debug` nor its error tells the text,
/// so that no log does.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Line(String);

impl Line {
    /// The line that `text` makes: each run of blanks and refused characters is one
    /// space, and what goes over the limit is left out, by whole words where there are
    /// any. `None` if nothing is left.
    pub fn new(text: &str) -> Option<Self> {
        let mut line = String::new();
        for word in text.split(|c: char| c.is_whitespace() || refused(c)).filter(|word| !word.is_empty()) {
            let space = usize::from(!line.is_empty());
            if line.len() + space + word.len() > LINE_MAX {
                if line.is_empty() {
                    line.push_str(word.get(..word.floor_char_boundary(LINE_MAX))?);
                }
                break;
            }
            if space > 0 {
                line.push(' ');
            }
            line.push_str(word);
        }
        Self::try_from(line).ok()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Line {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        match text.len() {
            0 => Err("an empty line"),
            1..=LINE_MAX if !text.contains(refused) => Ok(Self(text)),
            1..=LINE_MAX => Err("a line with a control character"),
            _ => Err("a line that is too long"),
        }
    }
}

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Line(..)")
    }
}

/// Whether a line may not hold `c`: the control characters, which end a line or drive a
/// terminal, the two separators that end one as well, and those that turn the direction
/// of the text around them.
fn refused(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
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
        let longest = answer(Heard::Text(line(&"x".repeat(LINE_MAX))));
        assert_eq!(encode(&longest).unwrap().len(), FromVoice::MAX_LEN);
        assert!(Datagram::new(&longest).is_ok());
        let longest = ToVoice::Listen { id: u32::MAX, language: Language::SPANISH };
        assert_eq!(encode(&longest).unwrap().len(), ToVoice::MAX_LEN);
        assert!(Datagram::new(&longest).is_ok());
    }

    #[test]
    fn messages_come_back_as_they_went() {
        let text = line("¿Qué hora es? 時計");
        let heard = [
            Heard::Level(255),
            Heard::Words(text.clone()),
            Heard::Text(text),
            Heard::Ended(Why::Cancelled),
            Heard::Ended(Why::NothingHeard),
            Heard::Ended(Why::NoMicrophone),
            Heard::Ended(Why::NoModel),
        ];
        for message in heard.map(answer) {
            assert_eq!(decode(&encode(&message).unwrap()), Ok(message));
        }
        for message in [ToVoice::Listen { id: 7, language: Language::ENGLISH }, ToVoice::Cancel { id: 7 }] {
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
        for bad in ["", "two\nlines", "\u{1b}[2J", "nul\0", "\u{85}", "a\u{2028}b", "\u{202e}abc", "\u{2066}abc"] {
            assert!(text(bad).is_err(), "{bad:?}");
        }
        assert!(text(&"x".repeat(LINE_MAX)).is_ok());
        assert!(text(&"x".repeat(LINE_MAX + 1)).is_err());
        assert!(decode::<Line>(&[2, 0xc3, 0x28]).is_err(), "not UTF-8");
        assert_eq!(decode(b"en"), Ok(Language::ENGLISH));
        for bad in [b"EN", b"e ", b"\0\0", b"\xc3\xb1"] {
            assert!(decode::<Language>(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn any_text_makes_a_line_that_fits() {
        let made = |text: &str| Line::new(text).map(|line| line.as_str().to_owned());
        assert_eq!(made("  one\n two\u{2028}\tthree\u{202e} "), Some("one two three".to_owned()));
        assert_eq!(made(" \n\0 "), None);
        // Whole words, 2047 bytes of them: the next does not fit.
        assert_eq!(made(&"seven77 ".repeat(300)), Some("seven77 ".repeat(256).trim_end().to_owned()));
        // One word of characters of three bytes, 682 of which fit.
        assert_eq!(made(&"時".repeat(1000)), Some("時".repeat(682)));
    }

    #[test]
    fn a_text_is_told_to_no_log() {
        let message = answer(Heard::Text(line("secret")));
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
