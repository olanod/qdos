//! What the renderer keeps of a view from one layout of its document to the next: where
//! the user is in it. The layout is what the app says, and this is what the user does with
//! it, which changes how the layout is drawn. The layout itself goes by it only for where the lines
//! of splitters are ([`Layout::is_stale`]).
//!
//! It is kept by node. A node's id is its place unless its app keys it, so after an item
//! before it goes, it may name the next one: the focus's ring shows where the focus is.
//! The focus and the scrolls stay all the same while the node's meaning, its generation,
//! changes, as a button's does when a press changes its label, and a list's when it gains
//! a row. A value the user gave a node, or what they typed in it ([`typing`](crate::typing)),
//! is another thing: it stays no longer than the node means the same.
//!
//! The calls, in order:
//! - `received`, as a document comes that changes anything;
//! - `settle` and [`Layout::draw`], once it is laid out, or the app only answered;
//! - [`Layout::key`] or [`Layout::select`], as the user does something;
//! - each `report`, and `sent` if there was room for it;
//! - [`Layout::draw`] again, if anything `changed`.

use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    mem,
    time::Duration,
};

use s4_protocol::{DocumentStore, Identifier, NodeId, UiEvent, Value};

use crate::{
    Part, Rect, Target, Way,
    hand::Held,
    kinds::{RATIO, System},
    layout::{Field, GLIDES, Item, Layout, Version, What, first},
    over::{Over, Stand},
    press::{Does, Press},
    typing::{AtOnce, Caret, TYPED, Typing},
};

/// What is kept of one view; see [`Layout::draw`] and [`Layout::key`]. It holds what the user
/// typed, so it has no `Debug`.
#[derive(Default)]
pub struct Kept {
    // Where the user is.
    focus: Option<Target>,
    /// Whether they last went by a key, and not by the gaze or the glasses' select.
    pub(crate) by_keys: bool,
    /// The scroll the focus was in, if any, as the view was last drawn, and what it was beside.
    around: Option<NodeId>,
    beside: Option<NodeId>,
    /// The places for the shell's own menu, as last drawn: the app isn't told that the focus is on one.
    own: Vec<NodeId>,
    /// Where the focus was as last drawn, for the keys to go on from once its target is gone or switched off.
    pub(crate) place: Option<Place>,
    /// The target the user looks at, if any.
    gazed: Option<Target>,
    /// Which edge of the field that they are typing in they look at.
    past: Option<Way>,
    /// The node beside which the user has something open, as a menu, for the focus to be in.
    open: Option<NodeId>,
    /// What was over all else as last drawn, and where the focus was before.
    over_all: Option<NodeId>,
    before: Option<Before>,
    /// What was said around the focus as last drawn, and around what that was beside ([`Kept::says`]).
    says: [Option<u64>; 2],
    /// Where each scroll is, by node.
    pub(crate) scrolls: BTreeMap<NodeId, Scrolled>,
    /// The field whose text is on its way, if any, and from where; how much is left of its way, or of those of the
    /// scrolls that are on theirs, if they are to glide; and how long it takes what set out, until that was asked for.
    way: Option<(NodeId, f32)>,
    left: Option<f32>,
    sets_out: Option<Duration>,
    /// The scroll a key last scrolled, until it was asked for.
    pub(crate) scrolled_by_key: Option<NodeId>,
    /// What was pressed, until it is let go.
    pub(crate) pressed: Option<Target>,
    /// The line of a splitter that they have in hand: only while the focus is on its grip.
    pub(crate) held: Option<Held>,
    /// Whether nothing stands out of its level.
    pub(crate) flat: bool,
    pub(crate) leaves_out_bar: bool,
    /// Whether what does has no shade.
    pub(crate) unshaded: bool,
    /// Whether the focus does not show.
    pub(crate) hides_focus: bool,
    /// Whether it has its ring only once a key moves it ([`Kept::points`]).
    pub(crate) pointed: bool,
    /// What the place for the shell's own menu shows, if it has one; and that place, if it was pressed, until that was
    /// asked for.
    pub(crate) system: Option<System>,
    pub(crate) asks_system: Option<Target>,
    /// The part of the panel that the view is to be in, if not in all of it.
    pub(crate) within: Option<Rect>,
    pub(crate) typing: Typing,

    // What they gave.
    /// The value the user last gave each node by each of its actions, and the text of each
    /// field typed in.
    values: BTreeMap<(NodeId, Identifier), Given<Value>>,
    pub(crate) texts: BTreeMap<NodeId, Given<String>>,

    // What the app says, and knows.
    /// The id of the document it goes on with.
    document: u64,
    /// The node the document last put the focus on, and where the app was last told it is,
    /// or asked it to be; and whether that may not have reached it.
    asked: Option<NodeId>,
    told: Told,
    lost: bool,

    // What is to be drawn.
    /// Whether the focus moved, or anything was typed there, since the view was last drawn.
    pub(crate) moved: bool,
    /// Whether a value was given, or answered, or a scroll scrolled, or something opened or
    /// closed, or the user began to type or stopped, since the view was last drawn;
    /// or something was pressed, or let go.
    pub(crate) redraw: bool,
}

/// The place of a target, with its group ([`Press::group`]), in the layout `drawn_in`: between the targets just
/// before and after it, or if it is beside something, as in a popover, before and after all of that and what opened
/// it. It is lost once both of these go or change, as on another page.
pub(crate) struct Place {
    target: Target,
    pub group: NodeId,
    before: Option<Target>,
    after: Option<Target>,
    drawn_in: Version,
}

impl Place {
    /// Where it is in `layout`, by index, if one beside it is there: at what has the id of the target, on or off, or
    /// else by that one. What Tab goes to is from there on.
    pub fn at(&self, layout: &Layout) -> Option<usize> {
        let after = || layout.place(self.before?).map(|at| at + 1);
        let beside = after().or_else(|| layout.place(self.after?));
        let is_it = |item: &Item| item.is(self.target) || item.disabled && item.node == Some(self.target.node);
        let here = layout.items.iter().position(is_it);
        here.filter(|_| beside.is_some()).or(beside)
    }
}

/// The target the focus was on before something came over all else, its place, and what was said around it.
struct Before {
    target: Target,
    place: Option<Place>,
    says: Option<u64>,
}

/// What the user gave a node, a value or a text, which shows until the app answers.
pub(crate) struct Given<T> {
    pub value: T,
    given_in: Version,
    /// The event it was sent as, once it was.
    sequence: Option<u64>,
}

impl<T> Given<T> {
    /// Not sent yet.
    pub fn new(value: T, given_in: Version) -> Self {
        Given { value, given_in, sequence: None }
    }

    fn is_due(&self) -> bool {
        self.sequence.is_none()
    }

    /// Whether it still shows at `node`: the app, as `documents` has it, has not answered it,
    /// and the node means the same, so that it never goes to another that took its place.
    fn stays(&self, node: NodeId, documents: &DocumentStore) -> bool {
        self.given_in.means_the_same(node, documents) && self.sequence.is_none_or(|sequence| waits(sequence, documents))
    }
}

/// The node the app was told the focus is on, and by what.
#[derive(Debug, Default)]
struct Told {
    node: Option<NodeId>,
    by: Sent,
}

/// An event sent, by its number, and the version of the layout it was sent in.
#[derive(Debug, Default)]
pub(crate) struct Sent {
    sequence: u64,
    sent_in: Version,
}

/// Whether the app had not had the event `sequence` when it sent the newest of `documents`.
fn waits(sequence: u64, documents: &DocumentStore) -> bool {
    sequence > documents.document().map_or(0, |document| document.input_ack)
}

/// Where a scroll was, as [`Scrolled`] has it, and how much further on it was seen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Was {
    pub item: u64,
    pub past: f64,
    pub away: f64,
}

