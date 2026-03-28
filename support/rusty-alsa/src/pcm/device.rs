//! PCM device with typestate lifecycle and direction safety.
//!
//! ```text
//! Open → configure() → Configured → prepare() → Prepared → start() → Running
//!                                                              ↑         │
//!                                                              └─ stop() ┘
//! ```

use core::ffi::CStr;
use core::marker::PhantomData;
use core::mem::ManuallyDrop;

use rustix::fd::{AsFd, OwnedFd};

use super::config::Config;
use super::format::Sample;
use crate::error::{Error, Result};
use crate::sys::{self, ioctl as cmd, ioctl_none, ioctl_update, pcm_abi::*};

// -- Direction --

mod sealed {
    pub trait Sealed {}
}

/// Sealed trait for PCM direction. Implemented by [`Playback`] and [`Capture`].
pub trait Dir: sealed::Sealed {
    #[doc(hidden)]
    const SUFFIX: u8;
    #[doc(hidden)]
    const IS_PLAYBACK: bool;
}

/// Audio playback (write samples to device).
pub struct Playback;
impl sealed::Sealed for Playback {}
impl Dir for Playback {
    const SUFFIX: u8 = b'p';
    const IS_PLAYBACK: bool = true;
}

/// Audio capture (read samples from device).
pub struct Capture;
impl sealed::Sealed for Capture {}
impl Dir for Capture {
    const SUFFIX: u8 = b'c';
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
    /// Open a PCM device for playback.
    pub fn playback(card: u32, device: u32) -> Result<Self> {
        open_pcm(card, device, false)
    }

    /// Open a PCM device for playback in nonblocking mode.
    ///
    /// When nonblocking, [`Pcm::write`] returns [`Error::WouldBlock`]
    /// instead of blocking when the device is not ready. Use [`Pcm::as_fd`]
    /// to register with an async reactor for readiness notifications.
    pub fn playback_nonblock(card: u32, device: u32) -> Result<Self> {
        open_pcm(card, device, true)
    }
}

impl Pcm<Open, Capture> {
    /// Open a PCM device for capture.
    pub fn capture(card: u32, device: u32) -> Result<Self> {
        open_pcm(card, device, false)
    }

    /// Open a PCM device for capture in nonblocking mode.
    ///
    /// When nonblocking, [`Pcm::read`] returns [`Error::WouldBlock`]
    /// instead of blocking when no data is available. Use [`Pcm::as_fd`]
    /// to register with an async reactor for readiness notifications.
    pub fn capture_nonblock(card: u32, device: u32) -> Result<Self> {
        open_pcm(card, device, true)
    }
}

fn open_pcm<D: Dir>(card: u32, device: u32, nonblock: bool) -> Result<Pcm<Open, D>> {
    use rustix::fs::{Mode, OFlags, open};
    let mut buf = [0u8; 40];
    let path = pcm_path(&mut buf, card, device, D::SUFFIX);
    let mut flags = OFlags::RDWR | OFlags::CLOEXEC;
    if nonblock {
        flags |= OFlags::NONBLOCK;
    }
    let fd = open(path, flags, Mode::empty()).map_err(Error::from)?;
    Ok(Pcm {
        fd,
        period_size: 0,
        buffer_size: 0,
        channels: 0,
        _marker: PhantomData,
    })
}

// -- Configure --

