//! Finds the pause that ends what is said.

use std::time::Duration;

use crate::{finder::{FRAME, Finder}, samples};

/// The pause that ends it: long enough for the breaths and commas inside a sentence. Of
/// 2000 English sentences read aloud (LibriSpeech), 1.0 % have a longer one within
/// them, and of 900 Spanish ones (FLEURS) 3.7 %; for a pause of 0.8 s it is 7 and 8 %.
pub const PAUSE: Duration = Duration::from_millis(1200);

/// Frames of 16 ms with a voice in a row that are speech: 0.19 s, as a click or a bump
/// can pass for a voice for up to 0.18 s, such as that of a key being pressed.
const SPEECH: usize = 12;

pub struct Pause {
    finder: Finder,
    /// Samples that do not fill a frame yet.
    rest: Vec<f32>,
    /// Frames in a row, up to now, with a voice.
    voice: usize,
    /// Samples since the last speech, or `None` before the first.
    quiet: Option<usize>,
}

impl Pause {
    pub fn new() -> Self {
        Self { finder: Finder::new(), rest: Vec::new(), voice: 0, quiet: None }
    }

    pub fn heard(&mut self, sound: &[f32]) {
        self.rest.extend(sound);
        let (frames, rest) = self.rest.as_chunks::<FRAME>();
        for frame in frames {
            self.voice = if self.finder.finds(frame) { self.voice + 1 } else { 0 };
            self.quiet = match self.quiet {
                _ if self.voice >= SPEECH => Some(0),
                quiet => quiet.map(|quiet| quiet + FRAME),
            };
        }
        self.rest = rest.to_vec();
    }

    /// Whether anyone spoke.
    pub fn spoke(&self) -> bool {
        self.quiet.is_some()
    }

    /// Whether someone speaks now.
    pub fn speaks(&self) -> bool {
        self.quiet == Some(0)
    }

    /// Whether the pause is over that ends it. A voice that begins again just before may
    /// be speech, and is waited for.
    pub fn over(&self) -> bool {
        self.over_in(Duration::ZERO)
    }

    /// Whether it is over after `time` more without a voice.
    pub fn over_in(&self, time: Duration) -> bool {
        self.voice == 0 && self.quiet.is_some_and(|quiet| quiet + samples(time) >= samples(PAUSE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RATE, fake::{clip, silence}};

    /// How many of the pieces of `sound`, 10 ms each, it takes until the pause is over.
    fn over(sound: &[f32]) -> Option<usize> {
        let mut pause = Pause::new();
        sound.chunks(RATE / 100).position(|piece| {
            pause.heard(piece);
            pause.over()
        })
    }

    #[test]
    fn a_pause_ends_a_sentence_and_not_before() {
        // When the last word of each ends, in seconds.
        for (name, spoken) in [("en", 2.5), ("es", 4.1)] {
            let end = over(&[clip(name), silence(2.0)].concat()).unwrap() as f32 / 100.0;
            assert!((end - spoken - PAUSE.as_secs_f32()).abs() < 0.1, "{name}: {end}");
        }
    }

    #[test]
    fn silence_and_a_click_are_no_speech() {
        let mut sound = silence(4.0);
        assert_eq!(over(&sound), None);
        sound[RATE..RATE + 40].fill(0.9);
        assert_eq!(over(&sound), None);
    }

    /// Two sentences with a shorter pause between them are one.
    #[test]
    fn a_shorter_pause_goes_on() {
        let en = clip("en");
        let two = [&en[..], &silence(0.6), &en].concat();
        assert_eq!(over(&two), None);
        let mut pause = Pause::new();
        pause.heard(&two);
        pause.heard(&silence(0.6));
        assert!(!pause.over_in(PAUSE / 4) && pause.over_in(PAUSE));
    }
}
