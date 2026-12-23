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
    Target,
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
    /// How far each scroll is scrolled, by node.
    pub(crate) scrolls: BTreeMap<NodeId, Scrolled>,
    /// The value the user last gave each node by each of its actions, until the app answers.
    values: BTreeMap<(NodeId, Identifier), Given>,
    /// Whether one was given, or answered, since the view was last drawn.
    pub(crate) given: bool,
}

/// The node the app was told the focus is on, by which event, and the node's generation
/// then.
#[derive(Debug, Default)]
struct Told {
    node: Option<NodeId>,
    sequence: u64,
    generation: Option<u64>,
}

/// A value the user gave a node: sent as which event, and the node's generation then.
#[derive(Debug)]
struct Given {
    value: f64,
    sequence: u64,
    generation: Option<u64>,
}

/// How far a scroll is scrolled, in pixels, down, and what was last revealed in it, as the
/// selected row of a list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Scrolled {
    pub offset: f32,
    pub revealed: Option<Target>,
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
        self.moved || self.given
    }

    /// The value `item` has, if its node takes one: what the user gave it, until the app
    /// answers, or else what it is in the document, if any.
    pub(crate) fn value(&self, item: &Item) -> Option<Option<f64>> {
        let ((by, value), node) = (item.value?, item.node?);
        let given = self.values.iter().find(|((at, name), _)| *at == node && name.as_str() == by);
        Some(given.map(|(_, given)| given.value).or(value))
    }

    /// Drops the values the app has answered by now, as `documents` has it: whether it
    /// took one or not is in its document. To be called with the document laid out last, as
    /// one not laid out yet would show the value from before for a moment.
    pub fn settle(&mut self, documents: &DocumentStore) {
        let answered = documents.document().map_or(0, |document| document.input_ack);
        let count = self.values.len();
        self.values
            .retain(|&(node, _), given| given.sequence > answered && given.generation == documents.generation(node));
        self.given |= self.values.len() != count;
    }

    /// Takes it that the app's newest document is `documents`'. One that has the node of the
    /// last report changed, and does not say yet that the app has the report, was sent before
    /// the app had it: it drops the report then, as stale.
    pub fn received(&mut self, documents: &DocumentStore) {
        let answered = documents.document().map_or(0, |document| document.input_ack);
        let Told { node, sequence, generation } = self.told;
        self.lost |= sequence > answered && node.and_then(|node| documents.generation(node)) != generation;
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
            None => self.focus.filter(|&target| layout.press(target).is_some()),
        };
        self.focus_on(to);
    }

    /// What the app is to know that it was not told: the node the focus is on.
    pub fn report(&self) -> Option<UiEvent> {
        let node = self.focus.map(|target| target.node);
        (self.lost || node != self.told.node).then_some(UiEvent::Focus { node })
    }

    /// Takes it that `event` was sent, as the event `sequence`, at a node of `documents`: a
    /// value it gives shows from now. A report is due again until it is.
    pub fn sent(&mut self, event: &UiEvent, sequence: u64, documents: &DocumentStore) {
        match event {
            UiEvent::Focus { node } => {
                let generation = node.and_then(|node| documents.generation(node));
                (self.told, self.lost) = (Told { node: *node, sequence, generation }, false);
            }
            UiEvent::Action { node, name, value } => {
                let Some(value) = number(value) else { return };
                let given = Given { value, sequence, generation: documents.generation(*node) };
                self.values.insert((*node, name.clone()), given);
                self.given = true;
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
            kept.given = false;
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
