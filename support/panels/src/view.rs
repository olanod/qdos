//! A [`Layout`] drawn: quads in the panel's pixels, and where its targets and
//! scrolls show. The shell draws a layout again when it, the focus or a scroll
//! changes.
//!
//! Drawn as themselves: `s4.column`, `s4.row`, `s4.text`, `s4.button`, `s4.scroll` (a
//! column clipped to its box) and `s4.listbox`, a list of rows with a mark on the
//! selected one. Any other widget is a column of its kind, faint, its text, if it has
//! one, and what is in it. Text is plain: a link is not followable, and a heading is
//! an `s4.text` in a `header` or `title` slot, set larger. A button's variant, and
//! whether it is selected or expanded, are not shown. A `spatial.volume` draws
//! nothing here: its rect is where the shell draws its boxes, in 3D, if all of it
//! shows ([`View::volumes`]).
//!
//! Content is clipped to the panel and to the scrolls it is in, and only what shows
//! is made. The shell keeps from one drawing to the next how far each scroll is
//! scrolled ([`Scrolls`]), which the user may change. When the focus changes, each
//! scroll it is in moves as little as shows it, the innermost first; when a list's
//! selected row changes, or a scroll first shows, as little as shows that row. At
//! most [`max_quads`] are drawn, in painter's order, covering at most
//! `MAX_PANELS_FILLED` times the panel's area, and the work stops there: a text
//! shows as far as it fits, a button or a row whole or not at all. Text is walked
//! up to the clip's right, so a drawing walks at most the layout's text,
//! `MAX_TEXT` bytes. A target shows where it is drawn, and a point finds what is
//! drawn on top there.

use std::collections::BTreeMap;

use s4_protocol::NodeId;

use crate::{
    Color, DISC, Quad, Rect, SOLID,
    layout::{Item, Layout, TEXT, Target, Text, What},
    quads,
};

/// How many times its panel's area a view's quads cover at most, in all, so that
/// a hostile document cannot have the GPU fill the panel hundreds of times. A
/// panel full of text and buttons, one focused, covers it less than twice: its
/// background, the glyphs' quads, larger than their cells, and the buttons' boxes.
const MAX_PANELS_FILLED: f32 = 6.0;

/// A panel's background, dim, as the glasses add light.
pub const PANEL: Color = [24, 26, 32, 255];
/// The colours of buttons, and of focus, the reticle's yellow.
const BUTTON: Color = [64, 70, 86, 255];
const DISABLED: Color = [36, 38, 44, 255];
const FOCUS: Color = [255, 217, 51, 255];
/// How wide the focus's outline is, in pixels, and the selected mark, in ems.
const OUTLINE: f32 = 2.0;
const MARK: f32 = 0.4;

/// What the shell keeps from one drawing of a panel to the next: how far each of
/// its scrolls is scrolled, and the row of a list selected in it, by node; and the
/// focus it was drawn with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scrolls {
    scrolls: BTreeMap<NodeId, Scrolled>,
    focus: Option<Target>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Scrolled {
    /// In pixels, down.
    offset: f32,
    selected: Option<u64>,
}

impl Scrolls {
    /// Scrolls the scroll `node` `by` pixels, down if more than 0. The next drawing
    /// keeps it within what is in the scroll.
    pub fn scroll(&mut self, node: NodeId, by: f32) {
        if let Some(scrolled) = self.scrolls.get_mut(&node).filter(|_| by.is_finite()) {
            scrolled.offset = (scrolled.offset + by).max(0.0);
        }
    }
}

/// A layout drawn.
#[derive(Debug, Default)]
pub struct View {
    quads: Vec<Quad>,
    /// What is left to draw: quads, and their area in pixels.
    quads_left: usize,
    area_left: f32,
    /// Every target, in the order of the tree, and where it shows, if it does.
    targets: Vec<(Target, Option<Rect>)>,
    /// What is under a point, in painter's order: targets, and the disabled
    /// buttons that cover them.
    hits: Vec<(Rect, Option<Target>)>,
    /// The scrolls that show, and where.
    scrolls: Vec<(NodeId, Rect)>,
    /// The volumes that show whole, and where.
    volumes: Vec<(NodeId, Rect)>,
    cut: bool,
}

impl View {
    /// The quads, in the panel's pixels, in painter's order.
    pub fn quads(&self) -> &[Quad] {
        &self.quads
    }

