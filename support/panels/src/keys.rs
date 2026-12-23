//! What a key does in a view:
//! - **Tab and Shift+Tab** move the focus to the next or previous stop, in the order of
//!   the tree, round from the last to the first. A stop is a group of targets, as a
//!   list's rows or a tree's buttons, or one alone, as a button; it is entered at its
//!   selected target, or else its first.
//! - **The arrows** walk the targets of the focus's group, ↓ and → to the next, ↑ and ←
//!   to the previous, stopping at the ends, where Home and End go. From a target that was
//!   scrolled away, they go to the first of the group that shows, or the last.
//! - **PageUp and PageDown** scroll the innermost scroll around the focus that has more
//!   there, or with none around it, the first in the view that has. The focus stays. So do
//!   ↑, ↓, Home and End, a step or to the end, where they leave the focus as it was: with
//!   none, on what is alone, and at the end of a group.
//! - **Enter or Space** presses the focused target, if it shows.
//!
//! S4's own client has a navigator with more: there all in a composite is one stop, and
//! the user enters it and leaves it again. Here is no entering, so a group in another is a
//! stop of its own, for Tab to reach what is in it.
//!
//! The gaze moves the focus too ([`View::target`], [`Kept::focus_on`]).

use std::{collections::BTreeSet, iter};

use s4_protocol::{NodeId, UiEvent};

use crate::{
    Kept, Layout, Part, Target, View, Way,
    layout::{Item, What},
    press::Press,
};

/// How far an arrow scrolls, in lines: about a row.
const STEP: f32 = 2.0;

/// How far a key scrolls.
#[derive(Clone, Copy)]
enum By {
    Step,
    Page,
    End,
}

/// A key, as a keyboard's layout reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Tab,
    /// Shift+Tab.
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// Enter, the keypad's too.
    Enter,
    Space,
}

impl Layout {
    /// Does what `key` asks of `view`, drawn of this layout: moves the focus of `kept`, or
    /// presses the target it is on, if it shows. What to send the app.
    pub fn key(&self, view: &View, kept: &mut Kept, key: Key) -> Option<UiEvent> {
        let focus = kept.focus();
        let (to, scrolls) = match key {
            Key::Enter | Key::Space => return self.enter(view, kept, focus?),
            Key::Tab => (self.stop(focus, |at, last| at.filter(|&at| at < last).map_or(0, |at| at + 1)), None),
            Key::BackTab => (self.stop(focus, |at, last| at.and_then(|at| at.checked_sub(1)).unwrap_or(last)), None),
            Key::Left => (self.walk(view, focus, Way::Up), None),
            Key::Right => (self.walk(view, focus, Way::Down), None),
            Key::Up => (self.walk(view, focus, Way::Up), Some((Way::Up, By::Step))),
            Key::Down => (self.walk(view, focus, Way::Down), Some((Way::Down, By::Step))),
            Key::Home => (self.group(focus).first().copied(), Some((Way::Up, By::End))),
            Key::End => (self.group(focus).last().copied(), Some((Way::Down, By::End))),
            Key::PageUp => (focus, Some((Way::Up, By::Page))),
            Key::PageDown => (focus, Some((Way::Down, By::Page))),
        };
        let to = to.or(focus);
        if let Some((way, by)) = scrolls.filter(|_| to == focus) {
            self.scroll_around(kept, way, by);
        }
        kept.focus_on(to);
        None
    }

    /// Presses `focus`, if it shows in `view`: what to send the app.
    fn enter(&self, view: &View, kept: &mut Kept, focus: Target) -> Option<UiEvent> {
        if !view.shows(focus) {
            return None;
        }
        if let Part::Scroll(way) = focus.part {
            self.scroll(kept, self.items.get(self.place(focus)?)?, way, By::Page);
            return None;
        }
        self.press(focus)?.event(self.value(focus.node, kept))
    }

