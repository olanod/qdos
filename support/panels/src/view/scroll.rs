//! How a view's scrolls scroll. One down is as said here. One across is the same turned over: what is up
//! and down in this is left and right there, ← and → are its keys, and its pills are at its sides
//! ([`Item::along`]). It has no collection, and a wheel goes past it.
//!
//! # Pills
//!
//! A scroll with more above or below has a pill there with a chevron, on a strip of its own, before
//! which what is in the scroll fades into the ground, or on none ends. All of the strip is a target
//! ([`Part::Scroll`]).
//!
//! - **A press** goes on by a page, which is what shows between the two pills, less a line, or by less, for
//!   the first row that shows then to show whole.
//! - **One that the user looks at** stays once there is no more, dimmed, with no strip and over what shows
//!   there then, so that one press too many is not of what was under it.
//! - **In another scroll** a scroll's pills are clear of the other's, and no higher. It has none where it goes on
//!   past the other's edge: pressing the other's brings its own into view.
//! - **Where there is no room for two,** a pill takes half of it, even alone, so that none moves as the other
//!   comes. A strip takes a quarter of a low scroll at most, so that half of that is for what is in it.
//! - **At a side** a pill has no strip: it is over what one may want to read, and is of use only to who is at its
//!   scroll, by the gaze or by the keys ([`Layout::attended`]). For who draws the view to fade the others, each
//!   is told apart ([`Pill`]), and stays a target.
//!
//! Empty space below the last thing to see or to press, as a padding, is not more to go on for;
//! but a scroll that goes on for such a thing goes to the end of that space too.
//!
//! # Pages across
//!
//! Cards side by side in one across, so wide that no two show whole at once, are its pages. It goes on until
//! the next one shows whole: by a pill, by an arrow, or as the user swipes there ([`Layout::swipe`]).
//!
//! One that is cut at its side while another shows whole is there to be seen, and dimmed: all of it is the
//! target that the pill there is, and nothing in it can be pressed. What moves the focus into one shows all of
//! that one. The app gives each less room than the scroll has, for the next to show, and a pill to be on that.
//!
//! # What else moves a scroll
//!
//! - **A mouse's wheel** scrolls what is under the pointer, by as much as it turns ([`View::scroll`]).
//! - **The focus:** when a key or the app moves it ([`keys`](crate::keys)), each scroll it is in moves as little
//!   as shows it clear of all their pills, the innermost first.
//! - **A row:** when the app selects another one of a list, or the list first shows, it moves as little as shows
//!   that row, unless the focus is on it.
//! - **What the user looks at** moves nothing.
//! - **More that comes:** a scroll that is to follow its end shows that as more comes, or its start, as in a chat
//!   or a log. It does until the user, or what moves to show the focus or a row, scrolls away from there, and
//!   again once it is back.
//! - **What is above** the item that any scroll is at may change: the scroll stays at that item.
//!
//! # On its way
//!
//! A scroll glides to where it goes, if who draws the view has it do so ([`Kept::glides`]): the shell draws the view
//! again and again meanwhile. So the eye can follow what it read. But one goes at once as it opens, as more comes, and
//! by a wheel or a finger, which is on its way itself: if it glides then, that goes on.
//!
//! - **One that goes on** while it is on its way does so from where it goes to, and is seen to from where it is.
//! - **A press** is on what is seen there, and a key goes by what will show.
//! - **What the user types in** shows at once.
//! - **What a held arrow goes on to** shows by half at least, once it is in sight.
//! - **How long** it takes goes by how far it is: [`GLIDES`] for a page down, and [`GOES`] for less than a
//!   third of one, or across. One down that goes far is at once a page from there.
//!
//! # Collections
//!
//! Of a collection's items, the document may have only a [`Slice`]. It scrolls as if all
//! were here, each as high as those that are on average, with bars where the others will be.
//!
//! Once the items here before or after those that show are fewer than half as many, the app is told which
//! show ([`Kept::report`]), for it to send a slice around them: before the user is past them, and not at each
//! page; and so it is once a scroll follows its edge no more, or again. It is told of the same ones once,
//! whatever it sends, so that a report and the slice it brings cannot follow each other for ever.

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

use s4_protocol::NodeId;

