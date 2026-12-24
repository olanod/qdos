//! `s4.breadcrumb`: the way to where the user is, each place on it to press, with what the
//! app puts between two. The last is where the user is, and has the colour of a text.
//! The variant of a crumb's button is dropped, and so is whether it expands.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, FlexDirection, FlexWrap, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Surface, Tree},
};

impl Tree {
    pub(super) fn breadcrumb(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let apart = APART * self.metrics.ch;
        let style = Style {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            gap: gap(apart, apart),
            align_items: Some(AlignItems::CENTER),
            ..self.style(node.layout, at)
        };
        let inside = self.add(Item::new(Some(node.id), ROOM), style, at)?;
        let last = node.children.last().map(|last| last.id);
        node.children.iter().try_for_each(|child| {
            let em = self.metrics.em;
            if child.slot() == Some("separator") {
                let between = self.text(child.text("text").unwrap_or_default(), em, Role::Faint);
                return self
                    .add(Item::new(Some(child.id), between), self.style(child.layout, inside), inside)
                    .map(drop);
            }
            let at = inside.zoned(child);
            let mut style = self.control(child.layout, at);
            let beside = LengthPercentage::length(NARROW_BESIDE * self.metrics.ch);
            (style.padding.left, style.padding.right) = (beside, beside);
            let surface = Surface { radius: CONTROL_RADIUS * self.metrics.line, ..Surface::default() };
            let crumb = self.pressed(child, false, surface, style, at)?;
            let role = if Some(child.id) == last { Role::Text } else { Role::Accent };
            let label = self.text(child.text("label").unwrap_or_default(), em, shown_as(child, role));
            self.part(label, crumb)
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Breadcrumb, view};

    use crate::{Role, view::testing::*};

    fn planets() -> Breadcrumb<u8> {
        view::breadcrumb("Sun", 0).crumb("Jupiter", 1).crumb("Io", 2)
    }

    /// The crumbs go on one line, what is between them no target, and each is pressed as
    /// itself; the last looks as a text does.
    #[test]
    fn a_breadcrumb_is_crumbs_to_press() {
        let mut app = Used::new(|| planets().build());
        let crumbs = ["Sun", "Jupiter", "Io"];
        let [sun, jupiter, io] = crumbs.map(|name| rect_of(&app.layout, name));
        assert!(sun[1][0] < jupiter[0][0] && jupiter[1][0] < io[0][0] && near(sun[0][1], io[0][1]));
        let roles = crumbs.map(|name| item(&app.layout, name).what.text().unwrap().role);
        assert_eq!(roles, [Role::Accent, Role::Accent, Role::Text]);
        assert_eq!(app.view().targets().len(), 3);
        assert_eq!([0, 1, 2].map(|crumb| app.press(crumb)), [Some(0), Some(1), Some(2)]);
    }

    /// Crumbs there is no room for go under the first, clear of those.
    #[test]
    fn crumbs_wrap_clear_of_each_other() {
        let crumbs = view::breadcrumb("Sun", ()).crumb("Jupiter", ()).crumb("Io", ()).build();
        let layout = laid_out(&document(view::column().child(crumbs.width_units(16.0))));
        let [first, last] = ["Sun", "Io"].map(|name| around(&layout, name).rect);
        assert!(near(last[0][1] - first[1][1], 0.5 * CH), "{first:?} {last:?}");
    }

    /// The crumbs and what is between them can be read.
    #[test]
    fn a_breadcrumb_can_be_read() {
        assert_readable(view::breadcrumb("a", ()).crumb("b", ()).build());
    }
}
