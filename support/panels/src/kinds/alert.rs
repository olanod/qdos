//! `s4.alert`: a plate with its tone's icon beside its title and its body, and its actions
//! at its end. An icon of the app's own shows only if the tone is neutral, which has none.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Metrics, Tree, What},
};

/// What is between its icon, its text and its actions, in `ch`.
const GAP: f32 = 1.0;

impl Tree {
    pub(super) fn alert(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let gap = LengthPercentage::length(GAP * ch);
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            ..self.style(node.layout, at)
        };
        style.gap.width = gap;
        let inside = self.plate(node, style, at)?;

        // Its actions have the room they ask for, and its message what is left.
        let rest = Style { flex_grow: 1.0, flex_basis: Dimension::length(0.0), ..Style::default() };
        let mut style = Style { align_items: Some(AlignItems::FLEX_START), ..rest.clone() };
        style.gap.width = gap;
        let message = self.group(style, inside)?;
        match tone(node) {
            // As high as a line, so beside the first.
            Some((icon, role)) => self.icon(What::Icon(icon, role), line, message)?,
            None => self.slot(node, "icon", 1.0, Role::Muted, message)?,
        }
        let style = Style { flex_direction: FlexDirection::Column, ..rest };
        let texts = self.group(style, message)?;
        let body = if node.child_in("title").is_some() { Role::Muted } else { Role::Text };
        self.slot(node, "title", 1.0, Role::Text, texts)?;
        self.slot(node, "body", 1.0, body, texts)?;
        self.slot(node, "actions", 1.0, Role::Text, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Tone, view};

    use super::*;
    use crate::{Icon, view::testing::*};

    /// An alert's icon is beside the first line of its text, however long that is, and its
    /// actions after them, in the middle of its height.
    #[test]
    fn an_alert_is_an_icon_a_message_and_actions() {
        let long = "No water has flowed since the morning, and the beds are dry. ".repeat(3);
        let alert = view::alert(view::text(long.trim())).title(view::text("The pump has stopped")).tone(Tone::Danger);
        let layout = laid_out(&document(view::column().child(alert.actions(view::button("Look", ())).build())));
        let icon = layout.items.iter().find(|item| matches!(item.what, What::Icon(Icon::CircleCross, _))).unwrap().rect;
        let (title, body) = (rect_of(&layout, "The pump has stopped"), rect_of(&layout, long.trim()));
        let [plate, button] = filled(&layout)[..] else { panic!("{:?}", layout.items) };
        let middle = |[[_, top], [_, bottom]]: crate::Rect| (top + bottom) / 2.0;
        assert!(near(middle(icon), middle(title)) && icon[1][0] < title[0][0], "{icon:?} {title:?}");
        assert!(near(title[0][0], body[0][0]) && body[1][1] - body[0][1] > 2.0 * LINE, "{title:?} {body:?}");
        assert!(body[1][0] < button[0][0] && near(middle(button), middle(plate)), "{body:?} {button:?} in {plate:?}");
    }

    /// The app's icon shows in a neutral alert, and the tone's in any other; all can be read.
    #[test]
    fn an_alert_has_one_icon() {
        let alert = |tone| view::alert::<()>(view::text("Rain is due")).icon(view::text("!")).tone(tone).build();
        let marks = |tone| {
            laid_out(&document(alert(tone)))
                .items
                .iter()
                .filter_map(|item| match &item.what {
                    What::Text(text) if text.text == "!" => Some(None),
                    What::Icon(icon, _) => Some(Some(*icon)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(marks(Tone::Neutral), [None]);
        assert_eq!(marks(Tone::Warn), [Some(Icon::TriangleAlert)]);
        assert_readable(TONES.into_iter().fold(view::column(), |column, tone| column.child(alert(tone))));
    }
}