use super::{Before, Inside, Pen, Pill, ROUNDING, View, contains, inset, intersect, raised, shifted, visible};
use crate::{
    Icon, Kept, LINE_HEIGHT, Part, Quad, Rect, Role, SOLID, Target, Way,
    kept::{Scrolled, Seen, Was},
    kinds::CONTROL_LINES,
    layout::{GLIDES, GOES, Item, Layout, Slice, Stands, Surface, What},
    over::Over,
};

/// How wide and how high a pill is, and how far from the edge of its scroll, in lines; and
/// how much of a low scroll it takes at most, with that.
const PILL_WIDTH: f32 = 4.0;
const PILL_HEIGHT: f32 = CONTROL_LINES;
const PILL_GAP: f32 = 0.2;
const PILL_SHARE: f32 = 1.0 / 3.0;
/// One up or down is on a strip: how high that is, in lines, and how much of a low scroll it takes at most; and in how
/// many of those lines what is in the scroll fades out.
const STRIP: f32 = 2.0;
const STRIP_SHARE: f32 = 1.0 / 4.0;
const STRIP_FADES: f32 = 0.6;
/// How far from a pill one looks who may mean it, in lines.
const PILL_NEAR: f32 = 2.0;

/// The bar where an item will be: how high, and how far in, in lines; and how wide, one
/// after another, of the room there is before the pills, so that none is under one.
const BAR_HEIGHT: f32 = 0.5;
const BAR_INDENT: f32 = 1.0;
const BAR_WIDTHS: [f32; 4] = [0.7, 0.95, 0.5, 0.8];

/// How many pixels are more than rounding makes: an item that shows less does not show.
const LEAST: f64 = ROUNDING as f64;
/// The most pixels an item that is not here is taken to be high, and the most items, S4's
/// own ceiling, so that all of them are counted to a pixel.
const HIGHEST: f64 = 65536.0;
const MOST: u64 = 1 << 32;

/// What is right in a scroll, down it, in the panel's pixels before it is scrolled: all
/// there is, or the items of its slice.
struct Rows {
    /// The index of the first here, and how many there are in all.
    start: u64,
    total: u64,
    /// The top of each, and the bottom of the last.
    tops: Vec<f64>,
    end: f64,
    /// How high each of the others is taken to be.
    height: f64,
}

impl Rows {
    fn top(&self) -> f64 {
        self.tops.first().copied().unwrap_or(self.end)
    }

    /// One past the last item here.
    fn next(&self) -> u64 {
        self.start.saturating_add(self.tops.len() as u64)
    }

    /// How high the items before those here are, and those after.
    fn beyond(&self) -> [f64; 2] {
        [self.start, self.total.saturating_sub(self.next())].map(|items| items as f64 * self.height)
    }

    /// The top of the item at `index`.
    fn top_of(&self, index: u64) -> f64 {
        let here = index.checked_sub(self.start).and_then(|at| self.tops.get(usize::try_from(at).ok()?));
        here.copied().unwrap_or_else(|| match index.checked_sub(self.next()) {
            Some(after) => self.end + after as f64 * self.height,
            None => self.top() - self.start.saturating_sub(index) as f64 * self.height,
        })
    }

    /// The index of the item at `y`, or else of the nearest.
    fn at(&self, y: f64) -> u64 {
        let index = if y < self.top() {
            // `as` takes what is out of range to its end.
            self.start.saturating_sub(((self.top() - y) / self.height).ceil() as u64)
        } else if y < self.end {
            self.start.saturating_add(self.tops.partition_point(|&top| top <= y) as u64).saturating_sub(1)
        } else {
            self.next().saturating_add(((y - self.end) / self.height) as u64)
        };
        index.min(self.total.saturating_sub(1))
    }

    /// Whether fewer items than half of those that show, the `first` to the `last`, are here
    /// before them, or after them, and there are more.
    fn end_near(&self, first: u64, last: u64) -> bool {
        let half = last.saturating_sub(first).saturating_add(1).div_ceil(2);
        let before = self.start > 0 && first < self.start.saturating_add(half);
        before || (self.next() < self.total && last.saturating_add(half) >= self.next())
    }

    /// The tops of the items that are not here and show in `from..to`, a `line` apart at
    /// least, and which each is, counted from those here.
    fn waiting(&self, from: f64, to: f64, line: f64) -> impl Iterator<Item = (f64, i64)> {
        let apart = self.height.max(line);
        let [before, after] = self.beyond();
        let sides = [(self.top(), [self.top() - before, self.top()]), (self.end, [self.end, self.end + after])];
        sides.into_iter().flat_map(move |(edge, [least, most])| {
            let first = ((from.max(least) - edge) / apart).floor() as i64;
            let tops = (first..).map(move |nth| (edge + nth as f64 * apart, nth));
            tops.take_while(move |&(top, _)| top + LEAST < to.min(most))
        })
    }
}

