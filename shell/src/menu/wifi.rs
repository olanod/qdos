//! The menu's pages for Wi-Fi: the networks that are heard and those that are known, one of them to join or
//! forget, and one that hides its name. A password shows only if the user asks for it, and is never logged.

use std::{collections::BTreeMap, sync::mpsc::Sender};

use qdos::{
    Event, Reply, Request,
    network::{self, InterfaceKind},
    wifi::{self, Failure, Name, Network, Password, Request as Asked, Security},
};
use s4_conduit::{
    panel::goes_back,
    s4_protocol::{CrossAlign, Icon},
    s4_rui::{ButtonVariant, Command, Id, Node, NodeBuilder, TextVariant, Tone, view},
};

use super::{Built, REFUSED, muted, visible};

/// How high the list of networks is, in lines: about five of them.
const LIST: f64 = 14.0;

/// What has the focus first on each page: what goes back, by an id of its own, as a focus asked for once more on the
/// same id does not move; or else a field.
const NETWORKS: &str = "networks";
const KNOWN: &str = "known";
const CHANGED: &str = "changed";
const NAME: &str = "name";
const PASSWORD: &str = "password";

pub(super) struct Wifi {
    asks: Sender<Request>,
    /// Each by its interface.
    radios: BTreeMap<String, Radio>,
    /// Those told last, first the one that a radio is in, and whether the radio listens for more.
    networks: Vec<Network>,
    listens: bool,
    /// Each `Join` that is not answered yet: the last is under way, as it has the system end those before. And one to
    /// ask for once its network is forgotten, which is to replace them.
    joins: Vec<Asked>,
    then: Option<Asked>,
    /// What shows in place of the menu's first page.
    at: Option<Page>,
    /// Why what was asked for last was not done, as the system has it, and as it shows.
    failed: Option<(Option<Failure>, String)>,
}

#[derive(Default)]
struct Radio {
    /// The network that it is in, and whether it has an address there.
    network: Option<Name>,
    connected: bool,
}

enum Page {
    Networks,
    /// One that is known.
    Known(Name),
    /// What to join one with is to be typed.
    Joins(Form),
    /// One is not as safe any more as it was; and how to join it all the same.
    Changed(Form),
}

/// What is typed to join a network.
#[derive(Default)]
struct Form {
    /// The network, or else its name is to be typed too.
    network: Option<Name>,
    name: String,
    password: String,
    shows: bool,
    /// Whether it hides its name.
    hides: bool,
    /// Whether its router was changed: it is forgotten first.
    changed: bool,
}

impl Form {
    fn of(network: Name) -> Form {
        Form { network: Some(network), ..Form::default() }
    }

    /// The network and its password as typed, or what is wrong with them.
    fn typed(&self) -> Result<(Name, Password), &'static str> {
        let name = self.network.clone().map_or_else(|| Name::try_from(self.name.clone().into_bytes()), Ok);
        // The most is in bytes, which mean nothing to the user.
        let why = if self.name.is_empty() { "It needs its name." } else { "No network has a name as long as that." };
        let password = Password::try_from(self.password.clone());
        let password = password.map_err(|_| "A password has 8 to 63 letters, digits or signs, and no accents.");
        Ok((name.map_err(|_| why)?, password?))
    }
}

impl Page {
    /// Whether it is for the network of this `name`.
    fn is_of(&self, name: &Name) -> bool {
        match self {
            Page::Networks => false,
            Page::Known(known) => known == name,
            Page::Joins(form) | Page::Changed(form) => {
                form.network.as_ref().map_or(form.name.as_bytes(), Name::as_ref) == name.as_ref()
            }
        }
    }
}

#[derive(Clone)]
pub(super) enum Message {
    Networks,
    Back,
    Picks(Name),
    /// One that hides its name.
    Another,
    Name(String),
    Password(String),
    Shows(bool),
    Hides(bool),
    /// With what is typed: by Enter in the field, or its button; or this one with the password that is kept.
    Enter,
    Join,
    Rejoin(Name),
    Forget(Name),
    /// The network's router was changed.
    Changed,
    StartOver,
}

impl Message {
    /// Whether it is by a press on what stands somewhere, but for what goes back, which does nothing else.
    pub(super) fn is_press(&self) -> bool {
        !matches!(self, Message::Back | Message::Name(_) | Message::Password(_) | Message::Hides(_) | Message::Enter)
    }

    /// Whether it is by Enter in the field that is typed in, wherever that stands.
    pub(super) fn is_enter(&self) -> bool {
        matches!(self, Message::Enter)
    }
}

fn says(message: Message) -> super::Message {
    super::Message::Wifi(message)
}

/// `row`, to press for this.
fn pressed(row: Node<super::Message>, message: Message) -> Built {
    row.command(Command::new("pick", "Pick", says(message))?)?.invoke("pick")
}

/// What is on a page, under its `title`, what goes back from it, by the id `back`, and the `status` of it.
fn titled(back: &'static str, title: impl Into<String>, status: &str, page: NodeBuilder<super::Message>) -> Built {
    let id = Id::root(back);
    let back = view::button("Back", says(Message::Back)).icon(Icon::Back).icon_only().variant(ButtonVariant::Ghost);
    let back = goes_back(view::identified(id, back), says(Message::Back))?;
    let title = view::text(title).variant(TextVariant::Strong).grow(1.0);
    let head = view::row().gap(0.5).align(CrossAlign::Center).child(back).child(title).child(muted(status));
    Ok(view::column().gap(0.75).child(head).child(page).build())
}

/// What to show for the `name`, which can be any bytes.
fn shown(name: &Name) -> String {
    visible(&String::from_utf8_lossy(name.as_ref()))
}

