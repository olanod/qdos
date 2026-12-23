//! What a user can press: a [`Target`], a node of the document or a part of one, where
//! the item with its [`Press`] is. The widget's own file says what pressing each does
//! ([`Does`]), so nothing else names a widget.

use s4_protocol::{Identifier, NodeId, UiEvent, Value};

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
    /// The choice at an index, of all that the node has, as a list's row: an event names
    /// the node, and says the index.
    Item(u64),
    /// What scrolls the node, a scroll, that way.
    Scroll(Way),
}

/// A way along what is one after another, as a scroll goes: up is to what is before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Does {
    /// Activates its node.
    Activate,
    /// Chooses its item, by its node's action of this name, with the item's index.
    Choose(&'static str),
    /// Turns its node off if it is on, or else on, by [`TOGGLE`].
    Toggle,
    /// Opens what is over the rest beside it, or closes that: the app isn't told.
    Open,
    /// Asks the app to take its node away.
    Dismiss,
}

/// The action that turns a node on or off. It says which as a bool, kept as 1 or 0.
pub(crate) const TOGGLE: &str = "s4.toggle";

impl Press {
    pub fn new(node: NodeId, part: Part, does: Does) -> Self {
        Press { target: Target { node, part }, group: node, selected: false, does }
    }

    /// The item at `index` of `node`, whose `action` chooses it by its index.
    pub fn item(node: NodeId, action: &'static str, index: u64) -> Self {
        Press::new(node, Part::Item(index), Does::Choose(action))
    }

    pub fn selected(self, selected: bool) -> Self {
        Press { selected, ..self }
    }

    /// What pressing it sends the app, while its node shows `value`, if any.
    pub fn event(&self, value: Option<f64>) -> Option<UiEvent> {
        let Target { node, part } = self.target;
        let act = |name, value| Some(UiEvent::Action { node, name: Identifier::new(name).ok()?, value });
        match (self.does, part) {
            (Does::Activate, _) => Some(UiEvent::Activate { node }),
            (Does::Choose(name), Part::Item(index)) => act(name, Value::from(index)),
            (Does::Choose(_), _) => None,
            (Does::Toggle, _) => act(TOGGLE, Value::Bool(value != Some(1.0))),
            (Does::Open, _) => None,
            (Does::Dismiss, _) => act("s4.dismiss", Value::Null),
        }
    }
}
