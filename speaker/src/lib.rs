//! Says a text: English, in one of five voices.
//!
//! A text goes a sentence at a time through three steps, so that the first is heard before the last is
//! made: `text` writes numbers and symbols in words, `english` makes phonemes of the words by
//! two lists, or by their `letters`, and `model` speech of the phonemes. `body` makes the voices of those that
//! the model has.
//!
//! The text may come from any app: it has a limit, and what reads it can't fail.
//!
//! It is an app of its own (`speaker/bin`), of which this crate is all but the start: the shell gives it
//! texts, and its `process` plays them ([`run`]), while a thread, the `maker`, makes the sound. That of a text can be
//! made ahead, and is `kept`; on a device only such a one is said. An image can bring some: `just renders` makes them.
//! Without a model it plays the `signs` that the device begins or ends.
//!
//! `just says` fetches the files and says something, and tests this on them. `just test` has only the
//! steps that need none.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod body;
mod english;
mod kept;
mod letters;
mod maker;
mod model;
mod numbers;
mod process;
mod signs;
mod speakers;
mod text;

use std::{
    io::{self, ErrorKind},
    path::Path,
};

use body::Body;
use english::English;
use model::Model;
use pinned::Pinned;
pub use kept::name;
pub use process::{Through, run};
pub use speech::speaker::{TEXT_MAX, Utterance, Voice};

/// Samples a second of the sound, which is in one channel.
pub const RATE: usize = 24_000;

/// The most phonemes of a text, some three minutes: numbers and signs are far longer said than written.
const SOUND_MAX: usize = 3000;
/// And of one to keep, some twelve seconds.
pub const KEEP_SOUND_MAX: usize = 200;

/// The quiet between two pieces, in samples, beside the little that each has.
const PAUSE: usize = RATE * 3 / 20;

/// The files, each by its path in the folder of the models, where `models.toml` puts it by the same pins.
const NETWORK: (&str, Pinned) = (
    "kitten-tts-2-nano-0843ae61/kitten_tts_2_nano_en.onnx",
    Pinned { len: 17_364_795, sha256: "3a63a18b3f5cb1dbd99d7f53cb60fdb995e23a21e98d21f9f32d378668dab98e" },
);
const SOUNDS: (&str, Pinned) = (
    "kitten-tts-2-nano-0843ae61/vocab.json",
    Pinned { len: 1313, sha256: "f96ba7baac25095152c28d9d23bca33685cd7411aad802f9fb1c9a3d2b06d046" },
);
const VOICES: (&str, Pinned) = (
    "kitten-tts-2-nano-0843ae61/voices_en.npz",
    Pinned { len: 5_224_846, sha256: "8dd673489b0130f23dd32d8c8b7cd49cf454cad029eaa6f0cd8c0f386c374e3e" },
);
/// The list of words that the model learned with, and the CMU Pronouncing Dictionary in the same phonemes.
const WORDS: (&str, Pinned) = (
    "misaki-fba12365/us_gold.json",
    Pinned { len: 3_000_469, sha256: "dc414872a49a28ae6c141463d502fd945f3b2fde040484fdc47d00cc4612686f" },
);
const MORE_WORDS: (&str, Pinned) = (
    "kitten-tts-2-nano-0843ae61/cmu_misaki_us.json",
    Pinned { len: 3_418_388, sha256: "ae564e1a76df3501058a5ec99d135d016759c9475042fb6c3811374daee1ef04" },
);

/// All of them: another of any may have a text sound otherwise.
const FILES: [(&str, Pinned); 5] = [NETWORK, SOUNDS, VOICES, MORE_WORDS, WORDS];

/// All that it takes to speak, in memory.
pub struct Speaker {
    english: English,
    model: Model,
}

impl Speaker {
    /// Loads the files in the folder `models`. Only those that are meant are used.
    pub fn load(models: &Path) -> io::Result<Self> {
        let read = |(path, pinned): (&str, Pinned)| pinned.open(&models.join(path))?.read();
        let english = English::new(&read(WORDS)?, &read(MORE_WORDS)?)?;
        Ok(Self { english, model: Model::new(read(NETWORK)?, &read(SOUNDS)?, &read(VOICES)?)? })
    }

