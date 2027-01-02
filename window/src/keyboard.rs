//! A phone's own keyboard. It types in a field of the phone's that nobody sees, and this keeps that and the one
//! that the user types in the same. While it is there the phone's is the one that is edited: what is in it comes here
//! as a whole, so that a correction is no more than a letter is, and nothing counts twice. What changes in ours by
//! itself, as by its app or by an arrow, goes there, unless the phone's has changed by then: no letter is lost to
//! that. Nor does a letter bring back what the app took from ours meanwhile, as a message that was sent: then only what
//! is new in the phone's goes in.

use std::{collections::VecDeque, mem, task::Poll};

use panels::{Holds, Written};
use qdos_shell::views::{Clip, Field, Typed};

use crate::front::Front;

/// What the window asks of the phone's thread.
#[derive(Debug, PartialEq)]
pub enum Asks {
    /// The keyboard, for a field that holds this, the `nth` that it is asked for.
    Opens {
        nth: u32,
        holds: Holds,
        written: Written,
    },
    /// Its field is to have what is `written`, if there still `was` what the window knows.
    Has {
        was: Written,
        written: Written,
    },
    /// It tells whether there is anything to paste.
    Pastes,
    /// Its field does this.
    Does(Clip),
    Closes,
}

/// What that thread tells of the field that it opened last.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    /// What `was` in it is this now.
    Has { was: String, written: Written },
    /// A key that isn't for it came after that.
    Typed(Typed),
    /// Whether there is anything to paste, asked as the user pressed a text.
    Pastes(bool),
    /// The user closed the keyboard.
    Closed,
}

#[derive(Default)]
pub struct Keyboard {
    nth: u32,
    /// The field that it is open for, as both have it.
    open: Option<Field>,
    /// What the view of that has yet to be told.
    waits: VecDeque<Told>,
}

impl Keyboard {
    /// What the field holds that it is open for, if it is: what is typed goes to the phone's first then.
    pub fn holds(&self) -> Option<Holds> {
        self.open.as_ref().map(|open| open.holds)
    }

    /// Whether the shell has anything to undo in that field, which the phone's knows nothing of.
    pub fn undoes(&self) -> bool {
        self.open.as_ref().is_some_and(|open| open.undoes)
    }

    /// Has the view know what the phone `told`, each of the `nth` field, and asks for what the phone's is to be by now.
    pub fn goes_on(&mut self, front: &mut Front, told: impl IntoIterator<Item = (u32, Told)>) -> Option<Asks> {
        self.waits.extend(told.into_iter().filter(|&(nth, _)| nth == self.nth).map(|(_, told)| told));
        while let Some((open, told)) = self.open.as_mut().zip(self.waits.front().cloned()) {
            let given = match told {
                Told::Has { was, written } => {
                    let given = front.edit(open.panel, open.target, Some((was, written.clone())));
                    if given {
                        open.written = written;
                    }
                    given
                }
                Told::Typed(typed) => {
                    front.typed(typed);
                    true
                }
                Told::Pastes(pastes) => front.offer(open.panel, open.target, pastes),
                Told::Closed => front.edit(open.panel, open.target, None),
            };
            if !given {
                break;
            }
            self.waits.pop_front();
        }
        let Poll::Ready(field) = front.field() else {
            return None;
        };
        let is = |field: &Field| (field.panel, field.target, field.holds);
        match (&mut self.open, field) {
            (Some(open), Some(field)) if is(open) == is(&field) => {
                open.undoes = field.undoes;
                let was = mem::replace(&mut open.written, field.written.clone());
                let has = (was != field.written).then_some(Asks::Has { was, written: field.written });
                // Only once it has what they do that with.
                has.or_else(|| front.clip().map(Asks::Does)).or_else(|| front.touched().then_some(Asks::Pastes))
            }
            (None, None) => None,
            (open, field) => {
                let closes = open.is_some().then_some(Asks::Closes);
                self.nth += 1;
                self.waits.clear();
                // Nor is what was pressed for the last one done in this.
                while front.clip().is_some() {}
                *open = field;
                let opens = open.as_ref().map(|Field { holds, written, .. }| Asks::Opens {
                    nth: self.nth,
                    holds: *holds,
                    written: written.clone(),
                });
                opens.or(closes)
            }
        }
    }
}

/// What the phone's thread knows of its field, the `nth`: what the window takes to be in it, and whether the keyboard
/// was there.
pub struct There {
    pub nth: u32,
    pub has: Written,
    pub shown: bool,
}

