//! `s4.button`: its label in the middle of its surface, as its variant, its being
//! selected and its being disabled say; a glyph alone, in a round one. One that expands,
//! or is among those that do, starts with a chevron, or the room for one.

use s4_protocol::WidgetInstance;
use taffy::{Dimension, JustifyContent, LengthPercentage};

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::{Does, Press},
};

impl Tree {
    pub(super) fn button(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let [disabled, selected] = ["disabled", "selected"].map(|name| node.flag(name) == Some(true));
        let filled = |fill| Surface { fill: Some(fill), ..Surface::default() };
        let (surface, role) = match node.text("variant") {
            Some("ghost") if disabled => (Surface::default(), Role::Faint),
            _ if disabled => (filled(Role::Surface), Role::Faint),
            _ if selected => (CHOSEN, Role::Text),
            Some("primary") => (filled(Role::Accent), Role::OnAccent),
            Some("danger") => (filled(Role::Danger), Role::OnAccent),
            Some("ghost") => (Surface::default(), Role::Accent),
            _ => (CONTROL, Role::Text),
        };
        let chevron = match (node.flag("has-children"), node.flag("expanded")) {
            (Some(false), _) => Some(ROOM),
            (_, Some(true)) => Some(What::Icon(Icon::ChevronDown, role)),
            (_, Some(false)) => Some(What::Icon(Icon::ChevronRight, role)),
            (_, None) => None,
        };
        let label = node.text("label").unwrap_or_default();
        let mut style = self.control(node, at);
        // The labels of those that expand line up.
        let justify = if chevron.is_some() { JustifyContent::FLEX_START } else { JustifyContent::CENTER };
        style.justify_content = style.justify_content.or(Some(justify));
        if chevron.is_none() && label.chars().count() == 1 {
            (style.padding.left, style.padding.right) = (LengthPercentage::length(0.0), LengthPercentage::length(0.0));
            style.min_size.width = Dimension::length(CONTROL_LINES * line);
        }
        let what = What::Box(Surface { radius: CONTROL_RADIUS * line, ..surface });
        let press = Press::new(node.id, Part::Whole, Does::Activate).selected(selected);
        let inside =
            self.add(Item { press: (!disabled).then_some(press), ..Item::new(Some(node.id), what) }, style, at)?;
        if let Some(chevron) = chevron {
            self.icon(chevron, em, inside)?;
        }
        let label = self.text(label, em, role);
        self.part(label, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{ButtonVariant, view};

    use super::*;
    use crate::{Rect, view::testing::*};

    /// Buttons are targets where they show, but for a disabled one, which is dimmed.
    #[test]
    fn enabled_buttons_are_targets() {
        let layout =
            laid_out(&document(view::row().button("On", ()).child(view::button("Off", ()).disabled(true)).text("x")));
        let (on, off) = (around(&layout, "On"), around(&layout, "Off"));
        let node = on.node.unwrap();
        let middle = |[[left, _], [right, _]]: Rect| [(left + right) / 2.0, LINE];
        let view = drawn(&layout, None);
        assert_eq!(target_at(&view, middle(on.rect)), Some(whole(node)));
        assert_eq!(target_at(&view, middle(off.rect)), None);
        assert_eq!(view.targets(), [(whole(node), Some(on.rect))]);
        assert_eq!(fills(&view), [Role::Panel, Role::Border, Role::Raised, Role::Surface].map(Role::color));
        let labels = |role: Role| level(&view).ink.iter().filter(|quad| quad.color == role.color()).count();
        assert_eq!((labels(Role::Text), labels(Role::Faint)), (2 + 1, 3));
    }

    #[test]
    fn a_button_sends_its_message() {
        assert_eq!(pressed(|| view::row().button("One", 1).button("Two", 2), 1), Some(2));
    }

    /// A button's variant, and its being selected, are its surface and its label's colour.
    #[test]
    fn a_button_looks_as_it_is() {
        let button = || view::button("Go", ());
        let ghost = Role::Accent;
        for (button, surface, label) in [
            (button(), &[Role::Border, Role::Raised][..], Role::Text),
            (button().variant(ButtonVariant::Secondary), &[Role::Border, Role::Raised], Role::Text),
            (button().variant(ButtonVariant::Primary), &[Role::Accent], Role::OnAccent),
            (button().variant(ButtonVariant::Danger), &[Role::Danger], Role::OnAccent),
            (button().variant(ButtonVariant::Ghost), &[], ghost),
            (button().variant(ButtonVariant::Primary).selected(true), &[Role::Accent, Role::Raised], Role::Text),
            (button().variant(ButtonVariant::Primary).disabled(true), &[Role::Surface], Role::Faint),
            (button().variant(ButtonVariant::Ghost).disabled(true), &[], Role::Faint),
        ] {
            let view = drawn(&laid_out(&document(view::row().child(button))), None);
            let expected: Vec<_> = [&[Role::Panel], surface].concat().into_iter().map(Role::color).collect();
            assert_eq!(fills(&view), expected);
            assert_eq!(level(&view).ink.last().map(|quad| quad.color), Some(label.color()));
        }
    }

    /// Buttons that expand start with a chevron, down once expanded, and one among them
    /// that does not with its room, so that their labels line up, however wide.
    #[test]
    fn buttons_that_expand_line_up() {
        let buttons = [
            view::button("Open", ()).expanded(true),
            view::button("Closed", ()).expanded(false),
            view::button("Leaf", ()).has_children(false),
        ];
        let layout =
            laid_out(&document(buttons.into_iter().fold(view::column(), |column, button| column.child(button))));
        let left = |label| rect_of(&layout, label)[0][0];
        assert!(left("Open") > EM && left("Open") == left("Closed") && left("Open") == left("Leaf"));
        let view = drawn(&layout, None);
        let icons: Vec<_> = [Icon::ChevronDown, Icon::ChevronRight].map(Icon::uv).to_vec();
        let shown: Vec<_> = level(&view).ink.iter().map(|quad| quad.uv).filter(|uv| icons.contains(uv)).collect();
        assert_eq!(shown, icons);
    }

    /// A glyph alone is in a round button.
    #[test]
    fn a_glyph_alone_is_round() {
        let layout = laid_out(&document(view::column().row(|row| row.button("+", ()).button("OK", ()))));
        let size = |label| {
            let [from, to] = around(&layout, label).rect;
            [to[0] - from[0], to[1] - from[1]]
        };
        let ([width, height], [wide, high]) = (size("+"), size("OK"));
        assert!(near(width, ROW) && near(height, ROW) && wide > ROW && near(high, ROW));
    }

    /// Every variant can be read in every state.
    #[test]
    fn a_button_can_be_read() {
        use ButtonVariant::{Danger, Ghost, Primary, Secondary};
        let states = [Primary, Secondary, Danger, Ghost].into_iter().flat_map(|variant| {
            let button = move || view::button("Label", ()).variant(variant).expanded(true);
            [button(), button().selected(true), button().disabled(true)]
        });
        let rows = states.collect::<Vec<_>>();
        assert_readable(rows.into_iter().fold(view::row(), |row, button| row.child(button)));
    }
}