/// Whether one so secured can be joined.
fn has_password(security: Security) -> bool {
    matches!(security, Security::Wpa2 | Security::Wpa3)
}

/// Why it was not done: refused, if by none of these.
fn says_why(why: Option<Failure>) -> &'static str {
    match why {
        None => REFUSED,
        Some(Failure::NoRadio) => "The radio doesn't work.",
        Some(Failure::NotHeard) => "It isn't heard here.",
        Some(Failure::Unsupported) => "It is secured in a way that can't be joined yet.",
        Some(Failure::OnlyWpa2) => "It was safer when it was joined before.",
        Some(Failure::NoPassword) => "It needs its password.",
        Some(Failure::WrongPassword) => "That didn't work. The password may be wrong.",
        Some(Failure::NoAnswer) => "That didn't work. Go closer and try again.",
        Some(Failure::Damaged) => "The saved passwords can't be read.",
        Some(Failure::Store) => "The passwords can't be read or saved.",
    }
}

impl Wifi {
    pub(super) fn new(asks: Sender<Request>) -> Self {
        let (networks, listens) = (Vec::new(), false);
        Wifi { asks, radios: BTreeMap::new(), networks, listens, joins: Vec::new(), then: None, at: None, failed: None }
    }

    /// The radio that the page is about: the first that is connected, or else in a network, or else there.
    fn radio(&self) -> Option<&Radio> {
        self.radios.values().min_by_key(|radio| (!radio.connected, radio.network.is_none()))
    }

    /// Whether there is a connection, if there is a radio.
    pub(super) fn is_connected(&self) -> Option<bool> {
        self.radio().map(|radio| radio.connected)
    }

    /// The network that the radio is in.
    pub(super) fn joined(&self) -> Option<&Name> {
        self.radio()?.network.as_ref()
    }

    /// Whether it is this one: another can have the same name, but no password.
    fn is_joined(&self, network: &Network) -> bool {
        has_password(network.security) && self.joined() == Some(&network.name)
    }

    /// The menu closed: what was typed is gone.
    pub(super) fn closes(&mut self) {
        (self.at, self.failed) = (None, None);
    }

    /// What was so of the radios may be no more, and comes anew.
    pub(super) fn begins_anew(&mut self) {
        self.radios.clear();
    }

    pub(super) fn hears(&mut self, event: Event) {
        match event {
            Event::Network(network::Event::InterfaceUp(info)) if info.kind == InterfaceKind::Wifi => {
                self.radios.insert(info.name, Radio::default());
            }
            Event::Network(network::Event::InterfaceDown(name)) => _ = self.radios.remove(&name),
            Event::Network(network::Event::Connected { interface }) => self.of(&interface, |of| of.connected = true),
            Event::Network(network::Event::Disconnected { interface }) => {
                self.of(&interface, |of| of.connected = false);
            }
            Event::Wifi(wifi::Event::Joined { interface, name }) => self.of(&interface, |of| of.network = Some(name)),
            Event::Wifi(wifi::Event::Left { interface }) => self.of(&interface, |of| of.network = None),
            _ => {}
        }
        self.arranges();
    }

    /// Has the radio of this `interface` changed, if it is one.
    fn of(&mut self, interface: &str, change: impl FnOnce(&mut Radio)) {
        if let Some(radio) = self.radios.get_mut(interface) {
            change(radio);
        }
    }

    /// Has the network that the radio is in first in the list, also if the system's is from before it was joined.
    fn arranges(&mut self) {
        let Some(name) = self.joined().cloned() else { return };
        if !self.networks.iter().any(|network| self.is_joined(network)) {
            // As the system has one that isn't heard.
            let security = Security::Wpa2;
            self.networks.push(Network { name: name.clone(), security, strength: None, known: true, joined: true });
        }
        self.networks.sort_by_key(|network| network.name != name || !has_password(network.security));
    }