impl There {
    /// What to tell of it now that this is `written` in it, and the keyboard `shows` or not.
    pub fn news(&mut self, written: Written, shows: bool) -> impl Iterator<Item = (u32, Told)> + use<> {
        let nth = self.nth;
        let was = mem::replace(&mut self.has, written.clone());
        let has = (was != written).then_some(Told::Has { was: was.text, written });
        let closed = (mem::replace(&mut self.shown, shows) && !shows).then_some(Told::Closed);
        has.into_iter().chain(closed).map(move |told| (nth, told))
    }
}

/// What is `written` in a field of the phone's, by its `text` and what is selected in that, in UTF-16's units, or none
/// (-1).
pub fn written(text: String, selected: [i32; 2]) -> Written {
    let bytes = |units: i32| {
        let mut left = units;
        let is_before = |&(_, c): &(usize, char)| {
            left -= c.len_utf16() as i32;
            left < 0
        };
        text.char_indices().find(is_before).map_or(text.len(), |(at, _)| at)
    };
    let [from, to] = [selected[0].min(selected[1]), selected[0].max(selected[1])].map(bytes);
    Written { selected: to - from, caret: to, text }
}

/// What is selected in what is `written`, up to the caret, in UTF-16's units: from which to which.
pub fn units(Written { text, caret, selected }: &Written) -> [i32; 2] {
    [caret - selected, *caret].map(|at| text.get(..at).unwrap_or(text).encode_utf16().count() as i32)
}

#[cfg(test)]
mod tests {
    use std::{
        sync::mpsc::{Receiver, Sender, channel},
        time::{Duration, Instant},
    };

    use panels::Key;
    use s4_conduit::s4_rui::{self, App, Cx, ViewContext, view};

    use super::*;
    use crate::front::tests::{QUIET, SOON, clips, touch, with_app};

    /// A point on the first letters in the first field.
    const WORD: [f32; 2] = [20.0, 20.0];
    /// And one on the × of the second, which is as wide as its panel.
    const CLEARS: [f32; 2] = [1270.0, 150.0];

    /// Two fields, the first for lines and the other a search, and what is in them, which it tells. What ends with `!`
    /// it takes from there, as a message that was sent; and after `?` it has another page, whose field has a text.
    struct Form([String; 2], Sender<[String; 2]>);

    impl App for Form {
        type Message = (usize, String);

        fn view(&self, _: &ViewContext) -> s4_rui::View<(usize, String)> {
            let [lines, line] = &self.0;
            let lines = view::field(lines, |text| (0, text)).multiline();
            s4_rui::View::new(view::column().child(lines).child(view::search(line, |text| (1, text))))
        }

        fn update(&mut self, (nth, text): (usize, String), _: &mut Cx<(usize, String)>) {
            self.0[nth] = match text.chars().next_back() {
                Some('!') => String::new(),
                Some('?') => "Re: ".into(),
                _ => text,
            };
            let _ = self.1.send(self.0.clone());
        }
    }

    /// The window and its app, and in place of the phone's thread what that has in its field.
    struct Phone {
        front: Front,
        woken: Receiver<()>,
        form: Receiver<[String; 2]>,
        keyboard: Keyboard,
        its: Option<(There, Holds, Written)>,
        told: Vec<(u32, Told)>,
        /// Whether there is anything to paste, and what the phone did.
        copied: bool,
        did: Vec<Clip>,
    }

    impl Phone {
        fn new() -> Phone {
            let (tells, form) = channel();
            let (front, woken) = with_app(Form(Default::default(), tells));
            let keyboard = Keyboard::default();
            Phone { front, woken, form, keyboard, its: None, told: Vec::new(), copied: false, did: Vec::new() }
        }

        /// The user presses this key of a keyboard with a cable, before the phone's has a field.
        fn key(&mut self, key: Key) {
            self.front.typed(Typed::Key { key, repeat: false });
        }

