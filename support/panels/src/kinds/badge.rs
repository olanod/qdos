//! `s4.badge`: a small label in a pill, a line high, with its tone's icon before it,
//! and quiet if it has none.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, LengthPercentage, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// What is either side of its label, in `ch`.
const BESIDE: f32 = 1.0;

impl Tree {
    pub(super) fn badge(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let mut style = Style {
            align_items: Some(AlignItems::CENTER),
            min_size: Size::from_lengths(0.0, line),
            padding: padding(BESIDE * ch, 0.0),
            ..Style::default()
        };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        let seat = self.seat(node, at)?;
        let pill = What::Box(Surface { radius: line, ..PLATE });
        let inside = self.add(Item::new(None, pill), style, seat)?;
        let tone = tone(node);
        if let Some((icon, role)) = tone {
            self.icon(What::Icon(icon, role), em, inside)?;
        }
        let role = if tone.is_some() { Role::Text } else { Role::Muted };
        let label = self.text(node.text("label").unwrap_or_default(), SMALL * em, role);
        self.part(label, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Tone, view};

    use crate::{Icon, view::testing::*};

    /// A badge is as wide as its label, whatever stretches it, and in the middle of a row.
    #[test]
    fn a_badge_is_as_large_as_its_label() {
        let badge = |label| view::badge(label, Tone::Neutral);
        let row = view::row().button("Join", ()).child(badge("New"));
        let layout = laid_out(&document(view::column().child(badge("Beta")).child(row)));
        let [alone, beside] = ["Beta", "New"].map(|label| around(&layout, label).rect);
        let [button_left, button_right] = around(&layout, "Join").rect;
        assert_eq!(alone[0], [0.0, 0.0]);
        assert!(alone[1][0] < 0.3 * WIDTH && near(alone[1][1], LINE), "{alone:?}");
        assert!(near(beside[1][1] - beside[0][1], LINE), "{beside:?}");
        assert!(near(beside[0][1] + beside[1][1], button_left[1] + button_right[1]), "{beside:?}");
    }

    /// Each tone but the neutral one has an icon of its own, and can be read.
    #[test]
    fn a_tone_is_told_by_its_icon() {
        let badges = || TONES.into_iter().fold(view::row(), |row, tone| row.child(view::badge("Tone", tone)));
        let view = drawn(&laid_out(&document(badges())), None);
        let known = [Icon::CircleInfo, Icon::CircleCheck, Icon::TriangleAlert, Icon::CircleCross].map(Icon::uv);
        let shown: Vec<_> = level(&view).ink.iter().map(|quad| quad.uv).filter(|uv| known.contains(uv)).collect();
        assert_eq!(shown, known);
        assert_readable(badges());
    }
}
