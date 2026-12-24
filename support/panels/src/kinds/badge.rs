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
    /// How wide a badge is, its label being `label` ems wide at the body's size.
    pub(super) fn badge_width(&self, node: &WidgetInstance, label: f32) -> f32 {
        let Metrics { ch, em, .. } = self.metrics;
        let icon = tone(node).map_or(0.0, |_| 1.0 + ICON_GAP);
        (SMALL * label + icon) * em + 2.0 * BESIDE * ch
    }

    pub(super) fn badge(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let seat = self.seat(node, at)?;
        self.pill(node, seat)
    }

    /// Adds the pill of `node`, a badge, to its `seat`, a row that does not stretch it.
    pub(super) fn pill(&mut self, node: &WidgetInstance, seat: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let mut style = Style {
            align_items: Some(AlignItems::CENTER),
            min_size: Size::from_lengths(0.0, line),
            padding: padding(BESIDE * ch, 0.0),
            ..Style::default()
        };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        let pill = What::Box(Surface { radius: line, border: Some(Role::Raised), ..QUIET });
        let inside = self.add(Item::new(None, pill), style, seat)?;
        let tone = tone(node);
        if let Some((icon, role)) = tone {
            self.icon(What::Icon(icon, role), em, inside)?;
        }
        let role = if tone.is_some() { Role::Text } else { Role::Muted };
        let Some(label) = node.text("label").filter(|label| !label.is_empty()) else { return Some(()) };
        let label = self.text(label, SMALL * em, role);
        // Where there is no room for its longest word, the pill cuts it.
        let style = Style { min_size: Size::from_lengths(0.0, 0.0), ..Style::default() };
        self.add(Item::new(None, label), style, inside).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Tone, view};

    use super::*;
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

    /// Each tone but the neutral one, which is quiet, has an icon of its own, and can be read.
    #[test]
    fn a_tone_is_told_by_its_icon() {
        let badge = |tone| view::badge::<()>("Tone", tone);
        let pill = Mark::Surface(Some(Role::Surface), Some(Role::Raised));
        let icons = [
            None,
            Some(Mark::Icon(Icon::CircleInfo, Role::Muted)),
            Some(Mark::Icon(Icon::CircleCheck, Role::Accent)),
            Some(Mark::Icon(Icon::TriangleAlert, Role::Danger)),
            Some(Mark::Icon(Icon::CircleCross, Role::Danger)),
        ];
        for (tone, icon) in TONES.into_iter().zip(icons) {
            let label = Mark::Text("Tone", if icon.is_some() { Role::Text } else { Role::Muted });
            let expected: Vec<_> = [Some(pill), icon, Some(label)].into_iter().flatten().collect();
            assert_eq!(marks(&laid_out(&document(badge(tone)))), expected);
        }
        assert_readable(TONES.into_iter().fold(view::row(), |row, tone| row.child(badge(tone))));
    }

    /// A label too long for the panel is cut by its pill, and one in a crowded row is whole; and
    /// an icon with no label is in the middle of its pill.
    #[test]
    fn a_badge_holds_its_label() {
        let long = "unbreakable".repeat(6);
        let badge = view::badge::<()>(&long, Tone::Info);
        let layout = laid_out(&document(view::column().child(badge).child(view::badge("", Tone::Info))));
        let ([from, to], [text_from, text_to]) = (around(&layout, &long).rect, rect_of(&layout, &long));
        assert!(
            [0, 1].iter().all(|&side| from[side] <= text_from[side] && text_to[side] <= to[side]),
            "{text_from:?} {text_to:?} in {from:?} {to:?}"
        );
        assert!(to[0] <= WIDTH, "{to:?}");
        let row = view::row().child(view::badge("New", Tone::Info)).text("A long story, told again. ".repeat(4));
        let [from, to] = rect_of(&laid_out(&document(view::column().child(row))), "New");
        assert!(near(to[1] - from[1], SMALL * LINE), "{from:?} {to:?}");
        let pill = filled(&layout)[1];
        let icon = layout.items.iter().rfind(|item| matches!(item.what, What::Icon(..))).unwrap().rect;
        assert!(near(pill[0][0] + pill[1][0], icon[0][0] + icon[1][0]), "{icon:?} in {pill:?}");
    }
}
