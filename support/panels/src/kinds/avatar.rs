//! `s4.avatar`: two initials at most on a disc two lines high, if it has no size of its
//! own, ringed in its tone's colour. To warn and to tell of danger look the same: what a tone
//! means is for the text beside it to say. Its photo is dropped, as panels draw no pictures
//! yet.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, JustifyContent, Size, Style};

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
        let own = self.style(node.layout, at);
        let side = |own: Dimension| if own.is_auto() { Dimension::length(SIDE * line) } else { own };
        let style = Style {
            size: Size { width: side(own.size.width), height: side(own.size.height) },
            align_items: Some(AlignItems::CENTER),
            justify_content: Some(JustifyContent::CENTER),
            flex_shrink: 0.0,
            ..own
        };
        let border = tone(node).map(|(_, tone)| tone);
        let disc = What::Box(Surface { fill: Some(Role::Raised), border, radius: f32::INFINITY });
        let inside = self.add(Item::new(Some(node.id), disc), style, at)?;
        let initials: String = node.text("initials").unwrap_or_default().chars().take(2).collect();
        let initials = self.text(&initials, em, Role::Text);
        self.part(initials, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Tone, view};

    use super::*;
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

    /// An avatar is a disc of the size the app gives it, if it does.
    #[test]
    fn an_avatar_has_the_app_s_size() {
        let avatar = view::avatar::<()>("Ada Lovelace", Tone::Neutral, None).width_units(8.0);
        let [from, to] = around(&laid_out(&document(view::column().child(avatar))), "AL").rect;
        assert!(near(to[0] - from[0], 8.0 * 16.0), "{from:?} to {to:?}");
    }

    /// Its tone is a ring of its colour, and its initials can be read.
    #[test]
    fn an_avatar_is_ringed_in_its_tone() {
        let rings = [None, Some(Role::Muted), Some(Role::Accent), Some(Role::Danger), Some(Role::Danger)];
        for (tone, ring) in TONES.into_iter().zip(rings) {
            let layout = laid_out(&document(view::avatar("Mae West", tone, None)));
            assert_eq!(marks(&layout), [Mark::Surface(Some(Role::Raised), ring), Mark::Text("MW", Role::Text)]);
        }
        assert_readable(
            TONES.into_iter().fold(view::row(), |row, tone| row.child(view::avatar("Mae West", tone, None))),
        );
    }
}