impl Layout {
    /// How far each item's scroll is scrolled, by item, from where `kept` says; moved to
    /// show the item `focused` in it, if the focus moved there, or else the row that a list
    /// in it has newly selected. Inner scrolls move first, so that an outer one shows the
    /// item as it shows in them. Keeps in `kept` where they are now. Each is on its way there, or already `there`.
    pub(super) fn offsets(&self, focused: Option<usize>, kept: &mut Kept, there: bool) -> Vec<f64> {
        let (mut offsets, mut new) = (vec![0.0; self.items.len()], Vec::new());
        let (mut moved, focus, mut were) =
            (focused.filter(|_| kept.reveals()), kept.focus(), mem::take(&mut kept.scrolls));
        let mut takes = None;
        for (scroll, item) in self.items.iter().enumerate().rev() {
            // What the focus is beside is to show, for what is beside it to.
            if matches!(item.over, Some(Over::Beside(_))) && moved.is_some_and(|at| (scroll..item.end).contains(&at)) {
                moved = item.parent;
            }
            // A row in what is over the rest is not in what that is in.
            if item.over.is_some() {
                new.retain(|&row| row >= item.end);
            }
            let (What::Scroll, Some(node)) = (&item.what, item.node) else { continue };
            let inside =
                [moved, new.last().copied()].into_iter().flatten().find(|at| (scroll + 1..item.end).contains(at));
            let holds =
                |page: usize, at: usize| self.items.get(page).is_some_and(|card| (page..card.end).contains(&at));
            let page = inside.and_then(|at| self.pages(scroll).into_iter().find(|&(page, _)| holds(page, at)));
            let page = page.map(|(_, rect)| [rect; 2]);
            let shown = page.or_else(|| inside.and_then(|at| self.shown_in(at, scroll, &offsets, kept)));
            let was = were.remove(&node);
            let selected = item.value.and_then(|(_, value)| value).map(|index| index as u64);
            let row = |index| Target { node, part: Part::Item(index) };
            let chosen = selected.filter(|_| was.as_ref().is_none_or(|was| was.selected != selected));
            // The user is where the focus is.
            let chosen = chosen.filter(|&index| focus != Some(row(index)));
            new.extend(chosen.and_then(|index| self.place(row(index))));
            let first = || Scrolled { item: item.slice.map_or(0, |all| all.start), ..Scrolled::default() };
            let leaves = |mut was: Scrolled| {
                if !item.across && shown.is_some() && kept.typing() {
                    (was.away, was.from) = (0.0, None);
                } else if let Some(left) = kept.way_left().filter(|_| shown.is_some() || chosen.is_some()) {
                    was.sets_out(left);
                }
                was
            };
            let was = Scrolled { selected, ..was.map_or_else(first, leaves) };
            let (offset, scrolled) = self.scrolled(scroll, item, was, shown, chosen);
            if scrolled.from.is_some() {
                let [[_, top], [_, bottom]] = item.along(item.rect);
                let is_far = !item.across && scrolled.away.abs() > f64::from(bottom - top) / 3.0;
                takes = takes.max(Some(if is_far { GLIDES } else { GOES }));
            }
            if let Some(at) = offsets.get_mut(scroll) {
                *at = offset;
            }
            kept.scrolls.insert(node, scrolled);
        }
        if let Some(takes) = takes {
            kept.goes(takes);
        }
        let left = kept.way_left().filter(|_| !there).unwrap_or_default();
        for (offset, item) in offsets.iter_mut().zip(&self.items).filter(|(_, item)| item.what == What::Scroll) {
            if let Some(scroll) = item.node.and_then(|node| kept.scrolls.get_mut(&node)) {
                scroll.from = None;
                *offset += f64::from(left) * scroll.away;
            }
        }
        offsets
    }

