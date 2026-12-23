//! `s4.status-bar`: small text in a strip: at its start, in its middle, and at its end.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// What is above and below its text, in lines, and beside it and between its parts, in `ch`.
const ABOVE: f32 = 0.25;
const BESIDE: f32 = 1.0;
const GAP: f32 = 2.0;

impl Tree {
    pub(super) fn status_bar(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let [above, beside, gap] = [ABOVE * line, BESIDE * ch, GAP * ch].map(LengthPercentage::length);
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            padding: taffy::Rect { left: beside, right: beside, top: above, bottom: above },
            ..self.style(node.layout, at)
        };
        style.gap.width = gap;
        let strip = What::Box(Surface { fill: Some(Role::Surface), border: None, radius: ROW_RADIUS * line });
        let inside = self.add(Item::new(Some(node.id), strip), style, at)?;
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
            let part = self.add(Item::new(None, What::Box(Surface::default())), style, inside)?;
            self.slot(node, slot, SMALL, Role::Muted, part)?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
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
        let layout = laid_out(&document(
            view::column().child(bar().center(view::text("3 of 12")).end(view::text("OK")).build()),
        ));
        let [start, center, end] = ["Copying files", "3 of 12", "OK"].map(|text| rect_of(&layout, text));
        assert!(near(center[0][0], WIDTH - center[1][0]), "{center:?}");
        assert!(near(start[0][0], WIDTH - end[1][0]), "{start:?} {end:?}");
        assert_readable(bar().build());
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
