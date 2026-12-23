//! What a user can press: a [`Target`], a node of the document or a part of one, where
//! the item with its [`Press`] is. The widget's own file says what pressing each does
//! ([`Does`]), so nothing else names a widget.

use s4_protocol::{Identifier, NodeId, UiEvent, Value};

use crate::Kept;

/// A part of a node, for the gaze or the keys to be on and press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub node: NodeId,
    pub part: Part,
}

/// Which part of its node a target is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Whole,
    /// The one at an index of what the node has the user choose from, all of it, where the
    /// choices are no nodes an event could name, as a list's rows.
    Item(u64),
}

/// A target of the layout.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Press {
    pub target: Target,
    /// What Tab stops at, once for all its targets, and the arrows walk in: the innermost
    /// of what S4 calls a composite that the target is in, as a tree's buttons are; or else
    /// its own node, as always for an item, whose node is a group whatever it is in.
    pub group: NodeId,
    /// Whether it is the chosen one of its group, where Tab enters it.
    pub selected: bool,
    pub does: Does,
}

/// What pressing a target does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Does {
    /// Activates its node.
    Activate,
    /// Sends its node's action of this name, with the value.
    Action(&'static str, Value),
    /// Turns its node, which is on or not in the document, off or on, by [`TOGGLE`].
    Toggle(bool),
}

/// The action of what is on or off, whose value is 1 or 0.
pub(crate) const TOGGLE: &str = "s4.toggle";

impl Press {
    pub fn new(node: NodeId, part: Part, does: Does) -> Self {
        Press { target: Target { node, part }, group: node, selected: false, does }
    }

    /// The item at `index` of `node`, whose `action` chooses it by its index.
    pub fn item(node: NodeId, action: &'static str, index: u64) -> Self {
        Press::new(node, Part::Item(index), Does::Action(action, Value::from(index)))
    }

    pub fn selected(self, selected: bool) -> Self {
        Press { selected, ..self }
    }

    /// What pressing it sends the app, its node as `kept` has it.
    pub fn event(&self, kept: &Kept) -> Option<UiEvent> {
        let node = self.target.node;
        let act = |name, value| Some(UiEvent::Action { node, name: Identifier::new(name).ok()?, value });
        match &self.does {
            Does::Activate => Some(UiEvent::Activate { node }),
            Does::Action(name, value) => act(*name, value.clone()),
            Does::Toggle(on) => act(TOGGLE, Value::Bool(!kept.value(node, TOGGLE).map_or(*on, |value| value == 1.0))),
        }
    }
}
