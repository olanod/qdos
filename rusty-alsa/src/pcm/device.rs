//! PCM device with typestate lifecycle.
//!
//! ```text
//! Open → configure() → Configured → prepare() → Prepared → start() → Running
//!                                                              ↑         │
//!                                                              └─ stop() ┘
//! ```

use core::marker::PhantomData;
use crate::error::{Error, Result};
use crate::sys::{ioctl as cmd, pcm_abi::*, syscall};
use super::config::{Config, Direction};
use super::format::Sample;

// -- Typestate markers --

/// Device opened, not yet configured.
pub struct Open(());
/// Hardware parameters negotiated.
pub struct Configured(());
/// Device prepared for I/O.
pub struct Prepared(());
/// Actively streaming audio.
pub struct Running(());

/// A PCM audio device.
///
/// The type parameter `S` tracks the device state at compile time.
/// Only operations valid for the current state are available.
pub struct Pcm<S> {
    fd: i32,
    dir: Direction,
    period_size: usize,
    buffer_size: usize,
    channels: u32,
    _state: PhantomData<S>,
}

impl Pcm<Open> {
    /// Open a PCM device by card and device number.
    ///
    /// `card`: sound card index (usually 0).
    /// `device`: PCM device index (usually 0).
    /// `dir`: playback or capture.
    pub fn open(card: u32, device: u32, dir: Direction) -> Result<Pcm<Open>> {
        let suffix = match dir {
            Direction::Playback => b'p',
            Direction::Capture => b'c',
        };
        let mut path = [0u8; 32];
        let n = fmt_path(&mut path, b"/dev/snd/pcmC", card, b"D", device, suffix);
        let fd = syscall::open_rdwr(&path[..n + 1]).map_err(Error::from_errno)?;
        Ok(Pcm {
            fd,
            dir,
            period_size: 0,
            buffer_size: 0,
            channels: 0,
            _state: PhantomData,
        })
    }

    /// Configure hardware parameters and transition to `Configured` state.
    pub fn configure(self, cfg: Config) -> Result<Pcm<Configured>> {
        let mut hw = SndPcmHwParams::any();

        // Constrain access to RW interleaved
        hw.masks[HW_PARAM_ACCESS].set_only(ACCESS_RW_INTERLEAVED);

        // Constrain format
        hw.masks[HW_PARAM_FORMAT].set_only(cfg.format as u32);

        // Constrain channels and rate
        hw.intervals[HW_PARAM_CHANNELS] = SndInterval::exact(cfg.channels);
        hw.intervals[HW_PARAM_RATE] = SndInterval::exact(cfg.rate);

        // Optional constraints
        if let Some(ps) = cfg.period_size {
            hw.intervals[HW_PARAM_PERIOD_SIZE] = SndInterval::exact(ps);
        }
        if let Some(p) = cfg.periods {
            hw.intervals[HW_PARAM_PERIODS] = SndInterval::exact(p);
        }
        if let Some(bs) = cfg.buffer_size {
            hw.intervals[HW_PARAM_BUFFER_SIZE] = SndInterval::exact(bs);
        }

        // Negotiate with kernel
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::PCM_HW_PARAMS, &mut hw) })?;

        // Read back actual values
        let period_size = hw.intervals[HW_PARAM_PERIOD_SIZE].min as usize;
        let buffer_size = hw.intervals[HW_PARAM_BUFFER_SIZE].min as usize;

        // Set software parameters
        let mut sw = SndPcmSwParams::zeroed();
        sw.avail_min = period_size;
        sw.start_threshold = period_size;
        sw.stop_threshold = buffer_size;
        // boundary = buffer_size × (ULONG_MAX / buffer_size) — standard ALSA convention
        sw.boundary = if buffer_size > 0 {
            let max = usize::MAX;
            (max / buffer_size) * buffer_size
        } else {
            0
        };

        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::PCM_SW_PARAMS, &mut sw) })?;

        Ok(Pcm {
            fd: self.fd,
            dir: self.dir,
            period_size,
            buffer_size,
            channels: cfg.channels,
            _state: PhantomData,
        })
    }
}

impl Pcm<Configured> {
    /// Prepare the device for I/O.
    pub fn prepare(self) -> Result<Pcm<Prepared>> {
        Error::from_raw(unsafe {
            syscall::ioctl_none(self.fd, cmd::PCM_PREPARE).map(|()| 0)
        })?;
        Ok(self.transition())
    }
}

impl Pcm<Prepared> {
    /// Start the stream.
    pub fn start(self) -> Result<Pcm<Running>> {
        Error::from_raw(unsafe {
            syscall::ioctl_none(self.fd, cmd::PCM_START).map(|()| 0)
        })?;
        Ok(self.transition())
    }
}

