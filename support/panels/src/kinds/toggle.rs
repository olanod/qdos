//! `s4.checkbox` and `s4.switch`: what is on or off, its mark before its label, on its
//! first line. Pressing it turns it, which shows at once.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Surface, Tree, What},
    press::{Does, Press, TOGGLE},
};

/// A mark is a line high. How wide a switch's is, the radius of a checkbox's corners, and
/// a switch's knob, in lines.
const TRACK: f32 = 1.9;
const RADIUS: f32 = 0.28;
const KNOB: f32 = 0.64;

impl Tree {
    /// A box, checked while it is on.
    pub(super) fn checkbox(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let [inside, mark] = self.toggle(node, node.flag("checked"), 1.0, RADIUS, at)?;
        self.add(turned(ROOM, What::Icon(Icon::Check, Role::OnAccent)), square(self.metrics.em), mark)?;
        self.label(node, inside)
    }

    /// A track with a knob, at its end while it is on, and else at its start.
    pub(super) fn switch(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let [inside, mark] = self.toggle(node, node.flag("on"), TRACK, 0.5, at)?;
        let size = KNOB * self.metrics.line;
        let knob = |role| What::Box(Surface { fill: Some(role), border: None, radius: size / 2.0 });
        self.add(turned(knob(Role::Text), ROOM), square(size), mark)?;
        self.add(turned(ROOM, knob(Role::OnAccent)), square(size), mark)?;
        self.label(node, inside)
    }

    /// `node`, on or not, to press, and its mark, so wide and its corners so round, in lines:
    /// the place in each.
    fn toggle(&mut self, node: &WidgetInstance, on: Option<bool>, width: f32, radius: f32, at: At) -> Option<[At; 2]> {
        let (on, line) = (on == Some(true), self.metrics.line);
        let row = Surface { radius: CONTROL_RADIUS * line, ..Surface::default() };
        let row = Item {
            press: Some(Press::new(node.id, Part::Whole, Does::Toggle(on))),
            value: Some((TOGGLE, f64::from(u8::from(on)))),
            ..Item::new(Some(node.id), What::Box(row))
        };
        let style = Style { align_items: Some(AlignItems::FLEX_START), ..self.control(node, at) };
        let inside = self.add(row, at.hug(style), at)?;
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            justify_content: Some(JustifyContent::SPACE_AROUND),
            ..square(line)
        };
        style.size.width = Dimension::length(width * line);
        let surface = |surface| What::Box(Surface { radius: radius * line, ..surface });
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
        assert!(end > start + KNOB * LINE, "{start} {end}");
    }

    /// It is as wide as its mark and its label, unless its parent stretches it, and its
    /// mark is on the first line of its label.
    #[test]
    fn a_toggle_hugs_its_label() {
        let toggle = |label: &str| view::checkbox(label, true, |_| ());
        let long = "wraps to the width ".repeat(4);
        let layout = laid_out(&document(view::column().child(toggle("short")).child(toggle(&long))));
        let ([_, [right, bottom]], [from, _]) = (around(&layout, "short").rect, rect_of(&layout, "short"));
        assert!(near(bottom, ROW) && right < WIDTH / 2.0, "{right} {bottom}");
        let boxes = layout.items.iter().filter(|item| matches!(item.on, Some((_, What::Box(_)))));
        let marks: Vec<_> = boxes.collect();
        let [from_long, to_long] = rect_of(&layout, &long);
        assert!(near(marks[0].rect[0][1], from[1]) && near(marks[1].rect[0][1], from_long[1]));
        assert!(to_long[0] < WIDTH && to_long[1] - from_long[1] > 1.5 * LINE, "{to_long:?}");
        // Each one's label is on one line if there is room, however its width is rounded.
        for length in 1..20 {
            let label = "a wide one ".repeat(length)[..length].trim().to_string();
            let layout = laid_out(&document(view::column().child(view::switch(&label, true, |_| ()))));
            let [[_, top], [_, bottom]] = rect_of(&layout, &label);
            assert!(near(bottom - top, LINE), "{label:?}");
        }
        let stretched = view::column().align(s4_protocol::CrossAlign::Stretch).child(toggle("short"));
        assert_eq!(around(&laid_out(&document(stretched)), "short").rect[1][0], WIDTH);
    }

    #[test]
    fn a_toggle_sends_what_it_turns_to() {
        for on in [false, true] {
            assert_eq!(pressed(|| view::checkbox("Check", on, |on| on), 0), Some(!on));
            assert_eq!(pressed(|| view::switch("Switch", on, |on| on), 0), Some(!on));
        }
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
            let event = layout.key(&view, kept, Key::Space).unwrap();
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
