//! `s4.app-shell`: an app's page: its header across its top, its navigation beside its
//! content, and its footer across its bottom. S4 has the navigation of a narrow view in a
//! drawer; here it always shows.

use s4_protocol::{LayoutSpec, WidgetInstance};
use taffy::{Dimension, FlexDirection, LengthPercentage, Size, Style};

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
        let gap = Size { width: LengthPercentage::length(beside * ch), height: LengthPercentage::length(above * line) };
        let style = Style { gap, ..self.style(node.layout, at) };
        let inside = self.add(Item::new(Some(node.id), What::Box(Surface::default())), style, at)?;
        if node.child_in("header").is_some() {
            self.slot(node, "header", HEADING, Role::Text, inside)?;
            self.line(None, LayoutSpec::default(), inside)?;
        }
        let middle = self.group(Style { flex_grow: 1.0, gap, ..Style::default() }, inside)?;
        if node.child_in("navigation").is_some() {
            self.slot(node, "navigation", 1.0, Role::Text, middle)?;
            self.line(None, LayoutSpec::default(), middle)?;
        }
        let content = Style {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            flex_basis: Dimension::length(0.0),
            ..Style::default()
        };
        let content = self.group(content, middle)?;
        self.slot(node, "content", 1.0, Role::Text, content)?;
        if node.child_in("footer").is_some() {
            self.line(None, LayoutSpec::default(), inside)?;
            self.slot(node, "footer", SMALL, Role::Muted, inside)?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{ListItem, view};

    use super::*;
    use crate::view::testing::*;

    /// An app's header and footer stay at the panel's top and bottom, with a list between
    /// them, longer than there is room for, beside its navigation.
    #[test]
    fn an_app_s_content_is_within_its_frame() {
        let rows = (0..100).map(|n| ListItem::new(format!("Row {n}"))).collect();
        let places = view::column().button("Beds", ()).button("Seeds", ());
        let places = places.navigation_region("Places").unwrap().navigation_home().unwrap();
        let shell = view::app_shell(view::list(rows, |_| ()).build())
            .header(view::text("Garden"))
            .navigation(places)
            .footer(view::text("Saved"));
        let layout = laid_out(&document(shell.build()));
        let [header, row, footer] = ["Garden", "Row 0", "Saved"].map(|text| rect_of(&layout, text));
        let list = layout.items.iter().find(|item| item.what == What::Scroll).unwrap().rect;
        let navigation = around(&layout, "Seeds").rect;
        assert!(near(header[0][1], 0.0) && near(footer[1][1], HEIGHT), "{header:?} {footer:?}");
        assert!(header[1][1] < list[0][1] && list[1][1] < footer[0][1], "{list:?}");
        assert!(navigation[1][0] < list[0][0] && near(list[1][0], WIDTH), "{navigation:?} {list:?}");
        assert!(row[1][1] - row[0][1] >= LINE);
        assert_in_panel(&drawn(&layout, None));
    }
}
