//! `s4.form-field`: a label over a control, and under it a hint, and an error: in danger's
//! colour, after an icon, once the field is invalid, and until then as another hint. A
//! checkbox and a switch have them under their own label.

use s4_protocol::{CoreWidget, WidgetInstance};
use taffy::{AlignItems, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Role,
    layout::{At, Item, Surface, Tree, What},
};

/// What is between its parts, in lines.
const GAP: f32 = 0.25;

impl Tree {
    pub(super) fn form_field(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let mut style = self.style(node.layout, at);
        style.gap.height = LengthPercentage::length(GAP * self.metrics.line);
        let inside = self.add(Item::new(Some(node.id), What::Box(Surface::default())), style, at)?;
        if self.too_deep(inside) {
            return Some(());
        }
        self.slot(node, "label", 1.0, Role::Text, inside)?;
        let control =
            node.child_in("control").and_then(|control| Some((CoreWidget::from_type(&control.kind)?, control)));
        match control {
            Some((CoreWidget::Checkbox, control)) => self.checkbox(control, Some(node), inside),
            Some((CoreWidget::Switch, control)) => self.switch(control, Some(node), inside),
            _ => {
                let mut place = inside;
                place.invalid = is_invalid(node);
                self.slot(node, "control", 1.0, Role::Text, place)?;
                self.hints(node, inside)
            }
        }
    }

    /// Adds the hint and the error of `field`, a form's, in a column.
    pub(super) fn hints(&mut self, field: &WidgetInstance, at: At) -> Option<()> {
        self.slot(field, "hint", SMALL, Role::Muted, at)?;
        let error = field.child_in("error").is_some_and(|error| error.text("text") != Some(""));
        if !error || !is_invalid(field) {
            return self.slot(field, "error", SMALL, Role::Muted, at);
        }
        let em = self.metrics.em;
        let mut style = Style { align_items: Some(AlignItems::FLEX_START), ..Style::default() };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        let row = self.group(style, at)?;
        self.icon(What::Icon(Icon::CircleCross, Role::Danger), em, row)?;
        self.slot(field, "error", SMALL, Role::Danger, row)
    }
}

fn is_invalid(field: &WidgetInstance) -> bool {
    field.flag("invalid") == Some(true)
}

#[cfg(test)]
mod tests {
    use s4_rui::{Node, view};

    use super::*;
    use crate::{Kept, Rect, view::testing::*};

    /// A field that is `invalid`, or not yet.
    fn field(invalid: bool) -> Node<()> {
        let field = view::form_field(view::button("Choose", ())).label(view::text("Hotel"));
        field.hint(view::text("Near the station")).error(view::text("Choose a hotel")).invalid(invalid).build()
    }

    /// A field's label is over its control, and its hint and its error under it; once it is
    /// invalid its error has an icon, and stands out from the hint.
    #[test]
    fn a_field_s_error_stands_out_once_it_is_invalid() {
        for invalid in [false, true] {
            let layout = laid_out(&document(view::column().child(field(invalid))));
            let tops =
                ["Hotel", "Choose", "Near the station", "Choose a hotel"].map(|text| rect_of(&layout, text)[0][1]);
            assert!(tops.is_sorted_by(|above, below| above < below), "{tops:?}");
            let hint = Mark::Text("Near the station", Role::Muted);
            let error = |role| Mark::Text("Choose a hotel", role);
            let quiet = [hint, error(Role::Muted)];
            let loud = [hint, Mark::Icon(Icon::CircleCross, Role::Danger), error(Role::Danger)];
            assert!(marks(&layout).ends_with(if invalid { &loud } else { &quiet }), "{:?}", marks(&layout));
        }
        assert_readable(view::column().child(field(false)).child(field(true)));
    }

    /// What is said of a checkbox or a switch is under its label and nearer to it than to the
    /// next one, though the app leaves no gap, and to press as it is.
    #[test]
    fn a_toggle_s_hint_is_its_own() {
        let checkbox = |label: &str| view::checkbox(label, false, |_| ());
        let switch = |label: &str| view::switch(label, false, |_| ());
        for toggle in [checkbox, switch] as [fn(&str) -> Node<()>; 2] {
            for invalid in [false, true] {
                let field = |label: &str, hint: &str, error: &str| {
                    view::form_field(toggle(label)).hint(view::text(hint)).error(view::text(error)).invalid(invalid)
                };
                let long = "Not between ten at night and seven in the morning. ".repeat(2);
                let first = field("Reminders", "An hour before", long.trim()).build();
                let next = field("News", "Once a week", "Not now").build();
                let layout = laid_out(&document(view::column().child(first).child(next)));
                let [label, hint, error, next] =
                    ["Reminders", "An hour before", long.trim(), "News"].map(|text| rect_of(&layout, text));
                assert!(near(label[0][0], hint[0][0]) && near(label[1][1], hint[0][1]), "{label:?} {hint:?}");
                assert!(near(hint[1][1], error[0][1]) && error[1][0] < WIDTH, "{hint:?} {error:?}");
                assert!(next[0][1] - error[1][1] > 0.9 * LINE, "{error:?} {next:?}");
                let view = drawn(&layout, None);
                let target =
                    |rect: Rect| target_at(&view, [rect[0][0] + 1.0, (rect[0][1] + rect[1][1]) / 2.0]).unwrap();
                assert!(target(label) == target(hint) && target(label) != target(next));
                assert_readable(view::column().child(field("Reminders", "An hour before", "Not now").build()));
            }
        }
    }

    /// A toggle in a field is otherwise as any control: left out where it is too deep, and a
    /// group of its own for the keys if it says so, without what is said of it.
    #[test]
    fn a_toggle_in_a_field_is_a_control() {
        let toggle = || view::checkbox("Choose", false, |_| ());
        let shows = |control: Node<()>, depth| {
            let field = view::form_field(control).build();
            let nested = (0..depth).fold(field, |node, _| view::column().child(node).into());
            let mut document = document(view::column());
            document.root.children = vec![s4_rui::View::new(nested).into_protocol()];
            laid_out(&document).items.iter().any(|item| item.what.text().is_some())
        };
        let shown = [61, 62, 63, 64].map(|depth| shows(view::button("Choose", ()).into(), depth));
        assert!(shown[0] && !shown[3]);
        assert_eq!([61, 62, 63, 64].map(|depth| shows(toggle(), depth)), shown);

        let group = toggle().navigation_composite("Choices").unwrap();
        let field = view::form_field(group).hint(view::link("Why?", "s4:/why")).build();
        let form = view::column().child(field).button("Send", ()).navigation_composite("Form").unwrap();
        let layout = laid_out(&document(view::column().child(form)));
        let [toggle, why, send] = layout.presses(&Kept::default())[..] else { panic!("{:?}", layout.items) };
        assert_eq!((toggle.group, why.group), (toggle.target.node, send.group));
        assert_ne!(toggle.group, send.group);
    }

    /// An invalid field with nothing to say of its error shows no icon alone.
    #[test]
    fn a_field_s_error_has_its_icon_only_with_its_text() {
        let field = || view::form_field::<()>(view::text("Harbour hotel")).invalid(true);
        for field in [field(), field().error(view::text(""))] {
            let layout = laid_out(&document(view::column().child(field.build())));
            assert!(!layout.items.iter().any(|item| matches!(item.what, What::Icon(..))));
        }
    }
}
