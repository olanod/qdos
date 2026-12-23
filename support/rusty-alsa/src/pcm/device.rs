//! PCM device with typestate lifecycle and direction safety.
//!
//! ```text
//! Open → configure() → Configured → prepare() → Prepared → start() → Running
//!                                                              ↑         │
//!                                                              └─ stop() ┘
//! ```

use core::marker::PhantomData;

use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{OFlags, fcntl_setfl};

use super::config::Config;
use super::format::{Format, Sample};
use crate::error::{Error, Result};
use crate::sys::{self, ioctl as cmd, ioctl_none, ioctl_update, pcm_abi::*};

// -- Direction --

mod sealed {
    pub trait Sealed {}
}

/// Sealed trait for PCM direction. Implemented by [`Playback`] and [`Capture`].
pub trait Dir: sealed::Sealed {
    #[doc(hidden)]
    const SUFFIX: char;
    #[doc(hidden)]
    const IS_PLAYBACK: bool;
}

/// Audio playback (write samples to device).
pub struct Playback;
impl sealed::Sealed for Playback {}
impl Dir for Playback {
    const SUFFIX: char = 'p';
    const IS_PLAYBACK: bool = true;
}

/// Audio capture (read samples from device).
pub struct Capture;
impl sealed::Sealed for Capture {}
impl Dir for Capture {
    const SUFFIX: char = 'c';
    const IS_PLAYBACK: bool = false;
}

// -- State markers --

/// Device opened, not yet configured.
pub struct Open;
/// Hardware parameters negotiated.
pub struct Configured;
/// Device prepared for I/O.
pub struct Prepared;
/// Actively streaming audio.
pub struct Running;

// -- Pcm device --

/// A PCM audio device with compile-time state and direction tracking.
///
/// `S` tracks the device lifecycle state. `D` tracks playback vs capture.
/// Only operations valid for the current state and direction are available.
pub struct Pcm<S, D: Dir> {
    fd: OwnedFd,
    period_size: usize,
    buffer_size: usize,
    channels: u32,
    format: Option<Format>,
    _marker: PhantomData<(S, D)>,
}

impl<S, D: Dir> core::fmt::Debug for Pcm<S, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Pcm")
            .field("period_size", &self.period_size)
            .field("buffer_size", &self.buffer_size)
            .field("channels", &self.channels)
            .finish()
    }
}

// -- Open --

impl Pcm<Open, Playback> {
    /// Open a PCM device for playback (nonblocking).
    pub fn playback(card: u32, device: u32) -> Result<Self> {
        open_pcm(card, device)
    }
}

impl Pcm<Open, Capture> {
    /// Open a PCM device for capture (nonblocking).
    pub fn capture(card: u32, device: u32) -> Result<Self> {
        open_pcm(card, device)
    }
}

