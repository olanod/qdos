//! `s4.app-shell`: an app's page: its header across its top, its navigation beside its
//! content, and its footer across its bottom. Its navigation and its content have the room
//! that is left, and scroll if they need more. S4 has the navigation of a narrow view in a
//! drawer; here it always shows.

use s4_protocol::{CoreWidget, WidgetInstance};
use taffy::{Dimension, FlexDirection, Size, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// What is between its parts and the lines between them, in `ch` across and in lines down.
const GAP: [f32; 2] = [1.5, 0.5];

impl Tree {
    pub(super) fn app_shell(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let [beside, above] = GAP;
        let gap = gap(beside * ch, above * line);
        let style = Style { gap, ..self.style(node.layout, at) };
        let inside = self.add(Item::new(Some(node.id), What::Box(Surface::default())), style, at)?;
        if node.child_in("header").is_some() {
            self.slot(node, "header", HEADING, Role::Text, inside)?;
            self.line(None, inside)?;
        }
        let rest = Style { flex_grow: 1.0, flex_basis: Dimension::length(0.0), ..Style::default() };
        let middle = self.group(Style { gap, ..rest.clone() }, inside)?;
        if let Some(navigation) = node.child_in("navigation") {
            self.scrolling(navigation, Style::default(), middle)?;
            self.line(None, middle)?;
        }
        if let Some(content) = node.child_in("content") {
            self.scrolling(content, rest, middle)?;
        }
        if node.child_in("footer").is_some() {
            self.line(None, inside)?;
            self.slot(node, "footer", SMALL, Role::Muted, inside)?;
        }
        Some(())
    }

    /// Adds `part` in a scroll set by `style`, which a column or a row fills at least, unless
    /// it is a scroll itself.
    fn scrolling(&mut self, part: &WidgetInstance, style: Style, at: At) -> Option<()> {
        let style = Style { flex_direction: FlexDirection::Column, min_size: Size::from_lengths(0.0, 0.0), ..style };
        let kind = CoreWidget::from_type(&part.kind);
        if let Some(CoreWidget::Scroll | CoreWidget::Listbox) = kind {
            let inside = self.group(style, at)?;
            return self.node(part, inside);
        }
        let scroll = Item::new(Some(part.id), What::Scroll);
        let flex_direction = match kind {
            Some(CoreWidget::Column) => FlexDirection::Column,
            Some(CoreWidget::Row) => FlexDirection::Row,
            _ => {
                let inside = self.add(scroll, style, at)?;
                return self.node(part, inside);
            }
        };
        // Its own size is the scroll's, as far as there is room.
        let at = at.zoned(part);
        let own = self.directed(part.layout, flex_direction, at);
        let max_size = Size { width: Dimension::auto(), height: Dimension::percent(1.0) };
        let inside = self.add(scroll, Style { size: own.size, max_size, ..style }, at)?;
        let fills = Style { flex_grow: 1.0, size: Size::auto(), ..own };
        let inside = self.add(Item::new(Some(part.id), What::Box(Surface::default())), fills, inside)?;
        self.children(part, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{ListItem, Node, view};

    use super::*;
    use crate::{Kept, Key, Layout, Part, Rect, Target, Way, view::testing::*};

    /// An app with so many `places`, and `content`.
    fn shell(places: usize, content: impl Into<Node<()>>) -> Node<()> {
        let places = (0..places).fold(view::column(), |column, n| column.button(format!("Bed {n}"), ()));
        view::app_shell(content)
            .header(view::text("Garden"))
            .navigation(places.navigation_region("Places").unwrap().navigation_home().unwrap())
            .footer(view::text("Saved"))
            .build()
    }

    /// An app with more places than there is room for, and `content`: its layout, and where
    /// its scrolls are.
    fn page(content: impl Into<Node<()>>) -> (Layout, Vec<Rect>) {
        let layout = laid_out(&document(shell(20, content)));
        let scrolls = layout.items.iter().filter(|item| item.what == What::Scroll).map(|item| item.rect).collect();
        (layout, scrolls)
    }

    /// An app's header and footer stay at the panel's top and bottom, with lines between them
    /// and the rest, and its navigation and its content scroll beside each other, whatever
    /// they are: a list in its own scroll.
    #[test]
    fn an_app_s_content_is_within_its_frame() {
        let rows = || (0..100).map(|n| ListItem::new(format!("Row {n}"))).collect();
        let text = "Water the beds. ".repeat(100);
        let column = view::column().text("Today").text(text.trim()).button("Done", ());
        let list = || view::list(rows(), |_| ()).build();
        for (content, scrolls) in [
            (list(), 2),
            (column.into(), 2),
            (view::text(text.trim()), 2),
            (view::column().text("Rows").child(list().grow(1.0)).into(), 3),
        ] {
            let (layout, shown) = page(content);
            let [header, footer] = ["Garden", "Saved"].map(|text| rect_of(&layout, text));
            let [left, right] = [shown[0], shown[1]];
            assert!(shown.len() == scrolls && near(header[0][1], 0.0) && near(footer[1][1], HEIGHT), "{footer:?}");
            let [above, beside, below] = filled_with(&layout, Role::Line)[..] else { panic!("{:?}", layout.items) };
            assert!(header[1][1] < above[0][1] && above[1][1] < left[0][1], "{header:?} {above:?} {left:?}");
            assert!(left[1][1] < below[0][1] && below[1][1] < footer[0][1], "{left:?} {below:?} {footer:?}");
            assert!(left[1][0] < beside[0][0] && beside[1][0] < right[0][0], "{left:?} {beside:?} {right:?}");
            assert!(near(right[1][0], WIDTH) && [0, 1].iter().all(|&end| near(left[end][1], right[end][1])));
            let view = drawn(&layout, None);
            assert!(!view.cut());
            assert_in_panel(&view);
            let last = around(&layout, "Bed 19").target();
            let view = drawn(&layout, last);
            assert!(view.targets().iter().any(|&(target, shown)| Some(target) == last && shown.is_some()));
        }
    }

    /// An app's navigation and its content each have pills of their own, clear of the
    /// other's, and scroll by them alone.
    #[test]
    fn an_app_s_parts_scroll_by_their_own_pills() {
        let lines = (0..60).fold(view::column(), |column, n| column.text(format!("Row {n}")));
        let (layout, scrolls) = page(lines);
        let pills = |kept: &mut Kept| -> Vec<_> {
            let view = layout.draw(kept);
            let on = |rect: Rect| scrolls.iter().position(|at| at[0][0] <= rect[0][0] && rect[1][0] <= at[1][0]);
            let shown = view.targets().iter().filter_map(|&(at, shown)| Some((at, on(shown?))));
            shown.filter(|(at, _)| matches!(at.part, Part::Scroll(_))).collect()
        };
        let [down, up] = [Way::Down, Way::Up].map(Part::Scroll);
        let first = pills(&mut Kept::default());
        assert_eq!(first.iter().map(|&(at, on)| (at.part, on)).collect::<Vec<_>>(), [(down, Some(0)), (down, Some(1))]);
        for (pressed, on) in first {
            let mut kept = Kept::default();
            let view = layout.draw(&mut kept);
            kept.focus_on(Some(pressed));
            layout.key(&view, &mut kept, Key::Enter);
            let ups: Vec<_> = pills(&mut kept).into_iter().filter(|(at, _)| at.part == up).collect();
            assert_eq!(ups, [(Target { part: up, ..pressed }, on)]);
        }
    }

    /// Content higher than its room, by the app's word, scrolls to its last button, above the
    /// footer.
    #[test]
    fn an_app_s_content_is_no_higher_than_its_room() {
        let content =
            (0..12).fold(view::column().height_units(24.0), |column, n| column.button(format!("Row {n}"), ()));
        let (layout, scrolls) = page(content);
        let [_, line] = filled_with(&layout, Role::Line)[1..] else { panic!("{:?}", layout.items) };
        assert!(scrolls[1][1][1] < line[0][1], "{scrolls:?} {line:?}");
        let last = around(&layout, "Row 11").target();
        let view = drawn(&layout, last);
        assert!(view.targets().iter().any(|&(target, shown)| Some(target) == last && shown.is_some()));
    }

    /// An app's header is a heading, and its footer small and quieter, and all can be read.
    #[test]
    fn an_app_s_frame_can_be_read() {
        let (layout, _) = page(view::text("Water the beds"));
        let look = |value| item(&layout, value).what.text().map(|text| (text.size, text.role));
        let expected = [Some((HEADING * EM, Role::Text)), Some((EM, Role::Text)), Some((SMALL * EM, Role::Muted))];
        assert_eq!(["Garden", "Water the beds", "Saved"].map(look), expected);
        assert_readable(shell(3, view::text("Water the beds")));
    }

    /// What is in an app's content may fill what is left of the panel, and be at its end.
    #[test]
    fn an_app_s_content_fills_its_room() {
        let (layout, scrolls) = page(view::column().justify(s4_protocol::MainAlign::End).text("Last"));
        assert!(near(rect_of(&layout, "Last")[1][1], scrolls[1][1][1]));
    }
}
