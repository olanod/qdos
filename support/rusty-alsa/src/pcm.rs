//! A card's streams: one plays, or records. Each is a file, its node's or one a more
//! privileged process opened and passed on, which this sets up afresh, whatever it did
//! before. From then on it does not block, and nor do its copies.

use std::{
    fmt,
    ops::RangeInclusive,
    slice,
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fd::{AsFd, OwnedFd},
    fs::{OFlags, fcntl_setfl},
    io::{self, Errno, fcntl_dupfd_cloexec},
};

use crate::{
    Error, Result,
    sys::{self, HwParams, Interval, Mask, SwParams},
};

mod sealed {
    pub trait Sealed {}
}

/// A sample. Sealed: any bytes of its size are one, and it has no padding.
pub trait Sample: sealed::Sealed + Copy {
    const FORMAT: Format;
}

macro_rules! formats {
    ($($(#[$doc:meta])* $format:ident = $number:literal: $sample:ty,)*) => {
        /// The format of a sample, by its kernel's number.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u32)]
        pub enum Format {
            $($(#[$doc])* $format = $number,)*
        }

        const FORMATS: &[Format] = &[$(Format::$format),*];

        $(impl sealed::Sealed for $sample {}
        impl Sample for $sample {
            const FORMAT: Format = Format::$format;
        })*
    };
}

formats! {
    S16Le = 2: i16,
    /// 24 bits in three bytes.
    S24_3Le = 32: [u8; 3],
    S32Le = 10: i32,
}

/// The rates, in Hz, that [`takes`] asks a stream about.
const RATES: [u32; 11] =
    [8_000, 11_025, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000, 192_000];

fn bytes<S: Sample>(samples: &[S]) -> &[u8] {
    // SAFETY: a sample has no padding, so all its bytes are set.
    unsafe { slice::from_raw_parts(samples.as_ptr().cast(), size_of_val(samples)) }
}

fn bytes_mut<S: Sample>(samples: &mut [S]) -> &mut [u8] {
    // SAFETY: as above, and any bytes are a sample.
    unsafe { slice::from_raw_parts_mut(samples.as_mut_ptr().cast(), size_of_val(samples)) }
}

/// How a stream is to be.
#[derive(Debug, Clone)]
pub struct Config {
    /// In Hz.
    pub rate: u32,
    pub channels: u32,
    pub format: Format,
    /// The stream moves in periods of this at least: a wait ends with one, and a player
    /// starts once it was written two.
    pub period: Duration,
    /// The stream holds this at most: how late a reader or a writer may be. A sound is
    /// heard after all that was written before it, so this much later at most.
    pub buffer: Duration,
}

impl Config {
    /// With periods of 10 ms, and a buffer of 200.
    pub fn new(rate: u32, channels: u32, format: Format) -> Config {
        Config { rate, channels, format, period: Duration::from_millis(10), buffer: Duration::from_millis(200) }
    }
}

/// A part of a [`Config`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Format,
    Channels,
    Rate,
}

impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Part::Format => "format",
            Part::Channels => "number of channels",
            Part::Rate => "rate",
        })
    }
}

/// What a stream takes. Not every combination of these: which rates, say, may hang on
/// the channels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Takes {
    /// Of those known here.
    pub formats: Vec<Format>,
    pub channels: RangeInclusive<u32>,
    /// Of the usual ones, in Hz.
    pub rates: Vec<u32>,
}

impl fmt::Display for Takes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}, {:?} channels, {:?} Hz", self.formats, self.channels, self.rates)
    }
}

/// What the stream `file` takes: ask it before a [`Player`] or a [`Recorder`] is made
/// of it.
pub fn takes(file: &impl AsFd) -> Result<Takes> {
    let refine = refine(file);
    Ok(takes_within(&anything(&refine)?, &refine))
}

/// The kernel's narrowing of some parameters to those a stream takes; `EINVAL` if none
/// are left.
fn refine(file: &impl AsFd) -> impl Fn(&mut HwParams) -> io::Result<()> {
    move |hw| {
        hw.requested = u32::MAX;
        sys::hw_refine(file, hw)
    }
}

