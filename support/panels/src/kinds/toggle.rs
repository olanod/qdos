//! `s4.checkbox` and `s4.switch`: what is on or off, its mark before its label. Pressing
//! it turns it, which shows at once.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Surface, Tree, What},
    press::{Does, Press, TOGGLE},
};

/// How high a mark is, and how wide a switch's; the radius of a checkbox's corners; and a
/// switch's knob; all in ems.
const MARK: f32 = 1.3;
const TRACK: f32 = 2.4;
const RADIUS: f32 = 0.35;
const KNOB: f32 = 0.8;

impl Tree {
    /// A box, checked while it is on.
    pub(super) fn checkbox(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let em = self.metrics.em;
        let [inside, mark] = self.toggle(node, node.flag("checked"), MARK, RADIUS, at)?;
        self.add(turned(ROOM, What::Icon(Icon::Check, Role::OnAccent)), square(em), mark)?;
        self.label(node, inside)
    }

    /// A track with a knob, at its end while it is on, and else at its start.
    pub(super) fn switch(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let em = self.metrics.em;
        let [inside, mark] = self.toggle(node, node.flag("on"), TRACK, MARK / 2.0, at)?;
        let knob = |role| What::Box(Surface { fill: Some(role), border: None, radius: KNOB / 2.0 * em });
        self.add(turned(knob(Role::Text), ROOM), square(KNOB * em), mark)?;
        self.add(turned(ROOM, knob(Role::OnAccent)), square(KNOB * em), mark)?;
        self.label(node, inside)
    }

    /// `node`, on or not, to press, and its mark, so wide and its corners so round, in ems:
    /// the place in each.
    fn toggle(&mut self, node: &WidgetInstance, on: Option<bool>, width: f32, radius: f32, at: At) -> Option<[At; 2]> {
        let (on, em) = (on == Some(true), self.metrics.em);
        let row = Surface { radius: CONTROL_RADIUS * self.metrics.line, ..Surface::default() };
        let row = Item {
            press: Some(Press::new(node.id, Part::Whole, Does::Toggle(on))),
            value: Some((TOGGLE, f64::from(u8::from(on)))),
            ..Item::new(Some(node.id), What::Box(row))
        };
        let inside = self.add(row, self.control(node, at), at)?;
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            justify_content: Some(JustifyContent::SPACE_AROUND),
            ..square(MARK * em)
        };
        style.size.width = Dimension::length(width * em);
        let surface = |surface| What::Box(Surface { radius: radius * em, ..surface });
        let filled = Surface { fill: Some(Role::Accent), ..Surface::default() };
        let mark = self.add(turned(surface(CONTROL), surface(filled)), style, inside)?;
        Some([inside, mark])
    }

    fn label(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let label = self.text(node.text("label").unwrap_or_default(), self.metrics.em, Role::Text);
        self.part(label, at)
    }
}

/// A part that is `off`, or `on` while the toggle it is in is on.
fn turned(off: What, on: What) -> Item {
    Item { on: Some((1.0..=1.0, on)), ..Item::new(None, off) }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Document, DocumentStore, Limits, UiEvent, Value};
    use s4_rui::{Node, view};

    use super::*;
    use crate::{Kept, Key, view::testing::*};

    fn both(on: bool) -> Node<()> {
        let column = view::column().child(view::checkbox("Check", on, |_| ()));
        column.child(view::switch("Switch", on, |_| ())).into()
    }

    /// What is on is filled, a checkbox's box with a check and a switch's knob at its end.
    #[test]
    fn a_toggle_looks_as_it_is() {
        let look = |on| {
            let layout = laid_out(&document(both(on)));
            let view = drawn(&layout, None);
            assert_in_panel(&view);
            let checks = level(&view).ink.iter().filter(|quad| quad.uv == Icon::Check.uv()).count();
            let role = if on { Role::OnAccent } else { Role::Text };
            let knob = level(&view).ink.iter().filter(|quad| quad.color == role.color() && is_corner(quad));
            (checks, fills(&view), knob.last().unwrap().rect[0][0])
        };
        let ((none, off, start), (check, on, end)) = (look(false), look(true));
        assert_eq!((none, check), (0, 1));
        assert!(!off.contains(&Role::Accent.color()) && !on.contains(&Role::Raised.color()));
        assert!(end > start + KNOB * EM, "{start} {end}");
    }

    #[test]
    fn a_toggle_can_be_read() {
        assert_readable(both(false));
        assert_readable(both(true));
    }

    /// Pressing it sends what it turns to, from what it shows, which is not what the app
    /// says until it answers: then the app's word shows, or as soon as the node is another.
    #[test]
    fn a_press_shows_until_the_app_answers() {
        let document = document(both(false));
        let layout = laid_out(&document);
        let node = around(&layout, "Check").node.unwrap();
        let mut store = DocumentStore::new(Limits::default());
        store.adopt(document.clone()).unwrap();
        let mut kept = Kept::default();
        let (off, on) = (fills(&layout.draw(&mut kept)), Role::Accent.color());
        kept.focus_on(Some(whole(node)));
        let press = |kept: &mut Kept, sequence| {
            let view = layout.draw(kept);
            let event = layout.key(&view, kept, Key::Char(' ')).unwrap();
            kept.sent(&event, sequence, &store);
            assert!(kept.changed());
            let UiEvent::Action { node: at, name, value: Value::Bool(value) } = event else { panic!("{event:?}") };
            assert_eq!((at, name.as_str()), (node, TOGGLE));
            assert_eq!(fills(&layout.draw(kept)).contains(&on), value);
            value
        };
        assert_eq!([1, 2, 3].map(|sequence| press(&mut kept, sequence)), [true, false, true]);
        let answered = |input_ack, revision| {
            let mut store = DocumentStore::new(Limits::default());
            store.adopt(Document { input_ack, revision, ..document.clone() }).unwrap();
            store
        };
        kept.settle(&answered(2, 1));
        assert!(!kept.changed(), "the last is not answered");
        for (input_ack, revision) in [(3, 1), (u64::MAX, 1), (0, 2)] {
            kept.focus_on(Some(whole(node)));
            layout.draw(&mut kept);
            kept.settle(&answered(input_ack, revision));
            assert!(kept.changed());
            kept.focus_on(None);
            assert_eq!(fills(&layout.draw(&mut kept)), off);
            kept.focus_on(Some(whole(node)));
            assert!(press(&mut kept, 3));
        }
    }
}
