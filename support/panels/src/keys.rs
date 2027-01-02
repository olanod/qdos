//! What a key does in a view:
//! - **Tab and Shift+Tab** move the focus to the next or previous stop, in the order of
//!   the tree, round from the last to the first. A stop is a group of targets, as a
//!   list's rows or a tree's buttons, or one alone, as a button; it is entered at its
//!   selected target, or else its first.
//! - **The arrows** walk the targets of the focus's group, ↓ and → to the next, ↑ and ←
//!   to the previous, stopping at the ends, where Home and End go. From a target that was
//!   scrolled away, or from a scroll's pill, they go to the first that shows of the group, or
//!   in the scroll, or to the last.
//! - **PageUp and PageDown** scroll the innermost scroll around the focus that has a pill
//!   there, or with none around it, the first in the view that has. The focus stays. So do
//!   ↑, ↓, Home and End, a step or to the end, where they leave the focus as it was: with
//!   none, on what is alone, and at the end of a group; and Home and End in a list that goes
//!   on past the rows that are here. All these are for scrolls down: ← and → do as ↑ and ↓, but
//!   in scrolls across.
//! - **Enter or Space** presses the focused target, if it shows; a scroll's pill, for a page.
//! - **↑ and ↓** on a slider's − or + neither walk nor scroll, but take its value up and down.
//! - **Enter or Space on the grip of a splitter's line** takes the line in hand. Then the arrows move it, → and
//!   ↓ to give the first side more, the next Enter or Space sets it, and Escape puts it back; so does Tab,
//!   which goes on. All other keys do nothing meanwhile ([`hand`](crate::hand)).
//! - **A field** with the focus takes what types first: characters, Space, Backspace, Delete,
//!   ← and →, Home and End ([`typing`](crate::typing)). Enter submits it, if it shows, and
//!   Escape leaves what was typed as it is. Until when they are typed there: `Typing::on`. ↑,
//!   ↓, PageUp and PageDown scroll and leave the user typing, and the next key typed shows the
//!   field again. In one of several lines Enter begins a line, and while the user types there
//!   ↑ and ↓ go from line to line, and Home and End to the ends of one. In one for a number they
//!   take it up and down.
//! - **Words heard so far** in a field, while the user speaks there, are kept as if typed by any
//!   key, before it does what it does; only Escape takes them away, and does no more then.
//! - **In a select that can be searched**, while it is open, a character goes to its field, wherever
//!   in it the focus is, and Enter there goes to the rows that are left.
//! - **A desktop's Ctrl+A** selects all of the text in such a field: the next that is typed takes
//!   its place. Ctrl+C and Ctrl+X copy it, but not a password, and Ctrl+V puts a text at the
//!   caret, as one that is typed at once. Ctrl+Z takes back the last text that came at once,
//!   pasted or said, as long as the field has what it made of it.
//! - **Escape** ends typing, or else closes what is open, or else asks the app to take away
//!   the dialog, the drawer or the popover that the focus is in, or if it is in none, the last
//!   there is; or else presses what goes back in the app: the front one that shows and can be pressed.
//!
//! A press on a menu or a select opens it, and the focus goes in it, to its selected target,
//! or else its first. While it is open, a press on what is in it does what that does and
//! closes it; one anywhere else only closes it, whatever is there; and the gaze that rests
//! elsewhere leaves the focus in it. Escape closes it too, and so do a key that moves the
//! focus out of it, and a dialog that comes over it; but not before the user is done typing in it.
//!
//! Under what is over all else, as a dialog, no key does anything ([`over`](crate::over)), but
//! for those typed in a field that it came over: they go on there until the user is done, by
//! Escape, Tab, or Enter where it begins no line, none of which does more there. Nothing has the
//! focus then, until the gaze or Tab puts it in what came over: so the next key, as a second
//! Enter or a Space, does not press there what they had not seen.
//!
//! S4's own client has a navigator with more: there all in a composite is one stop, and
//! the user enters it and leaves it again. Here is no entering, so a group in another is a
//! stop of its own, for Tab to reach what is in it.
//!
//! The gaze moves the focus too ([`View::target`], [`Kept::rest_on`]). So do a mouse and a finger, but
//! it has no ring where they put it, until Tab, an arrow or the like moves it on ([`Kept::points`]).
//!
//! Only the gaze puts it on a pill. But when the app sends other items and the focused one goes, the focus goes
//! to a pill of its scroll, if it has one, for the keys to go on from there. When it switches off what
//! has the focus, or takes that away, nothing has it: Enter and Space do nothing then, and Tab and the
//! arrows go on from that place: Tab to what is there again, or else next, and Shift+Tab to what is
//! before. The focus never comes back by itself, as another may be there by then.

use std::{collections::BTreeSet, mem};

use s4_protocol::{Identifier, NodeId, UiEvent};

use crate::{
    Kept, Layout, Part, Target, View, Way,
    kept::Given,
    layout::{Field, Holds, Item, first},
    over::{Over, While},
    press::{Does, Press, Swipe},
    typing::{Said, Written},
};

/// How far an arrow scrolls, in lines: about a row.
const STEP: f32 = 2.0;

/// How far a key scrolls.
#[derive(Clone, Copy)]
enum By {
    Step,
    /// A step across, in a scroll that goes so: all others are for those that go down.
    Aside,
    Page,
    End,
}

/// A key, as a keyboard's layout reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Tab,
    /// Shift+Tab.
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// Enter, the keypad's too.
    Enter,
    Space,
    /// A character; a space only while Space is held.
    Char(char),
    Backspace,
    Delete,
    Escape,
    /// No keyboard's, but the glasses': presses the target with the focus, or starts typing
    /// in it if it is a field.
    Select,
    /// A desktop's Ctrl+A: selects all of a field's text.
    All,
    /// Its Ctrl+C, Ctrl+X and Ctrl+V. In [`Layout::key`] they do nothing, as the text is for a
    /// clipboard, or from one: [`Layout::copied`], [`Layout::paste`].
    Copy,
    Cut,
    Paste,
    /// Its Ctrl+Z: takes back the last text that was pasted or said, or that a selected one was taken out or replaced,
    /// while the field has just what that made of it, or has it again: [`Layout::undoes`].
    Undo,
}

