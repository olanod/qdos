//! `s4.menu`: a button that opens its items under it, over the rest. An item has its
//! shortcut at its end, which only says what the app does with the keys. The items of a
//! submenu show under its label, further in, for all to be a look and a press away.

use s4_protocol::{LayoutSpec, WidgetInstance};
use taffy::{Dimension, FlexDirection, LengthPercentage, Overflow, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Field, Holds, Item, Metrics, Surface, Tree, What},
    over::{Over, While},
    press::{Does, Press},
};

/// What is around the items, in lines; how wide they are at least, and how much further in
/// a submenu's are, in `ch`.
const PADDING: f32 = 0.4;
const WIDE: f32 = 14.0;
const INDENT: f32 = 2.0;

impl Tree {
    pub(super) fn menu(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let label = self.text(node.text("label").unwrap_or_default(), self.metrics.em, Role::Text);
        let rows = self.opener(node, label, None, false, at)?;
        self.menu_items(node, node, &mut 0, 0.0, rows)
    }

    /// Adds a control that shows `label` and opens rows beside it, chosen by `value` if they
    /// are: where they go, in a scroll; under a field to search them, if one `searches`.
    pub(super) fn opener(
        &mut self,
        node: &WidgetInstance,
        label: What,
        value: Option<(&'static str, Option<f64>)>,
        searches: bool,
        at: At,
    ) -> Option<At> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let opener = Item {
            press: Some(Press::new(node.id, Part::Whole, Does::Open)),
            ..Item::new(Some(node.id), What::Box(Surface { radius: CONTROL_RADIUS * line, ..BUTTON }))
        };
        let opener = self.add(opener, at.hug(self.control(node.layout, at)), at)?;
        self.add(Item::new(None, label), Style { flex_grow: 1.0, ..Style::default() }, opener)?;
        self.icon(What::Icon(Icon::ChevronDown, Role::Text), em, opener)?;
        let style = Style {
            flex_direction: FlexDirection::Column,
            padding: padding(PADDING * line, PADDING * line),
            gap: gap(0.0, PADDING * line),
            ..Style::default()
        };
        let what = What::Box(Surface { radius: (PADDING + ROW_RADIUS) * line, ..OVER });
        let over =
            self.add(Item { over: Some(Over::Beside(While::Open)), ..Item::new(Some(node.id), what) }, style, opener)?;
        if searches {
            let [value, placeholder] = [String::new(), String::new()];
            let field = Field { value, placeholder, size: em, role: Role::Text, holds: Holds::Line, width: 0.0 };
            let style = Style { flex_shrink: 0.0, ..self.control(LayoutSpec::default(), over) };
            self.typed_in(Press::new(node.id, Part::Search, Does::Find), Some(Icon::Search), field, &[], style, over)?;
        }
        let mut style = Style { flex_direction: FlexDirection::Column, ..Style::default() };
        style.overflow.y = Overflow::Hidden;
        style.min_size.width = Dimension::length(WIDE * ch);
        self.add(Item { value, ..Item::new(Some(node.id), What::Scroll) }, style, over)
    }

    /// Adds the items in `items`, the menu itself or a submenu, `indent` further in. `next`
    /// is the index of the next, by which `select` chooses it: they are counted in the order
    /// of the tree, a submenu before its own, and a separator not at all.
    fn menu_items(
        &mut self,
        menu: &WidgetInstance,
        items: &WidgetInstance,
        next: &mut u64,
        indent: f32,
        at: At,
    ) -> Option<()> {
        items.children.iter().try_for_each(|item| {
            if item.slot.as_ref().is_some_and(|slot| slot.as_str() == "separator") {
                return self.rule(at);
            }
            self.menu_item(menu, item, *next, indent, at)?;
            *next += 1;
            let submenu = item.child_in("submenu");
            submenu.map_or(Some(()), |submenu| self.menu_items(menu, submenu, next, indent + INDENT, at))
        })
    }