/// Where a scroll is, and what shows in it, as last drawn.
#[derive(Debug, Default)]
pub(crate) struct Scrolled {
    /// Which of what is right in it is at its top, or of its collection, and how many pixels
    /// of that are past.
    pub item: u64,
    pub past: f64,
    /// How much further on than where it is now it was seen as it set out, if it is on its way.
    pub away: f64,
    /// Where it was as it was last told to go elsewhere, until it is drawn.
    pub from: Option<Was>,
    /// The row it has selected, which it showed once it was.
    pub selected: Option<u64>,
    /// Whether there is more above, and below: once it moves, there is where it came from.
    pub more: [bool; 2],
    /// What the app is to know shows, and what it was told.
    pub seen: Option<Seen>,
    pub told: Option<(Seen, Sent)>,
}

/// The items of a collection that show, the first and the last, and how many lines of the
/// first are past.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seen {
    /// The node its slice is on.
    pub node: NodeId,
    pub epoch: u64,
    pub first: u64,
    pub last: u64,
    pub offset: f64,
    /// Whether it is at the edge that it follows.
    pub follow: bool,
}

impl Seen {
    /// Whether the items are the same, and it follows an edge or not as the other.
    fn is(&self, other: &Seen) -> bool {
        let what = |seen: &Seen| (seen.node, seen.epoch, seen.first, seen.last, seen.follow);
        what(self) == what(other)
    }
}

impl Scrolled {
    /// What the app is to be told of it.
    fn report(&self) -> Option<UiEvent> {
        let seen = self.seen.filter(|seen| !self.told.as_ref().is_some_and(|(told, _)| told.is(seen)))?;
        let Seen { node, epoch, first, last, offset, follow } = seen;
        Some(UiEvent::Scrolled { node, item: first, offset, follow, first, last, epoch })
    }

    /// Takes it that it goes elsewhere, with this part of the way `left` to those on theirs.
    pub fn sets_out(&mut self, left: f32) {
        let &mut Scrolled { item, past, away, .. } = self;
        self.from.get_or_insert(Was { item, past, away: away * f64::from(left) });
    }

    /// Whether there is more that `way`.
    pub fn goes(&self, way: Way) -> bool {
        let [above, below] = self.more;
        match way {
            Way::Up => above,
            Way::Down => below,
        }
    }
}

impl Kept {
    /// Presses `target`, which is down until it is let go.
    pub(crate) fn press(&mut self, target: Target) {
        (self.pressed, self.redraw) = (Some(target), true);
    }

    /// Lets go of what was pressed.
    pub fn release(&mut self) {
        self.redraw |= self.pressed.take().is_some();
    }

    /// Whether the user has the line of a splitter in hand; and that of `node`.
    pub fn holds_line(&self) -> bool {
        self.held.is_some()
    }

    pub(crate) fn holds_line_of(&self, node: NodeId) -> bool {
        self.held.is_some_and(|held| held.node == node)
    }

    /// Puts the line in hand, if any, back to where it was.
    pub fn put_back(&mut self) {
        self.redraw |= self.held.take().is_some();
    }

    /// Has the view drawn with nothing that stands out of its level, if `flat`, as under what the
    /// shell draws over it.
    pub fn flatten(&mut self, flat: bool) {
        self.redraw |= mem::replace(&mut self.flat, flat) != flat;
    }

    /// Has the view drawn without the app's bar, if it `leaves` that out: something else shows in its place.
    pub fn leave_out_bar(&mut self, leaves: bool) {
        self.redraw |= mem::replace(&mut self.leaves_out_bar, leaves) != leaves;
    }

    /// Has what stands out of the view drawn without its shade, which costs the GPU more than it shows where there is much
    /// of that.
    pub fn leave_out_shades(&mut self) {
        self.redraw |= !mem::replace(&mut self.unshaded, true);
    }

    /// Has the view drawn without its focus, if it `hides`, which stays where it is: as while the keys are for
    /// something else.
    pub fn hide_focus(&mut self, hides: bool) {
        self.redraw |= mem::replace(&mut self.hides_focus, hides) != hides;
    }

    /// Takes it that a mouse or a finger put the focus where it is, or that no key was used yet: it has its ring once
    /// one moves it, or while the user types there. Not for the glasses, where that shows what the gaze rested on.
    pub fn points(&mut self) {
        self.redraw |= !mem::replace(&mut self.pointed, true);
    }

    /// Whether the focus has its ring, if it shows.
    pub(crate) fn rings_focus(&self) -> bool {
        !self.pointed || self.is_at_work()
    }

    /// Has the view, once it is laid out again, show this where it has a place for the shell's own menu.
    pub fn shows_system(&mut self, system: System) {
        self.system = Some(system);
    }

    /// Has the view stand in this part of its panel alone, once it is laid out again, or in all of it.
    pub fn stands_within(&mut self, part: Option<Rect>) {
        self.within = part;
    }

    /// That place, if the user pressed it since this was asked last.
    pub fn asks_system(&mut self) -> Option<Target> {
        self.asks_system.take()
    }

    /// The target the user is on, if any.
    pub fn focus(&self) -> Option<Target> {
        self.focus
    }

    /// What was pressed, until it is let go: what an event that is sent at once came from.
    pub fn pressed(&self) -> Option<Target> {
        self.pressed
    }

    /// Moves the focus `to` a target, or to none; out of what is open, it closes that, and from a line in hand
    /// it puts that back.
    pub fn focus_on(&mut self, to: Option<Target>) {
        if self.focus != to {
            self.put_back();
            let stays = self.focus.map(|from| from.node) == to.map(|to| to.node);
            let at_once = self.typing.at_once.take().filter(|_| stays).map(AtOnce::left);
            (self.focus, self.moved, self.place) = (to, true, None);
            self.typing = Typing { on: self.typing.on, at_once, ..Typing::default() };
            if !to.is_some_and(|to| self.holds(to)) {
                self.shut();
            }
        }
    }

    /// Moves the focus to `target`, which the gaze rested on, unless the user is typing or heard where it
    /// is, has a line in hand, or has something open that it is not in.
    pub fn rest_on(&mut self, target: Target) {
        if !self.is_at_work() && !self.holds_line() && (!self.any_opened() || self.holds(target)) {
            self.by_keys = false;
            self.focus_on(Some(target));
        }
    }

    /// Whether the scrolls are to show the focus as the view is drawn: it moved, and not to
    /// what the user looks at, where another would come under the gaze; or they type in it.
    pub(crate) fn reveals(&self) -> bool {
        self.moved && (self.typing.on || self.focus != self.gazed)
    }

    /// Takes it that the user looks `at` a target, or at none.
    pub fn look_at(&mut self, at: Option<Target>) {
        if self.gazed != at {
            // A pill that goes no further goes once it is not looked at.
            self.redraw |= self.gazed.is_some_and(|was| self.is_spent(was));
            self.gazed = at;
        }
    }

    /// Takes it that they look at the edge that has the text go on that `way` of the field that they are typing in, or
    /// at none ([`View::edge`]).
    pub fn look_past(&mut self, way: Option<Way>) {
        self.redraw |= self.past != way;
        self.past = way;
    }

    pub(crate) fn looks_past(&self) -> Option<Way> {
        self.past
    }

    /// Whether `target` is a pill that goes no further.
    fn is_spent(&self, target: Target) -> bool {
        matches!(target.part, Part::Scroll(way) if !self.more(target.node, way))
    }

    /// Whether the pill of the scroll `node` that goes `way` shows: if there is more there,
    /// or while the user looks at it.
    pub(crate) fn has_pill(&self, node: NodeId, way: Way) -> bool {
        self.more(node, way) || self.gazed == Some(Target { node, part: Part::Scroll(way) })
    }

    /// The scroll that a key scrolled since this was last asked, if any, the last of them.
    pub fn scrolled_by_key(&mut self) -> Option<NodeId> {
        self.scrolled_by_key.take()
    }

