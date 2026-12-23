//! What a widget's props say, by the type they are of.

use s4_protocol::{Integer, Value, WidgetInstance};

/// The prop `name` of a widget, if it has one and it is of the type asked for. A type
/// more is a method here.
pub(super) trait Props {
    fn text(&self, name: &str) -> Option<&str>;
    fn flag(&self, name: &str) -> Option<bool>;
    fn count(&self, name: &str) -> Option<u64>;
    fn number(&self, name: &str) -> Option<f64>;
    /// The values of a list, none if it is none.
    fn list(&self, name: &str) -> &[Value];
    /// What is in its slot `name`.
    fn child_in(&self, name: &str) -> Option<&WidgetInstance>;
    /// The name of the slot it is in.
    fn slot(&self) -> Option<&str>;
    /// Each text of an array, in order.
    fn texts(&self, name: &str) -> impl Iterator<Item = &str>;
}

impl Props for WidgetInstance {
    fn text(&self, name: &str) -> Option<&str> {
        match self.props.get(name) {
            Some(Value::Text(text)) => Some(text),
            _ => None,
        }
    }

    fn flag(&self, name: &str) -> Option<bool> {
        match self.props.get(name) {
            Some(Value::Bool(flag)) => Some(*flag),
            _ => None,
        }
    }

    fn count(&self, name: &str) -> Option<u64> {
        match self.props.get(name) {
            Some(Value::Integer(Integer::Unsigned(count))) => Some(*count),
            _ => None,
        }
    }

    fn number(&self, name: &str) -> Option<f64> {
        match self.props.get(name) {
            Some(Value::Float(number)) => Some(number.get()),
            _ => None,
        }
    }

    fn list(&self, name: &str) -> &[Value] {
        match self.props.get(name) {
            Some(Value::Array(values)) => values,
            _ => &[],
        }
    }

    fn child_in(&self, name: &str) -> Option<&WidgetInstance> {
        self.children.iter().find(|child| child.slot() == Some(name))
    }

    fn slot(&self) -> Option<&str> {
        self.slot.as_ref().map(|slot| slot.as_str())
    }

    fn texts(&self, name: &str) -> impl Iterator<Item = &str> {
        // Anything else among them is an empty text, so that each keeps its index.
        self.list(name).iter().map(|text| if let Value::Text(text) = text { text.as_str() } else { "" })
    }
}