    /// What says that it is in one: it may still wait for an address there.
    fn says_joined(&self) -> &'static str {
        if self.is_connected() == Some(true) { "Connected" } else { "Joined, no address yet" }
    }

    fn asks(&self, request: Asked) {
        // The shell is there for as long as the menu is.
        let _ = self.asks.send(Request::Wifi(request));
    }

    /// Has the radio listen for the networks.
    fn listens(&mut self) {
        self.listens = true;
        self.asks(Asked::List);
    }

    /// The `Join` that the user chose last, until it is answered.
    fn chosen(&self) -> Option<&Asked> {
        self.then.as_ref().or(self.joins.last())
    }

    /// The network that is being joined.
    fn joining(&self) -> Option<&Name> {
        if let Asked::Join { name, .. } = self.chosen()? { Some(name) } else { None }
    }

    /// Has this one joined in place of any other, once it is forgotten if it `changed`. The same again does nothing.
    fn joins(&mut self, name: Name, password: Option<Password>, hidden: bool, changed: bool) {
        let join = Asked::Join { name: name.clone(), password, hidden };
        if self.chosen() == Some(&join) {
            return;
        }
        if changed {
            let before = self.then.replace(join);
            // Else it is being forgotten already.
            if !matches!(before, Some(Asked::Join { name: of, .. }) if of == name) {
                self.asks(Asked::Forget(name));
            }
        } else {
            self.then = None;
            self.asks_to_join(join);
        }
    }

    fn asks_to_join(&mut self, join: Asked) {
        self.joins.push(join.clone());
        self.asks(join);
    }

    /// Does what the user says; whether another page shows then.
    pub(super) fn update(&mut self, message: Message) -> bool {
        // Why one was not joined shows until the user goes on, or tries again.
        if !matches!(
            message,
            Message::Networks | Message::Name(_) | Message::Password(_) | Message::Shows(_) | Message::Hides(_)
        ) {
            self.failed = None;
        }
        match message {
            Message::Networks => {
                self.at = Some(Page::Networks);
                if !self.listens {
                    self.listens();
                }
            }
            Message::Back => {
                let on_list = matches!(self.at, Some(Page::Networks));
                self.at = (!on_list).then_some(Page::Networks);
            }
            Message::Picks(name) => {
                let known = self.networks.iter().any(|network| network.name == name && network.known);
                let known = known || self.joined() == Some(&name);
                self.at = Some(if known { Page::Known(name) } else { Page::Joins(Form::of(name)) });
            }
            Message::Another => self.at = Some(Page::Joins(Form { hides: true, ..Form::default() })),
            Message::Changed => match self.at.take() {
                Some(Page::Changed(form)) => self.at = Some(Page::Joins(form)),
                at => self.at = at,
            },
            Message::Rejoin(name) => self.joins(name, None, false, false),
            Message::Forget(name) => self.asks(Asked::Forget(name)),
            Message::StartOver => self.asks(Asked::StartOver),
            typed => {
                self.types(typed);
                return false;
            }
        }
        true
    }

    fn types(&mut self, typed: Message) {
        let Some(Page::Joins(form)) = &mut self.at else { return };
        match typed {
            Message::Name(name) => form.name = name,
            Message::Password(password) => form.password = password,
            Message::Shows(shows) => form.shows = shows,
            Message::Hides(hides) => form.hides = hides,
            Message::Enter | Message::Join => {
                let (hides, changed) = (form.hides, form.changed);
                match form.typed() {
                    Ok((name, password)) => self.joins(name, Some(password), hides, changed),
                    Err(why) => self.failed = Some((None, why.into())),
                }
            }
            _ => {}
        }
    }

    /// Takes the system's `reply` to what was `asked`; whether another page shows then.
    pub(super) fn told(&mut self, asked: Asked, reply: Reply) -> bool {
        // It may be in the network all the same if the password could not be saved.
        if let (Asked::Forget(name), Reply::Ok)
        | (Asked::Join { name, password: Some(_), .. }, Reply::Wifi(Failure::Store)) = (&asked, &reply)
        {
            let joined = self.joined().cloned();
            self.networks.iter_mut().filter(|network| network.name == *name).for_each(|network| network.known = false);
            self.networks.retain(|of| of.known || of.strength.is_some() || joined.as_ref() == Some(&of.name));
        }
        let at = self.joins.iter().position(|join| *join == asked);
        if let Some(at) = at {
            self.joins.remove(at);
        }
        let name = match asked {
            Asked::List => {
                self.listens = false;
                None
            }
            // The user chose another since.
            Asked::Join { .. } if self.then.is_some() || at.is_some_and(|at| at < self.joins.len()) => return false,
            Asked::Join { name, .. } => Some(name),
            Asked::Forget(name) => {
                let is_of = |join: &mut Asked| matches!(join, Asked::Join { name: of, .. } if *of == name);
                if let Some(join) = self.then.take_if(is_of)
                    && matches!(reply, Reply::Ok)
                {
                    self.asks_to_join(join);
                    return false;
                }
                Some(name)
            }
            Asked::StartOver => None,
        };
        // Or else the user went on, and what they do is not to be taken from them.
        let here = name.as_ref().is_some_and(|name| self.at.as_ref().is_some_and(|at| at.is_of(name)));
        let why = match reply {
            Reply::Networks(networks) => {
                self.networks = networks;
                self.arranges();
                return false;
            }
            Reply::Ok => {
                if self.at.is_some() {
                    self.listens();
                }
                if here {
                    self.at = Some(Page::Networks);
                }
                return here;
            }
            Reply::Wifi(why) => Some(why),
            _ => None,
        };
        let Some(name) = name.filter(|_| why != Some(Failure::Damaged)) else {
            self.failed = Some((why, says_why(why).into()));
            return false;
        };
        let text = if here { says_why(why).into() } else { format!("{}: {}", shown(&name), says_why(why)) };
        self.failed = Some((why, text));
        let hides = match &self.at {
            _ if !here => return false,
            Some(Page::Joins(form)) => Some(form.hides),
            _ => None,
        };
        self.at = Some(match why {
            Some(Failure::OnlyWpa2) => {
                Page::Changed(Form { hides: hides == Some(true), changed: true, ..Form::of(name) })
            }
            Some(Failure::NoPassword | Failure::WrongPassword) if hides.is_none() => Page::Joins(Form::of(name)),
            _ => return false,
        });
        true
    }

    /// Whether a password is to be typed in what shows.
    pub(super) fn is_typed_in(&self) -> bool {
        matches!(self.at, Some(Page::Joins(_)))
    }

    /// Where the focus is as another page shows, if not on the menu's first.
    pub(super) fn first(&self) -> Option<&'static str> {
        Some(match self.at.as_ref()? {
            Page::Joins(Form { network: None, .. }) => NAME,
            Page::Joins(_) => PASSWORD,
            Page::Networks => NETWORKS,
            Page::Known(_) => KNOWN,
            Page::Changed(_) => CHANGED,
        })
    }

    /// The menu's row for it, if there is a radio.
    pub(super) fn row(&self) -> Option<Built> {
        let connected = self.is_connected()?;
        let status = match (self.joining(), self.joined()) {
            (Some(name), _) => format!("Joining {}", shown(name)),
            (None, Some(name)) if connected => shown(name),
            (None, None) if !connected => "Not connected".into(),
            _ => self.says_joined().into(),
        };
        let label = view::text("Wi-Fi").icon(if connected { Icon::Wifi } else { Icon::WifiOff }).grow(1.0);
        let forward = view::text("").icon(Icon::Forward).variant(TextVariant::Muted);
        let row = view::row().gap(1.0).align(CrossAlign::Center).child(label).child(muted(status)).child(forward);
        // In line with the rest of the page.
        Some(pressed(row.build().padding(0.35).padding_x(0.0), Message::Networks))
    }

    /// The page that shows, if not the menu's first.
    pub(super) fn page(&self) -> Option<Built> {
        Some(match self.at.as_ref()? {
            Page::Networks => self.networks(),
            Page::Known(name) => self.known(name),
            Page::Joins(form) => self.form(form),
            Page::Changed(form) => {
                let warns = "This network was safer when it was joined before. Somebody may be pretending to be it, to \
                             learn its password. Join it only if its router was changed.";
                let changed = view::button("Its router was changed", says(Message::Changed));
                let page = view::column().gap(0.75).child(view::alert(view::text(warns)).tone(Tone::Warn));
                let title = form.network.as_ref().map_or(String::new(), shown);
                titled(CHANGED, title, "", page.child(view::row().child(changed)))
            }
        })
    }

    fn networks(&self) -> Built {
        let mut list = view::column();
        for network in &self.networks {
            list = list.child(self.network(network)?);
        }
        let list = view::scroll().child(list).build().height_units(LIST);
        let status = match (self.listens, self.networks.is_empty()) {
            (true, _) => "Listening …",
            (false, true) => "No network is heard.",
            (false, false) => "",
        };
        let another = view::button("Another network", says(Message::Another)).icon(Icon::Add);
        let last = view::row().child(another.build().grow(1.0));
        titled(NETWORKS, "Wi-Fi", status, self.why(view::column().gap(0.75).child(list)).child(last))
    }

    /// One in the list: to press, if it can be joined.
    fn network(&self, network: &Network) -> Built {
        let Network { name, security, strength, known, .. } = network;
        let joined = self.is_joined(network);
        let heard = match strength {
            None => "Out of reach",
            Some(..=1) => "Weak signal",
            Some(2..=3) => "Good signal",
            Some(_) => "Strong signal",
        };
        let has_password = has_password(*security);
        let about = match security {
            _ if self.joining() == Some(name) => "Joining …".into(),
            _ if joined => self.says_joined().into(),
            _ if *known => format!("{heard}, saved"),
            Security::Open => "Open: can't be joined yet".into(),
            Security::Other => "Can't be joined yet".into(),
            _ => heard.into(),
        };
        let can = *known || has_password;
        let label = if can { view::text(shown(name)) } else { muted(shown(name)) };
        let row = view::row().gap(1.0).align(CrossAlign::Center);
        let row = row.child(view::column().child(label).child(muted(about)).build().grow(1.0));
        let lock = has_password.then(|| view::text("").icon(Icon::Lock).variant(TextVariant::Muted));
        let row = lock.into_iter().fold(row, |row, lock| row.child(lock)).build().padding(0.35).padding_x(0.75);
        let row = if can { pressed(row, Message::Picks(name.clone()))? } else { row };
        Ok(view::keyed(format!("{security:?} {:?}", name.as_ref()), row))
    }

    fn known(&self, name: &Name) -> Built {
        let joined = self.joined() == Some(name);
        let page = view::column().gap(0.75);
        let page = self.why(if joined { page.child(muted(self.says_joined())) } else { page });
        let row = view::row().gap(1.0);
        let join = view::button("Join", says(Message::Rejoin(name.clone()))).variant(ButtonVariant::Primary);
        // It stays while one is joined, as the focus may be on it.
        let row = if joined { row } else { row.child(join) };
        titled(KNOWN, shown(name), "", page.child(row.button("Forget", says(Message::Forget(name.clone())))))
    }

    fn form(&self, form: &Form) -> Built {
        let Form { network, name, password, shows, hides, changed } = form;
        let mut page = view::column().gap(0.75);
        if network.is_none() {
            let about =
                "For one that hides its name. The device tells it to all who are near, so have a long password.";
            let field = view::identified(Id::root(NAME), view::field(name, |name| says(Message::Name(name))));
            page = page.child(muted(about)).child(view::form_field(field).label(view::text("Name")));
        }
        let field = view::field(password, |password| says(Message::Password(password))).on_submit(says(Message::Enter));
        let field = if *shows { field } else { field.password() };
        let field = view::identified(Id::root(PASSWORD), field);
        page = page.child(view::form_field(field).label(view::text("Password")));
        if *changed {
            let hidden = view::text("It hides its name").grow(1.0);
            let switch = view::switch("", *hides, |hides| says(Message::Hides(hides)));
            page = page.child(view::row().align(CrossAlign::Center).child(hidden).child(switch));
        }
        let join = view::button("Join", says(Message::Join)).variant(ButtonVariant::Primary);
        let show = if *shows { "Hide" } else { "Show" };
        page = self.why(page).child(view::row().gap(1.0).child(join).button(show, says(Message::Shows(!shows))));
        let title = network.as_ref().map_or("Another network".into(), |name| format!("Join {}", shown(name)));
        titled("joins", title, "", page)
    }

    /// `page`, and under it what is on its way, or what went wrong, and the way out of that.
    fn why(&self, page: NodeBuilder<super::Message>) -> NodeBuilder<super::Message> {
        let page = match self.joining() {
            Some(name) => page.child(muted(format!("Joining {} …", shown(name)))),
            None => page,
        };
        let Some((why, text)) = &self.failed else { return page };
        let page = page.child(view::alert(view::text(text)).tone(Tone::Danger));
        if *why != Some(Failure::Damaged) {
            return page;
        }
        page.child(view::row().button("Begin without them", says(Message::StartOver)))
    }
}