    /// Where `items[item]` shows in the scroll `items[scroll]` before it is
    /// scrolled, with the pills around it of the scrolls between, and without: moved by
    /// those scrolls, and clipped to them. Not at all if it is over the rest, and so not in
    /// it.
    fn shown_in(&self, item: usize, scroll: usize, offsets: &[f64], kept: &Kept) -> Option<[Rect; 2]> {
        let mut rects = [self.items.get(item)?.rect; 2];
        let mut at = item;
        while let Some(parent) = self.items.get(at)?.parent.filter(|&parent| parent != scroll) {
            let inner = self.items.get(parent)?;
            if inner.over.is_some() {
                return None;
            }
            if inner.what == What::Scroll {
                let (up, clip) = (*offsets.get(parent)? as f32, inner.along(inner.rect));
                let has = |way| inner.node.is_some_and(|node| kept.has_pill(node, way));
                let [above, below] = [Way::Up, Way::Down].map(|way| if has(way) { self.pill(inner) } else { 0.0 });
                let [[[left, top], [right, bottom]], alone] = rects.map(|rect| inner.along(rect));
                rects = [[[left, top - above], [right, bottom + below]], alone];
                rects = rects.map(|rect| inner.along(intersect(shifted(rect, [0.0, up]), clip)));
            }
            at = parent;
        }
        visible(rects[1]).map(|_| rects)
    }

    /// How far the scroll `item`, `items[scroll]`, is scrolled, and what is kept of it,
    /// which `was` kept: moved as little as shows each of `shown`, the last above all, or
    /// else its row newly `chosen`, or as much of it as fits; and within what is in it. It has
    /// where it is `from` only if it goes elsewhere from there.
    fn scrolled(
        &self,
        scroll: usize,
        item: &Item,
        was: Scrolled,
        shown: Option<[Rect; 2]>,
        chosen: Option<u64>,
    ) -> (f64, Scrolled) {
        let [[_, top], [_, bottom]] = item.along(item.rect).map(|at| at.map(f64::from));
        // A page comes to the edge.
        let pill = if self.pages(scroll).is_empty() { self.pill(item) } else { 0.0 };
        let (height, line, pill) = (bottom - top, f64::from(self.line), f64::from(pill));
        let rows = self.rows(scroll, item);
        let row = chosen.map(|at| [rows.top_of(at), rows.top_of(at.saturating_add(1))]);
        let shown = shown.map(|rects| rects.map(|rect| item.along(rect).map(|[_, y]| f64::from(y))));
        let [before, after] = rows.beyond();
        let [shows, all] = self.extent(scroll).map(|end| f64::from(end) + after - bottom);
        let most = if shows > LEAST { all } else { shows };
        // It is at the edge that it follows as long as nothing was past that.
        let mut offset = match item.follows.filter(|&edge| !was.goes(edge)) {
            Some(Way::Up) => -before,
            Some(Way::Down) => most,
            None => rows.top_of(was.item) - rows.top() + was.past,
        };
        let shown = shown.or(row.map(|row| [row; 2]));
        for [from, to] in shown.into_iter().flatten() {
            let [bottom_shows, top_shows] = [to + pill - bottom, from - pill - top];
            offset = offset.max(bottom_shows.min(top_shows)).min(bottom_shows.max(top_shows));
        }
        offset = offset.min(most).max(-before);
        let (first, last) = (rows.at(top + offset + LEAST), rows.at(bottom + offset - LEAST));
        let past = offset - (rows.top_of(first) - rows.top());
        let far = |from: &Was| rows.top_of(from.item) - rows.top() + from.past - offset;
        let from = was.from.filter(|from| far(from).abs() > LEAST);
        // No further than what is in it, and one down no more than a page.
        let page = if item.across { f64::INFINITY } else { height };
        let mut sight = [-page.min(before + offset), page.min((most - offset).max(0.0))];
        // Where it was still on its way, half of what it is to show is in sight.
        if let (Some(was), Some([_, [from, to]])) = (from, shown)
            && was.away != 0.0
        {
            let (half, [least, most]) = ((from + to) / 2.0 - offset, sight);
            sight = [least.max((half + pill - bottom).min(0.0)), most.min((half - pill - top).max(0.0))];
        }
        let away = from.map_or(was.away, |from| far(&from) + from.away).max(sight[0]).min(sight[1]);
        let more = [offset + before > LEAST, shows - offset > LEAST];
        let is = Scrolled { item: first, past, from, away, more, ..was };
        let follow = item.follows.is_some_and(|edge| !is.goes(edge));
        // Until it is told, the app takes it that a scroll follows as it says.
        let known = is.told.as_ref().map_or(item.follows.is_some(), |(told, _)| told.follow);
        let seen = item.slice.filter(|_| height > LEAST && (rows.end_near(first, last) || follow != known));
        let seen = seen.map(|Slice { node, epoch, .. }| Seen { node, epoch, first, last, offset: past / line, follow });
        (offset, Scrolled { seen, ..is })
    }

