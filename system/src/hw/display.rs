use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use qdos::display::{self, ConnectorInfo};

use crate::bus::Bus;
use rustix::io::Errno;
use tokio::fs;
use tracing::{debug, info};

use crate::read_sysfs;

/// The DRM cards and their last known connectors, each retained on the bus as
/// its `Ready`.
pub struct Displays {
    bus: Bus,
    /// Where the cards' connectors are listed: `/sys/class/drm` outside tests.
    class: PathBuf,
    /// Whether a card sets modes: [`modesets`] outside tests.
    modesets: fn(&str) -> bool,
    cards: HashMap<String, Vec<ConnectorInfo>>,
    /// Whether a card was added whose connectors must be polled.
    poll: bool,
}

impl Displays {
    pub fn new(bus: Bus, class: impl Into<PathBuf>, modesets: fn(&str) -> bool) -> Self {
        Displays { bus, class: class.into(), modesets, cards: HashMap::new(), poll: false }
    }

    /// Whether the cards need [`Displays::refresh`] called now and then.
    pub fn polled(&self) -> bool {
        self.poll
    }

    /// Probes a new card and publishes its `Ready`, unless it sets no modes: a GPU
    /// that only renders, such as the A7Z's, is a card too, and often the first.
    pub async fn add(&mut self, card: &str) {
        if self.cards.contains_key(card) {
            return;
        }
        if !(self.modesets)(card) {
            return info!("Card {card} is not a display: it sets no modes");
        }
        self.poll |= needs_poll(&self.class, card).await;
        let connectors = probe(&self.class, card).await;
        info!(
            "Display {card} ready: {} connector(s), {} connected",
            connectors.len(),
            connectors.iter().filter(|c| c.connected).count(),
        );
        self.bus.lock().retain(retained_key(card), ready(card, &connectors));
        self.cards.insert(card.into(), connectors);
    }

    pub fn remove(&mut self, card: &str) {
        if self.cards.remove(card).is_some() {
            debug!("DRM device removed: {card}");
            let lost = display::Event::Lost { card: card.into() };
            self.bus.lock().forget(&retained_key(card), lost);
        }
    }

    /// Probes every card again and publishes `ConnectorChanged` for each connector
    /// that changed, along with the card's new retained state.
    pub async fn refresh(&mut self) {
        for (card, known) in &mut self.cards {
            let connectors = probe(&self.class, card).await;
            let changed = changes(known, &connectors);
            debug!("Display {card} probed, {} change(s)", changed.len());
            if changed.is_empty() {
                continue;
            }
            let mut bus = self.bus.lock();
            for conn in changed {
                info!(
                    "Display {card} {}: connected={}, mode={:?}",
                    conn.name, conn.connected, conn.preferred_mode,
                );
                bus.publish(display::Event::ConnectorChanged(conn));
            }
            bus.update(retained_key(card), ready(card, &connectors));
            *known = connectors;
        }
    }
}

/// Whether `card` sets modes: a driver without mode setting refuses to list its
/// CRTCs and connectors. Its node is there by the card's uevent, and the driver's
/// features are known from the first open, unlike its connectors, which come after.
/// A card that cannot be asked counts as one that does, so a display is never lost.
pub fn modesets(card: &str) -> bool {
    let resources = rusty_drm::open(format!("/dev/dri/{card}")).and_then(rusty_drm::resources);
    !matches!(resources, Err(e) if e.raw_os_error() == Some(Errno::OPNOTSUPP.raw_os_error()))
}

fn retained_key(card: &str) -> String {
    format!("display/{card}")
}

fn ready(card: &str, connectors: &[ConnectorInfo]) -> display::Event {
    display::Event::Ready(display::DisplayInfo { card: card.into(), connectors: connectors.to_vec() })
}

/// The connectors of `new` that are not in `old` as they are. A connector that
/// vanished counts as disconnected: the protocol has no event for its removal.
fn changes(old: &[ConnectorInfo], new: &[ConnectorInfo]) -> Vec<ConnectorInfo> {
    let vanished = old
        .iter()
        .filter(|o| new.iter().all(|n| n.name != o.name))
        .map(|o| ConnectorInfo { name: o.name.clone(), connected: false, preferred_mode: None });
    new.iter()
        .cloned()
        .chain(vanished)
        .filter(|c| !old.iter().any(|o| key(o) == key(c)))
        .collect()
}

fn key(c: &ConnectorInfo) -> (&str, bool, Option<&str>) {
    (&c.name, c.connected, c.preferred_mode.as_deref())
}

