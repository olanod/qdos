//! What a key does in a view:
//! - **Tab and Shift+Tab** move the focus to the next or previous stop, in the order of
//!   the tree, round from the last to the first. A stop is a group of targets, as a
//!   list's rows or a tree's buttons, or one alone, as a button; it is entered at its
//!   selected target, or else its first.
//! - **The arrows** walk the targets of the focus's group, ↓ and → to the next, ↑ and ←
//!   to the previous, stopping at the ends, where Home and End go.
//! - **PageUp and PageDown** scroll the innermost scroll around the focus that has more
//!   there, or with none around it, the first in the view that has. The focus stays.
//! - **With no focus**, or on a pill that scrolls, ↑, ↓, Home and End scroll too.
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
    Kept, Layout, Part, Target, View,
    layout::{Item, What},
    press::Press,
};

/// How far an arrow scrolls, in lines: about a row.
const STEP: f32 = 2.0;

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
        // A pill is alone, so that the keys that walk a group scroll there.
        let pill = focus.filter(|target| target.part.scrolls());
        let alone = focus.is_none() || pill.is_some();
        let step = Some(f64::from(STEP * self.line));
        let to = match key {
            Key::PageUp => self.scroll(kept, Part::Up, None),
            Key::PageDown => self.scroll(kept, Part::Down, None),
            Key::Up if alone => self.scroll(kept, Part::Up, step),
            Key::Down if alone => self.scroll(kept, Part::Down, step),
            Key::Home if alone => self.scroll(kept, Part::Up, Some(f64::INFINITY)),
            Key::End if alone => self.scroll(kept, Part::Down, Some(f64::INFINITY)),
            Key::Enter | Key::Space if pill.is_some() => {
                kept.scroll(pill?, None);
                focus
            }
            Key::Enter | Key::Space => {
                let shows = |target| view.targets().iter().any(|&(at, shown)| at == target && shown.is_some());
                let press = self.press(focus.filter(|&target| shows(target))?)?;
                return press.event(self.value(press.target.node, kept));
            }
            Key::Tab => self.stop(focus, |at, last| at.filter(|&at| at < last).map_or(0, |at| at + 1)),
            Key::BackTab => self.stop(focus, |at, last| at.and_then(|at| at.checked_sub(1)).unwrap_or(last)),
            Key::Down | Key::Right => self.walk(focus, |at| at + 1),
            Key::Up | Key::Left => self.walk(focus, |at| at.saturating_sub(1)),
            Key::Home => self.walk(focus, |_| 0),
            Key::End => self.walk(focus, |_| usize::MAX),
        };
        kept.focus_on(to);
        None
    }

    /// Scrolls `way`, `by` so many pixels or else a page, the innermost scroll around the
    /// focus that has more there; or if there is none around it, the first that has. The
    /// focus stays.
    fn scroll(&self, kept: &mut Kept, way: Part, by: Option<f64>) -> Option<Target> {
        let more = |item: &Item| Some(Target { node: item.node?, part: way }).filter(|&pill| kept.more(pill));
        let focus = kept.focus().and_then(|focus| self.place(focus));
        let around = iter::successors(focus, |&at| self.items.get(at)?.parent).filter_map(|at| self.items.get(at));
        let mut around = around.filter(|item| item.what == What::Scroll).peekable();
        let pill = if around.peek().is_some() { around.find_map(more) } else { self.items.iter().find_map(more) };
        if let Some(pill) = pill {
            kept.scroll(pill, by);
        }
        kept.focus()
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

    /// Where an arrow goes from `focus`: `to` a place among its group's targets, of its own
    /// there, or the last.
    fn walk(&self, focus: Option<Target>, to: impl Fn(usize) -> usize) -> Option<Target> {
        let Some(Press { group, .. }) = self.press(focus?) else { return focus };
        let targets: Vec<Target> =
            self.presses().filter(|press| press.group == *group).map(|press| press.target).collect();
        let at = targets.iter().position(|&target| Some(target) == focus)?;
        targets.get(to(at)).or(targets.last()).copied()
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
    /// stopping at the ends, and do nothing on a button or with no focus.
    #[test]
    fn the_focus_moves_among_stops_and_in_them() {
        let one = view::tree_item("one", ()).expanded(true).children([view::tree_item("one a", ())]);
        let tree = view::tree().node(one).node(view::tree_item("two", ()).selected(true));
        let root = view::column().button("first", ()).child(list(3).selected(1).build()).child(list(2).build());
        let (layout, mut kept, view) = shown(root.child(tree.build()).button("last", ()));
        let targets: Vec<Target> =
            view.targets().iter().map(|&(target, _)| target).filter(|at| !at.part.scrolls()).collect();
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
            kept.focus_on(from);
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
}
