//! Audio capture and playback via ALSA.

use std::os::unix::io::{AsFd, BorrowedFd};

use rusty_alsa::pcm::{self, Config, Pcm, Sample};

use crate::{Error, Result, Sink, Source};

/// Audio capture configuration.
#[derive(Debug, Clone)]
pub struct AudioConfig {
    pub rate: u32,
    pub channels: u32,
    pub period_size: u32,
    pub periods: u32,
}

impl AudioConfig {
    /// Config tuned for speech-to-text: 16kHz mono, small periods for low latency.
    pub fn speech() -> Self {
        AudioConfig {
            rate: 16_000,
            channels: 1,
            period_size: 512,
            periods: 4,
        }
    }

    /// Config for general audio capture: 48kHz stereo.
    pub fn standard() -> Self {
        AudioConfig {
            rate: 48_000,
            channels: 2,
            period_size: 1024,
            periods: 4,
        }
    }

    fn to_alsa_config<S: Sample>(&self) -> Config {
        Config::new(self.rate, self.channels, S::FORMAT)
            .period_size(self.period_size)
            .periods(self.periods)
    }
}

/// An audio capture source backed by ALSA PCM.
///
/// Implements [`AsFd`] so callers can register the PCM fd with an async
/// reactor (e.g. tokio's `AsyncFd`) and await read-readiness before
/// calling [`Source::read`].
pub struct AudioSource<S: Sample = i16> {
    pcm: Option<Pcm<pcm::Running, pcm::Capture>>,
    period_size: usize,
    channels: u32,
    _sample: core::marker::PhantomData<S>,
}

impl<S: Sample> AudioSource<S> {
    /// Open a capture device and start streaming.
    pub fn open(card: u32, device: u32, cfg: AudioConfig) -> Result<Self> {
        Self::open_inner(Pcm::capture(card, device)?, cfg)
    }

    /// Open a capture device in nonblocking mode and start streaming.
    ///
    /// The [`Source::read`] impl will yield when no data is available,
    /// polling the fd with 1 ms granularity.
    pub fn open_nonblock(card: u32, device: u32, cfg: AudioConfig) -> Result<Self> {
        Self::open_inner(Pcm::capture_nonblock(card, device)?, cfg)
    }

    fn open_inner(pcm: Pcm<pcm::Open, pcm::Capture>, cfg: AudioConfig) -> Result<Self> {
        let pcm = pcm
            .configure(cfg.to_alsa_config::<S>())?
            .prepare()?
            .start()?;
        let period_size = pcm.period_size();
        let channels = pcm.channels();
        Ok(AudioSource {
            pcm: Some(pcm),
            period_size,
            channels,
            _sample: core::marker::PhantomData,
        })
    }

    fn pcm_mut(&mut self) -> Result<&mut Pcm<pcm::Running, pcm::Capture>> {
        self.pcm.as_mut().ok_or(Error::Disconnected)
    }

    fn recover(&mut self) -> Result<()> {
        let pcm = self.pcm.take().ok_or(Error::Disconnected)?;
        self.pcm = Some(pcm.recover()?);
        Ok(())
    }
}

impl<S: Sample> AsFd for AudioSource<S> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.pcm.as_ref().expect("not disconnected").as_fd()
    }
}

impl<S: Sample> Source for AudioSource<S> {
    type Frame = S;

    async fn read(&mut self, buf: &mut [S]) -> Result<usize> {
        loop {
            match self.pcm_mut()?.read(buf) {
                Ok(n) => return Ok(n),
                Err(rusty_alsa::Error::WouldBlock) => {
                    let fd = self.pcm.as_ref().ok_or(Error::Disconnected)?.as_fd();
                    crate::poll::wait_readable(fd).await;
                }
                Err(rusty_alsa::Error::Xrun) => {
                    self.recover()?;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn block_size(&self) -> usize {
        self.period_size * self.channels as usize
    }
}

/// An audio playback sink backed by ALSA PCM.
///
/// Implements [`AsFd`] for async reactor integration.
pub struct AudioSink<S: Sample = i16> {
    pcm: Option<Pcm<pcm::Running, pcm::Playback>>,
    _sample: core::marker::PhantomData<S>,
}

impl<S: Sample> AudioSink<S> {
    /// Open a playback device and start streaming.
    pub fn open(card: u32, device: u32, cfg: AudioConfig) -> Result<Self> {
        Self::open_inner(Pcm::playback(card, device)?, cfg)
    }

    /// Open a playback device in nonblocking mode and start streaming.
    ///
    /// The [`Sink::write`] impl will yield when the device is not ready,
    /// polling the fd with 1 ms granularity.
    pub fn open_nonblock(card: u32, device: u32, cfg: AudioConfig) -> Result<Self> {
        Self::open_inner(Pcm::playback_nonblock(card, device)?, cfg)
    }

    fn open_inner(pcm: Pcm<pcm::Open, pcm::Playback>, cfg: AudioConfig) -> Result<Self> {
        let pcm = pcm
            .configure(cfg.to_alsa_config::<S>())?
            .prepare()?
            .start()?;
        Ok(AudioSink {
            pcm: Some(pcm),
            _sample: core::marker::PhantomData,
        })
    }

    fn pcm_mut(&mut self) -> Result<&mut Pcm<pcm::Running, pcm::Playback>> {
        self.pcm.as_mut().ok_or(Error::Disconnected)
    }

    fn recover(&mut self) -> Result<()> {
        let pcm = self.pcm.take().ok_or(Error::Disconnected)?;
        self.pcm = Some(pcm.recover()?);
        Ok(())
    }
}

impl<S: Sample> AsFd for AudioSink<S> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.pcm.as_ref().expect("not disconnected").as_fd()
    }
}

impl<S: Sample> Sink for AudioSink<S> {
    type Frame = S;

    async fn write(&mut self, buf: &[S]) -> Result<usize> {
        loop {
            match self.pcm_mut()?.write(buf) {
                Ok(n) => return Ok(n),
                Err(rusty_alsa::Error::WouldBlock) => {
                    let fd = self.pcm.as_ref().ok_or(Error::Disconnected)?.as_fd();
                    crate::poll::wait_writable(fd).await;
                }
                Err(rusty_alsa::Error::Xrun) => {
                    self.recover()?;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}