    /// Scrolls `way`, as far as `by` says, the innermost scroll around the focus that has
    /// more there; or if there is none around it, the first that has. The focus stays.
    fn scroll_around(&self, kept: &mut Kept, way: Way, by: By) {
        let more = |item: &&Item| item.what == What::Scroll && item.node.is_some_and(|node| kept.more(node, way));
        let focus = kept.focus().and_then(|focus| self.place(focus));
        let around = iter::successors(focus, |&at| self.items.get(at)?.parent).filter_map(|at| self.items.get(at));
        let mut around = around.filter(|item| item.what == What::Scroll).peekable();
        let scroll = if around.peek().is_some() { around.find(more) } else { self.items.iter().find(more) };
        if let Some(scroll) = scroll {
            self.scroll(kept, scroll, way, by);
        }
    }

    /// Scrolls `scroll` that `way`, as far as `by` says, if it has more there.
    fn scroll(&self, kept: &mut Kept, scroll: &Item, way: Way, by: By) {
        let by = match by {
            By::Step => f64::from(STEP * self.line),
            By::Page => self.page(scroll.rect),
            By::End => f64::MAX,
        };
        scroll.node.into_iter().for_each(|node| kept.scroll_by(node, way, by));
    }

    /// Where Tab goes from `focus`: into the stop at `to`, of the place of the stop it is
    /// at, if any, and the last one's.
    fn stop(&self, focus: Option<Target>, to: impl Fn(Option<usize>, usize) -> usize) -> Option<Target> {
        // Each group once, though another may be in it.
        let mut seen = BTreeSet::new();
        let stops: Vec<NodeId> = self.presses().map(|press| press.group).filter(|&group| seen.insert(group)).collect();
        let group = focus.map(|target| self.press(target).map_or(target.node, |press| press.group));
        let at = stops.iter().position(|&stop| Some(stop) == group);
        self.entry(*stops.get(to(at, stops.len().checked_sub(1)?))?)
    }

    /// The targets of the group of `focus`.
    fn group(&self, focus: Option<Target>) -> Vec<Target> {
        let Some(Press { group, .. }) = focus.and_then(|focus| self.press(focus)) else { return Vec::new() };
        self.presses().filter(|press| press.group == *group).map(|press| press.target).collect()
    }

    /// Where an arrow goes `way` from `focus` in its group: to the next one there, or if it
    /// does not show in `view`, to the first that does.
    fn walk(&self, view: &View, focus: Option<Target>, way: Way) -> Option<Target> {
        let group = self.group(focus);
        if focus.is_some_and(|focus| view.shows(focus)) {
            let at = group.iter().position(|&target| Some(target) == focus)?;
            let to = match way {
                Way::Up => at.checked_sub(1)?,
                Way::Down => at + 1,
            };
            return group.get(to).copied();
        }
        let mut shown = view.targets().iter().filter(|(target, shown)| shown.is_some() && group.contains(target));
        let to = match way {
            Way::Up => shown.next_back(),
            Way::Down => shown.next(),
        };
        Some(to?.0)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Identifier, Value};
    use s4_rui::{ListItem, view};

    use super::*;
    use crate::{Part, view::testing::*};

    fn list(rows: u64) -> s4_rui::List<()> {
        view::list((0..rows).map(|row| ListItem::new(format!("row {row}"))).collect(), |_| ())
    }

