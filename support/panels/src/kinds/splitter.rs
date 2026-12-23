//! `s4.splitter`: its two sides, each with its share of the room, and a line between.
//! It cannot be resized yet: `min`, which bounds that, is dropped, as is sending a `ratio`.

use s4_protocol::WidgetInstance;
use taffy::{Dimension, FlexDirection, Style};

use super::{Props, looks::*};
use crate::layout::{At, Item, Metrics, Tree};

impl Tree {
    pub(super) fn splitter(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let down = node.text("axis") == Some("col");
        let style = Style {
            flex_direction: if down { FlexDirection::Column } else { FlexDirection::Row },
            gap: gap(BESIDE * ch, BY_LINE * line),
            ..self.style(node.layout, at)
        };
        let inside = self.add(Item::new(Some(node.id), ROOM), at.fill(style), at)?;
        let ratio = node.number("ratio").unwrap_or(0.5).clamp(0.0, 1.0) as f32;
        node.children.iter().zip([ratio, 1.0 - ratio]).enumerate().try_for_each(|(index, (side, share))| {
            if index > 0 {
                self.line(None, inside)?;
            }
            let style = Style {
                flex_direction: FlexDirection::Column,
                flex_grow: share,
                flex_basis: Dimension::length(0.0),
                ..Style::default()
            };
            let side_at = self.group(style, inside)?;
            self.node(side, side_at)
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::Value;
    use s4_rui::view;

    use crate::view::testing::*;

    /// The sides have their shares of the room, across or down, and what is between them is
    /// the same.
    #[test]
    fn the_sides_have_their_shares() {
        let splitter = || view::splitter(view::text("Sun"), view::text("Moon"), 0.25, 0.1, |_| ());
        for (splitter, axis) in [(splitter(), 0), (splitter().vertical(), 1)] {
            let layout = laid_out(&document(splitter.build()));
            assert_in_panel(&drawn(&layout, None));
            let [sun, moon] = ["Sun", "Moon"].map(|name| around(&layout, name).rect);
            let [first, second] = [sun, moon].map(|side| side[1][axis] - side[0][axis]);
            assert!((first * 3.0 - second).abs() < 4.0, "{sun:?} {moon:?}");
            assert!(near(sun[0][1 - axis], moon[0][1 - axis]) && sun[1][axis] < moon[0][axis]);
        }
    }

    /// A ratio that makes no sense is still drawn.
    #[test]
    fn a_senseless_ratio_is_drawn() {
        for ratio in [f64::MIN, f64::MAX] {
            let mut document = document(view::splitter(view::text("a"), view::text("b"), 0.5, 0.1, |_| ()).build());
            document.root.props.insert("ratio".into(), Value::float(ratio).unwrap());
            assert_in_panel(&drawn(&laid_out(&document), None));
        }
    }
}