    /// What is right in the scroll `item`, `items[scroll]`: in one across all of it is one, as such are set
    /// down, and not along it.
    fn rows(&self, scroll: usize, item: &Item) -> Rows {
        if item.across {
            let left = item.content[0][0].into();
            return Rows { start: 0, total: 1, tops: vec![left], end: left, height: LEAST };
        }
        let (mut tops, mut end, mut at) = (Vec::new(), f64::from(item.content[0][1]), scroll + 1);
        while let Some(row) = self.items.get(at).filter(|_| at < item.end) {
            if row.over.is_none() {
                tops.push(f64::from(row.rect[0][1]));
                end = f64::from(row.rect[1][1]);
            }
            at = row.end.max(at + 1);
        }
        let count = tops.len() as u64;
        let (start, total, height) = item.slice.map_or((0, count, 0.0), |all| (all.start, all.total, all.height));
        let height = tops.first().map_or(height.into(), |top| (end - top) / count as f64).clamp(LEAST, HIGHEST);
        Rows { start: start.min(MOST), total: total.min(MOST), tops, end, height }
    }

    /// Whether the collection that the scroll of `list` is of goes on that `way`, past the
    /// items that are here.
    pub(crate) fn is_cut(&self, list: NodeId, way: Way) -> bool {
        let is = |(_, item): &(usize, &Item)| item.slice.is_some() && item.node == Some(list);
        self.items.iter().enumerate().find(is).is_some_and(|(at, item)| {
            let rows = self.rows(at, item);
            match way {
                Way::Up => rows.start > 0,
                Way::Down => rows.next() < rows.total,
            }
        })
    }

    /// The pages of the scroll `items[scroll]`, by index, and where each is laid out: the cards in it, if it goes
    /// across and has two at least, but has no room for two whole.
    fn pages(&self, scroll: usize) -> Vec<(usize, Rect)> {
        let Some(item) = self.items.get(scroll).filter(|item| item.across) else { return Vec::new() };
        let (mut pages, mut at) = (Vec::new(), scroll + 1);
        while let Some(inside) = self.items.get(at).filter(|_| at < item.end) {
            let end = inside.end.max(at + 1);
            let is_card = matches!(&inside.what, What::Box(surface) if surface.stands == Stands::Plate);
            if is_card && inside.over.is_none() {
                pages.push((at, inside.rect));
            }
            let whole = is_card || inside.what == What::Scroll || inside.over.is_some();
            at = if whole { end } else { at + 1 };
        }
        let room = item.rect[1][0] - item.rect[0][0] + LEAST as f32;
        let each_alone = pages
            .windows(2)
            .all(|two| matches!(two, [(_, [[left, _], _]), (_, [_, [right, _]])] if right - left > room));
        if pages.len() > 1 && each_alone { pages } else { Vec::new() }
    }

    /// Those that are cut at a side with the scroll where `kept` has it, while another shows whole: the way to
    /// each, and how far that is for it to show whole.
    fn peeks(&self, scroll: usize, kept: &Kept) -> Vec<(usize, Way, f64)> {
        let Some(item) = self.items.get(scroll) else { return Vec::new() };
        let past = item.node.and_then(|node| kept.scrolls.get(&node)).map_or(0.0, |scroll| scroll.past);
        let along = |rect: Rect| item.along(rect).map(|[_, y]| f64::from(y));
        let ([top, bottom], pages) = (along(item.rect), self.pages(scroll));
        let count = pages.len();
        let cut = |(page, rect)| {
            let [from, to] = along(rect).map(|y| y - past);
            match (top - from, to - bottom) {
                (up, _) if up > LEAST => Some((page, Way::Up, up)),
                (_, down) if down > LEAST => Some((page, Way::Down, down)),
                _ => None,
            }
        };
        let peeks: Vec<_> = pages.into_iter().filter_map(cut).collect();
        if peeks.len() < count { peeks } else { Vec::new() }
    }

    /// The same of all scrolls: the target that each such card is, to press there.
    pub(super) fn peeking(&self, kept: &Kept) -> BTreeMap<usize, Target> {
        let scrolls = self.items.iter().enumerate().filter_map(|(at, item)| Some((at, item.node?)));
        let peeks = scrolls.flat_map(|(at, node)| {
            let target = move |way| Target { node, part: Part::Scroll(way) };
            self.peeks(at, kept).into_iter().map(move |(page, way, _)| (page, target(way)))
        });
        peeks.collect()
    }