    /// Tab and Shift+Tab go round the stops: a button is one, and so is a list, or a tree,
    /// whose buttons are nodes of their own, entered at its selected row or button, or
    /// else its first. The arrows, Home and End walk the rows, or the tree's buttons,
    /// stopping at the ends, and leave the focus on a button, or nowhere.
    #[test]
    fn the_focus_moves_among_stops_and_in_them() {
        let one = view::tree_item("one", ()).expanded(true).children([view::tree_item("one a", ())]);
        let tree = view::tree().node(one).node(view::tree_item("two", ()).selected(true));
        let root = view::column().button("first", ()).child(list(3).selected(1).build()).child(list(2).build());
        let (layout, mut kept, view) = shown(root.child(tree.build()).button("last", ()));
        let targets: Vec<Target> =
            view.targets().iter().map(|&(target, _)| target).filter(|at| !matches!(at.part, Part::Scroll(_))).collect();
        assert!(targets[6..9].iter().all(|target| target.part == Part::Whole), "{targets:?}");
        // Each target at its place: the button, lists of 3 and 2, the tree of 3, the button.
        let moves = [
            (None, Key::Tab, Some(0)),
            (None, Key::BackTab, Some(9)),
            (Some(0), Key::Tab, Some(2)),
            (Some(3), Key::Tab, Some(4)),
            (Some(5), Key::Tab, Some(8)),
            (Some(6), Key::Tab, Some(9)),
            (Some(9), Key::Tab, Some(0)),
            (Some(0), Key::BackTab, Some(9)),
            (Some(9), Key::BackTab, Some(8)),
            (Some(7), Key::BackTab, Some(4)),
            (Some(5), Key::BackTab, Some(2)),
            (Some(1), Key::Down, Some(2)),
            (Some(3), Key::Right, Some(3)),
            (Some(2), Key::Up, Some(1)),
            (Some(1), Key::Left, Some(1)),
            (Some(1), Key::End, Some(3)),
            (Some(3), Key::Home, Some(1)),
            (Some(6), Key::Down, Some(7)),
            (Some(8), Key::Down, Some(8)),
            (Some(8), Key::Home, Some(6)),
            (Some(0), Key::Down, Some(0)),
            (None, Key::Up, None),
        ];
        for (from, key, to) in moves {
            let [from, to] = [from, to].map(|at| at.map(|at: usize| targets[at]));
            let view = redrawn(&layout, from, &mut kept);
            assert_eq!(layout.key(&view, &mut kept, key), None);
            assert_eq!(kept.focus(), to, "{from:?} {key:?}");
        }
        let (layout, mut kept, view) = shown(view::text("nothing to press"));
        assert_eq!((layout.key(&view, &mut kept, Key::Tab), kept.focus()), (None, None));
    }

    /// A list among the buttons of a composite is a stop of its own, and Tab still goes
    /// round all the stops.
    #[test]
    fn a_group_in_a_group_is_a_stop() {
        let bar = view::column().button("a", ()).child(list(2).build()).button("b", ());
        let bar = bar.navigation_composite("bar").unwrap();
        let (layout, mut kept, view) = shown(view::column().child(bar).button("after", ()));
        let targets: Vec<Target> = view.targets().iter().map(|&(target, _)| target).collect();
        let mut at = |key| {
            layout.key(&view, &mut kept, key);
            targets.iter().position(|&target| Some(target) == kept.focus()).unwrap()
        };
        assert_eq!([Key::Tab; 4].map(&mut at), [0, 1, 4, 0]);
        assert_eq!([Key::Down, Key::Tab].map(at), [3, 1]);
    }

    /// Tab goes to each button of a composite that is the document's root, and of a region
    /// in a composite.
    #[test]
    fn a_root_and_a_region_are_no_group() {
        let two = || view::column().button("a", ()).button("b", ());
        let region = two().navigation_region("region").unwrap();
        let bar = view::column().child(region).navigation_composite("bar").unwrap();
        for root in [two().navigation_composite("root").unwrap(), view::column().child(bar)] {
            let (layout, mut kept, view) = shown(root);
            let on = |key| {
                layout.key(&view, &mut kept, key);
                view.targets().iter().position(|&(target, _)| Some(target) == kept.focus())
            };
            assert_eq!([Key::Tab; 3].map(on), [Some(0), Some(1), Some(0)]);
        }
    }

    /// Enter or Space activates the focused button, and selects the focused row in its
    /// list, by its index, if it shows.
    #[test]
    fn a_press_says_what_its_target_does() {
        let (layout, mut kept, view) = shown(view::column().button("on", ()).child(list(20).build()));
        let &[(button, _), (row, _), .., last, _] = view.targets() else { panic!("{view:?}") };
        assert_eq!(layout.key(&view, &mut kept, Key::Enter), None, "no focus");
        for key in [Key::Enter, Key::Space] {
            kept.focus_on(Some(button));
            assert_eq!(layout.key(&view, &mut kept, key), Some(UiEvent::Activate { node: button.node }));
            kept.focus_on(Some(row));
            let (node, name) = (row.node, Identifier::new("selected").unwrap());
            let selects = UiEvent::Action { node, name, value: Value::from(0u64) };
            assert_eq!(layout.key(&view, &mut kept, key), Some(selects));
        }
        kept.focus_on(Some(last.0));
        assert_eq!((last.1, layout.key(&view, &mut kept, Key::Enter)), (None, None), "it does not show");
    }

