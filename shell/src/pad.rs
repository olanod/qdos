//! Keys on the screen, to type with the head and the glasses' button alone. They are the
//! shell's own, drawn over an app's view, and the app is told nothing of them: one that is
//! pressed types in the field as the same key of a keyboard does. What is typed, and which key is
//! pressed, is never logged. An app may draw keys that look like these, and gains nothing by it:
//! these type only in its own fields.
//!
//! # When and where
//!
//! They open as the glasses' select begins the typing in a field while there is no keyboard,
//! and close as the typing ends, or a keyboard is used after all. They stand under the field,
//! or above it if there is no room, on a level in front of all the view's, and stay there
//! unless the field comes under them: of one of many lines, the line typed on.
//!
//! As the head turns they come to meet the look (`scene::Counter`), as far as leaves the field in
//! sight: the frames move them, and what the user looks at is worked out here the same way. What is
//! pressed is the key nearest to that, which has the ring, so that none is missed by a little. A press
//! that misses them all by no more than a key does nothing, nor is it the view's.
//!
//! # Which
//!
//! - **Words** over the keys complete the one typed so far (`words`), but never in a password.
//! - **To speak** there is one beside Space, if the system can hear the user, with one for the language,
//!   but not in a field for a password or a number. As they speak it shows how loud they are, as a
//!   `voice::Wave` drawn on it, which takes no layout, and a press on it mutes.
//! - **Shift** is for the next character, or as it is pressed twice, for all letters until it is pressed again:
//!   it says Caps then.
//! - **To take back** what was said last, or pasted, there is one as long as that is what was typed last.
//! - **The arrows** take the caret a character on, as a press in the field puts it only about where the user
//!   looks. They are at both sides of Space, or of the words where the keys to speak take that room.
//!
//! # How they are drawn
//!
//! They are a document that the shell writes itself (`Page::keys`), laid out and drawn by `panels`
//! as an app's is, in a viewport of their own (`scene::PAD`): each key is a button, and `does` says
//! what each does, in the order of the layout's targets. So a pixel is counted from the corner of
//! the panel, where the look and the view are, or of the room for the keys, where they are laid
//! out: `Pad::point` goes there, and `Pad::level` back. Their surface goes `MARGIN` beyond the room.

use std::{
    mem,
    ops::Range,
    slice,
    time::{Duration, Instant},
};

use panels::{Kept, Key, Layout, Rect, Role, Target, View};
use rustix::time::ClockId;
use s4_conduit::{
    s4_protocol::{CrossAlign, Document, MainAlign, Route, Viewport},
    s4_rui::{self, Node, view},
};
use speech::Language;

use crate::{
    clock,
    keymap::{Keymap, shifted},
    scene::{Aim, Counter, Level, PAD, Place, Stand, Went, go, pixels},
    views::Typed,
    voice::{self, MARKER_HALF, Voice, Wave},
    words,
};

/// The room for the keys, in pixels.
const SIZE: [f32; 2] = [PAD.pixel_width as f32, PAD.pixel_height as f32];
/// How wide a key is that types a character, one that has a name, Space without the keys to speak and
/// for the language or the arrows beside it, and a word, and how far they are apart, in `ch`; and how high a row is,
/// and how far they are apart, in lines. `scene::PAD` is as wide as the widest row, and as high as five of them.
const KEY: f64 = 5.0;
const NAMED: f64 = 7.75;
const SPACE: f64 = 29.75;
const WORD: f64 = 14.0;
/// How much room the words have, between the arrows: these are over the first letter's key and the last's.
const OVER: f64 = 8.0 * KEY + 7.0 * APART;
const APART: f64 = 0.5;
/// How far what is on a key is from its sides, in `ch`.
const PADDING: f64 = 0.5;
const ROW: f64 = 2.0;
const ROWS_APART: f64 = 0.25;
/// How many words there are to choose from.
const WORDS: usize = 3;
/// How far the surface goes beyond that room, as `panels` draws it, and how far it is from the
/// field, in pixels.
const MARGIN: f32 = 24.0;
const CLEAR: f32 = 14.0;
/// How far past the surface's edge the look is still the keys', not the view's: a key's width.
const AROUND: f32 = KEY as f32 * SIZE[0] / PAD.columns as f32;
/// Half of the surface.
const HALF: [f32; 2] = [SIZE[0] / 2.0 + MARGIN, SIZE[1] / 2.0 + MARGIN];
/// How much nearer than the key with the ring another is to be to take it, in pixels of the
/// look: a press shakes the head a little.
const HOLDS: f32 = 12.0;

/// How soon a second press comes after the first, of Shift for capitals until the next, and of a word to select it.
pub(crate) const TWICE: Duration = Duration::from_millis(600);

/// Which characters are shifted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Shift {
    #[default]
    None,
    /// The next, whatever it is.
    Next,
    /// All letters.
    Letters,
}

impl Shift {
    fn of(self, c: char) -> char {
        match self {
            Shift::None => c,
            Shift::Next => shifted(c),
            Shift::Letters => c.to_ascii_uppercase(),
        }
    }

    /// The same of a character of the rest of a word, which is never the next.
    fn of_rest(self, c: char) -> char {
        if self == Shift::Letters { self.of(c) } else { c }
    }
}

/// What pressing a key does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Does {
    Types(Key),
    /// Types the rest of a word, and a space.
    Completes(&'static str),
    /// Shifts the next character, or all letters, or none after all.
    Shift,
    /// Shows the digits and signs, or the letters again.
    Signs,
    /// Has what the user says heard, or mutes it.
    Speaks,
    /// Has it go by this language, now if it listens.
    Turns(Language),
}

/// Which keys there are.
#[derive(Clone, Default, PartialEq)]
struct Page {
    keymap: Keymap,
    signs: bool,
    /// Whether the digits are over the letters: where there are no words to choose from.
    digits: bool,
    shift: Shift,
    /// The language that the user speaks in, if there is a key for that, as when they could as the keys
    /// opened; and whether they can now, and do.
    language: Option<Language>,
    hears: bool,
    speaks: bool,
    /// Whether there is a text to take back at once.
    undoes: bool,
    /// The word typed so far, which those over the keys complete.
    typed: String,
    /// Whether something came over the field.
    covered: bool,
    /// How far in front of the panel what they are over is.
    on: f32,
}