    /// Every target, in the order of the tree, and where it shows, if it does: for
    /// a user's moves from one to the next.
    pub fn targets(&self) -> &[(Target, Option<Rect>)] {
        &self.targets
    }

    /// The target that shows at `point`, in the panel's pixels, if any.
    pub fn target(&self, point: [f32; 2]) -> Option<Target> {
        self.hits.iter().rev().find(|(rect, _)| contains(rect, point)).and_then(|&(_, target)| target)
    }

    /// The scrolls that show, in the order of the tree, and where: for a user to
    /// scroll one ([`Scrolls::scroll`]).
    pub fn scrolls(&self) -> &[(NodeId, Rect)] {
        &self.scrolls
    }

    /// The volumes whose rects show whole, not cut by the panel or a scroll, in
    /// the order of the tree, and where: for the shell to draw their boxes. One
    /// that shows in part has none, as one scrolled out; one that is empty, or
    /// that the panel cuts, not a scroll, is left out ([`View::cut`]).
    pub fn volumes(&self) -> &[(NodeId, Rect)] {
        &self.volumes
    }

    /// Whether anything was left out: a text cut, an item starved in the layout,
    /// or what did not fit in [`max_quads`] or `MAX_PANELS_FILLED`. The chrome may
    /// say so.
    pub fn cut(&self) -> bool {
        self.cut
    }

    /// Draws `item`, its box at `rect` and inside its padding `content`, clipped to
    /// `clip`. None once the view is full.
    fn draw(&mut self, item: &Item, rect: Rect, content: Rect, clip: Rect, focused: bool) -> Option<()> {
        let [[left, _], _] = rect;
        let [[content_left, content_top], [_, content_bottom]] = content;
        match &item.what {
            What::Box | What::Scroll | What::Volume => {}
            What::Text(text) => self.text(text, content[0], clip)?,
            What::Button { label, enabled } => {
                self.outlined(rect, if *enabled { BUTTON } else { DISABLED }, focused, clip)?;
                let lines = label.lines.len() as f32;
                let label_top = (content_top + content_bottom - lines * label.line_height()) / 2.0;
                self.text(label, [content_left, label_top], clip)?;
            }
            What::Row { text, selected, .. } => {
                if focused {
                    self.outlined(rect, PANEL, true, clip)?;
                }
                if *selected {
                    let [x, y] = [(left + content_left) / 2.0, content_top + text.line_height() / 2.0];
                    let radius = MARK * text.size / 2.0;
                    let mark = [[x - radius, y - radius], [x + radius, y + radius]];
                    self.push(Quad { rect: mark, uv: DISC, color: TEXT }, clip)?;
                }
                self.text(text, content[0], clip)?;
            }
        }
        Some(())
    }

    /// Draws `text`'s lines from `[left, top]`, clipped to `clip`: only the lines
    /// and glyphs in the clip are made, walked up to its right. None once the view
    /// is full.
    fn text(&mut self, text: &Text, [left, top]: [f32; 2], clip: Rect) -> Option<()> {
        let [[_, clip_top], [clip_right, clip_bottom]] = clip;
        let line_height = text.line_height();
        // The first line in the clip; `as` takes what is not a number to 0.
        let first = ((clip_top - top) / line_height).floor().max(0.0) as usize;
        for (line, at) in (first..).map_while(|line| text.line(line).map(|at| (line, at))) {
            let line_top = top + line as f32 * line_height;
            if line_top >= clip_bottom {
                break;
            }
            let glyphs = quads(at, text.size, [left, line_top], text.color);
            for glyph in glyphs.take_while(|&Quad { rect: [[glyph_left, _], _], .. }| glyph_left < clip_right) {
                self.push(glyph, clip)?;
            }
        }
        Some(())
    }

    /// Draws `rect` filled, and if `focused`, in the focus's outline.
    fn outlined(&mut self, rect: Rect, fill: Color, focused: bool, clip: Rect) -> Option<()> {
        if !focused {
            return self.solid(rect, fill, clip);
        }
        self.solid(rect, FOCUS, clip)?;
        let [[left, top], [right, bottom]] = rect;
        self.solid([[left + OUTLINE, top + OUTLINE], [right - OUTLINE, bottom - OUTLINE]], fill, clip)
    }

    fn solid(&mut self, rect: Rect, color: Color, clip: Rect) -> Option<()> {
        self.push(Quad { rect, uv: SOLID, color }, clip)
    }