impl Key {
    /// What it is each time it repeats, while it is held: Enter, Escape and a paste count once
    /// a press, and Space types then, and presses nothing again.
    pub fn repeated(self) -> Option<Key> {
        match self {
            Key::Enter | Key::Escape | Key::Paste => None,
            Key::Space => Some(Key::Char(' ')),
            key => Some(key),
        }
    }

    /// Whether it goes from one place to another, and does nothing there: while the user is `typing`, only Tab, as
    /// the others are for the caret.
    fn moves(self, typing: bool) -> bool {
        use Key::*;
        match self {
            Tab | BackTab => true,
            Up | Down | Left | Right | Home | End | PageUp | PageDown => !typing,
            _ => false,
        }
    }
}

impl Layout {
    /// Does what `key` asks of `view`, drawn of this layout: moves the focus of `kept`, or
    /// presses the target it is on, if it shows. What to send the app, once it has all that
    /// `kept` is to report. Not for a key in a field that has gone (`Layout::field_gone`).
    pub fn key(&self, view: &View, kept: &mut Kept, key: Key) -> Option<UiEvent> {
        self.searched(kept).does(view, kept, key)
    }

    /// The same, in the layout that `view` shows.
    fn does(&self, view: &View, kept: &mut Kept, key: Key) -> Option<UiEvent> {
        // A key goes by what will show once the scrolls are where they go, and a press by what is seen.
        let there = (key != Key::Select && kept.is_scrolling()).then(|| self.drawn_there(kept));
        let view = there.as_ref().unwrap_or(view);
        if key.moves(kept.typing()) {
            kept.redraw |= mem::take(&mut kept.pointed);
        }
        if self.moves_line(kept, key) {
            return None;
        }
        kept.by_keys = key != Key::Select;
        if key == Key::Escape && kept.listens() {
            kept.set_typing(false);
            return None;
        }
        if key == Key::Escape {
            kept.unpick();
        }
        self.keep_heard(kept);
        // What is typed on a row that is searched for is what to look for.
        if let Key::Char(_) = key
            && let Some(search) = self.presses(kept).iter().find(|press| press.does == Does::Find)
        {
            kept.focus_on(Some(search.target));
        }
        let focus = kept.focus();
        let shown = focus.filter(|&target| view.shows(target));
        match (self.typed_in(view, kept), key) {
            (Some(_), Key::Select) if shown.is_some() => {
                kept.set_typing(true);
                return None;
            }
            (Some((node, field)), _) if kept.type_key(node, field, self.version, key) => return None,
            // In a field that something came over, these only end the typing, as Escape does.
            (Some(_), Key::Enter | Key::Tab | Key::BackTab)
                if kept.typing() && !self.presses(kept).iter().any(|press| Some(press.target) == focus) =>
            {
                kept.set_typing(false);
                return None;
            }
            _ => {}
        }
        if let Some(press) = shown.and_then(|target| self.press(target)?.by(key)) {
            kept.set_typing(false);
            return self.enter(kept, &press);
        }
        let (to, scrolls) = match key {
            Key::Enter | Key::Space | Key::Select => {
                kept.set_typing(false);
                self.turn_page(kept, shown?);
                return None;
            }
            Key::Escape if kept.typing() => {
                kept.set_typing(false);
                return None;
            }
            Key::Escape if kept.any_opened() => {
                kept.close();
                return None;
            }
            Key::Escape => return self.back(view, kept)?.event(None),
            Key::Char(_) | Key::Backspace | Key::Delete | Key::All | Key::Copy | Key::Cut | Key::Paste | Key::Undo => {
                return None;
            }
            Key::Tab => (self.stop(kept, Way::Down), None),
            Key::BackTab => (self.stop(kept, Way::Up), None),
            Key::Left => (self.walk(view, kept, Way::Up), Some((Way::Up, By::Aside))),
            Key::Right => (self.walk(view, kept, Way::Down), Some((Way::Down, By::Aside))),
            Key::Up => (self.walk(view, kept, Way::Up), Some((Way::Up, By::Step))),
            Key::Down => (self.walk(view, kept, Way::Down), Some((Way::Down, By::Step))),
            Key::Home => (self.end(kept, Way::Up), Some((Way::Up, By::End))),
            Key::End => (self.end(kept, Way::Down), Some((Way::Down, By::End))),
            Key::PageUp => (focus, Some((Way::Up, By::Page))),
            Key::PageDown => (focus, Some((Way::Down, By::Page))),
        };
        let to = to.or(focus);
        if let Some((way, by)) = scrolls.filter(|_| to == focus) {
            self.scroll_around(view, kept, way, by);
        }
        if to != focus && !to.is_some_and(|to| self.is_field(to)) {
            kept.set_typing(false);
        }
        kept.focus_on(to);
        None
    }

    /// Has the caret go to where the user pressed, `at` this point of the panel, in the field of `view` with the focus:
    /// as near to that as it is between two characters, or the dots of a password, if they are typing there; and else,
    /// as the press has them begin, to the end. As a key does, it keeps the words heard so far.
    pub fn caret_to(&self, view: &View, kept: &mut Kept, at: [f32; 2]) {
        let Some((node, field)) = self.typed_in(view, kept) else { return };
        let text = &kept.shown(node, field).0;
        let to = if kept.typing() { view.place(node, field, text, at) } else { Some(text.len()) };
        let Some(to) = to else { return };
        self.keep_heard(kept);
        kept.caret_to(node, field, to);
        if view.edge(at).is_some() || view.away != 0.0 {
            kept.text_sets_out(node, field, kept.typing.begins.past + view.away);
        }
        kept.typing.begins.past += view.goes_on(at).unwrap_or_default();
    }

    /// Selects the word that the caret is in or beside, in the field that the user is typing in, for what is typed or
    /// said next to take its place; or all of a password.
    pub fn mark(&self, kept: &mut Kept) {
        if let Some(on) = kept.focus().filter(|_| kept.typing())
            && let Some(field) = self.field(on)
        {
            self.keep_heard(kept);
            kept.mark(on.node, field);
        }
    }