#[cfg(test)]
mod tests {
    use std::{slice, sync::mpsc::Receiver};

    use panels::{Part, Target};
    use qdos::network::{InterfaceInfo, LinkState};

    use super::{
        super::{
            Page as Menu, Told,
            tests::{page as menu, shown as fits, told as says_to},
        },
        *,
    };
    use crate::voice::Voice;

    fn named(name: &str) -> Name {
        Name::try_from(name.as_bytes().to_vec()).unwrap()
    }

    fn network(name: &str, security: Security, known: bool) -> Network {
        Network { name: named(name), security, strength: Some(3), known, joined: false }
    }

    /// Has the user say it, once the page is there for long enough.
    fn told(page: &mut Menu, message: Message) {
        page.came = None;
        says_to(page, says(message));
    }

    fn up(name: &str, kind: InterfaceKind) -> network::Event {
        let (name, mac) = (name.into(), "02:00:00:00:00:01".into());
        network::Event::InterfaceUp(InterfaceInfo { name, mac, kind, link_state: LinkState::Up, index: 2, mtu: 1500 })
    }

    fn tell(page: &mut Menu, event: impl Into<Event>) {
        page.menu.says(Told::Event(event.into()));
        says_to(page, super::super::Message::Look);
    }

    fn replied(page: &mut Menu, asked: Asked, reply: Reply) {
        page.menu.says(Told::Reply(Request::Wifi(asked), reply));
        says_to(page, super::super::Message::Look);
    }

