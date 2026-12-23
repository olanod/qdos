//! `s4.alert`: a plate with its tone's icon beside its title and its body, and its actions at
//! its end, or under them where there is no room beside. The app's own icon comes after its
//! tone's, unless it is the same.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, FlexWrap, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Role,
    layout::{At, Metrics, Tree, What},
};

/// What is between its icon, its text and its actions, in `ch`, and above actions that are
/// under its text, in lines.
const GAP: f32 = 1.0;
const ABOVE: f32 = 0.5;
/// How much of its width is its message's, at least: with less its actions go under it.
const MESSAGE: f32 = 0.3;

impl Tree {
    pub(super) fn alert(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let gap = gap(GAP * ch, ABOVE * line);
        let style = Style {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            gap,
            align_items: Some(AlignItems::CENTER),
            ..self.style(node.layout, at)
        };
        let inside = self.plate(node, style, at)?;

        let style = Style {
            flex_basis: Dimension::percent(MESSAGE),
            flex_grow: 1.0,
            align_items: Some(AlignItems::FLEX_START),
            gap,
            ..Style::default()
        };
        let message = self.group(style, inside)?;
        let (toned, role) = tone(node).unzip();
        let role = role.unwrap_or(Role::Muted);
        let own = node.child_in("icon").filter(|icon| icon.children.is_empty());
        let own = own.and_then(|icon| icon_for(icon.text("text")?));
        for icon in toned.into_iter().chain(own.filter(|_| own != toned)) {
            // As high as a line, so beside the first.
            self.icon(What::Icon(icon, role), line, message)?;
        }
        if own.is_none() {
            self.slot(node, "icon", 1.0, role, message)?;
        }
        let style = Style { flex_direction: FlexDirection::Column, flex_grow: 1.0, ..Style::default() };
        let texts = self.group(style, message)?;
        let body = if node.child_in("title").is_some() { Role::Muted } else { Role::Text };
        // Each in a row, as S4 has them, so that what grows there grows across.
        for (name, role) in [("title", Role::Text), ("body", body)] {
            let Some(said) = node.child_in(name) else { continue };
            let row = self.group(Style::default(), texts)?;
            self.node(said, row.look(1.0, role))?;
        }
        self.slot(node, "actions", 1.0, Role::Text, inside)
    }
}

