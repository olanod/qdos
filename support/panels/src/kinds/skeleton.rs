//! `s4.skeleton`: bars where lines of text will be. No more of them than a panel holds are
//! drawn, however many it says.

use s4_protocol::{Length, WidgetInstance};
use taffy::{Dimension, LengthPercentageAuto, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// How wide each bar is of the whole, in turn, as the lines of a paragraph are.
const WIDTHS: [f32; 4] = [0.94, 1.0, 0.88, 0.6];
/// How high a bar is, in lines.
const HIGH: f32 = 0.5;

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

    use crate::view::testing::*;

    /// How many bars a skeleton of `lines` draws, and where what is under it is.
    fn bars(lines: u16) -> (usize, f32) {
        let layout = laid_out(&document(view::scroll().child(view::skeleton(lines)).text("under")));
        (filled(&layout).len(), rect_of(&layout, "under")[0][1])
    }

    /// A skeleton has a bar for each line of text to come, and is as high as they will be;
    /// one longer than the panel fills it.
    #[test]
    fn a_skeleton_is_as_high_as_its_lines() {
        assert_eq!(bars(3), (3, 3.0 * LINE));
        assert_eq!(bars(100), (VIEWPORT.rows as usize, HEIGHT));
    }
}
