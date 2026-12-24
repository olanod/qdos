//! A microphone, as sound for the model.

use std::{
    f32::consts::{PI, TAU},
    fmt, io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    time::Duration,
};

use rusty_alsa::{Config, Error, Format, Recorder};
use speech::Stopped;

use crate::{AT_ONCE, RATE, maths::dot};

/// What the driver is to hold while the model hears a piece of sound: Linux lets one of USB hold no
/// more.
const HOLDS: Duration = Duration::from_secs(2);
/// How often there is something to read, which goes on for as long as the microphone is open: each time
/// wakes the processor.
const EVERY: Duration = Duration::from_millis(50);

/// One that is open, until it is dropped. There is something to read once its file is readable.
pub trait Microphone: AsFd {
    /// What it heard since the last call, [`RATE`] samples a second from −1 to 1, or the
    /// first [`AT_ONCE`] of it. Fails, and says why in the log, if it has gone or some of that is lost.
    fn read(&mut self) -> Result<Vec<f32>, Stopped>;
}

/// Opens the one that the user chose for their desktop, of its sound server.
pub fn of_desktop() -> io::Result<Box<dyn Microphone>> {
    Ok(Box::new(Desktop(pulse::Recorder::start("Dictation", RATE as u32)?)))
}

pub struct Desktop(pub pulse::Recorder);

impl Microphone for Desktop {
    fn read(&mut self) -> Result<Vec<f32>, Stopped> {
        let mut room = [0; AT_ONCE];
        let read = self.0.read(&mut room);
        let read = read.map_err(|error| fails(&error, error.kind() == io::ErrorKind::Other))?;
        Ok(room.iter().take(read).copied().map(part).collect())
    }
}

impl AsFd for Desktop {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Says in the log why a microphone fails, which `lost` some sound or has gone.
fn fails(error: &dyn fmt::Display, lost: bool) -> Stopped {
    eprintln!("the microphone: {error}");
    if lost { Stopped::Behind } else { Stopped::NoMicrophone }
}

/// A sample as a part of the loudest there can be.
fn part(sample: i16) -> f32 {
    f32::from(sample) / 32768.0
}

/// Opens the stream `file`, which the system gave. What it held before is dropped.
pub fn open(file: &OwnedFd) -> io::Result<Box<dyn Microphone>> {
    Ok(Box::new(Stream::start(file)?))
}

struct Stream {
    recorder: Recorder,
    channels: usize,
    filter: Filter,
    /// For the next frames.
    room: Vec<i16>,
}

impl Stream {
    fn start(file: &OwnedFd) -> io::Result<Self> {
        let takes = rusty_alsa::takes(file).map_err(io::Error::other)?;
        let rate = takes.rates.iter().copied().find(|rate| (*rate as usize).is_multiple_of(RATE));
        let (Some(rate), true) = (rate, takes.formats.contains(&Format::S16Le)) else {
            return Err(io::Error::other(format!("not one for speech: it takes {takes}")));
        };
        let config = Config::new(rate, *takes.channels.start(), Format::S16Le);
        let config = Config { period: EVERY, buffer: HOLDS, ..config };
        let mut recorder = Recorder::new(file, &config).map_err(io::Error::other)?;
        recorder.start().map_err(io::Error::other)?;
        let every = rate as usize / RATE;
        let channels = config.channels as usize;
        Ok(Self { recorder, channels, filter: Filter::new(every), room: vec![0; AT_ONCE * every * channels] })
    }
}

impl Microphone for Stream {
    fn read(&mut self) -> Result<Vec<f32>, Stopped> {
        let read = match self.recorder.read(&mut self.room) {
            Err(Error::WouldBlock) => 0,
            read => read.map_err(|error| fails(&error, matches!(error, Error::Xrun)))?,
        };
        let first = self.room.chunks_exact(self.channels).take(read).filter_map(|frame| frame.first());
        Ok(self.filter.some(first.copied().map(part)))
    }
}

impl AsFd for Stream {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.recorder.as_fd()
    }
}

impl Drop for Stream {
    /// Its file has other copies, with which it would go on.
    fn drop(&mut self) {
        let _ = self.recorder.stop();
    }
}

/// Takes one sample of every few, without what is too high for them, which would sound as
/// something lower.
struct Filter {
    every: usize,
    weights: Vec<f32>,
    /// The samples that the next ones still need.
    past: Vec<f32>,
}

impl Filter {
    /// How many of the samples it gives it looks at on each side. What is 1 kHz higher than
    /// they can hold, which is 8 kHz, is then a 250th of what it was.
    const SIDE: usize = 13;

    fn new(every: usize) -> Self {
        let side = Self::SIDE * every;
        let weight = |i| {
            let x = PI * (i as f32 - side as f32) / every as f32;
            let wave = if i == side { 1.0 } else { x.sin() / x };
            wave * (0.54 - 0.46 * (TAU * i as f32 / (2 * side) as f32).cos())
        };
        let mut weights: Vec<f32> = (0..=2 * side).map(weight).collect();
        let sum: f32 = weights.iter().sum();
        weights.iter_mut().for_each(|weight| *weight /= sum);
        Self { every, weights, past: vec![0.0; 2 * side] }
    }

    fn some(&mut self, sound: impl Iterator<Item = f32>) -> Vec<f32> {
        self.past.extend(sound);
        let windows = self.past.windows(self.weights.len()).step_by(self.every);
        let some: Vec<f32> = windows.map(|window| dot(window, &self.weights)).collect();
        self.past.drain(..some.len() * self.every);
        some
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_is_no_stream_is_no_microphone() {
        assert!(open(&std::fs::File::open("/dev/null").unwrap().into()).is_err());
    }

    #[test]
    fn what_is_too_high_is_left_out_and_the_rest_stays() {
        let loudest = |rate: usize, hertz: f32| {
            let turn = |i| (f64::from(hertz) * i as f64 / rate as f64).fract() as f32;
            let sound: Vec<f32> = (0..rate).map(|i| (TAU * turn(i)).sin()).collect();
            let mut filter = Filter::new(rate / RATE);
            // In pieces that are no whole number of what it gives.
            let some: Vec<f32> = sound.chunks(1009).flat_map(|piece| filter.some(piece.iter().copied())).collect();
            assert_eq!(some.len(), RATE);
            some[100..RATE - 100].iter().copied().fold(0.0, f32::max)
        };
        assert!((loudest(16_000, 1000.0) - 1.0).abs() < 0.01);
        for rate in [48_000, 96_000] {
            for hertz in [100.0, 1000.0, 6900.0] {
                assert!((loudest(rate, hertz) - 1.0).abs() < 0.02, "{hertz} at {rate}");
            }
            for hertz in [9100.0, 12_000.0, 17_000.0, 23_000.0] {
                assert!(loudest(rate, hertz) < 0.004, "{hertz} at {rate}: {}", loudest(rate, hertz));
            }
        }
    }
}