    /// Presses the field `on`, if it is one, as [`select`](Layout::select) does, and selects the word at this point of
    /// it, as [`mark`](Layout::mark) does: the one that is there in `view`, also if another is once the user types
    /// there, as the end of a long text. Beside its text, unless that is a password, the caret only goes to the end of
    /// that, or of the line.
    pub fn select_word(&self, view: &View, kept: &mut Kept, on: Target, at: [f32; 2]) -> Option<UiEvent> {
        let field = self.field(on)?;
        let text = &kept.shown(on.node, field).0;
        let to = view.place(on.node, field, text, at)?;
        let marks = field.holds == Holds::Secret || !view.is_beside(on.node, field, text, at);
        let asks = self.select(view, kept, Some(on));
        if kept.typing() && kept.focus() == Some(on) {
            self.keep_heard(kept);
            kept.caret_to(on.node, field, to);
            if marks {
                self.mark(kept);
            }
        }
        asks
    }

    /// The field that has the focus, if it shows or the user is typing in it.
    fn typed_in(&self, view: &View, kept: &Kept) -> Option<(NodeId, &Field)> {
        let focus = kept.focus().filter(|&target| kept.typing() || view.shows(target))?;
        Some((focus.node, self.field(focus)?))
    }

    /// Whether `key` takes the user out of the field with the focus, or sends it: what they said there is to
    /// be all in it before. Escape does too, but drops that.
    pub fn leaves(&self, kept: &Kept, key: Key) -> bool {
        let lines = || kept.focus().and_then(|on| self.field(on)).is_some_and(|field| field.holds == Holds::Lines);
        match key {
            Key::Tab | Key::BackTab => true,
            Key::Enter => !lines(),
            Key::Up | Key::Down => !kept.typing(),
            _ => false,
        }
    }

    /// The text selected in the field with the focus, if there is any, which may be copied: none of
    /// a password.
    pub fn copied<'a>(&'a self, kept: &'a Kept) -> Option<&'a str> {
        let focus = kept.focus()?;
        kept.copied(focus.node, self.field(focus)?)
    }

    /// Puts the `text`, if there is any, in the field with the focus, at once, as if typed there.
    /// It is asked for only if one would take it.
    pub fn paste(&self, view: &View, kept: &mut Kept, text: impl FnOnce() -> Option<String>) {
        self.keep_heard(kept);
        if let Some((node, field)) = self.typed_in(view, kept)
            && let Some(text) = text()
        {
            kept.paste(node, field, self.version, &text);
        }
    }

    /// Has the field that the user is typing in hold what is `written`, which a keyboard that keeps a text of its own
    /// made of what `was` in that; or if ours has another by now, puts in it what is new in that.
    pub fn write(&self, kept: &mut Kept, was: &str, written: &Written) {
        if let Some(on) = kept.focus().filter(|_| kept.typing())
            && let Some(field) = self.field(on)
        {
            kept.write(on.node, field, self.version, was, written);
        }
    }

    /// Whether the user can speak in the field with the focus: not if there is none that shows or is
    /// typed in, nor in one for a password or a number.
    pub fn takes_speech(&self, view: &View, kept: &Kept) -> bool {
        self.typed_in(view, kept).is_some_and(|(_, field)| field.holds.takes_speech())
    }

    /// Takes it that the user picked what has the focus to speak in, if it is a field: whether it is.
    pub fn pick(&self, kept: &mut Kept) -> bool {
        let is_field = kept.focus().is_some_and(|on| self.is_field(on));
        kept.typing.picked = is_field.then(|| Given::new((), self.version));
        is_field
    }

    /// Takes it that the user may speak from now in the field with the focus, if they can
    /// ([`Layout::takes_speech`]): whether they may. They type there once words are heard.
    pub fn listen(&self, view: &View, kept: &mut Kept) -> bool {
        let takes = self.takes_speech(view, kept);
        if takes {
            kept.typing.heard = Some(Given::new(String::new(), self.version));
        }
        takes
    }

    /// Puts a sentence that was `said` where that was, in one step, in place of the words heard so far; or
    /// with nothing said, only takes those away.
    pub fn said(&self, kept: &mut Kept, said: &str) -> Said {
        match self.spoken_in(kept) {
            Some((node, field)) => kept.said(node, field, self.version, said),
            None => Said::Nowhere,
        }
    }

    /// Puts in the words heard so far, if the user may speak, as they do something else, and what is said
    /// from then on goes after that ([`Kept::parts`]). A key but Escape, a paste or a select in this view
    /// does so itself, before it does anything; before the user goes to another, or copies, the caller is
    /// to.
    pub fn keep_heard(&self, kept: &mut Kept) -> Said {
        match self.spoken_in(kept) {
            Some((node, field)) => kept.keep_heard(node, field, self.version),
            None => Said::Nowhere,
        }
    }

    /// The field that the user may speak in, if it still is one for that: it may have become one that takes
    /// no speech.
    fn spoken_in(&self, kept: &mut Kept) -> Option<(NodeId, &Field)> {
        let focus = kept.focus().filter(|_| kept.listens())?;
        let field = self.field(focus).filter(|field| field.holds.takes_speech());
        if field.is_none() {
            kept.stop_listening();
        }
        Some((focus.node, field?))
    }

    /// Whether [`Key::Undo`] would take anything back in `view`. The words heard so far don't
    /// count, though the key would take those back.
    pub fn undoes(&self, view: &View, kept: &Kept) -> bool {
        self.typed_in(view, kept).is_some_and(|(node, field)| kept.at_once(node, field).is_some())
    }

    /// Presses the target the user looks at, if they look `on` any, in `view`, drawn of this
    /// layout: the focus of `kept` goes there. Or if something is open and that is not in it,
    /// only closes it. With a splitter's line in hand it only sets that. What to send the app, as by a key.
    pub fn select(&self, view: &View, kept: &mut Kept, on: Option<Target>) -> Option<UiEvent> {
        if kept.holds_line() {
            return self.key(view, kept, Key::Select);
        }
        self.keep_heard(kept);
        if kept.any_opened() && !on.is_some_and(|on| kept.holds(on)) {
            kept.close();
            return None;
        }
        let on = on?;
        // They type on in a field that they clear.
        let field = Target { part: Part::Whole, ..on };
        if on.part == Part::Clear && kept.is_at_work() && kept.focus() == Some(field) {
            kept.press(on);
            kept.edit(on.node, self.field(field)?, self.version, on.part);
            return None;
        }
        kept.focus_on(Some(on));
        self.key(view, kept, Key::Select)
    }

