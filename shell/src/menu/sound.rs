//! The menu's part for the sound: how loud each sound card is that plays, and whether all of them are muted.
//! It shows what the system told last ([`qdos::sound`]), and so also what a button at a device changed.

use std::sync::mpsc::Sender;

use qdos::{
    Request,
    sound::{Event, Loudness, Output, Request as Asked},
};
use s4_conduit::{
    s4_protocol::{CrossAlign, Icon},
    s4_rui::{Node, view},
};

use super::{muted, visible};
use crate::views::Turn;

/// How far a press goes, of 100, and each repeat of it while a key is held: that would be loud all too soon.
const STEP: u8 = 5;
const REPEAT: u8 = 1;
/// How many cards show at once, and how high that is, in lines: more are in a list that scrolls.
const ALL: usize = 2;
const LIST: f64 = 9.0;

pub(super) struct Sound {
    asks: Sender<Request>,
    /// Whether all is muted, once that is known: before that the system refuses all of this.
    muted: Option<bool>,
    /// The cards, those that can be set first, and of these the glasses'.
    outputs: Vec<Output>,
    /// Whether all was muted since the key for louder was pressed: then that lifted it, and goes no louder.
    lifts: bool,
}

#[derive(Clone)]
pub(super) enum Message {
    Mute(bool),
    /// The card of this number is to be so loud.
    Loudness(u32, f64),
}

fn says(message: Message) -> super::Message {
    super::Message::Sound(message)
}

impl Sound {
    pub(super) fn new(asks: Sender<Request>) -> Self {
        Sound { asks, muted: None, outputs: Vec::new(), lifts: false }
    }

    pub(super) fn is_muted(&self) -> bool {
        self.muted == Some(true)
    }

    /// The cards as they stand on the page, and whether each has a slider, if they are there.
    pub(super) fn order(&self) -> Option<Vec<(u32, bool)>> {
        self.muted.map(|_| self.outputs.iter().map(|output| (output.card, output.loudness.is_some())).collect())
    }

    /// What was so may be no more, and comes anew.
    pub(super) fn begins_anew(&mut self) {
        (self.muted, self.outputs) = (None, Vec::new());
    }

    pub(super) fn hears(&mut self, event: Event) {
        match event {
            Event::Output(output) => {
                self.outputs.retain(|known| known.card != output.card);
                self.outputs.push(output);
                self.outputs.sort_by_key(|output| (output.loudness.is_none(), output.glasses.is_none(), output.card));
            }
            Event::OutputGone(card) => self.outputs.retain(|known| known.card != card),
            Event::Muted(muted) => self.muted = Some(muted),
            Event::Added(_) | Event::Removed(_) => {}
        }
    }

    fn asks(&self, request: Asked) {
        // The shell is there for as long as the menu is. If it is refused the card is gone, and an event says so.
        let _ = self.asks.send(Request::Sound(request));
    }

    /// Asks for it also if the card is as loud already: that undoes what a button at the device muted.
    fn sets(&self, card: u32, percent: u8) {
        if let Ok(to) = Loudness::try_from(percent.min(100)) {
            self.asks(Asked::Loudness { card, to });
        }
    }

    pub(super) fn update(&self, message: Message) {
        match message {
            Message::Mute(muted) => self.asks(Asked::Mute(muted)),
            Message::Loudness(card, percent) => self.sets(card, percent.round() as u8),
        }
    }

    /// Does what a keyboard's key for the sound is for, with the first card that can be set. The louder one only lifts
    /// a mute, for as long as it is held, as what is set may be loud already.
    pub(super) fn turns(&mut self, turn: Turn) {
        let Some(muted) = self.muted else { return };
        let first = self.outputs.first().and_then(|output| Some((output.card, u8::from(output.loudness?))));
        let by = |repeat| if repeat { REPEAT } else { STEP };
        if let Turn::Louder { repeat } = turn {
            self.lifts = muted || repeat && self.lifts;
        }
        match (turn, first) {
            (Turn::Mutes, _) => self.asks(Asked::Mute(!muted)),
            (Turn::Louder { repeat: true }, _) if self.lifts => {}
            (Turn::Louder { .. }, _) if muted => self.asks(Asked::Mute(false)),
            (Turn::Quieter { repeat }, Some((card, percent))) => self.sets(card, percent.saturating_sub(by(repeat))),
            (Turn::Louder { repeat }, Some((card, percent))) => self.sets(card, percent.saturating_add(by(repeat))),
            _ => {}
        }
    }

