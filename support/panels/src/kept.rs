//! What the renderer keeps of a view from one layout of its document to the next: where
//! the user is in it. The layout is what the app says, and this is what the user does with
//! it, which changes how the layout is drawn, never the layout.
//!
//! It is kept by node. A node's id is its place unless its app keys it, so after an item
//! before it goes, it may name the next one: the focus's ring shows where the focus is.
//! The focus and the scrolls stay all the same while the node's meaning, its generation,
//! changes, as a button's does when a press changes its label, and a list's when it gains
//! a row. A value the user gave a node is another thing: it stays no longer than the node
//! means the same.

use std::{collections::BTreeMap, mem};

use s4_protocol::{DocumentStore, Identifier, NodeId, UiEvent, Value};

use crate::{
    Part, Target, Way,
    layout::{Item, Layout, What, first},
    over::Over,
};

/// What is kept of one view; see [`Layout::draw`] and [`Layout::key`].
#[derive(Debug, Default)]
pub struct Kept {
    focus: Option<Target>,
    /// The scroll it was in, if any, as the view was last drawn, and what it was beside.
    around: Option<NodeId>,
    beside: Option<NodeId>,
    /// The target the user looks at, if any.
    gazed: Option<Target>,
    /// The node the document last put the focus on, and where the app was last told it is,
    /// or asked it to be; and whether that may not have reached it.
    asked: Option<NodeId>,
    told: Told,
    lost: bool,
    /// Whether the focus moved since the view was last drawn.
    moved: bool,
    /// The node beside which the user has something open, as a menu, for the focus to be in.
    open: Option<NodeId>,
    /// What was over all else as last drawn, and the target the focus was on before.
    over_all: Option<NodeId>,
    before: Option<Target>,
    /// Where each scroll is, by node.
    pub(crate) scrolls: BTreeMap<NodeId, Scrolled>,
    /// The value the user last gave each node by each of its actions, until the app answers.
    values: BTreeMap<(NodeId, Identifier), (f64, Sent)>,
    /// Whether one was given, or answered, or a scroll scrolled, or something opened or
    /// closed, since the view was last drawn.
    pub(crate) redraw: bool,
}

/// The node the app was told the focus is on, and by what.
#[derive(Debug, Default)]
struct Told {
    node: Option<NodeId>,
    by: Sent,
}

/// An event sent at a node, by its number, and what the node meant then.
#[derive(Debug, Default)]
pub(crate) struct Sent {
    sequence: u64,
    meant: Option<(u64, u64)>,
}

impl Sent {
    fn new(sequence: u64, node: Option<NodeId>, documents: &DocumentStore) -> Sent {
        Sent { sequence, meant: meaning(node, documents) }
    }

    /// Whether the app had not had it when it sent the newest of `documents`.
    fn waits(&self, documents: &DocumentStore) -> bool {
        self.sequence > documents.document().map_or(0, |document| document.input_ack)
    }

    /// Whether `node`, that it was sent at, means the same in `documents`. The app drops it
    /// as stale if not.
    fn holds(&self, node: Option<NodeId>, documents: &DocumentStore) -> bool {
        self.meant == meaning(node, documents)
    }
}

/// What `node` means in `documents`: the document it is of, and its generation there.
fn meaning(node: Option<NodeId>, documents: &DocumentStore) -> Option<(u64, u64)> {
    Some((documents.document()?.document, documents.generation(node?)?))
}

/// Where a scroll is, and what shows in it, as last drawn.
#[derive(Debug, Default)]
pub(crate) struct Scrolled {
    /// Which of what is right in it is at its top, or of its collection, and how many pixels
    /// of that are past.
    pub item: u64,
    pub past: f64,
    /// The row it has selected, which it showed once it was.
    pub selected: Option<u64>,
    /// Whether there is more above, and below.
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
}

impl Seen {
    /// Whether the items are the same.
    fn is(&self, other: &Seen) -> bool {
        (self.node, self.epoch, self.first, self.last) == (other.node, other.epoch, other.first, other.last)
    }
}