/// All that a stream takes with the samples of a frame side by side.
fn anything(refine: &impl Fn(&mut HwParams) -> io::Result<()>) -> io::Result<HwParams> {
    let mut hw = HwParams::ANY;
    hw.access = Mask::only(sys::RW_INTERLEAVED);
    refine(&mut hw)?;
    Ok(hw)
}

fn takes_within(hw: &HwParams, refine: &impl Fn(&mut HwParams) -> io::Result<()>) -> Takes {
    let rate = |&rate: &u32| {
        let mut hw = *hw;
        hw.rate = Interval::exact(rate);
        refine(&mut hw).is_ok()
    };
    Takes {
        formats: FORMATS.iter().copied().filter(|&format| hw.format.has(format as u32)).collect(),
        channels: hw.channels.min..=hw.channels.max,
        rates: RATES.into_iter().filter(rate).collect(),
    }
}

/// The parameters of `config`, or the first part of it that the stream does not take.
fn agreed(config: &Config, refine: impl Fn(&mut HwParams) -> io::Result<()>) -> Result<HwParams> {
    let mut hw = anything(&refine)?;
    for part in [Part::Format, Part::Channels, Part::Rate] {
        let mut next = hw;
        match part {
            Part::Format => next.format = Mask::only(config.format as u32),
            Part::Channels => next.channels = Interval::exact(config.channels),
            Part::Rate => next.rate = Interval::exact(config.rate),
        }
        match refine(&mut next) {
            Err(Errno::INVAL) => return Err(Error::Refused { part, takes: takes_within(&hw, &refine) }),
            refined => refined?,
        }
        hw = next;
    }
    let micros = |time: Duration| u32::try_from(time.as_micros()).unwrap_or(u32::MAX);
    hw.period_time = Interval::between(micros(config.period), u32::MAX);
    hw.buffer_time = Interval::between(0, micros(config.buffer));
    Ok(hw)
}

/// What both ways have: a stream set up, but not prepared to run.
#[derive(Debug)]
struct Stream {
    file: OwnedFd,
    format: Format,
    channels: usize,
    /// In frames, as `buffer`.
    period: usize,
    buffer: usize,
}

impl Stream {
    fn new(file: &impl AsFd, config: &Config, way: i32) -> Result<Stream> {
        if sys::info(file)?.way != way {
            return Err(Error::WrongWay);
        }
        let file = fcntl_dupfd_cloexec(file, 0)?;
        fcntl_setfl(&file, OFlags::NONBLOCK)?;
        // It may still run as another left it. One never set up has nothing to stop.
        match sys::stop(&file) {
            Err(Errno::BADFD) => {}
            stopped => stopped?,
        }
        let mut hw = agreed(config, refine(&file))?;
        sys::hw_params(&file, &mut hw)?;
        Ok(Stream {
            file,
            format: config.format,
            channels: config.channels as usize,
            period: hw.period_size.min as usize,
            buffer: hw.buffer_size.min as usize,
        })
    }

    fn wait(&self, events: PollFlags, timeout: Duration) -> Result<bool> {
        let timeout = Timespec::try_from(timeout).map_err(|_| Error::InvalidParam)?;
        let ready = io::retry_on_intr(|| poll(&mut [PollFd::new(&self.file, events)], Some(&timeout)))?;
        Ok(ready > 0)
    }

    /// The bytes of a frame, if `samples` are whole ones of the stream's format.
    fn frame<S: Sample>(&self, samples: &[S]) -> Result<usize> {
        if S::FORMAT != self.format {
            return Err(Error::WrongType);
        }
        if samples.len().checked_rem(self.channels) != Some(0) {
            return Err(Error::InvalidParam);
        }
        Ok(self.channels * size_of::<S>())
    }
}