/// Whether `card` is QEMU's virtio-gpu, which sends no connector uevent while DRM
/// master is held. Its card hangs off the transport's device (`virtio-pci`), and
/// the virtio device below that is the one bound to `virtio_gpu`.
async fn needs_poll(class: &Path, card: &str) -> bool {
    let Ok(mut children) = fs::read_dir(class.join(card).join("device")).await else {
        return false;
    };
    while let Ok(Some(child)) = children.next_entry().await {
        if fs::read_link(child.path().join("driver")).await.is_ok_and(|d| d.ends_with("virtio_gpu")) {
            return true;
        }
    }
    false
}

/// The connectors of `card` listed in `class`.
async fn probe(class: &Path, card: &str) -> Vec<ConnectorInfo> {
    let mut connectors = Vec::new();
    let Ok(mut entries) = fs::read_dir(class).await else {
        return connectors;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(name) = name.to_str().and_then(|n| parse_connector_name(n, card)) else {
            continue;
        };
        let base = entry.path();
        let status = read_sysfs(base.join("status")).await;
        let connected = parse_connector_status(&status);
        let preferred_mode = if connected {
            read_preferred_mode_from_file(&base.join("modes").to_string_lossy()).await
        } else {
            None
        };
        connectors.push(ConnectorInfo { name: name.to_owned(), connected, preferred_mode });
    }
    connectors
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
    // `card` and its number, nothing else: the name becomes part of the path
    // the card is opened by.
    let number = name.strip_prefix("card")?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(name)
}