    fn asked(asked: &Receiver<Request>) -> Vec<Asked> {
        let wifi = |request| if let Request::Wifi(asked) = request { asked } else { panic!("{request:?}") };
        asked.try_iter().map(wifi).collect()
    }

    fn join(name: &str, password: Option<&str>, hidden: bool) -> Asked {
        let password = password.map(|password| Password::try_from(password.to_string()).unwrap());
        Asked::Join { name: named(name), password, hidden }
    }

    /// The menu with these networks on its page, and what it asks of the system.
    fn listed(networks: Vec<Network>) -> (Menu, Receiver<Request>) {
        let (mut page, asks) = menu(Voice::default());
        told(&mut page, Message::Networks);
        assert_eq!(asked(&asks), [Asked::List]);
        replied(&mut page, Asked::List, Reply::Networks(networks));
        (page, asks)
    }

    /// A network is joined with the password typed, asked for once it can be one. If it is wrong it can be changed;
    /// and once it was right the networks show, heard anew.
    #[test]
    fn a_network_is_joined_with_its_password() {
        let (mut page, asks) = listed(vec![network("Upstairs", Security::Wpa3, false)]);
        told(&mut page, Message::Picks(named("Upstairs")));
        told(&mut page, Message::Password("hens".into()));
        told(&mut page, Message::Join);
        assert!(page.wifi.failed.is_some() && asked(&asks).is_empty());
        for (typed, reply) in [("seven brown hens", Reply::Wifi(Failure::WrongPassword)), ("seven red hens", Reply::Ok)]
        {
            told(&mut page, Message::Password(typed.into()));
            // The same again before the first is answered is none.
            told(&mut page, Message::Join);
            told(&mut page, Message::Join);
            let join = join("Upstairs", Some(typed), false);
            assert_eq!(asked(&asks), slice::from_ref(&join));
            assert!(page.wifi.failed.is_none());
            let wrong = !matches!(reply, Reply::Ok);
            replied(&mut page, join, reply);
            let stays = matches!(&page.wifi.at, Some(Page::Joins(form)) if form.password == typed);
            assert_eq!([stays, page.wifi.failed.is_some()], [wrong; 2]);
        }
        assert!(matches!(page.wifi.at, Some(Page::Networks)));
        assert_eq!(asked(&asks), [Asked::List]);
    }

    /// One that hides its name is joined by that as it is typed, and said to hide it.
    #[test]
    fn a_hidden_network_is_joined_by_its_name() {
        let (mut page, asks) = listed(vec![]);
        told(&mut page, Message::Another);
        told(&mut page, Message::Password("seven brown hens".into()));
        told(&mut page, Message::Join);
        assert!(page.wifi.failed.is_some());
        told(&mut page, Message::Name("Garden House".into()));
        told(&mut page, Message::Join);
        assert_eq!(asked(&asks), [join("Garden House", Some("seven brown hens"), true)]);
    }

    /// One that is known is joined with the password that is kept. If it is not as safe any more the user is warned,
    /// and it is forgotten only as they join it all the same, and joined once that is done.
    #[test]
    fn a_network_that_was_safer_is_forgotten_first() {
        for (reply, joins) in [(Reply::Ok, true), (Reply::Wifi(Failure::Store), false)] {
            let (mut page, asks) = listed(vec![network("Workshop", Security::Wpa2, true)]);
            told(&mut page, Message::Picks(named("Workshop")));
            told(&mut page, Message::Rejoin(named("Workshop")));
            let kept = join("Workshop", None, false);
            assert_eq!(asked(&asks), slice::from_ref(&kept));
            replied(&mut page, kept, Reply::Wifi(Failure::OnlyWpa2));
            assert!(matches!(page.wifi.at, Some(Page::Changed(_))));
            for message in [Message::Changed, Message::Hides(true), Message::Password("seven brown hens".into())] {
                told(&mut page, message);
            }
            assert!(asked(&asks).is_empty());
            told(&mut page, Message::Join);
            let forget = Asked::Forget(named("Workshop"));
            assert_eq!(asked(&asks), slice::from_ref(&forget));
            replied(&mut page, forget, reply);
            let anew = join("Workshop", Some("seven brown hens"), true);
            assert_eq!(asked(&asks), if joins { vec![anew] } else { vec![] });
            assert_eq!(page.wifi.failed.is_none(), joins);
        }
    }

