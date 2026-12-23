//! `s4.listbox`: a scroll of its rows, which are texts, numbered from where its
//! collection starts. The selected one is chosen, with a check at its end; one disabled is
//! dimmed, and is not pressed.
//! The height of the collection's own scroll is dropped.

use s4_protocol::{LayoutSpec, WidgetInstance};
use taffy::{JustifyContent, Style};

use super::{Props, choice::chosen, looks::*};
use crate::{
    Icon, Role,
    layout::{At, Item, Surface, Tree, What},
    press::Press,
};

/// How what is in a row shares the room left: its check is at its end.
pub(super) const SPREAD: Option<JustifyContent> = Some(JustifyContent::SPACE_BETWEEN);

impl Tree {
    pub(super) fn listbox(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let [rows] = node.children.as_slice() else { return self.other(node, at) };
        self.rows(node, rows, self.scroll(node, at), at, Self::row_text)
    }

    /// The `rows` of `list`, a list or a table, in a scroll set by `style`: `fill` adds what is
    /// in each, across it.
    pub(super) fn rows(
        &mut self,
        list: &WidgetInstance,
        rows: &WidgetInstance,
        style: Style,
        at: At,
        fill: impl Fn(&mut Self, &WidgetInstance, At) -> Option<()>,
    ) -> Option<()> {
        let start = rows.virtualization.map_or(0, |rows| rows.start);
        let value = Some(("selected", list.count("selected").map(|index| index as f64)));
        let scroll = Item { value, slice: self.slice(rows), ..Item::new(Some(list.id), What::Scroll) };
        let inside = self.add(scroll, style, at)?;
        let mut rows = rows.children.iter().zip(start..=u64::MAX);
        rows.try_for_each(|(row, index)| self.row(list, "selected", row, index, inside, &fill))
    }

    /// Adds the text of `row`, across it.
    pub(super) fn row_text(&mut self, row: &WidgetInstance, at: At) -> Option<()> {
        let text = self.text(row.text("text").unwrap_or_default(), self.metrics.em, at.role);
        self.add(Item::new(None, text), Style { flex_grow: 1.0, ..Style::default() }, at).map(drop)
    }

    /// Adds a row's `check`, or its room, after all that is in the row.
    pub(super) fn row_end(&mut self, check: Item, at: At) -> Option<()> {
        self.add(check, square(self.metrics.em), at).map(drop)
    }

