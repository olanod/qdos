//! What plays the sound: a stream that the system gave, or the desktop's sound server.

use std::{
    f32::consts::PI,
    io,
    iter::repeat_n,
    os::fd::OwnedFd,
    time::Duration,
};

use rustix::event::{PollFd, PollFlags};
use rusty_alsa::{Config, Error, Format, Player};

use crate::RATE;

/// So many samples are written at once: as many as a stream holds, so that it is full as it begins to play.
const AT_ONCE: usize = RATE / 5;

/// They play sound of [`RATE`] samples a second. Dropped, they are silent at once.
pub trait Speakers {
    /// What tells, by a poll, that they take more, or played all.
    fn waits(&self) -> PollFd<'_>;
    /// Plays what there is room for of these, after those before: how many.
    fn write(&mut self, samples: &[i16]) -> io::Result<usize>;
    /// Whether all is played, once there is no more.
    fn is_done(&mut self) -> io::Result<bool>;
}

/// Those that the user chose for their desktop, of its sound server.
pub fn of_desktop() -> io::Result<Box<dyn Speakers>> {
    Ok(Box::new(pulse::Player::start("Speech", RATE as u32)?))
}

impl Speakers for pulse::Player {
    fn waits(&self) -> PollFd<'_> {
        PollFd::new(self, PollFlags::IN)
    }

    fn write(&mut self, samples: &[i16]) -> io::Result<usize> {
        self.write(samples)
    }

    fn is_done(&mut self) -> io::Result<bool> {
        self.is_done()
    }
}

/// Those of the stream `file`, which the system gave.
pub fn open(file: &OwnedFd) -> io::Result<Box<dyn Speakers>> {
    let takes = rusty_alsa::takes(file).map_err(io::Error::other)?;
    let rate = takes.rates.iter().copied().find(|rate| (*rate as usize).is_multiple_of(RATE));
    let (Some(rate), true) = (rate, takes.formats.contains(&Format::S16Le)) else {
        return Err(io::Error::other(format!("not one for speech: it takes {takes}")));
    };
    // One for each ear, if it can.
    let channels = 2.clamp(*takes.channels.start(), *takes.channels.end());
    let player = Player::new(file, &Config::new(rate, channels, Format::S16Le)).map_err(io::Error::other)?;
    let filter = Filter::new(rate as usize / RATE);
    Ok(Box::new(Stream { player, channels: channels as usize, filter, made: Vec::new(), runs: false, ends: false }))
}

struct Stream {
    player: Player,
    channels: usize,
    filter: Filter,
    /// The samples for it, those of a frame side by side, that it had no room for yet.
    made: Vec<i16>,
    /// It was full, and so it does play: one that can't start fails before.
    runs: bool,
    ends: bool,
}

impl Stream {
    /// Writes what is made, as far as there is room: whether that was all.
    fn goes_on(&mut self) -> Result<bool, Error> {
        while !self.made.is_empty() {
            match self.player.write(&self.made) {
                Ok(frames) => drop(self.made.drain(..frames * self.channels)),
                Err(Error::WouldBlock) => {
                    self.runs = true;
                    return Ok(false);
                }
                // It played all it had, as the next piece took long to make.
                Err(Error::Xrun | Error::Suspended) if self.runs => {
                    self.runs = false;
                    self.player.recover()?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    fn has_ended(&mut self) -> Result<bool, Error> {
        if !self.ends {
            if !self.goes_on()? {
                return Ok(false);
            }
            self.player.begin_drain()?;
            self.ends = true;
        }
        // Only this tells one that has gone from one that is done.
        Ok(self.player.wait(Duration::ZERO)? && self.player.recover().map(|()| true)?)
    }
}

impl Speakers for Stream {
    fn waits(&self) -> PollFd<'_> {
        PollFd::new(&self.player, PollFlags::OUT)
    }

    fn write(&mut self, samples: &[i16]) -> io::Result<usize> {
        if !self.goes_on().map_err(io::Error::other)? {
            return Ok(0);
        }
        let some = samples.get(..AT_ONCE).unwrap_or(samples);
        let made = self.filter.more(some);
        self.made.extend(made.into_iter().flat_map(|sample| repeat_n(sample, self.channels)));
        self.goes_on().map_err(io::Error::other)?;
        Ok(some.len())
    }

    fn is_done(&mut self) -> io::Result<bool> {
        self.has_ended().map_err(io::Error::other)
    }
}

impl Drop for Stream {
    /// The system has a copy of its file, with which it would go on.
    fn drop(&mut self) {
        let _ = self.player.stop();
    }
}

/// Makes a few samples of each, without the higher tones that would come with samples just said again.
struct Filter {
    /// For each that it makes of one, the weights of those around it.
    weights: Vec<Vec<f32>>,
    /// The samples that the next ones still need.
    past: Vec<f32>,
}

impl Filter {
    /// How many samples it looks at on each side: by so many, half a millisecond, its sound is late, and so
    /// much of the quiet at a text's end is left out.
    const SIDE: usize = 13;

    fn new(every: usize) -> Self {
        let weight = |at: f32| {
            let wave = if at == 0.0 { 1.0 } else { (PI * at).sin() / (PI * at) };
            wave * (0.54 + 0.46 * (PI * at / (Self::SIDE + 1) as f32).cos())
        };
        let weights = (0..every).map(|nth| {
            let after = nth as f32 / every as f32;
            let some: Vec<f32> = (0..=2 * Self::SIDE).map(|i| weight(after + Self::SIDE as f32 - i as f32)).collect();
            let sum: f32 = some.iter().sum();
            some.into_iter().map(|weight| weight / sum).collect()
        });
        Self { weights: weights.collect(), past: vec![0.0; 2 * Self::SIDE] }
    }

    fn more(&mut self, samples: &[i16]) -> Vec<i16> {
        self.past.extend(samples.iter().copied().map(f32::from));
        let sum = |(around, weights): (&[f32], &Vec<f32>)| -> f32 { around.iter().zip(weights).map(|(a, b)| a * b).sum() };
        let windows = self.past.windows(2 * Self::SIDE + 1);
        let made = windows.flat_map(|around| self.weights.iter().map(move |weights| sum((around, weights)).round() as i16));
        let made = made.collect();
        self.past.drain(..samples.len());
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{f64::consts::TAU, fs::File};

    /// A second of a tone, at a part of the loudest.
    fn tone(hertz: f64, rate: usize) -> Vec<i16> {
        (0..rate).map(|i| ((TAU * hertz * i as f64 / rate as f64).sin() * 6000.0).round() as i16).collect()
    }

    #[test]
    fn a_file_that_is_no_stream_plays_nothing() {
        assert!(open(&File::open("/dev/null").unwrap().into()).is_err());
    }

    #[test]
    fn a_tone_stays_as_it_is_and_brings_no_other() {
        for (every, hertz) in [(1, 1000.0), (2, 100.0), (2, 1000.0), (2, 8000.0), (4, 8000.0)] {
            let mut filter = Filter::new(every);
            // In pieces of odd sizes.
            let made: Vec<i16> = tone(hertz, RATE).chunks(7).flat_map(|some| filter.more(some)).collect();
            assert_eq!(made.len(), RATE * every);
            let late = Filter::SIDE * every;
            let off = made[late..].iter().zip(tone(hertz, RATE * every)).skip(late).map(|(a, b)| a.abs_diff(b)).max();
            assert!(off < Some(40), "{hertz} Hz, {every} of each: off by {off:?} of 6000");
        }
    }
}
