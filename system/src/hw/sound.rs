//! Sound cards. Each stream, one way of a card's PCM devices, is announced on the bus, with the glasses it
//! is part of, if any. The daemon hears and plays none of them: the connection of an app granted
//! `microphone` or `speaker` opens each one for it and sends it the descriptor.
//!
//! The daemon sets how loud all is that plays, by each card's own volume. A stream that plays is announced
//! only once its card is silent, and then the card gets as loud as it was last, or [`FIRST`]. A card that
//! can't be set plays nothing.

mod card;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
    time::Duration,
};

use qdos::{
    Event, Reply,
    sound::{self as api, Loudness, Output, Request, StreamId, Way},
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{mpsc, watch},
    task::{self, JoinHandle},
    time::sleep,
};
use tracing::{info, warn};

use self::card::{Info, Told};
use super::{glasses, storage};
use crate::{app::AboutSound, bus::Bus};

/// Where sysfs lists the sound cards and their nodes.
const CLASS: &str = "/sys/class/sound";
/// Where what the user set is kept, and as what, with the number of its format: one of another format
/// isn't damaged. Whoever changes it reads the last one's file too, for what was muted to stay so.
const DIR: &str = "/qdos/sound";
const NAME: &str = "loudness-1";
/// How loud a card is that was never set, of 100: quiet, as nobody knows yet how loud it can be.
const FIRST: u8 = 30;
/// The most cards whose loudness is kept, far more than a user has.
const KEPT: usize = 64;
/// Between two writes of it, as a device can report changes without end.
const WRITE: Duration = Duration::from_secs(1);

pub struct Sound {
    bus: Bus,
    /// None until the root is there.
    kept: Option<Kept>,
    save: watch::Sender<Kept>,
    /// The streams that play, announced or not, and the cards whose controls are there.
    players: HashSet<StreamId>,
    controls: HashSet<u32>,
    /// By number, the cards that are there with both.
    cards: BTreeMap<u32, Card>,
    /// By number, the threads of the last cards that were.
    ending: HashMap<u32, JoinHandle<()>>,
    /// How many were there, which tells one from the last of its number.
    runs: u64,
    tell: mpsc::UnboundedSender<News>,
    news: mpsc::UnboundedReceiver<News>,
}

/// What the user set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    muted: bool,
    /// By the card's components and name: another of its model is as loud.
    loudness: BTreeMap<String, Loudness>,
}

struct Card {
    run: u64,
    /// How loud it is to be, 0 while muted.
    target: watch::Sender<u8>,
    thread: JoinHandle<()>,
    /// Once it is silent.
    info: Option<Info>,
    /// Once it is announced, with its streams.
    output: Option<Output>,
}

pub enum News {
    Kept(Kept),
    Card { card: u32, run: u64, told: Told },
}

impl Sound {
    pub fn new(bus: Bus) -> Self {
        let ((save, saved), (tell, news)) = (watch::channel(Kept::default()), mpsc::unbounded_channel());
        tokio::spawn(write_down(saved));
        Sound {
            bus,
            kept: None,
            save,
            players: HashSet::new(),
            controls: HashSet::new(),
            cards: BTreeMap::new(),
            ending: HashMap::new(),
            runs: 0,
            tell,
            news,
        }
    }

    /// Learns that `/qdos` is there.
    pub fn root_mounted(&self) {
        let tell = self.tell.clone();
        task::spawn_blocking(move || tell.send(News::Kept(Kept::read(Path::new(DIR)))));
    }

    /// Announces the stream whose node `name` is, retained as its `Added`, unless it is known already; or
    /// looks after the card whose controls it is. Any other node is nothing.
    pub fn add(&mut self, name: &str) {
        if let Some(card) = controls_of(name) {
            self.controls.insert(card);
            self.follow(card);
        } else if let Ok(id) = name.parse::<StreamId>() {
            match id.way {
                Way::Microphone => self.announce(id),
                Way::Speaker => {
                    self.players.insert(id);
                    self.follow(id.card);
                    if self.cards.get(&id.card).is_some_and(|card| card.plays()) {
                        self.announce(id);
                    }
                }
            }
        }
    }

    /// Publishes `Removed` for a known stream, and what follows for its card.
    pub fn remove(&mut self, name: &str) {
        if let Some(card) = controls_of(name) {
            self.controls.remove(&card);
            self.forget(card);
        } else if let Ok(id) = name.parse() {
            self.take_back(id);
            if self.players.remove(&id) && !self.players.iter().any(|other| other.card == id.card) {
                self.forget(id.card);
            }
        }
    }

