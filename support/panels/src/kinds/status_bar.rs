//! `s4.status-bar`: small text in a row: at its start, in its middle, and at its end.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Surface, Tree, What},
};

/// What is between its parts, in `ch`.
const GAP: f32 = 2.0;

impl Tree {
    pub(super) fn status_bar(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            ..self.style(node.layout, at)
        };
        // Across its parent, whatever that does with the rest of what is in it.
        if style.size.width.is_auto() {
            style.size.width = Dimension::percent(1.0);
        }
        style.gap.width = LengthPercentage::length(GAP * self.metrics.ch);
        let inside = self.add(Item::new(Some(node.id), What::Box(Surface::default())), style, at)?;
        // With a middle, its sides are as wide as each other, so that it is in the middle.
        let sides = if node.child_in("center").is_some() { Dimension::length(0.0) } else { Dimension::auto() };
        for (slot, grow, basis, justify) in [
            ("start", 1.0, sides, JustifyContent::FLEX_START),
            ("center", 0.0, Dimension::auto(), JustifyContent::CENTER),
            ("end", 1.0, sides, JustifyContent::FLEX_END),
        ] {
            let style = Style {
                flex_grow: grow,
                flex_basis: basis,
                align_items: Some(AlignItems::CENTER),
                justify_content: Some(justify),
                ..Style::default()
            };
            let part = self.group(style, inside)?;
            self.slot(node, slot, SMALL, Role::Muted, part)?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::CrossAlign;
    use s4_rui::{StatusBar, view};

    use super::*;
    use crate::view::testing::*;

    fn bar() -> StatusBar<()> {
        view::status_bar().start(view::text("Copying files"))
    }

    /// What is in the middle is in the middle of the bar, whatever is either side of it, and
    /// what is at the end ends as far from its edge as the start starts from its own.
    #[test]
    fn a_status_bar_has_a_start_a_middle_and_an_end() {
        let bar = || bar().center(view::text("3 of 12")).end(view::text("OK")).build();
        for align in [CrossAlign::Stretch, CrossAlign::Start, CrossAlign::Center] {
            let layout = laid_out(&document(view::column().align(align).child(bar())));
            let texts = ["Copying files", "3 of 12", "OK"];
            let [start, center, end] = texts.map(|text| rect_of(&layout, text));
            assert!(near(center[0][0], WIDTH - center[1][0]), "{center:?}");
            assert!(near(start[0][0], WIDTH - end[1][0]), "{start:?} {end:?}");
            assert!(near(start[1][1] - start[0][1], SMALL * LINE), "{start:?}");
            assert_eq!(marks(&layout), texts.map(|text| Mark::Text(text, Role::Muted)));
        }
        assert_readable(bar());
    }

    /// In a row a bar has the room it asks for: its texts are not broken.
    #[test]
    fn a_status_bar_in_a_row_keeps_its_lines() {
        let row = view::row().child(bar().center(view::text("3 of 12")).build()).button("Stop", ());
        let [[_, top], [_, bottom]] = rect_of(&laid_out(&document(view::column().child(row))), "Copying files");
        assert!(near(bottom - top, SMALL * LINE), "{top} to {bottom}");
    }

    /// With nothing in its middle, what is at the start has all the room that is left.
    #[test]
    fn a_long_status_stays_on_a_line() {
        let long = "Reading every card of the seed library";
        let bar = view::status_bar::<()>().start(view::text(long)).end(view::text("OK"));
        let layout = laid_out(&document(view::column().child(bar.build())));
        let [[left, top], [right, bottom]] = rect_of(&layout, long);
        assert!(right - left > WIDTH / 2.0 && near(bottom - top, SMALL * LINE));
    }
}