pub struct Pad {
    page: Page,
    /// How loud the user was the last times, while they speak.
    wave: Option<Wave>,
    /// Whether a word that is completed is to have a space after it; and whether what was typed last is that space,
    /// and it is still there.
    spaces: bool,
    spaced: bool,
    /// When Shift was pressed last.
    shifts: Option<Instant>,
    /// The panel's size, and where the room for the keys rests on it, its middle.
    size: Viewport,
    middle: [f32; 2],
    /// Whether that is under the field, not above it.
    under: bool,
    /// When they opened.
    since: Duration,
    /// Where the user looked last.
    aim: Option<Aim>,
    /// What each key does, in the order of the targets.
    does: Vec<Does>,
    layout: Layout,
    kept: Kept,
    view: View,
    /// How far out each key was, last handed over.
    places: Vec<Place>,
}

impl Pad {
    /// The letters of `keymap`, with the `digits` over them or not, by the `field` in a view on a panel of this
    /// `size`; and if the user can speak there, in a `language`, the keys for that. No other key ever takes the place
    /// of those, or they that of another: a press on its way would do something else.
    pub fn new(keymap: Keymap, field: Rect, size: Viewport, language: Option<Language>, digits: bool) -> Pad {
        let page = Page { keymap, digits, language, hears: language.is_some(), ..Page::default() };
        let (does, layout) = page.keys();
        let mut kept = Kept::default();
        kept.leave_out_shades();
        let view = layout.draw(&mut kept);
        let ((middle, under), since) = (beside(field, size), clock(ClockId::Monotonic));
        let (wave, spaces, spaced, shifts, aim, places) = (None, true, false, None, None, Vec::new());
        Pad { page, wave, spaces, spaced, shifts, size, middle, under, since, aim, does, layout, kept, view, places }
    }

    /// Has them stand on a panel of this `size`, by the `field` typed in, if that shows, once it is another.
    pub fn fits(&mut self, size: Viewport, field: Option<Rect>) {
        if self.size != size {
            self.size = size;
            (self.middle, self.under) = beside(field.unwrap_or([self.middle; 2]), size);
        }
    }

    /// Keeps the keys in front of `view`, and off the `field` typed in, if that shows; and has
    /// them complete the word that what is `typed` before the caret ends in, if any, with a space after it but where
    /// more follows on the line. With `undoes`, a key takes back what was put in
    /// last at once. The one to speak shows the `wave` while the user does; without a `language` they can't
    /// now. Whether what is on them changed.
    pub fn keep_up(
        &mut self,
        view: &View,
        field: Option<Rect>,
        typed: Option<(&str, &str)>,
        undoes: bool,
        language: Option<Language>,
        wave: Option<Wave>,
    ) -> bool {
        if let Some(field) = field.filter(|&field| self.covers(field)) {
            (self.middle, self.under) = beside(field, self.size);
        }
        let on = view.levels().last().map_or(0.0, |level| level.height);
        let (typed, after) = typed.unwrap_or_default();
        self.spaces = after.is_empty() || after.starts_with('\n');
        // Some fields take no space, and the caret may be elsewhere by now.
        self.spaced &= typed.ends_with(' ');
        let typed = words::last(typed).into();
        let (covered, hears, speaks) = (field.is_none(), language.is_some(), wave.is_some());
        let language = self.page.language.map(|last| language.unwrap_or(last));
        let moved = mem::replace(&mut self.wave, wave) != wave;
        self.show(Page { covered, on, typed, undoes, language, hears, speaks, ..self.page.clone() }) || moved
    }

    /// Shows the keys of `page`, if those are others: whether they are.
    fn show(&mut self, page: Page) -> bool {
        let others = self.page != page;
        if others {
            self.page = page;
            (self.does, self.layout) = self.page.keys();
            self.view = self.layout.draw(&mut self.kept);
            self.look(self.aim);
        }
        others
    }

    /// Whether the surface ever covers any of `rect`, on the panel.
    pub fn covers(&self, [from, to]: Rect) -> bool {
        let reach = Counter::reach(HALF);
        (0..2).all(|i| {
            let far = HALF[i] + reach[i];
            from[i] < self.middle[i] + far && to[i] > self.middle[i] - far
        })
    }

    /// Whether the user looks at a key, or so near the keys that they may mean one: by how far
    /// the look went since it left them, as they go along with it to stay in sight.
    pub fn holds(&self, aim: Aim) -> bool {
        let edge = Counter::looked(HALF);
        let near = (0..2).all(|i| (aim.gaze[i] - self.middle[i]).abs() < edge[i] + AROUND);
        near || self.nearest(aim).is_some()
    }

    /// Where the user looks, in the room for the keys, wherever that is by then.
    fn point(&self, aim: Aim) -> [f32; 2] {
        let under = self.counter().under(aim);
        std::array::from_fn(|i| under[i] + SIZE[i] / 2.0)
    }

    fn counter(&self) -> Counter {
        // Beyond the edge away from the field, where something hears.
        let far = HALF[1] + CLEAR + MARKER_HALF[1];
        let marker = self.page.language.map(|_| if self.under { far } else { -far });
        Counter { middle: self.middle, half: HALF, marker }
    }

    /// Puts the ring on the key the user looks at, if any: whether it moved.
    pub fn look(&mut self, aim: Option<Aim>) -> bool {
        self.aim = aim;
        self.kept.focus_on(aim.and_then(|aim| self.nearest(aim)));
        self.draw()
    }

    /// Draws them again if what is kept of them changed: whether it did.
    fn draw(&mut self) -> bool {
        let changed = self.kept.changed();
        if changed {
            self.view = self.layout.draw(&mut self.kept);
        }
        changed
    }

    /// What the key does that a user with this `aim` looks at, if any.
    pub fn does_at(&self, aim: Aim) -> Option<Does> {
        let on = self.nearest(aim)?;
        let nth = self.view.targets().iter().position(|&(target, _)| target == on)?;
        self.does.get(nth).copied()
    }