    /// Whether anything changed since the view was last drawn.
    pub fn changed(&self) -> bool {
        self.moved || self.redraw
    }

    /// Whether the user has what is beside `node` open; and beside any.
    pub(crate) fn opened(&self, node: NodeId) -> bool {
        self.open == Some(node)
    }

    pub(crate) fn any_opened(&self) -> bool {
        self.open.is_some()
    }

    /// Whether `target` is in what is open: a part of the node that opened it, but not the
    /// whole, which is what is pressed to open it.
    pub fn holds(&self, target: Target) -> bool {
        self.opened(target.node) && target.part != Part::Whole
    }

    /// Opens what is beside `node`, and closes what was open.
    pub(crate) fn open(&mut self, node: NodeId) {
        self.close();
        (self.open, self.redraw) = (Some(node), true);
    }

    /// Forgets what is open, if anything, and what the user looked for there: which it was.
    fn shut(&mut self) -> Option<NodeId> {
        let node = self.open.take()?;
        self.texts.remove(&node);
        Some(node)
    }

    /// What is open, and what the user looks for there, if they do.
    pub(crate) fn sought(&self) -> Option<(NodeId, &str)> {
        let node = self.open?;
        Some((node, &self.texts.get(&node)?.value))
    }

    /// Closes what is open, if anything: the focus goes back from there to what opened it, and the
    /// user types there no more.
    pub(crate) fn close(&mut self) {
        let Some(node) = self.shut() else { return };
        self.redraw = true;
        if self.focus.is_some_and(|focus| focus.node == node) {
            self.set_typing(false);
            self.focus_on(Some(Target { node, part: Part::Whole }));
        }
    }

    /// The value `item` has, if its node takes one: what the user gave it, until the app
    /// answers, or else what it is in the document, if any.
    pub(crate) fn value(&self, item: &Item) -> Option<Option<f64>> {
        let ((by, value), node) = (item.value?, item.node?);
        if by == TYPED {
            return Some(self.texts.get(&node).map(|given| given.value.len() as f64).or(value));
        }
        let given = self.values.iter().find(|((at, name), _)| *at == node && name.as_str() == by);
        Some(given.map_or(value, |(_, given)| number(&given.value)))
    }

    /// The share the user gave the first side of each splitter, until the app answers.
    pub(crate) fn shares(&self) -> BTreeMap<NodeId, f64> {
        let given = self.values.iter().filter(|((_, name), _)| name.as_str() == RATIO);
        given.filter_map(|(&(node, _), given)| Some((node, number(&given.value)?))).collect()
    }

    /// Keeps the value that `event`, of a press in the document `given_in`, gives its node,
    /// to report it. An event that gives none is to be sent as it is.
    pub(crate) fn give(&mut self, event: UiEvent, given_in: Version) -> Option<UiEvent> {
        let UiEvent::Action { node, name, value } = event else { return Some(event) };
        self.values.insert((node, name), Given::new(value, given_in));
        self.redraw = true;
        None
    }

    /// Drops what was given that the app has answered by now, as `documents` has it: whether
    /// it took it or not is in its document. To be called with the document laid out last, as
    /// one not laid out yet would show the value from before for a moment.
    pub fn settle(&mut self, documents: &DocumentStore) {
        let (values, texts) = (&mut self.values, &mut self.texts);
        let count = values.len() + texts.len();
        values.retain(|&(node, _), given| given.stays(node, documents));
        // What the user looks for in what is open is no answer of the app's.
        texts.retain(|&node, given| self.open == Some(node) || given.stays(node, documents));
        self.redraw |= values.len() + texts.len() != count;
        let Some(node) = self.focus.map(|focus| focus.node) else { return };
        self.typing.picked.take_if(|picked| !picked.stays(node, documents));
        if self.typing.heard.take_if(|heard| !heard.stays(node, documents)).is_some() {
            (self.typing.late, self.redraw) = (None, true);
        }
    }

    /// Whether the scroll `node` has more `way`.
    pub fn more(&self, node: NodeId, way: Way) -> bool {
        self.scrolls.get(&node).is_some_and(|scroll| scroll.goes(way))
    }

    /// Scrolls the scroll `node` that `way`, `by` so many pixels, if it has more there. It then has
    /// more the other way too, at once, so that it follows that edge no more, whatever is laid out
    /// before it is drawn.
    pub(crate) fn scroll_by(&mut self, node: NodeId, way: Way, by: f64) {
        if self.more(node, way)
            && let Some(scroll) = self.scrolls.get_mut(&node)
        {
            let [above, below] = &mut scroll.more;
            match way {
                Way::Up => (scroll.past, *below) = (scroll.past - by, true),
                Way::Down => (scroll.past, *above) = (scroll.past + by, true),
            }
            self.redraw = true;
        }
    }

    /// Has the scrolls, and the text of a field, glide to where they go, not jump, with this part of the way `left`.
    /// To be called before the view is drawn: once with 0, and once one [`sets out`](Self::sets_out) with ever less,
    /// down to 0.
    pub fn glides(&mut self, left: f32) {
        self.left = Some(left);
        self.redraw |= self.is_on_way();
        if left <= 0.0 {
            self.way = None;
            self.scrolls.values_mut().for_each(|scroll| (scroll.from, scroll.away) = (None, 0.0));
        }
    }

    /// Whether one is on its way.
    pub fn is_on_way(&self) -> bool {
        self.way.is_some() || self.is_scrolling()
    }

    /// Whether a scroll is.
    pub(crate) fn is_scrolling(&self) -> bool {
        self.scrolls.values().any(|scroll| scroll.from.is_some() || scroll.away != 0.0)
    }

    /// How long the way takes one that set out since this was last asked, with all of that left.
    pub fn sets_out(&mut self) -> Option<Duration> {
        self.sets_out.take()
    }

    /// Takes it that the scroll `node` goes elsewhere.
    pub(crate) fn set_out(&mut self, node: NodeId) {
        if let (Some(left), Some(scroll)) = (self.left, self.scrolls.get_mut(&node)) {
            scroll.sets_out(left);
        }
    }

    /// How much of the way is left to the scrolls on theirs, if they are to glide.
    pub(crate) fn way_left(&self) -> Option<f32> {
        self.left
    }

    /// Takes it that the text of the `field` at `node`, which is seen to be `at` so far, goes elsewhere.
    pub(crate) fn text_sets_out(&mut self, node: NodeId, field: &Field, at: f32) {
        let (text, caret, _) = self.shown(node, field);
        self.typing.glides_as = Some((text.len(), caret));
        if self.left.is_some() {
            self.goes(GLIDES);
            self.way = Some((node, at));
        }
    }

    /// Takes it that something sets out, for this long: a scroll that is on its way goes the rest of that as long, and
    /// a text is there.
    pub(crate) fn goes(&mut self, takes: Duration) {
        let left = self.left.replace(1.0).unwrap_or_default();
        self.sets_out = Some(takes);
        self.way.take_if(|_| left < 1.0);
        for scroll in self.scrolls.values_mut().filter(|scroll| scroll.from.is_none()) {
            scroll.away *= f64::from(left);
        }
    }

    /// From where the `text` of the field `node` glides, with the `caret` there, in pixels, and how much of the way is
    /// left: none, if it doesn't.
    pub(crate) fn text_glides(&self, node: NodeId, text: &str, caret: Option<Caret>) -> [f32; 2] {
        let glides = caret.is_some() && self.typing.glides_as == Some((text.len(), caret));
        let way = self.way.filter(|&(on_way, _)| glides && on_way == node);
        way.map_or([0.0; 2], |(_, from)| [from, self.left.unwrap_or_default()])
    }

    /// Takes it that the text that the user types in glides no more, whatever it is from now on.
    pub(crate) fn text_stays(&mut self) {
        if self.typing.glides_as.take().is_some() {
            let field = self.focus().map(|focus| focus.node);
            self.way.take_if(|&mut (node, _)| Some(node) == field);
        }
    }