    /// Takes back all that was announced, for the scan to announce what exists afresh.
    pub fn forget_all(&mut self) {
        let state = self.bus.lock().snapshot().1;
        for event in state {
            if let Event::Sound(api::Event::Added(info)) = event {
                self.take_back(info.id);
            }
        }
        let cards: Vec<_> = self.cards.keys().copied().collect();
        cards.into_iter().for_each(|card| self.forget(card));
        self.players.clear();
        self.controls.clear();
    }

    /// What there is to [`handle`](Self::handle).
    pub async fn news(&mut self) -> Option<News> {
        self.news.recv().await
    }

    pub fn handle(&mut self, news: News) {
        match news {
            News::Kept(kept) => {
                self.bus.lock().retain("sound/muted", api::Event::Muted(kept.muted));
                self.kept = Some(kept);
                let cards: Vec<_> = self.cards.keys().copied().collect();
                cards.into_iter().for_each(|card| self.introduce(card));
            }
            News::Card { card, run, told } => {
                let Some(known) = self.cards.get_mut(&card).filter(|known| known.run == run) else { return };
                match told {
                    Told::Silent(info) => {
                        known.info = Some(info);
                        self.introduce(card);
                    }
                    Told::Set(percent) => self.was_set(card, percent),
                    Told::Failed(why) => {
                        warn!("Sound card {card} can't be made quieter, so it is to play nothing: {why}");
                        self.show(card, None);
                        self.players.iter().filter(|id| id.card == card).for_each(|&id| self.take_back(id));
                    }
                }
            }
        }
    }

    /// Does what the holder of `loudness` asks.
    pub fn ask(&mut self, AboutSound { request, answer }: AboutSound) {
        let is_done = match request {
            Request::Loudness { card, to } => self.set(card, to),
            Request::Mute(muted) => self.mute(muted),
        };
        let _ = answer.send(if is_done { Reply::Ok } else { Reply::Refused });
    }

    fn set(&mut self, card: u32, to: Loudness) -> bool {
        let is_kept = self.keep(card, to);
        self.aim(card);
        is_kept
    }

    /// Has the card get as loud as it is to be, or silent while that isn't known.
    fn aim(&self, card: u32) {
        let Some(card) = self.cards.get(&card) else { return };
        let loudness = card.output.as_ref().and_then(|output| output.loudness);
        let to = self.kept.as_ref().zip(loudness).filter(|(kept, _)| !kept.muted);
        card.target.send_replace(to.map_or(0, |(_, loudness)| loudness.into()));
    }

    /// Notes and announces that the card is to be so loud, if it can be.
    fn keep(&mut self, card: u32, to: Loudness) -> bool {
        let Some(known) = self.cards.get(&card).filter(|card| card.plays()) else { return false };
        let (Some(kept), Some(info)) = (&mut self.kept, &known.info) else { return false };
        let model = model(info);
        if kept.loudness.len() >= KEPT && !kept.loudness.contains_key(&model) {
            kept.loudness.pop_first();
        }
        // A device can report the same without end.
        if kept.loudness.insert(model, to) != Some(to) {
            self.save.send_replace(kept.clone());
        }
        self.show(card, Some(to));
        true
    }

    fn mute(&mut self, muted: bool) -> bool {
        let Some(kept) = &mut self.kept else { return false };
        kept.muted = muted;
        self.save.send_replace(kept.clone());
        self.cards.keys().for_each(|&card| self.aim(card));
        self.bus.lock().retain("sound/muted", api::Event::Muted(muted));
        true
    }

    /// Others made the card so loud. Muted it is to be silent all the same.
    fn was_set(&mut self, card: u32, percent: u8) {
        if let Ok(to) = percent.try_into()
            && self.kept.as_ref().is_some_and(|kept| !kept.muted)
        {
            self.keep(card, to);
        }
        // Also if it has that: what was asked for meanwhile counts no more.
        self.aim(card);
    }

    /// Looks after the card from now on, once its controls and a stream that plays are there.
    fn follow(&mut self, card: u32) {
        let plays = self.players.iter().any(|id| id.card == card);
        if !plays || !self.controls.contains(&card) || self.cards.contains_key(&card) {
            return;
        }
        self.runs += 1;
        let (run, tell) = (self.runs, self.tell.clone());
        let (target, told) = watch::channel(0);
        let tell = move |told| _ = tell.send(News::Card { card, run, told });
        let thread = card::follow(card, self.ending.remove(&card), told, tell);
        self.cards.insert(card, Card { run, target, thread, info: None, output: None });
    }