    /// What a press `at` this point of the panel, where nothing is to press, sends the app if it is beside the popover
    /// that shows there: that it is to be taken away. If something of the view's own is open it only closes that
    /// ([`select`](Layout::select)).
    pub fn beside(&self, view: &View, kept: &Kept, at: [f32; 2]) -> Option<UiEvent> {
        if kept.holds_line() || kept.any_opened() {
            return None;
        }
        let popover = self.popover(kept)?;
        let press = Press::new(popover, Part::Whole, Does::Dismiss);
        press.event(None).filter(|_| !view.is_on(popover, at))
    }

    /// Whether a press beside all that shows closes anything: what the view itself has open, or a popover.
    pub fn closes(&self, kept: &Kept) -> bool {
        !kept.holds_line() && (kept.any_opened() || self.popover(kept).is_some())
    }

    /// The popover that a press beside it takes away: the last that shows and can be pressed.
    fn popover(&self, kept: &Kept) -> Option<NodeId> {
        let mut live = self.live(&self.stands(kept).0).into_iter().rev().map(|(_, item)| item);
        live.find(|item| item.over == Some(Over::Beside(While::There)))?.node
    }

    /// Whether an Escape does anything: whether there is something to end, to close or to go back from.
    pub fn goes_back(&self, view: &View, kept: &Kept) -> bool {
        kept.holds_line() || kept.is_at_work() || kept.any_opened() || self.back(view, kept).is_some()
    }

    /// What an Escape presses, once nothing of the view's own is left to end: what takes a part of the app's away,
    /// or else what goes back, the front one of those that show and can be pressed.
    fn back(&self, view: &View, kept: &Kept) -> Option<Press> {
        self.dismissed(kept).or_else(|| {
            let backs: Vec<_> = self.presses(kept).into_iter().filter(|press| press.goes_back()).collect();
            let mut front = view.targets().iter().rev().filter(|(_, shown)| shown.is_some());
            front.find_map(|(target, _)| backs.iter().copied().find(|press| press.target == *target)).cloned()
        })
    }

    /// What asks the app to take away what the focus is in, or else the last that can be.
    fn dismissed(&self, kept: &Kept) -> Option<Press> {
        let live = self.live(&self.stands(kept).0);
        // By its ×, or without one, as of a popover with tabs.
        let mut can = live.into_iter().filter_map(|(_, item)| match (&item.press, item.over) {
            (Some(press), _) if press.does == Does::Dismiss => Some(press.target.node),
            (_, Some(Over::Beside(While::There))) => item.node,
            _ => None,
        });
        let focus = kept.focus().and_then(|focus| self.place(focus));
        let mut around = focus.into_iter().flat_map(|at| self.around(at)).filter_map(|item| item.node);
        let node = around.find(|node| can.clone().any(|can| can == *node)).or_else(|| can.next_back())?;
        Some(Press::new(node, Part::Whole, Does::Dismiss))
    }

    /// Does what `press`, on which the focus is, does, and closes what was open, or opens what
    /// it opens: what to send the app.
    fn enter(&self, kept: &mut Kept, press: &Press) -> Option<UiEvent> {
        let node = press.target.node;
        kept.press(press.target);
        let event = press.event(self.value(node, kept));
        if press.does == Does::Edit
            && let Some(field) = self.field(Target { node, part: Part::Whole })
        {
            kept.edit(node, field, self.version, press.target.part);
        }
        if let Does::Hold(_) = press.does {
            self.take_line(kept, node);
        }
        if press.does == Does::System {
            kept.asks_system = Some(press.target);
        }
        let opens = press.does == Does::Open && !kept.opened(node);
        if opens {
            kept.open(node);
        }
        if opens || press.does == Does::Find {
            // To what it holds, not to the field to search that.
            let inside = |press: &&Press| kept.holds(press.target) && press.does != Does::Find;
            let inside = first(self.presses(kept).into_iter().filter(inside));
            kept.focus_on(inside.or(Some(press.target)));
        } else {
            kept.close();
        }
        let event = event?;
        if self.gives_value(&event) { kept.give(event, self.version) } else { Some(event) }
    }

    /// Whether `event` gives its node a value that shows there, which the app may be told
    /// later. What only asks something of the app, as to close a tab, is sent now or never:
    /// later its index may be another's.
    fn gives_value(&self, event: &UiEvent) -> bool {
        let UiEvent::Action { node, name, .. } = event else { return false };
        let mut items = self.items.iter().filter(|item| item.node == Some(*node));
        items.any(|item| item.value.is_some_and(|(by, _)| by == name.as_str()))
    }

    /// Scrolls a page, if `target` is the pill of a scroll with more that way.
    fn turn_page(&self, kept: &mut Kept, target: Target) {
        if let Part::Scroll(way) = target.part
            && kept.more(target.node, way)
            && let Some(scroll) = self.place(target).and_then(|at| self.items.get(at))
        {
            kept.press(target);
            self.scroll(kept, scroll, way, By::Page);
        }
    }

    /// Has the innermost scroll across with more that `way`, where the user swiped `at` the panel, go on as its
    /// pill there does. The focus stays. None does under what is open.
    pub fn swipe(&self, view: &View, kept: &mut Kept, at: [f32; 2], way: Way) {
        let scroll = view
            .innermost(kept, at, way, true)
            .and_then(|node| self.items.get(self.place(Target { node, part: Part::Scroll(way) })?));
        if let Some(scroll) = scroll {
            self.scroll(kept, scroll, way, By::Page);
        }
    }

    /// What tells the app that the user swiped so `at` this point of the panel, if anything there is to be told: it
    /// runs the command of that. The focus stays.
    pub fn swiped(&self, view: &View, at: [f32; 2], swipe: Swipe) -> Option<UiEvent> {
        let command = Identifier::new(swipe.command()).ok()?;
        Some(UiEvent::Invoke { node: view.swiped(at, swipe)?, command, pressed: None })
    }