    /// PageUp and PageDown scroll the innermost scroll around the focus that has more that
    /// way, and leave the focus; with no focus, or one in no scroll, the first in the view.
    /// So do the arrows, Home and End where they leave the focus.
    #[test]
    fn keys_scroll() {
        let rows = (0..30).map(|row| ListItem::new(format!("row {row}"))).collect();
        let list = view::list(rows, |_| ()).build().height_units(6.0);
        let outer = more_lines(view::scroll().child(list), 30).height_units(6.0);
        let root = view::column().child(lines(9).height_units(4.0)).child(outer);
        let (layout, mut kept, _) = shown(root.button("Beside", ()));
        let scrolls: Vec<_> = layout.items.iter().filter(|item| item.what == What::Scroll).collect();
        let [texts, outer, list] = [0, 1, 2].map(|n| scrolls[n].node.unwrap());
        let beside = around(&layout, "Beside").target();
        let mut typed = |focus, keys: &[Key]| {
            let mut view = redrawn(&layout, focus, &mut kept);
            for &key in keys {
                assert_eq!(layout.key(&view, &mut kept, key), None);
                view = layout.draw(&mut kept);
            }
            assert_eq!(kept.focus(), focus);
            [texts, outer, list].map(|scroll| scrolled(&layout, &kept, scroll).round())
        };
        assert_eq!(typed(None, &[Key::Down]), [2.0, 0.0, 0.0]);
        assert_eq!(typed(beside, &[Key::PageDown; 5]), [5.0, 4.0, 0.0], "the texts to their end, then the next");
        assert_eq!(typed(beside, &[Key::PageUp; 9]), [0.0; 3]);
        let row = Some(row(list, 0));
        let [texts, outer, of_list] = typed(row, &[Key::PageDown]);
        assert!([texts, outer] == [0.0; 2] && of_list > 0.0, "{outer} {of_list}");
        let [.., of_list] = typed(row, &[Key::PageDown; 60]);
        assert_eq!(of_list, 54.0, "to its end, before the outer one goes on");
        assert_eq!(typed(None, &[Key::End; 2]), [5.0, 30.0, 54.0]);
        assert_eq!(typed(None, &[Key::Home; 3]), [0.0; 3]);
        assert_eq!(typed(beside, &[Key::Down, Key::Down, Key::Up]), [2.0, 0.0, 0.0]);
    }

    /// Where the focused row was scrolled away, an arrow goes to the first of the rows that
    /// show, or to the last; and past the last row, the scroll around the list goes on.
    #[test]
    fn an_arrow_goes_on_from_what_shows() {
        let items = (0..30).map(|row| ListItem::new(format!("row {row}"))).collect();
        let (layout, mut kept, _) = shown(more_lines(view::scroll().child(view::list(items, |_| ()).build()), 30));
        let list = list_of(&layout);
        for (key, at) in [(Key::Down, 0), (Key::Up, 1)] {
            let mut view = redrawn(&layout, Some(row(list, 0)), &mut kept);
            for key in [Key::PageDown, Key::PageDown] {
                layout.key(&view, &mut kept, key);
                view = layout.draw(&mut kept);
            }
            let seen = rows(&view);
            layout.key(&view, &mut kept, key);
            assert_eq!(kept.focus(), Some(row(list, [seen[0], seen[seen.len() - 1]][at])), "{seen:?}");
        }
        let view = redrawn(&layout, Some(row(list, 29)), &mut kept);
        assert_eq!((layout.key(&view, &mut kept, Key::Down), kept.focus()), (None, Some(row(list, 29))));
        assert!(rows(&layout.draw(&mut kept))[0] > rows(&view)[0]);
    }
}