impl Scrolled {
    /// What the app is to be told of it.
    fn report(&self) -> Option<UiEvent> {
        let seen = self.seen.filter(|seen| !self.told.as_ref().is_some_and(|(told, _)| told.is(seen)))?;
        let Seen { node, epoch, first, last, offset } = seen;
        Some(UiEvent::Scrolled { node, item: first, offset, follow: false, first, last, epoch })
    }
}

impl Kept {
    /// The target the user is on, if any.
    pub fn focus(&self) -> Option<Target> {
        self.focus
    }

    /// Moves the focus `to` a target, or to none; out of what is open, it closes that.
    pub fn focus_on(&mut self, to: Option<Target>) {
        if self.focus != to {
            (self.focus, self.moved) = (to, true);
            if !to.is_some_and(|to| self.holds(to)) {
                self.open = None;
            }
        }
    }

    /// Moves the focus to the target the gaze rests `on`, unless that is out of what is open.
    pub fn rest_on(&mut self, on: Target) {
        if self.open.is_none() || self.holds(on) {
            self.focus_on(Some(on));
        }
    }

    /// Whether the scrolls are to show the focus as the view is drawn: it moved, and not to
    /// what the user looks at, where another would come under the gaze.
    pub(crate) fn reveals(&self) -> bool {
        self.moved && self.focus != self.gazed
    }

