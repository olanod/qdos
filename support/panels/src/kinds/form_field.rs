//! `s4.form-field`: a label over a control, and under it a hint, and an error: in danger's
//! colour, after an icon, once the field is invalid, and until then as another hint.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// What is between its parts, in lines.
const GAP: f32 = 0.25;

impl Tree {
    pub(super) fn form_field(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let mut style = self.style(node.layout, at);
        style.gap.height = LengthPercentage::length(GAP * line);
        let inside = self.add(Item::new(Some(node.id), What::Box(Surface::default())), style, at)?;
        self.slot(node, "label", 1.0, Role::Text, inside)?;
        let mut control = inside;
        control.invalid = node.flag("invalid") == Some(true);
        self.slot(node, "control", 1.0, Role::Text, control)?;
        self.slot(node, "hint", SMALL, Role::Muted, inside)?;
        let error = node.child_in("error").is_some_and(|error| error.text("text") != Some(""));
        if !error || !control.invalid {
            return self.slot(node, "error", SMALL, Role::Muted, inside);
        }
        let mut style = Style { align_items: Some(AlignItems::FLEX_START), ..Style::default() };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        let row = self.group(style, inside)?;
        self.icon(What::Icon(Icon::CircleCross, Role::Danger), em, row)?;
        self.slot(node, "error", SMALL, Role::Danger, row)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Node, view};

    use super::*;
    use crate::view::testing::*;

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