/// A stream that plays. It starts by itself, once two periods were written, or at a
/// [`Player::drain`]. Dropped, it ends at once if no copy of its file is open, or else
/// once it has played what was written.
#[derive(Debug)]
pub struct Player {
    stream: Stream,
    /// The most a drain takes, and by when the one under way must have ended.
    drains_in: Duration,
    drained_by: Option<Instant>,
}

/// What a drain takes at most, beside what the stream holds: a device begins and ends in
/// its own time, some 20 ms over USB.
const DRAINS: Duration = Duration::from_millis(100);

impl Player {
    /// Sets the stream `file` up as `config` says, through a copy of it. What any other
    /// copy of it does ends.
    pub fn new(file: &impl AsFd, config: &Config) -> Result<Player> {
        let stream = Stream::new(file, config, sys::PLAYS)?;
        let mut sw = SwParams::default();
        sw.avail_min = stream.period;
        // With one period, it would run out before a writer that waits for room is back.
        sw.start_threshold = (2 * stream.period).min(stream.buffer);
        sw.stop_threshold = stream.buffer;
        // A device plays whole periods: after the last sample comes silence, and not what
        // the buffer held before.
        (sw.silence_threshold, sw.silence_size) = (stream.period, stream.period);
        sys::sw_params(&stream.file, &mut sw)?;
        sys::prepare(&stream.file)?;
        let holds = Duration::from_secs(stream.buffer as u64).checked_div(config.rate).ok_or(Error::InvalidParam)?;
        Ok(Player { stream, drains_in: holds + DRAINS, drained_by: None })
    }

    /// The frames in a period.
    pub fn period_frames(&self) -> usize {
        self.stream.period
    }

    /// Writes what there is room for of `samples`, those of a frame side by side, and
    /// returns how many frames that was; [`Error::WouldBlock`] if none. It does not tell
    /// that the player then failed to start.
    pub fn write<S: Sample>(&mut self, samples: &[S]) -> Result<usize> {
        let frame = self.stream.frame(samples)?;
        Ok(io::write(&self.stream.file, bytes(samples))? / frame)
    }

    /// Writes all of `samples`, waiting for room up to `timeout` each time. If the player
    /// ran out before, as between two sentences, it begins afresh. If this fails, a part may
    /// be written: with [`Error::WouldBlock`], as there was no room in time, or, up to all
    /// of it, with [`Error::Xrun`]: the player ran out meanwhile, or could not start, and it
    /// is not known what was heard. It may have been all, if that was short: do not play it
    /// again for this.
    pub fn write_all<S: Sample>(&mut self, mut samples: &[S], timeout: Duration) -> Result<()> {
        let mut begun = false;
        while !samples.is_empty() {
            match self.write(samples) {
                Ok(frames) => samples = samples.get(frames * self.stream.channels..).unwrap_or_default(),
                // If it runs out before it took any of these, that is as if it had before.
                Err(Error::WouldBlock) if self.wait(timeout)? => continue,
                Err(Error::Xrun) if !begun => self.recover()?,
                Err(e) => return Err(e),
            }
            begun = true;
        }
        // A write says how much it took even if the player then fails to start. A USB
        // player's failed start is an xrun; another driver's may not show here.
        Ok(sys::sync(&self.stream.file)?)
    }

    /// Waits until there is room for a period, or the stream failed, as the next write
    /// tells; false if neither came in time.
    pub fn wait(&self, timeout: Duration) -> Result<bool> {
        self.stream.wait(PollFlags::OUT, timeout)
    }

    /// Plays all that was written, however little, and returns once it was heard: the
    /// next write begins afresh. If that takes longer than `timeout`, which may be none,
    /// it plays on, and this is [`Error::WouldBlock`]: drain again to wait on. A drain that
    /// takes longer than all the stream holds never ends, as the player could not start: it
    /// is stopped, and this is [`Error::Xrun`], as for [`Player::write_all`].
    ///
    /// A USB device may not be sent the last millisecond.
    pub fn drain(&mut self, timeout: Duration) -> Result<()> {
        // Of a file that does not block the kernel only begins it, and says so. A stream
        // that drains is never ready; one that is done, or failed, always is.
        match sys::drain(&self.stream.file) {
            Err(Errno::AGAIN) => {}
            Err(Errno::BADFD) => return Err(Error::Suspended),
            drained => drained?,
        }
        if self.drained(timeout)? {
            self.recover()
        } else {
            self.stop()?;
            Err(Error::Xrun)
        }
    }