    /// The row `node` of `list`, whose value, by the name `by`, is the `index` of the one
    /// that is chosen, with what `fill` adds; a scroll reveals the one the app selects. The
    /// room for its check is kept while it is not chosen, so that a list does not widen as its
    /// selection moves.
    pub(super) fn row(
        &mut self,
        list: &WidgetInstance,
        by: &'static str,
        node: &WidgetInstance,
        index: u64,
        at: At,
        fill: impl Fn(&mut Self, &WidgetInstance, At) -> Option<()>,
    ) -> Option<()> {
        let line = self.metrics.line;
        let surface = |surface| What::Box(Surface { radius: ROW_RADIUS * line, ..surface });
        let selected = list.count(by) == Some(index);
        let press = Press::item(list.id, by, index).selected(selected);
        let (press, on, role) = match node.flag("disabled") {
            Some(true) => (None, QUIET, Role::Faint),
            _ => (Some(press), CHOSEN, Role::Text),
        };
        let row = chosen(index, surface(Surface::default()), surface(on));
        let row = Item { node: Some(node.id), press, ..row };
        // A table's row, one of cells, is laid out by its columns alone, so that they line up.
        let layout = if node.children.is_empty() { node.layout } else { LayoutSpec::default() };
        let style = Style { justify_content: SPREAD, ..self.control(layout, at) };
        let inside = self.add(row, style, at)?.look(1.0, role);
        fill(self, node, inside)?;
        self.row_end(chosen(index, ROOM, What::Icon(Icon::Check, Role::Text)), inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{UiEvent, Value, VirtualizationSpec};
    use s4_rui::{ListItem, view};

    use super::*;
    use crate::{Kept, Key, Part, View, view::testing::*};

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
        let checks = icons(&view, Icon::Check);
        let [[[left, top], [right, bottom]]] = checks[..] else { panic!("{checks:?}") };
        assert!(near(top + bottom, 2.0 * (LINE + 1.5 * ROW)) && near(right - left, EM), "{checks:?}");
        let ends = ["Mercury", "Venus"].map(|name| rect_of(&layout, name)[1][0]);
        assert!(near(ends[0], ends[1]) && ends[0] < left && right < WIDTH, "{ends:?} {checks:?}");
        let list = list_of(&layout);
        assert_eq!(rows(&view), [0, 1, 2]);
        let targets: Vec<_> = view.targets().iter().map(|&(target, _)| target).collect();
        assert_eq!(targets, (0..3).map(|index| row(list, index)).collect::<Vec<_>>());
    }

    /// A row pressed sends its index in the whole collection, of which the list may have
    /// only some, from where they start.
    #[test]
    fn a_row_sends_its_index() {
        let items = || ["Mercury", "Venus", "Earth"].map(ListItem::new).to_vec();
        assert_eq!(Used::new(|| view::list(items(), std::convert::identity).build()).press(2), Some(2));
        let mut list = s4_rui::View::new(view::list(items(), |_| ()).build()).into_protocol();
        let (start, total) = (1000, 5000);
        list.children[0].virtualization =
            Some(VirtualizationSpec { start, total, exact: true, estimated_item_extent: 2.0, epoch: 1 });
        let layout = laid_out(&committed(list));
        let mut kept = Kept::default();
        let view = redrawn(&layout, Some(row(list_of(&layout), 1002)), &mut kept);
        assert_eq!(view.targets()[2].0.part, Part::Item(1002));
        let Some(UiEvent::Action { value, .. }) = sends(&layout, &mut kept, Key::Enter, 1) else { panic!() };
        assert_eq!(value, Value::from(1002u64));
    }

    /// A row pressed is the one with the check, until the app answers, whether one was
    /// selected or none; a list with none has no check, though what it is in has a value.
    #[test]
    fn a_row_is_chosen_as_it_is_pressed() {
        let items = || ["Mercury", "Venus", "Earth"].map(ListItem::new).to_vec();
        let checked = |view: &View| -> Vec<f32> {
            icons(view, Icon::Check).iter().map(|rect| (rect[0][1] / ROW).floor()).collect()
        };
        for (list, before) in
            [(view::list(items(), |_| ()).selected(1), &[1.0][..]), (view::list(items(), |_| ()), &[])]
        {
            let mut layout = laid_out(&document(view::column().child(list.build())));
            layout.items[0].value = Some(("around", Some(0.0)));
            let mut kept = Kept::default();
            let view = redrawn(&layout, Some(row(list_of(&layout), 2)), &mut kept);
            assert_eq!(checked(&view), before);
            sends(&layout, &mut kept, Key::Enter, 1).unwrap();
            assert_eq!(checked(&layout.draw(&mut kept)), [2.0]);
        }
    }

    /// A row that is disabled is no target, and the ones after it keep their index.
    #[test]
    fn a_disabled_row_is_no_target() {
        let list = with_disabled(1);
        let id = list.id;
        let view = drawn(&laid_out(&committed(list)), None);
        assert_eq!(view.targets().iter().map(|&(target, _)| target).collect::<Vec<_>>(), [row(id, 0), row(id, 2)]);
        assert_eq!(rows(&view), [0, 2]);
        assert_eq!(level(&view).ink.iter().filter(|quad| quad.color == Role::Faint.color()).count(), 1);
    }

    /// Rows a, b and c, the first selected, and the one at `at` disabled.
    fn with_disabled(at: usize) -> WidgetInstance {
        let list = view::list(["a", "b", "c"].map(ListItem::new).to_vec(), |_| ()).selected(0).build();
        let mut list = s4_rui::View::new(list).into_protocol();
        list.children[0].children[at].props.insert("disabled".into(), Value::Bool(true));
        list
    }

    /// Its rows can be read, chosen or not, disabled or not.
    #[test]
    fn a_list_can_be_read() {
        assert_document_readable(&committed(with_disabled(0)));
        assert_document_readable(&committed(with_disabled(1)));
    }
}