    /// Presses the key the user looks `at` some time at, if any, which is down until it is let go: what that types.
    /// The one for the language sets that of `voice`, which the keys and a dictation learn as they keep up.
    pub fn press(&mut self, aim: Aim, at: Instant, voice: &Voice) -> Vec<Typed> {
        self.look(Some(aim));
        let Some(on) = self.kept.focus() else { return Vec::new() };
        let nth = self.view.targets().iter().position(|&(target, _)| target == on);
        let Some(&does) = nth.and_then(|nth| self.does.get(nth)) else { return Vec::new() };
        // It goes down as an app's button does; what that asks of an app is for none.
        self.layout.select(&self.view, &mut self.kept, Some(on));
        let mut typed = Vec::new();
        let types = |key| Typed::Key { key, repeat: false };
        match does {
            Does::Types(key) => {
                // No space is left before a full stop, or at the end.
                let ends =
                    matches!(key, Key::Char(c) if !c.is_alphanumeric()) || matches!(key, Key::Enter | Key::Escape);
                if mem::take(&mut self.spaced) && ends {
                    typed.push(types(Key::Backspace));
                }
                typed.push(types(key));
            }
            Does::Completes(rest) => {
                let rest = rest.chars().map(|c| self.page.shift.of_rest(c)).chain(self.spaces.then_some(' '));
                typed.extend(rest.map(Key::Char).map(types));
                self.spaced = self.spaces;
            }
            Does::Speaks => typed.extend(self.page.language.map(Typed::Speak)),
            Does::Turns(language) => voice.speak_in(language),
            Does::Shift | Does::Signs => {}
        }
        let shift = match (does, self.page.shift) {
            (Does::Shift, Shift::None) => {
                self.shifts = Some(at);
                Shift::Next
            }
            (Does::Shift, Shift::Next) if self.shifts.is_some_and(|last| at < last + TWICE) => Shift::Letters,
            (Does::Shift, _) => Shift::None,
            (Does::Types(Key::Backspace | Key::Left | Key::Right | Key::Char('0'..='9')), shift)
            | (_, shift @ Shift::Letters) => shift,
            _ => Shift::None,
        };
        let signs = self.page.signs != (does == Does::Signs);
        self.show(Page { shift, signs, ..self.page.clone() });
        self.draw();
        typed
    }

    /// Lets go of the key that was pressed: whether one was.
    pub fn release(&mut self) -> bool {
        self.kept.release();
        self.draw()
    }

    /// What they look like, on `panel`; those that are not as far out as they were go there from
    /// `now`.
    pub fn level(&mut self, panel: Stand, now: Duration) -> Level {
        let mut level = self.at_rest(panel);
        self.places = go(slice::from_mut(&mut level), slice::from_ref(&self.drawn()), &self.places, now);
        level
    }

    /// The same, with each key where it stands once it is there.
    pub fn at_rest(&self, panel: Stand) -> Level {
        let drawn = self.drawn();
        let rose = Went { from: -drawn.height, since: self.since };
        Level { rose, counter: Some(self.counter()), ..Level::new(panel, self.size, &drawn) }
    }

    /// The level they are drawn on, where it rests on the panel.
    fn drawn(&self) -> panels::Level {
        let on_panel = |at: [f32; 2]| std::array::from_fn(|i| at[i] + self.middle[i] - SIZE[i] / 2.0);
        let mut level = self.view.levels().first().cloned().unwrap_or_default();
        self.waves(&mut level);
        self.fades(&mut level);
        level.solid.iter_mut().chain(&mut level.ink).for_each(|quad| quad.rect = quad.rect.map(on_panel));
        level.rect = [[-MARGIN; 2], SIZE.map(|side| side + MARGIN)].map(on_panel);
        for raised in &mut level.raised {
            (raised.rect, raised.middle) = (raised.rect.map(on_panel), raised.middle.map(on_panel));
        }
        level
    }

    /// Draws the wave, if there is one, on its key in this `level`: as a part of that, which stands out and
    /// goes down with it. The keys are in the ink in the order they are raised in, and none has anything else
    /// that is told by its place there.
    fn waves(&self, level: &mut panels::Level) {
        let key = self.does.iter().position(|&does| does == Does::Speaks);
        let target = key.and_then(|nth| self.view.targets().get(nth)).map(|&(target, _)| target);
        let nth = level.raised.iter().position(|raised| target.is_some() && raised.target == target);
        let Some(((on, after), wave)) =
            nth.and_then(|nth| level.raised.get_mut(nth..)?.split_first_mut()).zip(self.wave)
        else {
            return;
        };
        let ([[left, top], [right, bottom]], at, had) = (on.rect, on.ink.end, level.ink.len());
        level.ink.splice(at..at, wave.ink([(left + right) / 2.0, (top + bottom) / 2.0]));
        let more = level.ink.len() - had;
        on.ink.end += more;
        for Range { start, end } in after.iter_mut().map(|raised| &mut raised.ink) {
            (*start, *end) = (*start + more, *end + more);
        }
    }

    /// Has the keys to speak look in this `level` as what is disabled does, while the user can't. They are
    /// still pressed, for the marker to say why.
    fn fades(&self, level: &mut panels::Level) {
        let keys = self.does.iter().zip(self.view.targets()).filter(|&(&does, _)| does == Does::Speaks);
        for &(target, _) in keys.filter(|_| !self.page.hears).map(|(_, key)| key) {
            let Some(key) = level.raised.iter().find(|raised| raised.target == Some(target)) else { continue };
            let solid = level.solid.get_mut(key.solid.clone()).into_iter().flatten();
            for quad in solid.chain(level.ink.get_mut(key.ink.clone()).into_iter().flatten()) {
                for (role, faded) in
                    [(Role::Muted, Role::Surface), (Role::Raised, Role::Surface), (Role::Text, Role::Faint)]
                {
                    quad.recolor(role.color(), faded.color());
                }
            }
        }
    }

    /// The key nearest to where the user looks, or the one with the ring if it is about as
    /// near; none where there is no key near.
    fn nearest(&self, aim: Aim) -> Option<Target> {
        let point = self.point(aim);
        let keys = self.view.targets().iter().filter_map(|&(target, shown)| {
            let [from, to] = shown?;
            let off = std::array::from_fn(|i| (from[i] - point[i]).max(point[i] - to[i]).max(0.0));
            let [across, down] = Counter::looked(off);
            let holds = if self.kept.focus() == Some(target) { HOLDS } else { 0.0 };
            Some((target, across.hypot(down)))
                .filter(|&(_, far)| far <= MARGIN)
                .map(|(target, far)| (target, far - holds))
        });
        keys.min_by(|(_, a), (_, b)| a.total_cmp(b)).map(|(target, _)| target)
    }
}