    /// Whether the drain under way ended within `timeout`; false if it never will.
    fn drained(&mut self, timeout: Duration) -> Result<bool> {
        let by = *self.drained_by.get_or_insert_with(|| Instant::now() + self.drains_in);
        let left = by.saturating_duration_since(Instant::now());
        let ended = self.wait(timeout.min(left))?;
        if ended || timeout >= left { Ok(ended) } else { Err(Error::WouldBlock) }
    }

    /// Ends the sound at once. The next write begins afresh.
    pub fn stop(&mut self) -> Result<()> {
        sys::stop(&self.stream.file)?;
        self.recover()
    }

    /// After [`Error::Xrun`], it ran out, or [`Error::Suspended`]: the next write begins
    /// afresh.
    pub fn recover(&mut self) -> Result<()> {
        sys::prepare(&self.stream.file)?;
        self.drained_by = None;
        Ok(())
    }
}

/// A stream that records, from [`Recorder::start`] to [`Recorder::stop`]. Dropped without a
/// stop, it ends at once if no copy of its file is open, or else once its buffer is full.
#[derive(Debug)]
pub struct Recorder(Stream);

impl Recorder {
    /// Sets the stream `file` up as `config` says, through a copy of it. What any other
    /// copy of it does ends. It does not record yet.
    pub fn new(file: &impl AsFd, config: &Config) -> Result<Recorder> {
        Stream::new(file, config, sys::RECORDS).map(Recorder)
    }

    /// The frames in a period.
    pub fn period_frames(&self) -> usize {
        self.0.period
    }

    /// Begins to record; also again, from now, after [`Error::Xrun`], it was read too late,
    /// or [`Error::Suspended`].
    pub fn start(&mut self) -> Result<()> {
        sys::prepare(&self.0.file)?;
        Ok(sys::start(&self.0.file)?)
    }

    /// Reads what there is, as far as `samples` goes, those of a frame side by side, and
    /// returns how many frames that was; [`Error::WouldBlock`] if none.
    pub fn read<S: Sample>(&mut self, samples: &mut [S]) -> Result<usize> {
        let frame = self.0.frame(samples)?;
        Ok(io::read(&self.0.file, bytes_mut(samples))? / frame)
    }

    /// Waits until there is a period to read, or the stream failed, as the next read
    /// tells; false if neither came in time.
    pub fn wait(&self, timeout: Duration) -> Result<bool> {
        self.0.wait(PollFlags::IN, timeout)
    }

