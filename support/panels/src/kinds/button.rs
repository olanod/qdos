//! `s4.button`: its label in the middle of its surface, as its variant, its being
//! selected and its being disabled say, round at its ends when a line high. One that
//! expands, or is among those that do, starts with a chevron, or the room for one.

use s4_protocol::WidgetInstance;
use taffy::{Dimension, JustifyContent};

use super::{PRESSED_LINES, flag, text};
use crate::{
    Icon, Role, Target,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

impl Tree {
    pub(super) fn button(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let [disabled, selected] = ["disabled", "selected"].map(|name| flag(node, name) == Some(true));
        let (fill, border, label) = match text(node, "variant") {
            Some("ghost") if disabled => (None, None, Role::Muted),
            _ if disabled => (Some(Role::Surface), None, Role::Muted),
            _ if selected => (Some(Role::Raised), Some(Role::Accent), Role::Text),
            Some("primary") => (Some(Role::Accent), None, Role::OnAccent),
            Some("danger") => (Some(Role::Danger), None, Role::OnAccent),
            Some("ghost") => (None, None, Role::Accent),
            _ => (Some(Role::Raised), Some(Role::Border), Role::Text),
        };
        // The chevron, or none in its room, if there is room for one.
        let chevron = match (flag(node, "has-children"), flag(node, "expanded")) {
            (Some(false), _) => Some(None),
            (_, Some(true)) => Some(Some(Icon::ChevronDown)),
            (_, Some(false)) => Some(Some(Icon::ChevronRight)),
            (_, None) => None,
        };
        let mut style = self.pressed(node, at);
        // The labels of those that expand line up.
        let justify = if chevron.is_some() { JustifyContent::FLEX_START } else { JustifyContent::CENTER };
        style.justify_content = style.justify_content.or(Some(justify));
        style.min_size.height = Dimension::length(PRESSED_LINES * line);
        let surface = Surface { fill, border, radius: PRESSED_LINES * line / 2.0 };
        let target = (!disabled).then_some(Target::Button(node.id));
        let item = Item { target, ..Item::new(Some(node.id), What::Box(Some(surface))) };
        let inside = at.inside(self.add(item, style, at)?, false);
        if let Some(icon) = chevron {
            self.icon(icon, label, inside)?;
        }
        let label = self.text(text(node, "label").unwrap_or_default(), em, label);
        self.part(label, inside)
    }
}