        /// Does what the window asks, until that and the app are at rest with `is`.
        fn until(&mut self, is: impl Fn(&Phone) -> bool) {
            let from = Instant::now();
            while !is(self) || !self.told.is_empty() || self.front.field().is_pending() {
                assert!(from.elapsed() < SOON, "{:?}", self.its.as_ref().map(|(.., has)| &has.text));
                match self.keyboard.goes_on(&mut self.front, mem::take(&mut self.told)) {
                    Some(Asks::Opens { nth, holds, written }) => {
                        self.its = Some((There { nth, has: written.clone(), shown: true }, holds, written));
                    }
                    Some(Asks::Has { was, written }) => {
                        let (there, _, has) = self.its.as_mut().unwrap();
                        if *has == was {
                            (there.has, *has) = (written.clone(), written);
                        }
                    }
                    Some(Asks::Pastes) => self.told.push((self.keyboard.nth, Told::Pastes(self.copied))),
                    Some(Asks::Does(Clip::Undo)) => {
                        let undo = Typed::Key { key: Key::Undo, repeat: false };
                        self.told.push((self.keyboard.nth, Told::Typed(undo)));
                    }
                    Some(Asks::Does(clip)) => self.did.push(clip),
                    Some(Asks::Closes) => self.its = None,
                    None => {}
                }
                self.front.due(None);
                let _ = self.woken.recv_timeout(Duration::from_millis(5));
            }
        }

        /// The keyboard makes this of the field, with nothing selected and the caret where `|` is, and the phone looks
        /// there.
        fn makes(&mut self, text: &str) {
            let (there, _, has) = self.its.as_mut().unwrap();
            let caret = text.find('|').unwrap();
            *has = Written { text: text.replace('|', ""), caret, selected: 0 };
            self.told.extend(there.news(has.clone(), true));
        }

        fn has(&self) -> Option<String> {
            let (.., Written { text, caret, .. }) = self.its.as_ref()?;
            Some([&text[..*caret], "|", &text[*caret..]].concat())
        }

        /// Whether the app comes to have this in its fields.
        fn fills(&self, lines: &str, line: &str) -> bool {
            let mut forms = std::iter::from_fn(|| self.form.recv_timeout(SOON).ok());
            forms.any(|form| form == [lines, line])
        }
    }

    /// Whatever a keyboard makes of a text, all of it is in ours, and the app is told of that: a letter, a word in
    /// place of another, and one pasted that is longer than as many keys as may wait.
    #[test]
    fn a_text_comes_whole() {
        let mut phone = Phone::new();
        phone.key(Key::Tab);
        phone.until(|_| true);
        assert!(phone.its.is_none(), "the user doesn't type there yet");
        phone.key(Key::Char('T'));
        phone.until(|phone| phone.its.is_some());
        assert_eq!((phone.has().unwrap().as_str(), phone.its.as_ref().unwrap().1), ("T|", Holds::Lines));
        let long = "beans\n".repeat(200) + "|";
        for text in ["Teh|", "The |", "The| 🫘", "Th|", &long] {
            phone.makes(text);
            phone.until(|_| true);
            assert_eq!(phone.has().as_deref(), Some(text));
            assert_eq!(phone.keyboard.open.as_ref().unwrap().written, phone.its.as_ref().unwrap().2);
        }
        assert!(phone.fills(&long[..long.len() - 1], ""));
    }

    /// What the app or a key makes of ours goes to the phone's field, but not over a letter that came there meanwhile.
    #[test]
    fn the_phone_has_what_ours_has() {
        let mut phone = Phone::new();
        phone.key(Key::Tab);
        phone.key(Key::Char('T'));
        phone.until(|phone| phone.its.is_some());
        phone.makes("The|");
        phone.told.push((1, Told::Typed(Typed::Key { key: Key::Left, repeat: false })));
        phone.until(|phone| phone.has().as_deref() == Some("Th|e"));
        phone.told.push((1, Told::Typed(Typed::Key { key: Key::All, repeat: false })));
        phone.until(|phone| phone.its.as_ref().is_some_and(|(.., has)| (has.caret, has.selected) == (3, 3)));
        phone.makes("The!|");
        phone.until(|phone| phone.has().as_deref() == Some("|"));

        phone.makes("A|");
        phone.until(|_| true);
        phone.key(Key::Char('b'));
        while phone.front.field().is_pending() {}
        // It is in none of what the window knows yet.
        phone.its.as_mut().unwrap().2 = Written { text: "Ac".into(), caret: 2, selected: 0 };
        let asked = phone.keyboard.goes_on(&mut phone.front, None).unwrap();
        assert!(matches!(&asked, Asks::Has { was, .. } if *was != phone.its.as_ref().unwrap().2));
        phone.makes("Ac|");
        phone.until(|phone| phone.has().as_deref() == Some("Abc|"));
        assert!(phone.fills("Abc", ""));
    }

