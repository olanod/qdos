//! Finds where a sentence ends.

use std::time::Duration;

use speech::SENTENCE_MAX;

use crate::{
    finder::{FRAME, Finder},
    samples,
};

/// The pause that ends one: long enough for the breaths and commas inside a sentence. Of
/// 2000 English sentences read aloud (LibriSpeech), 1.0 % have a longer one within
/// them, and of 900 Spanish ones (FLEURS) 3.7 %; for a pause of 0.8 s it is 7 and 8 %.
pub const PAUSE: Duration = Duration::from_millis(1200);

/// A sentence without that pause ends in a gap between two words, so that it fits the model and its
/// text comes while the speaker goes on: once it is so long, in the first gap that is so long.
const GAPS: [(Duration, Duration); 3] = [
    (Duration::from_secs(12), Duration::from_millis(300)),
    (Duration::from_secs(16), Duration::from_millis(100)),
    // And there it ends anywhere.
    (LONGEST, Duration::ZERO),
];
const LONGEST: Duration = SENTENCE_MAX.saturating_sub(QUIET);
/// The most quiet before a sentence that belongs to it.
pub const QUIET: Duration = Duration::from_secs(2);

/// Frames of 16 ms with a voice in a row that are speech: 0.19 s, as a click or a bump
/// can pass for a voice for up to 0.18 s, such as that of a key being pressed.
const SPEECH: usize = 12;

pub struct Pause {
    finder: Finder,
    /// Samples that do not fill a frame yet.
    rest: Vec<f32>,
    /// Frames in a row, up to now, with a voice.
    voice: usize,
    /// The samples since the last such frame, since the last speech, and since the first of the
    /// sentence, if anyone spoke.
    gap: usize,
    quiet: usize,
    spoke: Option<usize>,
}

impl Pause {
    pub fn new() -> Self {
        Self { finder: Finder::new(), rest: Vec::new(), voice: 0, gap: 0, quiet: 0, spoke: None }
    }

    pub fn heard(&mut self, sound: &[f32]) {
        self.rest.extend(sound);
        let (frames, rest) = self.rest.as_chunks::<FRAME>();
        for frame in frames {
            let voice = self.finder.finds(frame);
            (self.voice, self.gap) = if voice { (self.voice + 1, 0) } else { (0, self.gap + FRAME) };
            self.quiet += FRAME;
            if self.voice >= SPEECH {
                self.quiet = 0;
                self.spoke.get_or_insert(0);
            }
            self.spoke = self.spoke.map(|spoke| spoke + FRAME);
        }
        self.rest = rest.to_vec();
    }

    /// Begins the next sentence. A voice may go on into it.
    pub fn next(&mut self) {
        self.spoke = None;
    }

    /// Whether anyone spoke.
    pub fn spoke(&self) -> bool {
        self.spoke.is_some()
    }

    /// Whether someone speaks now.
    pub fn speaks(&self) -> bool {
        self.spoke() && self.quiet == 0
    }

    /// Whether the last pause is over. A voice that begins again just before may be speech, and is
    /// waited for.
    pub fn is_quiet(&self) -> bool {
        self.voice == 0 && self.quiet >= samples(PAUSE)
    }

    /// Whether the sentence is over.
    pub fn over(&self) -> bool {
        let Some(long) = self.spoke else { return false };
        self.is_quiet() || GAPS.iter().any(|(from, gap)| long >= samples(*from) && self.gap >= samples(*gap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        RATE,
        fake::{clip, silence},
    };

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
        sound[RATE..RATE + 40].fill(0.9);
        assert_eq!(over(&sound), None);
    }

    /// Two sentences with a shorter pause between them are one.
    #[test]
    fn a_shorter_pause_goes_on() {
        let en = clip("en");
        let two = [&en[..], &silence(0.6), &en].concat();
        assert_eq!(over(&two), None);
    }
}