impl<D: Dir> Pcm<Open, D> {
    /// Configure hardware parameters and transition to `Configured` state.
    pub fn configure(self, cfg: Config) -> Result<Pcm<Configured, D>> {
        let mut hw = SndPcmHwParams::any();

        hw.masks[HW_PARAM_ACCESS].set_only(ACCESS_RW_INTERLEAVED);
        hw.masks[HW_PARAM_FORMAT].set_only(cfg.format as u32);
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
        sw.start_threshold = period_size;
        sw.stop_threshold = buffer_size;
        sw.boundary = (usize::MAX)
            .checked_div(buffer_size)
            .map(|q| q * buffer_size)
            .unwrap_or(0);

        unsafe { ioctl_update::<{ cmd::PCM_SW_PARAMS }, _>(&self.fd, &mut sw) }?;

        let (fd, ..) = self.into_parts();
        Ok(Pcm {
            fd,
            period_size,
            buffer_size,
            channels: cfg.channels,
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
        unsafe { ioctl_none::<{ cmd::PCM_DRAIN }>(&self.fd) }?;
        Ok(self.transition())
    }

    /// Stop immediately, discarding pending frames.
    pub fn stop(self) -> Result<Pcm<Prepared, D>> {
        unsafe { ioctl_none::<{ cmd::PCM_DROP }>(&self.fd) }?;
        Ok(self.transition())
    }

    /// Recover from an xrun (underrun/overrun). Re-prepares and restarts.
    ///
    /// Consumes `self` — on failure, the device fd is closed.
    pub fn recover(self) -> Result<Pcm<Running, D>> {
        unsafe {
            ioctl_none::<{ cmd::PCM_PREPARE }>(&self.fd)?;
            ioctl_none::<{ cmd::PCM_START }>(&self.fd)?;
        }
        Ok(self.transition())
    }

    /// Available frames in the ring buffer.
    pub fn avail(&self) -> Result<usize> {
        let mut sync = SndPcmSyncPtr::zeroed();
        sync.flags = 1; // SNDRV_PCM_SYNC_PTR_HWSYNC
        unsafe { ioctl_update::<{ cmd::PCM_SYNC_PTR }, _>(&self.fd, &mut sync) }?;

        let avail = if D::IS_PLAYBACK {
            self.buffer_size
                .wrapping_add(sync.hw_ptr())
                .wrapping_sub(sync.appl_ptr())
        } else {
            sync.hw_ptr().wrapping_sub(sync.appl_ptr())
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

impl Pcm<Running, Playback> {
    /// Write interleaved audio samples. Returns number of frames written.
    ///
    /// # Panics
    /// Panics if `data.len()` is not a multiple of the channel count.
    pub fn write<S: Sample>(&mut self, data: &[S]) -> Result<usize> {
        assert!(
            data.len().is_multiple_of(self.channels as usize),
            "data length must be a multiple of channel count"
        );
        let frames = data.len() / self.channels as usize;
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
    /// # Panics
    /// Panics if `data.len()` is not a multiple of the channel count.
    pub fn read<S: Sample>(&mut self, data: &mut [S]) -> Result<usize> {
        assert!(
            data.len().is_multiple_of(self.channels as usize),
            "data length must be a multiple of channel count"
        );
        let frames = data.len() / self.channels as usize;
        let mut xfer = SndXferi {
            result: 0,
            buf: data.as_mut_ptr() as *const u8,
            frames,
        };
        unsafe { ioctl_update::<{ cmd::PCM_READI_FRAMES }, _>(&self.fd, &mut xfer) }?;
        Ok(xfer.result as usize)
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

    fn transition<T>(self) -> Pcm<T, D> {
        let (fd, period_size, buffer_size, channels) = self.into_parts();
        Pcm {
            fd,
            period_size,
            buffer_size,
            channels,
            _marker: PhantomData,
        }
    }

    /// Deconstruct without running Drop (transfers OwnedFd ownership).
    fn into_parts(self) -> (OwnedFd, usize, usize, u32) {
        let me = ManuallyDrop::new(self);
        unsafe {
            (
                core::ptr::read(&me.fd),
                me.period_size,
                me.buffer_size,
                me.channels,
            )
        }
    }
}

// -- Path helpers --

/// Format `/dev/snd/pcmC{card}D{device}{suffix}\0` into a stack buffer.
fn pcm_path(buf: &mut [u8; 40], card: u32, device: u32, suffix: u8) -> &CStr {
    let mut i = 0;
    for &b in b"/dev/snd/pcmC" {
        buf[i] = b;
        i += 1;
    }
    i += sys::fmt_u32(&mut buf[i..], card);
    buf[i] = b'D';
    i += 1;
    i += sys::fmt_u32(&mut buf[i..], device);
    buf[i] = suffix;
    i += 1;
    buf[i] = 0;
    CStr::from_bytes_with_nul(&buf[..i + 1]).unwrap()
}