    /// The sound of `text`, in pieces that are made one by one as they are asked for. Fails as
    /// [`ErrorKind::InvalidInput`] if there is nothing to say in it, and as [`ErrorKind::FileTooLarge`] if it has more
    /// characters than [`TEXT_MAX`], or takes more phonemes than `most`.
    pub fn say<'a>(
        &'a self,
        text: &str,
        voice: Voice,
        most: usize,
    ) -> io::Result<impl Iterator<Item = io::Result<Vec<i16>>> + use<'a>> {
        if text.chars().nth(TEXT_MAX).is_some() {
            return Err(io::Error::new(ErrorKind::FileTooLarge, "a text that is too long"));
        }
        let pieces = self.english.pieces(text);
        if pieces.is_empty() {
            return Err(io::Error::new(ErrorKind::InvalidInput, "a text with nothing to say"));
        }
        if pieces.iter().map(|piece| piece.chars().count()).sum::<usize>() > most {
            return Err(io::Error::new(ErrorKind::FileTooLarge, "a text that takes too long to say"));
        }
        let last = pieces.len() - 1;
        Ok(pieces.into_iter().enumerate().map(move |(i, piece)| {
            let mut sound = self.model.say(&piece, Body::of(voice))?;
            if i < last {
                sound.resize(sound.len() + PAUSE, 0);
            }
            Ok(sound)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, fs};

    #[test]
    fn the_pins_are_those_that_are_fetched() {
        let list: toml::Table = toml::from_str(include_str!("../models.toml")).unwrap();
        let listed = list["file"].as_array().unwrap().iter().map(|file| {
            let text = |key: &str| file[key].as_str().unwrap().to_owned();
            (text("path"), file["size"].as_integer().unwrap() as usize, text("sha256"))
        });
        assert!(listed.eq(FILES.map(|(path, pinned)| (path.into(), pinned.len, pinned.sha256.into()))));
    }

    #[test]
    #[ignore = "needs the files that `just says` fetches"]
    fn the_real_ones_speak() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/models");
        let speaker = Speaker::load(&models).unwrap();
        let known: HashMap<char, i32> = serde_json::from_slice(&fs::read(models.join(SOUNDS.0)).unwrap()).unwrap();
        // No phoneme of the lists, and no mark, is lost on the way.
        assert!(speaker.english.phonemes().chain(",;:.!?…—()“”".chars()).all(|phoneme| known.contains_key(&phoneme)));
        let line = "The window is open, and it is 5 degrees outside.";
        for voice in [Voice::Plain, Voice::Calm, Voice::Light, Voice::Deep, Voice::Thin] {
            let sound = speaker.say(line, voice, SOUND_MAX).unwrap().collect::<io::Result<Vec<_>>>().unwrap().concat();
            assert!((RATE * 2..RATE * 5).contains(&sound.len()), "{voice:?}: {} samples", sound.len());
            assert_eq!(sound.iter().map(|sample| sample.unsigned_abs()).max(), Some(6553), "{voice:?}");
        }
        let two = "It is open, and it is cold outside. Shall I close it?";
        assert_eq!(speaker.say(two, Voice::Plain, SOUND_MAX).unwrap().count(), 2);
        let (nothing, long) = (ErrorKind::InvalidInput, ErrorKind::FileTooLarge);
        let texts = [("", nothing), ("…", nothing), (&"a".repeat(TEXT_MAX + 1), long), (&"%".repeat(TEXT_MAX), long)];
        for (text, refused) in texts {
            assert_eq!(speaker.say(text, Voice::Plain, SOUND_MAX).err().unwrap().kind(), refused);
        }
        assert!(speaker.say(line, Voice::Plain, KEEP_SOUND_MAX).is_ok());
        assert!(speaker.say(&line.repeat(4), Voice::Plain, KEEP_SOUND_MAX).is_err());
    }
}
