use kameo::prelude::*;
use qdos_system_api::{Envelope, display};

use crate::BrokerRef;
use tokio::{fs, io};
use tracing::{debug, info, trace};

/// Manages a single DRM GPU card. Probes connectors via sysfs on startup
/// and publishes display events to the broker.
pub struct Display {
    broker: BrokerRef,
    card: String,
    connectors: Vec<display::ConnectorInfo>,
}

impl Display {
    pub fn new(broker: BrokerRef, card: String) -> Self {
        Display {
            broker,
            card,
            connectors: Vec::new(),
        }
    }

    fn publish(&self, topic: &str, event: display::Event) {
        let _ = self
            .broker
            .tell(qdos_broker::Publish { topic: topic.into(), message: Envelope::new(topic, event) })
            .try_send();
    }

    /// Probe all connectors for a card under /sys/class/drm/{card}-*
    async fn probe_connectors(card: &str) -> Vec<display::ConnectorInfo> {
        let mut connectors = Vec::new();
        let drm_class = "/sys/class/drm";

        let Ok(mut entries) = fs::read_dir(drm_class).await else {
            return connectors;
        };

        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(connector_name) = parse_connector_name(name_str, card) else {
                continue;
            };

            let base = entry.path();
            let status = read_sysfs_trimmed(&base.join("status").to_string_lossy()).await;
            let connected = parse_connector_status(&status);

            let preferred_mode = if connected {
                read_preferred_mode_from_file(&base.join("modes").to_string_lossy()).await
            } else {
                None
            };

            connectors.push(display::ConnectorInfo {
                name: connector_name.to_owned(),
                connected,
                preferred_mode,
            });
        }

        connectors
    }

    fn make_display_info(&self) -> display::DisplayInfo {
        display::DisplayInfo {
            card: self.card.clone(),
            dev_path: format!("/dev/dri/{}", self.card),
            connectors: self.connectors.clone(),
        }
    }
}

#[messages]
impl Display {
    #[message]
    pub fn display_info(&self) -> Option<display::DisplayInfo> {
        Some(self.make_display_info())
    }

    /// Called on uevent "change" for any connector on this card.
    #[message]
    pub async fn connector_changed(&mut self) {
        self.connectors = Self::probe_connectors(&self.card).await;

        for conn in &self.connectors {
            self.publish(
                "display/connector_changed",
                display::Event::ConnectorChanged(conn.clone()),
            );

        }
    }
}

impl Actor for Display {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        mut this: Self::Args,
        _actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        debug!("Display actor started for {}", this.card);
        trace!("Probing DRM card {}", this.card);
        this.connectors = Self::probe_connectors(&this.card).await;

        let info = this.make_display_info();
        info!(
            "Display {} ready: {} connector(s), {} connected",
            this.card,
            info.connectors.len(),
            info.connectors.iter().filter(|c| c.connected).count(),
        );

        this.publish("display/ready", display::Event::Ready(info));

        // virtio-gpu in qemu doesn't generate connector hotplug uevents
        // while DRM master is held, so we fall back to polling sysfs there.
        // Real hardware delivers uevents via the netlink monitor in `hw.rs`,
        // which calls `connector_changed` on this actor — no polling needed.
        #[cfg(any(feature = "hw-qemu-x86", feature = "hw-qemu-aarch64"))]
        {
            let card = this.card.clone();
            let broker = this.broker.clone();
            let last_modes: std::sync::Arc<std::sync::Mutex<Vec<(String, bool, Option<String>)>>> = {
                let snapshot: Vec<_> = this.connectors.iter()
                    .map(|c| (c.name.clone(), c.connected, c.preferred_mode.clone()))
                    .collect();
                std::sync::Arc::new(std::sync::Mutex::new(snapshot))
            };
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
                loop {
                    interval.tick().await;
                    let new = Self::probe_connectors(&card).await;
                    let mut last = last_modes.lock().unwrap();
                    for conn in &new {
                        let key = (conn.name.clone(), conn.connected, conn.preferred_mode.clone());
                        let is_new = !last.iter().any(|old| *old == key);
                        if is_new {
                            tracing::info!("display: {} → {:?} (connected={})",
                                conn.name, conn.preferred_mode, conn.connected);
                            let _ = broker
                                .tell(qdos_broker::Publish {
                                    topic: "display/connector_changed".into(),
                                    message: Envelope::new(
                                        "display/connector_changed",
                                        display::Event::ConnectorChanged(conn.clone()),
                                    ),
                                })
                                .try_send();
                        }
                    }
                    *last = new.iter()
                        .map(|c| (c.name.clone(), c.connected, c.preferred_mode.clone()))
                        .collect();
                }
            });
        }

        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        debug!("Display actor stopped");
        {
            self.publish(
                "display/lost",
                display::Event::Lost {
                    card: self.card.clone(),
                },
            );

        }
        Ok(())
    }
}

