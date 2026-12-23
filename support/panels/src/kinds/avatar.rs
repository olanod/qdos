//! `s4.avatar`: initials on a disc two lines high, whatever size it is given, in its
//! tone's colour. Its photo is dropped, as panels draw no pictures yet.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, JustifyContent, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// How high and how wide the disc is, in lines.
const SIDE: f32 = 2.0;

impl Tree {
    pub(super) fn avatar(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let (fill, role) = tone(node).map_or((Role::Raised, Role::Text), |(_, tone)| (tone, Role::OnAccent));
        let side = SIDE * line;
        let style = Style {
            size: Size::from_lengths(side, side),
            align_items: Some(AlignItems::CENTER),
            justify_content: Some(JustifyContent::CENTER),
            flex_shrink: 0.0,
            ..Style::default()
        };
        let disc = What::Box(Surface { fill: Some(fill), border: None, radius: side });
        let inside = self.add(Item::new(Some(node.id), disc), style, at)?;
        let initials = self.text(node.text("initials").unwrap_or_default(), em, role);
        self.part(initials, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Tone, view};

    use crate::view::testing::*;

    /// An avatar is as wide as it is high, beside a text that needs all the width, and its
    /// initials are in its middle.
    #[test]
    fn an_avatar_is_a_disc_around_its_initials() {
        let long = "A long story, told again. ".repeat(4);
        let row = view::row().child(view::avatar("Ada Lovelace", Tone::Neutral, None)).text(long);
        let layout = laid_out(&document(view::column().child(row)));
        let ([from, to], [text_from, text_to]) = (around(&layout, "AL").rect, rect_of(&layout, "AL"));
        assert_eq!((from, to), ([0.0; 2], [2.0 * LINE; 2]));
        for side in [0, 1] {
            assert!(near(text_from[side] - from[side], to[side] - text_to[side]), "{text_from:?} to {text_to:?}");
        }
    }

    /// Its initials can be read on every tone.
    #[test]
    fn an_avatar_can_be_read() {
        let tones = [Tone::Neutral, Tone::Info, Tone::Success, Tone::Warn, Tone::Danger];
        assert_readable(
            tones.into_iter().fold(view::row(), |row, tone| row.child(view::avatar("Mae West", tone, None))),
        );
    }
}
