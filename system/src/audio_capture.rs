//! Audio capture service: mic → conduits ring buffer.
//!
//! Waits for a sound card to appear (via `audio/card_ready` broker event),
//! opens the first capture device, and streams PCM data into a shared ring
//! buffer. Aipes and other consumers can create `RingConsumer`s from the
//! published fd.

use std::sync::Arc;

use conduits::stream::{Source, audio::{AudioConfig, AudioSource}};
use conduits::stream::ring::RingProducer;
use kameo::prelude::*;
use qdos_system_api::Envelope;
use tokio::io::unix::AsyncFd;
use tracing::{debug, info, warn};

use crate::BrokerRef;

/// Actor that manages audio capture from the system microphone.
pub struct AudioCapture {
    broker: BrokerRef,
    config: AudioConfig,
    capture_handle: Option<tokio::task::JoinHandle<()>>,
}

impl AudioCapture {
    pub fn new(broker: BrokerRef) -> Self {
        Self {
            broker,
            config: AudioConfig::speech(),
            capture_handle: None,
        }
    }

    /// Start capturing from card `card`, device 0.
    fn start_capture(&mut self, card: u32) {
        if self.capture_handle.is_some() {
            debug!("audio_capture: already capturing, ignoring card {card}");
            return;
        }

        let config = self.config.clone();
        let broker = self.broker.clone();

        let handle = tokio::spawn(async move {
            if let Err(e) = capture_loop(card, config, broker).await {
                warn!("audio_capture: capture loop exited: {e}");
            }
        });

        self.capture_handle = Some(handle);
        info!("audio_capture: started on card {card}");
    }

    fn stop_capture(&mut self) {
        if let Some(handle) = self.capture_handle.take() {
            handle.abort();
            info!("audio_capture: stopped");
        }
    }
}

impl Actor for AudioCapture {
    type Args = Self;
    type Error = std::io::Error;

    async fn on_start(this: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        // Subscribe to audio card events to know when a mic is available.
        let _id = this.broker.ask(qdos_broker::Subscribe {
            pattern: "audio/*".into(),
            recipient: actor_ref.recipient(),
            policy: qdos_broker::Policy::BestEffort,
        }).await.map_err(|e| std::io::Error::other(e.to_string()))?;

        debug!("audio_capture: waiting for sound card");
        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        self.stop_capture();
        Ok(())
    }
}

impl Message<Arc<Envelope>> for AudioCapture {
    type Reply = ();

    async fn handle(&mut self, env: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        let env = Arc::unwrap_or_clone(env);
        match env.msg {
            qdos_system_api::Msg::Audio(qdos_system_api::audio::Msg::Event(
                qdos_system_api::audio::Event::CardReady(info),
            )) => {
                if info.capture_count > 0 {
                    info!("audio_capture: card {} ({}) has {} capture device(s)",
                        info.index, info.name, info.capture_count);
                    self.start_capture(info.index);
                }
            }
            qdos_system_api::Msg::Audio(qdos_system_api::audio::Msg::Event(
                qdos_system_api::audio::Event::CardLost { card },
            )) => {
                info!("audio_capture: card {card} lost");
                self.stop_capture();
            }
            _ => {}
        }
    }
}

/// The actual capture loop: open ALSA → read → push to ring.
async fn capture_loop(
    card: u32,
    config: AudioConfig,
    _broker: BrokerRef,
) -> std::io::Result<()> {
    let source = AudioSource::<i16>::open(card, 0, &config)
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    let block_size = source.block_size();
    let frame_bytes = block_size * 2; // i16 = 2 bytes per sample
    let ring = RingProducer::new(64, frame_bytes)
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    info!(
        "audio_capture: capturing card {card} device 0 — {}Hz {}ch, block_size={block_size}",
        config.rate, config.channels
    );

    // TODO: publish ring fd to broker so consumers can attach.
    // For now, log that capture is active.

    let async_fd = AsyncFd::with_interest(source, tokio::io::Interest::READABLE)?;
    let mut buf = vec![0i16; block_size];

    loop {
        let mut guard = async_fd.readable().await?;
        match async_fd.get_ref().read(&mut buf) {
            Ok(n) => {
                let bytes: &[u8] = unsafe {
                    std::slice::from_raw_parts(buf.as_ptr() as *const u8, n * 2)
                };
                ring.push(bytes);
                guard.clear_ready();
            }
            Err(conduits::Error::WouldBlock) => {
                guard.clear_ready();
            }
            Err(e) => {
                warn!("audio_capture: read error: {e}");
                return Err(std::io::Error::other(e.to_string()));
            }
        }
    }
}