    /// How far it is that `way` in `scroll` until the next of its pages shows whole, if one is to.
    pub(crate) fn to_page(&self, kept: &Kept, scroll: NodeId, way: Way) -> Option<f64> {
        let mut peeks = self.peeks(self.place(Target { node: scroll, part: Part::Scroll(way) })?, kept).into_iter();
        let is = |&(_, to, _): &(usize, Way, f64)| to == way;
        let next = if way == Way::Up { peeks.rfind(is) } else { peeks.find(is) };
        next.map(|(.., far)| far)
    }

    /// The bottom of what there is to see or to press in the scroll `items[scroll]`, and of all that
    /// is in it, but for what is clipped inside the scrolls in it. What shows only while it is turned
    /// on, as the ring around the page chosen, counts as it is when it is not.
    fn extent(&self, scroll: usize) -> [f32; 2] {
        let Some(item) = self.items.get(scroll) else { return [0.0; 2] };
        let [[_, top], _] = item.along(item.rect);
        let (mut shows, mut all) = (top, top);
        let mut at = scroll + 1;
        while let Some(inside) = self.items.get(at).filter(|_| at < item.end) {
            if inside.over.is_none() {
                let [_, [_, bottom]] = item.along(inside.rect);
                all = all.max(bottom);
                if inside.press.is_some() || !inside.what.is_room() {
                    shows = shows.max(bottom);
                }
            }
            let whole = inside.what == What::Scroll || inside.over.is_some();
            at = if whole { inside.end.max(at + 1) } else { at + 1 };
        }
        [shows, all]
    }

    /// How much of `scroll` a pill takes, at the top or at the bottom, with its strip.
    fn pill(&self, scroll: &Item) -> f32 {
        let [[_, top], [_, bottom]] = scroll.along(scroll.rect);
        let (lines, share) =
            if scroll.across { (PILL_HEIGHT + 2.0 * PILL_GAP, PILL_SHARE) } else { (STRIP, STRIP_SHARE) };
        (lines * self.line).min((bottom - top) * share)
    }

    /// How far a page of `scroll` goes that `way`: for the first row that shows then to show whole, if that is most
    /// of a page and it does not come to its end.
    pub(crate) fn to_row(&self, kept: &Kept, scroll: &Item, way: Way) -> f64 {
        let page = self.page(scroll);
        let at = scroll.node.and_then(|node| {
            let at = self.place(Target { node, part: Part::Scroll(way) })?;
            Some((at, kept.scrolls.get(&node)?)).filter(|_| !scroll.across)
        });
        let Some((at, is)) = at else { return page };
        let [[_, top], [_, bottom]] = scroll.rect.map(|at| at.map(f64::from));
        let (rows, [shows, _]) = (self.rows(at, scroll), self.extent(at));
        let [before, after] = rows.beyond();
        let past = rows.top_of(is.item) - rows.top() + is.past;
        let first = top + past + f64::from(self.pill(scroll));
        let (left, row) = match way {
            Way::Up => (before + past, rows.at(first - page - LEAST) + 1),
            Way::Down => (f64::from(shows) + after - bottom - past, rows.at(first + page + LEAST)),
        };
        let far = (rows.top_of(row) - first).abs();
        if left > page && far >= page / 2.0 { far.min(page) } else { page }
    }

    /// How far a page of `scroll` goes at the most: by what its pills leave, less a line.
    pub(crate) fn page(&self, scroll: &Item) -> f64 {
        let [[_, top], [_, bottom]] = scroll.along(scroll.rect);
        let height = bottom - top;
        (height - 2.0 * self.pill(scroll) - self.line).max(height * PILL_SHARE).into()
    }

    /// From where to where down the panel the pills up and down of `scroll` are, with the
    /// gaps around them, if it has them, it being in what is `around`.
    fn ends(&self, scroll: &Item, around: &Inside, kept: &Kept) -> [Option<[f32; 2]>; 2] {
        let rect = shifted(scroll.rect, around.gone);
        let [[_, top], [_, bottom]] = scroll.along(rect);
        let [[_, from], [_, to]] = scroll.along(intersect(rect, around.clip));
        let ([[_, least], [_, most]], rounding) = (scroll.along(around.free), LEAST as f32);
        let (first, last, high) = (from.max(least), to.min(most), self.pill(scroll).min(around.pill));
        // It goes on past an edge where a scroll around has its own pill.
        let [above, below] = [top + rounding < from && from < least, to + rounding < bottom && most < to];
        let has = |way| scroll.node.is_some_and(|node| kept.has_pill(node, way)) && first + high < last + rounding;
        let half = high.min((last - first) / 2.0);
        [
            (has(Way::Up) && !above).then_some([first, first + half]),
            (has(Way::Down) && !below).then_some([last - half, last]),
        ]
    }