    /// What the menu has of it, once the system can do any of it.
    pub(super) fn part(&self) -> Option<Node<super::Message>> {
        let muted = self.muted?;
        let switch = view::switch("", !muted, |on| says(Message::Mute(!on)));
        let label = view::text("Sound").icon(Icon::Sound).grow(1.0);
        let row = view::row().align(CrossAlign::Center).child(label).child(switch);
        let outputs = self.outputs.iter().fold(view::column().gap(0.5), |list, output| list.child(self.output(output)));
        let part = view::column().gap(0.5).child(row);
        Some(match self.outputs.len() {
            0 => part.build(),
            1..=ALL => part.child(outputs).build(),
            _ => part.child(view::scroll().child(outputs).build().height_units(LIST)).build(),
        })
    }

    fn output(&self, output: &Output) -> Node<super::Message> {
        let Output { card, ref glasses, loudness, can_be_silent, .. } = *output;
        let name = match output.name.as_str() {
            _ if glasses.is_some() => "Glasses".into(),
            "" => format!("Sound card {card}"),
            // As its device calls itself, but not at any length.
            name => visible(name).chars().take(32).collect::<String>(),
        };
        let part = view::column().gap(0.25);
        let part = match loudness.map(u8::from) {
            Some(percent) => {
                let is_quiet = self.is_muted() || percent == 0;
                let name = if is_quiet && !can_be_silent { name + " · quiet, maybe not silent" } else { name };
                // Its − and + go a twentieth of the way, and an arrow, which can be held, goes 1.
                let set = move |percent| says(Message::Loudness(card, percent));
                part.child(muted(name)).child(view::slider(0.0, 100.0, percent.into(), 1.0, set))
            }
            None => part
                .child(muted(name))
                .child(muted("It can't be made quieter, so no app is given it. One that plays there may go on.")),
        };
        view::keyed(format!("card {card}"), part)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use qdos::{
        Event as Of, Power, Reply,
        network::{Event as NetworkEvent, InterfaceInfo, InterfaceKind, LinkState},
    };

    use super::{
        super::{
            Page as Menu, Told,
            tests::{page as menu, shown as fits, told as says_to},
        },
        *,
    };
    use crate::voice::{Voice, tests::Ear};

    fn output(card: u32, glasses: bool, loudness: Option<u8>) -> Event {
        let glasses = glasses.then(|| "1-1".into());
        let loudness = loudness.map(|percent| percent.try_into().unwrap());
        Event::Output(Output { card, name: "W".repeat(96), glasses, loudness, can_be_silent: false })
    }

    fn hears(page: &mut Menu, told: impl IntoIterator<Item = Event>) {
        told.into_iter().for_each(|event| page.menu.says(Told::Event(Of::Sound(event))));
        says_to(page, super::super::Message::Look);
    }

    /// What it asks of the system: a card's loudness, or whether all is to be muted.
    fn asked(asks: &Receiver<Request>) -> Vec<Result<(u32, u8), bool>> {
        let sound = |request| match request {
            Request::Sound(Asked::Loudness { card, to }) => Ok((card, to.into())),
            Request::Sound(Asked::Mute(muted)) => Err(muted),
            _ => panic!("{request:?}"),
        };
        asks.try_iter().map(sound).collect()
    }

    /// The keys go by a step from what the system told last, on the glasses' card or else the first. A louder one only
    /// lifts the mute, a quieter one doesn't.
    #[test]
    fn the_keys_set_the_glasses_first() {
        use Turn::Mutes;
        let [louder, quieter] = [Turn::Louder { repeat: false }, Turn::Quieter { repeat: false }];
        let (mut page, asks) = menu(Voice::default());
        page.menu.opens(false);
        let mut turns = |events: Vec<Event>, turn| {
            hears(&mut page, events);
            page.menu.says(Told::Turn(turn));
            says_to(&mut page, super::super::Message::Look);
            asked(&asks)
        };
        assert_eq!(turns(vec![output(3, false, Some(30))], louder), [], "nothing is known yet");
        assert_eq!(turns(vec![Event::Muted(false)], louder), [Ok((3, 35))]);
        assert_eq!(turns(vec![], Turn::Louder { repeat: true }), [Ok((3, 31))]);
        assert_eq!(turns(vec![], Turn::Quieter { repeat: true }), [Ok((3, 29))]);
        assert_eq!(turns(vec![output(7, true, Some(98)), output(1, false, None)], louder), [Ok((7, 100))]);
        assert_eq!(turns(vec![], Mutes), [Err(true)]);
        assert_eq!(turns(vec![Event::Muted(true), output(7, true, Some(3))], quieter), [Ok((7, 0))]);
        let held = Turn::Louder { repeat: true };
        assert_eq!(turns(vec![], held), [], "it was not pressed for that");
        assert_eq!(turns(vec![], louder), [Err(false)], "no louder than it was");
        assert_eq!(turns(vec![Event::Muted(false)], held), [], "nor as it is held on");
        assert_eq!(turns(vec![], louder), [Ok((7, 8))]);
        // It is muted while the key is held, and not any more.
        for muted in [true, false] {
            assert_eq!(turns(vec![Event::Muted(muted)], held), []);
        }
        assert_eq!(turns(vec![Event::Muted(true)], Mutes), [Err(false)]);
        assert_eq!(turns(vec![Event::OutputGone(7)], Mutes), [Err(false)]);
        assert_eq!(turns(vec![], quieter), [Ok((3, 25))]);
        // It fails, and there is no other.
        assert_eq!(turns(vec![Event::Muted(false), output(3, false, None)], louder), []);
    }

    /// It is on the sign that all is muted, before anything else is known, as a mute lasts over a restart.
    #[test]
    fn the_sign_tells_of_the_mute() {
        let (mut page, _asks) = menu(Voice::default());
        page.open = false;
        let mut wide = |muted| {
            hears(&mut page, [Event::Muted(muted)]);
            fits(&page)[0].1.map(|[from, to]| to[0] - from[0])
        };
        assert!(wide(true) > wide(false));
    }

    /// The menu sets each card, and has room for all it says with any number of them, whatever else it has.
    #[test]
    fn the_menu_sets_each_card() {
        let voice = Voice::default();
        let _ear = Ear::new(&voice, || ());
        let (mut page, asks) = menu(voice);
        let (name, mac) = ("wlan0".into(), "02:00:00:00:00:01".into());
        let radio =
            InterfaceInfo { name, mac, kind: InterfaceKind::Wifi, link_state: LinkState::Up, index: 2, mtu: 1500 };
        page.menu.says(Told::Event(Of::Network(NetworkEvent::InterfaceUp(radio))));
        page.menu.says(Told::Reply(Request::Power(Power::Reboot), Reply::Refused));
        page.menu.says(Told::Event(qdos::battery::Event::Left { percent: 10, low: true }.into()));
        hears(&mut page, [output(5, false, Some(0))]);
        let before = fits(&page).len();
        hears(&mut page, [Event::Muted(true)]);
        assert!(fits(&page).len() > before, "nothing that would be refused, until then");
        for (card, loudness) in (6..15).flat_map(|card| [(card, None), (card, Some(0))]) {
            hears(&mut page, [output(card, false, loudness)]);
            fits(&page);
        }
        for came in [true, false] {
            if came {
                // In the place of another.
                hears(&mut page, [Event::OutputGone(6)]);
            } else {
                page.came = None;
                hears(&mut page, [output(5, false, Some(10))]);
            }
            for message in [Message::Loudness(5, 44.6), Message::Mute(false), Message::Mute(true)] {
                says_to(&mut page, says(message));
            }
            let all = if came { vec![Err(true)] } else { vec![Ok((5, 45)), Err(false), Err(true)] };
            assert_eq!(asked(&asks), all, "not as something else has just come there");
        }
    }
}
