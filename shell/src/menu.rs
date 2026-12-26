//! The shell's own menu for what is the system's, whatever app is open: a sign that is always there, and under
//! it, once open, the Wi-Fi networks, whether the microphone may listen, and restart and switch off. It is an app
//! of the shell's, on a thread, and its view one as any, beside the panel ahead ([`views`](crate::views)).
//!
//! What it asks of the system goes by the shell, which has the grants.

use std::{
    mem,
    os::fd::OwnedFd,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use qdos::{Power, Reply, Request, network};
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
        App, BuildError, ButtonVariant, Command, Cx, Id, Node, Subscriptions, TextVariant, View, ViewContext, view,
    },
    woken,
};

use crate::{Result, voice::Voice};
use wifi::Wifi;

mod wifi;

type Built = std::result::Result<Node<Message>, BuildError>;

/// How wide what is on a page is, in `ch`.
const WIDE: f64 = 32.0;
/// The sign while it is open.
const CLOSES: &str = "closes";

const REFUSED: &str = "The system refused that.";
/// How soon after the first press the second does nothing, as it may be of the same, on the page that came by the
/// first too; and how long after it, in ms, it is a first one again.
pub(crate) const TWICE: Duration = Duration::from_millis(500);
const FORGETS: u32 = 5000;

/// What the shell and the menu's thread know of it.
pub(crate) struct Menu {
    open: AtomicBool,
    /// Whether it was closed, though it may be open again, which its thread has yet to see.
    closed: AtomicBool,
    /// Whether it is to show alone, as a password is typed there: so an app's page that looks the same can be told
    /// from it.
    alone: AtomicBool,
    /// What the system told.
    says: Sender<Told>,
    /// Has the thread look.
    wake: OwnedFd,
}

pub(crate) enum Told {
    /// The reply to that request of the menu's.
    Reply(Request, Reply),
    Network(network::Event),
    /// Events were lost: what is so comes anew.
    Lagged,
}

impl Menu {
    /// Begins it, closed: with what it asks of the system, and the shell's end of its conduit.
    pub(crate) fn begin(voice: Voice) -> Result<(Arc<Menu>, Receiver<Request>, OwnedFd)> {
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        let ((says, said), (asks, asked)) = (channel(), channel());
        let [open, closed, alone] = [false; 3].map(AtomicBool::new);
        let menu = Arc::new(Menu { open, closed, alone, says, wake });
        let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        let wifi = Wifi::new(asks.clone());
        let (menu_too, power) = (menu.clone(), Asks::Nothing);
        let page = Page { menu: menu_too, said, voice, asks, open: false, came: None, wifi, power };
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
    /// Whether it shows open, and since when the page is there that shows, if another was open before.
    open: bool,
    came: Option<Instant>,
    wifi: Wifi,
    power: Asks,
}

/// How far the user is with a restart, or switching off.
enum Asks {
    Nothing,
    /// They pressed it then, and are to press again.
    Once(Power, Instant),
    Twice(Power),
    Refused,
}

#[derive(Clone)]
enum Message {
    Look,
    Opens(bool),
    Wifi(wifi::Message),
    Listens(bool),
    Press(Power),
    Forget,
}

impl Page {
    /// Whether the microphone may listen, if there is any.
    fn listens(&self) -> Option<bool> {
        self.voice.can_hear().then(|| !self.voice.is_muted())
    }