    /// Joined anew with a wrong password, one that is forgotten first can be tried again. That another was not
    /// forgotten changes nothing for it.
    #[test]
    fn a_network_that_was_safer_is_joined_at_the_second_try() {
        let known = ["Workshop", "Upstairs"].map(|name| network(name, Security::Wpa2, true));
        let (mut page, asks) = listed(known.to_vec());
        let [forget, other] = ["Workshop", "Upstairs"].map(|name| Asked::Forget(named(name)));
        told(&mut page, Message::Forget(named("Upstairs")));
        told(&mut page, Message::Picks(named("Workshop")));
        replied(&mut page, join("Workshop", None, false), Reply::Wifi(Failure::OnlyWpa2));
        told(&mut page, Message::Changed);
        assert_eq!(asked(&asks), slice::from_ref(&other));
        for typed in ["seven brown hens", "seven red hens"] {
            told(&mut page, Message::Password(typed.into()));
            told(&mut page, Message::Join);
            assert_eq!(asked(&asks), slice::from_ref(&forget));
            replied(&mut page, other.clone(), Reply::Wifi(Failure::Store));
            replied(&mut page, forget.clone(), Reply::Ok);
            let join = join("Workshop", Some(typed), false);
            assert_eq!(asked(&asks), slice::from_ref(&join));
            replied(&mut page, join, Reply::Wifi(Failure::WrongPassword));
            assert!(matches!(&page.wifi.at, Some(Page::Joins(form)) if form.password == typed));
        }
    }

    /// The reply about one network takes nothing from the user who went on to another; but why it was not joined shows.
    #[test]
    fn a_late_reply_leaves_the_user_where_they_are() {
        for reply in [Reply::Ok, Reply::Wifi(Failure::WrongPassword), Reply::Wifi(Failure::OnlyWpa2)] {
            let known = ["Upstairs", "Workshop"].map(|name| network(name, Security::Wpa2, name == "Upstairs"));
            let (mut page, _asks) = listed(known.to_vec());
            told(&mut page, Message::Picks(named("Upstairs")));
            told(&mut page, Message::Rejoin(named("Upstairs")));
            told(&mut page, Message::Back);
            told(&mut page, Message::Picks(named("Workshop")));
            told(&mut page, Message::Password("seven".into()));
            let failed = !matches!(reply, Reply::Ok);
            replied(&mut page, join("Upstairs", None, false), reply);
            assert!(matches!(&page.wifi.at, Some(Page::Joins(form)) if form.password == "seven"));
            assert_eq!(page.wifi.failed.is_some_and(|(_, text)| text.starts_with("Upstairs: ")), failed);
        }
    }

    /// Another network can be chosen while one is joined, and then the first again. What comes of one that was
    /// replaced shows nowhere, but that of the last does. The same twice is asked for once.
    #[test]
    fn another_network_is_joined_in_place_of_the_one_before() {
        let (mut page, asks) = listed(["Upstairs", "Workshop"].map(|name| network(name, Security::Wpa2, true)).to_vec());
        let [upstairs, workshop] = ["Upstairs", "Workshop"].map(|name| join(name, None, false));
        for name in ["Upstairs", "Upstairs", "Workshop", "Upstairs"] {
            told(&mut page, Message::Picks(named(name)));
            told(&mut page, Message::Rejoin(named(name)));
        }
        assert_eq!(asked(&asks), [upstairs.clone(), workshop.clone(), upstairs.clone()]);
        for replaced in [upstairs.clone(), workshop] {
            replied(&mut page, replaced, Reply::Refused);
            assert_eq!((page.wifi.joining(), page.wifi.failed.is_none()), (Some(&named("Upstairs")), true));
        }
        replied(&mut page, upstairs, Reply::Wifi(Failure::NoAnswer));
        assert_eq!((page.wifi.joining(), page.wifi.failed.is_some()), (None, true));
    }

    /// One that is forgotten first takes the place of another at once, and is not joined after that if another took its
    /// own meanwhile. Joined again with another password it is still forgotten once.
    #[test]
    fn a_network_that_is_forgotten_first_is_replaced_too() {
        let (mut page, asks) = listed(["Upstairs", "Workshop"].map(|name| network(name, Security::Wpa2, true)).to_vec());
        let (upstairs, forget) = (join("Upstairs", None, false), Asked::Forget(named("Workshop")));
        told(&mut page, Message::Rejoin(named("Upstairs")));
        page.wifi.at = Some(Page::Joins(Form { changed: true, ..Form::of(named("Workshop")) }));
        for typed in ["seven brown hens", "seven red hens"] {
            told(&mut page, Message::Password(typed.into()));
            told(&mut page, Message::Join);
            told(&mut page, Message::Join);
        }
        assert_eq!(asked(&asks), [upstairs.clone(), forget.clone()]);
        replied(&mut page, upstairs.clone(), Reply::Wifi(Failure::NoAnswer));
        assert_eq!((page.wifi.joining(), page.wifi.failed.is_none()), (Some(&named("Workshop")), true));
        told(&mut page, Message::Rejoin(named("Upstairs")));
        assert_eq!(asked(&asks), [upstairs]);
        replied(&mut page, forget, Reply::Ok);
        assert_eq!((page.wifi.joining(), page.wifi.failed.is_none()), (Some(&named("Upstairs")), true));
        // The networks anew, and nothing else.
        assert_eq!(asked(&asks), [Asked::List]);
    }

