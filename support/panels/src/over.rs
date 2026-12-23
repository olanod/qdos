//! What opens over the rest of a view, each on a level of its own, on a plane nearer the
//! viewer: a dialog, a menu. It is an item of the layout as any other, in the item that
//! opened it, but laid out on its own, in the panel rather than in that item ([`Over`]).
//! What only the user opens, as a menu, is laid out with the rest, closed or not, for it to
//! open at once, and is not drawn while it is closed.
//!
//! Over what is in the panel's middle nothing else can be looked at or pressed, and the
//! focus stays in it; what is under it is dimmed.

use std::iter;

use s4_protocol::NodeId;

use crate::{
    Kept,
    layout::{Item, Layout},
};

/// How far a level is in front of the one it opened from, in the panel's pixels: at the
/// ring's distance, 37 mm, and about a pixel more between where the two eyes see it. To be
/// chosen on the board, from 30 to 60: less isn't seen, and more disagrees with the reticle,
/// which is as far as the panel.
const RAISE: f32 = 40.0;
/// The most levels a view has, the panel's own with them: each costs a frame some draws.
const LEVELS: usize = 8;

/// Where an item goes that is over the rest, and when it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Over {
    /// In the panel's middle, always, over all that is not in it.
    Middle,
    /// Beside the item it is in, while the user has that open.
    Beside,
}

/// A level that shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stand {
    /// The item it is of, none for the panel's own, and one past the last item in it.
    pub root: Option<usize>,
    end: usize,
    pub raise: f32,
    /// Whether it is over all else, or in what is.
    over_all: bool,
    /// Whether it is under a level that is over all else.
    pub under: bool,
}

impl Layout {
    /// The levels that show, as `kept` has them open, each after what it is over; the
    /// panel's own first. And whether there are more than a view may have.
    pub(crate) fn stands(&self, kept: &Kept) -> (Vec<Stand>, bool) {
        let panel = Stand { root: None, end: self.items.len(), raise: 0.0, over_all: false, under: false };
        let (mut stands, mut more, mut at) = (vec![panel], false, 0);
        while let Some(item) = self.items.get(at) {
            let Some(over) = item.over else {
                at += 1;
                continue;
            };
            more |= stands.len() >= LEVELS;
            if stands.len() >= LEVELS
                || (over == Over::Beside && !self.parent(at).is_some_and(|node| kept.opened(node)))
            {
                at = item.end.max(at + 1);
                continue;
            }
            // The innermost it is in.
            let on = stands.iter().rfind(|on| at < on.end).unwrap_or(&panel);
            let over_all = on.over_all || over == Over::Middle;
            stands.push(Stand { root: Some(at), end: item.end, raise: on.raise + RAISE, over_all, under: false });
            at += 1;
        }
        stands.sort_by_key(|stand| stand.over_all);
        let is_top = |stand: &Stand| self.root(stand).is_some_and(|item| item.over == Some(Over::Middle));
        // The last such, so that what is over it, or in it, is not under it.
        let top = stands.iter().rposition(is_top).unwrap_or_default();
        stands.iter_mut().take(top).for_each(|stand| stand.under = true);
        (stands, more)
    }

    /// The item that `stand` is of, if it is not the panel's own.
    pub(crate) fn root(&self, stand: &Stand) -> Option<&Item> {
        self.items.get(stand.root?)
    }

    /// The items that are on `stand`, by index, in the order of the tree.
    pub(crate) fn on(&self, stand: Stand) -> impl Iterator<Item = (usize, &Item)> {
        let next = move |mut at: usize| {
            // What is over it is on another level.
            while let Some(item) = self.items.get(at).filter(|item| item.over.is_some() && stand.root != Some(at)) {
                at = item.end.max(at + 1);
            }
            self.items.get(at).filter(|_| at < stand.end).map(|item| (at, item))
        };
        iter::successors(next(stand.root.unwrap_or_default()), move |&(at, _)| next(at + 1))
    }

    /// The items the user can get at, in the order of the tree: those on the levels that
    /// show, but for what is under one.
    pub(crate) fn live(&self, kept: &Kept) -> Vec<&Item> {
        let stands = self.stands(kept).0;
        let mut live: Vec<_> = stands.into_iter().filter(|stand| !stand.under).flat_map(|on| self.on(on)).collect();
        live.sort_unstable_by_key(|&(at, _)| at);
        live.into_iter().map(|(_, item)| item).collect()
    }

    /// The node that is over all else, if one is.
    pub(crate) fn over_all(&self, kept: &Kept) -> Option<NodeId> {
        self.root(self.stands(kept).0.iter().find(|stand| !stand.under)?)?.node
    }

    /// The node of the item that `items[at]` is in.
    fn parent(&self, at: usize) -> Option<NodeId> {
        self.items.get(self.items.get(at)?.parent?)?.node
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{MenuItem, Node, view};

    use crate::{Key, Part, Rect, view::testing::*};

    fn menu(items: usize) -> Node<u32> {
        view::menu("Tools", vec![MenuItem::item("Plane"); items], |index| index)
    }

    /// The rect of what is beside something, as `app` shows it once that is pressed: around
    /// its first target.
    fn opened(app: &mut Used<u32>) -> Rect {
        let opener = app.view().targets().iter().find(|(_, shown)| shown.is_some()).unwrap().0;
        app.kept.focus_on(Some(opener));
        app.key(Key::Enter);
        let view = app.view();
        assert_in_panel(&view);
        view.targets().iter().find(|(target, _)| target.part == Part::Item(0)).unwrap().1.unwrap()
    }

    /// What opens is under what opened it, or over it with no room there, and in the panel
    /// with none in either place.
    #[test]
    fn what_opens_goes_where_there_is_room() {
        let [below, above, over] = [(0.0, 1), (9.0, 1), (4.0, 4)].map(|(lines, items)| {
            let above = move || view::column::<u32>().build().height_units(lines);
            let [[_, top], [_, bottom]] = opened(&mut Used::new(|| view::column().child(above()).child(menu(items))));
            [top, bottom]
        });
        assert!(below[0] > ROW && above[1] < 9.0 * LINE, "{below:?} {above:?}");
        assert!(over[0] < 4.0 * LINE + ROW && over[0] > LINE, "{over:?}");
    }

    /// A menu goes with what it is beside as that scrolls, is not a part of the scroll, and
    /// closes as the focus is moved out of it.
    #[test]
    fn a_menu_is_no_part_of_the_scroll_it_is_in() {
        let mut app = Used::new(|| view::scroll().child(menu(8)).child(view::button("Last", 9)));
        assert!(opened(&mut app)[0][1] > LINE);
        assert_eq!(app.view().targets()[..2].iter().filter(|(_, shown)| shown.is_some()).count(), 2, "all of it");
        app.key(Key::Tab);
        assert_eq!(app.view().levels().len(), 1);
        app.key(Key::BackTab);
        app.key(Key::Enter);
        assert_eq!(app.view().levels().len(), 2);
        app.key(Key::Escape);
        assert_eq!((app.view().levels().len(), app.key(Key::Escape)), (1, None));
    }
}