    /// Ends the recording, and drops what was not read.
    pub fn stop(&mut self) -> Result<()> {
        Ok(sys::stop(&self.0.file)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream over a file that is no sound device, as if it was set up.
    fn stream(channels: usize, format: Format) -> Stream {
        let file = std::fs::File::options().read(true).write(true).open("/dev/zero").unwrap();
        Stream { file: file.into(), format, channels, period: 0, buffer: 0 }
    }

    fn player(stream: Stream) -> Player {
        Player { stream, drains_in: Duration::from_millis(500), drained_by: None }
    }

    #[test]
    fn a_drain_that_never_ends_is_told_from_one_that_goes_on() {
        // A pipe that is full is never ready, as a stream that drains.
        let (_reader, writer) = std::io::pipe().unwrap();
        fcntl_setfl(&writer, OFlags::NONBLOCK).unwrap();
        while io::write(&writer, &[0; 4096]).is_ok() {}
        let mut player = player(Stream { file: writer.into(), ..stream(1, Format::S16Le) });
        assert_eq!(player.drained(Duration::ZERO), Err(Error::WouldBlock));
        assert_eq!(player.drained(Duration::from_millis(5)), Err(Error::WouldBlock));
        let from = Instant::now();
        assert_eq!(player.drained(Duration::from_secs(60)), Ok(false));
        assert!(from.elapsed() < Duration::from_secs(30));
        assert_eq!(player.drained(Duration::ZERO), Ok(false));
        // One that has ended is ready, however late it is asked.
        player.stream = stream(1, Format::S16Le);
        assert_eq!(player.drained(Duration::ZERO), Ok(true));
    }

    #[test]
    fn samples_that_are_no_whole_frames_are_refused() {
        let mut player = player(stream(2, Format::S16Le));
        assert_eq!(player.write(&[0i16; 3]), Err(Error::InvalidParam));
        assert_eq!(player.write(&[0i16; 4]), Ok(2));
        assert_eq!(player.write_all(&[0i16; 3], Duration::ZERO), Err(Error::InvalidParam));
        let mut recorder = Recorder(stream(2, Format::S16Le));
        assert_eq!(recorder.read(&mut [0i16; 3]), Err(Error::InvalidParam));
        assert_eq!(recorder.read(&mut [0i16; 4]), Ok(2));
        assert_eq!(Recorder(stream(0, Format::S16Le)).read(&mut [0i16; 4]), Err(Error::InvalidParam));
    }

    #[test]
    fn samples_of_another_format_are_refused() {
        let mut player = player(stream(1, Format::S32Le));
        assert_eq!(player.write(&[0i16; 4]), Err(Error::WrongType));
        assert_eq!(player.write(&[[0u8; 3]; 4]), Err(Error::WrongType));
        let mut recorder = Recorder(stream(1, Format::S32Le));
        assert_eq!(recorder.read(&mut [0i16; 4]), Err(Error::WrongType));
        assert_eq!(recorder.read(&mut [0i32; 4]), Ok(4));
    }

    /// The kernel's part for a microphone that records 16 bits, one channel at 16 or 48
    /// kHz, or two at 48.
    fn microphone(hw: &mut HwParams) -> io::Result<()> {
        let takes = |interval: Interval, value| (interval.min..=interval.max).contains(&value);
        let modes = [(1, 16_000), (1, 48_000), (2, 48_000)];
        let left = modes.iter().filter(|(channels, rate)| takes(hw.channels, *channels) && takes(hw.rate, *rate));
        let channels: Vec<u32> = left.map(|(channels, _)| *channels).collect();
        let (Some(&least), Some(&most), true) = (channels.iter().min(), channels.iter().max(), hw.format.has(2)) else {
            return Err(Errno::INVAL);
        };
        hw.format = Mask::only(2);
        hw.channels = Interval::between(least, most);
        Ok(())
    }

    #[test]
    fn a_refused_config_says_which_part_and_what_is_taken() {
        let config = |rate, channels, format| agreed(&Config::new(rate, channels, format), microphone).map(drop);
        let refused = |part, channels, rates: &[u32]| {
            Err(Error::Refused { part, takes: Takes { formats: vec![Format::S16Le], channels, rates: rates.to_vec() } })
        };
        assert_eq!(config(16_000, 1, Format::S16Le), Ok(()));
        assert_eq!(config(48_000, 1, Format::S32Le), refused(Part::Format, 1..=2, &[16_000, 48_000]));
        assert_eq!(config(48_000, 4, Format::S16Le), refused(Part::Channels, 1..=2, &[16_000, 48_000]));
        assert_eq!(config(48_000, 0, Format::S16Le), refused(Part::Channels, 1..=2, &[16_000, 48_000]));
        assert_eq!(config(16_000, 2, Format::S16Le), refused(Part::Rate, 2..=2, &[48_000]));
        assert_eq!(config(0, 2, Format::S16Le), refused(Part::Rate, 2..=2, &[48_000]));
        let gone = agreed(&Config::new(48_000, 1, Format::S16Le), |_| Err(Errno::NODEV));
        assert_eq!(gone.map(drop), Err(Error::Gone));
    }
}