    /// Scrolls `way`, as far as `by` says, the innermost scroll around the focus that goes so and has a
    /// pill there in `view`; or if none around it has any, the first that has, but for a
    /// focus in what is beside something. The focus stays.
    fn scroll_around(&self, view: &View, kept: &mut Kept, way: Way, by: By) {
        let across = matches!(by, By::Aside);
        let shows = |item: &Item, way| {
            let node = item.node.filter(|_| item.across == across);
            node.is_some_and(|node| view.shows(Target { node, part: Part::Scroll(way) }))
        };
        let more = |item: &&Item| shows(item, way) && item.node.is_some_and(|node| kept.more(node, way));
        let focus = kept.focus().and_then(|focus| self.place(focus));
        let around = || focus.into_iter().flat_map(|at| self.around(at));
        let is_in = |item: &Item| {
            matches!(item.over, Some(Over::Beside(_))) || [Way::Up, Way::Down].iter().any(|&way| shows(item, way))
        };
        let scroll = if around().any(is_in) { around().find(more) } else { self.items.iter().find(more) };
        if let Some(scroll) = scroll {
            self.scroll(kept, scroll, way, by);
        }
    }

    /// Scrolls `scroll` that `way`, as far as `by` says, if it has more there.
    fn scroll(&self, kept: &mut Kept, scroll: &Item, way: Way, by: By) {
        let Some(node) = scroll.node.filter(|&node| kept.more(node, way)) else { return };
        kept.set_out(node);
        let page = self.to_page(kept, node, way);
        let by = page.unwrap_or_else(|| match by {
            By::Step | By::Aside => f64::from(STEP * self.line),
            By::Page => self.to_row(kept, scroll, way),
            By::End => f64::MAX,
        });
        kept.scroll_by(node, way, by);
        kept.scrolled_by_key = Some(node);
    }

    /// Where Tab goes from the focus, `way` down or up: into the next stop, or round to the
    /// first or the last.
    fn stop(&self, kept: &Kept, way: Way) -> Option<Target> {
        if let Some(to) = self.beside_place(kept, way) {
            return Some(to);
        }
        // Each group once, though another may be in it.
        let mut seen = BTreeSet::new();
        let groups = self.presses(kept).into_iter().map(|press| press.group);
        let stops: Vec<NodeId> = groups.filter(|&group| seen.insert(group)).collect();
        let group = kept.focus().map(|target| self.press(target).map_or(target.node, |press| press.group));
        let at = stops.iter().position(|&stop| Some(stop) == group);
        let last = stops.len().checked_sub(1)?;
        let to = match way {
            Way::Up => at.and_then(|at| at.checked_sub(1)).unwrap_or(last),
            Way::Down => at.filter(|&at| at < last).map_or(0, |at| at + 1),
        };
        self.entry(*stops.get(to)?, kept)
    }

    /// The targets of the group the focus is in, but not what opened it if it is open; or
    /// those in the scroll whose pill it is on.
    fn group(&self, kept: &Kept) -> Vec<Target> {
        let Some(focus) = kept.focus() else { return Vec::new() };
        if let Some(Press { group, .. }) = self.press(focus) {
            let presses = self.presses(kept).into_iter();
            let targets = presses.filter(|press| press.group == *group).map(|press| press.target);
            return targets.filter(|&target| kept.holds(target) == kept.holds(focus)).collect();
        }
        let scroll = self.place(focus).and_then(|at| self.items.get(at..self.items.get(at)?.end));
        scroll.into_iter().flatten().filter_map(Item::target).collect()
    }

    /// Where an arrow goes `way` from the focus in its group: to the next one there, or from a
    /// pill, or if it does not show in `view`, to the first that does.
    fn walk(&self, view: &View, kept: &Kept, way: Way) -> Option<Target> {
        let Some(focus) = kept.focus() else { return self.beside_place(kept, way) };
        let group = self.group(kept);
        if matches!(focus.part, Part::Scroll(_)) || !view.shows(focus) {
            return first_shown(view, &group, way);
        }
        let at = group.iter().position(|&target| target == focus)?;
        let to = match way {
            Way::Up => at.checked_sub(1)?,
            Way::Down => at + 1,
        };
        group.get(to).copied()
    }

    /// The first target that `way` from the place where the focus was, if it was lost there: another stop is entered
    /// as by Tab.
    fn beside_place(&self, kept: &Kept, way: Way) -> Option<Target> {
        let place = kept.place.as_ref().filter(|_| kept.focus().is_none())?;
        let at = place.at(self)?;
        let live = self.live(&self.stands(kept).0);
        let mut presses = live.into_iter().filter_map(|(n, item)| Some((n, item.press.as_ref()?)));
        let (_, to) = match way {
            Way::Up => presses.rfind(|&(n, _)| n < at),
            Way::Down => presses.find(|&(n, _)| n >= at),
        }?;
        if to.group == place.group { Some(to.target) } else { self.entry(to.group, kept) }
    }

    /// The last target that `way` of the group the focus is in, if it does not go on there
    /// past what is here.
    fn end(&self, kept: &Kept, way: Way) -> Option<Target> {
        self.press(kept.focus()?).filter(|press| !self.is_cut(press.group, way))?;
        let group = self.group(kept);
        match way {
            Way::Up => group.first(),
            Way::Down => group.last(),
        }
        .copied()
    }
}