impl Pcm<Running> {
    /// Write interleaved audio samples. Returns number of frames written.
    pub fn write<S: Sample>(&mut self, data: &[S]) -> Result<usize> {
        let frames = data.len() / self.channels as usize;
        let mut xfer = SndXferi {
            result: 0,
            buf: data.as_ptr() as *mut u8,
            frames,
        };
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::PCM_WRITEI_FRAMES, &mut xfer) })?;
        Ok(xfer.result as usize)
    }

    /// Read interleaved audio samples. Returns number of frames read.
    pub fn read<S: Sample>(&mut self, data: &mut [S]) -> Result<usize> {
        let frames = data.len() / self.channels as usize;
        let mut xfer = SndXferi {
            result: 0,
            buf: data.as_mut_ptr() as *mut u8,
            frames,
        };
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::PCM_READI_FRAMES, &mut xfer) })?;
        Ok(xfer.result as usize)
    }

    /// Drain — block until all pending frames are played.
    pub fn drain(self) -> Result<Pcm<Configured>> {
        Error::from_raw(unsafe {
            syscall::ioctl_none(self.fd, cmd::PCM_DRAIN).map(|()| 0)
        })?;
        Ok(self.transition())
    }

    /// Stop immediately, discarding pending frames.
    pub fn stop(self) -> Result<Pcm<Prepared>> {
        Error::from_raw(unsafe {
            syscall::ioctl_none(self.fd, cmd::PCM_DROP).map(|()| 0)
        })?;
        Ok(self.transition())
    }

    /// Recover from an xrun (underrun/overrun). Re-prepares and restarts.
    pub fn recover(&mut self) -> Result<()> {
        unsafe { syscall::ioctl_none(self.fd, cmd::PCM_PREPARE).map_err(|e| Error::from_errno(e))?; }
        unsafe { syscall::ioctl_none(self.fd, cmd::PCM_START).map_err(|e| Error::from_errno(e))?; }
        Ok(())
    }

    /// Available frames in the ring buffer.
    pub fn avail(&self) -> Result<usize> {
        let mut sync = SndPcmSyncPtrFlat {
            flags: 1, // SNDRV_PCM_SYNC_PTR_HWSYNC
            s_reserved: [0; 64],
            c_reserved: [0; 64],
        };
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::PCM_SYNC_PTR, &mut sync) })?;

        // Extract hw_ptr from status union (offset 8 in the 64-byte status block)
        let hw_ptr = usize::from_ne_bytes(sync.s_reserved[8..8 + core::mem::size_of::<usize>()].try_into().unwrap());
        let appl_ptr = usize::from_ne_bytes(sync.c_reserved[..core::mem::size_of::<usize>()].try_into().unwrap());

        let avail = if self.dir == Direction::Playback {
            self.buffer_size.wrapping_add(hw_ptr).wrapping_sub(appl_ptr)
        } else {
            hw_ptr.wrapping_sub(appl_ptr)
        };
        Ok(avail % (self.buffer_size + 1))
    }

    /// Get playback delay (latency) in frames.
    pub fn delay(&self) -> Result<usize> {
        let mut delay: i64 = 0;
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::PCM_DELAY, &mut delay) })?;
        Ok(delay.unsigned_abs() as usize)
    }
}

/// Wait for the device to be ready for I/O.
impl Pcm<Running> {
    pub fn wait(&self, timeout_ms: u32) -> Result<bool> {
        let events = match self.dir {
            Direction::Playback => syscall::POLLOUT,
            Direction::Capture => syscall::POLLIN,
        };
        let mut pfd = syscall::PollFd {
            fd: self.fd,
            events,
            revents: 0,
        };
        let n = syscall::ppoll(&mut [pfd], Some(timeout_ms)).map_err(Error::from_errno)?;
        Ok(n > 0)
    }
}

// -- Common impls --

impl<S> Pcm<S> {
    /// Raw file descriptor, for integration with external event loops.
    pub fn as_raw_fd(&self) -> i32 {
        self.fd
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

    fn transition<T>(self) -> Pcm<T> {
        let pcm = Pcm {
            fd: self.fd,
            dir: self.dir,
            period_size: self.period_size,
            buffer_size: self.buffer_size,
            channels: self.channels,
            _state: PhantomData,
        };
        core::mem::forget(self); // prevent Drop from closing fd
        pcm
    }
}

impl<S> Drop for Pcm<S> {
    fn drop(&mut self) {
        let _ = syscall::close(self.fd);
    }
}

// -- Helpers --

/// Format a /dev/snd/ path into a stack buffer. Returns index of the NUL byte.
fn fmt_path(buf: &mut [u8; 32], prefix: &[u8], n1: u32, mid: &[u8], n2: u32, suffix: u8) -> usize {
    let mut i = 0;
    for &b in prefix { buf[i] = b; i += 1; }
    i += fmt_u32(&mut buf[i..], n1);
    for &b in mid { buf[i] = b; i += 1; }
    i += fmt_u32(&mut buf[i..], n2);
    buf[i] = suffix;
    i += 1;
    buf[i] = 0; // NUL terminator
    i
}

fn fmt_u32(buf: &mut [u8], val: u32) -> usize {
    if val == 0 {
        buf[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 10];
    let mut n = val;
    let mut len = 0;
    while n > 0 {
        tmp[len] = b'0' + (n % 10) as u8;
        n /= 10;
        len += 1;
    }
    for j in 0..len {
        buf[j] = tmp[len - 1 - j];
    }
    len
}
