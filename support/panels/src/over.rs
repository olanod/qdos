//! What opens over the rest of a view, each on a level of its own, on a plane nearer the
//! viewer: a dialog, a menu. It is an item of the layout as any other, in the item that
//! opened it, but laid out on its own, in the panel rather than in that item ([`Over`]).
//! What only the user opens, as a menu, is laid out with the rest, closed or not, for it to
//! open at once, and is not drawn while it is closed.
//!
//! What is under one that is over all else ([`Over::All`]) is dimmed and can't be looked at
//! or pressed, and the focus goes in that one, and stays there and in what tells the user
//! something meanwhile ([`Over::Corner`]). How long what the user opens stays open, is in
//! [`keys`](crate::keys).

use std::{iter, ops::Range};

use s4_protocol::NodeId;
use taffy::Size;

use crate::{
    Kept, Rect, height,
    layout::{Item, Layout, Metrics},
    view::visible,
};

/// The most levels a view has, the panel's own with them: each costs a frame some draws. Of
/// more, those under what is over all else go first, and then the last ones.
const LEVELS: usize = 8;
/// How far from the panel's edges what is over the rest keeps, at least, unless what it is
/// beside is nearer to them; and how far it is from that, in lines.
pub(crate) const EDGE: f32 = 1.0;
pub(crate) const GAP: f32 = 0.5;

/// Where an item goes that is over the rest, and when it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Over {
    /// Over all that is not in it, always: how much of the room there is beside it is to its
    /// `left`, and of that above and under it, `above` it.
    All { left: f32, above: f32 },
    /// In the panel's lower left corner, always: above the ones there before it, and over
    /// whatever else is over the rest.
    Corner,
    /// Beside the item it is in.
    Beside(While),
}

/// When what is beside an item shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum While {
    /// As long as the app has it there.
    There,
    /// While the user has the item open.
    Open,
    /// While the focus is in the item, with nothing open. It is only to be read: the gaze
    /// goes through it, nothing in it is pressed, and what is over the rest in it doesn't show.
    Focused,
}

impl Over {
    /// Where the top left corner goes of what is `size`, in an item that is at `around`, in a
    /// panel of `metrics`. In the panel's corner it ends at `corner`, which is then where the
    /// next one does. Beside its item it is under that, unless there is no room as it shows.
    pub(crate) fn place(self, size: Size<f32>, around: Rect, corner: &mut f32, metrics: &Metrics) -> [f32; 2] {
        let edge = EDGE * metrics.line;
        // As far right and down as leaves `EDGE` around it.
        let [right, bottom] = [metrics.width - size.width - edge, metrics.height - size.height - edge];
        match self {
            Over::All { left, above } => [edge + left * (right - edge), edge + above * (bottom - edge)],
            Over::Corner => {
                let top = *corner - size.height;
                *corner = top - GAP * metrics.line;
                [edge, top.max(edge)]
            }
            Over::Beside(_) => {
                let [[left, _], [_, under]] = around;
                [left.min(right).max(edge.min(left)), under]
            }
        }
    }
}

/// A level that shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stand {
    /// The item it is of, none for the panel's own; one past the last item in it; and where
    /// that item goes.
    pub root: Option<usize>,
    end: usize,
    pub over: Option<Over>,
    /// How far in front of the panel it is, further than all it is over.
    pub height: f32,
    /// Which it is over, whatever their order in the tree: those that have less.
    rank: u8,
    /// Whether it is under a level that is over all else.
    pub under: bool,
}

impl Stand {
    /// Whether what is on it can be looked at and pressed.
    pub(crate) fn answers(&self) -> bool {
        !self.under && self.over != Some(Over::Beside(While::Focused))
    }

    /// Whether the item `at` its index is on it, or on what is over it.
    pub(crate) fn holds(&self, at: usize) -> bool {
        (self.root.unwrap_or_default()..self.end).contains(&at)
    }
}