    /// Takes it that the app's newest document is `documents`'. One that has the node of a
    /// report changed, and does not say yet that the app has the report, was sent before the
    /// app had it: it drops the report then, as stale. To be called as a document that changes
    /// anything comes, not as it is laid out: from then on a node just like another may have its
    /// place, and would be sent what the user gave that one. So a value that still waits for
    /// room is dropped; but not what was typed, which is not to be lost.
    pub fn received(&mut self, documents: &DocumentStore) {
        self.values.retain(|_, given| !given.is_due());
        let lost = |by: &Sent, node| waits(by.sequence, documents) && !by.sent_in.means_the_same(node, documents);
        self.lost |= self.told.node.is_some_and(|node| lost(&self.told.by, node));
        for scroll in self.scrolls.values_mut() {
            scroll.told.take_if(|(seen, by)| lost(by, seen.node));
        }
        let before = self.before.as_mut().and_then(|before| before.place.as_mut());
        for Place { target, before, after, drawn_in, .. } in self.place.iter_mut().chain(before) {
            // On another page, another may have the id of one that was beside it.
            let other = |by: &mut Target| by.node != target.node && !drawn_in.means_the_same(by.node, documents);
            before.take_if(other);
            after.take_if(other);
        }
    }

    /// Goes on with `layout`, a newer one of the view. A value given in another that still waits
    /// is dropped. The focus is where the document says once it moves it to a node, and else stays
    /// on its target while the user can get at it there; and then with the collection it was in
    /// ([`Kept::pill_around`]), or on what opened what it was in. Once something is over all
    /// else, what was open closes, and the focus goes in that, to its close, or else its first
    /// target; and once nothing is, back to where it was, if all around that says
    /// what it said ([`Kept::says`]). Else nothing has it, so that no key presses what the user did
    /// not go to: Tab and the arrows go on from its [`Place`]. The app is not told of what it asked
    /// for, but of what came of it otherwise. While the user is typing no app moves the focus, by
    /// asking, by another document, by what goes or by what comes over the rest: what they type
    /// there shows and goes nowhere else. Where it is once they are done, under what came over, is
    /// in [`keys`](crate::keys).
    pub(crate) fn go_on(&mut self, layout: &Layout) {
        // And one given since `received`, in the layout before this one.
        self.values.retain(|_, given| !given.is_due() || given.given_in == layout.version);
        let stands = layout.stands(self).0;
        let (over_all, on_it) = layout.over_all(&stands).unzip();
        // While the user types too: what comes over then is no change once they are done, and so
        // gets no focus.
        let changes = self.over_all != over_all;
        if changes {
            self.over_all = over_all;
            // One that the user types in, to search it, closes once they are done.
            if !self.typing.on {
                self.close();
            }
        }
        let asks = layout.asked.is_some() && layout.asked != self.asked;
        self.asked = layout.asked;
        if asks {
            (self.told, self.lost) = (Told { node: layout.asked, ..Told::default() }, false);
        }
        let other = mem::replace(&mut self.document, layout.version.document) != layout.version.document;
        if other || self.held.is_some_and(|held| layout.steps(held.node).is_none()) {
            self.put_back();
        }
        self.place.take_if(|place| other || place.at(layout).is_none());
        let still = self.focus.filter(|&target| layout.place(target).is_some());
        if self.typing.on {
            match over_all {
                Some(_) => self.goes_under(),
                // Only if their field went with it does the focus go back, once they are done.
                None => _ = self.before.take_if(|_| still.is_some()),
            }
            return self.stays_on(still.filter(|_| !other));
        }
        let to = match layout.asked {
            Some(node) if asks => layout.entry(node, self),
            _ => still.or_else(|| self.pill_around(layout)).or_else(|| self.opener(layout, &stands)),
        };
        let live = layout.live(&stands);
        let here = |target: &Target| live.iter().any(|(_, item)| item.is(*target));
        let mut to = to.filter(here);
        match over_all {
            Some(node) if changes => {
                self.goes_under();
                to = to.or_else(|| {
                    let inside = layout.presses_in(on_it?).filter(|press| here(&press.target));
                    let close = inside.clone().find(|press| press.does == Does::Dismiss && press.target.node == node);
                    close.map(|press| press.target).or_else(|| first(inside))
                });
            }
            // What was there already takes no focus.
            Some(_) => {}
            None => {
                if let Some(Before { target, place, says }) = self.before.take() {
                    // The id may be of another by now, unless all around it says the same.
                    let is_same = || says == layout.place(target).and_then(|at| self.says(layout, at, false));
                    to = to.or(Some(target).filter(|target| here(target) && is_same()));
                    self.place = place;
                }
            }
        }
        self.stays_on(to);
    }

    /// Takes it that something is over all else since the view was last drawn, and that the focus was under it.
    fn goes_under(&mut self) {
        if let (None, Some(target)) = (&self.before, self.focus) {
            self.before = Some(Before { target, place: self.place.take(), says: self.says[0] });
        }
    }

    /// What `layout` says around the item `at` its index, as one number: the nodes, words, icons, pictures and texts
    /// of fields on the levels it is in, but not what is typed in its own field, nor, to go `without` it, anything of
    /// its own.
    fn says(&self, layout: &Layout, at: usize, without: bool) -> Option<u64> {
        let own = at..layout.items.get(at)?.end;
        let stands = layout.stands(self).0;
        let around = stands.iter().filter(|stand| stand.holds(at)).flat_map(|&stand| layout.on(stand));
        let mut said = DefaultHasher::new();
        for (n, item) in around.filter(|(n, _)| !(without && own.contains(n))) {
            item.node.hash(&mut said);
            match &item.what {
                What::Text(text) => (text.icon.map(|icon| mem::discriminant(&icon)), &text.text).hash(&mut said),
                What::Icon(icon, _) => mem::discriminant(icon).hash(&mut said),
                What::Picture(picture) => picture.of.digest.hash(&mut said),
                What::Field(field) if !own.contains(&n) => {
                    let node = item.parent.and_then(|parent| layout.items.get(parent)?.node);
                    node.map_or(&*field.value, |node| self.text(node, &field.value)).hash(&mut said);
                }
                _ => {}
            }
        }
        Some(said.finish())
    }

    /// Moves the focus `to` a target, or to none, and keeps its place then.
    fn stays_on(&mut self, to: Option<Target>) {
        let place = self.place.take();
        self.focus_on(to);
        self.place = place;
    }

    /// The pill of the scroll the focus was in, if it has any and `layout` still has the
    /// scroll and it is of a collection, whose items come and go: the one down, if there is
    /// more there.
    fn pill_around(&self, layout: &Layout) -> Option<Target> {
        let node = self.around.filter(|_| self.focus.is_some())?;
        layout.items.iter().find(|item| item.what == What::Scroll && item.node == Some(node))?.slice?;
        let way = [Way::Down, Way::Up].into_iter().find(|&way| self.more(node, way))?;
        Some(Target { node, part: Part::Scroll(way) })
    }

    /// What opened what the focus was in, if the focus was in what is beside something and
    /// `layout` still has that; but if the app has the other there still, on one of `stands`, none.
    /// Nor if anything around it says something else, as it may be another by now: then the place
    /// alone is there, if it still is one.
    fn opener(&mut self, layout: &Layout, stands: &[Stand]) -> Option<Target> {
        let node = self.beside.filter(|_| self.focus.is_some())?;
        let at = layout.items.iter().position(|item| item.node == Some(node))?;
        let mut roots = stands.iter().filter_map(|stand| layout.items.get(stand.root?));
        if !self.any_opened() && roots.any(|root| root.parent == Some(at)) {
            return None;
        }
        let &Press { target, group, .. } = layout.presses_in(at..layout.items.get(at)?.end).next()?;
        if let Some(place) = &mut self.place {
            (place.target, place.group) = (target, group);
        }
        (self.any_opened() || self.says[1] == self.says(layout, at, true)).then_some(target)
    }