    /// What the app took from the field, or put there, while the user typed on stays so: a letter brings no message
    /// back that was sent, nor what was on another page. So it is whether or not the window saw that before the letter.
    #[test]
    fn a_letter_brings_nothing_back() {
        for (typed, then, saw) in [("Hi!", "", false), ("Hi!", "", true), ("Hi?", "Re: ", false), ("Hi?", "Re: ", true)]
        {
            let mut phone = Phone::new();
            phone.key(Key::Tab);
            phone.key(Key::Char('H'));
            phone.until(|phone| phone.its.is_some());
            phone.makes(&format!("{typed}|"));
            phone.keyboard.goes_on(&mut phone.front, mem::take(&mut phone.told));
            let from = Instant::now();
            while !matches!(phone.front.field(), Poll::Ready(Some(field)) if field.written.text == then) {
                assert!(from.elapsed() < SOON);
                phone.front.due(None);
                let _ = phone.woken.recv_timeout(Duration::from_millis(5));
            }
            if saw {
                // The phone's has the letter by then, and so stays as it is.
                assert!(matches!(phone.keyboard.goes_on(&mut phone.front, None), Some(Asks::Has { .. })));
            }
            phone.makes(&format!("{typed}x|"));
            phone.until(|phone| phone.has() == Some(format!("{then}x|")));
            assert!(phone.fills(&format!("{then}x"), ""));
        }
    }

    /// As a finger is held on a word the phone tells whether there is anything to paste, for what can be done to show,
    /// and does what is pressed of that, once, but not in another field that the user is in by then.
    #[test]
    fn what_is_pressed_is_done() {
        for leaves in [false, true] {
            let mut phone = Phone::new();
            phone.copied = true;
            phone.key(Key::Tab);
            phone.key(Key::Char('T'));
            phone.until(|phone| phone.its.is_some());
            phone.makes("Thyme|");
            phone.until(|phone| clips(&phone.front).is_none());
            touch(&mut phone.front, WORD, false);
            phone.until(|phone| phone.its.as_ref().unwrap().2.caret == 0);
            assert!(clips(&phone.front).is_none());
            touch(&mut phone.front, WORD, true);
            phone.until(|phone| phone.its.as_ref().unwrap().2.selected == 5 && clips(&phone.front).is_some());
            let [[left, top], [_, bottom]] = clips(&phone.front).unwrap();
            touch(&mut phone.front, [left + 10.0, (top + bottom) / 2.0], false);
            if leaves {
                phone.key(Key::Tab);
                phone.key(Key::Char('s'));
                phone.until(|phone| phone.its.as_ref().is_some_and(|(.., has)| has.text == "s"));
                let asks = phone.keyboard.goes_on(&mut phone.front, Vec::new());
                assert!(phone.did.is_empty() && !matches!(asks, Some(Asks::Does(_))));
            } else {
                phone.until(|phone| clips(&phone.front).is_none() && phone.did == [Clip::Cut]);
            }
        }
    }

    /// What is pressed before the phone did the last is done after that, as all that was selected is copied.
    #[test]
    fn what_is_pressed_soon_is_done_in_order() {
        let mut phone = Phone::new();
        phone.copied = true;
        phone.key(Key::Tab);
        phone.key(Key::Char('T'));
        phone.until(|phone| phone.its.is_some());
        touch(&mut phone.front, WORD, true);
        phone.until(|phone| clips(&phone.front).is_some());
        let [[left, top], [right, bottom]] = clips(&phone.front).unwrap();
        // Of four, the last and the second.
        for nth in [3.5, 1.5] {
            touch(&mut phone.front, [left + nth * (right - left) / 4.0, (top + bottom) / 2.0], false);
        }
        phone.until(|phone| phone.did.len() == 2);
        assert_eq!(phone.did, [Clip::All, Clip::Copy]);
    }