    fn sign(&self) -> Built {
        let mut signs = view::row().gap(0.75).align(CrossAlign::Center);
        let sign = match self.wifi.is_connected() {
            Some(false) => view::text("").icon(Icon::WifiOff),
            Some(true) => view::text("").icon(Icon::Wifi).variant(TextVariant::Muted),
            None => view::text("").icon(Icon::Settings).variant(TextVariant::Muted),
        };
        signs = signs.child(sign);
        if self.listens() == Some(false) {
            signs = signs.child(view::text("").icon(Icon::MicrophoneOff));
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
        if let Some(listens) = self.listens() {
            let switch = view::switch("", listens, Message::Listens);
            let microphone = view::text("Microphone").icon(Icon::Microphone).grow(1.0);
            parts =
                parts.row(|row| row.align(CrossAlign::Center).child(microphone).child(switch)).child(view::separator());
        }
        // Each as wide whatever it says, so that none goes from where the user looks.
        let button = |power, icon, [asks, does]: [&str; 2]| {
            let (says, variant) = match self.power {
                Asks::Once(pressed, _) if pressed == power => ("Press again", ButtonVariant::Danger),
                Asks::Twice(pressed) if pressed == power => (does, ButtonVariant::Secondary),
                _ => (asks, ButtonVariant::Secondary),
            };
            view::button(says, Message::Press(power)).icon(icon).variant(variant).build().width_units(15.5)
        };
        let restart = button(Power::Reboot, Icon::Refresh, ["Restart", "Restarting"]);
        let off = button(Power::Shutdown, Icon::Power, ["Switch off", "Switching off"]);
        let parts = parts.row(|row| row.gap(1.0).child(restart).child(off));
        let parts = if matches!(self.power, Asks::Refused) { parts.text(REFUSED) } else { parts };
        Ok(view::card().body(parts).build())
    }

    fn page(&self) -> Built {
        let page = view::column().gap(0.5).align(CrossAlign::Start).child(stands(Place::Top)?).child(self.sign()?);
        if !self.open {
            return Ok(page.build());
        }
        Ok(page.child(self.wifi.page().unwrap_or_else(|| self.parts())?).build())
    }

    /// Does what the user says of the microphone or the power, or whether it is open.
    fn does(&mut self, message: Message) {
        match message {
            Message::Opens(open) => self.menu.opens(open),
            Message::Listens(listens) => self.voice.mute(!listens),
            Message::Press(power) => match self.power {
                Asks::Once(pressed, at) if pressed == power => {
                    if at.elapsed() >= TWICE && self.asks.send(Request::Power(power)).is_ok() {
                        self.power = Asks::Twice(power);
                    }
                }
                Asks::Twice(_) => {}
                _ => self.power = Asks::Once(power, Instant::now()),
            },
            _ => self.power = Asks::Nothing,
        }
    }

    /// Takes what the system told; whether another page shows then.
    fn told(&mut self, said: Told) -> bool {
        match said {
            Told::Reply(Request::Wifi(asked), reply) => return self.wifi.told(asked, reply),
            Told::Reply(_, Reply::Refused) => self.power = Asks::Refused,
            Told::Reply(..) => {}
            Told::Network(event) => self.wifi.hears(event),
            Told::Lagged => self.wifi.begins_anew(),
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
        let was_open = self.open;
        let turns = match message {
            Message::Look => {
                let open = self.menu.is_open();
                let mut turns = mem::replace(&mut self.open, open) != open;
                while let Ok(said) = self.said.try_recv() {
                    turns |= self.told(said);
                }
                turns && open
            }
            // What came right behind the Escape that closed it.
            Message::Wifi(_) | Message::Listens(_) | Message::Press(_) if !self.menu.is_open() => return,
            // What was pressed twice was not chosen on the page that came by the first.
            Message::Wifi(message) if message.is_press() && self.came.is_some_and(|at| at.elapsed() < TWICE) => return,
            Message::Wifi(message) => self.wifi.update(message),
            message => return self.does(message),
        };
        if turns {
            self.came = was_open.then(Instant::now);
            // On the sign an Enter too many only closes it again, as one on what goes back only does that.
            cx.focus(Id::root(self.wifi.first().unwrap_or(CLOSES)));
        }
        self.menu.alone.store(self.wifi.is_typed_in(), Ordering::Relaxed);
    }

    fn subscriptions(&self) -> Subscriptions<Message> {
        let looks = Subscriptions::new().with(woken(|| Message::Look));
        match self.power {
            // By a key of its own, for the time to begin anew with the other.
            Asks::Once(power, _) => looks.timer(format!("{power:?}"), FORGETS, |_| Message::Forget),
            _ => looks,
        }
    }
}

#[cfg(test)]
mod tests {
    use panels::{Kept, Layout, Rect, Target};
    use s4_conduit::s4_protocol::{Document, Route};

    use super::*;
    use crate::{scene::MENU, voice::tests::Ear};

    pub(super) fn page(voice: Voice) -> (Page, Receiver<Request>) {
        let (asks, asked) = channel();
        let (wake, (says, said)) = (eventfd(0, EventfdFlags::NONBLOCK).unwrap(), channel());
        let [open, closed, alone] = [true, false, false].map(AtomicBool::new);
        let menu = Arc::new(Menu { open, closed, alone, says, wake });
        let wifi = Wifi::new(asks.clone());
        (Page { menu, said, voice, asks, open: true, came: None, wifi, power: Asks::Nothing }, asked)
    }

    pub(super) fn told(page: &mut Page, message: Message) {
        page.update(message, &mut Cx::new());
    }

    /// What can be pressed on it, and where that shows. All of it has room.
    pub(super) fn shown(page: &Page) -> Vec<(Target, Option<Rect>)> {
        let root = Box::new(View::new(page.page().unwrap()).into_protocol());
        let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        let view = Layout::new(&document, MENU).clear().draw(&mut Kept::default());
        assert!(!view.cut());
        view.targets().to_vec()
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

    /// All of it shows on its panel, whatever it says; and what the user picks for the microphone is so.
    #[test]
    fn the_menu_has_room_for_all_it_says() {
        let voice = Voice::default();
        for hears in [false, true] {
            let _ear = hears.then(|| Ear::new(&voice, || ()));
            let (mut page, _asked) = page(voice.clone());
            for listens in [true, false] {
                told(&mut page, Message::Listens(listens));
                assert_eq!(page.listens(), hears.then_some(listens));
                let once = |power| Asks::Once(power, Instant::now());
                let [restart, off] = [Power::Reboot, Power::Shutdown];
                for power in [once(restart), once(off), Asks::Twice(restart), Asks::Twice(off), Asks::Refused] {
                    page.power = power;
                    // And what is on each is one line.
                    let mut rects = shown(&page).into_iter().map(|(_, shown)| shown.unwrap());
                    assert!(rects.all(|[[_, top], [_, bottom]]| bottom - top < 80.0));
                }
            }
        }
    }
}