/// The first of `targets` that shows in `view`, going that `way`.
fn first_shown(view: &View, targets: &[Target], way: Way) -> Option<Target> {
    let mut shown = targets.iter().copied().filter(|&target| view.shows(target));
    match way {
        Way::Up => shown.next_back(),
        Way::Down => shown.next(),
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Identifier, Value, VirtualizationSpec};
    use s4_rui::{ListItem, view};

    use super::*;
    use crate::{Part, layout::What, typing::MAX_TYPED, view::testing::*};

    fn list(rows: u64) -> s4_rui::List<()> {
        view::list((0..rows).map(|row| ListItem::new(format!("row {row}"))).collect(), |_| ())
    }

    /// What a keyboard with a text of its own has written is in the field as it is, but for what that can't have; and
    /// no part of it is told by what names it.
    #[test]
    fn a_text_is_written_whole() {
        let long = "é".repeat(MAX_TYPED);
        let most = "é".repeat(MAX_TYPED / 2);
        for (lines, text, at, has) in [
            (false, "Peas and 🫘s", 9, "Peas and |🫘s"),
            (false, "Peas and 🫘s", 11, "Peas and |🫘s"),
            (false, "Peas", 99, "Peas|"),
            (false, "Peas\nand\u{1b}\tbeans", 5, "Peas |and beans"),
            (true, "Peas\r\nand\n\u{1b}", 9, "Peas\nand|\n"),
            (false, &*long, long.len(), &(most.clone() + "|")),
            (false, &*long, 0, &("|".to_owned() + &most)),
        ] {
            let field = view::field("Beans", |_| ());
            let (layout, mut kept, view) = shown(view::column().child(if lines { field.multiline() } else { field }));
            layout.key(&view, &mut kept, Key::Tab);
            let written = Written { text: text.into(), caret: at, selected: 0 };
            layout.write(&mut kept, "Beans", &written);
            assert_eq!(kept.written(&layout), None, "the user doesn't type there");
            kept.set_typing(true);
            layout.write(&mut kept, "Beans", &written);
            let (_, Written { text, caret, .. }) = kept.written(&layout).unwrap();
            assert!([&text[..caret], "|", &text[caret..]].concat() == has, "{at} in {text:.20}");
            let all = Written { caret: text.len(), selected: text.len(), text };
            layout.write(&mut kept, &all.text, &all);
            assert!(kept.written(&layout).unwrap().1 == all);
            let last = Written { selected: all.text.chars().next_back().map_or(0, char::len_utf8), ..all };
            layout.write(&mut kept, &last.text, &last);
            assert!(kept.written(&layout).unwrap().1 == last);
        }
        let secret = Written { text: "beans".into(), caret: 0, selected: 0 };
        assert!(!format!("{secret:?}").contains("beans"));
    }

    /// Of a text that was made of another than is in the field by now, only what is new goes in, at the caret there.
    #[test]
    fn a_text_is_not_written_over_another() {
        for (was, text, has) in [
            ("1234", "12345", "né5"),
            ("é", "éé", "néé"),
            ("beans", "be🫘ans", "né🫘"),
            ("beans", "bean", "né"),
            ("beans", "", "né"),
            ("né", "", ""),
        ] {
            let (layout, mut kept, view) = shown(view::column().child(view::field("né", |_| ())));
            layout.key(&view, &mut kept, Key::Tab);
            kept.set_typing(true);
            layout.write(&mut kept, was, &Written { text: text.into(), caret: text.len(), selected: 0 });
            let (_, Written { text: now, caret, .. }) = kept.written(&layout).unwrap();
            assert_eq!((now.as_str(), caret), (has, has.len()), "{was} to {text}");
        }
    }

    /// What was on its way as all of a text was taken out went with it: the next letter is alone, and Undo brings back
    /// all, or what there was if that was emptied too.
    #[test]
    fn a_text_taken_out_stays_out() {
        for (late, key, has) in [
            ("Beans and", Key::Char('y'), "y"),
            ("Beans and", Key::Undo, "Beans and"),
            ("", Key::Undo, "Beans"),
        ] {
            let (layout, mut kept, view) = shown(view::column().child(view::field("Beans", |_| ())));
            layout.key(&view, &mut kept, Key::Tab);
            kept.set_typing(true);
            typed(&layout, &mut kept, &[Key::All, Key::Backspace]);
            layout.write(&mut kept, "Beans", &Written { text: late.into(), caret: late.len(), selected: 0 });
            assert_eq!(kept.written(&layout).unwrap().1.text, "");
            typed(&layout, &mut kept, &[key]);
            assert_eq!(kept.written(&layout).unwrap().1.text, has, "{late} {key:?}");
        }
    }

    /// Tab and Shift+Tab go round the stops: a button is one, and so is a list, or a tree,
    /// whose buttons are nodes of their own, entered at its selected row or button, or
    /// else its first. The arrows, Home and End walk the rows, or the tree's buttons,
    /// stopping at the ends, and leave the focus on a button, or nowhere.
    #[test]
    fn the_focus_moves_among_stops_and_in_them() {
        let one = view::tree_item("one", ()).expanded(true).children([view::tree_item("one a", ())]);
        let tree = view::tree().node(one).node(view::tree_item("two", ()).selected(true));
        let root = view::column().button("first", ()).child(list(3).selected(1).build()).child(list(2).build());
        let (layout, mut kept, view) = shown(root.child(tree.build()).button("last", ()));
        let targets: Vec<Target> =
            view.targets().iter().map(|&(target, _)| target).filter(|at| !matches!(at.part, Part::Scroll(_))).collect();
        assert!(targets[6..9].iter().all(|target| target.part == Part::Whole), "{targets:?}");
        // Each target at its place: the button, lists of 3 and 2, the tree of 3, the button.
        let moves = [
            (None, Key::Tab, Some(0)),
            (None, Key::BackTab, Some(9)),
            (Some(0), Key::Tab, Some(2)),
            (Some(3), Key::Tab, Some(4)),
            (Some(5), Key::Tab, Some(8)),
            (Some(6), Key::Tab, Some(9)),
            (Some(9), Key::Tab, Some(0)),
            (Some(0), Key::BackTab, Some(9)),
            (Some(9), Key::BackTab, Some(8)),
            (Some(7), Key::BackTab, Some(4)),
            (Some(5), Key::BackTab, Some(2)),
            (Some(1), Key::Down, Some(2)),
            (Some(3), Key::Right, Some(3)),
            (Some(2), Key::Up, Some(1)),
            (Some(1), Key::Left, Some(1)),
            (Some(1), Key::End, Some(3)),
            (Some(3), Key::Home, Some(1)),
            (Some(6), Key::Down, Some(7)),
            (Some(8), Key::Down, Some(8)),
            (Some(8), Key::Home, Some(6)),
            (Some(0), Key::Down, Some(0)),
            (None, Key::Up, None),
        ];
        for (from, key, to) in moves {
            let [from, to] = [from, to].map(|at| at.map(|at: usize| targets[at]));
            let view = redrawn(&layout, from, &mut kept);
            assert_eq!(layout.key(&view, &mut kept, key), None);
            assert_eq!(kept.focus(), to, "{from:?} {key:?}");
        }
        let (layout, mut kept, view) = shown(view::text("nothing to press"));
        assert_eq!((layout.key(&view, &mut kept, Key::Tab), kept.focus()), (None, None));
    }

    /// A list among the buttons of a composite is a stop of its own, and Tab still goes
    /// round all the stops.
    #[test]
    fn a_group_in_a_group_is_a_stop() {
        let bar = view::column().button("a", ()).child(list(2).build()).button("b", ());
        let bar = bar.navigation_composite("bar").unwrap();
        let (layout, mut kept, view) = shown(view::column().child(bar).button("after", ()));
        let targets: Vec<Target> = view.targets().iter().map(|&(target, _)| target).collect();
        let mut at = |key| {
            layout.key(&view, &mut kept, key);
            targets.iter().position(|&target| Some(target) == kept.focus()).unwrap()
        };
        assert_eq!([Key::Tab; 4].map(&mut at), [0, 1, 4, 0]);
        assert_eq!([Key::Down, Key::Tab].map(at), [3, 1]);
    }

    /// Tab goes to each button of a composite that is the document's root, and of a region
    /// in a composite.
    #[test]
    fn a_root_and_a_region_are_no_group() {
        let two = || view::column().button("a", ()).button("b", ());
        let region = two().navigation_region("region").unwrap();
        let bar = view::column().child(region).navigation_composite("bar").unwrap();
        for root in [two().navigation_composite("root").unwrap(), view::column().child(bar)] {
            let (layout, mut kept, view) = shown(root);
            let on = |key| {
                layout.key(&view, &mut kept, key);
                view.targets().iter().position(|&(target, _)| Some(target) == kept.focus())
            };
            assert_eq!([Key::Tab; 3].map(on), [Some(0), Some(1), Some(0)]);
        }
    }

    /// Where a mouse or a finger put the focus it has no ring, but in a field while they type there. A key that
    /// moves it goes on from that place, and it has one from then on; one that does something there changes nothing.
    /// All else is as with the gaze, which gives it one: the app is told where it is, and what is pressed goes down.
    #[test]
    fn the_focus_is_ringed_where_a_key_puts_it() {
        let page = view::column().button("a", ()).button("b", ()).child(view::field("", |_| ()));
        let (layout, mut kept, view) = shown(page);
        let [a, b, field] = [0, 1, 2].map(|n| view.targets()[n].0);
        // The caret has its colour, but is one quad.
        let ringed = |kept: &mut Kept| {
            all(&layout.draw(kept)).iter().filter(|quad| quad.color == crate::Role::Focus.color()).count() > 1
        };
        layout.select(&view, &mut kept, Some(a));
        assert!(ringed(&mut kept), "the glasses' select");
        kept.points();
        layout.select(&view, &mut kept, Some(b));
        assert!(
            layout.draw(&mut kept).levels()[0].raised.iter().any(|raised| raised.target == Some(b) && raised.is_down())
        );
        assert_eq!((kept.report(), ringed(&mut kept)), (Some(UiEvent::Focus { node: Some(b.node) }), false));
        for key in [Key::Enter, Key::Space, Key::Escape, Key::Char('b')] {
            layout.key(&view, &mut kept, key);
            assert_eq!((kept.focus(), ringed(&mut kept)), (Some(b), false), "{key:?}");
        }
        layout.key(&view, &mut kept, Key::BackTab);
        assert_eq!((kept.focus(), ringed(&mut kept)), (Some(a), true));
        kept.points();
        assert!(!ringed(&mut kept));
        layout.key(&view, &mut kept, Key::Up);
        assert_eq!((kept.focus(), ringed(&mut kept)), (Some(a), true), "it goes no further");
        kept.points();
        layout.select(&view, &mut kept, Some(field));
        assert!(ringed(&mut kept));
        for key in [Key::Left, Key::Home, Key::Escape] {
            layout.key(&view, &mut kept, key);
        }
        assert_eq!((kept.focus(), ringed(&mut kept)), (Some(field), false), "they moved the caret");
        layout.select(&view, &mut kept, Some(field));
        layout.key(&view, &mut kept, Key::BackTab);
        assert_eq!((kept.focus(), ringed(&mut kept)), (Some(b), true));
    }

    /// Enter or Space activates the focused button, and selects the focused row in its
    /// list, by its index, if it shows.
    #[test]
    fn a_press_says_what_its_target_does() {
        let (layout, mut kept, view) = shown(view::column().button("on", ()).child(list(20).build()));
        let &[(button, _), (row, _), .., last, _] = view.targets() else { panic!("{view:?}") };
        assert_eq!(layout.key(&view, &mut kept, Key::Enter), None, "no focus");
        for key in [Key::Enter, Key::Space] {
            kept.focus_on(Some(button));
            assert_eq!(layout.key(&view, &mut kept, key), Some(UiEvent::Activate { node: button.node }));
            kept.focus_on(Some(row));
            let (node, name) = (row.node, Identifier::new("selected").unwrap());
            let selects = UiEvent::Action { node, name, value: Value::from(0u64) };
            assert_eq!(sends(&layout, &mut kept, key, 1), Some(selects));
        }
        kept.focus_on(Some(last.0));
        assert_eq!((last.1, layout.key(&view, &mut kept, Key::Enter)), (None, None), "it does not show");
    }

    /// PageUp and PageDown scroll the innermost scroll around the focus that has more that
    /// way, and leave the focus; with no focus, or one in no scroll, the first in the view.
    /// So do the arrows, Home and End where they leave the focus.
    #[test]
    fn keys_scroll() {
        let rows = (0..30).map(|row| ListItem::new(format!("row {row}"))).collect();
        let list = view::list(rows, |_| ()).build().height_units(3.0);
        let outer = more_lines(view::scroll().child(list), 30).height_units(6.0);
        let root = view::column().child(lines(9).height_units(4.0)).child(outer);
        let (layout, mut kept, _) = shown(root.button("Beside", ()));
        let scrolls: Vec<_> = layout.items.iter().filter(|item| item.what == What::Scroll).collect();
        let [texts, outer, list] = [0, 1, 2].map(|n| scrolls[n].node.unwrap());
        let beside = around(&layout, "Beside").target();
        let mut typed = |focus, keys: &[Key]| {
            kept.focus_on(focus);
            typed(&layout, &mut kept, keys);
            assert_eq!(kept.focus(), focus);
            [texts, outer, list].map(|scroll| scrolled(&layout, &kept, scroll).round())
        };
        assert_eq!(typed(None, &[Key::Down]), [2.0, 0.0, 0.0]);
        assert_eq!(typed(beside, &[Key::PageDown; 5]), [5.0, 4.0, 0.0], "the texts to their end, then the next");
        assert_eq!(typed(beside, &[Key::PageUp; 9]), [0.0; 3]);
        let row = Some(row(list, 0));
        let [texts, outer, of_list] = typed(row, &[Key::PageDown]);
        assert!([texts, outer] == [0.0; 2] && of_list > 0.0, "{outer} {of_list}");
        let [.., of_list] = typed(row, &[Key::PageDown; 60]);
        assert_eq!(of_list, 57.0, "to its end, before the outer one goes on");
        assert_eq!(typed(None, &[Key::End; 2]), [5.0, 27.0, 57.0]);
        assert_eq!(typed(None, &[Key::Home; 3]), [0.0; 3]);
        assert_eq!(typed(beside, &[Key::Down, Key::Down, Key::Up]), [2.0, 0.0, 0.0]);
    }

    /// Where the focused row was scrolled away, an arrow goes to the first of the rows that
    /// show, or to the last; and past the last row, the scroll around the list goes on.
    #[test]
    fn an_arrow_goes_on_from_what_shows() {
        let items = (0..30).map(|row| ListItem::new(format!("row {row}"))).collect();
        let (layout, mut kept, _) = shown(more_lines(view::scroll().child(view::list(items, |_| ()).build()), 30));
        let list = list_of(&layout);
        for (key, at) in [(Key::Down, 0), (Key::Up, 1)] {
            kept.focus_on(Some(row(list, 0)));
            let view = typed(&layout, &mut kept, &[Key::PageDown; 2]);
            let seen = rows(&view);
            layout.key(&view, &mut kept, key);
            assert_eq!(kept.focus(), Some(row(list, [seen[0], seen[seen.len() - 1]][at])), "{seen:?}");
        }
        let view = redrawn(&layout, Some(row(list, 29)), &mut kept);
        assert_eq!((layout.key(&view, &mut kept, Key::Down), kept.focus()), (None, Some(row(list, 29))));
        assert!(rows(&layout.draw(&mut kept))[0] > rows(&view)[0]);
        // From a pill, to what shows there.
        let buttons = (0..30).fold(view::scroll(), |scroll, n| scroll.button(format!("button {n}"), ()));
        let (layout, mut kept, _) = shown(buttons);
        let view = typed(&layout, &mut kept, &[Key::PageDown; 2]);
        let pill = view.targets().iter().find(|(target, _)| matches!(target.part, Part::Scroll(_))).unwrap().0;
        let seen: Vec<_> =
            view.targets().iter().filter(|(at, shown)| at.node != pill.node && shown.is_some()).collect();
        for (key, to) in [(Key::Down, seen[0]), (Key::Up, seen[seen.len() - 1])] {
            kept.focus_on(Some(pill));
            layout.key(&view, &mut kept, key);
            assert_eq!(kept.focus(), Some(to.0));
        }
    }

    /// A scroll that doesn't show, or that has no room for a pill, takes no key: the one
    /// around it does, or the next.
    #[test]
    fn a_scroll_out_of_sight_takes_no_key() {
        let (layout, mut kept, _) = shown(view::column().child(lines(9).height_units(0.0)).child(lines(30)));
        typed(&layout, &mut kept, &[Key::PageDown]);
        let last = layout.items.iter().rfind(|item| item.what == What::Scroll).unwrap().node.unwrap();
        assert!(scrolled(&layout, &kept, last) > 0.0);
        let inner = lines(9).button("Deep", ()).height_units(4.0);
        let (layout, mut kept, _) = shown(more_lines(view::scroll().child(inner), 60));
        let outer = layout.items[0].node.unwrap();
        kept.focus_on(around(&layout, "Deep").target());
        let away: Vec<f32> = [Key::PageDown; 6]
            .map(|key| {
                typed(&layout, &mut kept, &[key]);
                scrolled(&layout, &kept, outer)
            })
            .into();
        assert!(away.is_sorted_by(|a, b| a < b), "{away:?}");
        typed(&layout, &mut kept, &[Key::PageUp]);
        assert!(scrolled(&layout, &kept, outer) < away[5]);
    }

    /// Home and End go to the ends of a list, which are not here where it goes on.
    #[test]
    fn home_and_end_go_past_a_slice() {
        let rows = (0..30).map(|row| ListItem::new(format!("row {row}"))).collect();
        let mut list = s4_rui::View::new(view::list(rows, |_| ()).build()).into_protocol();
        let slice = VirtualizationSpec { start: 0, total: 1000, exact: true, estimated_item_extent: 1.0, epoch: 0 };
        list.children[0].virtualization = Some(slice);
        let (layout, mut kept) = (laid_out(&committed(list)), Kept::default());
        let list = list_of(&layout);
        kept.focus_on(Some(row(list, 9)));
        typed(&layout, &mut kept, &[Key::Home]);
        assert_eq!(kept.focus(), Some(row(list, 0)));
        typed(&layout, &mut kept, &[Key::End]);
        assert_eq!(kept.focus(), Some(row(list, 0)));
        assert!(matches!(kept.report(), Some(UiEvent::Focus { .. })));
        assert!(kept.scrolls[&list].seen.is_some_and(|seen| seen.last == 999));
    }
}
