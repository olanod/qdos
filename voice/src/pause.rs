//! Finds where a sentence ends.

use std::time::Duration;

use crate::{
    finder::{FRAME, Finder},
    samples,
};

/// The pause that ends one, also for someone who speaks slowly and thinks in the middle of it. The
/// model writes a full stop at the end of each, whether it is one or not.
pub const PAUSE: Duration = Duration::from_secs(3);

/// After so much of it all that was said is shown, as it is mostly over by then. Of 2000 English
/// sentences read aloud (LibriSpeech), 1.0 % have a longer pause within them, and of 900 Spanish
/// ones (FLEURS) 3.7 %.
pub const BREATH: Duration = Duration::from_millis(1200);

/// A sentence without that pause ends in a gap between two words, so that it fits the model and its
/// text comes while the speaker goes on: once it is so long, in the first gap that is so long.
const GAPS: [(Duration, Duration); 3] = [
    (Duration::from_secs(12), Duration::from_millis(300)),
    (Duration::from_secs(16), Duration::from_millis(100)),
    // And there it ends anywhere.
    (LONGEST, Duration::ZERO),
];
/// The longest that one goes on after its first voice. The longer it is, the longer its text takes:
/// 2.3 s on the board for one of 18 s in English.
pub const LONGEST: Duration = Duration::from_secs(18);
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
    /// The samples since the last such frame.
    gap: usize,
    /// Those since the last speech.
    quiet: usize,
    /// Those since the first speech of the sentence, if anyone spoke.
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

    /// Whether nobody spoke for so long. A voice that begins again just before may be speech, and is
    /// waited for.
    pub fn quiet_for(&self, time: Duration) -> bool {
        self.voice == 0 && self.quiet >= samples(time)
    }

    /// Whether the sentence is over.
    pub fn over(&self) -> bool {
        let Some(long) = self.spoke else { return false };
        self.quiet_for(PAUSE) || GAPS.iter().any(|(from, gap)| long >= samples(*from) && self.gap >= samples(*gap))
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
            let end = over(&[clip(name), silence(4.0)].concat()).unwrap() as f32 / 100.0;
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
        let two = [&en[..], &silence(2.5), &en].concat();
        assert_eq!(over(&two), None);
    }

    /// The longer it is, the shorter the gap that ends it.
    #[test]
    fn a_long_sentence_ends_in_a_gap() {
        let speech = &clip("en")[RATE * 3 / 10..RATE * 5 / 2];
        for (seconds, gap, ends) in [(11, 0.4, false), (13, 0.4, true), (13, 0.2, false), (17, 0.2, true)] {
            let long: Vec<f32> = speech.iter().copied().cycle().take(seconds * RATE).collect();
            let end = over(&[long, silence(gap)].concat());
            assert_eq!(end.map(|end| end >= seconds * 100), ends.then_some(true), "{seconds} s, {gap} s: {end:?}");
        }
    }
}
