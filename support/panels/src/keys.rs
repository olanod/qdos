//! What a key does in a view, until S4 has a keyboard navigator:
//! - **Tab and Shift+Tab** move the focus to the next or previous stop, in the order of
//!   the tree, round from the last to the first. A stop is a group of targets, as a
//!   list's rows or a tree's buttons, or one alone, as a button; it is entered at its
//!   selected target, or else its first.
//! - **The arrows** walk the targets of the focus's group, ↓ and → to the next, ↑ and ←
//!   to the previous, stopping at the ends, where Home and End go.
//! - **Enter or Space** presses the focused target, if it shows.
//!
//! The gaze moves the focus too ([`View::target`], [`Kept::focus_on`]), and the glasses'
//! select is Enter.

use std::collections::BTreeSet;

use s4_protocol::{NodeId, UiEvent};

use crate::{Kept, Layout, Target, View, view::Spot};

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
    /// Enter, the keypad's too, or the glasses' select.
    Enter,
    Escape,
    Backspace,
    Delete,
    /// What it types: a space for Space, which presses what takes no typing.
    Char(char),
}

impl Layout {
    /// Does what `key` asks of `view`, drawn of this layout: moves the focus of `kept`, or
    /// presses the target it is on, if it shows. What to send the app.
    pub fn key(&self, view: &View, kept: &mut Kept, key: Key) -> Option<UiEvent> {
        let focus = kept.focus();
        match key {
            Key::Enter | Key::Char(' ') => {
                let shows = |target| view.targets().iter().any(|spot| spot.target == target && spot.shown.is_some());
                return self.press(focus.filter(|&target| shows(target))?)?.event(kept);
            }
            Key::Escape | Key::Backspace | Key::Delete | Key::Char(_) => {}
            _ => kept.focus_on(self.moved(view.targets(), focus, key)),
        }
        None
    }

    /// Where `key` moves the focus from `focus`, among `targets`. From no focus, or one not
    /// among them, Tab goes to the first stop and Shift+Tab to the last.
    fn moved(&self, targets: &[Spot], focus: Option<Target>, key: Key) -> Option<Target> {
        let group = targets.iter().find(|spot| Some(spot.target) == focus).map(|spot| spot.group);
        if let Key::Tab | Key::BackTab = key {
            // Each group once, though another may be in it.
            let mut seen = BTreeSet::new();
            let stops: Vec<NodeId> =
                targets.iter().map(|spot| spot.group).filter(|&group| seen.insert(group)).collect();
            let last = stops.len().checked_sub(1)?;
            let to = match (key, stops.iter().position(|&stop| Some(stop) == group)) {
                (Key::Tab, Some(at)) if at < last => at + 1,
                (Key::Tab, _) => 0,
                (_, Some(at)) if at > 0 => at - 1,
                _ => last,
            };
            return stops.get(to).and_then(|&stop| self.entry(stop));
        }
        let walked: Vec<Target> =
            targets.iter().filter(|spot| Some(spot.group) == group).map(|spot| spot.target).collect();
        let Some(at) = walked.iter().position(|&target| Some(target) == focus) else { return focus };
        let to = match key {
            Key::Down | Key::Right => at + 1,
            Key::Up | Key::Left => at.saturating_sub(1),
            Key::Home => 0,
            Key::End => usize::MAX,
            _ => at,
        };
        walked.get(to).or(walked.last()).copied()
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{DocumentStore, Identifier, Limits, Value};
    use s4_rui::{ListItem, Node, view};

    use super::*;
    use crate::{Part, view::testing::*};

    /// `root` laid out, and drawn.
    fn shown(root: impl Into<Node<()>>) -> (Layout, Kept, View) {
        let (layout, mut kept) = (laid_out(&document(root)), Kept::default());
        let view = layout.draw(&mut kept);
        (layout, kept, view)
    }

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
        let targets: Vec<Target> = view.targets().iter().map(|spot| spot.target).collect();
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
            (Some(1), Key::Escape, Some(1)),
            (Some(1), Key::Char('a'), Some(1)),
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
        let targets: Vec<Target> = view.targets().iter().map(|spot| spot.target).collect();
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
                view.targets().iter().position(|spot| Some(spot.target) == kept.focus())
            };
            assert_eq!([Key::Tab; 3].map(on), [Some(0), Some(1), Some(0)]);
        }
    }

    /// Enter or Space activates the focused button, and selects the focused row in its
    /// list, by its index, if it shows. The app is told of the focus once it is on another
    /// node, and again until that is sent.
    #[test]
    fn a_press_says_what_its_target_does() {
        let (layout, mut kept, view) = shown(view::column().button("on", ()).child(list(20).build()));
        let [button, row, .., last] = view.targets() else { panic!("{view:?}") };
        assert_eq!(layout.key(&view, &mut kept, Key::Enter), None, "no focus");
        for key in [Key::Enter, Key::Char(' ')] {
            kept.focus_on(Some(button.target));
            assert_eq!(layout.key(&view, &mut kept, key), Some(UiEvent::Activate { node: button.target.node }));
            kept.focus_on(Some(row.target));
            let (node, name) = (row.target.node, Identifier::new("selected").unwrap());
            let selects = UiEvent::Action { node, name, value: Value::from(0u64) };
            assert_eq!(layout.key(&view, &mut kept, key), Some(selects));
        }
        let told = UiEvent::Focus { node: Some(row.target.node) };
        assert_eq!([kept.reports(), kept.reports()], [Some(told.clone()), Some(told.clone())]);
        kept.sent(&told, 1, &DocumentStore::new(Limits::default()));
        kept.focus_on(Some(last.target));
        assert_eq!(kept.reports(), None, "the same list");
        assert_eq!((last.shown, layout.key(&view, &mut kept, Key::Enter)), (None, None), "it does not show");
        kept.focus_on(None);
        assert_eq!(kept.reports(), Some(UiEvent::Focus { node: None }));
    }
}