    /// Takes it that the focus is in the scroll that `layout` has around it, if any, and in
    /// what is beside something, and at its place among what can be pressed.
    pub(crate) fn drawn(&mut self, layout: &Layout) {
        let own = layout.presses_in(0..layout.items.len()).filter(|press| press.does == Does::System);
        self.own = own.map(|press| press.target.node).collect();
        let around = || self.focus.and_then(|focus| layout.place(focus)).into_iter().flat_map(|at| layout.around(at));
        let scroll = around().find(|item| item.what == What::Scroll).and_then(|item| item.node);
        let over = around().find(|item| item.over.is_some());
        let beside = over.filter(|over| matches!(over.over, Some(Over::Beside(_)))).and_then(|over| over.parent);
        (self.around, self.beside) = (scroll, beside.and_then(|at| layout.items.get(at)?.node));
        if let Some(target) = self.focus {
            let of = |at: Option<usize>, without| self.says(layout, at?, without);
            // From what the user opened, the focus goes back to what opened it.
            let at = beside.filter(|_| self.any_opened()).or_else(|| layout.place(target));
            self.says = [of(at, false), of(beside, true)];
            let live = layout.live(&layout.stands(self).0);
            let presses = || live.iter().filter_map(|(n, item)| Some((*n, item.press.as_ref()?)));
            self.place = presses().find(|(_, press)| press.target == target).map(|(n, press)| {
                let own = beside.and_then(|at| Some(at..layout.items.get(at)?.end)).unwrap_or(n..n + 1);
                let before = presses().take_while(|&(n, _)| n < own.start).last().map(|(_, press)| press.target);
                let after = presses().find(|&(n, _)| n >= own.end).map(|(_, press)| press.target);
                Place { target, group: press.group, before, after, drawn_in: layout.version }
            });
        }
        (self.moved, self.redraw) = (false, false);
    }

    /// Whether there is anything to [`report`](Self::report).
    pub fn is_due(&self) -> bool {
        self.focus_is_due()
            || self.text_due().is_some()
            || self.values.values().any(Given::is_due)
            || self.scrolls.values().any(|scroll| scroll.report().is_some())
    }

    /// A text that the app was not told, but not what the user looks for in what is open.
    fn text_due(&self) -> Option<(NodeId, &Given<String>)> {
        let mut texts = self.texts.iter().map(|(&node, given)| (node, given));
        texts.find(|&(node, given)| given.is_due() && !self.opened(node))
    }

    fn focus_is_due(&self) -> bool {
        self.lost || self.tells_focus() != self.told.node
    }

    /// The node that the focus is on, as far as the app is to know.
    fn tells_focus(&self) -> Option<NodeId> {
        self.focus.map(|target| target.node).filter(|node| !self.own.contains(node))
    }

    /// What the app is to know that it was not told, one thing at a time: what was typed, the
    /// node the focus is on, the value that a press there gave, and what shows of a collection
    /// it is to send more of.
    pub fn report(&self) -> Option<UiEvent> {
        let text = self.text_due().map(|(node, given)| UiEvent::Input { node, value: given.value.clone() });
        let focus = || self.focus_is_due().then(|| UiEvent::Focus { node: self.tells_focus() });
        let value = || {
            let ((node, name), given) = self.values.iter().find(|(_, given)| given.is_due())?;
            Some(UiEvent::Action { node: *node, name: name.clone(), value: given.value.clone() })
        };
        text.or_else(focus).or_else(value).or_else(|| self.scrolls.values().find_map(Scrolled::report))
    }

    /// Takes it that `event` was sent, as the event `sequence`, at a node of `layout`. A
    /// report is due again until it is.
    pub fn sent(&mut self, event: &UiEvent, sequence: u64, layout: &Layout) {
        let by = Sent { sequence, sent_in: layout.version };
        match event {
            UiEvent::Focus { node } => {
                (self.told, self.lost) = (Told { node: *node, by }, false);
            }
            UiEvent::Action { node, name, .. } => {
                if let Some(given) = self.values.get_mut(&(*node, name.clone())) {
                    given.sequence = Some(sequence);
                }
            }
            UiEvent::Input { node, .. } => {
                if let Some(given) = self.texts.get_mut(node) {
                    given.sequence = Some(sequence);
                }
            }
            &UiEvent::Scrolled { node, first, last, epoch, offset, follow, .. } => {
                let told = Seen { node, epoch, first, last, offset, follow };
                let scroll = self.scrolls.values_mut().find(|scroll| scroll.seen.is_some_and(|seen| seen.node == node));
                if let Some(scroll) = scroll {
                    scroll.told = Some((told, by));
                }
            }
            _ => {}
        }
    }
}