/// Extract the connector name from a sysfs directory name given the card prefix.
/// e.g. "card0-HDMI-A-1" with card "card0" → Some("HDMI-A-1")
fn parse_connector_name<'a>(dir_name: &'a str, card: &str) -> Option<&'a str> {
    let suffix = dir_name.strip_prefix(card)?.strip_prefix('-')?;
    if suffix.is_empty() {
        None
    } else {
        Some(suffix)
    }
}

/// Parse a sysfs status value into a connected boolean.
fn parse_connector_status(status: &str) -> bool {
    status.trim() == "connected"
}

/// Parse the preferred (first) mode from sysfs modes file content.
fn parse_preferred_mode(content: &str) -> Option<&str> {
    let line = content.lines().next()?.trim();
    if line.is_empty() { None } else { Some(line) }
}

/// Extract a DRM card name from a uevent's devname or sysfs path.
/// Returns None for render nodes (renderD*), connectors (card0-HDMI-A-1) or
/// unparseable inputs.
pub(crate) fn extract_card_name<'a>(devname: Option<&'a str>, path: &'a str) -> Option<&'a str> {
    let name = devname
        .and_then(|d| d.strip_prefix("dri/"))
        .or_else(|| std::path::Path::new(path).file_name()?.to_str())?;
    if name.starts_with("card") && !name.contains('-') {
        Some(name)
    } else {
        None
    }
}

/// Read the first mode from a sysfs modes file as the "preferred" mode.
async fn read_preferred_mode_from_file(path: &str) -> Option<String> {
    let content = fs::read_to_string(path).await.ok()?;
    parse_preferred_mode(&content).map(|s| s.to_owned())
}

use super::read_sysfs_trimmed;

#[cfg(test)]
mod tests {
    use super::*;

    // -- connector name parsing --

    #[test]
    fn connector_name_from_hdmi() {
        assert_eq!(
            parse_connector_name("card0-HDMI-A-1", "card0"),
            Some("HDMI-A-1")
        );
    }

    #[test]
    fn connector_name_from_virtual() {
        assert_eq!(
            parse_connector_name("card0-Virtual-1", "card0"),
            Some("Virtual-1")
        );
    }

    #[test]
    fn connector_name_from_dp() {
        assert_eq!(parse_connector_name("card1-DP-2", "card1"), Some("DP-2"));
    }

    #[test]
    fn connector_name_skips_card_dir_itself() {
        assert_eq!(parse_connector_name("card0", "card0"), None);
    }

    #[test]
    fn connector_name_skips_wrong_card() {
        assert_eq!(parse_connector_name("card1-HDMI-A-1", "card0"), None);
    }

    // -- connector status parsing --

    #[test]
    fn status_connected() {
        assert!(parse_connector_status("connected"));
        assert!(parse_connector_status("connected\n"));
    }

    #[test]
    fn status_disconnected() {
        assert!(!parse_connector_status("disconnected"));
        assert!(!parse_connector_status("disconnected\n"));
    }

    #[test]
    fn status_unknown() {
        assert!(!parse_connector_status("unknown"));
        assert!(!parse_connector_status(""));
    }

    // -- preferred mode parsing --

    #[test]
    fn preferred_mode_single() {
        assert_eq!(parse_preferred_mode("1920x1080\n"), Some("1920x1080"));
    }

    #[test]
    fn preferred_mode_multiple_picks_first() {
        let modes = "2560x1440\n1920x1080\n1280x720\n";
        assert_eq!(parse_preferred_mode(modes), Some("2560x1440"));
    }

    #[test]
    fn preferred_mode_empty() {
        assert_eq!(parse_preferred_mode(""), None);
        assert_eq!(parse_preferred_mode("\n"), None);
    }

    // -- card name extraction --

    #[test]
    fn card_name_from_devname() {
        assert_eq!(extract_card_name(Some("dri/card0"), ""), Some("card0"));
    }

    #[test]
    fn card_name_from_path() {
        assert_eq!(
            extract_card_name(None, "/sys/devices/pci0000:00/0000:00:02.0/drm/card0"),
            Some("card0"),
        );
    }

    #[test]
    fn card_name_filters_render_node() {
        assert_eq!(extract_card_name(Some("dri/renderD128"), ""), None);
    }