    /// As the user clears a search the phone's keyboard stays and has nothing in its field, which can't undo that; but
    /// the shell can, until they type on, and what that brings back is there too.
    #[test]
    fn what_was_cleared_is_undone_by_the_shell() {
        let mut phone = Phone::new();
        phone.key(Key::Tab);
        phone.key(Key::Tab);
        phone.key(Key::Char('P'));
        phone.until(|phone| phone.its.is_some());
        phone.makes("Peas|");
        phone.until(|_| true);
        assert!(!phone.keyboard.undoes(), "the phone's can undo that");
        touch(&mut phone.front, CLEARS, false);
        phone.until(|phone| clips(&phone.front).is_some());
        assert!(phone.has().as_deref() == Some("|") && phone.keyboard.undoes());
        phone.key(Key::Undo);
        phone.until(|phone| phone.has().as_deref() == Some("Peas|"));
        assert!(!phone.keyboard.undoes() && phone.did.is_empty());
        touch(&mut phone.front, CLEARS, false);
        phone.until(|phone| phone.keyboard.undoes());
        phone.makes("B|");
        phone.until(|phone| !phone.keyboard.undoes());
        phone.makes("Beans|");
        phone.until(|_| true);
        touch(&mut phone.front, CLEARS, false);
        while phone.front.field().is_pending() {}
        // Words that the window knows nothing of as the user presses go too, and come back.
        phone.makes("Beans and|");
        phone.makes("Beans and moss|");
        phone.until(|phone| phone.has().as_deref() == Some("|") && phone.keyboard.undoes());
        phone.key(Key::Undo);
        phone.until(|phone| phone.has().as_deref() == Some("Beans and moss|"));
        touch(&mut phone.front, CLEARS, false);
        phone.until(|phone| clips(&phone.front).is_some());
        let [[left, top], [_, bottom]] = clips(&phone.front).unwrap();
        touch(&mut phone.front, [left + 10.0, (top + bottom) / 2.0], false);
        phone.until(|phone| phone.has().as_deref() == Some("Beans and moss|"));
    }

    /// Each field has one of the phone's of its own: what is still told of the last goes in none.
    #[test]
    fn a_text_goes_in_no_other_field() {
        let mut phone = Phone::new();
        phone.key(Key::Tab);
        phone.key(Key::Char('T'));
        phone.until(|phone| phone.its.is_some());
        let Poll::Ready(Some(Field { panel, target, .. })) = phone.front.field() else { panic!() };
        let peas = Written { text: "Peas".into(), caret: 4, selected: 0 };
        assert!(phone.front.edit(panel + 1, target, Some((String::new(), peas.clone()))));
        phone.told.push((1, Told::Typed(Typed::Key { key: Key::Tab, repeat: false })));
        phone.until(|phone| matches!(phone.its, Some((_, Holds::Line, _))));
        phone.told.push((1, Told::Has { was: String::new(), written: peas.clone() }));
        assert!(phone.front.edit(panel, target, Some((String::new(), peas))));
        phone.until(|_| true);
        assert!(phone.has().as_deref() == Some("|") && phone.fills("T", "") && phone.form.recv_timeout(QUIET).is_err());
    }

    /// Once the user closes the keyboard they type no more, and nothing else is taken for closed; and once the window
    /// is out of sight the keyboard goes.
    #[test]
    fn the_keyboard_closes_with_the_field() {
        let mut phone = Phone::new();
        for closes in [true, false] {
            phone.key(Key::Tab);
            phone.key(Key::Char('T'));
            phone.until(|phone| phone.its.is_some());
            let (there, _, has) = phone.its.as_mut().unwrap();
            if closes {
                phone.told.extend(there.news(has.clone(), false));
                assert_eq!(there.news(has.clone(), false).count(), 0, "it is told once");
            } else {
                phone.front.hidden(true);
            }
            phone.until(|phone| phone.its.is_none());
            assert!(phone.keyboard.holds().is_none());
        }
    }

    /// Android counts in UTF-16's units, and what is selected may begin at its end.
    #[test]
    fn a_caret_is_at_a_character() {
        for (is, from, caret, has) in [
            ([-1, -1], 0, 0, [0, 0]),
            ([0, 0], 0, 0, [0, 0]),
            ([2, 2], 3, 3, [2, 2]),
            ([3, 3], 3, 3, [2, 2]),
            ([4, 4], 7, 7, [4, 4]),
            ([5, 1], 1, 8, [1, 5]),
            ([2, 4], 3, 7, [2, 4]),
            ([0, 5], 0, 8, [0, 5]),
            ([9, 9], 8, 8, [5, 5]),
        ] {
            let written = written("aé🫘s".into(), is);
            assert_eq!((written.caret - written.selected, written.caret), (from, caret), "{is:?}");
            assert_eq!(units(&written), has);
        }
        assert_eq!(written(String::new(), [0, 0]).selected, 0);
    }
}
