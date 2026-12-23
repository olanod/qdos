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

use std::collections::BTreeMap;

use s4_protocol::{DocumentStore, Identifier, NodeId, UiEvent, Value};

use crate::{
    Part, Target,
    layout::{Item, Layout},
};

/// What is kept of one view; see [`Layout::draw`] and [`Layout::key`].
#[derive(Debug, Default)]
pub struct Kept {
    focus: Option<Target>,
    /// The node the document last put the focus on, and where the app was last told it is,
    /// or asked it to be; and whether that may not have reached it.
    asked: Option<NodeId>,
    told: Told,
    lost: bool,
    /// Whether the focus moved since the view was last drawn.
    pub(crate) moved: bool,
    /// Where each scroll is, by node.
    pub(crate) scrolls: BTreeMap<NodeId, Scrolled>,
    /// The value the user last gave each node by each of its actions, until the app answers.
    values: BTreeMap<(NodeId, Identifier), (f64, Sent)>,
    /// Whether one was given, or answered, or a scroll scrolled, since the view was last
    /// drawn.
    pub(crate) turned: bool,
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
    /// The item at its top, if it is of a collection, and else 0, and how many pixels of it
    /// are past, or of all that is in it.
    pub item: u64,
    pub past: f64,
    /// The row it has selected, which it showed once it was.
    pub selected: Option<u64>,
    /// Whether there is more above, and below, and how many pixels a page is.
    pub more: [bool; 2],
    pub page: f64,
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
    pub past: f64,
}

impl Seen {
    /// Whether the items are the same.
    fn is(&self, other: &Seen) -> bool {
        (self.epoch, self.first, self.last) == (other.epoch, other.first, other.last)
    }
}

impl Scrolled {
    /// What the app is to be told of it.
    fn report(&self) -> Option<UiEvent> {
        let seen = self.seen.filter(|seen| !self.told.as_ref().is_some_and(|(told, _)| told.is(seen)))?;
        let Seen { node, epoch, first, last, past } = seen;
        Some(UiEvent::Scrolled { node, item: first, offset: past, follow: false, first, last, epoch })
    }
}

impl Kept {
    /// The target the user is on, if any.
    pub fn focus(&self) -> Option<Target> {
        self.focus
    }

    /// Moves the focus `to` a target, or to none.
    pub fn focus_on(&mut self, to: Option<Target>) {
        self.moved |= self.focus != to;
        self.focus = to;
    }

    /// Whether anything changed since the view was last drawn.
    pub fn changed(&self) -> bool {
        self.moved || self.turned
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
        self.turned |= self.values.len() != count;
    }

    /// Whether the scroll that `pill` scrolls has more that way.
    pub(crate) fn more(&self, pill: Target) -> bool {
        let [above, below] = self.scrolls.get(&pill.node).map(|scroll| scroll.more).unwrap_or_default();
        match pill.part {
            Part::Up => above,
            Part::Down => below,
            Part::Whole | Part::Item(_) => false,
        }
    }

    /// Scrolls the scroll that `pill` scrolls `by` so many pixels that way, or else a page,
    /// if it has more there.
    pub(crate) fn scroll(&mut self, pill: Target, by: Option<f64>) {
        if self.more(pill)
            && let Some(scroll) = self.scrolls.get_mut(&pill.node)
        {
            let by = by.unwrap_or(scroll.page);
            scroll.past += if pill.part == Part::Up { -by } else { by };
            self.turned = true;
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
    /// says once it moves it to a node, and else stays on its target while the layout has
    /// it. The app is not told of what it asked for, but of what came of it otherwise.
    pub(crate) fn go_on(&mut self, layout: &Layout) {
        let asks = layout.asked.is_some() && layout.asked != self.asked;
        self.asked = layout.asked;
        let to = match layout.asked.filter(|_| asks) {
            Some(node) => {
                (self.told, self.lost) = (Told { node: Some(node), ..Told::default() }, false);
                layout.entry(node)
            }
            None => self.focus.filter(|&target| layout.place(target).is_some()),
        };
        self.focus_on(to);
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
                self.turned = true;
            }
            &UiEvent::Scrolled { node, first, last, epoch, offset: past, .. } => {
                let told = Seen { node, epoch, first, last, past };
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
            kept.turned = false;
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