    /// Lets the card get loud and announces it, once it is silent and what is kept is known.
    fn introduce(&mut self, card: u32) {
        let (Some(kept), Some(known)) = (&self.kept, self.cards.get(&card)) else { return };
        let Some(info) = known.info.as_ref().filter(|_| known.output.is_none()) else { return };
        let first = || FIRST.try_into().expect("it is at most 100");
        let set = kept.loudness.get(&model(info)).copied();
        let loudness = set.unwrap_or_else(first);
        let was = if set.is_some() { "as it was set last" } else { "as it was never set" };
        let muted = if kept.muted { ", but all is muted" } else { "" };
        info!("Sound card {card} is at {} of 100, {was}{muted}", u8::from(loudness));
        self.show(card, Some(loudness));
        self.aim(card);
        let players: Vec<_> = self.players.iter().filter(|id| id.card == card).copied().collect();
        players.into_iter().for_each(|id| self.announce(id));
    }

    /// Announces how loud the card is, if that is new.
    fn show(&mut self, card: u32, loudness: Option<Loudness>) {
        let Some(known) = self.cards.get_mut(&card) else { return };
        let Info { name, can_be_silent, .. } = known.info.clone().unwrap_or_default();
        let output = Output { card, name, glasses: glasses(Path::new(CLASS), card), loudness, can_be_silent };
        if known.output.as_ref() != Some(&output) {
            known.output = Some(output.clone());
            self.bus.lock().retain(output_key(card), api::Event::Output(output));
        }
    }

    fn forget(&mut self, card: u32) {
        let Some(gone) = self.cards.remove(&card) else { return };
        self.ending.insert(card, gone.thread);
        if gone.output.is_some() {
            self.bus.lock().forget(&output_key(card), api::Event::OutputGone(card));
        }
    }

    fn announce(&self, id: StreamId) {
        if self.bus.lock().retains(&key(id)) {
            return;
        }
        let glasses = glasses(Path::new(CLASS), id.card);
        let of = glasses.as_ref().map(|name| format!(", of glasses {name}")).unwrap_or_default();
        info!("Sound {id} ready: {}{of}", format!("{:?}", id.way).to_lowercase());
        self.bus.lock().retain(key(id), api::Event::Added(api::StreamInfo { id, glasses }));
    }

    fn take_back(&self, id: StreamId) {
        let mut bus = self.bus.lock();
        if bus.retains(&key(id)) {
            bus.forget(&key(id), api::Event::Removed(id));
        }
    }
}

impl Card {
    /// Whether it can be set, and its streams are announced.
    fn plays(&self) -> bool {
        self.output.as_ref().is_some_and(|output| output.loudness.is_some())
    }
}

impl Kept {
    /// As it is in the directory `dir`, or as nothing was ever set. If it is damaged all is muted: it may have
    /// been, and the user sees it and can undo it.
    fn read(dir: &Path) -> Kept {
        match storage::read_private(dir, NAME, storage::RECORD_MAX) {
            Ok(None) => return Kept::default(),
            Ok(Some(bytes)) => {
                if let Some(kept) = storage::decode(&bytes) {
                    return kept;
                }
                warn!("The loudness that was kept does not decode, so all is muted");
            }
            Err(e) => warn!("The loudness that was kept cannot be read, so all is muted: {e}"),
        }
        Kept { muted: true, ..Kept::default() }
    }
}

/// What the loudness of a card is kept by. Many a cheap one has the same name as others.
fn model(info: &Info) -> String {
    format!("{} {}", info.components, info.name)
}

/// Writes down what the user set, the last if there was more meanwhile.
async fn write_down(mut saved: watch::Receiver<Kept>) {
    while saved.changed().await.is_ok() {
        let kept = saved.borrow_and_update().clone();
        let written = task::spawn_blocking(move || storage::save(Path::new(DIR), NAME, &kept)).await;
        if let Err(e) = written.map_err(std::io::Error::other).flatten() {
            warn!("How loud it is to be is not kept: {e}");
        }
        sleep(WRITE).await;
    }
}

/// The number of the card whose controls the node `name` is.
fn controls_of(name: &str) -> Option<u32> {
    name.strip_prefix("controlC")?.parse().ok()
}

/// The glasses, if any, that the card numbered `card` is part of, in sysfs, whose sound
/// class is the directory `class`. A USB card's device is the interface of its controls,
/// in the USB device's directory.
fn glasses(class: &Path, card: u32) -> Option<String> {
    let interface = fs::canonicalize(class.join(format!("card{card}/device"))).ok()?;
    glasses::known(interface.parent()?).map(|(glasses, _)| glasses.name)
}

