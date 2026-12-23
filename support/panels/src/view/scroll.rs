//! How a view's scrolls scroll, all of them down.
//!
//! A scroll with more above or below has a pill there with a chevron, over what it shows,
//! as a target ([`Part::Up`], [`Part::Down`]): pressing it goes on by a page, which is what
//! shows between the two pills, less a line. The pill with the focus stays once there is no
//! more, dimmed, so that one press too many is not of what was under it.
//!
//! When the focus moves, each scroll it is in moves as little as shows it clear of the
//! pills, the innermost first; when the row a list has selected changes, or a scroll first
//! shows, as little as shows that row.
//!
//! Of a collection's items, the document may have only a [`Slice`]. It scrolls as if all
//! were here, each as high as those that are on average, with bars where the others will
//! be; and it stays at the item it is at as the slice moves. Once the items here before or
//! after those that show are fewer than half as many, the app is told which show
//! ([`Kept::report`]), for it to send a slice around them: before the user is past them, and
//! not at each page. It is told of the same ones once, whatever it sends, so that a slice
//! does not bring a report, and that a slice, for ever.

use std::collections::BTreeMap;

use s4_protocol::NodeId;

use super::{Before, Pen, View, inset, intersect, moved, visible};
use crate::{
    Icon, Kept, LINE_HEIGHT, Part, Quad, Rect, Role, Target,
    kept::{Scrolled, Seen},
    layout::{Layout, Slice, Surface, What},
};

/// How wide and how high a pill is, and how far from the edge of its scroll, in lines; and
/// how much of a low scroll it takes at most, with that.
const WIDE: f32 = 4.0;
const HIGH: f32 = 1.4;
const OFF: f32 = 0.2;
const SHARE: f32 = 1.0 / 3.0;

/// The bar where an item will be: how high, and how far in, in lines, and how wide, of its
/// scroll, one item after another.
const BAR: f32 = 0.5;
const INDENT: f32 = 1.0;
const WIDTHS: [f32; 4] = [0.4, 0.55, 0.3, 0.45];

/// How many pixels are more than rounding makes: an item that shows less does not show.
const LEAST: f64 = 1.0;
/// The most pixels an item that is not here is taken to be high, and the most items, S4's
/// own ceiling, so that all of them are counted to a pixel.
const HIGHEST: f64 = 65536.0;
const MOST: u64 = 1 << 32;