    /// What brings a page is not pressed on it, too, by its second press: Forget stands where the network did. Going
    /// back is, and what is typed counts at once. What opens the menu stands elsewhere, so there all counts at once.
    #[test]
    fn a_second_press_is_not_for_the_page_that_comes() {
        let (mut page, asks) = listed(vec![network("Upstairs", Security::Wpa2, true)]);
        told(&mut page, Message::Picks(named("Upstairs")));
        for press in [Message::Forget(named("Upstairs")), Message::Rejoin(named("Upstairs"))] {
            says_to(&mut page, says(press));
        }
        assert!(asked(&asks).is_empty() && matches!(page.wifi.at, Some(Page::Known(_))));
        says_to(&mut page, says(Message::Back));
        assert!(matches!(page.wifi.at, Some(Page::Networks)));
        says_to(&mut page, says(Message::Another));
        assert!(matches!(page.wifi.at, Some(Page::Networks)));
        told(&mut page, Message::Another);
        says_to(&mut page, says(Message::Name("Garden House".into())));
        assert!(matches!(&page.wifi.at, Some(Page::Joins(form)) if form.name == "Garden House"));
        for open in [false, true] {
            page.menu.opens(open);
            says_to(&mut page, super::super::Message::Look);
        }
        for press in [Message::Networks, Message::Another] {
            says_to(&mut page, says(press));
            assert!(matches!(page.wifi.at, Some(Page::Networks)));
        }
    }

    /// The network that the system says a radio is in stands first at once, named on the first page too, also if the
    /// list is from before, one that hides its name; until the radio is out of it. An open one of the same name is
    /// another. One that is forgotten is so before the list comes anew.
    #[test]
    fn the_network_that_is_joined_is_the_one_told() {
        let networks = [("Upstairs", Security::Open), ("Workshop", Security::Wpa2), ("Upstairs", Security::Wpa3)];
        let networks = networks.map(|(name, security)| network(name, security, false));
        let (mut page, _asks) = listed(networks.to_vec());
        let interface = || "wlan0".to_string();
        tell(&mut page, up("wlan0", InterfaceKind::Wifi));
        let first = |page: &Menu| {
            let first = &page.wifi.networks[0];
            (page.wifi.is_joined(first).then(|| shown(&first.name)), first.security, page.wifi.networks.len())
        };
        for (name, security, len) in [("Upstairs", Security::Wpa3, 3), ("Garden House", Security::Wpa2, 4)] {
            tell(&mut page, wifi::Event::Joined { interface: interface(), name: named(name) });
            assert_eq!(
                (first(&page), page.wifi.says_joined()),
                ((Some(name.into()), security, len), "Joined, no address yet")
            );
            tell(&mut page, network::Event::Connected { interface: interface() });
            assert_eq!((first(&page).0, page.wifi.says_joined()), (Some(name.into()), "Connected"));
            // A look from before says nothing of it.
            replied(&mut page, Asked::List, Reply::Networks(networks.to_vec()));
            assert_eq!(first(&page), (Some(name.into()), security, len));
            // It may join the same one again so soon that it keeps its address.
            tell(&mut page, wifi::Event::Left { interface: interface() });
            assert_eq!((first(&page).0, page.wifi.joined(), page.wifi.is_connected()), (None, None, Some(true)));
            tell(&mut page, network::Event::Disconnected { interface: interface() });
        }
        assert_eq!(page.wifi.networks.len(), 4);
        replied(&mut page, Asked::Forget(named("Garden House")), Reply::Ok);
        assert_eq!(page.wifi.networks.len(), 3);
    }

    /// As the radio gets into a network or out of it, the buttons on that one's page and the rows of the list move: what
    /// is pressed right behind that does nothing.
    #[test]
    fn a_press_as_the_radio_joins_is_not_for_what_moved() {
        let (mut page, asks) = listed(vec![network("Upstairs", Security::Wpa2, true)]);
        let interface = || "wlan0".to_string();
        tell(&mut page, up("wlan0", InterfaceKind::Wifi));
        told(&mut page, Message::Picks(named("Upstairs")));
        let forget = || Message::Forget(named("Upstairs"));
        let joined = wifi::Event::Joined { interface: interface(), name: named("Upstairs") };
        for moves in [joined, wifi::Event::Left { interface: interface() }] {
            page.came = None;
            tell(&mut page, moves);
            says_to(&mut page, says(forget()));
            assert_eq!(asked(&asks), []);
        }
        told(&mut page, forget());
        assert_eq!(asked(&asks), [Asked::Forget(named("Upstairs"))]);
    }

    /// Enter goes to the password though something else came on the page meanwhile; but not right after its page came, as
    /// a second one of what brought that.
    #[test]
    fn enter_is_for_the_password_as_something_moves() {
        let (mut page, asks) = listed(vec![network("Upstairs", Security::Wpa2, false)]);
        told(&mut page, Message::Picks(named("Upstairs")));
        says_to(&mut page, says(Message::Enter));
        assert!(page.wifi.failed.is_none());
        told(&mut page, Message::Password("seven brown hens".into()));
        page.turned = None;
        tell(&mut page, up("wlan0", InterfaceKind::Wifi));
        says_to(&mut page, says(Message::Join));
        assert_eq!(asked(&asks), []);
        says_to(&mut page, says(Message::Enter));
        assert_eq!(asked(&asks), [join("Upstairs", Some("seven brown hens"), false)]);
    }

