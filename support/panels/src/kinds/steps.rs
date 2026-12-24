//! `s4.steps`: steps in their order, to press, with a line from each to the next. A step
//! has its number in a ring, or a check once it is done, and the one the user is at is
//! chosen. The variant of a step's button is dropped, and so is whether it expands.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, FlexDirection, FlexWrap, Size, Style};

use super::{HAIRLINE, Props, looks::*};
use crate::{
    Icon, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// How large a step's ring is, in ems, no higher than a line; and how long what connects two
/// steps is, in `ch`.
const RING: f32 = 1.25;
const CONNECTOR: f32 = 2.0;

impl Tree {
    pub(super) fn steps(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let style = Style {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            gap: gap(APART * ch, APART * ch),
            align_items: Some(AlignItems::CENTER),
            ..self.style(node.layout, at)
        };
        let inside = self.add(Item::new(Some(node.id), ROOM), style, at)?;
        let current = node.count("at").unwrap_or_default();
        (0..).zip(&node.children).try_for_each(|(index, step)| {
            if index > 0 {
                let role = if index <= current { Role::Accent } else { Role::Border };
                let connector = What::Box(Surface { fill: Some(role), ..Surface::default() });
                let size = Size::from_lengths(CONNECTOR * ch, HAIRLINE);
                self.add(Item::new(None, connector), Style { size, ..Style::default() }, inside)?;
            }
            let at = inside.zoned(step);
            let (surface, ring, text) = match shown_as(step, Role::Text) {
                Role::Text if index < current => (Surface::default(), Role::Accent, Role::Text),
                Role::Text if index == current => (CHOSEN, Role::Text, Role::Text),
                Role::Text => (Surface::default(), Role::Border, Role::Muted),
                role => (Surface::default(), role, role),
            };
            let surface = Surface { radius: CONTROL_RADIUS * line, ..surface };
            let step_at = self.pressed(step, index == current, surface, self.control(step.layout, at), at)?;
            let what = What::Box(Surface { border: Some(ring), radius: RING / 2.0 * em, ..Surface::default() });
            let mark = self.add(Item::new(None, what), centred(RING * em), step_at)?;
            if index < current {
                self.icon(What::Icon(Icon::Check, ring), em, mark)?;
            } else {
                let number = self.text(&(index + 1).to_string(), SMALL * em, text);
                self.part(number, mark)?;
            }
            let label = self.text(step.text("label").unwrap_or_default(), em, text);
            self.part(label, step_at)
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::view;

    use crate::{Icon, Key, Role, view::testing::*};

    fn planets() -> Used<u8> {
        Used::new(|| view::steps(1).step("Mercury", 0).step("Venus", 1).step("Earth", 2).build())
    }

    /// The steps done have a check and the others their number, the one the user is at is
    /// chosen, and what connects two is lit as far as that; and each is pressed as itself.
    #[test]
    fn steps_say_how_far_the_user_is() {
        let mut app = planets();
        let ring = |role| Mark::Surface(None, Some(role));
        let done = [ring(Role::Accent), Mark::Icon(Icon::Check, Role::Accent), Mark::Text("Mercury", Role::Text)];
        let at = [
            Mark::Surface(Some(Role::Accent), None),
            Mark::Surface(Some(Role::Chosen), Some(Role::Accent)),
            ring(Role::Text),
            Mark::Text("2", Role::Text),
            Mark::Text("Venus", Role::Text),
        ];
        let next = [
            Mark::Surface(Some(Role::Border), None),
            ring(Role::Border),
            Mark::Text("3", Role::Muted),
            Mark::Text("Earth", Role::Muted),
        ];
        assert_eq!(marks(&app.layout), [&done[..], &at, &next].concat());
        assert_eq!([0, 1, 2].map(|step| app.press(step)), [Some(0), Some(1), Some(2)]);
    }

    /// What connects two steps is between them, and keeps off both.
    #[test]
    fn steps_are_connected() {
        let layout = planets().layout;
        let [mercury, venus, earth] = ["Mercury", "Venus", "Earth"].map(|name| around(&layout, name).rect);
        for (role, [from, to]) in [(Role::Accent, [mercury, venus]), (Role::Border, [venus, earth])] {
            let connectors = filled_with(&layout, role);
            let [[[left, _], [right, _]]] = connectors[..] else { panic!("{connectors:?}") };
            assert!(from[1][0] < left && right < to[0][0], "{connectors:?} {from:?} {to:?}");
        }
    }

    /// Steps there is no room for go under the first, clear of those.
    #[test]
    fn steps_wrap_clear_of_each_other() {
        let steps = view::steps(0).step("Mercury", ()).step("Venus", ()).step("Earth", ()).build();
        let layout = laid_out(&document(view::column().child(steps.width_units(26.0))));
        let [first, last] = ["Mercury", "Earth"].map(|name| around(&layout, name).rect);
        assert!(near(last[0][1] - first[1][1], 0.5 * CH), "{first:?} {last:?}");
    }

    /// The keys come to the steps at the one the user is at.
    #[test]
    fn steps_are_entered_where_the_user_is() {
        let steps = view::steps(1).step("Mercury", ()).step("Venus", ()).build();
        let (layout, mut kept, view) = shown(view::column().child(steps));
        layout.key(&view, &mut kept, Key::Tab);
        assert_eq!(kept.focus().map(|target| target.node), around(&layout, "Venus").node);
    }

    /// Steps can be read, done or not.
    #[test]
    fn steps_can_be_read() {
        assert_readable(view::steps(1).step("a", ()).step("b", ()).step("c", ()).build());
    }
}