    /// Takes it that the user looks `at` a target, or at none.
    pub fn look_at(&mut self, at: Option<Target>) {
        if self.gazed != at {
            // A pill that goes no further goes once it is not looked at.
            self.redraw |= self.gazed.is_some_and(|was| self.is_spent(was));
            self.gazed = at;
        }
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
    pub(crate) fn holds(&self, target: Target) -> bool {
        self.opened(target.node) && target.part != Part::Whole
    }

    /// Opens what is beside `node`, and closes what was open.
    pub(crate) fn open(&mut self, node: NodeId) {
        self.close();
        (self.open, self.redraw) = (Some(node), true);
    }

    /// Closes what is open, if anything: the focus goes back from there to what opened it.
    pub(crate) fn close(&mut self) {
        let Some(node) = self.open.take() else { return };
        self.redraw = true;
        if self.focus.is_some_and(|focus| focus.node == node) {
            self.focus_on(Some(Target { node, part: Part::Whole }));
        }
    }

    /// The value `item` has, if its node takes one: what the user gave it, until the app
    /// answers, or else what it is in the document, if any.
    pub(crate) fn value(&self, item: &Item) -> Option<Option<f64>> {
        let ((by, value), node) = (item.value?, item.node?);
        let given = self.values.iter().find(|((at, name), _)| *at == node && name.as_str() == by);
        Some(given.map(|(_, &(given, _))| given).or(value))
    }

    /// Drops the values the app has answered by now, as `documents` has it: whether it
    /// took one or not is in its document. To be called with the document laid out last, as
    /// one not laid out yet would show the value from before for a moment.
    pub fn settle(&mut self, documents: &DocumentStore) {
        let count = self.values.len();
        self.values.retain(|&(node, _), (_, by)| by.waits(documents) && by.holds(Some(node), documents));
        self.redraw |= self.values.len() != count;
    }

    /// Whether the scroll `node` has more `way`.
    pub(crate) fn more(&self, node: NodeId, way: Way) -> bool {
        let [above, below] = self.scrolls.get(&node).map(|scroll| scroll.more).unwrap_or_default();
        match way {
            Way::Up => above,
            Way::Down => below,
        }
    }

    /// Scrolls the scroll `node` that `way`, `by` so many pixels, if it has more there.
    pub(crate) fn scroll_by(&mut self, node: NodeId, way: Way, by: f64) {
        if self.more(node, way)
            && let Some(scroll) = self.scrolls.get_mut(&node)
        {
            scroll.past += match way {
                Way::Up => -by,
                Way::Down => by,
            };
            self.redraw = true;
        }
    }

    /// Takes it that the app's newest document is `documents`'. One that has the node of a
    /// report changed, and does not say yet that the app has the report, was sent before the
    /// app had it: it drops the report then, as stale.
    pub fn received(&mut self, documents: &DocumentStore) {
        let lost = |by: &Sent, node| by.waits(documents) && !by.holds(node, documents);
        self.lost |= lost(&self.told.by, self.told.node);
        for scroll in self.scrolls.values_mut() {
            scroll.told.take_if(|(seen, by)| lost(by, Some(seen.node)));
        }
    }

    /// Goes on with `layout`, a newer one of the view: the focus is where the document
    /// says once it moves it to a node, and else stays on its target while the user can get
    /// at it there; and then with the collection it was in ([`Kept::pill_around`]), or on
    /// what opened what it was in. Once something is over all else, what was open closes, and
    /// the focus goes in that, to the first target, its close; and once nothing is, back to
    /// where it was. The app is not told of what it asked for, but of what came of it
    /// otherwise.
    pub(crate) fn go_on(&mut self, layout: &Layout) {
        let stands = layout.stands(self).0;
        let (over_all, on_it) = layout.over_all(&stands).unzip();
        let changes = over_all != mem::replace(&mut self.over_all, over_all);
        if changes {
            self.close();
        }
        let asks = layout.asked.is_some() && layout.asked != self.asked;
        self.asked = layout.asked;
        let to = match layout.asked.filter(|_| asks) {
            Some(node) => {
                (self.told, self.lost) = (Told { node: Some(node), ..Told::default() }, false);
                layout.entry(node, self)
            }
            None => {
                let still = self.focus.filter(|&target| layout.place(target).is_some());
                still.or_else(|| self.pill_around(layout)).or_else(|| self.opener(layout))
            }
        };
        let live = layout.live(&stands);
        let here = |target: &Target| live.iter().any(|item| item.is(*target));
        let mut to = to.filter(here);
        if changes {
            let before = self.before.take().or(self.focus);
            to = to.or_else(|| match over_all {
                Some(_) => first(layout.presses_in(on_it?).filter(|press| here(&press.target))),
                None => before.filter(here),
            });
            self.before = before.filter(|_| over_all.is_some());
        }
        self.focus_on(to);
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
    /// `layout` still has that.
    fn opener(&self, layout: &Layout) -> Option<Target> {
        let node = self.beside.filter(|_| self.focus.is_some())?;
        let at = layout.items.iter().position(|item| item.node == Some(node))?;
        Some(layout.presses_in(at..layout.items.get(at)?.end).next()?.target)
    }

    /// Takes it that the focus is in the scroll that `layout` has around it, if any, and in
    /// what is beside something.
    pub(crate) fn drawn(&mut self, layout: &Layout) {
        let around = || self.focus.and_then(|focus| layout.place(focus)).into_iter().flat_map(|at| layout.around(at));
        let scroll = around().find(|item| item.what == What::Scroll).and_then(|item| item.node);
        let over = around().find(|item| item.over.is_some());
        let beside = over.filter(|over| matches!(over.over, Some(Over::Beside(_)))).and_then(|over| over.parent);
        (self.around, self.beside) = (scroll, beside.and_then(|at| layout.items.get(at)?.node));
        (self.moved, self.redraw) = (false, false);
    }

    /// What the app is to know that it was not told, one thing at a time: the node the
    /// focus is on, or what shows of a collection it is to send more of.
    pub fn report(&self) -> Option<UiEvent> {
        let node = self.focus.map(|target| target.node);
        let focus = (self.lost || node != self.told.node).then_some(UiEvent::Focus { node });
        focus.or_else(|| self.scrolls.values().find_map(Scrolled::report))
    }

    /// Takes it that `event` was sent, as the event `sequence`, at a node of `documents`: a
    /// value it gives shows from now. A report is due again until it is.
    pub fn sent(&mut self, event: &UiEvent, sequence: u64, documents: &DocumentStore) {
        match event {
            UiEvent::Focus { node } => {
                (self.told, self.lost) = (Told { node: *node, by: Sent::new(sequence, *node, documents) }, false);
            }
            UiEvent::Action { node, name, value } => {
                let Some(value) = number(value) else { return };
                self.values.insert((*node, name.clone()), (value, Sent::new(sequence, Some(*node), documents)));
                self.redraw = true;
            }
            &UiEvent::Scrolled { node, first, last, epoch, offset, .. } => {
                let told = Seen { node, epoch, first, last, offset };
                let scroll = self.scrolls.values_mut().find(|scroll| scroll.seen.is_some_and(|seen| seen.node == node));
                if let Some(scroll) = scroll {
                    scroll.told = Some((told, Sent::new(sequence, Some(node), documents)));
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
    use s4_protocol::{Document, Limits};
    use s4_rui::{ListItem, view};

    use super::*;
    use crate::{layout::What, view::testing::*};

    /// What the user gave a node stays while the app has not had it and the node means the
    /// same, by each of the node's actions.
    #[test]
    fn what_was_given_stays_until_the_app_answers() {
        let document = document(view::column().child(view::switch("on", false, |_| ())));
        let node = document.root.children[0].id;
        for (revision, input_ack, stay) in
            [(1, 0, [true, true]), (1, 3, [false, true]), (1, 4, [false, false]), (2, 0, [false, false])]
        {
            let mut kept = Kept::default();
            for (name, sequence) in [("a", 3), ("b", 4)] {
                let name = Identifier::new(name).unwrap();
                kept.sent(&UiEvent::Action { node, name, value: 1u64.into() }, sequence, &stored(&document, 1, 0));
            }
            kept.redraw = false;
            kept.settle(&stored(&document, revision, input_ack));
            let shown = ["a", "b"].map(|by| {
                kept.value(&Item { value: Some((by, None)), ..Item::new(Some(node), What::Scroll) }).unwrap()
            });
            assert_eq!(shown, stay.map(|stays| stays.then_some(1.0)), "{revision} {input_ack}");
            assert_eq!(kept.changed(), stay != [true, true]);
        }
    }

    /// The app is told of the focus once it is on another node, and until the report is
    /// sent; and again if the node changed before the app had it, as it drops it then.
    #[test]
    fn the_focus_is_told_until_the_app_has_it() {
        let list = view::list(["a", "b"].map(ListItem::new).to_vec(), |_| ()).build();
        let document = document(view::column().button("on", ()).child(list));
        let mut kept = Kept::default();
        let view = laid_out(&document).draw(&mut kept);
        let &[(button, _), (first, _), (second, _)] = view.targets() else { panic!("{view:?}") };
        assert_eq!(kept.report(), None);
        kept.focus_on(Some(first));
        let on_list = Some(UiEvent::Focus { node: Some(first.node) });
        assert_eq!([kept.report(), kept.report()], [on_list.clone(), on_list.clone()], "no room for it");
        let sent = |kept: &mut Kept, sequence| {
            kept.sent(&kept.report().unwrap(), sequence, &stored(&document, 1, 0));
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
            laid_out(&Document { focus, ..tree(disabled) }).draw(&mut kept);
            let report = kept.report();
            report.iter().for_each(|event| kept.sent(event, 1, &DocumentStore::new(Limits::default())));
            (kept.focus().map(|target| target.node), report)
        };
        assert_eq!(told(node("c"), false), (node("c"), None));
        let bar = tree(false).root.children[0].id;
        assert_eq!(told(Some(bar), false), (node("b"), Some(UiEvent::Focus { node: node("b") })));
        assert_eq!(told(node("c"), false), (node("c"), None));
        assert_eq!(told(node("c"), true), (None, Some(UiEvent::Focus { node: None })));
    }
}
