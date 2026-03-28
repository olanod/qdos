use std::collections::HashMap;

use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::{Envelope, Msg, audio};
use tokio::{fs, io};
use tracing::{debug, trace, warn};

use super::read_sysfs_trimmed;

/// Manages a single ALSA sound card. Probes PCM devices via sysfs on startup
/// and publishes audio events to the broker.
pub struct Audio {
    broker: ActorRef<Broker<Envelope>>,
    card: u32,
    info: Option<audio::CardInfo>,
}

impl Audio {
    pub fn new(broker: ActorRef<Broker<Envelope>>, card: u32) -> Self {
        Audio {
            broker,
            card,
            info: None,
        }
    }

    async fn publish(&self, topic: &str, event: audio::Event) {
        let _ = self
            .broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, audio::Msg::Event(event)),
            })
            .await
            .inspect_err(|e| warn!("broker publish: {e}"));
    }

    /// Count PCM subdevices by scanning /sys/class/sound/pcmC{card}D*{suffix}
    async fn count_pcm_devices(card: u32, suffix: &str) -> u32 {
        let mut count = 0;
        let Ok(mut entries) = fs::read_dir("/sys/class/sound").await else {
            return 0;
        };
        let prefix = format!("pcmC{card}D");
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.starts_with(&prefix) && name_str.ends_with(suffix) {
                count += 1;
            }
        }
        count
    }

    /// Enumerate PCM devices for this card with the given direction suffix.
    /// `suffix` is "c" for capture, "p" for playback.
    async fn probe_pcm_devices(card: u32, suffix: &str) -> Vec<(u32, String)> {
        let mut devices = Vec::new();
        let Ok(mut entries) = fs::read_dir("/sys/class/sound").await else {
            return devices;
        };
        let prefix = format!("pcmC{card}D");
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with(&prefix) || !name_str.ends_with(suffix) {
                continue;
            }
            let mid = &name_str[prefix.len()..name_str.len() - suffix.len()];
            let Ok(device) = mid.parse::<u32>() else {
                continue;
            };
            let dev_name =
                read_sysfs_trimmed(&format!("/proc/asound/card{card}/pcm{device}{suffix}/info"))
                    .await;
            let dev_name = if dev_name.is_empty() {
                read_sysfs_trimmed(&entry.path().join("id").to_string_lossy())
                    .await
            } else {
                dev_name
                    .lines()
                    .find_map(|l| l.strip_prefix("name: "))
                    .unwrap_or("")
                    .to_owned()
            };
            devices.push((device, dev_name));
        }
        devices
    }

    /// Enumerate capture devices for this card.
    pub(crate) async fn probe_captures(card: u32) -> Vec<audio::CaptureDevice> {
        Self::probe_pcm_devices(card, "c")
            .await
            .into_iter()
            .map(|(device, name)| audio::CaptureDevice { card, device, name })
            .collect()
    }

    /// Enumerate playback devices for this card.
    pub(crate) async fn probe_playbacks(card: u32) -> Vec<audio::PlaybackDevice> {
        Self::probe_pcm_devices(card, "p")
            .await
            .into_iter()
            .map(|(device, name)| audio::PlaybackDevice { card, device, name })
            .collect()
    }
}

#[messages]
impl Audio {
    #[message]
    pub fn card_info(&self) -> Option<audio::CardInfo> {
        self.info.clone()
    }

    #[message]
    pub async fn list_captures(&self) -> Vec<audio::CaptureDevice> {
        Self::probe_captures(self.card).await
    }

    #[message]
    pub async fn list_playbacks(&self) -> Vec<audio::PlaybackDevice> {
        Self::probe_playbacks(self.card).await
    }
}

impl Actor for Audio {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        mut this: Self::Args,
        _actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        trace!("Probing sound card {}", this.card);

        let sys_path = format!("/sys/class/sound/card{}", this.card);
        let name = read_sysfs_trimmed(&format!("{sys_path}/id")).await;
        let capture_count = Self::count_pcm_devices(this.card, "c").await;
        let playback_count = Self::count_pcm_devices(this.card, "p").await;

        let info = audio::CardInfo {
            index: this.card,
            name,
            capture_count,
            playback_count,
        };

        debug!(
            "Sound card {}: \"{}\" — {}p/{}c",
            this.card, info.name, info.playback_count, info.capture_count,
        );

        this.publish("audio/ready", audio::Event::CardReady(info.clone()))
            .await;
        this.info = Some(info);
        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        if self.broker.is_alive() {
            self.publish("audio/lost", audio::Event::CardLost { card: self.card })
                .await;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// AudioManager — aggregates card state and handles client requests
// ---------------------------------------------------------------------------

/// Subscribes to `audio/*` on the broker, tracks card state from events,
/// and responds to `ListCards` / `ListCaptures` requests.
pub struct AudioManager {
    broker: ActorRef<Broker<Envelope>>,
    cards: HashMap<u32, audio::CardInfo>,
}

pub fn audio_manager(broker: ActorRef<Broker<Envelope>>) -> ActorRef<AudioManager> {
    AudioManager::spawn(AudioManager {
        broker,
        cards: HashMap::new(),
    })
}

impl AudioManager {
    async fn publish_response(&self, topic: &str, response: audio::Response) {
        let _ = self
            .broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, audio::Msg::Response(response)),
            })
            .await
            .inspect_err(|e| warn!("broker publish: {e}"));
    }
}

/// Receive audio events and requests delivered by the broker.
impl Message<Envelope> for AudioManager {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        match envelope.msg {
            Msg::Audio(audio::Msg::Event(event)) => match event {
                audio::Event::CardReady(info) => {
                    debug!("AudioManager: card {} ready", info.index);
                    self.cards.insert(info.index, info);
                }
                audio::Event::CardLost { card } => {
                    debug!("AudioManager: card {card} lost");
                    self.cards.remove(&card);
                }
            },
            Msg::Audio(audio::Msg::Request(request)) => match request {
                audio::Request::ListCards => {
                    let cards: Vec<_> = self.cards.values().cloned().collect();
                    self.publish_response("audio/cards", audio::Response::Cards(cards))
                        .await;
                }
                audio::Request::ListCaptures { card } => {
                    let captures = Audio::probe_captures(card).await;
                    self.publish_response(
                        "audio/captures",
                        audio::Response::Captures(captures),
                    )
                    .await;
                }
                audio::Request::ListPlaybacks { card } => {
                    let playbacks = Audio::probe_playbacks(card).await;
                    self.publish_response(
                        "audio/playbacks",
                        audio::Response::Playbacks(playbacks),
                    )
                    .await;
                }
            },
            _ => {}
        }
    }
}

impl Actor for AudioManager {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(this: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        let _ = this
            .broker
            .tell(Subscribe {
                topic: Pattern::new("audio/*").expect("valid pattern"),
                recipient: actor_ref.recipient(),
            })
            .await;
        debug!("Audio manager started");
        Ok(this)
    }
}
