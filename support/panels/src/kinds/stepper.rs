//! What the widgets whose value goes up and down have in common: `s4.slider` and
//! `s4.rating` between a − and a +, and `s4.pagination` between a ‹ and a ›.

use std::ops::RangeInclusive;

use s4_protocol::{LayoutSpec, NodeId};
use taffy::{AlignItems, Dimension, FlexDirection, Style};

use super::looks::*;
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::{Does, Press, Step},
};

impl Tree {
    /// The style of a − and a + with something between, which narrows where there is no
    /// room for all of it, to `least` pixels.
    pub(super) fn stepped_row(&self, least: f32, layout: LayoutSpec, at: At) -> Style {
        let Metrics { ch, line, .. } = self.metrics;
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            gap: gap(ch, 0.0),
            ..self.style(layout, at)
        };
        style.min_size.width = Dimension::length(2.0 * (CONTROL_LINES * line + ch) + least);
        style.max_size.width = Dimension::percent(1.0);
        style
    }

    /// Adds what takes the value of `node` a `step` down, then what `middle` adds, then what
    /// takes it a step up: the two of `icons`, no targets if the node is `disabled`.
    pub(super) fn stepped(
        &mut self,
        node: NodeId,
        step: Step,
        icons: [Icon; 2],
        disabled: bool,
        at: At,
        middle: impl FnOnce(&mut Self) -> Option<()>,
    ) -> Option<()> {
        let [down, up] = icons;
        let press = |part| (!disabled).then(|| Press::new(node, part, Does::Step(step)));
        self.stepper(press(Part::Less), down, f64::NEG_INFINITY..=step.min, at)?;
        middle(self)?;
        self.stepper(press(Part::More), up, step.max..=f64::INFINITY, at)
    }

    /// Adds `icon` on a round surface, for `press`. It is faint with nothing to press, and
    /// while the value is at its `end`; there it is still a target, so that one press too
    /// many does not lose the focus.
    fn stepper(&mut self, press: Option<Press>, icon: Icon, end: RangeInclusive<f64>, at: At) -> Option<()> {
        let radius = CONTROL_RADIUS * self.metrics.line;
        let [surface, spent] = [CONTROL, QUIET].map(|surface| What::Box(Surface { radius, ..surface }));
        let [icon, faint] = [Role::Text, Role::Faint].map(|role| What::Icon(icon, role));
        if press.is_none() {
            return self.icon_control(Item::new(None, spent), Item::new(None, faint), at);
        }
        let button = Item { press, ..Item::turned(surface, spent, end.clone()) };
        self.icon_control(button, Item::turned(icon, faint, end), at)
    }
}
