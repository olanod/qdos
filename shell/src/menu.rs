//! The shell's own menu for what is the system's, whatever app is open: a sign, unless the app ahead has a place for
//! the menu, and under it, once open, the Wi-Fi networks, how loud it is, whether the microphone may listen, how the
//! battery is, and sleep, restart and switch off. It is an app of the shell's, on a thread, and its view one as any,
//! beside the panel ahead ([`views`](crate::views)).
//!
//! What it asks of the system goes by the shell, which has the grants.

use std::{
    mem,
    os::fd::OwnedFd,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use panels::System;
use qdos::{Event, Power, Reply, Request, battery, wifi::Name};
use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll},
    io::Errno,
    net::{AddressFamily, SocketFlags, SocketType, socketpair},
};
use s4_conduit::{
    Server,
    panel::{Place, goes_back, stands},
    s4_protocol::{CrossAlign, Icon},
    s4_rui::{
        App, BuildError, ButtonVariant, Command, Cx, Id, Node, NodeBuilder, Subscriptions, TextVariant, Tone, View,
        ViewContext, view,
    },
    woken,
};

use crate::{Result, views::Turn, voice::Voice};
use sound::Sound;
use wifi::Wifi;

mod sound;
mod wifi;

type Built = std::result::Result<Node<Message>, BuildError>;

/// How wide what is on a page is, in `ch`: as a slider is.
const WIDE: f64 = 33.5;
/// The room that a page has inside of an app's main menu: how wide at least, in `ch`, and how high, in lines.
pub(crate) const INSIDE: [f32; 2] = [24.5, 22.5];
/// The sign while it is open.
const CLOSES: &str = "closes";

const REFUSED: &str = "The system refused that.";
/// How soon after the first press the second does nothing, as it may be of the same, on the page that came by the
/// first too; and how long after it, in ms, it is a first one again. As long is a sleep under way, for all the user
/// sees, if none came.
pub(crate) const TWICE: Duration = Duration::from_millis(500);
const FORGETS: u32 = 5000;
/// How long there is a radio and no connection until that needs notice, in ms: it takes a while to come, and is back
/// soon most times it is lost.
const LOST: u32 = 15_000;

/// What the shell and the menu's thread know of it.
pub(crate) struct Menu {
    open: AtomicBool,
    /// Whether it was closed, though it may be open again, which its thread has yet to see.
    closed: AtomicBool,
    /// Whether it is inside of an app's main menu, which has the ground, the edge and the sign then.
    inside: AtomicBool,
    /// Whether it is to show alone, as a password is typed there: so an app's page that looks the same can be told
    /// from it.
    alone: AtomicBool,
    /// Whether the battery is nearly empty, for which its sign shows over any app.
    is_empty: AtomicBool,
    /// What shows of it in an app's main menu.
    system: Mutex<System>,
    /// What the system told.
    says: Sender<Told>,
    /// Has the thread look.
    wake: OwnedFd,
}

pub(crate) enum Told {
    /// The reply to that request of the menu's.
    Reply(Request, Reply),
    Event(Event),
    /// Events were lost: what is so comes anew.
    Lagged,
    /// Not the system but the user, by a keyboard's key for the sound.
    Turn(Turn),
}

impl Menu {
    /// Begins it, closed: with what it asks of the system, and the shell's end of its conduit.
    pub(crate) fn begin(voice: Voice) -> Result<(Arc<Menu>, Receiver<Request>, OwnedFd)> {
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        let ((says, said), (asks, asked)) = (channel(), channel());
        let [open, closed, inside, alone, is_empty] = [false; 5].map(AtomicBool::new);
        let system = Mutex::default();
        let menu = Arc::new(Menu { open, closed, inside, alone, is_empty, system, says, wake });
        let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        let (wifi, sound) = (Wifi::new(asks.clone()), Sound::new(asks.clone()));
        let (same, power) = (menu.clone(), Asks::Nothing);
        let (stood, off) = (Stands::default(), Off::default());
        let ([open, inside], [turned, came], battery) = ([false; 2], [None; 2], None);
        let mut page =
            Page { menu: same, said, voice, asks, open, inside, turned, came, stood, wifi, sound, battery, power, off };
        // An app's main menu may be open before the first word of the system.
        page.shows_system();
        let server = Server::new(theirs, page)?;
        let looks = menu.clone();
        thread::Builder::new().name("menu".into()).spawn(move || {
            cores::leave();
            if let Err(e) = looks.serve(server) {
                eprintln!("The menu ended: {e}");
            }
        })?;
        Ok((menu, asked, ours))
    }