    /// Adds `quad` clipped to `clip`, if any of it shows. None once the view is
    /// full: of quads, or of the area they cover.
    fn push(&mut self, quad: Quad, clip: Rect) -> Option<()> {
        let Some(quad) = clipped(quad, clip) else { return Some(()) };
        let [[left, top], [right, bottom]] = quad.rect;
        self.quads_left = self.quads_left.checked_sub(1)?;
        self.area_left -= (right - left) * (bottom - top);
        if self.area_left < 0.0 {
            return None;
        }
        self.quads.push(quad);
        Some(())
    }
}

impl Layout {
    /// Draws the layout with `focus` on a target, its scrolls as far as `scrolls`
    /// says, moved to show the focus if it changed, or a list's selected row if
    /// that did, and keeps in `scrolls` how far they are now.
    pub fn draw(&self, focus: Option<Target>, scrolls: &mut Scrolls) -> View {
        let panel = self.panel;
        let [[left, top], [right, bottom]] = panel;
        let mut view = View {
            quads_left: self.max_quads,
            area_left: MAX_PANELS_FILLED * (right - left) * (bottom - top),
            cut: self.cut > 0 || self.starved > 0,
            ..View::default()
        };
        let focused = focus.and_then(|focus| self.items.iter().position(|item| Target::of(item) == Some(focus)));
        let offsets = self.offsets(focused.filter(|_| scrolls.focus != focus), scrolls);
        scrolls.focus = focus;
        let mut full = visible(panel).is_none() || view.solid(panel, PANEL, panel).is_none();
        // How far up each item's children are moved, the clip they are in, and
        // whether in a scroll.
        let mut inside: Vec<(f32, Rect, bool)> = Vec::with_capacity(self.items.len());
        for (i, item) in self.items.iter().enumerate() {
            let (up, clip, scrolled) =
                item.parent.and_then(|parent| inside.get(parent)).copied().unwrap_or((0.0, panel, false));
            let [rect, content] = [item.rect, item.content].map(|rect| moved(rect, up));
            let target = Target::of(item);
            let mut shown = None;
            if !item.starved && visible(intersect(ink(item, rect, content), clip)).is_some() {
                let drawn_to = view.quads.len();
                if full {
                    view.cut = true;
                } else if view.draw(item, rect, content, clip, focused == Some(i)).is_some() {
                    shown = visible(intersect(rect, clip));
                } else {
                    // A text shows as far as it fits; a button or a row whole.
                    if !matches!(item.what, What::Text(_)) {
                        view.quads.truncate(drawn_to);
                    }
                    (full, view.cut) = (true, true);
                }
            }
            if let Some(rect) = shown.filter(|_| target.is_some() || matches!(item.what, What::Button { .. })) {
                view.hits.push((rect, target));
            }
            if let Some(target) = target {
                view.targets.push((target, shown));
            }
            inside.push(match (&item.what, item.node) {
                (What::Volume, Some(node)) => {
                    if !item.starved && visible(rect).is_some_and(|rect| intersect(rect, clip) == rect) {
                        view.volumes.push((node, rect));
                    } else if !scrolled || visible(rect).is_none() {
                        // Cut by the panel rather than scrolled, or empty.
                        view.cut = true;
                    }
                    (up, clip, scrolled)
                }
                (What::Scroll, Some(node)) => {
                    if let Some(rect) = visible(intersect(rect, clip)).filter(|_| !item.starved) {
                        view.scrolls.push((node, rect));
                    }
                    (up + offsets.get(i).copied().unwrap_or_default(), intersect(clip, rect), true)
                }
                _ => (up, clip, scrolled),
            });
        }
        view
    }

    /// How far each item's scroll is scrolled, by item, from where `scrolls` says;
    /// moved to show the item `reveal` in it, or else the selected row in it if
    /// that changed. Inner scrolls move first, so that an outer one shows the item
    /// as it shows in them. Keeps in `scrolls` how far they are now.
    fn offsets(&self, reveal: Option<usize>, scrolls: &mut Scrolls) -> Vec<f32> {
        let mut offsets = vec![0.0; self.items.len()];
        let mut kept = BTreeMap::new();
        for (scroll, item) in self.items.iter().enumerate().rev() {
            let (What::Scroll, Some(node)) = (&item.what, item.node) else { continue };
            let range = scroll + 1..item.end;
            let was = scrolls.scrolls.get(&node).copied();
            let mut rows = self.items.get(range.clone()).unwrap_or_default().iter().enumerate();
            let row = rows.find_map(|(i, item)| match item.what {
                What::Row { index, selected: true, .. } => Some((range.start + i, index)),
                _ => None,
            });
            let changed = |(_, index): &(usize, u64)| was.is_none_or(|was| was.selected != Some(*index));
            let anchor = reveal.filter(|item| range.contains(item)).or(row.filter(changed).map(|(item, _)| item));
            let shown = anchor.and_then(|anchor| self.shown_in(anchor, scroll, &offsets));
            let offset = self.scrolled(scroll, was.map_or(0.0, |was| was.offset), shown);
            if let Some(at) = offsets.get_mut(scroll) {
                *at = offset;
            }
            kept.insert(node, Scrolled { offset, selected: row.map(|(_, index)| index) });
        }
        scrolls.scrolls = kept;
        offsets
    }