/// The icon for `mark`, one of the characters S4 has as an alert's icon, if panels have it.
fn icon_for(mark: &str) -> Option<Icon> {
    match mark {
        "ℹ" => Some(Icon::CircleInfo),
        "✓" => Some(Icon::CircleCheck),
        "⚠" => Some(Icon::TriangleAlert),
        "×" => Some(Icon::CircleCross),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::CrossAlign;
    use s4_rui::{Node, Tone, view};

    use super::*;
    use crate::view::testing::*;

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

    /// An alert's tone has its icon and its colour, and its body is quieter than its title.
    /// The app's own icon comes after the tone's, unless it is the same, and whatever it is
    /// it shows.
    #[test]
    fn an_alert_shows_its_tone_and_all_the_app_says() {
        let shown = |icon: Node<()>, tone| {
            let alert = view::alert(view::text("Due at noon")).title(view::text("Rain")).icon(icon).tone(tone);
            laid_out(&document(alert.build()))
        };
        let texts = [Mark::Text("Rain", Role::Text), Mark::Text("Due at noon", Role::Muted)];
        let icon = |icon, role| Mark::Icon(icon, role);
        for (own, tone, icons) in [
            ("", Tone::Info, &[icon(Icon::CircleInfo, Role::Muted)][..]),
            ("✓", Tone::Success, &[icon(Icon::CircleCheck, Role::Accent)]),
            ("", Tone::Warn, &[icon(Icon::TriangleAlert, Role::Danger)]),
            ("✓", Tone::Danger, &[icon(Icon::CircleCross, Role::Danger), icon(Icon::CircleCheck, Role::Danger)]),
            ("⚠", Tone::Neutral, &[icon(Icon::TriangleAlert, Role::Muted)]),
            ("A1", Tone::Warn, &[icon(Icon::TriangleAlert, Role::Danger), Mark::Text("A1", Role::Danger)]),
        ] {
            let layout = shown(view::text(own), tone);
            let marks: Vec<_> = marks(&layout).into_iter().filter(|mark| !matches!(mark, Mark::Text("", _))).collect();
            assert_eq!(marks, [&[A_PLATE], icons, &texts].concat(), "{own} {tone:?}");
        }
        let button = shown(view::button("Mute", ()).into(), Tone::Warn);
        assert_eq!(drawn(&button, None).targets().len(), 1);
    }

    /// Where nothing stretches an alert, it is no wider than its parent, and its text wraps.
    #[test]
    fn an_alert_stays_in_its_parent() {
        let body = "No water has flowed since the morning, and the beds are dry.";
        for align in [CrossAlign::Start, CrossAlign::Center, CrossAlign::End] {
            let alert = view::alert(view::text(body)).actions(view::button("Look", ())).build();
            let layout = laid_out(&document(view::column().align(align).child(alert)));
            let [plate, button] = filled(&layout)[..] else { panic!("{:?}", layout.items) };
            assert!(plate[0][0] >= 0.0 && plate[1][0] <= WIDTH, "{align:?}: {plate:?}");
            assert!(button[1][0] < plate[1][0] && button[1][1] < plate[1][1], "{align:?}: {button:?} in {plate:?}");
        }
    }

    /// What takes the room left across a row has it in an alert too.
    #[test]
    fn what_grows_in_an_alert_grows_across() {
        let grown = |text| view::column().width_units(0.0).grow(1.0).text(text);
        let (title, body) = ("The pump has stopped", "The beds are dry since the morning");
        let alert = view::alert(grown(body)).title(grown(title)).build();
        let layout = laid_out(&document(view::column().child(alert)));
        let [title, body] = [title, body].map(|text| rect_of(&layout, text));
        for [[_, top], [right, bottom]] in [title, body] {
            assert!(near(bottom - top, LINE) && right > 0.9 * WIDTH, "{title:?} {body:?}");
        }
    }

    /// Where nothing stretches an alert, it is as wide as what it says.
    #[test]
    fn an_alert_is_as_wide_as_its_text() {
        for align in [CrossAlign::Start, CrossAlign::Center] {
            let alert = view::alert(view::text("The beds are dry")).title(view::text("The pump has stopped"));
            let column = view::column().align(align).child(alert.actions(view::button("Look", ())).build());
            let layout = laid_out(&document(column));
            for text in ["The pump has stopped", "The beds are dry", "Look"] {
                let [[_, top], [_, bottom]] = rect_of(&layout, text);
                assert!(near(bottom - top, LINE), "{text}: {top} to {bottom}");
            }
        }
    }

    /// Where there is no room for an alert's actions beside its text, they are under it, and
    /// all of them can be pressed.
    #[test]
    fn an_alert_s_actions_go_under_its_text() {
        let actions = view::row().button("Later", ()).button("Restart", ());
        let alert = view::alert(view::text("The pump has stopped")).actions(actions).build();
        let layout = laid_out(&document(view::row().child(view::column().width_units(24.0).child(alert))));
        let [plate, later, restart] = filled(&layout)[..] else { panic!("{:?}", layout.items) };
        for button in [later, restart] {
            assert!(rect_of(&layout, "The pump has stopped")[1][1] < button[0][1], "{button:?}");
            assert!(button[1][0] < plate[1][0] && button[1][1] < plate[1][1], "{button:?} in {plate:?}");
        }
    }

    /// An alert can be read in every tone.
    #[test]
    fn an_alert_can_be_read() {
        let alert = |tone| view::alert(view::text("It is due at noon")).title(view::text("Rain")).tone(tone).build();
        assert_readable(TONES.into_iter().fold(view::column(), |column, tone| column.child(alert(tone))));
    }
}