/// The items of a slice down their scroll, in the panel's pixels before it is scrolled.
struct Rows {
    slice: Slice,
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
        self.slice.start.saturating_add(self.tops.len() as u64)
    }

    /// How high the items before those here are, and those after.
    fn beyond(&self) -> [f64; 2] {
        [self.slice.start, self.slice.total.saturating_sub(self.next())].map(|items| items as f64 * self.height)
    }

    /// The top of the item at `index`.
    fn top_of(&self, index: u64) -> f64 {
        let here = index.checked_sub(self.slice.start).and_then(|at| self.tops.get(usize::try_from(at).ok()?));
        here.copied().unwrap_or_else(|| match index.checked_sub(self.next()) {
            Some(after) => self.end + after as f64 * self.height,
            None => self.top() - self.slice.start.saturating_sub(index) as f64 * self.height,
        })
    }

    /// The index of the item at `y`, or else of the nearest.
    fn at(&self, y: f64) -> u64 {
        let index = if y < self.top() {
            // `as` takes what is out of range to its end.
            self.slice.start.saturating_sub(((self.top() - y) / self.height).ceil() as u64)
        } else if y < self.end {
            self.slice.start.saturating_add(self.tops.partition_point(|&top| top <= y) as u64).saturating_sub(1)
        } else {
            self.next().saturating_add(((y - self.end) / self.height) as u64)
        };
        index.min(self.slice.total.saturating_sub(1))
    }

    /// Whether fewer items than half of those that show, the `first` to the `last`, are here
    /// before them, or after them, and there are more.
    fn end_near(&self, first: u64, last: u64) -> bool {
        let half = last.saturating_sub(first).saturating_add(1).div_ceil(2);
        let before = self.slice.start > 0 && first < self.slice.start.saturating_add(half);
        before || (self.next() < self.slice.total && last.saturating_add(half) >= self.next())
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

/// A scroll as it is drawn: its item, and one past the last in it; what is left of its rect
/// by what it is in, how far up what is in it is moved, and what is behind it.
pub(super) struct Open {
    pub scroll: usize,
    pub end: usize,
    pub shows: Rect,
    pub up: f32,
    pub ground: Role,
}

impl Layout {
    /// How far each item's scroll is scrolled, by item, from where `scrolls` says; moved to
    /// show the item `focused` in it, or else the row that a list in it has newly selected.
    /// Inner scrolls move first, so that an outer one shows the item as it shows in them.
    /// Keeps in `scrolls` where they are now.
    pub(super) fn offsets(&self, focused: Option<usize>, scrolls: &mut BTreeMap<NodeId, Scrolled>) -> Vec<f64> {
        let mut offsets = vec![0.0; self.items.len()];
        let mut kept = BTreeMap::new();
        let mut new = None;
        for (scroll, item) in self.items.iter().enumerate().rev() {
            let (What::Scroll, Some(node)) = (&item.what, item.node) else { continue };
            let inside = [focused, new].into_iter().flatten().find(|at| (scroll + 1..item.end).contains(at));
            let shown = inside.and_then(|at| self.shown_in(at, scroll, &offsets));
            let was = scrolls.remove(&node);
            let selected = was.as_ref().and_then(|was| was.selected);
            let (offset, scrolled) = self.scrolled(scroll, was, shown);
            if let Some(index) = scrolled.selected.filter(|_| scrolled.selected != selected) {
                new = self.place(Target { node, part: Part::Item(index) }).or(new);
            }
            if let Some(at) = offsets.get_mut(scroll) {
                *at = offset;
            }
            kept.insert(node, scrolled);
        }
        *scrolls = kept;
        offsets
    }

    /// Where `items[item]` shows in the scroll `items[scroll]` before it is
    /// scrolled: moved by the scrolls between, and clipped to them.
    fn shown_in(&self, item: usize, scroll: usize, offsets: &[f64]) -> Option<Rect> {
        let mut rect = self.items.get(item)?.rect;
        let mut at = item;
        while let Some(parent) = self.items.get(at)?.parent.filter(|&parent| parent != scroll) {
            let inner = self.items.get(parent)?;
            if inner.what == What::Scroll {
                rect = intersect(moved(rect, *offsets.get(parent)? as f32), inner.rect);
            }
            at = parent;
        }
        visible(rect)
    }

    /// How far the scroll `items[scroll]` is scrolled, and what is kept of it, which `was`
    /// kept: moved as little as shows `shown`, or else the row it has selected, if that is
    /// another, or as much of it as fits; and within what is in it.
    fn scrolled(&self, scroll: usize, was: Option<Scrolled>, shown: Option<Rect>) -> (f64, Scrolled) {
        let Some(item) = self.items.get(scroll) else { return Default::default() };
        let [[_, top], [_, bottom]] = item.rect.map(|at| at.map(f64::from));
        let (height, line, pill) = (bottom - top, f64::from(self.line), f64::from(self.pill(item.rect)));
        let rows = self.rows(scroll);
        let selected = item.value.and_then(|(_, value)| value).map(|index| index as u64);
        let new = selected.filter(|_| was.as_ref().is_none_or(|was| was.selected != selected));
        let row = rows.as_ref().zip(new).map(|(rows, at)| [rows.top_of(at), rows.top_of(at.saturating_add(1))]);
        let shown = shown.map(|[[_, from], [_, to]]| [from, to].map(f64::from)).or(row);
        let kept =
            was.unwrap_or_else(|| Scrolled { item: item.slice.map_or(0, |rows| rows.start), ..Default::default() });
        let from_top = |item| rows.as_ref().map_or(0.0, |rows| rows.top_of(item) - rows.top());
        let mut offset = from_top(kept.item) + kept.past;
        if let Some([from, to]) = shown {
            let [bottom_shows, top_shows] = [to + pill - bottom, from - pill - top];
            offset = offset.max(bottom_shows.min(top_shows)).min(bottom_shows.max(top_shows));
        }
        let [before, after] = rows.as_ref().map_or([0.0; 2], Rows::beyond);
        let most = f64::from(self.extent(scroll)) + after - bottom;
        offset = offset.min(most).max(-before);
        let first = rows.as_ref().map_or(0, |rows| rows.at(top + offset + LEAST));
        let past = offset - from_top(first);
        let seen = rows.as_ref().filter(|_| height > LEAST).and_then(|rows| {
            let (last, Slice { node, epoch, .. }) = (rows.at(bottom + offset - LEAST), rows.slice);
            rows.end_near(first, last).then_some(Seen { node, first, last, epoch, past: past / line })
        });
        let page = (height - 2.0 * pill - line).max(height * f64::from(SHARE));
        let more = [offset + before > LEAST, most - offset > LEAST];
        (offset, Scrolled { item: first, past, selected, more, page, seen, ..kept })
    }

    /// The items here of the collection the scroll `items[scroll]` is of, if it is of one.
    fn rows(&self, scroll: usize) -> Option<Rows> {
        let item = self.items.get(scroll)?;
        let slice =
            item.slice.map(|rows| Slice { start: rows.start.min(MOST), total: rows.total.min(MOST), ..rows })?;
        let (mut tops, mut end, mut at) = (Vec::new(), f64::from(item.content[0][1]), scroll + 1);
        while let Some(row) = self.items.get(at).filter(|_| at < item.end) {
            tops.push(f64::from(row.rect[0][1]));
            end = f64::from(row.rect[1][1]);
            at = row.end.max(at + 1);
        }
        let height = tops.first().map_or(slice.height.into(), |top| (end - top) / tops.len() as f64);
        Some(Rows { slice, tops, end, height: height.clamp(LEAST, HIGHEST) })
    }

    /// The bottom of what is in the scroll `items[scroll]`, but for what is clipped
    /// inside the scrolls in it.
    fn extent(&self, scroll: usize) -> f32 {
        let Some(item) = self.items.get(scroll) else { return 0.0 };
        let [_, [_, mut bottom]] = item.rect;
        let mut at = scroll + 1;
        while let Some(inside) = self.items.get(at).filter(|_| at < item.end) {
            let [_, [_, below]] = inside.rect;
            bottom = bottom.max(below);
            at = if inside.what == What::Scroll { inside.end.max(at + 1) } else { at + 1 };
        }
        bottom
    }

    /// How much of the scroll at `rect` a pill takes, at the top or at the bottom.
    fn pill(&self, [[_, top], [_, bottom]]: Rect) -> f32 {
        ((HIGH + 2.0 * OFF) * self.line).min((bottom - top) * SHARE)
    }

    /// Draws what comes after all that is in a scroll: the bars where its other items will
    /// be, and its pills, over it all. None once the view is full.
    pub(super) fn close(&self, scroll: &Open, pen: &mut Pen, view: &mut View, kept: &Kept) -> Option<()> {
        if visible(scroll.shows).is_none() {
            return Some(());
        }
        pen.clip = scroll.shows;
        self.bars(scroll, pen)?;
        self.pills(scroll, pen, view, kept)
    }

    fn bars(&self, &Open { scroll, shows, up, ground, .. }: &Open, pen: &mut Pen) -> Option<()> {
        let (Some(item), Some(rows)) = (self.items.get(scroll), self.rows(scroll)) else { return Some(()) };
        let ([[left, _], [right, _]], line, up) = (item.content, f64::from(self.line), f64::from(up));
        let high = BAR * self.line;
        let above = (rows.height.max(line) - f64::from(high)) / 2.0;
        let [from, to] = shows.map(|[_, y]| f64::from(y) + up);
        for (top, nth) in rows.waiting(from, to, line) {
            let share = WIDTHS.get(nth.rem_euclid(WIDTHS.len() as i64) as usize).copied().unwrap_or_default();
            let corner = [left + INDENT * self.line, (top + above - up) as f32];
            let bar = [corner, [corner[0] + share * (right - left), corner[1] + high]];
            pen.surface(bar, &Surface { fill: Some(Role::Raised), border: None, radius: high }, ground, false)?;
        }
        Some(())
    }

    fn pills(&self, scroll: &Open, pen: &mut Pen, view: &mut View, kept: &Kept) -> Option<()> {
        let &Open { scroll, end, shows, ground, .. } = scroll;
        let item = self.items.get(scroll)?;
        let (node, [[left, top], [right, bottom]], line) = (item.node?, shows, self.line);
        let high = self.pill(item.rect);
        let (off, half) = (high * OFF / (HIGH + 2.0 * OFF), (WIDE * line).min(right - left) / 2.0);
        let middle = (left + right) / 2.0;
        for (part, icon, top) in
            [(Part::Up, Icon::ChevronUp, top), (Part::Down, Icon::ChevronDown, (bottom - high).max(top))]
        {
            let target = Target { node, part };
            let (more, focused) = (kept.more(target), kept.focus() == Some(target));
            if !more && !focused {
                continue;
            }
            let before = Before::now(end, pen, view);
            let rect = [[middle - half, top + off], [middle + half, top + high - off]];
            let surface = Surface { fill: Some(Role::Raised), border: more.then_some(Role::Border), radius: high };
            let role = if more { Role::Text } else { Role::Faint };
            let icon_at = inset([[middle, top + high / 2.0]; 2], -(line / LINE_HEIGHT).min(high - 2.0 * off) / 2.0);
            let drawn = pen
                .surface(rect, &surface, ground, focused)
                .and_then(|()| pen.mark(Quad { rect: icon_at, uv: icon.uv(), color: role.color() }));
            if drawn.is_none() {
                before.restore(pen, view);
                return None;
            }
            let shown = visible(intersect(rect, shows));
            pen.level.hits.extend(shown.map(|rect| (rect, Some(target))));
            view.targets.push((target, shown));
            view.volumes.retain(|&(_, volume)| visible(intersect(volume, rect)).is_none());
        }
        Some(())
    }
}

#[cfg(test)]
mod tests;
