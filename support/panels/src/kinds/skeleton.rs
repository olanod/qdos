//! `s4.skeleton`: bars where lines of text will be. No more of them than a panel holds are
//! drawn, however many it says.

use std::iter;

use s4_protocol::{Length, WidgetInstance};
use taffy::{Dimension, LengthPercentageAuto, Size, Style};

use super::Props;
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// How wide each bar is of the whole, in turn, as the lines of a paragraph are.
const WIDTHS: [f32; 4] = [0.94, 1.0, 0.88, 0.6];
/// How high a bar is, in lines, and how wide a line, with nothing to say so, in `ch`.
const HIGH: f32 = 0.5;
const WIDE: f32 = 24.0;

impl Tree {
    pub(super) fn skeleton(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, height, .. } = self.metrics;
        let mut style = self.style(node.layout, at);
        if node.layout.width == Length::Auto {
            style.min_size.width = Dimension::length(WIDE * ch);
        }
        let inside = self.add(Item::new(Some(node.id), What::Box(Surface::default())), style, at)?;
        let bar = Surface { fill: Some(Role::Raised), border: None, radius: line };
        let between = LengthPercentageAuto::length((1.0 - HIGH) / 2.0 * line);
        let lines = (1..=node.count("lines").unwrap_or(1)).take((height / line).ceil() as usize);
        iter::zip(lines, WIDTHS.into_iter().cycle()).try_for_each(|(_, share)| {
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
    use crate::view::testing::*;

    /// How many bars a skeleton of `lines` draws, and where what is under it is.
    fn bars(lines: u16) -> (usize, f32) {
        let layout = laid_out(&document(view::scroll().child(view::skeleton(lines)).text("under")));
        let bars = layout.items.iter().filter(|item| matches!(item.what, What::Box(Surface { fill: Some(_), .. })));
        (bars.count(), rect_of(&layout, "under")[0][1])
    }

    /// A skeleton has a bar for each line of text to come, and is as high as they will be;
    /// one longer than the panel fills it.
    #[test]
    fn a_skeleton_is_as_high_as_its_lines() {
        assert_eq!(bars(3), (3, 3.0 * LINE));
        assert_eq!(bars(100), (VIEWPORT.rows as usize, HEIGHT));
    }
}
