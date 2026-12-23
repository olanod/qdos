//! `s4.listbox`: a scroll of its rows, which are texts, numbered from where its
//! collection starts. The selected one is chosen, with a check at its end.
//! The height of the collection's own scroll is dropped.

use s4_protocol::{Value, WidgetInstance};
use taffy::Style;

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::{Does, Press},
};

impl Tree {
    pub(super) fn listbox(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let [rows] = node.children.as_slice() else { return self.other(node, at) };
        let selected = node.count("selected");
        let start = rows.virtualization.map_or(0, |rows| rows.start);
        let inside = self.add(Item::new(Some(node.id), What::Scroll), self.scroll(node, at), at)?;
        let mut rows = rows.children.iter().zip(start..=u64::MAX);
        rows.try_for_each(|(row, index)| {
            let press = Press::new(node.id, Part::Item(index), Does::Act("selected", Value::from(index)));
            self.row(row, Press { selected: selected == Some(index), ..press }, inside)
        })
    }

    /// A row of its list, which `press` selects. The room for its check is kept while it
    /// is not selected, so that a list does not widen as its selection moves.
    fn row(&mut self, node: &WidgetInstance, press: Press, at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let (surface, check) = match press.selected {
            true => (CHOSEN, What::Icon(Icon::Check, Role::Accent)),
            false => (Surface::default(), What::Box(Surface::default())),
        };
        let what = What::Box(Surface { radius: ROW_RADIUS * line, ..surface });
        let row = Item { press: Some(press), ..Item::new(Some(node.id), what) };
        let inside = self.add(row, self.control(node, at), at)?;
        let text = self.text(node.text("text").unwrap_or_default(), em, Role::Text);
        self.add(Item::new(None, text), Style { flex_grow: 1.0, ..Style::default() }, inside)?;
        self.icon(check, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{ListItem, view};

    use super::*;
    use crate::{Quad, view::testing::*};

    /// A list's rows are two lines each, in order; the selected one has a check
    /// at its end, where the others leave room for one; and each row is a target at its
    /// index.
    #[test]
    fn a_list_is_rows_with_a_check_on_the_selected() {
        let items = ["Mercury", "Venus", "Earth"].map(ListItem::new).to_vec();
        let layout =
            laid_out(&document(view::column().text("Planets").child(view::list(items, |_| ()).selected(1).build())));
        for (index, name) in ["Mercury", "Venus", "Earth"].into_iter().enumerate() {
            let top = LINE + ROW * index as f32;
            assert_eq!(around(&layout, name).rect, [[0.0, top], [WIDTH, top + ROW]]);
        }
        let view = drawn(&layout, None);
        assert_in_panel(&view);
        let checks: Vec<_> = level(&view).ink.iter().filter(|quad| quad.uv == Icon::Check.uv()).collect();
        let [Quad { rect: [[left, top], [right, bottom]], .. }] = checks[..] else { panic!("{checks:?}") };
        assert!(near(top + bottom, 2.0 * (LINE + 1.5 * ROW)) && near(right - left, EM), "{checks:?}");
        let ends = ["Mercury", "Venus"].map(|name| rect_of(&layout, name)[1][0]);
        assert!(near(ends[0], ends[1]) && ends[0] < *left && *right < WIDTH, "{ends:?} {checks:?}");
        let list = list_of(&layout);
        assert_eq!(rows(&view), [0, 1, 2]);
        let targets: Vec<_> = view.targets().iter().map(|spot| spot.target).collect();
        assert_eq!(targets, (0..3).map(|index| row(list, index)).collect::<Vec<_>>());
    }

    /// Its rows can be read, chosen or not.
    #[test]
    fn a_list_can_be_read() {
        assert_readable(view::list(["a", "b"].map(ListItem::new).to_vec(), |_| ()).selected(0).build());
    }
}