    fn serve(&self, mut server: Server) -> Result<()> {
        loop {
            let wait = server.timeout().and_then(|wait| Timespec::try_from(wait).ok());
            let mut fds = [PollFd::new(&self.wake, PollFlags::IN), PollFd::new(&server, PollFlags::IN)];
            match poll(&mut fds, wait.as_ref()) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
            if !fds[0].revents().is_empty() {
                // First, so that it looks again if it is woken as it does.
                rustix::io::read(&self.wake, &mut [0; 8])?;
                server.look();
            }
            if server.turn()?.is_break() {
                return Ok(());
            }
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    pub(crate) fn is_alone(&self) -> bool {
        self.is_open() && self.alone.load(Ordering::Relaxed)
    }

    /// Whether its sign is to show over any app, as the battery is nearly empty.
    pub(crate) fn is_battery_empty(&self) -> bool {
        self.is_empty.load(Ordering::Relaxed)
    }

    pub(crate) fn system(&self) -> System {
        *self.system.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens it, `inside` of an app's main menu or not.
    pub(crate) fn opens_inside(&self, inside: bool) {
        self.inside.store(inside, Ordering::Relaxed);
        self.opens(true);
    }

    pub(crate) fn opens(&self, open: bool) {
        self.open.store(open, Ordering::Relaxed);
        self.closed.fetch_or(!open, Ordering::Relaxed);
        self.wakes();
    }

    pub(crate) fn says(&self, said: Told) {
        // Its thread is gone only if the menu ended.
        let _ = self.says.send(said);
        self.wakes();
    }

    /// Has it look at what is so by now.
    pub(crate) fn wakes(&self) {
        // It fails only if it was woken 2^64 times since it looked.
        let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
    }
}

/// Its view.
struct Page {
    menu: Arc<Menu>,
    said: Receiver<Told>,
    voice: Voice,
    asks: Sender<Request>,
    /// Whether it shows open, and inside of an app's main menu; and since when the page is there that shows, and all on
    /// it stands where it does.
    open: bool,
    inside: bool,
    turned: Option<Instant>,
    came: Option<Instant>,
    stood: Stands,
    wifi: Wifi,
    sound: Sound,
    /// How the battery is, once one has told.
    battery: Option<battery::Event>,
    power: Asks,
    off: Off,
}

/// What is off, or low, that the user is to notice.
#[derive(Default)]
struct Off {
    /// Whether there was no connection for as long as `LOST`.
    lost: bool,
    /// Whether they had the menu open since that is so, since the sound is muted, and since the battery is low.
    noticed: [bool; 3],
}

impl Off {
    /// Whether anything needs notice, as there is a connection, if there is a radio, the sound `is_muted` or not, and
    /// the battery `is_low` or not; while the menu is open they notice all.
    fn needs_notice(&mut self, is_connected: Option<bool>, is_muted: bool, is_low: bool, is_open: bool) -> bool {
        self.lost &= is_connected == Some(false);
        let off = [self.lost, is_muted, is_low];
        for (noticed, off) in self.noticed.iter_mut().zip(off) {
            *noticed = off && (*noticed || is_open);
        }
        self.noticed != off
    }
}

/// What moves something on a page as it changes: whether there is a connection, if there is a radio, the network that
/// it is in, the sound's cards in their order, and whether there is a microphone, and a battery.
type Stands = (Option<bool>, Option<Name>, Option<Vec<(u32, bool)>>, bool, bool);

/// How far the user is with a sleep, a restart, or switching off.
enum Asks {
    Nothing,
    /// They pressed it then, and are to press again.
    Once(Power, Instant),
    /// The system was asked.
    Asked(Power),
    Refused(Power),
}

#[derive(Clone)]
enum Message {
    Look,
    Opens(bool),
    Wifi(wifi::Message),
    Sound(sound::Message),
    Listens(bool),
    Press(Power),
    Forget,
    Lost,
}

impl Message {
    /// Whether it mutes the sound or the microphone.
    fn mutes(&self) -> bool {
        matches!(self, Message::Sound(sound::Message::Mute(true)) | Message::Listens(false))
    }
}

fn muted(text: impl Into<String>) -> Node<Message> {
    view::text(text).variant(TextVariant::Muted)
}

/// What to show for a `name` that a device chose, or whoever is in reach: with a sign in place of what goes unseen,
/// turns the text around it or looks just like another, so that it doesn't look like another name.
fn visible(name: &str) -> String {
    let inner = name.trim_matches(' ');
    let from = name.find(inner).unwrap_or_default();
    let is_inner = |at| (from..from + inner.len()).contains(&at);
    let is_seen = |at, c| if c == ' ' { is_inner(at) } else { !is_false(c) };
    name.char_indices().map(|(at, c)| if is_seen(at, c) { c } else { '\u{fffd}' }).collect()
}

/// Whether nothing shows of it, or `panels` draws another just like it. What it has no glyph of is a box there.
fn is_false(c: char) -> bool {
    let formats = matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}');
    let alike = matches!(c, '\u{2010}'..='\u{2012}' | '\u{2015}' | '\u{2024}' | '\u{2027}');
    formats || alike || c.is_control() || c.is_whitespace()
}

impl Page {
    /// Whether the microphone may listen, if there is any.
    fn listens(&self) -> Option<bool> {
        self.voice.can_hear().then(|| !self.voice.is_muted())
    }

    fn stands(&self) -> Stands {
        let (wifi, listens) = (&self.wifi, self.listens().is_some());
        (wifi.is_connected(), wifi.joined().cloned(), self.sound.order(), listens, self.battery.is_some())
    }

    fn is_low(&self) -> bool {
        matches!(self.battery, Some(battery::Event::Left { low: true, .. } | battery::Event::Empty))
    }

    fn is_empty(&self) -> bool {
        self.battery == Some(battery::Event::Empty)
    }

    /// The row for the battery, if there is one.
    fn battery(&self) -> Option<Node<Message>> {
        let says = match self.battery.as_ref()? {
            battery::Event::OnCharger => muted("On the charger"),
            battery::Event::Left { percent, low: false } => muted(format!("About {percent} %")),
            battery::Event::Left { percent, low: true } => view::text(format!("Low, about {percent} %")),
            battery::Event::Empty => view::text("Empty, off soon"),
            battery::Event::Gone => return None,
        };
        let label = view::text("Battery").icon(Icon::Battery).grow(1.0);
        Some(view::row().align(CrossAlign::Center).child(label).child(says).build())
    }

    /// What is so, as its sign and an app's main menu show it.
    fn signs(&self) -> [Option<Icon>; 3] {
        let wifi = match self.wifi.is_connected() {
            Some(false) => Icon::WifiOff,
            Some(true) => Icon::Wifi,
            None => Icon::Power,
        };
        let microphone = (self.listens() == Some(false)).then_some(Icon::MicrophoneOff);
        [Some(wifi), self.sound.is_muted().then_some(Icon::SoundOff), microphone]
    }

    /// Has an app's main menu show what is so by now.
    fn shows_system(&mut self) {
        let (connected, muted) = (self.wifi.is_connected(), self.sound.is_muted());
        let needs_notice = self.off.needs_notice(connected, muted, self.is_low(), self.open);
        let system = System { signs: self.signs(), needs_notice, room: None };
        *self.menu.system.lock().unwrap_or_else(PoisonError::into_inner) = system;
    }

    fn sign(&self) -> Built {
        let mut signs = view::row().gap(0.75).align(CrossAlign::Center);
        for icon in self.signs().into_iter().flatten() {
            let sign = view::text("").icon(icon);
            let is_well = matches!(icon, Icon::Wifi | Icon::Power);
            signs = signs.child(if is_well { sign.variant(TextVariant::Muted) } else { sign });
        }
        if self.is_low() {
            signs = signs.child(view::text("").icon(Icon::Battery));
        }
        if self.is_empty() {
            signs = signs.child(view::badge("", Tone::Warn));
        }
        let sign = view::card().body(signs).build().padding(0.35).padding_x(1.0);
        match self.open {
            true => goes_back(view::identified(Id::root(CLOSES), sign), Message::Opens(false)),
            false => sign.command(Command::new("open", "Open", Message::Opens(true))?)?.invoke("open"),
        }
    }

    /// What is under the sign first.
    fn parts(&self) -> Built {
        let mut parts = view::column().gap(0.75);
        if let Some(wifi) = self.wifi.row() {
            parts = parts.child(wifi?).child(view::separator());
        }
        if let Some(sound) = self.sound.part() {
            parts = parts.child(sound).child(view::separator());
        }
        if let Some(listens) = self.listens() {
            let switch = view::switch("", listens, Message::Listens);
            let microphone = view::text("Microphone").icon(Icon::Microphone).grow(1.0);
            parts =
                parts.row(|row| row.align(CrossAlign::Center).child(microphone).child(switch)).child(view::separator());
        }
        if let Some(battery) = self.battery() {
            parts = parts.child(battery).child(view::separator());
        }
        let button = |power, icon, [asks, again, does]: [&'static str; 3]| {
            let (says, variant) = match self.power {
                Asks::Once(pressed, _) if pressed == power => (again, ButtonVariant::Danger),
                Asks::Asked(pressed) if pressed == power => (does, ButtonVariant::Secondary),
                _ => (asks, ButtonVariant::Secondary),
            };
            let button = view::button(says, Message::Press(power)).variant(variant);
            // Inside of an app's main menu there is no room for its sign, and nowhere for the other one while it asks.
            let steps_aside = matches!(self.power, Asks::Once(pressed, _) if pressed != power);
            let button = if self.inside { button } else { button.icon(icon) };
            // Each as wide whatever it says, so that none goes from where the user looks.
            (!steps_aside).then(|| view::keyed(asks, button.build().width_units(0.0).grow(1.0)))
        };
        let restart = button(Power::Reboot, Icon::Refresh, ["Restart", "Press again to restart", "Restarting"]);
        let off = button(Power::Shutdown, Icon::Power, ["Switch off", "Press again to switch off", "Stopping"]);
        let is_asked = matches!(self.power, Asks::Asked(Power::Sleep));
        let sleep = view::button(if is_asked { "Sleeping" } else { "Sleep" }, Message::Press(Power::Sleep));
        let sleep = if self.inside { sleep } else { sleep.icon(Icon::Moon) }.build().width_units(0.0).grow(1.0);
        let wakes = match self.power {
            Asks::Refused(Power::Sleep) => view::text("It can't sleep now"),
            _ => muted("Replug glasses to wake"),
        };
        // In a row of its own: it takes one press, and the others' second one mustn't come on it as they are forgotten.
        let sleep = view::row().gap(1.0).align(CrossAlign::Center).child(sleep).child(wakes.width_units(4.0).grow(1.0));
        let power = restart.into_iter().chain(off).fold(view::row().gap(1.0), NodeBuilder::child);
        let parts = parts.child(sleep).child(power);
        let is_refused = matches!(self.power, Asks::Refused(Power::Reboot | Power::Shutdown));
        Ok(if is_refused { parts.text(REFUSED) } else { parts }.build())
    }

    fn page(&self) -> Built {
        let page = view::column().gap(0.5).child(stands(Place::Top)?);
        if !self.open {
            return Ok(page.align(CrossAlign::Start).child(self.sign()?).build());
        }
        let shows = self.wifi.page().unwrap_or_else(|| self.parts())?;
        Ok(match self.inside {
            true if self.wifi.is_typed_in() => {
                // Alone it has its own edge, and some room to that.
                let shows = view::scroll().child(shows).build().height_units(f64::from(INSIDE[1]) - 1.5);
                page.child(view::card().body(shows))
            }
            true => page.child(view::scroll().child(shows)),
            false => {
                // With two sound cards that say a lot it is higher than the panel.
                let shows = view::card().body(view::scroll().child(shows).build().width_units(WIDE));
                page.align(CrossAlign::Start).child(self.sign()?).child(shows)
            }
        }
        .build())
    }

    /// Does what the user says of the sound, the microphone or the power, or whether it is open.
    fn does(&mut self, message: Message) {
        match message {
            Message::Opens(open) => self.menu.opens(open),
            Message::Sound(message) => self.sound.update(message),
            Message::Listens(listens) => self.voice.mute(!listens),
            Message::Press(power) => match self.power {
                Asks::Once(pressed, at) if pressed == power => {
                    if at.elapsed() >= TWICE {
                        self.asks_for(power);
                    }
                }
                Asks::Asked(_) => {}
                // Nothing is lost by it.
                _ if power == Power::Sleep => self.asks_for(power),
                _ => self.power = Asks::Once(power, Instant::now()),
            },
            _ => self.power = Asks::Nothing,
        }
    }

    /// What of the power is forgotten after a while: a first press alone, and a sleep, as the system says only that it
    /// begins, not if it then fails.
    fn forgets(&self) -> Option<Power> {
        match self.power {
            Asks::Once(power, _) | Asks::Asked(power @ Power::Sleep) => Some(power),
            _ => None,
        }
    }

    fn asks_for(&mut self, power: Power) {
        if self.asks.send(Request::Power(power)).is_ok() {
            self.power = Asks::Asked(power);
        }
    }

    /// Takes what the system told; whether another page shows then.
    fn told(&mut self, said: Told) -> bool {
        match said {
            Told::Reply(Request::Wifi(asked), reply) => return self.wifi.told(asked, reply),
            Told::Reply(Request::Power(power), Reply::Refused) => self.power = Asks::Refused(power),
            Told::Event(event @ (Event::Network(_) | Event::Wifi(_))) => self.wifi.hears(event),
            Told::Event(Event::Sound(event)) => self.sound.hears(event),
            Told::Event(Event::Battery(event)) => self.battery = Some(event).filter(|e| *e != battery::Event::Gone),
            Told::Reply(..) | Told::Event(_) => {}
            Told::Lagged => {
                self.wifi.begins_anew();
                self.sound.begins_anew();
                self.battery = None;
            }
            Told::Turn(turn) => self.sound.turns(turn),
        }
        false
    }
}

impl App for Page {
    type Message = Message;

    fn view(&self, _context: &ViewContext) -> View<Message> {
        View::new(self.page().unwrap_or_else(|e| view::text(format!("{e:?}"))))
    }

    fn update(&mut self, message: Message, cx: &mut Cx<Message>) {
        // Nothing goes on from before it was closed.
        if self.menu.closed.swap(false, Ordering::Relaxed) {
            (self.open, self.power) = (false, Asks::Nothing);
            self.wifi.closes();
        }
        let [just_turned, just_came] =
            [self.turned, self.came].map(|since| since.is_some_and(|at| at.elapsed() < TWICE));
        let turns = match message {
            Message::Look => {
                let open = self.menu.is_open();
                let inside = self.menu.inside.load(Ordering::Relaxed);
                let mut turns = mem::replace(&mut self.open, open) != open;
                turns |= mem::replace(&mut self.inside, inside) != inside;
                while let Ok(said) = self.said.try_recv() {
                    turns |= self.told(said);
                }
                turns && open
            }
            // What came right behind the Escape that closed it.
            Message::Wifi(_) | Message::Sound(_) | Message::Listens(_) | Message::Press(_) if !self.menu.is_open() => {
                false
            }
            // What was pressed twice was not chosen on the page that came by the first. To mute is never wrong.
            Message::Sound(_) | Message::Listens(_) if just_came && !message.mutes() => false,
            Message::Press(Power::Sleep) if just_came => false,
            Message::Wifi(message) if message.is_press() && just_came => false,
            Message::Wifi(wifi::Message::Enter) if just_turned => false,
            Message::Wifi(message) => self.wifi.update(message),
            Message::Lost => {
                self.off.lost = true;
                false
            }
            message => {
                self.does(message);
                false
            }
        };
        // As something moves, or the menu opens over a panel, something else can come under what the user looks at.
        let stands = self.stands();
        if turns || stands != self.stood {
            self.came = Some(Instant::now());
        }
        if turns {
            self.turned = self.came;
        }
        self.stood = stands;
        // On the sign an Enter too many only closes it again, as one on what goes back only does that. Inside of an
        // app's main menu there is no sign.
        if turns && let Some(first) = self.wifi.first().or((!self.inside).then_some(CLOSES)) {
            cx.focus(Id::root(first));
        }
        self.menu.alone.store(self.wifi.is_typed_in(), Ordering::Relaxed);
        self.menu.is_empty.store(self.is_empty(), Ordering::Relaxed);
        self.shows_system();
    }

    fn subscriptions(&self) -> Subscriptions<Message> {
        let looks = Subscriptions::new().with(woken(|| Message::Look));
        let is_off = !self.off.lost && self.wifi.is_connected() == Some(false);
        let looks = if is_off { looks.timer("lost", LOST, |_| Message::Lost) } else { looks };
        match self.forgets() {
            // By a key of its own, for the time to begin anew with the other.
            Some(power) => looks.timer(format!("{power:?}"), FORGETS, |_| Message::Forget),
            None => looks,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use panels::{Kept, Layout, Rect, Target};
    use qdos::network::{self, InterfaceInfo, InterfaceKind, LinkState};
    use s4_conduit::s4_protocol::{Document, Route};

    use super::*;
    use crate::{
        scene::{BODY, MENU},
        voice::tests::Ear,
    };

    pub(super) fn page(voice: Voice) -> (Page, Receiver<Request>) {
        let (asks, asked) = channel();
        let (wake, (says, said)) = (eventfd(0, EventfdFlags::NONBLOCK).unwrap(), channel());
        let [closed, inside, alone, is_empty] = [false; 4].map(AtomicBool::new);
        let (open, system) = (AtomicBool::new(true), Mutex::default());
        let menu = Arc::new(Menu { open, closed, inside, alone, is_empty, system, says, wake });
        let (wifi, sound) = (Wifi::new(asks.clone()), Sound::new(asks.clone()));
        let (stood, battery, power, off) = (Stands::default(), None, Asks::Nothing, Off::default());
        let (open, inside, turned, came) = (true, false, None, None);
        (Page { menu, said, voice, asks, open, inside, turned, came, stood, wifi, sound, battery, power, off }, asked)
    }

    pub(super) fn told(page: &mut Page, message: Message) {
        page.update(message, &mut Cx::new());
    }

    /// What can be pressed on it, and where that shows. All of it has room.
    pub(super) fn shown(page: &Page) -> Vec<(Target, Option<Rect>)> {
        let view = drawn(page.page().unwrap(), page.inside);
        assert!(!view.cut());
        view.targets().to_vec()
    }

    /// `node` alone on the menu's panel, or in the room `inside` of an app's main menu.
    fn drawn(node: Node<Message>, inside: bool) -> panels::View {
        let root = Box::new(View::new(node).into_protocol());
        let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        let mut kept = Kept::default();
        // The room that the narrowest menu of an app has.
        let [ch, line] = [MENU.pixel_width / MENU.columns, MENU.pixel_height / MENU.rows].map(|size| size as f32);
        kept.stands_within(inside.then_some([[50.0; 2], [50.0 + INSIDE[0] * ch, 50.0 + INSIDE[1] * line]]));
        Layout::kept(&document, MENU, &kept).clear().draw(&mut kept)
    }

    /// What is said of the battery is in one line with its name, and apart from that, also inside of an app's menu.
    #[test]
    fn the_battery_s_row_has_a_gap() {
        let (mut page, _asked) = page(Voice::default());
        let left = |percent, low| battery::Event::Left { percent, low };
        for battery in [battery::Event::OnCharger, left(100, false), left(20, true), battery::Event::Empty] {
            page.battery = Some(battery);
            let view = drawn(page.battery().unwrap(), true);
            let mut letters: Vec<Rect> =
                view.levels().iter().flat_map(|level| &level.ink).map(|quad| quad.rect).collect();
            letters.sort_by(|a, b| a[0][0].total_cmp(&b[0][0]));
            let gap = letters.windows(2).map(|two| two[1][0][0] - two[0][1][0]).fold(0.0, f32::max);
            let [top, bottom] = [0, 1].map(|end| letters.iter().map(move |rect| rect[end][1]));
            let high = bottom.fold(0.0, f32::max) - top.fold(f32::MAX, f32::min);
            assert!(gap > BODY && high < 1.5 * BODY, "{gap} {high} {:?}", page.battery);
        }
    }

    /// Of all characters, each that shows as itself has a glyph of its own, but for those that are boxes.
    #[test]
    fn no_character_shows_as_another() {
        let glyph = |c: char| {
            let quad = panels::quads(c.encode_utf8(&mut [0; 4]), 1.0, [0.0; 2], [0; 4]).next()?;
            Some(quad.uv.as_flattened().iter().map(|at| at.to_bits()).collect::<Vec<_>>())
        };
        let of_box = glyph('\u{fffd}');
        let mut glyphs = HashMap::from([(None, ' ')]);
        for c in ('!'..=char::MAX).filter(|&c| !is_false(c)) {
            let of = glyph(c);
            if of != of_box
                && let Some(other) = glyphs.insert(of, c)
            {
                panic!("{c:?} looks like {other:?}");
            }
        }
    }

    /// What is off needs notice until the menu was open, and again once it was on: that there is no connection only
    /// after a while, and that the sound is muted or the battery low at once.
    #[test]
    fn what_is_off_needs_notice_until_the_menu_was_open() {
        let (mut page, _asked) = page(Voice::default());
        let interface = || "wlan0".to_string();
        let up = InterfaceInfo {
            name: interface(),
            mac: "02:00:00:00:00:01".into(),
            kind: InterfaceKind::Wifi,
            link_state: LinkState::Up,
            index: 2,
            mtu: 1500,
        };
        let connected = |is| match is {
            true => network::Event::Connected { interface: interface() },
            false => network::Event::Disconnected { interface: interface() },
        };
        let mut hears = |event: Option<Event>, message, open| {
            page.menu.opens(open);
            event.into_iter().for_each(|event| page.menu.says(Told::Event(event)));
            told(&mut page, Message::Look);
            told(&mut page, message);
            let System { signs, needs_notice, .. } = page.menu.system();
            (signs.map(|sign| sign.is_some_and(|sign| sign != Icon::Power)), needs_notice)
        };
        let muted = |is| Some(qdos::sound::Event::Muted(is).into());
        assert_eq!(hears(None, Message::Look, false), ([false; 3], false));
        let left = |percent, low| Some(battery::Event::Left { percent, low }.into());
        assert!(!hears(left(20, false), Message::Look, false).1);
        assert_eq!(hears(left(10, true), Message::Look, false), ([false; 3], true));
        assert!(!hears(None, Message::Look, true).1 && !hears(left(10, true), Message::Look, false).1);
        assert!(!hears(Some(battery::Event::OnCharger.into()), Message::Look, false).1);
        assert!(hears(left(10, true), Message::Look, false).1, "it was charged meanwhile");
        assert!(!hears(Some(battery::Event::Gone.into()), Message::Look, false).1);
        let up = Some(network::Event::InterfaceUp(up).into());
        assert_eq!(hears(up, Message::Look, false), ([true, false, false], false), "it has yet to connect");
        assert!(hears(None, Message::Lost, false).1);
        assert!(!hears(None, Message::Look, true).1 && !hears(None, Message::Look, false).1);
        assert_eq!(hears(muted(true), Message::Look, false), ([true, true, false], true));
        assert!(!hears(None, Message::Look, true).1);
        for is in [true, false] {
            assert!(!hears(Some(connected(is).into()), Message::Look, false).1);
        }
        assert!(hears(None, Message::Lost, false).1, "it was on again");
        assert!(!hears(Some(connected(true).into()), Message::Look, false).1);
        for is in [false, true] {
            assert_eq!(hears(muted(is), Message::Look, false).1, is);
        }
    }

    /// Its place in an app's main menu shows a sign from the beginning, before the first word of the system.
    #[test]
    fn there_is_a_sign_from_the_beginning() {
        let (menu, _asked, _shell) = Menu::begin(Voice::default()).unwrap();
        assert!(menu.system().signs[0].is_some());
    }

    /// Restart and switch off each take a second press of the same, not at once, and once: the first alone is
    /// forgotten after a while, or as the menu closes, for what comes right behind that too, though it is open again
    /// by then. One that the system refused can be asked for again.
    #[test]
    fn power_takes_a_second_press() {
        let (mut page, asked) = page(Voice::default());
        let once = |page: &mut Page, power, ago| {
            told(page, Message::Press(power));
            let Asks::Once(_, at) = &mut page.power else { panic!("not the first") };
            *at -= ago;
        };
        let ways = [[Power::Reboot, Power::Shutdown], [Power::Shutdown, Power::Reboot]];
        for ([power, other], looks) in ways.into_iter().flat_map(|way| [(way, true), (way, false)]) {
            for between in [None, Some(Message::Forget), Some(Message::Opens(false))] {
                once(&mut page, power, if between.is_none() { Duration::ZERO } else { TWICE });
                if let Some(message) = between {
                    told(&mut page, message);
                    if !page.menu.is_open() {
                        if looks {
                            told(&mut page, Message::Press(power));
                            told(&mut page, Message::Look);
                        }
                        page.menu.opens(true);
                    }
                }
                told(&mut page, Message::Press(power));
                assert!(asked.try_recv().is_err());
                told(&mut page, Message::Forget);
            }
            for power in [power, other, power] {
                once(&mut page, power, TWICE);
            }
            for _ in 0..2 {
                told(&mut page, Message::Press(power));
            }
            assert_eq!(asked.try_iter().collect::<Vec<_>>(), [Request::Power(power)]);
            page.menu.says(Told::Reply(Request::Power(power), Reply::Refused));
            told(&mut page, Message::Look);
        }
    }

    /// A sleep takes one press, but not one that was for what stood there before; and no other until it is forgotten,
    /// as nobody says that it failed, or refused, which shows in place of how it wakes.
    #[test]
    fn a_sleep_takes_one_press() {
        let (mut page, asked) = page(Voice::default());
        let says = |page: &Page, what| {
            let parts = View::new(page.parts().unwrap()).into_protocol();
            format!("{parts:?}").contains::<&str>(what)
        };
        let [wakes, refused] = ["Replug glasses to wake", "It can't sleep now"];
        let press = || Message::Press(Power::Sleep);
        page.came = Some(Instant::now());
        told(&mut page, press());
        assert!(asked.try_recv().is_err() && says(&page, wakes));
        for again in [Some(Message::Forget), Some(Message::Opens(false)), None] {
            page.came = None;
            told(&mut page, press());
            page.menu.says(Told::Reply(Request::Power(Power::Sleep), Reply::Ok));
            told(&mut page, Message::Look);
            told(&mut page, press());
            told(&mut page, Message::Press(Power::Shutdown));
            assert!(says(&page, "Sleeping") && says(&page, wakes));
            assert_eq!(asked.try_iter().collect::<Vec<_>>(), [Request::Power(Power::Sleep)]);
            assert_eq!(page.forgets(), Some(Power::Sleep));
            match again {
                Some(message) => told(&mut page, message),
                None => page.menu.says(Told::Reply(Request::Power(Power::Sleep), Reply::Refused)),
            }
            page.menu.opens(true);
            told(&mut page, Message::Look);
            assert!(!says(&page, "Sleeping"));
        }
        assert!(says(&page, refused) && !says(&page, wakes));
        told(&mut page, press());
        assert_eq!(asked.try_iter().count(), 1);
        assert!(says(&page, wakes) && !says(&page, refused));
    }

    /// Nor does a press right after the menu opened, which was for the panel, or after the network's row changed, which
    /// is higher without a connection though the network is the same.
    #[test]
    fn a_press_as_something_moves_is_not_for_sleep() {
        let (mut page, asked) = page(Voice::default());
        let interface = || "wlan0".to_string();
        let (mac, link_state) = ("02:00:00:00:00:01".into(), LinkState::Up);
        let radio =
            InterfaceInfo { name: interface(), mac, kind: InterfaceKind::Wifi, link_state, index: 2, mtu: 1500 };
        page.menu.opens(false);
        told(&mut page, Message::Look);
        page.came = None;
        for moves in [
            None,
            Some(network::Event::InterfaceUp(radio)),
            Some(network::Event::Connected { interface: interface() }),
            Some(network::Event::Disconnected { interface: interface() }),
        ] {
            match moves {
                Some(event) => page.menu.says(Told::Event(event.into())),
                None => page.menu.opens(true),
            }
            told(&mut page, Message::Look);
            told(&mut page, Message::Press(Power::Sleep));
            assert!(asked.try_recv().is_err());
            assert!(page.came.take().is_some());
        }
        told(&mut page, Message::Press(Power::Sleep));
        assert_eq!(asked.try_iter().collect::<Vec<_>>(), [Request::Power(Power::Sleep)]);
    }

    /// The battery's row is there as long as one tells, and says no number on the charger. The sign has no words for
    /// it, only a picture as it is low, and a warning's beside that once it is nearly empty.
    #[test]
    fn the_battery_has_a_row_once_it_tells() {
        let (mut page, _asked) = page(Voice::default());
        for (told, says) in [
            (Told::Event(battery::Event::Left { percent: 40, low: false }.into()), Some("About 40 %")),
            (Told::Event(battery::Event::Left { percent: 10, low: true }.into()), Some("Low, about 10 %")),
            (Told::Event(battery::Event::Empty.into()), Some("Empty, off soon")),
            (Told::Event(battery::Event::OnCharger.into()), Some("On the charger")),
            (Told::Event(battery::Event::Gone.into()), None),
            (Told::Event(battery::Event::OnCharger.into()), Some("On the charger")),
            (Told::Lagged, None),
        ] {
            page.menu.says(told);
            super::tests::told(&mut page, Message::Look);
            let shows = page.battery().map(|row| format!("{:?}", View::new(row).into_protocol()));
            assert_eq!(shows.is_some(), says.is_some());
            assert!(says.is_none_or(|says| shows.unwrap().contains(&format!("{says:?}"))), "{says:?}");
            let sign = format!("{:?}", View::new(page.sign().unwrap()).into_protocol());
            let is = |what: &str| sign.contains(&format!("{what:?}"));
            let [is_low, is_empty] = ["Low", "Empty"].map(|word| says.is_some_and(|says| says.starts_with(word)));
            assert_eq!((is("battery"), is("warn")), (is_low || is_empty, is_empty), "{sign}");
        }
    }

    /// The microphone's switch comes over the buttons that were there, whatever the page shows it by: what is pressed
    /// right behind that doesn't open the microphone. To mute it counts at once.
    #[test]
    fn a_press_as_the_microphone_comes_does_not_open_it() {
        for shows_it in [Message::Look, Message::Press(Power::Reboot)] {
            let voice = Voice::default();
            let (mut page, _asked) = page(voice.clone());
            voice.mute(true);
            told(&mut page, Message::Look);
            let _ear = Ear::new(&voice, || ());
            told(&mut page, shows_it);
            told(&mut page, Message::Listens(true));
            assert_eq!(page.listens(), Some(false));
            page.came = page.came.map(|came| came - TWICE);
            told(&mut page, Message::Listens(true));
            assert_eq!(page.listens(), Some(true));
            page.came = Some(Instant::now());
            told(&mut page, Message::Listens(false));
            assert_eq!(page.listens(), Some(false));
        }
    }

    /// All of it shows on its panel, and inside of an app's main menu, whatever it says; and what the user picks for
    /// the microphone is so.
    #[test]
    fn the_menu_has_room_for_all_it_says() {
        for (hears, inside) in [(false, false), (true, false), (false, true), (true, true)] {
            let voice = Voice::default();
            let _ear = hears.then(|| Ear::new(&voice, || ()));
            let (mut page, _asked) = page(voice.clone());
            page.menu.says(Told::Event(battery::Event::Empty.into()));
            page.menu.opens_inside(inside);
            told(&mut page, Message::Look);
            page.came = None;
            for listens in [true, false] {
                told(&mut page, Message::Listens(listens));
                assert_eq!(page.listens(), hears.then_some(listens));
                let once = |power| Asks::Once(power, Instant::now());
                let [restart, off] = [Power::Reboot, Power::Shutdown];
                let asked = [Power::Sleep, restart, off].map(Asks::Asked);
                let refused = [Power::Sleep, off].map(Asks::Refused);
                for power in [once(restart), once(off)].into_iter().chain(asked).chain(refused) {
                    page.power = power;
                    // And what is on each is one line.
                    let mut rects = shown(&page).into_iter().map(|(_, shown)| shown.unwrap());
                    assert!(rects.all(|[[_, top], [_, bottom]]| bottom - top < 80.0));
                }
            }
        }
    }
}
