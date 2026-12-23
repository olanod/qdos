//! What the widgets that choose one of several have in common: `s4.radio`, `s4.segmented`
//! and `s4.tabs`. As in a list, the chosen one is on its surface, as soon as it is pressed.

use s4_protocol::{NodeId, WidgetInstance};
use taffy::{JustifyContent, Style};

use super::{Props, looks::*};
use crate::{
    layout::{At, Item, Motion, Surface, Tree, What},
    press::Press,
};

/// The choice a node is: its action that chooses, by an index, and the one chosen.
#[derive(Clone, Copy)]
pub(super) struct Choice {
    node: NodeId,
    by: &'static str,
    chosen: Option<u64>,
}

impl Choice {
    /// The choice `node` is, by the action `by`, the one chosen in its prop `prop`.
    pub fn new(node: &WidgetInstance, by: &'static str, prop: &str) -> Self {
        Self { node: node.id, by, chosen: node.count(prop) }
    }

    /// `what` holds all there is to choose from.
    pub fn all(self, what: What) -> Item {
        let value = Some((self.by, self.chosen.map(|index| index as f64)));
        Item { value, ..Item::new(Some(self.node), what) }
    }

    /// The one at `index`, to press, whose surface has corners of `radius`.
    pub fn one(self, index: u64, radius: f32) -> Item {
        let press = Press::item(self.node, self.by, index).selected(self.chosen == Some(index));
        let surface = |surface| What::Box(Surface { radius, ..surface });
        Item { press: Some(press), ..chosen(index, surface(Surface::default()), surface(CHOSEN)) }
    }

    /// The same of those beside each other: once another is chosen, the surface goes over
    /// there.
    pub fn beside(self, index: u64, radius: f32) -> Item {
        Item { motion: Some(Motion::Goes(self.node)), ..self.one(index, radius) }
    }
}

/// A part of what is at `index`, which is `off`, or `on` while it is chosen.
pub(super) fn chosen(index: u64, off: What, on: What) -> Item {
    Item::turned(off, on, index as f64..=index as f64)
}

impl Tree {
    /// Adds `item`, one of those beside each other to choose from, `label` in its middle.
    pub(super) fn labelled(&mut self, item: Item, label: What, style: Style, at: At) -> Option<At> {
        let inside = self.add(item, Style { justify_content: Some(JustifyContent::CENTER), ..style }, at)?;
        self.part(label, inside)?;
        Some(inside)
    }
}
