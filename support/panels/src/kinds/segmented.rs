//! `s4.segmented`: its options beside each other on one quiet surface, each as wide as the
//! widest, or wider if there is room. Those there is none for go under the first, and none is
//! wider than the control, but for the room beside its label, which it always has: a label of
//! several words then takes more lines, and one word goes over that room, and is cut at both ends
//! past it. One that is disabled is faint and not pressed; it has a plain border if it is the
//! chosen one. An option's `href` is dropped.

use s4_protocol::WidgetInstance;
use taffy::{AvailableSpace, Dimension, FlexDirection, FlexWrap, Style};

use super::{
    Props,
    choice::{Choice, chosen},
    looks::*,
};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

impl Tree {
    pub(super) fn segmented(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let choice = Choice::new(node, "index", "index");
        let radius = CONTROL_RADIUS * line;
        let across = What::Box(Surface { radius, ..QUIET });
        let style = Style { flex_wrap: FlexWrap::Wrap, ..self.directed(node.layout, FlexDirection::Row, at) };
        let inside = self.add(choice.all(across), style, at)?;
        let labels = node.children.iter().map(|option| {
            let role = shown_as(option, Role::Text);
            (option, role, self.text(option.text("text").unwrap_or_default(), em, role))
        });
        let labels: Vec<_> = labels.collect();
        let wide = |label: &What| label.text().map_or(0.0, |text| text.measure(AvailableSpace::MaxContent).width);
        let widest = labels.iter().map(|(.., label)| wide(label)).fold(0.0, f32::max) + 2.0 * BESIDE * ch;
        (0..).zip(labels).try_for_each(|(index, (option, role, label))| {
            let item = if role == Role::Faint {
                let surface = |border| What::Box(Surface { border, radius, ..Surface::default() });
                chosen(index, surface(None), surface(Some(Role::Border)))
            } else {
                choice.beside(index, radius)
            };
            let item = Item { node: Some(option.id), ..item };
            let mut style = Style { flex_grow: 1.0, ..self.control(option.layout, inside) };
            style.size.width = Dimension::length(widest);
            style.max_size.width = Dimension::percent(1.0);
            self.labelled(item, label, style, inside).map(drop)
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::Value;
    use s4_rui::view;

    use crate::{layout::MAX_TEXT, view::testing::*};

    /// The options are as wide as each other, across the control, and the one pressed is
    /// chosen, at once.
    #[test]
    fn segments_share_a_control() {
        let mut app = Used::new(|| view::column().child(view::segmented(["Calm", "Regular"], 1, |index| index)));
        let [calm, regular] = ["Calm", "Regular"].map(|name| around(&app.layout, name).rect);
        assert_eq!(calm, [[0.0, 0.0], [WIDTH / 2.0, ROW]]);
        assert_eq!(regular, [[WIDTH / 2.0, 0.0], [WIDTH, ROW]]);
        assert_eq!(accented(&app.view()), regular);
        assert_eq!([1, 0].map(|target| app.press(target)), [Some(1), Some(0)]);
        assert_eq!(accented(&app.view()), calm);
    }

    /// In a row, the control is as wide as its options need, all beside each other.
    #[test]
    fn segments_fit_a_row() {
        let days = view::segmented(["Day", "Week", "Month"], 1, |_| ());
        let layout = laid_out(&document(view::row().child(days).text("x")));
        let [day, month] = ["Day", "Month"].map(|name| around(&layout, name).rect);
        assert!(near(month[1][0], 3.0 * day[1][0]) && month[0][1] == 0.0, "{day:?} {month:?}");
        assert!(near(rect_of(&layout, "x")[0][0], month[1][0]));
    }

    /// Options there is no room for beside the others go under them, whole.
    #[test]
    fn segments_wrap() {
        let layout = laid_out(&document(view::column().child(view::segmented(["A long name"; 5], 0, |_| ()))));
        let view = drawn(&layout, None);
        assert_in_panel(&view);
        assert!(view.targets().iter().all(|(_, shown)| shown.is_some_and(|[from, to]| near(to[1] - from[1], ROW))));
    }

    /// Of a control narrower than an option would be, the options are as wide as it is, and content is
    /// left out only once a label has no room.
    #[test]
    fn segments_are_no_wider_than_their_control() {
        for (wide, cut) in [(10.0, false), (8.0, false), (6.0, true)] {
            let days = view::segmented(["Wednesday", "Friday"], 0, |_| ()).width_units(wide);
            let (layout, _, view) = shown(view::column().child(days));
            for day in ["Wednesday", "Friday"] {
                let [from, to] = around(&layout, day).rect;
                assert!(near(from[0], 0.0) && near(to[0], wide as f32 * CH), "{day} in {wide}");
            }
            assert_eq!(view.cut(), cut, "{wide}");
        }
        // Several words take more lines.
        let beds = view::segmented(["All of them", "One"], 0, |_| ()).width_units(6.0);
        let (layout, _, view) = shown(view::column().child(beds));
        let [from, to] = around(&layout, "All of them").rect;
        assert!(near(to[0], 6.0 * CH) && to[1] - from[1] > ROW && !view.cut());
    }

    /// Options that wrap are as far under each other as beside, if the app sets them apart.
    #[test]
    fn segments_set_apart_are_so_both_ways() {
        let days = view::segmented(["Monday", "Tuesday", "Wednesday"], 0, |_| ()).width_units(30.0);
        let mut document = document(view::column().child(days));
        // `s4_rui` has no way to say it.
        document.root.children[0].layout.gap = 1.0.try_into().unwrap();
        let layout = laid_out(&document);
        let [first, second, third] = ["Monday", "Tuesday", "Wednesday"].map(|day| around(&layout, day).rect);
        assert!(near(second[0][0] - first[1][0], CH) && near(third[0][1] - first[1][1], CH), "{first:?} {third:?}");
    }

    /// Options whose labels are cut, as the document has too much text, are only as wide as
    /// what is left of them.
    #[test]
    fn segments_are_as_wide_as_what_is_left_of_them() {
        let long = "x".repeat(MAX_TEXT / 8);
        let texts = (0..64).fold(view::column(), |column, _| column.text(long.clone()));
        let layout = laid_out(&document(texts.child(view::segmented(["A long name"; 5], 0, |_| ()))));
        let options: Vec<_> = layout.items.iter().filter(|item| item.press.is_some()).map(|item| item.rect).collect();
        assert_eq!(options.len(), 5);
        assert!(options.iter().all(|option| option[0][1] == options[0][0][1]), "{options:?}");
    }

    /// Its options can be read, chosen or not, and disabled, which are no targets.
    #[test]
    fn segments_can_be_read() {
        assert_readable(view::segmented(["a", "b"], 0, |_| ()));
        let mut root = s4_rui::View::new(view::segmented(["a", "b", "c"], 0, |_| ())).into_protocol();
        for option in &mut root.children[..2] {
            option.props.insert("disabled".into(), Value::Bool(true));
        }
        let document = committed(root);
        assert_document_readable(&document);
        assert_eq!(drawn(&laid_out(&document), None).targets().len(), 1);
    }
}