fn open_pcm<D: Dir>(card: u32, device: u32) -> Result<Pcm<Open, D>> {
    use rustix::fs::{Mode, open};
    let path = sys::path(format_args!("/dev/snd/pcmC{card}D{device}{}", D::SUFFIX))?;
    let fd = open(
        path.as_bytes(),
        OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(Error::from)?;
    Ok(Pcm {
        fd,
        period_size: 0,
        buffer_size: 0,
        channels: 0,
        format: None,
        _marker: PhantomData,
    })
}

// -- Configure --

impl<D: Dir> Pcm<Open, D> {
    /// Configure hardware parameters and transition to `Configured` state.
    ///
    /// Fails with [`Error::InvalidParam`] if the device does not take them as they are.
    pub fn configure(self, cfg: Config) -> Result<Pcm<Configured, D>> {
        if cfg.rate == 0 || cfg.channels == 0 {
            return Err(Error::InvalidParam);
        }
        let mut hw = SndPcmHwParams::any();

        hw.masks[HW_PARAM_ACCESS] = SndMask::only(ACCESS_RW_INTERLEAVED);
        hw.masks[HW_PARAM_FORMAT] = SndMask::only(cfg.format as u32);
        hw.intervals[HW_PARAM_CHANNELS] = SndInterval::exact(cfg.channels);
        hw.intervals[HW_PARAM_RATE] = SndInterval::exact(cfg.rate);

        if let Some(ps) = cfg.period_size {
            hw.intervals[HW_PARAM_PERIOD_SIZE] = SndInterval::exact(ps);
        }
        if let Some(p) = cfg.periods {
            hw.intervals[HW_PARAM_PERIODS] = SndInterval::exact(p);
        }
        if let Some(bs) = cfg.buffer_size {
            hw.intervals[HW_PARAM_BUFFER_SIZE] = SndInterval::exact(bs);
        }

        unsafe { ioctl_update::<{ cmd::PCM_HW_PARAMS }, _>(&self.fd, &mut hw) }?;

        let period_size = hw.intervals[HW_PARAM_PERIOD_SIZE].min as usize;
        let buffer_size = hw.intervals[HW_PARAM_BUFFER_SIZE].min as usize;

        let mut sw = SndPcmSwParams::zeroed();
        sw.avail_min = period_size;
        // A reader starts at its first read, or by `start`; a player by `start` alone, once
        // it wrote what to begin with: the kernel refuses to start one that has nothing,
        // and compares the threshold as signed.
        sw.start_threshold = if D::IS_PLAYBACK {
            isize::MAX as usize
        } else {
            period_size
        };
        sw.stop_threshold = buffer_size;
        sw.boundary = (usize::MAX)
            .checked_div(buffer_size)
            .map(|q| q * buffer_size)
            .unwrap_or(0);

        unsafe { ioctl_update::<{ cmd::PCM_SW_PARAMS }, _>(&self.fd, &mut sw) }?;

        Ok(Pcm {
            fd: self.fd,
            period_size,
            buffer_size,
            channels: cfg.channels,
            format: Some(cfg.format),
            _marker: PhantomData,
        })
    }
}

// -- Prepare --

impl<D: Dir> Pcm<Configured, D> {
    /// Prepare the device for I/O.
    pub fn prepare(self) -> Result<Pcm<Prepared, D>> {
        unsafe { ioctl_none::<{ cmd::PCM_PREPARE }>(&self.fd) }?;
        Ok(self.transition())
    }
}

// -- Start --

impl<D: Dir> Pcm<Prepared, D> {
    /// Start the stream.
    pub fn start(self) -> Result<Pcm<Running, D>> {
        unsafe { ioctl_none::<{ cmd::PCM_START }>(&self.fd) }?;
        Ok(self.transition())
    }
}

// -- Running (direction-agnostic) --

impl<D: Dir> Pcm<Running, D> {
    /// Drain — block until all pending frames are played/captured.
    pub fn drain(self) -> Result<Pcm<Configured, D>> {
        // Of a nonblocking file the kernel would only begin it, and say EAGAIN.
        fcntl_setfl(&self.fd, OFlags::empty())?;
        unsafe { ioctl_none::<{ cmd::PCM_DRAIN }>(&self.fd) }?;
        fcntl_setfl(&self.fd, OFlags::NONBLOCK)?;
        Ok(self.transition())
    }

    /// Stop immediately, discarding pending frames.
    pub fn stop(self) -> Result<Pcm<Prepared, D>> {
        unsafe { ioctl_none::<{ cmd::PCM_DROP }>(&self.fd) }?;
        Ok(self.transition())
    }

    /// Available frames in the ring buffer.
    pub fn avail(&self) -> Result<usize> {
        let mut sync = SndPcmSyncPtr {
            // HWSYNC, and APPL and AVAIL_MIN: without these two the kernel takes the
            // zeros here for its own.
            flags: 1 | 2 | 4,
            ..Default::default()
        };
        unsafe { ioctl_update::<{ cmd::PCM_SYNC_PTR }, _>(&self.fd, &mut sync) }?;

        let avail = if D::IS_PLAYBACK {
            self.buffer_size
                .wrapping_add(sync.hw_ptr)
                .wrapping_sub(sync.appl_ptr)
        } else {
            sync.hw_ptr.wrapping_sub(sync.appl_ptr)
        };
        Ok(avail.min(self.buffer_size))
    }

    /// Get playback/capture delay (latency) in frames.
    pub fn delay(&self) -> Result<usize> {
        let mut delay: i64 = 0;
        unsafe { ioctl_update::<{ cmd::PCM_DELAY }, _>(&self.fd, &mut delay) }?;
        Ok(delay.unsigned_abs() as usize)
    }

    /// Wait for the device to be ready for I/O.
    pub fn wait(&self, timeout_ms: u32) -> Result<bool> {
        use rustix::event::{PollFd, PollFlags, poll};
        let events = if D::IS_PLAYBACK {
            PollFlags::OUT
        } else {
            PollFlags::IN
        };
        let mut pfds = [PollFd::new(&self.fd, events)];
        let ts = sys::ms_to_timespec(timeout_ms);
        let n = poll(&mut pfds, Some(&ts)).map_err(Error::from)?;
        Ok(n > 0)
    }
}

// -- Playback-only --

impl Pcm<Prepared, Playback> {
    /// Write what to begin with, before `start`. Returns number of frames written.
    ///
    /// Fails as [`write`](Pcm::<Running, Playback>::write) does.
    pub fn write<S: Sample>(&mut self, data: &[S]) -> Result<usize> {
        self.write_frames(data)
    }
}

impl Pcm<Running, Playback> {
    /// Write interleaved audio samples. Returns number of frames written.
    ///
    /// Fails with [`Error::InvalidParam`] if `data` does not end with a whole frame, and
    /// with [`Error::WrongType`] if `S` is not the format configured.
    pub fn write<S: Sample>(&mut self, data: &[S]) -> Result<usize> {
        self.write_frames(data)
    }

    /// Recover from an underrun: to be written to and started again.
    ///
    /// Consumes `self` — on failure, the device fd is closed.
    pub fn recover(self) -> Result<Pcm<Prepared, Playback>> {
        unsafe { ioctl_none::<{ cmd::PCM_PREPARE }>(&self.fd) }?;
        Ok(self.transition())
    }
}

impl<S> Pcm<S, Playback> {
    fn write_frames<T: Sample>(&self, data: &[T]) -> Result<usize> {
        let frames = self.frames::<T>(data.len())?;
        let mut xfer = SndXferi {
            result: 0,
            buf: data.as_ptr() as *const u8,
            frames,
        };
        unsafe { ioctl_update::<{ cmd::PCM_WRITEI_FRAMES }, _>(&self.fd, &mut xfer) }?;
        Ok(xfer.result as usize)
    }
}

// -- Capture-only --

impl Pcm<Running, Capture> {
    /// Read interleaved audio samples. Returns number of frames read.
    ///
    /// Fails with [`Error::InvalidParam`] if `data` does not end with a whole frame, and
    /// with [`Error::WrongType`] if `S` is not the format configured.
    pub fn read<S: Sample>(&mut self, data: &mut [S]) -> Result<usize> {
        let frames = self.frames::<S>(data.len())?;
        let mut xfer = SndXferi {
            result: 0,
            buf: data.as_mut_ptr() as *const u8,
            frames,
        };
        unsafe { ioctl_update::<{ cmd::PCM_READI_FRAMES }, _>(&self.fd, &mut xfer) }?;
        Ok(xfer.result as usize)
    }

    /// Recover from an overrun: starts again.
    ///
    /// Consumes `self` — on failure, the device fd is closed.
    pub fn recover(self) -> Result<Pcm<Running, Capture>> {
        unsafe { ioctl_none::<{ cmd::PCM_PREPARE }>(&self.fd) }?;
        self.transition::<Prepared>().start()
    }
}

// -- Common (all states, all directions) --

impl<S, D: Dir> Pcm<S, D> {
    /// Borrow the underlying file descriptor.
    pub fn as_fd(&self) -> rustix::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Period size in frames (set after `configure`).
    pub fn period_size(&self) -> usize {
        self.period_size
    }

    /// Total ring buffer size in frames (set after `configure`).
    pub fn buffer_size(&self) -> usize {
        self.buffer_size
    }

    /// Number of channels.
    pub fn channels(&self) -> u32 {
        self.channels
    }

    /// The frames in `len` samples of `T`: the kernel reads or writes as many bytes as
    /// the format configured has in them, so both must be right.
    fn frames<T: Sample>(&self, len: usize) -> Result<usize> {
        let channels = self.channels as usize;
        if self.format != Some(T::FORMAT) {
            return Err(Error::WrongType);
        }
        if !len.is_multiple_of(channels) {
            return Err(Error::InvalidParam);
        }
        Ok(len / channels)
    }

    fn transition<T>(self) -> Pcm<T, D> {
        Pcm {
            fd: self.fd,
            period_size: self.period_size,
            buffer_size: self.buffer_size,
            channels: self.channels,
            format: self.format,
            _marker: PhantomData,
        }
    }
}

#[cfg(test)]
mod tests {
    use rustix::fs::{Mode, open};

    use super::*;

    /// A stream over a file that is no sound device, as if it was configured.
    fn pcm<S, D: Dir>(channels: u32, format: Option<Format>) -> Pcm<S, D> {
        Pcm {
            fd: open("/dev/null", OFlags::RDWR, Mode::empty()).unwrap(),
            period_size: 0,
            buffer_size: 0,
            channels,
            format,
            _marker: PhantomData,
        }
    }

    /// ENOTTY: the call got to the file, which knows no such request.
    const NOT_SOUND: Error = Error::Os(25);

    #[test]
    fn samples_that_are_no_whole_frames_are_refused() {
        let mut playback = pcm::<Running, Playback>(2, Some(Format::S16Le));
        assert_eq!(playback.write(&[0i16; 3]), Err(Error::InvalidParam));
        assert_eq!(playback.write(&[0i16; 4]), Err(NOT_SOUND));

        let mut capture = pcm::<Running, Capture>(2, Some(Format::S16Le));
        assert_eq!(capture.read(&mut [0i16; 3]), Err(Error::InvalidParam));
        assert_eq!(capture.read(&mut [0i16; 4]), Err(NOT_SOUND));
    }

    #[test]
    fn samples_of_another_format_are_refused() {
        let mut playback = pcm::<Running, Playback>(1, Some(Format::S32Le));
        assert_eq!(playback.write(&[0i16; 4]), Err(Error::WrongType));
        assert_eq!(playback.write(&[0f32; 4]), Err(Error::WrongType));

        let mut capture = pcm::<Running, Capture>(1, Some(Format::S32Le));
        assert_eq!(capture.read(&mut [0i16; 4]), Err(Error::WrongType));
        assert_eq!(capture.read(&mut [0i32; 4]), Err(NOT_SOUND));
    }

    #[test]
    fn a_config_of_zeros_is_refused() {
        for (rate, channels) in [(0, 2), (48000, 0)] {
            let config = Config::new(rate, channels, Format::S16Le);
            let configured = pcm::<Open, Capture>(0, None).configure(config);
            assert_eq!(configured.err(), Some(Error::InvalidParam));
        }
    }
}