/// Read the first mode from a sysfs modes file as the "preferred" mode.
async fn read_preferred_mode_from_file(path: &str) -> Option<String> {
    let content = fs::read_to_string(path).await.ok()?;
    parse_preferred_mode(&content).map(|s| s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sysfs_names_status_and_modes_are_parsed() {
        for (dir, card, name) in [
            ("card0-HDMI-A-1", "card0", Some("HDMI-A-1")),
            ("card1-DP-2", "card1", Some("DP-2")),
            ("card0", "card0", None),
            ("card0-", "card0", None),
            ("card1-HDMI-A-1", "card0", None),
        ] {
            assert_eq!(parse_connector_name(dir, card), name, "{dir}");
        }
        let statuses = [("connected\n", true), ("connected", true), ("disconnected", false), ("unknown", false), ("", false)];
        for (status, connected) in statuses {
            assert_eq!(parse_connector_status(status), connected, "{status:?}");
        }
        let modes = [("2560x1440\n1920x1080\n", Some("2560x1440")), ("1920x1080", Some("1920x1080")), ("", None), ("\n", None)];
        for (modes, preferred) in modes {
            assert_eq!(parse_preferred_mode(modes), preferred, "{modes:?}");
        }
    }

    /// The name is opened as `/dev/dri/{name}`: `card` and a number, from the
    /// devname if it has `dri/`, or else the path.
    #[test]
    fn a_card_name_is_card_and_a_number() {
        let pci = |name| format!("/sys/devices/pci0000:00/0000:00:02.0/drm/{name}");
        for (devname, path, name) in [
            (Some("dri/card12"), String::new(), Some("card12")),
            (None, pci("card0"), Some("card0")),
            (Some("dri/card1"), pci("card0"), Some("card1")),
            (Some("card0"), pci("card1"), Some("card1")),
            (Some("dri/renderD128"), String::new(), None),
            (None, pci("renderD128"), None),
            (None, pci("card0/card0-Virtual-1"), None),
            (Some("dri/card0/../../sda"), String::new(), None),
            (Some("dri/card"), String::new(), None),
            (Some("dri/card0x"), String::new(), None),
            (Some("dri/cardinal"), String::new(), None),
        ] {
            assert_eq!(extract_card_name(devname, &path), name, "{devname:?} {path}");
        }
    }

    fn conn(name: &str, connected: bool, mode: Option<&str>) -> ConnectorInfo {
        ConnectorInfo { name: name.into(), connected, preferred_mode: mode.map(Into::into) }
    }

    fn keys(connectors: &[ConnectorInfo]) -> Vec<(&str, bool, Option<&str>)> {
        let mut keys: Vec<_> = connectors.iter().map(key).collect();
        keys.sort();
        keys
    }

    /// A connector that vanished counts as disconnected.
    #[test]
    fn the_changes_are_the_connectors_new_or_changed() {
        let (hdmi, dp) = (conn("HDMI-A-1", true, Some("1920x1080")), conn("DP-1", false, None));
        let old = [hdmi.clone(), dp.clone()];
        let rows: [(&[ConnectorInfo], &[_]); 5] = [
            (&old, &[]),
            (&[hdmi.clone(), conn("DP-1", true, Some("800x600"))], &[("DP-1", true, Some("800x600"))]),
            (&[conn("HDMI-A-1", true, Some("1280x720")), dp.clone()], &[("HDMI-A-1", true, Some("1280x720"))]),
            (&[hdmi, dp.clone(), conn("DP-2", false, None)], &[("DP-2", false, None)]),
            (&[], &[("HDMI-A-1", false, None)]),
        ];
        for (new, expected) in rows {
            assert_eq!(keys(&changes(&old, new)), expected, "{:?}", keys(new));
        }
    }

    /// A fake `/sys/class/drm` under `target/`: card0 with a connected and a
    /// disconnected connector, and card1 with one connector.
    fn fake_class(name: &str) -> PathBuf {
        let class = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-drm").join(name);
        let _ = std::fs::remove_dir_all(&class);
        std::fs::create_dir_all(class.join("card0")).unwrap();
        for (dir, status, modes) in [
            ("card0-HDMI-A-1", "connected\n", "1920x1080\n1280x720\n"),
            ("card0-Virtual-1", "disconnected\n", ""),
            ("card1-DP-1", "connected\n", "800x600\n"),
        ] {
            let dir = class.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("status"), status).unwrap();
            std::fs::write(dir.join("modes"), modes).unwrap();
        }
        class
    }

    #[tokio::test]
    async fn virtio_gpu_cards_are_polled() {
        let class = fake_class("poll");
        // As sysfs has it, with the PCI device a directory here.
        let device = class.join("card0/device");
        std::fs::create_dir_all(device.join("virtio0")).unwrap();
        std::os::unix::fs::symlink("../../../bus/pci/drivers/virtio-pci", device.join("driver")).unwrap();
        let driver = "../../../../bus/virtio/drivers/virtio_gpu";
        std::os::unix::fs::symlink(driver, device.join("virtio0/driver")).unwrap();
        let mut displays = Displays::new(Bus::new(16), &class, |_| true);
        displays.add("card1").await;
        assert!(!displays.polled());
        displays.add("card0").await;
        assert!(displays.polled());
    }

    /// Fake class → add → `Ready` with the card's connectors alone; a status
    /// change → refresh → one `ConnectorChanged`, and the retained `Ready` has the
    /// change; remove → `Lost`, and nothing is retained.
    #[tokio::test]
    async fn events_reach_a_subscriber() {
        use qdos::Event;

        let class = fake_class("events");
        assert_eq!(keys(&probe(&class, "card1").await), [("DP-1", true, Some("800x600"))]);
        let bus = Bus::new(16);
        let mut rx = bus.subscribe();
        let mut next = || {
            let (_, Event::Display(event)) = rx.try_recv().expect("an event") else { panic!("not a display event") };
            event
        };
        let retained = |bus: &Bus| bus.lock().snapshot().1;

        let mut displays = Displays::new(bus.clone(), &class, |_| true);
        displays.add("card0").await;
        let display::Event::Ready(info) = next() else { panic!("not ready") };
        assert_eq!(info.card, "card0");
        assert_eq!(keys(&info.connectors), [("HDMI-A-1", true, Some("1920x1080")), ("Virtual-1", false, None)]);

        std::fs::write(class.join("card0-Virtual-1/status"), "connected\n").unwrap();
        displays.refresh().await;
        let display::Event::ConnectorChanged(conn) = next() else { panic!("not a connector change") };
        assert_eq!(key(&conn), ("Virtual-1", true, None));
        // A late subscriber sees the current connectors.
        let [Event::Display(display::Event::Ready(info))] = &retained(&bus)[..] else {
            panic!("not one display retained")
        };
        assert_eq!(keys(&info.connectors), [("HDMI-A-1", true, Some("1920x1080")), ("Virtual-1", true, None)]);

        // Published after the change, so nothing else came in between.
        displays.remove("card0");
        let display::Event::Lost { card } = next() else { panic!("not lost") };
        assert_eq!(card, "card0");
        assert!(retained(&bus).is_empty());
    }

    /// As on the A7Z: card0 is the GPU, which renders only, and card1 the display.
    /// Only the display is announced, however often each is added; a display is
    /// asked once.
    #[tokio::test]
    async fn a_card_that_sets_no_modes_is_no_display() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let class = fake_class("render-only");
        let bus = Bus::new(16);
        let mut rx = bus.subscribe();
        let modesets = |card: &str| {
            ASKED.fetch_add(1, Ordering::Relaxed);
            card != "card0"
        };
        let mut displays = Displays::new(bus.clone(), &class, modesets);
        for card in ["card0", "card1", "card0", "card1"] {
            displays.add(card).await;
        }
        assert_eq!(ASKED.load(Ordering::Relaxed), 3);
        let cards: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|(_, event)| match event {
                qdos::Event::Display(display::Event::Ready(info)) => info.card,
                _ => panic!("not a display's Ready"),
            })
            .collect();
        assert_eq!(cards, ["card1"]);
        assert_eq!(bus.lock().snapshot().1.len(), 1);
    }
}