    fn menu_item(
        &mut self,
        menu: &WidgetInstance,
        item: &WidgetInstance,
        index: u64,
        indent: f32,
        at: At,
    ) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let heads = item.child_in("submenu").is_some();
        let (size, role) = if heads { (SMALL * em, Role::Muted) } else { (em, shown_as(item, Role::Text)) };
        let press = (!heads && item.flag("disabled") != Some(true)).then(|| Press::item(menu.id, "select", index));
        let row = What::Box(Surface { radius: ROW_RADIUS * line, ..Surface::default() });
        let mut style = self.control(item.layout, at);
        style.padding.left = LengthPercentage::length((BESIDE + indent) * ch);
        style.gap.width = LengthPercentage::length(BESIDE * ch);
        let row = self.add(Item { press, ..Item::new(Some(item.id), row) }, style, at)?;
        let label = self.said(item, size, role, None);
        self.add(Item::new(None, label), Style { flex_grow: 1.0, ..Style::default() }, row)?;
        let Some(shortcut) = item.child_in("shortcut") else { return Some(()) };
        let keys = self.text(shortcut.text("text").unwrap_or_default(), SMALL * em, Role::Faint);
        self.part(keys, row)
    }

    /// The line between two groups of items.
    fn rule(&mut self, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let padding = padding(BESIDE * ch, PADDING * line);
        let around = Style { flex_direction: FlexDirection::Column, flex_shrink: 0.0, padding, ..Style::default() };
        let around = self.group(around, at)?;
        self.line(None, around)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::UiEvent;
    use s4_rui::{MenuItem, Node, view};

    use super::*;
    use crate::{Kept, Key, view::testing::*};

    fn menu() -> Node<u32> {
        let export = vec![MenuItem::item("Text"), MenuItem::disabled("Print"), MenuItem::item("Table")];
        let items = vec![
            MenuItem::item("New packet").shortcut("Ctrl N"),
            MenuItem::separator(),
            MenuItem::disabled("Undo"),
            MenuItem::submenu("Export", export),
            MenuItem::item("Close"),
        ];
        view::menu("Seeds", items, |index| index)
    }

    /// A menu shows its label alone until it is pressed; then its items, under it, over what
    /// is there, and the focus is on the first. Those that are disabled, a submenu's label and
    /// a line can't be pressed.
    #[test]
    fn a_menu_opens_under_its_label() {
        let mut app = Used::new(|| view::column().child(menu()).child(view::button("Under", 9)));
        assert_eq!(app.view().targets().len(), 2);
        assert_eq!(app.key(Key::Enter), None);
        app.key(Key::Tab);
        assert_eq!(app.key(Key::Enter), None);
        let view = app.view();
        let parts: Vec<_> = view.targets().iter().map(|(target, _)| target.part).collect();
        let items = [0, 3, 5, 6].map(Part::Item);
        // The panel is too low for all of them.
        assert_eq!(parts, [&[Part::Whole; 2], &items[..], &[Part::Scroll(crate::Way::Down)]].concat());
        assert_eq!(app.kept.focus().map(|target| target.part), Some(items[0]));
        let [panel, over] = view.levels() else { panic!("{:?}", view.levels()) };
        assert!(panel.height == 0.0 && over.height > 0.0);
        let first = view.targets()[2].1.unwrap();
        let middle = [first[0][0] + EM, (first[0][1] + first[1][1]) / 2.0];
        assert!(middle[1] > ROW && middle[1] < 2.0 * ROW + LINE, "over the button: {first:?}");
        assert_eq!(view.target(middle).map(|target| target.part), Some(items[0]));
        assert_in_panel(&view);
    }

    /// The item pressed is sent by its place among all of them, as the app counts them, and
    /// closes the menu, the focus back on it.
    #[test]
    fn an_item_pressed_is_sent_and_closes_the_menu() {
        let mut app = Used::new(menu);
        for (downs, index) in [(0, 0), (1, 3), (2, 5), (3, 6)] {
            app.key(Key::Tab);
            assert_eq!(app.key(Key::Enter), None);
            for _ in 0..downs {
                app.key(Key::Down);
            }
            assert_eq!(app.key(Key::Enter), Some(index));
            assert_eq!(app.kept.focus().map(|target| target.part), Some(Part::Whole));
            assert_eq!(app.view().levels().len(), 1, "closed");
        }
    }

    /// What is chosen in a menu, and that a dialog is to go, is sent at once or never; what is
    /// chosen in a select is a value, which waits for room.
    #[test]
    fn what_asks_something_does_not_wait() {
        let dialog = view::dialog::<()>().header(view::text("Sure?")).build();
        let select = view::select(["Clay", "Loam"], 1, false, |_| ());
        let menu = view::menu("Tools", vec![MenuItem::item("Plane")], |_| ());
        for (root, presses, at_once) in [(dialog, 1, true), (menu, 2, true), (select, 2, false)] {
            let (layout, mut kept, view) = shown(view::column().child(root));
            kept.focus_on(Some(view.targets()[0].0));
            let sent = (0..presses).filter_map(|_| layout.key(&layout.draw(&mut kept), &mut kept, Key::Enter));
            assert_eq!(sent.count(), usize::from(at_once));
            let focus = UiEvent::Focus { node: kept.focus().map(|on| on.node) };
            kept.sent(&focus, 1, &layout);
            assert_eq!(kept.report().is_some(), !at_once);
        }
    }

    /// While a menu is open, the arrows, Home and End stay in it; the gaze that rests out of it
    /// leaves the focus there; and a press on its button, on what is beside it or on nothing
    /// only closes it.
    #[test]
    fn a_press_elsewhere_only_closes_a_menu() {
        let mut app = Used::new(|| view::column().child(menu()).child(view::button("Under", 9)));
        let [opener, under] = [0, 1].map(|n| app.view().targets()[n].0);
        for on in [None, Some(opener), Some(under)] {
            assert_eq!(app.select(Some(opener)), None);
            app.key(Key::Up);
            app.key(Key::Home);
            on.into_iter().for_each(|on| app.kept.rest_on(on));
            assert_eq!((app.view().levels().len(), app.kept.focus()), (2, Some(row(opener.node, 0))));
            app.kept.rest_on(row(opener.node, 3));
            assert_eq!(app.kept.focus(), Some(row(opener.node, 3)));
            assert_eq!((app.select(on), app.view().levels().len()), (None, 1), "{on:?}");
            assert_eq!(app.kept.focus(), Some(opener));
        }
        assert_eq!(app.select(Some(under)), Some(9));
        app.select(Some(opener));
        assert_eq!(app.select(Some(row(opener.node, 3))), Some(3));
    }

    /// A dialog that comes over an open menu closes it, and once the dialog is gone, the focus
    /// is on the menu's button; and a menu that is gone is not open.
    #[test]
    fn a_dialog_closes_a_menu() {
        let page = || view::column().child(view::menu("Seeds", vec![MenuItem::item("Sow")], |_| ()));
        let [alone, asks, gone] =
            [page(), page().child(view::dialog().build()), view::column()].map(|root| laid_out(&document(root)));
        let mut kept = Kept::default();
        for next in [&asks, &gone] {
            typed(&alone, &mut kept, &[Key::Tab, Key::Enter]);
            assert!(kept.any_opened());
            next.draw(&mut kept);
            assert!(!kept.any_opened());
            let view = alone.draw(&mut kept);
            assert_eq!(view.levels().len(), 1);
            assert_eq!(kept.focus().is_some(), std::ptr::eq(next, &asks));
            kept.focus_on(None);
        }
    }

    #[test]
    fn a_menu_can_be_read() {
        let mut app = Used::new(|| view::menu("Seeds", vec![MenuItem::item("Sow").shortcut("S")], |_| ()));
        app.key(Key::Tab);
        assert_view_readable(&app.view());
        app.key(Key::Enter);
        assert_view_readable(&app.view());
    }
}
