//! `s4.select`: a button that shows the option chosen, and opens all of them under it, as
//! a list's rows. It shows another once the app says so. That it is `searchable` is
//! dropped: all of them are here to look at.

use s4_protocol::WidgetInstance;

use super::Props;
use crate::{
    Role,
    layout::{At, Tree},
};

impl Tree {
    pub(super) fn select(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let options = || (0..).zip(&node.children);
        let index = node.count("index");
        let (em, role) = (self.metrics.em, Role::Text);
        let chosen = match options().find(|&(at, _)| Some(at) == index) {
            Some((_, option)) => self.said(option, em, role, None),
            None => self.text("", em, role),
        };
        let value = Some(("index", index.map(|index| index as f64)));
        let rows = self.opener(node, chosen, value, at)?;
        options().try_for_each(|(index, option)| self.row(node, "index", option, index, rows, Self::row_text))
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Node, view};

    use crate::{Icon, Key, Part, view::testing::*};

    fn soils(index: u32) -> Node<u32> {
        view::select(["Clay", "Loam", "Sand", "Peat", "Chalk", "Silt"], index, false, |index| index)
    }

    /// A select shows the option chosen alone until it is pressed; then all of them, the
    /// focus on that one, which has the check; and the one pressed is what the app is told.
    #[test]
    fn a_select_opens_on_the_option_chosen() {
        let mut app = Used::new(|| view::column().child(soils(4)));
        let view = app.view();
        assert_eq!((view.levels().len(), view.targets().len()), (1, 1));
        app.key(Key::Tab);
        app.key(Key::Enter);
        let view = app.view();
        let chosen = app.kept.focus().unwrap();
        assert!(chosen.part == Part::Item(4) && view.shows(chosen));
        let checks: Vec<_> = view.levels()[1].ink.iter().filter(|quad| quad.uv == Icon::Check.uv()).collect();
        let [check] = checks[..] else { panic!("{checks:?}") };
        assert_eq!(view.target([check.rect[0][0] - LINE, check.rect[0][1]]), Some(chosen));
        app.key(Key::Up);
        assert_eq!(app.key(Key::Enter), Some(3));
        assert_eq!((app.view().levels().len(), app.kept.focus().unwrap().part), (1, Part::Whole));
    }

    /// The option that the app says is chosen shows in it, and scrolls nothing to it.
    #[test]
    fn a_select_shows_what_the_app_chose() {
        let page = |index| {
            document(more_lines(view::scroll(), 20).child(view::select(["Clay", "Loam"], index, false, |_| ())))
        };
        let (mut kept, [before, after]) = (Default::default(), [0, 1].map(|index| laid_out(&page(index))));
        let shows = |layout: &crate::Layout, name| {
            layout.items.iter().filter(|item| item.what.text().is_some_and(|text| text.text == name)).count()
        };
        assert_eq!([&before, &after].map(|layout| shows(layout, "Loam")), [1, 2]);
        before.draw(&mut kept);
        after.draw(&mut kept);
        assert_eq!(scrolled(&after, &kept, after.items[0].node.unwrap()), 0.0);
    }

    #[test]
    fn a_select_can_be_read() {
        let mut app = Used::new(|| view::select(["Clay", "Loam"], 1, false, |_| ()));
        app.key(Key::Tab);
        assert_view_readable(&app.view());
        app.key(Key::Enter);
        assert_view_readable(&app.view());
    }
}