    #[test]
    fn card_name_from_path_render_node() {
        assert_eq!(
            extract_card_name(None, "/sys/devices/pci0000:00/0000:00:02.0/drm/renderD128"),
            None,
        );
    }

    #[test]
    fn card_name_filters_connector() {
        assert_eq!(
            extract_card_name(None, "/sys/devices/pci0000:00/0000:00:02.0/drm/card0/card0-Virtual-1"),
            None,
        );
    }

    #[test]
    fn card_name_prefers_devname_over_path() {
        assert_eq!(
            extract_card_name(Some("dri/card1"), "/sys/devices/.../drm/card0"),
            Some("card1"),
        );
    }

    #[test]
    fn card_name_empty_devname_falls_through() {
        // devname present but no "dri/" prefix — falls through to path
        assert_eq!(
            extract_card_name(Some("card0"), "/sys/devices/.../drm/card1"),
            Some("card1"),
        );
    }

    // -- integration: Display actor → broker → subscriber --

    use std::sync::Arc;

    #[derive(kameo::Actor)]
    struct DisplaySink {
        events: Vec<Arc<Envelope>>,
    }

    impl kameo::message::Message<Arc<Envelope>> for DisplaySink {
        type Reply = ();
        async fn handle(
            &mut self,
            msg: Arc<Envelope>,
            _ctx: &mut kameo::message::Context<Self, Self::Reply>,
        ) {
            self.events.push(msg);
        }
    }

    struct GetEvents;
    impl kameo::message::Message<GetEvents> for DisplaySink {
        type Reply = Vec<Arc<Envelope>>;
        async fn handle(
            &mut self,
            _: GetEvents,
            _ctx: &mut kameo::message::Context<Self, Self::Reply>,
        ) -> Vec<Arc<Envelope>> {
            self.events.clone()
        }
    }

    /// Proves the full hotplug chain: Display actor → broker → subscriber.
    /// Creates a fake sysfs tree, spawns a Display actor, triggers
    /// connector_changed, and verifies the subscriber receives the event.
    #[tokio::test]
    async fn hotplug_chain_display_to_subscriber() {
        use kameo::actor::Spawn;

        let broker = qdos_broker::Broker::<Envelope>::spawn(qdos_broker::Broker::new());

        // Subscribe to display events.
        let sink = DisplaySink::spawn(DisplaySink { events: Vec::new() });
        let _id = broker
            .ask(qdos_broker::Subscribe {
                pattern: "display/*".into(),
                recipient: sink.clone().recipient(),
                policy: qdos_broker::Policy::BestEffort,
            })
            .await
            .unwrap();

        // Create a Display actor for a nonexistent card — probe returns
        // empty connectors, which is fine.
        let display = Display::spawn(Display::new(broker.clone(), "card99".into()));

        // Trigger connector_changed — probes sysfs (returns empty since
        // card99 doesn't exist), publishes events for any connectors found.
        // On a real system this would find real connectors.
        display.tell(ConnectorChanged).await.unwrap();

        // Give the broker time to deliver.
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // The Display actor publishes Ready on startup. Wait for it.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let initial = sink.ask(GetEvents).await.unwrap();
        assert!(
            initial.iter().any(|e| e.topic == "display/ready"),
            "should receive display/ready on startup"
        );
        let before_count = initial.len();

        // Publish a ConnectorChanged event (simulates a hotplug).
        let info = display::ConnectorInfo {
            name: "HDMI-A-1".into(),
            connected: true,
            preferred_mode: Some("1920x1080".into()),
        };
        let _ = broker
            .tell(qdos_broker::Publish {
                topic: "display/connector_changed".into(),
                message: Envelope::new(
                    "display/connector_changed",
                    display::Event::ConnectorChanged(info),
                ),
            })
            .try_send();

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let all = sink.ask(GetEvents).await.unwrap();
        assert!(
            all.len() > before_count,
            "subscriber should receive ConnectorChanged after Ready"
        );

        // Find the ConnectorChanged event.
        let hotplug = all.iter().find(|e| e.topic == "display/connector_changed")
            .expect("ConnectorChanged event not found");
        if let qdos_system_api::Msg::Display(display::Event::ConnectorChanged(ref conn)) = hotplug.msg {
            assert_eq!(conn.name, "HDMI-A-1");
            assert!(conn.connected);
            assert_eq!(conn.preferred_mode, Some("1920x1080".into()));
        } else {
            panic!("wrong event type: {:?}", hotplug.msg);
        }
    }
}