    /// One whose password could not be saved isn't said to be, though the radio is in it.
    #[test]
    fn a_network_that_was_not_saved_is_not_shown_as_saved() {
        let (mut page, _asks) = listed(vec![]);
        tell(&mut page, up("wlan0", InterfaceKind::Wifi));
        tell(&mut page, wifi::Event::Joined { interface: "wlan0".into(), name: named("Garden House") });
        replied(&mut page, join("Garden House", Some("seven brown hens"), true), Reply::Wifi(Failure::Store));
        let [network] = &page.wifi.networks[..] else { panic!("{:?}", page.wifi.networks) };
        assert!(page.wifi.is_joined(network) && !network.known);
    }

    /// As the menu closes, what was typed is gone, though it is open again at once; and what is pressed right behind
    /// that does nothing.
    #[test]
    fn a_password_is_gone_as_the_menu_closes() {
        let (mut page, asks) = listed(vec![network("Upstairs", Security::Wpa2, false)]);
        told(&mut page, Message::Picks(named("Upstairs")));
        told(&mut page, Message::Password("seven brown hens".into()));
        page.menu.opens(false);
        told(&mut page, Message::Forget(named("Upstairs")));
        page.menu.opens(true);
        told(&mut page, Message::Join);
        assert!(page.wifi.at.is_none() && asked(&asks).is_empty());
    }

    /// The menu knows of each radio, whether one is connected, and nothing of another interface; also once one of
    /// two is gone.
    #[test]
    fn the_radios_are_those_that_are_told() {
        use network::Event::{Connected, Disconnected, InterfaceDown};
        let (mut page, _asks) = menu(Voice::default());
        let mut is = |event: network::Event, connected: Option<bool>| {
            tell(&mut page, event);
            assert_eq!((page.wifi.is_connected(), page.stands().0), (connected, connected.is_some()));
        };
        let [wlan0, wlan1, eth0] = ["wlan0", "wlan1", "eth0"].map(|name| move || name.to_string());
        is(up("eth0", InterfaceKind::Ethernet), None);
        is(up("wlan1", InterfaceKind::Wifi), Some(false));
        is(Connected { interface: eth0() }, Some(false));
        is(Connected { interface: wlan1() }, Some(true));
        is(InterfaceDown(eth0()), Some(true));
        is(up("wlan0", InterfaceKind::Wifi), Some(true));
        is(InterfaceDown(wlan0()), Some(true));
        is(Disconnected { interface: wlan1() }, Some(false));
        is(InterfaceDown(wlan1()), None);
        is(up("wlan0", InterfaceKind::Wifi), Some(false));
        page.menu.says(Told::Lagged);
        says_to(&mut page, super::super::Message::Look);
        assert_eq!(page.wifi.is_connected(), None);
    }

    /// Each page has room for all it says, with the longest name and whatever went wrong; and of the networks only
    /// those that can be joined are there to press.
    #[test]
    fn each_page_has_room_for_all_it_says() {
        let long = "W".repeat(32);
        let networks = || {
            let of = |(at, security)| network(&format!("{at}{}", &long[1..]), security, false);
            [Security::Wpa3, Security::Open, Security::Other, Security::Wpa2].into_iter().enumerate().map(of).collect()
        };
        let whys = [Failure::Unsupported, Failure::WrongPassword, Failure::Damaged];
        for (why, inside) in whys.into_iter().flat_map(|why| [(why, false), (why, true)]) {
            for joins in [false, true] {
                let (mut page, _asks) = listed(networks());
                page.menu.opens_over(inside, inside);
                says_to(&mut page, super::super::Message::Look);
                // The button that goes back and the sign are there to press too, and that for another network.
                let is_press = |&&(target, _): &&(Target, _)| matches!(target.part, Part::Whole | Part::Around);
                // Inside of an app's main menu one of the names is further down.
                assert_eq!(fits(&page).iter().filter(is_press).count(), if inside { 4 } else { 5 });
                let form = |network, changed| Form { network, changed, ..Form::default() };
                let ats = [
                    Page::Networks,
                    Page::Known(named(&long)),
                    Page::Joins(form(None, false)),
                    Page::Joins(form(Some(named(&long)), true)),
                    Page::Changed(form(Some(named(&long)), true)),
                ];
                for at in ats {
                    page.wifi.at = Some(at);
                    page.wifi.joins = joins.then(|| join(&long, None, false)).into_iter().collect();
                    // As `told` has it: that is about no one network.
                    let of = if why == Failure::Damaged { String::new() } else { format!("{long}: ") };
                    page.wifi.failed = Some((Some(why), format!("{of}{}", says_why(Some(why)))));
                    fits(&page);
                }
            }
        }
    }

    /// A name shows without what could pass it off as another, whatever its bytes are.
    #[test]
    fn a_name_shows_what_it_is() {
        for (name, shows) in [
            (&b"Gar\xffden"[..], "Gar\u{fffd}den"),
            ("Gar\u{202e}den\n".as_bytes(), "Gar\u{fffd}den\u{fffd}"),
            ("Jardín 2".as_bytes(), "Jardín 2"),
            ("Gar\u{ad}den\u{a0}2".as_bytes(), "Gar\u{fffd}den\u{fffd}2"),
            ("Router\u{2010}1234 1–2".as_bytes(), "Router\u{fffd}1234 1–2"),
            (b" Garden  2 ", "\u{fffd}Garden  2\u{fffd}"),
            (b"  ", "\u{fffd}\u{fffd}"),
        ] {
            assert_eq!(shown(&Name::try_from(name.to_vec()).unwrap()), shows);
        }
    }
}