/// `value` as a number: what is on is 1, and off 0.
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(on) => Some(f64::from(u8::from(*on))),
        Value::Integer(value) => Some(i128::from(*value) as f64),
        Value::Float(value) => Some(value.get()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Document, Patch};
    use s4_rui::{
        Id, ListItem, Node,
        spatial::{cuboid_at, volume},
        view,
    };

    use super::*;
    use crate::{Key, layout::What, view::testing::*};

    /// What the user gave a node is reported until it is sent, and stays while the app has not
    /// had it and the node means the same, by each of the node's actions.
    #[test]
    fn what_was_given_stays_until_the_app_answers() {
        let document = document(view::column().child(view::switch("on", false, |_| ())));
        let node = document.root.children[0].id;
        for (id, revision, input_ack, stay) in [
            (1, 1, 0, [true, true]),
            (1, 1, 3, [false, true]),
            (1, 1, 4, [false, false]),
            (1, 2, 0, [false, false]),
            (2, 1, 0, [false, false]),
        ] {
            let mut kept = Kept::default();
            for (name, sequence) in [("a", 3), ("b", 4)] {
                let event = UiEvent::Action { node, name: Identifier::new(name).unwrap(), value: 1u64.into() };
                assert_eq!(kept.give(event.clone(), Version { document: 1, revision: 1 }), None);
                kept.settle(&stored(&document, 1, 2));
                assert_eq!(kept.report().as_ref(), Some(&event), "not sent, so not answered");
                kept.sent(&event, sequence, &laid_out(&document));
                assert_eq!(kept.report(), None);
            }
            kept.redraw = false;
            kept.settle(&stored(&Document { document: id, ..document.clone() }, revision, input_ack));
            let shown = ["a", "b"].map(|by| {
                kept.value(&Item { value: Some((by, None)), ..Item::new(Some(node), What::Scroll) }).unwrap()
            });
            assert_eq!(shown, stay.map(|stays| stays.then_some(1.0)), "{id} {revision} {input_ack}");
            assert_eq!(kept.changed(), stay != [true, true]);
        }
    }

    /// A choice still waiting for room stays as the select it was made in closes, and as the app
    /// only answers something else. It is dropped as a document comes that changes anything, or
    /// if it was made since, as that is drawn, whether a dialog opens in it or the user is
    /// typing; and what they typed waits on.
    #[test]
    fn a_value_not_sent_goes_as_the_document_changes() {
        let page = || {
            let select = view::select(["a", "b"], 0, false, |_| ());
            view::column().child(select).child(view::field("", |_| ()))
        };
        let ask = view::dialog().header(view::text("c")).on_dismiss(()).build();
        let [before, plain, asks] = [page(), page(), page().child(ask)].map(document);
        let (layout, [select, field]) = (laid_out(&before), [0, 1].map(|n| before.root.children[n].id));
        let mut answered = stored(&before, 1, 0);
        let answer = Patch { document: 1, base_revision: 1, revision: 2, input_ack: 1, ops: vec![], focus: None };
        answered.apply(&answer).unwrap();
        let cases = [&plain, &asks].into_iter().flat_map(|next| [(next, false), (next, true)]);
        for ((next, types), since) in cases.flat_map(|case| [(case, false), (case, true)]) {
            let (next, mut kept) = (Document { revision: 3, ..next.clone() }, Kept::default());
            typed(&layout, &mut kept, &[Key::Tab, Key::Enter, Key::Down, Key::Enter]);
            assert!(!kept.any_opened());
            if types {
                typed(&layout, &mut kept, &[Key::Tab, Key::Char('d')]);
            }
            kept.settle(&answered);
            assert_eq!(layout.value(select, &kept), Some(1.0));
            if !since {
                kept.received(&stored(&next, 3, 1));
                assert_eq!(layout.value(select, &kept), Some(0.0));
            }
            let next = laid_out(&next);
            next.draw(&mut kept);
            assert_eq!(next.value(select, &kept), Some(0.0));
            assert_eq!(kept.text(field, ""), if types { "d" } else { "" });
        }
    }

    /// A value stepped, or a choice made, several times before there is room to tell of it, or
    /// before the app answers, goes on from what shows, is told as it is last, and shows until
    /// the last is answered.
    #[test]
    fn what_is_given_again_goes_on_from_the_last() {
        let three = || vec!["a", "b", "c"];
        let kinds: [(Node<()>, [usize; 4], [f64; 4]); 6] = [
            (view::slider(0.0, 9.0, 1.0, 1.0, |_| ()), [1, 1, 1, 0], [2.0, 3.0, 4.0, 3.0]),
            (view::rating(5, 1, |_| ()), [1, 1, 1, 0], [2.0, 3.0, 4.0, 3.0]),
            (view::radio(three(), 1, |_| ()).into(), [0, 2, 0, 2], [0.0, 2.0, 0.0, 2.0]),
            (view::segmented(three(), 1, |_| ()).into(), [0, 2, 0, 2], [0.0, 2.0, 0.0, 2.0]),
            (view::tabs(three(), 1, view::text("d"), |_| ()).into(), [0, 2, 0, 2], [0.0, 2.0, 0.0, 2.0]),
            (view::pagination(9, 4, |_| ()).into(), [0, 0, 0, 0], [3.0, 2.0, 1.0, 0.0]),
        ];
        for (root, presses, values) in kinds {
            let document = document(view::column().child(root));
            let (layout, node) = (laid_out(&document), document.root.children[0].id);
            let mut kept = Kept::default();
            let press = |kept: &mut Kept, n: usize| {
                let view = layout.draw(kept);
                kept.focus_on(Some(view.targets()[presses[n]].0));
                assert_eq!(layout.key(&view, kept, Key::Enter), None);
                assert_eq!(layout.value(node, kept), Some(values[n]), "{node:?} {n}");
            };
            // What is told but the focus, as the event `sequence`.
            let tell = |kept: &mut Kept, sequence| {
                let mut told = Vec::new();
                while let Some(event) = kept.report() {
                    kept.sent(&event, sequence, &layout);
                    if let UiEvent::Action { value, .. } = event {
                        told.extend(number(&value));
                    }
                }
                told
            };
            [0, 1, 2].into_iter().for_each(|n| press(&mut kept, n));
            assert_eq!(tell(&mut kept, 1), [values[2]]);
            press(&mut kept, 3);
            kept.settle(&stored(&document, 1, 1));
            assert_eq!(layout.value(node, &kept), Some(values[3]), "the last is not answered");
            assert_eq!(tell(&mut kept, 2), [values[3]]);
            kept.settle(&stored(&document, 1, 2));
            assert_eq!(layout.value(node, &kept), layout.value(node, &Kept::default()));
        }
    }

    /// The app is told of the focus once it is on another node, and until the report is
    /// sent; and again if the node changed before the app had it, as it drops it then.
    #[test]
    fn the_focus_is_told_until_the_app_has_it() {
        let list = view::list(["a", "b"].map(ListItem::new).to_vec(), |_| ()).build();
        let document = document(view::column().button("on", ()).child(list));
        let mut kept = Kept::default();
        let layout = laid_out(&document);
        let view = layout.draw(&mut kept);
        let &[(button, _), (first, _), (second, _)] = view.targets() else { panic!("{view:?}") };
        assert_eq!(kept.report(), None);
        kept.focus_on(Some(first));
        let on_list = Some(UiEvent::Focus { node: Some(first.node) });
        assert_eq!([kept.report(), kept.report()], [on_list.clone(), on_list.clone()], "no room for it");
        let sent = |kept: &mut Kept, sequence| {
            kept.sent(&kept.report().unwrap(), sequence, &layout);
            assert_eq!(kept.report(), None);
        };
        sent(&mut kept, 5);
        kept.focus_on(Some(second));
        assert_eq!(kept.report(), None, "the same list");
        kept.received(&stored(&document, 1, 4));
        assert_eq!(kept.report(), None, "on its way");
        kept.received(&stored(&document, 2, 4));
        assert_eq!(kept.report(), on_list, "dropped");
        sent(&mut kept, 6);
        kept.received(&stored(&document, 3, 6));
        assert_eq!(kept.report(), None, "the app had it, and changed the list since");
        kept.focus_on(Some(button));
        sent(&mut kept, 7);
        kept.focus_on(None);
        assert_eq!(kept.report(), Some(UiEvent::Focus { node: None }));
    }

    /// The app is not told that the focus is where it asked, but it is of the target there,
    /// if that is another node, and that a target is gone.
    #[test]
    fn the_app_is_told_only_what_it_does_not_know() {
        let tree = |disabled| {
            let bar = view::row().button("a", ()).child(view::button("b", ()).selected(true));
            let column = view::column().child(bar.navigation_composite("bar").unwrap());
            document(column.child(view::button("c", ()).disabled(disabled)))
        };
        let node = |label| around(&laid_out(&tree(false)), label).node;
        let mut kept = Kept::default();
        let mut told = |focus, disabled| {
            let layout = laid_out(&Document { focus, ..tree(disabled) });
            layout.draw(&mut kept);
            let report = kept.report();
            report.iter().for_each(|event| kept.sent(event, 1, &layout));
            (kept.focus().map(|target| target.node), report)
        };
        assert_eq!(told(node("c"), false), (node("c"), None));
        let bar = tree(false).root.children[0].id;
        assert_eq!(told(Some(bar), false), (node("b"), Some(UiEvent::Focus { node: node("b") })));
        assert_eq!(told(node("c"), false), (node("c"), None));
        assert_eq!(told(node("c"), true), (None, Some(UiEvent::Focus { node: None })));
    }

    /// The label of what has the focus in `layout`, as `kept` has it once that is drawn.
    fn on(layout: &Layout, kept: &mut Kept) -> Option<String> {
        layout.draw(kept);
        let at = layout.place(kept.focus()?)?;
        let mut inside = layout.items[at..layout.items[at].end].iter();
        inside.find_map(|item| item.what.text().map(|text| text.text.to_string()))
    }

    /// `kept` of someone who went by keys to `label` in `document`.
    fn gone_to(document: &Document, label: &str) -> Kept {
        let (layout, mut kept) = (laid_out(document), Kept::default());
        typed(&layout, &mut kept, &[Key::Tab]);
        kept.focus_on(around(&layout, label).target());
        layout.draw(&mut kept);
        kept
    }

    /// `next` as it comes after `document`, in the order the shell goes by, drawn.
    fn comes(document: &Document, next: &Document, kept: &mut Kept) -> Layout {
        comes_to(&mut stored(document, 1, 0), next, kept)
    }

    /// The same, after the last of `documents`.
    fn comes_to(documents: &mut DocumentStore, next: &Document, kept: &mut Kept) -> Layout {
        let next = Document { revision: documents.document().unwrap().revision + 1, ..next.clone() };
        documents.adopt(next.clone()).unwrap();
        kept.received(documents);
        kept.settle(documents);
        let layout = laid_out(&next);
        layout.draw(kept);
        layout
    }

    /// A page with these buttons, each with whether it is switched off, two of them in a bar.
    fn page(composite: bool, [top, less, more, end]: [(&'static str, bool); 4]) -> Document {
        let button = |(label, off): (&str, bool)| view::button(label.to_string(), ()).disabled(off);
        let bar = view::row().child(button(less)).child(button(more));
        let bar = if composite { bar.navigation_composite("bar").unwrap() } else { bar };
        document(view::column().child(button(top)).child(bar).child(button(end)))
    }

    /// Once a button is switched off nothing has the focus, so Enter presses nothing, and Tab, Shift+Tab and the
    /// arrows go on from its place: to the one beside it, though that comes on only then.
    #[test]
    fn the_keys_go_on_from_a_button_that_is_switched_off() {
        for composite in [false, true] {
            let before = page(composite, [("top", false), ("less", false), ("more", true), ("end", false)]);
            let after = page(composite, [("top", false), ("less", true), ("more", false), ("end", false)]);
            for (keys, to) in [
                (&[Key::Tab][..], "more"),
                (&[Key::Enter, Key::Space, Key::Enter, Key::Tab], "more"),
                (&[Key::PageDown, Key::Tab, Key::Tab], "end"),
                (&[Key::Right], "more"),
                (&[Key::BackTab], "top"),
                (&[Key::Left], "top"),
            ] {
                let mut kept = gone_to(&before, "less");
                let after = comes(&before, &after, &mut kept);
                assert_eq!(kept.focus(), None);
                typed(&after, &mut kept, keys);
                assert_eq!(on(&after, &mut kept).as_deref(), Some(to), "{composite} {keys:?}");
            }
        }
        let all = page(false, ["top", "less", "more", "end"].map(|label| (label, false)));
        let off = page(false, ["top", "less", "more", "end"].map(|label| (label, label == "end")));
        let mut kept = gone_to(&all, "end");
        let off = comes(&all, &off, &mut kept);
        typed(&off, &mut kept, &[Key::Tab]);
        assert_eq!(on(&off, &mut kept).as_deref(), Some("top"), "round to the first");
    }

    /// Nothing has the focus once anything is there again, be it the same or another, so Enter presses nothing: one
    /// Tab goes to it.
    #[test]
    fn the_focus_does_not_come_back_by_itself() {
        let bar = |label, off| page(false, [("top", false), (label, off), ("cancel", false), ("end", false)]);
        let alone =
            |label: &str, off| document(view::column().child(view::button(label.to_string(), ()).disabled(off)));
        let rows = |labels: &[&'static str]| {
            let rows = labels.iter().copied().map(ListItem::new).collect();
            document(view::column().child(view::list(rows, |_| ()).build()).button("end", ()))
        };
        for ([first, then, last], from, to) in [
            ([bar("join", false), bar("joining", true), bar("join", false)], "join", "join"),
            ([bar("join", false), bar("joining", true), bar("forget", false)], "join", "forget"),
            ([alone("join", false), alone("joining", true), alone("join", false)], "join", "join"),
            ([rows(&["a", "b"]), rows(&["a"]), rows(&["a", "c"])], "b", "c"),
        ] {
            let mut kept = gone_to(&first, from);
            comes(&first, &then, &mut kept);
            let last = comes(&then, &last, &mut kept);
            typed(&last, &mut kept, &[Key::Enter, Key::Space]);
            assert_eq!(kept.focus(), None, "{from} {to}");
            typed(&last, &mut kept, &[Key::Tab]);
            assert_eq!(on(&last, &mut kept).as_deref(), Some(to));
        }
    }

    /// From a row that went, the keys go on to those left, or to what comes after the list; and from a field, typed
    /// in or not, to what is beside it, where nothing that was typed goes.
    #[test]
    fn the_keys_go_on_from_what_went() {
        let rows = |count: usize| {
            let rows = ["a", "b", "c"][..count].iter().copied().map(ListItem::new).collect();
            document(view::column().child(view::list(rows, |_| ()).build()).button("end", ()))
        };
        for (left, key, to) in [(2, Key::Up, "b"), (2, Key::Tab, "end"), (0, Key::Tab, "end")] {
            let mut kept = gone_to(&rows(3), "c");
            let layout = comes(&rows(3), &rows(left), &mut kept);
            assert_eq!(kept.focus(), None);
            typed(&layout, &mut kept, &[key]);
            assert_eq!(on(&layout, &mut kept).as_deref(), Some(to), "{left} {key:?}");
        }

        let with = document(view::column().button("a", ()).child(view::field("", |_| ())).button("b", ()));
        let without = document(view::column().button("a", ()).button("b", ()));
        for typed_in in [&[Key::Tab, Key::Tab][..], &[Key::Tab, Key::Tab, Key::Space]] {
            let (layout, mut kept) = (laid_out(&with), Kept::default());
            typed(&layout, &mut kept, typed_in);
            let layout = comes(&with, &without, &mut kept);
            assert_eq!(kept.focus(), None);
            typed(&layout, &mut kept, &[Key::Tab]);
            assert_eq!(on(&layout, &mut kept).as_deref(), Some("b"), "{typed_in:?}");
            assert!(!kept.typing());
        }
    }

    /// On another page the keys start anew, though it has the ids of the one before; and so they do in another
    /// document, or once the app puts the focus elsewhere.
    #[test]
    fn the_keys_start_anew_on_another_page() {
        let garden = document(view::column().button("beds", ()).button("sow", ()).child(view::field("", |_| ())));
        let tools = document(view::column().button("rake", ()).button("hoe", ()).child(view::row().button("mow", ())));
        let (layout, mut kept) = (laid_out(&garden), Kept::default());
        typed(&layout, &mut kept, &[Key::Tab, Key::BackTab]);
        let tools = comes(&garden, &tools, &mut kept);
        typed(&tools, &mut kept, &[Key::Tab]);
        assert_eq!(on(&tools, &mut kept).as_deref(), Some("rake"));
        // One switched off that has the id of the target is not its place either.
        let page_of = |labels: [&'static str; 4], off| page(false, labels.map(|label| (label, label == off)));
        let garden = page_of(["beds", "sow", "dig", "end"], "");
        let mut kept = gone_to(&garden, "sow");
        let tools = comes(&garden, &page_of(["rake", "hoe", "mow", "last"], "hoe"), &mut kept);
        typed(&tools, &mut kept, &[Key::Tab]);
        assert_eq!(on(&tools, &mut kept).as_deref(), Some("rake"));
        // Nor is what has the id of what opened a popover, if a press in that led there.
        let page_of = |[top, more, end]: [&str; 3], open: bool| {
            let popover = view::popover(view::button(more.to_string(), ()));
            let popover = if open { popover.content(view::button("go", ())) } else { popover };
            document(view::column().button(top.to_string(), ()).child(popover.build()).button(end.to_string(), ()))
        };
        let garden = page_of(["beds", "sow", "dig"], true);
        let mut kept = gone_to(&garden, "go");
        let tools = comes(&garden, &page_of(["rake", "hoe", "mow"], false), &mut kept);
        typed(&tools, &mut kept, &[Key::Tab]);
        assert_eq!(on(&tools, &mut kept).as_deref(), Some("rake"));
        let [all, off] =
            [false, true].map(|off| page(false, [("top", false), ("less", false), ("more", off), ("end", false)]));
        let mut kept = gone_to(&all, "more");
        let off = laid_out(&Document { document: 2, ..off });
        assert_eq!(on(&off, &mut kept), None);
        typed(&off, &mut kept, &[Key::Tab]);
        assert_eq!(on(&off, &mut kept).as_deref(), Some("top"));
    }

    /// A dialog that closes gives the focus back in a page that says what it did, and so does a popover to what opened
    /// it. Else nothing has it, and Tab goes on from its place.
    #[test]
    fn the_focus_is_back_only_in_the_same_page() {
        let page = |rows: &[&str], asks: Option<bool>, toast: bool| {
            let row = |name: &&str| {
                let open = asks == Some(false) && *name == "elm";
                let popover = view::popover(view::button("more", ()));
                let popover = if open { popover.content(view::button("sure", ())) } else { popover };
                view::row().text(name.to_string()).button("delete", ()).child(popover.build())
            };
            let page = rows.iter().map(row).fold(view::column(), |page, row| page.child(row)).button("end", ());
            let page = if toast { page.child(view::toast(view::text("Done")).build()) } else { page };
            let dialog = || view::dialog().body(view::button("sure", ())).build();
            document(if asks == Some(true) { page.child(dialog()) } else { page })
        };
        let rows = &["oak", "elm", "ash"][..];
        for (dialog, rows, after, toast, back) in [
            (true, rows, rows, false, true),
            (true, rows, rows, true, true),
            (true, rows, &["oak", "ash"][..], false, false),
            (true, rows, &["oak", "ash", "yew"], false, false),
            (true, &["elm", "elm", "elm"], &["elm", "elm"], false, false),
            (false, rows, rows, false, true),
            (false, rows, &["oak", "ash"], false, false),
        ] {
            let (before, over) = (page(rows, None, false), page(rows, Some(dialog), false));
            let (mut documents, mut kept) = (stored(&before, 1, 0), Kept::default());
            let layout = laid_out(&before);
            typed(&layout, &mut kept, &[Key::Tab; 3]);
            if !dialog {
                typed(&layout, &mut kept, &[Key::Tab]);
            }
            let from = kept.focus();
            let over = comes_to(&mut documents, &over, &mut kept);
            kept.focus_on(around(&over, "sure").target());
            over.draw(&mut kept);
            let after = comes_to(&mut documents, &page(after, None, toast), &mut kept);
            assert_eq!(kept.focus(), from.filter(|_| back), "{dialog} {rows:?} {toast}");
            if !back {
                typed(&after, &mut kept, &[Key::Enter, Key::Tab]);
                assert_eq!(on(&after, &mut kept).as_deref(), Some(if dialog { "delete" } else { "more" }));
            }
        }
    }

    /// What a page shows but does not say is as it likes: a world in it, progress, what is ticked, and what the opener
    /// of a popover says of the choice made there. But another word beside the opener is a change.
    #[test]
    fn the_focus_is_back_though_what_moves_has_moved() {
        let page = |later: bool, colour: &str, beside: &str, asks: Option<bool>| {
            let sure = || view::button("sure", ());
            let cuboid = |n: u64| cuboid_at(Id::root("cuboid").key(n), [1.0; 3], n as u32);
            let world = volume([1.0 + f32::from(later); 3]).width_units(4.0).height_units(2.0);
            let world = world.cuboids((0..if later { 3 } else { 1 }).map(cuboid)).build();
            let popover = view::popover(view::button(colour.to_string(), ()));
            let popover = if asks == Some(false) { popover.content(sure()) } else { popover };
            let page = view::column().child(world).child(view::progress(Some(if later { 0.5 } else { 0.1 })));
            let page = page.child(view::checkbox("Water", later, |_| ())).text(beside.to_string());
            let page = page.child(popover.build());
            document(if asks == Some(true) { page.child(view::dialog().body(sure()).build()) } else { page })
        };
        for (dialog, colour, beside, back) in [
            (true, "clay", "Pot", true),
            (true, "sand", "Pot", false),
            (false, "sand", "Pot", true),
            (false, "clay", "Tray", false),
        ] {
            let before = page(false, "clay", "Pot", None);
            let (mut documents, mut kept) = (stored(&before, 1, 0), gone_to(&before, "clay"));
            let from = kept.focus();
            let over = comes_to(&mut documents, &page(false, "clay", "Pot", Some(dialog)), &mut kept);
            kept.focus_on(around(&over, "sure").target());
            over.draw(&mut kept);
            let after = comes_to(&mut documents, &page(true, colour, beside, None), &mut kept);
            assert_eq!(kept.focus(), from.filter(|_| back), "{dialog} {colour} {beside}");
            if !back {
                typed(&after, &mut kept, &[Key::Tab]);
                assert_eq!(on(&after, &mut kept).as_deref(), Some(colour));
            }
        }
    }

    /// From any choice in a popover that closes as something else in the page changes, Tab goes to what opened it,
    /// whether that shows the choice or not; and so it does once a dialog that came from there closes with it.
    #[test]
    fn tab_goes_to_what_opened_a_popover() {
        let page = |clock: &str, choice: &str, open: bool, asks: bool| {
            let choices = ["one", "two", "three"].map(|label| view::button(label, ()));
            let popover = view::popover(view::button(choice.to_string(), ()));
            let choices = choices.into_iter().fold(view::column(), |choices, one| choices.child(one));
            let popover = if open { popover.content(choices) } else { popover };
            let page =
                view::column().text(clock.to_string()).button("top", ()).child(popover.build()).button("end", ());
            document(if asks { page.child(view::dialog().body(view::button("sure", ())).build()) } else { page })
        };
        for from in ["one", "two", "three"] {
            for (choice, asks) in [("none", false), ("new", false), ("none", true), ("new", true)] {
                let before = page("10:00", "none", true, false);
                let (mut documents, mut kept) = (stored(&before, 1, 0), gone_to(&before, from));
                if asks {
                    comes_to(&mut documents, &page("10:00", "none", true, true), &mut kept);
                    assert!(kept.focus().is_some());
                }
                let after = comes_to(&mut documents, &page("10:01", choice, false, false), &mut kept);
                assert_eq!(kept.focus(), None, "{from} {choice} {asks}");
                typed(&after, &mut kept, &[Key::Enter, Key::Tab]);
                assert_eq!(on(&after, &mut kept).as_deref(), Some(choice), "{from} {asks}");
            }
        }
    }

    /// If the app puts the focus on what cannot have it, the place stays where it was.
    #[test]
    fn the_place_stays_if_the_app_asks_for_what_takes_no_focus() {
        let before = page(false, ["top", "less", "more", "end"].map(|label| (label, false)));
        let mut kept = gone_to(&before, "less");
        let after = page(false, [("top", false), ("less", true), ("more", false), ("end", true)]);
        let focus = around(&laid_out(&after), "end").node;
        let after = comes(&before, &Document { focus, ..after }, &mut kept);
        assert_eq!(kept.focus(), None);
        typed(&after, &mut kept, &[Key::Tab]);
        assert_eq!(on(&after, &mut kept).as_deref(), Some("more"));
    }

    /// In a dialog, or a popover that stays, nothing has the focus either, and the keys go on in it.
    #[test]
    fn the_keys_go_on_in_what_is_over_the_rest() {
        let content = |off| view::column().child(view::button("join", ()).disabled(off)).button("cancel", ());
        let dialog = |off| view::dialog().body(content(off)).build();
        let popover = |off| view::popover(view::button("open", ())).content(content(off)).build();
        let page = |over: Node<()>| document(view::column().button("under", ()).child(over));
        for [all, off] in [[dialog(false), dialog(true)], [popover(false), popover(true)]] {
            let [all, off] = [all, off].map(page);
            let mut kept = Kept::default();
            laid_out(&all).draw(&mut kept);
            typed(&laid_out(&all), &mut kept, &[Key::Tab]);
            kept.focus_on(around(&laid_out(&all), "join").target());
            laid_out(&all).draw(&mut kept);
            let off = comes(&all, &off, &mut kept);
            assert_eq!(kept.focus(), None);
            typed(&off, &mut kept, &[Key::Tab]);
            assert_eq!(on(&off, &mut kept).as_deref(), Some("cancel"));
        }
    }
}