    /// How what is in `scroll` is drawn, which is in what is `around` and is scrolled by
    /// `offset`.
    pub(super) fn within(&self, scroll: &Item, offset: f32, around: Inside, kept: &Kept) -> Inside {
        let ([up, down], rect) = (self.ends(scroll, &around, kept), shifted(scroll.rect, around.gone));
        let [[free_left, from], [free_right, to]] = scroll.along(around.free);
        let (from, to) = (up.map_or(from, |[_, end]| end), down.map_or(to, |[start, _]| start));
        let [[left, _], [right, _]] = scroll.along(intersect(around.room, rect));
        let [x, y] = around.gone;
        let strip = |way, end: Option<[f32; 2]>| {
            end.filter(|_| !scroll.across && scroll.node.is_some_and(|node| kept.more(node, way)))
        };
        let first = strip(Way::Up, up).map_or(f32::NEG_INFINITY, |[_, end]| end);
        let last = strip(Way::Down, down).map_or(f32::INFINITY, |[start, _]| start);
        let seen = intersect(around.seen, intersect(rect, [[f32::NEG_INFINITY, first], [f32::INFINITY, last]]));
        Inside {
            gone: if scroll.across { [x + offset, y] } else { [x, y + offset] },
            // With no ground to fade into, what is in it ends where a strip begins.
            clip: if around.bare { seen } else { intersect(around.clip, rect) },
            seen,
            // It brings all that is up and down in it, and nothing aside.
            room: scroll.along([[left, f32::NEG_INFINITY], [right, f32::INFINITY]]),
            free: scroll.along([[free_left, from], [free_right, to]]),
            pill: self.pill(scroll).min(around.pill),
            ..around
        }
    }

    /// Draws the bars where the other items will be of the scroll `item`, `items[scroll]`,
    /// `within` it. None once the view is full.
    pub(super) fn bars(&self, scroll: usize, item: &Item, within: Inside, pen: &mut Pen) -> Option<()> {
        let rows = self.rows(scroll, item);
        let (line, up) = (f64::from(self.line), f64::from(within.gone[1]));
        let (left, high) = (item.content[0][0] + BAR_INDENT * self.line, BAR_HEIGHT * self.line);
        let [[clip_left, _], [clip_right, _]] = within.clip;
        let room = ((clip_left + clip_right - PILL_WIDTH * self.line) / 2.0 - left).max(self.line);
        let above = (rows.height.max(line) - f64::from(high)) / 2.0;
        let [from, to] = within.clip.map(|[_, y]| f64::from(y) + up);
        for (top, nth) in rows.waiting(from, to, line) {
            let share = BAR_WIDTHS.get(nth.rem_euclid(BAR_WIDTHS.len() as i64) as usize).copied().unwrap_or_default();
            let top = (top + above - up) as f32;
            let bar = [[left, top], [left + share * room, top + high]];
            let surface = Surface { fill: Some(Role::Line), radius: high, ..Surface::default() };
            pen.surface(bar, &surface, within.ground, false)?;
        }
        Some(())
    }

    /// The scrolls that the user is at in `view`, drawn of this layout: those they look `at`, or near a
    /// pill at a side of, and if they go by the keys, those the focus is in; but none under what is open.
    pub fn attended(&self, view: &View, kept: &Kept, at: Option<[f32; 2]>) -> BTreeSet<NodeId> {
        let reach = PILL_NEAR * self.line;
        let focus = kept.focus().filter(|_| kept.by_keys).and_then(|focus| self.place(focus));
        let around: Vec<_> = focus.into_iter().flat_map(|at| self.around(at)).filter_map(|item| item.node).collect();
        let mut attended = BTreeSet::new();
        for level in &view.levels {
            let looks = |rect: Rect| at.is_some_and(|at| contains(&rect, at));
            let near = |node| level.pills.iter().any(|pill| pill.scroll == node && looks(inset(pill.rect, -reach)));
            let scrolls =
                level.scrolls.iter().filter(|&&(rect, node, _)| looks(rect) || near(node) || around.contains(&node));
            attended.extend(scrolls.map(|&(_, node, _)| node));
        }
        attended
    }