impl Layout {
    /// The levels that show, as `kept` has them open, each after what it is over; the
    /// panel's own first. And whether there are more than a view may have.
    pub(crate) fn stands(&self, kept: &Kept) -> (Vec<Stand>, bool) {
        let panel = Stand { root: None, end: self.items.len(), over: None, height: self.height, rank: 0, under: false };
        let focus = kept.focus().filter(|_| !kept.any_opened()).and_then(|focus| self.place(focus));
        let (mut stands, mut at) = (vec![panel], 0);
        while let Some(item) = self.items.get(at) {
            let Some(over) = item.over else {
                at += 1;
                continue;
            };
            let around = item.parent.and_then(|parent| self.items.get(parent));
            let shows = match over {
                Over::Beside(_) if around.is_none_or(|around| visible(around.rect).is_none()) => false,
                Over::All { .. } | Over::Corner | Over::Beside(While::There) => true,
                Over::Beside(While::Open) => {
                    around.and_then(|around| around.node).is_some_and(|node| kept.opened(node))
                }
                Over::Beside(While::Focused) => focus.is_some_and(|focus| item.parent < Some(focus) && focus < at),
            };
            if !shows {
                at = item.end.max(at + 1);
                continue;
            }
            // The innermost it is in.
            let on = stands.iter().rfind(|on| at < on.end).unwrap_or(&panel);
            let rank = on.rank.max(match over {
                Over::Beside(_) => 0,
                Over::All { .. } => 1,
                Over::Corner => 2,
            });
            stands.push(Stand { root: Some(at), end: item.end, over: Some(over), height: 0.0, rank, under: false });
            at = if over == Over::Beside(While::Focused) { item.end.max(at + 1) } else { at + 1 };
        }
        stands.sort_by_key(|stand| stand.rank);
        let is_top = |stand: &Stand| matches!(stand.over, Some(Over::All { .. }));
        // The last such, so that what is over it, or in it, is not under it.
        let top = stands.iter().rposition(is_top).unwrap_or_default();
        stands.iter_mut().take(top).for_each(|stand| stand.under = true);
        let more = stands.len().saturating_sub(LEVELS);
        let mut left = more;
        stands.retain(|stand| {
            let goes = left > 0 && stand.under && stand.root.is_some();
            left -= usize::from(goes);
            !goes
        });
        stands.truncate(LEVELS);
        for nth in 1..stands.len() {
            let (under, rest) = stands.split_at_mut(nth);
            let Some(stand) = rest.first_mut() else { break };
            // What is over all else is on each of them; the rest is on those that rank lower, and on
            // what it is in.
            let on = under.iter().filter(|on| is_top(stand) || on.rank < stand.rank || stand.root < Some(on.end));
            let most = on.map(|on| on.height).fold(0.0, f32::max);
            stand.height = if most == 0.0 { height::LEVEL } else { height::MOST.min(most + height::NEXT) };
        }
        (stands, more > 0)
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

    /// The items the user can get at, in the order of the tree: those on the levels `stands`
    /// that answer; each with its index.
    pub(crate) fn live(&self, stands: &[Stand]) -> Vec<(usize, &Item)> {
        let mut live: Vec<_> = stands.iter().filter(|on| on.answers()).flat_map(|&on| self.on(on)).collect();
        live.sort_unstable_by_key(|&(at, _)| at);
        live
    }

    /// The node that is over all else, if one of the levels `stands` is, and its items, by
    /// index.
    pub(crate) fn over_all(&self, stands: &[Stand]) -> Option<(NodeId, Range<usize>)> {
        let top = stands.iter().find(|stand| !stand.under)?;
        let root = top.root?;
        Some((self.items.get(root)?.node?, root..top.end))
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{MenuItem, Node, view};

    use super::*;
    use crate::{Key, Part, view::testing::*};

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

    /// What opens starts where what opened it does, however near the panel's left edge that
    /// is, but keeps from the right one.
    #[test]
    fn what_opens_is_in_line_with_its_opener() {
        for (at, in_line) in [(0.0, true), (1.0, true), (9.0, true), (28.0, false)] {
            let before = || view::column::<u32>().build().width_units(at);
            let layout = Used::new(|| view::row().child(before()).child(menu(2))).layout;
            let over = layout.items.iter().find(|item| item.over.is_some()).unwrap().rect;
            let left = around(&layout, "Tools").rect[0][0];
            assert!(near(left, at as f32 * WIDTH / 40.0) && over[1][0] <= WIDTH - LINE, "{left} {over:?}");
            assert_eq!(over[0][0] == left, in_line, "{left} {over:?}");
        }
    }

    /// What opens is under what opened it, or above it with no room there, and in the panel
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

    /// What is over the rest is in front of all it is over: a menu of the dialog it is in, and
    /// of any before it a dialog or, with those beside it, a toast; however many there are, none
    /// is too near.
    #[test]
    fn what_opens_is_in_front_of_what_it_is_over() {
        let toast = || view::toast(view::text("Sown")).build();
        let ask = |body: Node<u32>| view::dialog().body(body).on_dismiss(9).build();
        let heights = |page: &dyn Fn() -> Node<u32>| {
            let mut app = Used::new(page);
            for key in [Key::Tab, Key::Enter] {
                app.key(key);
            }
            app.view().levels().iter().map(|level| level.height).collect::<Vec<_>>()
        };
        let [first, next] = [height::LEVEL, height::LEVEL + height::NEXT];
        assert_eq!(heights(&|| view::column().child(toast()).child(toast()).into()), [0.0, first, first]);
        assert_eq!(
            heights(&|| view::column().child(toast()).child(ask(menu(2))).into()),
            [0.0, first, next, height::MOST]
        );
        assert_eq!(
            heights(&|| view::column().child(ask(menu(2))).child(ask(toast())).into()),
            [0.0, first, next, height::MOST]
        );
        let nested = heights(&|| (0..20).fold(toast(), |body, _| ask(body)));
        assert!(nested.len() == LEVELS && nested.is_sorted() && nested.last() == Some(&height::MOST), "{nested:?}");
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
