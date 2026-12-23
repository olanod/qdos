//! `s4.radio`: its options one under another, as a list's rows, each after a ring, which
//! has a dot in it while the option is chosen.

use s4_protocol::{LayoutSpec, WidgetInstance};

use super::{
    Props,
    choice::{Choice, chosen},
    looks::*,
};
use crate::{
    Role,
    layout::{At, Metrics, Surface, Tree, What},
};

/// How large the dot is in a ring, which is a line high, as a checkbox.
const DOT: f32 = 0.45;

impl Tree {
    pub(super) fn radio(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let choice = Choice::new(node, "s4.select", "index");
        let inside = self.add(choice.all(ROOM), self.style(node.layout, at), at)?;
        let ring = |role| What::Box(Surface { border: Some(role), radius: line / 2.0, ..Surface::default() });
        let dot = What::Box(Surface { fill: Some(Role::Text), radius: DOT / 2.0 * line, ..Surface::default() });
        (0..).zip(node.texts("options")).try_for_each(|(index, label)| {
            let row = choice.one(index, ROW_RADIUS * line);
            let row = self.add(row, self.control(LayoutSpec::default(), inside), inside)?;
            let ring = chosen(index, ring(Role::Border), ring(Role::Text));
            let ring = self.add(ring, centred(line), row)?;
            self.add(chosen(index, ROOM, dot.clone()), square(DOT * line), ring)?;
            let label = self.text(label, em, Role::Text);
            self.part(label, row)
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::view;

    use super::*;
    use crate::view::testing::*;

    const PLANETS: [&str; 3] = ["Mercury", "Venus", "Earth"];

    fn planets() -> s4_rui::Node<u32> {
        view::radio(PLANETS.to_vec(), 1, |index| index)
    }

    /// The options go down, two lines each, and the one pressed is chosen, at once.
    #[test]
    fn a_radio_is_rows_to_choose_from() {
        let mut app = Used::new(|| view::column().child(planets()));
        for (index, name) in PLANETS.into_iter().enumerate() {
            let top = ROW * index as f32;
            assert_eq!(around(&app.layout, name).rect, [[0.0, top], [WIDTH, top + ROW]]);
        }
        assert_eq!(accented(&app.view()), around(&app.layout, "Venus").rect);
        assert_eq!([0, 1, 2].map(|target| app.press(target)), [Some(0), Some(1), Some(2)]);
        assert_eq!(accented(&app.view()), around(&app.layout, "Earth").rect);
    }

    /// The chosen one alone has a dot in its ring, so that its colour is not its only sign.
    #[test]
    fn the_chosen_one_has_a_dot() {
        let view = Used::new(planets).view();
        // Its ring and its dot, and the rings of the two others.
        assert_eq!([Role::Text, Role::Border].map(|role| discs(&view, role)), [2, 2]);
    }

    /// Its options can be read, chosen or not.
    #[test]
    fn a_radio_can_be_read() {
        assert_readable(view::radio(vec!["a", "b"], 0, |_| ()));
    }
}
