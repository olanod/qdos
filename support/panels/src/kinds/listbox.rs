//! `s4.listbox`: a scroll of its rows, which are texts, numbered from where its
//! collection starts. The selected one is on a surface, with a check at its end.

use s4_protocol::{Integer, Value, WidgetInstance};
use taffy::{LengthPercentage, Style};

use super::{ICON_GAP, PRESSED_BESIDE, text};
use crate::{
    Icon, Role, Target,
    layout::{At, Item, Metrics, Surface, Tree, What},
};

/// A row's corners' radius, in lines.
const ROW_RADIUS: f32 = 0.4;

impl Tree {
    pub(super) fn listbox(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let [rows] = node.children.as_slice() else { return self.other(node, at) };
        let selected = match node.props.get("selected") {
            Some(Value::Integer(Integer::Unsigned(selected))) => Some(*selected),
            _ => None,
        };
        let start = rows.virtualization.map_or(0, |rows| rows.start);
        let inside = self.scroll(node, at)?;
        let mut rows = rows.children.iter().zip(start..=u64::MAX);
        rows.try_for_each(|(row, index)| {
            self.row(row, Target::Row { list: node.id, index }, selected == Some(index), inside)
        })
    }

    /// The row `target` of its list. The room for its check is kept while it is not
    /// selected, so that a list does not widen as its selection moves.
    fn row(&mut self, node: &WidgetInstance, target: Target, selected: bool, at: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let mut style = self.pressed(node, at);
        if !selected {
            style.padding.right = LengthPercentage::length(PRESSED_BESIDE * ch + (ICON_GAP + 1.0) * em);
        }
        let fill = selected.then_some(Role::Raised);
        let what = What::Box(Some(Surface { fill, border: None, radius: ROW_RADIUS * line }));
        let row = Item { target: Some(target), selected, ..Item::new(Some(node.id), what) };
        let inside = at.inside(self.add(row, style, at)?, false);
        let what = self.text(text(node, "text").unwrap_or_default(), em, Role::Text);
        self.add(Item::new(None, what), Style { flex_grow: 1.0, ..Style::default() }, inside)?;
        if selected { self.icon(Some(Icon::Check), Role::Accent, inside) } else { Some(()) }
    }
}
