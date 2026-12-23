//! `s4.progress`: a track, filled as far as things are. With no value nobody knows how
//! far, and a stretch of the track is filled that goes to and fro in it.

use s4_protocol::WidgetInstance;
use taffy::{Dimension, JustifyContent, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    view::Motion,
};

/// How high the track is, in lines.
const HIGH: f32 = 0.3;
/// How much of it is filled when nobody knows how far things are.
const UNKNOWN: f32 = 0.3;

impl Tree {
    pub(super) fn progress(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let high = HIGH * line;
        let bar = |fill| Item::new(None, What::Box(Surface { fill: Some(fill), border: None, radius: high }));
        let (share, justify) = match node.number("value") {
            Some(value) => (value.clamp(0.0, 1.0) as f32, JustifyContent::FLEX_START),
            None => (UNKNOWN, JustifyContent::CENTER),
        };
        let track = Style {
            size: Size::from_lengths(WIDE * ch, high),
            flex_grow: 1.0,
            justify_content: Some(justify),
            ..Style::default()
        };
        let seat = self.seat(node, at)?;
        let inside = self.add(bar(Role::Line), track, seat)?;
        if share == 0.0 {
            return Some(());
        }
        // Round at both ends, however little of it there is.
        let filled = Style {
            size: Size { width: Dimension::percent(share), height: Dimension::auto() },
            min_size: Size::from_lengths(high, 0.0),
            ..Style::default()
        };
        let motion = node.number("value").is_none().then_some(Motion::Swings);
        self.add(Item { motion, ..bar(Role::Accent) }, filled, inside).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::view;

    use super::*;
    use crate::{Rect, view::testing::*};

    /// The track, and what is filled of it.
    fn bars(value: Option<f32>) -> (Rect, Option<Rect>) {
        let layout = laid_out(&document(view::column().child(view::progress(value))));
        let mut bars = filled(&layout).into_iter();
        (bars.next().unwrap(), bars.next())
    }

    /// The track goes across its column, and is filled from its left as far as the value
    /// says: not at all at 0, and by a round dot at least once it is more.
    #[test]
    fn progress_fills_its_track() {
        for (value, end) in [(0.5, 0.5 * WIDTH), (1.0, WIDTH), (0.001, HIGH * LINE)] {
            let ([from, to], filled) = bars(Some(value));
            assert!(near(from[0], 0.0) && near(to[0], WIDTH));
            let [filled_from, filled_to] = filled.unwrap();
            assert!(filled_from == from && near(filled_to[0], end) && near(filled_to[1], to[1]), "{value}: {filled:?}");
        }
        assert_eq!(bars(Some(0.0)).1, None);
        let progress = || view::column::<()>().text("Copying").child(view::progress(Some(0.5)));
        let bar = |role| Mark::Surface(Some(role), None);
        assert_eq!(marks(&laid_out(&document(progress())))[1..], [bar(Role::Line), bar(Role::Accent)]);
        assert_readable(progress().child(view::card().body(progress()).build()));
    }

    /// With no value, what is filled is at neither end.
    #[test]
    fn progress_of_unknown_length_is_at_neither_end() {
        let (_, Some([[left, _], [right, _]])) = bars(None) else { panic!("nothing is filled") };
        assert!(left > 0.2 * WIDTH && near(left, WIDTH - right), "{left} to {right}");
    }
}