    /// Where `items[item]` shows in the scroll `items[scroll]` before it is
    /// scrolled: moved by the scrolls between, and clipped to them.
    fn shown_in(&self, item: usize, scroll: usize, offsets: &[f32]) -> Option<Rect> {
        let mut rect = self.items.get(item)?.rect;
        let mut at = item;
        while let Some(parent) = self.items.get(at)?.parent.filter(|&parent| parent != scroll) {
            let inner = self.items.get(parent)?;
            if inner.what == What::Scroll {
                rect = intersect(moved(rect, *offsets.get(parent)?), inner.rect);
            }
            at = parent;
        }
        visible(rect)
    }

    /// How far the scroll `items[scroll]` is scrolled from `was`: as little as
    /// shows `shown`, if anything, or as much of it as fits if it is taller than
    /// the scroll; and within what is in it.
    fn scrolled(&self, scroll: usize, was: f32, shown: Option<Rect>) -> f32 {
        let Some(item) = self.items.get(scroll) else { return 0.0 };
        let [[_, top], [_, bottom]] = item.rect;
        let height = bottom - top;
        let mut offset = was;
        if let Some([[_, from], [_, to]]) = shown {
            let [bottom_shows, top_shows] = [to - top - height, from - top];
            offset = offset.max(bottom_shows.min(top_shows)).min(bottom_shows.max(top_shows));
        }
        offset.min(self.extent(scroll) - top - height).max(0.0)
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
}

/// Where `item`, its box at `rect` and inside its padding `content`, may draw: its
/// box, and its text, which may go beyond it, with an em around for its glyphs.
fn ink(item: &Item, rect: Rect, content: Rect) -> Rect {
    let Some(text) = item.what.text() else { return rect };
    let ([[left, top], [right, bottom]], [[from_x, from_y], _]) = (rect, content);
    let height = text.lines.len() as f32 * text.line_height();
    let [to_x, to_y] = [from_x + text.widest + text.size, from_y + height + text.size];
    [[left.min(from_x - text.size), top.min(from_y - text.size)], [right.max(to_x), bottom.max(to_y)]]
}

/// `quad` cut to `clip`, its rectangle of the atlas cut with it; None if none of
/// it is in the clip.
fn clipped(Quad { rect, uv, color }: Quad, clip: Rect) -> Option<Quad> {
    let cut = visible(intersect(rect, clip))?;
    let ([[left, top], [right, bottom]], [[u, v], [to_u, to_v]]) = (rect, uv);
    let at =
        |[x, y]: [f32; 2]| [u + (to_u - u) * (x - left) / (right - left), v + (to_v - v) * (y - top) / (bottom - top)];
    Some(Quad { rect: cut, uv: cut.map(at), color })
}

/// `rect`, unless it is empty.
fn visible(rect: Rect) -> Option<Rect> {
    let [[left, top], [right, bottom]] = rect;
    (left < right && top < bottom).then_some(rect)
}

fn contains([[left, top], [right, bottom]]: &Rect, [x, y]: [f32; 2]) -> bool {
    (*left..*right).contains(&x) && (*top..*bottom).contains(&y)
}

fn intersect([[left, top], [right, bottom]]: Rect, [[clip_left, clip_top], [clip_right, clip_bottom]]: Rect) -> Rect {
    [[left.max(clip_left), top.max(clip_top)], [right.min(clip_right), bottom.min(clip_bottom)]]
}

/// `rect` moved up by `up`.
fn moved([[left, top], [right, bottom]]: Rect, up: f32) -> Rect {
    [[left, top - up], [right, bottom - up]]
}

#[cfg(test)]
mod tests;