    /// Draws the pills of `scroll`, over all that is `within` it, it being in what is
    /// `around`. None if there are too many.
    pub(super) fn pills(
        &self,
        scroll: &Item,
        within: Inside,
        around: Inside,
        pen: &mut Pen,
        view: &mut View,
        kept: &Kept,
    ) -> Option<()> {
        let shows = intersect(around.clip, shifted(scroll.rect, around.gone));
        pen.clip = shows;
        let (Some(node), line) = (scroll.node, self.line) else { return Some(()) };
        let [[left, _], [right, _]] = scroll.along(shows);
        let (middle, half) = ((left + right) / 2.0, (PILL_WIDTH * line).min(right - left) / 2.0);
        let icons =
            if scroll.across { [Icon::ChevronLeft, Icon::ChevronRight] } else { [Icon::ChevronUp, Icon::ChevronDown] };
        let ways = [Way::Up, Way::Down].into_iter().zip(icons);
        for ((way, icon), end) in ways.zip(self.ends(scroll, &around, kept)) {
            let Some([top, bottom]) = end else { continue };
            let target = Target { node, part: Part::Scroll(way) };
            let high = bottom - top;
            let (more, focused) = (kept.more(node, way), kept.focus() == Some(target));
            let gaps = match (scroll.across, way) {
                (true, _) => [PILL_GAP / (PILL_HEIGHT + 2.0 * PILL_GAP); 2],
                (false, Way::Up) => [PILL_GAP / STRIP, STRIP_FADES / STRIP],
                (false, Way::Down) => [STRIP_FADES / STRIP, PILL_GAP / STRIP],
            };
            let [from, to] = [top + gaps[0] * high, bottom - gaps[1] * high];
            let rect = scroll.along([[middle - half, from], [middle + half, to]]);
            let strip = [[left, top], [right, bottom]];
            // One with no more that way is over what shows, and leaves all of that free but for itself.
            let hit = if scroll.across || !more { rect } else { strip };
            let before = Before::now(pen, view);
            // Dimmed as a disabled button is.
            let (fill, border, role) =
                if more { (Role::Raised, Some(Role::Muted), Role::Text) } else { (Role::Surface, None, Role::Faint) };
            let surface = Surface { fill: Some(fill), border, radius: high, ..Surface::default() };
            let at = scroll.along([[middle, (from + to) / 2.0]; 2]);
            let icon_at = inset(at, -(line / LINE_HEIGHT).min(to - from) / 2.0);
            pen.all_ink = true;
            let mut draw = || {
                if more && !scroll.across && !within.bare {
                    let [fades, full] = match way {
                        Way::Up => [[[left, to], [right, bottom]], [[left, top], [right, to]]],
                        Way::Down => [[[left, top], [right, from]], [[left, from], [right, bottom]]],
                    };
                    pen.fades(fades, within.ground, way == Way::Down)?;
                    pen.mark(Quad::new(full, SOLID, pen.color(within.ground)))?;
                }
                let raised = pen.rise(raised::pill(rect, target, around, focused, kept), Some((rect, high)));
                pen.surface(rect, &surface, within.ground, focused && kept.rings_focus())?;
                pen.mark(Quad::new(icon_at, icon.uv(), pen.color(role)))?;
                pen.risen(raised);
                Some(())
            };
            let drawn = draw();
            pen.all_ink = false;
            if drawn.is_none() {
                before.restore(pen, view);
                return None;
            }
            let ink = before.ink..pen.level.ink.len();
            // Its first quad is that of its edge: the shade and the focus's ring are before it.
            let edge = pen.color(border.unwrap_or(fill));
            let first = pen.level.ink.iter().skip(ink.start).position(|quad| quad.color == edge).unwrap_or_default();
            if scroll.across {
                pen.level.pills.push(Pill { scroll: node, ink, around: first, rect });
            }
            let shown = visible(intersect(hit, intersect(shows, around.seen)));
            pen.level.hits.extend(shown.map(|rect| (rect, Some(target))));
            view.targets.push((target, shown));
            view.volumes.retain(|&(_, volume)| visible(intersect(volume, hit)).is_none());
        }
        Some(())
    }
}

#[cfg(test)]
mod tests;