/// Where the middle of the keys rests by `field`: under it, or above it if there is no room, as
/// near its middle as the panel, of this `size`, has it, or in the middle of one narrower than they are.
/// That is so far that they never come over it, and that the look reaches all of them on the panel. And whether it is
/// under it.
fn beside([[left, top], [right, bottom]]: Rect, size: Viewport) -> ([f32; 2], bool) {
    let [width, height] = pixels(size);
    let inset = HALF[0].min(width / 2.0);
    let reach = Counter::reach(HALF)[1];
    let (off, highest) = (HALF[1] + reach, HALF[1] - reach);
    let lowest = height - highest;
    let under = bottom + off <= lowest;
    let y = if under { (bottom + CLEAR + off).min(lowest) } else { (top - CLEAR - off).max(highest) };
    ([((left + right) / 2.0).clamp(inset, width - inset), y], under)
}

/// Whether `word` shows whole on its key: a few of the longest don't.
fn fits(word: &str) -> bool {
    let em = SIZE[1] / PAD.rows as f32 / panels::LINE_HEIGHT;
    panels::measure(word) * em <= (WORD as f32 - 2.0 * PADDING as f32) * SIZE[0] / PAD.columns as f32
}

impl Page {
    /// What its keys do, and their layout.
    fn keys(&self) -> (Vec<Does>, Layout) {
        let &Page { keymap, signs, digits, shift, language, hears, speaks, undoes, ref typed, covered, on } = self;
        let mut does = Vec::new();
        let mut key = |label: &str, what, wide| {
            does.push(what);
            let shifts = what == Does::Shift && shift != Shift::None;
            view::button(label, ()).selected(shifts).padding_x(PADDING).build().width_units(wide)
        };
        let row = || view::row().gap(APART).align(CrossAlign::Center);
        // Whether the arrows are there, as the keys to speak are beside Space.
        let by_words = language.is_some();
        let mut over = row();
        if covered {
            over = over.text("Something came over the field. Done shows it.");
        } else if digits && !signs {
            for c in "1234567890".chars() {
                over = over.child(key(c.encode_utf8(&mut [0; 4]), Does::Types(Key::Char(c)), KEY));
            }
        } else {
            let mut choice = row().justify(MainAlign::Center);
            if by_words {
                over = over.child(key("‹", Does::Types(Key::Left), KEY));
            }
            if undoes {
                choice = choice.child(key("Undo", Does::Types(Key::Undo), NAMED));
            }
            let word = |rest: &'static str| {
                let word: String = typed.chars().chain(rest.chars().map(|c| shift.of_rest(c))).collect();
                (rest, word)
            };
            let words = words::rests(typed).map(word).filter(|(_, word)| fits(word));
            for (rest, word) in words.take(WORDS - usize::from(undoes)) {
                choice = choice.child(key(&word, Does::Completes(rest), WORD));
            }
            over = over.child(choice.build().width_units(OVER));
            if by_words {
                over = over.child(key("›", Does::Types(Key::Right), KEY));
            }
        }
        let mut rows = view::column().gap(ROWS_APART).align(CrossAlign::Center).child(over.build().height_units(ROW));
        for (n, characters) in keymap.page(signs).into_iter().enumerate() {
            let mut keys = row();
            if n == 2 {
                let label = if shift == Shift::Letters { "Caps" } else { "Shift" };
                keys = keys.child(key(label, Does::Shift, NAMED));
            }
            for c in characters.chars().map(|c| shift.of(c)) {
                keys = keys.child(key(c.encode_utf8(&mut [0; 4]), Does::Types(Key::Char(c)), KEY));
            }
            if n == 2 {
                keys = keys.child(key("Delete", Does::Types(Key::Backspace), NAMED));
            }
            rows = rows.child(keys);
        }
        let mut last = row().child(key(if signs { "abc" } else { "123" }, Does::Signs, NAMED));
        let mut space = SPACE;
        if let Some(language) = language {
            let (speak, other) = match language {
                Language::SPANISH => ("Hablar", Language::ENGLISH),
                _ => ("Speak", Language::SPANISH),
            };
            // The wave is there while they do.
            last = last.child(key(if speaks { "" } else { speak }, Does::Speaks, NAMED));
            last = last.child(key(&voice::tag(language), if hears { Does::Turns(other) } else { Does::Speaks }, KEY));
            space -= NAMED + KEY + 2.0 * APART;
        } else {
            last = last.child(key("‹", Does::Types(Key::Left), KEY));
            space -= 2.0 * (KEY + APART);
        }
        last = last.child(key("Space", Does::Types(Key::Char(' ')), space));
        if !by_words {
            last = last.child(key("›", Does::Types(Key::Right), KEY));
        }
        last = last
            .child(key("Enter", Does::Types(Key::Enter), NAMED))
            .child(key("Done", Does::Types(Key::Escape), NAMED));
        let root: Node<()> = rows.child(last).into();
        let root = Box::new(s4_rui::View::new(root).into_protocol());
        let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        (does, Layout::new(&document, PAD).over(on))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::scene::{SIDE, VIEWPORT};

    /// Where the user looks to have `point`, of the room for the keys, under the reticle.
    fn towards(pad: &Pad, point: [f32; 2]) -> Aim {
        let mut aim = Aim::from(pad.middle);
        for _ in 0..40 {
            let is = pad.point(aim);
            let to_go = Counter::looked(std::array::from_fn(|i| point[i] - is[i]));
            aim = Aim::from(std::array::from_fn(|i| aim.gaze[i] + to_go[i]));
        }
        aim
    }

