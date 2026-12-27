//! What a user can press: a [`Target`], a node of the document or a part of one, where
//! the item with its [`Press`] is. The widget's own file says what pressing each does
//! ([`Does`]), so nothing else names a widget.

use s4_protocol::{Identifier, NodeId, UiEvent, Value};

use crate::Key;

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
    /// The header of the column at an index, of a table.
    Column(u64),
    /// What closes the item at an index.
    Close(u64),
    /// What takes the node's value down, or back.
    Less,
    /// What takes it up, or on.
    More,
    /// What clears the text in it.
    Clear,
    /// The field in it to type in which of its choices to show.
    Search,
    /// All of it but the targets in it, as a card that runs a command.
    Around,
    /// What scrolls the node, a scroll, that way.
    Scroll(Way),
}

/// A way along what is one after another, as a scroll goes: up is to what is before, in one
/// across to the left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
}

/// Which way a finger swipes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swipe {
    Left,
    Right,
    Up,
    Down,
}

impl Swipe {
    pub(crate) const ALL: [Swipe; 4] = [Swipe::Left, Swipe::Right, Swipe::Up, Swipe::Down];

    /// The command that a node declares for one that begins on it, as qdos's apps know it (`s4_conduit::panel`).
    pub(crate) const fn command(self) -> &'static str {
        match self {
            Swipe::Left => "qdos.swipe.left",
            Swipe::Right => "qdos.swipe.right",
            Swipe::Up => "qdos.swipe.up",
            Swipe::Down => "qdos.swipe.down",
        }
    }
}

/// A target of the layout.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Press {
    pub target: Target,
    /// What Tab stops at, once for all its targets, and the arrows walk in: the innermost
    /// of what S4 calls a composite that the target is in, as a tree's buttons are; or else
    /// its own node, as always for an item, whose node is a group whatever it is in. A
    /// table's headers are one beside its rows.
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
    /// Chooses its item or its column, or closes the item, by its node's action of this name,
    /// with the index.
    Choose(&'static str),
    /// Turns its node off if it is on, or else on, by [`TOGGLE`].
    Toggle,
    /// Opens what is over the rest beside it, or closes that: the app isn't told.
    Open,
    /// Goes to the choices that are left by what is typed in it: the app isn't told.
    Find,
    /// Changes the text of the field it is in: clears it, or makes the number there one less or more, as
    /// its part says.
    Edit,
    /// Asks the app to take its node away.
    Dismiss,
    /// Sends its node's value a step from where it is, up if it is [`Part::More`] and else
    /// down, unless it is at that end.
    Step(Step),
    /// Takes the line of its node, a splitter, in hand, for the next press to set it: its first side's
    /// share goes by these steps ([`hand`](crate::hand)). The app isn't told.
    Hold(Step),
    /// Runs the command of this id that the node `by` declares.
    Run { by: NodeId, command: Identifier },
    /// Follows its node's link, to this address.
    Follow(String),
    /// Opens the shell's own menu: the app isn't told.
    System,
}

/// A step of a node's value to the next of the values it stops at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Step {
    /// The action that gives the value.
    pub by: &'static str,
    pub min: f64,
    pub max: f64,
    /// How far apart the stops are, from the least value on; the greatest is one too.
    pub every: f64,
    /// How far apart they are for ↑ and ↓, if these keys step.
    pub fine: Option<f64>,
    /// Whether the value is a whole number, not negative.
    pub whole: bool,
}

impl Step {
    /// How near a stop a value is at it, in steps: values are sums, and rounded.
    pub const NEAR: f64 = 1e-3;

    /// By one, from none to `max`.
    pub fn count(by: &'static str, max: u64) -> Self {
        Step { by, min: 0.0, max: max as f64, every: 1.0, fine: None, whole: true }
    }

    /// The stop after `value`, on the way `up` or down.
    pub fn after(&self, value: f64, up: bool) -> f64 {
        let steps = (value - self.min) / self.every;
        let stop = if up { (steps + Self::NEAR).floor() + 1.0 } else { (steps - Self::NEAR).ceil() - 1.0 };
        self.within(self.min + stop * self.every)
    }

    /// The stop nearest to `value`.
    pub fn nearest(&self, value: f64) -> f64 {
        self.within(self.min + ((value - self.min) / self.every).round() * self.every)
    }

    /// `value`, or the end that it is past.
    pub fn within(&self, value: f64) -> f64 {
        value.max(self.min).min(self.max)
    }
}

/// The action that turns a node on or off. It says which as a bool, kept as 1 or 0.
pub(crate) const TOGGLE: &str = "s4.toggle";

/// The command that takes the user back to where they were in the app, by its id.
const BACK: &str = "qdos.back";

impl Press {
    /// Whether it takes the user back.
    pub(crate) fn goes_back(&self) -> bool {
        matches!(&self.does, Does::Run { command, .. } if command.as_str() == BACK)
    }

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

    /// What `key` presses while the focus is on it: it, or a fine step up or down of its
    /// node's value.
    pub fn by(&self, key: Key) -> Option<Self> {
        let (part, step, every) = match (key, &self.does) {
            (Key::Enter | Key::Space | Key::Select, _) => return Some(self.clone()),
            (Key::Up, Does::Step(step)) => (Part::More, step, step.fine?),
            (Key::Down, Does::Step(step)) => (Part::Less, step, step.fine?),
            _ => return None,
        };
        Some(Press::new(self.target.node, part, Does::Step(Step { every, ..*step })))
    }

    /// What pressing it sends the app, while its node shows `value`, if any.
    pub fn event(&self, value: Option<f64>) -> Option<UiEvent> {
        let Target { node, part } = self.target;
        let act = |name: &str, value| Some(UiEvent::Action { node, name: Identifier::new(name).ok()?, value });
        match (&self.does, part) {
            (Does::Activate, _) => Some(UiEvent::Activate { node }),
            (Does::Choose(name), Part::Item(index) | Part::Column(index) | Part::Close(index)) => {
                act(name, Value::from(index))
            }
            (Does::Choose(_), _) => None,
            (Does::Step(step), part) => {
                let to = step.after(value?, part == Part::More);
                let sent = if step.whole { Value::from(to as u64) } else { Value::float(to).ok()? };
                act(step.by, sent).filter(|_| value != Some(to))
            }
            (Does::Toggle, _) => act(TOGGLE, Value::Bool(value != Some(1.0))),
            (Does::Open | Does::Find | Does::Edit | Does::Hold(_) | Does::System, _) => None,
            (Does::Dismiss, _) => act("s4.dismiss", Value::Null),
            (Does::Run { by, command }, _) => {
                Some(UiEvent::Invoke { node: *by, command: command.clone(), pressed: Some(node) })
            }
            (Does::Follow(href), _) => act("s4.link", Value::Text(href.clone())),
        }
    }
}
