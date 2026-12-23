//! What the renderer keeps of a view from one layout of its document to the next: where
//! the user is in it. The layout is what the app says, and this is what the user does with
//! it, which changes how the layout is drawn, never the layout.
//!
//! It is kept by node. A node's id is its place unless its app keys it, so after an item
//! before it goes, it may name the next one: the focus's ring shows where the focus is. The focus and the scrolls stay all the same while the node's meaning, its
//! generation, changes, as a button's does when a press changes its label, and a list's
//! when it gains a row. A value the user gave a node is another thing: it stays no
//! longer than the node means the same.

use std::collections::BTreeMap;

use s4_protocol::{DocumentStore, Identifier, NodeId, UiEvent, Value};

use crate::{Target, layout::Layout};

/// What is kept of one view; see [`Layout::draw`] and [`Layout::key`].
#[derive(Debug, Default)]
pub struct Kept {
    focus: Option<Target>,
    /// The node the document last put the focus on, and the one the app last knew it on.
    asked: Option<NodeId>,
    told: Option<NodeId>,
    /// Whether the focus moved since the view was last drawn.
    pub(crate) moved: bool,
    /// How far each scroll is scrolled, by node.
    pub(crate) scrolls: BTreeMap<NodeId, Scrolled>,
    /// The value the user last gave each node, until the app answers.
    values: BTreeMap<NodeId, Given>,
    /// Whether one was given, or answered, since the view was last drawn.
    pub(crate) given: bool,
}

/// A value the user gave a node: by which action, sent as which event, and the node's
/// generation then.
#[derive(Debug)]
struct Given {
    by: Identifier,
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

    /// The value the user gave `node` by its action `by`, if the app has not answered.
    pub(crate) fn value(&self, node: NodeId, by: &str) -> Option<f64> {
        self.values.get(&node).filter(|given| given.by.as_str() == by).map(|given| given.value)
    }

    /// Drops the values the app has answered by now, as `documents` has it: whether it
    /// took one or not is in its document. To be called with the document laid out last, as
    /// one not laid out yet would show the value from before for a moment.
    pub fn settle(&mut self, documents: &DocumentStore) {
        let answered = documents.document().map_or(0, |document| document.input_ack);
        let count = self.values.len();
        self.values.retain(|&node, given| given.sequence > answered && given.generation == documents.generation(node));
        self.given |= self.values.len() != count;
    }

    /// Goes on with `layout`, a newer one of the view: the focus is where the document
    /// says once it moves it to a node, and else stays on its target while the layout has
    /// it. The app is not told of what it did itself.
    pub(crate) fn go_on(&mut self, layout: &Layout) {
        let asks = layout.asked.is_some() && layout.asked != self.asked;
        self.asked = layout.asked;
        let to = match layout.asked.filter(|_| asks) {
            Some(node) => layout.entry(node),
            None => self.focus.filter(|&target| layout.press(target).is_some()),
        };
        if to != self.focus {
            self.focus_on(to);
            self.told = to.map(|target| target.node);
        }
    }

    /// What the app is to know that it was not told: the node the focus is on.
    pub fn report(&self) -> Option<UiEvent> {
        let node = self.focus.map(|target| target.node);
        (node != self.told).then_some(UiEvent::Focus { node })
    }

    /// Takes it that `event` was sent, as the event `sequence`, at a node of `documents`: a
    /// value it gives shows from now. A report that was not sent is among them again.
    pub fn sent(&mut self, event: &UiEvent, sequence: u64, documents: &DocumentStore) {
        match event {
            UiEvent::Focus { node } => self.told = *node,
            UiEvent::Action { node, name, value } => {
                let Some(value) = number(value) else { return };
                let given = Given { by: name.clone(), value, sequence, generation: documents.generation(*node) };
                self.values.insert(*node, given);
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