/// Where the bus retains the stream `id`.
fn key(id: StreamId) -> String {
    format!("sound/{id}")
}

fn output_key(card: u32) -> String {
    format!("sound/output/{card}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tokio::sync::{broadcast, oneshot};

    /// What was told, in short.
    fn events(events: &mut broadcast::Receiver<crate::bus::Sent>) -> Vec<String> {
        let sent = std::iter::from_fn(|| events.try_recv().ok());
        sent.map(|(_, event)| match event {
            Event::Sound(api::Event::Added(info)) => info.id.to_string(),
            Event::Sound(api::Event::Removed(id)) => format!("no {id}"),
            Event::Sound(api::Event::Output(output)) => format!("{} {:?}", output.name, output.loudness.map(u8::from)),
            Event::Sound(api::Event::OutputGone(card)) => format!("no {card}"),
            Event::Sound(api::Event::Muted(muted)) => format!("muted {muted}"),
            _ => String::new(),
        })
        .collect()
    }

    fn pro() -> Told {
        Told::Silent(Info { name: "Pro".into(), components: "USB3318:0432".into(), can_be_silent: true })
    }

    /// The last run of card 999, which no machine has, tells this.
    fn tell(sound: &mut Sound, told: Told) {
        sound.handle(News::Card { card: 999, run: sound.runs, told });
    }

    fn ask(sound: &mut Sound, request: Request) -> bool {
        let (answer, mut answered) = oneshot::channel();
        sound.ask(AboutSound { request, answer });
        matches!(answered.try_recv(), Ok(Reply::Ok))
    }

    fn target(sound: &Sound) -> u8 {
        *sound.cards[&999].target.borrow()
    }

    fn loudness(percent: u8) -> Loudness {
        percent.try_into().unwrap()
    }

    /// A stream is announced once until it is taken back, by its removal or with all others: one that
    /// records at once, and one that plays once its card is silent and what was kept is known.
    #[tokio::test]
    async fn a_stream_is_there_until_it_is_taken_back() {
        let bus = Bus::new(32);
        let mut rx = bus.subscribe();
        let mut sound = Sound::new(bus);
        for name in ["pcmC999D0p", "pcmC999D0c", "pcmC999D0c", "controlC999", "timer", "pcmC999D1p"] {
            sound.add(name);
        }
        assert_eq!(events(&mut rx), ["pcmC999D0c"]);
        tell(&mut sound, pro());
        assert!(events(&mut rx).is_empty() && target(&sound) == 0);
        sound.handle(News::Kept(Kept::default()));
        let mut told = events(&mut rx);
        told[2..].sort();
        assert_eq!(told, ["muted false", "Pro Some(30)", "pcmC999D0p", "pcmC999D1p"]);
        assert_eq!(target(&sound), 30);
        sound.remove("pcmC999D0p");
        sound.remove("pcmC999D0p");
        sound.add("pcmC999D0p");
        assert_eq!(events(&mut rx), ["no pcmC999D0p", "pcmC999D0p"]);
        sound.remove("controlC999");
        assert_eq!(events(&mut rx), ["no 999"]);
        sound.forget_all();
        assert_eq!(events(&mut rx).len(), 3);
        assert_eq!(sound.bus.lock().snapshot().1.len(), 1, "whether it is muted is still known");
    }

    /// The card is as loud as it was last, also after it was gone, and muted it is silent whatever is set.
    #[tokio::test]
    async fn a_card_is_as_loud_as_it_was_set_last() {
        let bus = Bus::new(32);
        let mut rx = bus.subscribe();
        let mut sound = Sound::new(bus);
        assert!(!ask(&mut sound, Request::Mute(true)), "what was kept isn't known yet");
        sound.handle(News::Kept(Kept::default()));
        for name in ["controlC999", "pcmC999D0p"] {
            sound.add(name);
        }
        let to = |to| Request::Loudness { card: 999, to: loudness(to) };
        assert!(!ask(&mut sound, to(50)), "it isn't silent yet");
        tell(&mut sound, pro());
        assert!(ask(&mut sound, to(50)) && target(&sound) == 50);
        events(&mut rx);
        tell(&mut sound, Told::Set(40));
        assert_eq!(events(&mut rx), ["Pro Some(40)"]);
        assert_eq!(target(&sound), 40);
        assert!(ask(&mut sound, Request::Mute(true)) && target(&sound) == 0);
        tell(&mut sound, Told::Set(60));
        assert_eq!(target(&sound), 0);
        assert!(ask(&mut sound, to(45)) && target(&sound) == 0);

        sound.remove("controlC999");
        assert!(!ask(&mut sound, to(50)));
        // What the last run says counts no more.
        let run = sound.runs;
        sound.add("controlC999");
        sound.handle(News::Card { card: 999, run, told: pro() });
        assert!(!ask(&mut sound, to(50)));
        tell(&mut sound, pro());
        assert_eq!(target(&sound), 0);
        assert!(ask(&mut sound, Request::Mute(false)) && target(&sound) == 45);
    }

    /// Nor is it told that one plays that can't be set at all: no machine has this card.
    #[tokio::test]
    async fn a_card_that_cannot_be_set_plays_nothing() {
        let bus = Bus::new(32);
        let mut rx = bus.subscribe();
        let mut sound = Sound::new(bus);
        sound.handle(News::Kept(Kept::default()));
        for name in ["pcmC999D0p", "controlC999"] {
            sound.add(name);
        }
        let news = sound.news().await.unwrap();
        sound.handle(news);
        sound.add("pcmC999D1p");
        assert_eq!(events(&mut rx), ["muted false", " None"]);
        assert!(!ask(&mut sound, Request::Loudness { card: 999, to: loudness(50) }));

        // One that can't be set any more plays no more.
        sound.remove("controlC999");
        sound.add("controlC999");
        tell(&mut sound, pro());
        events(&mut rx);
        tell(&mut sound, Told::Failed("broken".into()));
        let mut told = events(&mut rx);
        told[1..].sort();
        assert_eq!(told, ["Pro None", "no pcmC999D0p", "no pcmC999D1p"]);
    }

    #[test]
    fn the_loudness_of_many_cards_is_kept_as_one_record() {
        // The kernel's longest, of other bytes than text.
        let names = (0..KEPT).map(|n| (format!("{n:…<160}"), loudness(100)));
        let kept = Kept { muted: true, loudness: names.collect() };
        let bytes = storage::encode(&kept);
        assert!(bytes.len() <= storage::RECORD_MAX);
        assert_eq!(storage::decode::<Kept>(&bytes), Some(kept));
    }

    /// What is right for loudspeakers isn't for earphones that call themselves the same.
    #[tokio::test]
    async fn each_model_has_its_own_loudness() {
        let mut sound = Sound::new(Bus::new(32));
        sound.handle(News::Kept(Kept::default()));
        let mut come = |components: &str| {
            sound.remove("controlC999");
            for name in ["controlC999", "pcmC999D0p"] {
                sound.add(name);
            }
            tell(&mut sound, Told::Silent(Info { name: "USB Audio Device".into(), components: components.into(), can_be_silent: true }));
            let was = target(&sound);
            assert!(ask(&mut sound, Request::Loudness { card: 999, to: loudness(100) }));
            was
        };
        assert_eq!(["USB0d8c:0014", "USB1b3f:2008", "USB0d8c:0014"].map(&mut come), [30, 30, 100]);
    }

    #[test]
    fn what_is_damaged_is_muted() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-loudness");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(Kept::read(&dir), Kept::default());
        let kept = Kept { muted: false, loudness: [("Pro".into(), loudness(50))].into() };
        storage::save(&dir, NAME, &kept).unwrap();
        assert_eq!(Kept::read(&dir), kept);
        fs::write(dir.join(NAME), "no record").unwrap();
        assert_eq!(Kept::read(&dir), Kept { muted: true, ..Kept::default() });
    }

    /// A card is of the glasses whose USB device it is an interface of, in a sysfs laid
    /// out under `target/`.
    #[test]
    fn a_stream_of_glasses_says_so() {
        let sys = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-sound");
        let _ = fs::remove_dir_all(&sys);
        for (card, device, product) in [(0, "1-1", "0432"), (1, "1-2", "ffff")] {
            let (class, usb) = (sys.join(format!("class/card{card}")), sys.join("devices").join(device));
            fs::create_dir_all(&class).unwrap();
            fs::create_dir_all(usb.join(format!("{device}:1.0"))).unwrap();
            fs::write(usb.join("idVendor"), "3318\n").unwrap();
            fs::write(usb.join("idProduct"), format!("{product}\n")).unwrap();
            symlink(usb.join(format!("{device}:1.0")), class.join("device")).unwrap();
        }
        let of = |card| glasses(&sys.join("class"), card);
        assert_eq!(of(0), Some("1-1".into()));
        assert_eq!(of(1), None);
        assert_eq!(of(2), None);
    }
}
