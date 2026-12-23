//! `s4.skeleton`: bars where lines of text will be. No more of them than a panel holds are
//! drawn, however many it says.

use s4_protocol::WidgetInstance;
use taffy::{Dimension, FlexDirection, LengthPercentageAuto, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// How wide each bar is of the whole, in turn, as the lines of a paragraph are.
const WIDTHS: [f32; 3] = [1.0, 0.85, 0.6];
/// How high a bar is, in lines.
const HIGH: f32 = 0.5;

impl Tree {
    pub(super) fn skeleton(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, height, .. } = self.metrics;
        let style = Style {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            size: Size { width: Dimension::length(WIDE * ch), height: Dimension::auto() },
            ..Style::default()
        };
        let seat = self.seat(node, at)?;
        let inside = self.group(style, seat)?;
        let bar = Surface { fill: Some(Role::Line), radius: line, ..Surface::default() };
        let between = LengthPercentageAuto::length((1.0 - HIGH) / 2.0 * line);
        let lines = node.count("lines").unwrap_or(1).min((height / line).ceil() as u64) as usize;
        WIDTHS.into_iter().cycle().take(lines).try_for_each(|share| {
            let style = Style {
                size: Size { width: Dimension::percent(share), height: Dimension::length(HIGH * line) },
                margin: taffy::Rect { top: between, bottom: between, ..taffy::Rect::zero() },
                flex_shrink: 0.0,
                ..Style::default()
            };
            self.add(Item::new(None, What::Box(bar)), style, inside).map(drop)
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::view;

    use super::*;
    use crate::{Rect, view::testing::*};

    /// The bars a skeleton of `lines` draws, and where what is under it is.
    fn bars(lines: u16) -> (Vec<Rect>, f32) {
        let layout = laid_out(&document(view::scroll().child(view::skeleton(lines)).text("under")));
        (filled_with(&layout, Role::Line), rect_of(&layout, "under")[0][1])
    }

    /// A skeleton has a bar for each line of text to come, as wide as those of a paragraph,
    /// and is as high as they will be; one longer than the panel fills it.
    #[test]
    fn a_skeleton_is_bars_where_its_lines_will_be() {
        let (three, under) = bars(3);
        let widths: Vec<_> = three.iter().map(|[from, to]| to[0] - from[0]).collect();
        assert!(near(widths[0], WIDTH) && widths.is_sorted_by(|above, below| above > below), "{widths:?}");
        assert!(three.len() == 3 && near(under, 3.0 * LINE));
        let (many, under) = bars(100);
        assert!(many.len() == VIEWPORT.rows as usize && near(under, HEIGHT));
        let skeleton = || view::column::<()>().text("Loading").child(view::skeleton(2));
        assert_readable(skeleton().child(view::card().body(skeleton()).build()));
    }

    /// A skeleton is seen where nothing stretches it, and has no more than the room there is.
    #[test]
    fn a_skeleton_fits_its_place() {
        for (width, bar) in [(10.0, 10.0), (30.0, WIDE)] {
            let column = view::column().align(s4_protocol::CrossAlign::Start).width_units(width);
            let layout = laid_out(&document(view::row().child(column.child(view::skeleton(1)))));
            let [from, to] = filled_with(&layout, Role::Line)[0];
            assert!(near(to[0] - from[0], bar * 16.0), "{from:?} to {to:?}");
        }
    }
}