    /// What is left of each word over the keys of `pad`.
    fn rests(pad: &Pad) -> Vec<&'static str> {
        let rest = |does: &Does| if let Does::Completes(rest) = does { Some(*rest) } else { None };
        pad.does.iter().filter_map(rest).collect()
    }

    /// The middle of the key `label` of `pad`, in the room for the keys.
    fn middle(pad: &Pad, label: &str) -> [f32; 2] {
        let does = match label {
            "Shift" | "Caps" => Does::Shift,
            "123" | "abc" => Does::Signs,
            "Delete" => Does::Types(Key::Backspace),
            "Enter" => Does::Types(Key::Enter),
            "Done" => Does::Types(Key::Escape),
            "Space" => Does::Types(Key::Char(' ')),
            "Speak" | "Hablar" => Does::Speaks,
            "EN" => Does::Turns(Language::SPANISH),
            "ES" => Does::Turns(Language::ENGLISH),
            "Undo" => Does::Types(Key::Undo),
            "‹" => Does::Types(Key::Left),
            "›" => Does::Types(Key::Right),
            _ if label.chars().count() > 1 => {
                let rests = rests(pad);
                let rest = rests.iter().find(|rest| [&pad.page.typed, **rest].concat().eq_ignore_ascii_case(label));
                Does::Completes(rest.unwrap_or_else(|| panic!("no {label} of {rests:?}")))
            }
            _ => Does::Types(Key::Char(label.chars().next().unwrap())),
        };
        let key = pad.does.iter().position(|&key| key == does).unwrap_or_else(|| panic!("no {label}"));
        let [from, to] = pad.view.targets()[key].1.unwrap();
        std::array::from_fn(|i| (from[i] + to[i]) / 2.0)
    }

    /// Where a head looks at the middle of the key `label` of `pad`.
    pub(crate) fn at(pad: &Pad, label: &str) -> Aim {
        towards(pad, middle(pad, label))
    }

    /// Whether `pad` stands by the `field` on a panel of this `size`.
    pub(crate) fn is_by(pad: &Pad, field: Rect, size: Viewport) -> bool {
        (pad.size, pad.middle) == (size, beside(field, size).0)
    }

    /// Whether `pad` shows `text`, on a key or over them.
    pub(crate) fn shows(pad: &Pad, text: &str) -> bool {
        let text: Vec<_> = panels::quads(text, 1.0, [0.0; 2], Role::Text.color()).map(|quad| quad.uv).collect();
        let ink: Vec<_> = pad.view.levels()[0].ink.iter().map(|quad| quad.uv).collect();
        ink.windows(text.len()).any(|ink| ink == text)
    }

    /// The keys that a press on `pad` types.
    fn keys(pad: &mut Pad, aim: Aim) -> Vec<Key> {
        keys_at(pad, aim, Instant::now())
    }

    /// The same for a press `at` this time.
    fn keys_at(pad: &mut Pad, aim: Aim, at: Instant) -> Vec<Key> {
        let key = |typed| if let Typed::Key { key, .. } = typed { key } else { panic!("it speaks") };
        pad.press(aim, at, &Voice::default()).into_iter().map(key).collect()
    }

    /// Has `pad` keep up with a `field` where this is `typed`.
    fn keep_up(pad: &mut Pad, field: Option<Rect>, typed: Option<&str>) {
        pad.keep_up(&View::default(), field, typed.map(|typed| (typed, "")), false, None, None);
    }

    /// A field a line high, its top at `top`.
    fn field(top: f32) -> Rect {
        [[40.0, top], [500.0, top + 62.0]]
    }

    fn pad(top: f32) -> Pad {
        Pad::new(Keymap::default(), field(top), VIEWPORT, Some(Language::ENGLISH), false)
    }

    /// On either page, of either layout, every key shows whole, none smaller than a button is
    /// high; and between them they type each character ASCII prints.
    #[test]
    fn every_character_has_a_key() {
        for keymap in [Keymap::default(), Keymap::default().other()] {
            let mut typed = Vec::new();
            for (signs, shift) in
                [(false, Shift::None), (false, Shift::Next), (true, Shift::None), (true, Shift::Next)]
            {
                // With the key to speak, in either language, on the shifted pages only, so that both ways
                // are tried.
                let language = if signs { Language::ENGLISH } else { Language::SPANISH };
                let language = (shift == Shift::Next).then_some(language);
                let page = Page { keymap, signs, shift, language, ..Page::default() };
                let (does, layout) = page.keys();
                let view = layout.draw(&mut Kept::default());
                assert_eq!((view.cut(), view.levels().len(), view.targets().len()), (false, 1, does.len()));
                for &(_, shown) in view.targets() {
                    let [[left, top], [right, bottom]] = shown.unwrap();
                    assert!(right - left >= 61.0 && bottom - top >= 61.0, "{shown:?}");
                    assert!(left >= -0.5 && top >= -0.5 && right <= SIZE[0] + 0.5 && bottom <= SIZE[1] + 0.5);
                }
                typed.extend(does.iter().filter_map(|does| match does {
                    Does::Types(Key::Char(c)) => Some(*c),
                    _ => None,
                }));
            }
            assert!((' '..='~').all(|c| typed.contains(&c)), "{typed:?}");
        }
    }

    #[test]
    fn the_keys_stand_out_with_no_shade() {
        let keys = pad(9.0).drawn().raised;
        assert!(keys.len() > 30 && keys.iter().all(|key| key.height > 0.0 && key.shade == 0), "{keys:?}");
    }

    /// The wave goes up and down with its key, and nothing else does. No press of the key moves the others,
    /// and there is room for all they draw.
    #[test]
    fn the_wave_is_on_its_key() {
        let mut pad = pad(100.0);
        let mut heard = |wave| {
            // With as many keys as there are.
            pad.keep_up(&View::default(), Some(field(100.0)), Some(("g", "")), true, Some(Language::ENGLISH), wave);
            (pad.drawn(), pad.view.targets().to_vec())
        };
        let wave = |level| Some(voice::tests::wave(level));
        let ((none, keys), (loud, still)) = (heard(None), heard(wave(255)));
        assert_eq!(keys, still);
        let inks = |level: &panels::Level| -> Vec<_> {
            level.raised.iter().map(|key| (key.target, key.rect, level.ink[key.ink.clone()].to_vec())).collect()
        };
        let (none, loud) = (inks(&none), inks(&loud));
        let other: Vec<_> = none.iter().zip(&loud).filter(|(none, loud)| none != loud).collect();
        let [(&(on, rect, _), (.., bars))] = other[..] else { panic!("{} keys", other.len()) };
        assert_eq!(on, Some(keys[pad.does.iter().position(|&does| does == Does::Speaks).unwrap()].0));
        let [[left, top], [right, bottom]] = rect;
        let accent = bars.iter().filter(|quad| quad.color == Role::Accent.color());
        let inside = |[x, y]: [f32; 2]| left + 8.0 < x && x < right - 8.0 && top + 8.0 < y && y < bottom - 8.0;
        assert!(accent.clone().count() > 0 && accent.into_iter().all(|quad| quad.rect.map(inside) == [true; 2]));
        let most = panels::max_quads(PAD);
        assert!(pad.drawn().ink.len() + pad.drawn().solid.len() < most);
    }

    /// While the user can't speak, the keys for that look like none to press, and the others as ever.
    #[test]
    fn the_keys_to_speak_fade() {
        let mut pad = pad(100.0);
        let mut drawn = |language| {
            pad.keep_up(&View::default(), Some(field(100.0)), None, false, language, None);
            let level = pad.drawn();
            let quads = |key: &panels::Raised| [&level.solid[key.solid.clone()], &level.ink[key.ink.clone()]].concat();
            level.raised.iter().map(|key| (key.rect, quads(key))).collect::<Vec<_>>()
        };
        let (can, cannot) = (drawn(Some(Language::ENGLISH)), drawn(None));
        let faded: Vec<_> = can.iter().zip(&cannot).filter(|(can, cannot)| can != cannot).collect();
        assert_eq!(faded.len(), 2);
        for ((at, _), (still, quads)) in faded {
            assert_eq!(at, still);
            assert!(![Role::Text, Role::Raised].iter().any(|role| quads.iter().any(|quad| quad.color == role.color())));
        }
    }

    /// Hardly any word is too long for its key.
    #[test]
    fn nearly_all_words_fit() {
        let begun = |c: char| words::rests(&c.to_string()).map(|rest| format!("{c}{rest}")).collect::<Vec<_>>();
        let all: Vec<_> = ('a'..='z').flat_map(begun).collect();
        let long: Vec<_> = all.iter().filter(|word| !fits(word)).collect();
        assert!(1000 * long.len() < 2 * all.len(), "{} of {}: {long:?}", long.len(), all.len());
    }

    /// The keys stay where they are, whatever is over them: no words, the longest there are, with a key
    /// to undo or not, or that something is over the field.
    #[test]
    fn words_show_whole_over_the_keys() {
        let last = |page: &Page| {
            let (does, layout) = page.keys();
            let view = layout.draw(&mut Kept::default());
            assert!(!view.cut(), "{}", page.typed);
            (does.len(), view.targets().last().unwrap().1)
        };
        let none = last(&Page::default());
        assert_eq!(last(&Page { covered: true, ..Page::default() }), none);
        let begun = |c: char| words::rests(&c.to_string()).map(|rest| format!("{c}{rest}")).collect::<Vec<_>>();
        let mut longest: Vec<_> = ('a'..='z').flat_map(begun).collect();
        longest.sort_by_key(|word| std::cmp::Reverse(word.len()));
        for word in &longest[..30] {
            for typed in (1..word.len()).map(|end| word[..end].to_owned()) {
                for undoes in [false, true] {
                    let (keys, at) = last(&Page { typed: typed.clone(), undoes, ..Page::default() });
                    let shows = keys - none.0;
                    assert!(at == none.1 && shows <= WORDS && (shows > 0 || !fits(word)), "{word}");
                }
            }
        }
    }

    /// What was pressed is what is down on the page that brings, where it was: with words over the
    /// keys, with capitals, or with the signs. A word that is pressed goes with the others.
    #[test]
    fn a_key_is_down_on_the_page_it_brings() {
        for (label, typed, down) in [
            ("t", "t", Some(Does::Types(Key::Char('t')))),
            ("Shift", "", Some(Does::Shift)),
            ("123", "", Some(Does::Signs)),
            ("the", "the ", None),
        ] {
            let mut pad = pad(100.0);
            if label == "the" {
                keep_up(&mut pad, Some(field(100.0)), Some("t"));
            }
            let (page, was) = (pad.page.clone(), at(&pad, label));
            pad.press(was, Instant::now(), &Voice::default());
            keep_up(&mut pad, Some(field(100.0)), Some(typed));
            assert!(pad.page != page);
            let is_down: Vec<_> = pad.view.levels()[0].raised.iter().filter(|key| key.is_down()).collect();
            let does = |key: &&panels::Raised| {
                let nth = pad.view.targets().iter().position(|&(target, _)| Some(target) == key.target);
                pad.does[nth.unwrap()]
            };
            assert_eq!(is_down.iter().map(does).collect::<Vec<_>>(), Vec::from_iter(down), "{label}");
            assert!(down.is_none() || pad.nearest(was) == is_down[0].target, "{label}");
        }
    }

    /// The space after a word goes again at the end, if it is still there, right before the caret.
    #[test]
    fn a_space_that_has_gone_takes_no_letter_with_it() {
        for (then, gives) in [
            (Some("greenhouse "), &[Key::Backspace, Key::Escape][..]),
            (Some("greenhouse"), &[Key::Escape]),
            (Some("green"), &[Key::Escape]),
            (None, &[Key::Escape]),
        ] {
            let mut pad = pad(100.0);
            keep_up(&mut pad, Some(field(100.0)), Some("greenhous"));
            let word = at(&pad, "greenhouse");
            assert_eq!(keys(&mut pad, word), [Key::Char('e'), Key::Char(' ')]);
            keep_up(&mut pad, Some(field(100.0)), then);
            let done = at(&pad, "Done");
            assert_eq!(keys(&mut pad, done), gives, "{then:?}");
        }
    }

    /// A word has a space after it at the end of a line, and none before more on that.
    #[test]
    fn a_word_has_a_space_after_it_at_the_end_of_a_line() {
        for (after, gives) in [("\nhens", &['e', ' '][..]), (" hens", &['e'])] {
            let mut pad = pad(100.0);
            pad.keep_up(&View::default(), Some(field(100.0)), Some(("greenhous", after)), false, None, None);
            let word = at(&pad, "greenhouse");
            assert_eq!(keys(&mut pad, word), gives.iter().copied().map(Key::Char).collect::<Vec<_>>());
        }
    }

    /// Wherever the field is, the keys leave it in sight however the head turns, under it if they
    /// can; the look reaches them all on the panel; and they stay, unless the field comes under
    /// them.
    #[test]
    fn the_keys_stand_by_the_field() {
        for size in [VIEWPORT, SIDE] {
            let sides = pixels(size);
            for top in (0..=(sides[1] - 62.0) as usize).map(|top| top as f32) {
                let pad = Pad::new(Keymap::default(), field(top), size, None, false);
                assert!(!pad.covers(field(top)), "{top}");
                for point in [[0.0; 2], SIZE] {
                    let gaze = towards(&pad, point).gaze;
                    assert!((0..2).all(|i| (0.0..sides[i]).contains(&gaze[i])), "{top}: {gaze:?}");
                }
            }
        }
        let mut pad = pad(100.0);
        assert!(pad.middle[1] > 162.0);
        for (now, stays) in [(Some(field(120.0)), false), (None, true), (Some(field(0.0)), true)] {
            let was = pad.middle;
            keep_up(&mut pad, now, None);
            assert_eq!((pad.middle == was, pad.page.covered), (stays, now.is_none()));
        }
    }

    /// While something is over the field they say so, and what shows it, in a line that fits.
    #[test]
    fn what_came_over_the_field_is_told() {
        let mut pad = pad(100.0);
        for shown in [Some(field(100.0)), None, Some(field(100.0))] {
            keep_up(&mut pad, shown, None);
            let told = shows(&pad, "Something came over the field. Done shows it.");
            assert_eq!((told, pad.view.cut()), (shown.is_none(), false));
        }
    }

    /// They are in front of what they are over, and of them the key looked at, but nothing nearer
    /// than is pleasant.
    #[test]
    fn the_keys_are_in_front_but_not_too_near() {
        for (on, is) in [(0.0, 2.7), (5.4, 8.1), (8.4, 9.5), (9.5, 9.5)] {
            let mut pad = pad(100.0);
            pad.show(Page { on, ..Page::default() });
            pad.look(Some(at(&pad, "g")));
            let surfaces = pad.at_rest(0.into()).surfaces;
            let heights: Vec<_> = surfaces.iter().map(|&(_, height)| height).collect();
            let most = heights.iter().copied().fold(0.0, f32::max);
            assert!((heights[0] - is).abs() < 1e-4 && most <= 9.5, "{on}: {heights:?}");
            assert!(on > 5.4 || most > heights[0] + 1.0, "{on}: {heights:?}");
        }
    }

    /// Shift for the next character stays for it over a digit, an arrow and Delete, and changes no word that is
    /// offered.
    #[test]
    fn shift_waits_for_the_next_character() {
        let mut secret = Pad::new(Keymap::default(), field(100.0), VIEWPORT, None, true);
        let typed = ["Shift", "7", "T", "t"].map(|label| {
            let aim = at(&secret, label);
            keys(&mut secret, aim)
        });
        assert_eq!(typed.concat(), ['7', 'T', 't'].map(Key::Char));
        let mut pad = pad(100.0);
        let tap = |pad: &mut Pad, label: &str| {
            let aim = self::at(pad, label);
            keys(pad, aim)
        };
        tap(&mut pad, "Shift");
        for (label, key) in [("‹", Key::Left), ("›", Key::Right), ("Delete", Key::Backspace)] {
            assert_eq!(tap(&mut pad, label), [key]);
        }
        assert_eq!(tap(&mut pad, "T"), [Key::Char('T')]);
        keep_up(&mut pad, Some(field(100.0)), Some("T"));
        tap(&mut pad, "Shift");
        assert!(shows(&pad, "The"));
        assert_eq!(tap(&mut pad, "The"), ['h', 'e', ' '].map(Key::Char));
    }

    /// No other key is elsewhere for the digits over a password's letters, on either page.
    #[test]
    fn digits_over_the_letters_move_no_key() {
        for (signs, first, other) in [(false, "q", "123"), (true, "1", "abc")] {
            let labels = [first, other, "Shift", "Delete", "Space", "Done"];
            let [with, without] = [true, false].map(|digits| {
                let mut pad = Pad::new(Keymap::default(), field(100.0), VIEWPORT, None, digits);
                if signs {
                    pad.press(at(&pad, "123"), Instant::now(), &Voice::default());
                }
                (labels.map(|label| middle(&pad, label)), pad.does.len())
            });
            assert_eq!((with.0, with.1), (without.0, without.1 + if signs { 0 } else { 10 }));
        }
    }

    /// Two presses of Shift, one soon after the other, are for capitals until the next: of letters, of the words
    /// offered and of no sign. Two that are further apart take it back.
    #[test]
    fn shift_twice_is_for_all_letters() {
        let mut pad = pad(100.0);
        let start = Instant::now();
        let tap = |pad: &mut Pad, label: &str, at: u64| {
            let aim = self::at(pad, label);
            keys_at(pad, aim, start + Duration::from_millis(at))
        };
        tap(&mut pad, "Shift", 0);
        tap(&mut pad, "Shift", 700);
        assert_eq!(tap(&mut pad, "q", 1000), [Key::Char('q')]);
        tap(&mut pad, "Shift", 2000);
        tap(&mut pad, "Shift", 2500);
        assert_eq!(tap(&mut pad, "T", 3000), [Key::Char('T')]);
        keep_up(&mut pad, Some(field(100.0)), Some("TH"));
        assert_eq!(tap(&mut pad, "THE", 4000), ['E', ' '].map(Key::Char));
        keep_up(&mut pad, Some(field(100.0)), Some(""));
        assert_eq!(tap(&mut pad, "Delete", 5000), [Key::Backspace]);
        tap(&mut pad, "123", 6000);
        assert_eq!(tap(&mut pad, "1", 7000), [Key::Char('1')]);
        tap(&mut pad, "abc", 8000);
        assert_eq!(tap(&mut pad, "Q", 9000), [Key::Char('Q')]);
        tap(&mut pad, "Caps", 10_000);
        assert_eq!(tap(&mut pad, "q", 10_100), [Key::Char('q')]);
    }

    /// A press that misses the outer keys, on any side, is still theirs up to a key's width beyond
    /// their surface, but presses none, and changes nothing.
    #[test]
    fn a_near_miss_presses_nothing() {
        let mut pad = pad(100.0);
        pad.press(at(&pad, "Shift"), Instant::now(), &Voice::default());
        for (i, out) in [(0, -1.0), (0, 1.0), (1, -1.0), (1, 1.0)] {
            for (far, holds) in [(30.0, true), (77.0, true), (79.0, false)] {
                let mut point = pad.middle;
                point[i] += out * (Counter::looked(HALF)[i] + far);
                let aim = point.into();
                assert_eq!((pad.holds(aim), keys(&mut pad, aim)), (holds, vec![]), "{point:?}");
                assert_eq!(pad.page.shift, Shift::Next);
            }
        }
    }

    /// Wherever the user looks from the field over them to the last row, all the keys are in the
    /// 1920 by 1080 pixels that an eye sees.
    #[test]
    fn all_the_keys_are_in_sight() {
        let pad = Pad::new(Keymap::default(), [[64.0, 100.0], [1228.0, 162.0]], VIEWPORT, None, false);
        for x in (64..1228).step_by(20) {
            for y in (131..520).step_by(10) {
                let point = pad.point([x as f32, y as f32].into());
                let sees = |i: usize, half: f32| point[i] <= half && SIZE[i] - point[i] <= half;
                assert!(sees(0, 960.0) && sees(1, 540.0), "{x} {y} {point:?}");
            }
        }
    }

    /// A look that puts the ring on a key is the keys', past the band's end too, where the head
    /// without its tremble is to a side of it: a press there is never the view's.
    #[test]
    fn a_look_with_the_ring_is_the_keys() {
        let mut pad = pad(100.0);
        let ([x, y], end) = (pad.middle, Counter::looked(HALF)[0] + AROUND);
        let mut past = 0;
        for lag in [[16.0, 0.0], [-16.0, 0.0], [20.0, 0.0], [14.0, -14.0], [0.0, 45.0]] {
            for across in (-20..20).flat_map(|off| [-end, end].map(|end| end + 2.0 * off as f32)) {
                for down in (-200..200).step_by(6).map(|down| down as f32) {
                    let gaze = [x + across, y + down];
                    let aim = Aim { gaze, steady: [gaze[0] + lag[0], gaze[1] + lag[1]] };
                    pad.look(Some(aim));
                    let ringed = pad.kept.focus().is_some();
                    assert!(pad.holds(aim) || !ringed, "{aim:?}");
                    past += usize::from(ringed && across.abs() > end);
                }
            }
        }
        assert!(past > 0);
    }

    /// Each key types what is written on it.
    #[test]
    fn a_key_types_its_label() {
        let mut pad = pad(100.0);
        for signs in [false, true] {
            pad.show(Page { signs, ..pad.page.clone() });
            let characters = if signs { "1234567890-=[];'`\\,./" } else { "abcdefghijklmnopqrstuvwxyz" };
            for c in characters.chars() {
                let [glyph] = panels::quads(c.encode_utf8(&mut [0; 4]), 1.0, [0.0; 2], Role::Text.color())
                    .map(|quad| quad.uv)
                    .collect::<Vec<_>>()[..]
                else {
                    panic!("{c} is not one glyph")
                };
                let ink = pad.view.levels()[0].ink.iter().find(|quad| quad.uv == glyph).unwrap();
                let middle = std::array::from_fn(|i| (ink.rect[0][i] + ink.rect[1][i]) / 2.0);
                let aim = towards(&pad, middle);
                assert_eq!(keys(&mut pad, aim), [Key::Char(c)]);
            }
        }
    }

    /// Between two keys the nearest has the ring, and keeps it a little into the next; where no
    /// key is near, none has.
    #[test]
    fn the_nearest_key_is_looked_at() {
        let mut pad = pad(100.0);
        let [_, top] = middle(&pad, "q");
        for y in (top as usize..SIZE[1] as usize + 20).step_by(7) {
            for x in (100..SIZE[0] as usize - 100).step_by(7) {
                pad.look(Some(towards(&pad, [x as f32, y as f32])));
                assert!(pad.kept.focus().is_some(), "{x} {y}");
            }
        }
        let (f, g) = (middle(&pad, "f"), middle(&pad, "g"));
        let mut on = |part: f32| {
            pad.look(Some(towards(&pad, [f[0] + part * (g[0] - f[0]), f[1]])));
            pad.kept.focus()
        };
        let (on_f, late, on_g, back) = (on(0.0), on(0.55), on(0.8), on(0.45));
        assert!(on_f == late && on_f != on_g && on_g == back);
        pad.look(Some(towards(&pad, [SIZE[0] / 2.0, 20.0])));
        assert!(pad.kept.focus().is_none(), "no words are there");
    }

    /// The panel's pixels to a degree of the head's turn.
    const DEGREE: f32 = 47.0;

    /// Types `text` on `pad` as few presses as it takes, by `words` too if so, and ends it: what
    /// was typed, the presses, and how far the head turns between them, in degrees, if the keys
    /// stood still, and as they come to meet it.
    fn types(text: &str, words: bool) -> (String, usize, [f32; 2]) {
        let mut pad = pad(100.0);
        let (mut typed, mut presses, mut turned, mut last) = (String::new(), 0, [0.0; 2], None);
        loop {
            keep_up(&mut pad, Some(field(100.0)), words.then_some(&typed));
            // What is left, but for a space there is already.
            let left = text.strip_prefix(typed.trim_end()).unwrap();
            let left = if typed.ends_with(' ') { left.strip_prefix(' ').unwrap_or(left) } else { left };
            let ends =
                |rest: &str| left.strip_prefix(rest).is_some_and(|after| !after.starts_with(char::is_alphanumeric));
            let saves = |rest: &str| rest.len() > 1 || left[rest.len()..].starts_with(' ');
            let word = rests(&pad).into_iter().find(|rest| ends(rest) && saves(rest));
            let word = word.map(|rest| [&pad.page.typed, rest].concat());
            let label = match (word, left.chars().next()) {
                (Some(word), _) => word,
                (None, None) => "Done".into(),
                (None, Some(' ')) => "Space".into(),
                (None, Some(c)) if pad.does.contains(&Does::Types(Key::Char(c))) => c.into(),
                (None, Some(c)) if c.is_uppercase() => "Shift".into(),
                _ => if pad.page.signs { "abc" } else { "123" }.into(),
            };
            let (point, aim) = (middle(&pad, &label), at(&pad, &label));
            if let Some((was, from)) = last.replace((point, aim.gaze)) {
                let far = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) / DEGREE;
                turned = [turned[0] + far(was, point), turned[1] + far(from, aim.gaze)];
            }
            // No character takes more than the signs, itself, and the letters again.
            presses += 1;
            assert!(presses <= 3 * text.len() + 1, "{text}: {typed}");
            for key in keys(&mut pad, aim) {
                match key {
                    Key::Char(c) => typed.push(c),
                    Key::Backspace => _ = typed.pop(),
                    _ => return (typed, presses, turned),
                }
            }
        }
    }

    /// What is typed is the same with words, for no more presses and no more turning, and of a
    /// sentence for a quarter fewer; and the head turns less than if the keys stood still.
    #[test]
    fn words_save_presses_and_turns() {
        for text in [
            "Robin",
            "Rosalind",
            "greenhouse",
            "The seeds are in the jar by the window.",
            "please bring the tomatoes tomorrow morning",
        ] {
            let ((plain, presses, turned), (typed, fewer, less)) = (types(text, false), types(text, true));
            assert_eq!((&plain[..], &typed[..]), (text, text));
            assert!(fewer <= presses && less[1] <= turned[1], "{text}: {presses} {turned:?}, {fewer} {less:?}");
            assert!(!text.contains(' ') || 4 * fewer <= 3 * presses, "{text}: {fewer} of {presses}");
            assert!(turned[1] <= turned[0] && less[1] <= less[0], "{text}: {turned:?} {less:?}");
        }
    }
}
