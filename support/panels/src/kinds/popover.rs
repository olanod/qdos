//! `s4.popover` and `s4.tooltip`: a trigger, whatever it is, and what the app has under it,
//! over the rest: a popover's as long as the app has it there, with a × that asks the app to
//! take it away, as a press beside it does; and a tooltip's while the focus is on the trigger.
//! The × is beside the first of what a column has in it, and the rest is as wide as the popover.
//! One with tabs has none (`tabbed`).

use s4_protocol::{CoreWidget, LayoutSpec, WidgetInstance};
use taffy::{
    AlignSelf, Dimension, FlexDirection, JustifyContent, LengthPercentage, LengthPercentageAuto, Position, Style,
};

use super::{Props, looks::*, tabbed};
use crate::{
    Role,
    layout::{At, Item, Tree},
    over::{Over, While},
};

/// How wide what is in one is at most, in `ch`.
pub(super) const WIDE: f32 = 36.0;

impl Tree {
    pub(super) fn popover(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        self.beside(node, While::There, at)
    }

    pub(super) fn tooltip(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        self.beside(node, While::Focused, at)
    }

    /// Adds the trigger of `node`, and beside it its content, if it has any, with a × after
    /// it, or if it is only read, with less around it.
    fn beside(&mut self, node: &WidgetInstance, shows: While, at: At) -> Option<()> {
        let trigger = self.add(Item::new(Some(node.id), ROOM), at.hug(self.style(node.layout, at)), at)?;
        self.slot(node, "trigger", at.size, at.role, trigger)?;
        let Some(content) = node.child_in("content") else { return Some(()) };
        let is_read = shows == While::Focused;
        if let Some(parts) = tabbed::of(content).filter(|_| !is_read) {
            return self.tabbed(node, parts, trigger);
        }
        let padding = if is_read { OVER_PADDING / 2.0 } else { OVER_PADDING };
        let (what, mut style) = self.over(padding);
        let gap = BESIDE * self.metrics.ch;
        style.gap.width = LengthPercentage::length(gap);
        let over = Item { over: Some(Over::Beside(shows)), ..Item::new(Some(node.id), what) };
        let inside = self.add(over, style, trigger)?;
        let mut style = Style {
            flex_grow: 1.0,
            justify_content: Some(JustifyContent::CENTER),
            ..self.style(LayoutSpec::default(), inside)
        };
        style.max_size.width = Dimension::length(WIDE * self.metrics.ch);
        let room = self.group(style, inside)?;
        if is_read {
            return self.slot(node, "content", 1.0, Role::Text, room);
        }
        let is_column = |content: &&WidgetInstance| CoreWidget::from_type(&content.kind) == Some(CoreWidget::Column);
        let column = node.child_in("content").filter(is_column);
        let Some((column, [first, _, ..])) = column.map(|column| (column, column.children.as_slice())) else {
            self.slot(node, "content", 1.0, Role::Text, room)?;
            return self.dismiss(node, inside);
        };
        let (side, edge) = (CONTROL_LINES * self.metrics.line, padding * self.metrics.line);
        let mut style = Style {
            flex_direction: FlexDirection::Column,
            align_self: Some(AlignSelf::STRETCH),
            align_items: self.style(column.layout, room).align_items,
            ..self.style(LayoutSpec::default(), room)
        };
        style.margin.right = LengthPercentageAuto::length(side + gap);
        style.min_size.height = Dimension::length(side);
        self.boxed = Some((first.id, style));
        self.slot(node, "content", 1.0, Role::Text, room)?;
        let mut style = Style { position: Position::Absolute, ..Style::default() };
        (style.inset.top, style.inset.right) = (LengthPercentageAuto::length(edge), LengthPercentageAuto::length(edge));
        let corner = self.group(style, inside)?;
        self.dismiss(node, corner)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::Viewport;
    use s4_rui::{MenuItem, Node, view};

    use crate::{Key, layout::Layout, press::Does, view::testing::*};

    #[derive(Clone, Debug, PartialEq)]
    enum Did {
        Open,
        Mend,
        Close,
        Next,
    }

    fn popover(open: bool) -> Node<Did> {
        let popover = view::popover(view::button("Handle", Did::Open)).on_dismiss(Did::Close);
        let content = view::column().text("It is loose.").button("Mend it", Did::Mend);
        if open { popover.content(content).build() } else { popover.build() }
    }

    fn page(popover: Node<Did>) -> Node<Did> {
        view::column().child(popover).button("Next", Did::Next).into()
    }

    /// A popover's content is under its trigger, over the rest, which can still be pressed;
    /// Tab goes on into it, Escape and its × dismiss it, and once it is gone, the focus that
    /// was in it is on the trigger.
    #[test]
    fn a_popover_is_over_the_rest_beside_its_trigger() {
        let mut app = Used::new(|| page(popover(true)));
        assert_eq!(around(&app.layout, "Next").rect[0][1], ROW, "it takes no room");
        let view = app.view();
        assert!(view.levels().len() == 2 && view.targets().iter().all(|(_, shown)| shown.is_some()));
        assert_in_panel(&view);
        assert!(rect_of(&app.layout, "It is loose.")[0][1] > ROW);
        let mut told = |keys: &[Key]| keys.iter().filter_map(|&key| app.key(key)).last();
        assert_eq!(told(&[Key::Tab, Key::Enter]), Some(Did::Open));
        assert_eq!(told(&[Key::Tab, Key::Enter]), Some(Did::Mend));
        assert_eq!(told(&[Key::Tab, Key::Enter]), Some(Did::Close));
        assert_eq!(told(&[Key::Escape]), Some(Did::Close));
        let closed = Used::new(|| page(popover(false))).layout;
        closed.draw(&mut app.kept);
        assert_eq!(app.kept.focus(), around(&closed, "Handle").target());
    }

    /// The × is beside the first in a popover's column, however much that says and however large it is, and what is below
    /// is as wide as both.
    #[test]
    fn only_the_first_is_beside_the_cross() {
        let long = "The handle of the long saw by the window is loose again".repeat(2);
        let text = |says: &str| view::text(says);
        // As wide as all, with something at its end.
        let row = |_: &str| view::row().width_fraction(1.0).child(view::row().grow(1.0)).text("Saw").build();
        let firsts: [(_, &dyn Fn(&str) -> Node<()>); 3] = [("Saw", &text), (&long, &text), ("Saw", &row)];
        for (columns, (says, first)) in [40, 24].into_iter().flat_map(|columns| firsts.map(|first| (columns, first))) {
            let content = view::column().child(first(says)).button("Mend it", ());
            let popover = view::popover(view::button("Handle", ())).content(content).build();
            let layout = Layout::new(&document(view::column().child(popover)), Viewport { columns, ..VIEWPORT });
            let mut presses = layout.items.iter().filter(|item| item.press.is_some());
            let cross = presses.find(|item| item.press.as_ref().unwrap().does == Does::Dismiss).unwrap().rect;
            let [first, below] = [rect_of(&layout, says), around(&layout, "Mend it").rect];
            assert!(first[1][0] < cross[0][0] && first[0][1] == cross[0][1], "{columns}: {first:?}, {cross:?}");
            assert!(below[1][0] == cross[1][0] && below[0][1] >= cross[1][1], "{columns}: {below:?}, {cross:?}");
        }
    }

    /// Escape dismisses the popover that the focus is in, or on the trigger of, or else the
    /// last.
    #[test]
    fn escape_dismisses_what_the_focus_is_in() {
        let popover = |n: u32| {
            let content = view::button(format!("In {n}"), 9);
            view::popover(view::button(format!("Open {n}"), 9)).content(content).on_dismiss(n).build()
        };
        let mut app = Used::new(|| view::column().child(popover(1)).child(popover(2)).button("Next", 9));
        for (on, dismissed) in [("In 1", 1), ("In 2", 2), ("Open 1", 1), ("Next", 2)] {
            app.kept.focus_on(around(&app.layout, on).target());
            assert_eq!(app.key(Key::Escape), Some(dismissed), "{on}");
        }
    }

    /// A press beside a popover dismisses it, but not one on it where nothing is to press, nor one while a menu is open,
    /// which that closes.
    #[test]
    fn a_press_beside_dismisses_it() {
        let menu = || view::menu("Tools", vec![MenuItem::item("Plane")], |_| Did::Mend);
        let mut app = Used::new(|| view::column().child(page(popover(true))).child(menu()));
        let corner = [WIDTH, HEIGHT].map(|side| side - 2.0);
        let on = rect_of(&app.layout, "It is loose.")[0];
        assert_eq!((app.beside(corner), app.beside(on)), (Some(Did::Close), None));
        app.select(around(&app.layout, "Tools").target());
        assert_eq!(app.beside(corner), None);
        app.select(None);
        assert_eq!(app.beside(corner), Some(Did::Close));
        assert_eq!(Used::new(|| page(popover(false))).beside(corner), None);

        // Beside it is also what it is in, as a dialog.
        let within = || {
            let tools = view::column().text("Tools").child(popover(true)).build();
            view::dialog().body(tools.height_units(9.0))
        };
        let mut app = Used::new(within);
        let [dialog, on] = [1, 2].map(|nth| app.view().levels()[nth].rect[0].map(|side| side + 8.0));
        assert_eq!((app.beside(on), app.beside(dialog)), (None, Some(Did::Close)));
    }

    /// A tooltip shows while the focus is on its trigger, and the gaze goes through it.
    #[test]
    fn a_tooltip_shows_with_the_focus() {
        let tip = || view::tooltip(view::button("Handle", Did::Open)).content(view::text("Ash, 30 cm")).build();
        let mut app = Used::new(|| page(tip()));
        let next = around(&app.layout, "Next");
        let (next, at) = (next.target(), next.rect[0].map(|at| at + LINE));
        let levels = [Key::Escape, Key::Tab, Key::Tab].map(|key| {
            app.key(key);
            let view = app.view();
            assert_eq!(view.target(at), next);
            view.levels().len()
        });
        assert_eq!(levels, [1, 2, 1]);
    }

    /// With a menu open, no tooltip shows, though the focus is in both.
    #[test]
    fn a_tooltip_waits_for_a_menu_to_close() {
        let menu = || view::menu("Tools", vec![MenuItem::item("Plane")], |_| Did::Mend);
        let mut app = Used::new(|| page(view::tooltip(menu()).content(view::text("Ash, 30 cm")).build()));
        let levels = [Key::Tab, Key::Enter, Key::Escape].map(|key| {
            app.key(key);
            app.view().levels().iter().skip(1).filter_map(|level| level.node).collect::<Vec<_>>()
        });
        let [tip, menu, again] = &levels;
        assert!(tip.len() == 1 && menu.len() == 1 && tip != menu && tip == again, "{levels:?}");
    }

    /// What is beside nothing, or beside what isn't drawn, isn't either, and takes no focus.
    #[test]
    fn a_popover_without_its_trigger_does_not_show() {
        let inner = || view::popover(view::text("")).content(view::button("Mend", Did::Mend));
        let mut app = Used::new(|| page(inner().build()));
        let next = around(&app.layout, "Next").target();
        app.key(Key::Tab);
        assert_eq!((app.view().levels().len(), app.kept.focus()), (1, next));
        let below = || more_lines(view::column(), 20).build();
        let mut app = Used::new(|| {
            let outer = view::popover(view::button("Open", Did::Open)).content(popover(true));
            view::scroll().child(outer.build()).child(below())
        });
        assert_eq!(app.view().levels().len(), 3);
        app.key(Key::End);
        assert_eq!(app.view().levels().len(), 1);
    }

    /// Nothing in a tooltip can be pressed, whatever the app has there: Tab goes on past it.
    #[test]
    fn a_tooltip_is_only_read() {
        let popover = || popover(true);
        let content = move || view::column().button("In it", Did::Mend).child(popover());
        let tip = move || view::tooltip(view::button("Handle", Did::Open)).content(content()).build();
        let mut app = Used::new(move || page(tip()));
        let next = around(&app.layout, "Next").target();
        app.key(Key::Tab);
        let view = app.view();
        assert_eq!(view.levels().len(), 2);
        assert_eq!(view.targets().iter().filter(|(_, shown)| shown.is_some()).count(), 2);
        app.key(Key::Tab);
        app.view();
        assert_eq!(app.kept.focus(), next);
    }

    /// Tab into a popover whose trigger is scrolled away scrolls to it.
    #[test]
    fn a_popover_goes_with_its_trigger() {
        let below = || more_lines(view::column(), 20).build();
        let mut app = Used::new(|| view::scroll().child(popover(true)).child(below()));
        app.key(Key::End);
        assert_eq!(app.view().levels().len(), 1);
        for _ in 0..3 {
            app.key(Key::Tab);
        }
        let view = app.view();
        assert!(view.levels().len() == 2 && view.shows(app.kept.focus().unwrap()));
    }

    #[test]
    fn what_is_beside_can_be_read() {
        let trigger = || view::button("Handle", ());
        assert_readable(view::popover(trigger()).content(view::text("It is loose.")).build());
        assert_readable(view::tooltip(trigger()).content(view::text("Ash, 30 cm")).build());
    }
}
