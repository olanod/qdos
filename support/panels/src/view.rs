//! A [`Layout`] drawn: quads in the panel's pixels, and where its targets and
//! scrolls show. The shell draws a layout again when it, the focus or a scroll
//! changes.
//!
//! What each kind of widget is made of is in [`kinds`](crate::kinds); here are only
//! surfaces, texts and icons. A `spatial.volume` draws nothing: its rect is where the
//! shell draws its boxes, in 3D, if all of it shows ([`View::volumes`]).
//!
//! A view is drawn in levels, each on a plane of its own. A level's solid quads are
//! drawn first, then its ink over them all: texts, icons and round corners, which the
//! GPU samples and blends, at over ten times the cost of a solid quad. So a surface
//! over ink, as where one overlaps another, is all ink too, to hide it: what is in a
//! surface keeps clear of its corners, to be cheap.
//!
//! Content is clipped to the panel and to the scrolls it is in, and only what shows
//! is made. The shell keeps from one drawing to the next how far each scroll is
//! scrolled ([`Scrolls`]), which the user may change. When the focus changes, each
//! scroll it is in moves as little as shows it, the innermost first; when a list's
//! selected row changes, or a scroll first shows, as little as shows that row. At
//! most [`max_quads`](crate::max_quads) are drawn, covering at most
//! `MAX_PANELS_INKED` and `MAX_PANELS_FILLED` times the panel's area, and the work
//! stops there: a text shows as far as it fits, what can be pressed whole or not at
//! all. Text is walked up to the clip's right, so a drawing walks at most the layout's
//! text, `MAX_TEXT` bytes. A target shows where it is drawn, and a point finds what
//! is drawn on top there.

use std::collections::BTreeMap;

use s4_protocol::NodeId;

use crate::{
    Color, Quad, ROUND, Rect, Role, SOLID,
    layout::{Item, Layout, Surface, Target, Text, What},
    quads,
};

/// How many times its panel's area a view's ink and its solid quads cover at most,
/// each in all, so that a hostile document cannot have the GPU fill the panel
/// hundreds of times. A panel full of text is inked less than once, and filled once
/// by its background; what is on surfaces in surfaces, a few times.
const MAX_PANELS_INKED: f32 = 2.0;
const MAX_PANELS_FILLED: f32 = 6.0;

/// The panel's own surface, and how far beyond the panel it goes, so that a view that
/// leaves no room around its text has it clear of the edge and of the round corners;
/// how wide borders are, and the focus's ring and the gap in it; all in pixels. The
/// ring is within its target's box, whose own surface is drawn smaller for it, so that
/// neither the layout nor what is around it changes.
const PANEL: Surface = Surface { fill: Some(Role::Panel), border: None, radius: 24.0 };
const MARGIN: f32 = 24.0;
const BORDER: f32 = 2.0;
const RING: f32 = 3.0;
const RING_GAP: f32 = 2.0;
/// How far the parts of a surface go over each other, in pixels, so that rounding
/// leaves no seam between them.
const LAP: f32 = 1.0;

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

/// What a view draws on one plane.
#[derive(Debug, Default)]
pub struct Level {
    /// How far the plane is in front of the panel's, towards the viewer, in the
    /// panel's pixels.
    pub raise: f32,
    /// Its opaque quads, all sampling the atlas at [`SOLID`], in painter's order; and
    /// those drawn over them all, blended, in painter's order, some of them opaque.
    pub solid: Vec<Quad>,
    pub ink: Vec<Quad>,
    /// What is under a point, in painter's order: targets, and the surfaces that
    /// cover them.
    hits: Vec<(Rect, Option<Target>)>,
}

/// A layout drawn.
#[derive(Debug, Default)]
pub struct View {
    levels: Vec<Level>,
    /// Every target, in the order of the tree, and where it shows, if it does.
    targets: Vec<(Target, Option<Rect>)>,
    /// The scrolls that show, and where.
    scrolls: Vec<(NodeId, Rect)>,
    /// The volumes that show whole, and where.
    volumes: Vec<(NodeId, Rect)>,
    cut: bool,
}

impl View {
    /// What it draws, the level nearest the viewer last.
    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    /// Every target, in the order of the tree, and where it shows, if it does: for
    /// a user's moves from one to the next.
    pub fn targets(&self) -> &[(Target, Option<Rect>)] {
        &self.targets
    }

    /// The target that shows at `point`, in the panel's pixels, if any.
    pub fn target(&self, point: [f32; 2]) -> Option<Target> {
        let mut hits = self.levels.iter().rev().flat_map(|level| level.hits.iter().rev());
        hits.find(|(rect, _)| contains(rect, point)).and_then(|&(_, target)| target)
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

    /// Whether anything was left out: a text cut, an item starved in the layout, or
    /// what was past the bounds of what is drawn. The chrome may say so.
    pub fn cut(&self) -> bool {
        self.cut
    }
}

/// A level as it is drawn, clipped to `clip`, and what is left to draw of its view:
/// quads, and the area of ink and of solid quads, in pixels.
struct Pen {
    level: Level,
    clip: Rect,
    /// Where ink is: a rectangle for each text, and for each other quad. A surface over
    /// any is ink too, as that ink would show over it.
    inked: Vec<Rect>,
    /// Whether the surface being drawn is over ink.
    over_ink: bool,
    quads_left: usize,
    ink_left: f32,
    solid_left: f32,
}

impl Pen {
    /// Draws `item`, its box at `rect` and inside its padding `content`, on what is
    /// filled with `ground`. None once the view is full.
    fn draw(&mut self, item: &Item, rect: Rect, content: Rect, ground: Role, focused: bool) -> Option<()> {
        match &item.what {
            What::Scroll | What::Volume => Some(()),
            What::Box(surface) => self.surface(rect, surface, ground, focused),
            What::Text(text) => self.text(text, content[0]),
            What::Icon(icon, role) => self.mark(Quad { rect, uv: icon.uv(), color: role.color() }),
        }
    }

    /// Draws `surface` at `rect`: its coats, each over the last and as far within it
    /// as that one is to show. If `focused`, the focus's ring is the first, whatever
    /// else it has.
    fn surface(&mut self, rect: Rect, surface: &Surface, ground: Role, focused: bool) -> Option<()> {
        let &Surface { fill, border, radius } = surface;
        let ring = |role| focused.then_some(role);
        let fill = fill.or(border.map(|_| ground));
        // Most boxes only hold others: these need not look for ink under them.
        if fill.is_none() && !focused {
            return Some(());
        }
        let coats = [(ring(Role::Focus), RING), (ring(ground), RING_GAP), (border, BORDER), (fill, 0.0)];
        let shown = intersect(rect, self.clip);
        self.over_ink = self.inked.iter().any(|&ink| visible(intersect(inset(ink, LAP), shown)).is_some());
        let mut within = 0.0;
        for (role, width) in coats.into_iter().filter_map(|(role, width)| Some((role?, width))) {
            self.round(inset(rect, within), radius - within, role)?;
            within += width;
        }
        Some(())
    }

    /// Fills `rect`, its corners round by `radius`, or as far as its size allows: down
    /// its middle, either side between the corners, and the corners, quarters of the
    /// atlas's disc.
    fn round(&mut self, rect: Rect, radius: f32, role: Role) -> Option<()> {
        let ([[left, top], [right, bottom]], color) = (rect, role.color());
        let radius = radius.min((right - left) / 2.0).min((bottom - top) / 2.0).max(0.0);
        let [[from_x, from_y], [to_x, to_y]] = inset(rect, radius);
        let sides = [[left, from_x + LAP], [to_x - LAP, right]];
        self.solid([[from_x, top], [to_x, bottom]], color)?;
        // The corners lap over all there is between them if it is that little.
        for [from, to] in sides.into_iter().filter(|_| to_y - from_y > LAP) {
            self.solid([[from, from_y], [to, to_y]], color)?;
        }
        for (y, [from_y, to_y]) in [(from_y, [top, from_y + LAP]), (to_y, [to_y - LAP, bottom])] {
            for (x, [from_x, to_x]) in [from_x, to_x].into_iter().zip(sides) {
                let disc = Quad { rect: inset([[x, y]; 2], -radius), uv: ROUND, color };
                if let Some(corner) = clipped(disc, [[from_x, from_y], [to_x, to_y]]) {
                    self.mark(corner)?;
                }
            }
        }
        Some(())
    }

    /// Draws `text`'s lines from `[left, top]`: only the lines and glyphs in the clip
    /// are made, walked up to its right. None once the view is full.
    fn text(&mut self, text: &Text, [left, top]: [f32; 2]) -> Option<()> {
        let [[_, clip_top], [clip_right, clip_bottom]] = self.clip;
        let line_height = text.line_height();
        let before = self.level.ink.len();
        // The first line in the clip; `as` takes what is not a number to 0.
        let first = ((clip_top - top) / line_height).floor().max(0.0) as usize;
        for (line, at) in (first..).map_while(|line| text.line(line).map(|at| (line, at))) {
            let line_top = top + line as f32 * line_height;
            if line_top >= clip_bottom {
                break;
            }
            let glyphs = quads(at, text.size, [left, line_top], text.role.color());
            for glyph in glyphs.take_while(|&Quad { rect: [[glyph_left, _], _], .. }| glyph_left < clip_right) {
                self.ink(glyph)?;
            }
        }
        // A text of spaces covers nothing.
        if self.level.ink.len() > before {
            let end = [left + text.widest, top + text.lines.len() as f32 * line_height];
            self.inked.push(intersect([[left, top], end], self.clip));
        }
        Some(())
    }

    /// Adds a solid quad, `rect` of `color`, as much of it as shows; or as ink, over ink.
    /// None once the view is full: of quads, or of the area they fill.
    fn solid(&mut self, rect: Rect, color: Color) -> Option<()> {
        let quad = Quad { rect, uv: SOLID, color };
        if self.over_ink {
            return self.mark(quad);
        }
        let Some(quad) = clipped(quad, self.clip) else { return Some(()) };
        spend(&mut self.quads_left, &mut self.solid_left, quad.rect)?;
        self.level.solid.push(quad);
        Some(())
    }

    /// Adds `quad` to the ink, and where it is.
    fn mark(&mut self, quad: Quad) -> Option<()> {
        self.inked.extend(visible(intersect(quad.rect, self.clip)));
        self.ink(quad)
    }

    /// Adds `quad` to the ink, as much of it as shows. None once the view is full: of
    /// quads, or of the area inked.
    fn ink(&mut self, quad: Quad) -> Option<()> {
        let Some(quad) = clipped(quad, self.clip) else { return Some(()) };
        spend(&mut self.quads_left, &mut self.ink_left, quad.rect)?;
        self.level.ink.push(quad);
        Some(())
    }
}

/// Takes a quad at `rect` from what is left of quads and of their area, if it fits.
fn spend(quads: &mut usize, area: &mut f32, [[left, top], [right, bottom]]: Rect) -> Option<()> {
    *quads = quads.checked_sub(1)?;
    *area -= (right - left) * (bottom - top);
    (*area >= 0.0).then_some(())
}

/// How the items in an item are drawn: how far up they are moved, their clip,
/// whether they are in a scroll, and what is behind them.
#[derive(Clone, Copy)]
struct Inside {
    up: f32,
    clip: Rect,
    scrolled: bool,
    ground: Role,
}

/// Something to press, drawn whole or not at all: one past the last item in it, and
/// how much was drawn before it.
#[derive(Default)]
struct Whole {
    end: usize,
    solid: usize,
    ink: usize,
    hits: usize,
    targets: usize,
}

impl Layout {
    /// Draws the layout with `focus` on a target, its scrolls as far as `scrolls`
    /// says, moved to show the focus if it changed, or a list's selected row if
    /// that did, and keeps in `scrolls` how far they are now.
    pub fn draw(&self, focus: Option<Target>, scrolls: &mut Scrolls) -> View {
        let panel = self.panel;
        let [[left, top], [right, bottom]] = panel;
        let area = (right - left) * (bottom - top);
        let around = inset(panel, -MARGIN);
        let mut pen = Pen {
            level: Level::default(),
            clip: around,
            inked: Vec::new(),
            over_ink: false,
            quads_left: self.max_quads,
            ink_left: MAX_PANELS_INKED * area,
            solid_left: MAX_PANELS_FILLED * area,
        };
        let mut view = View { cut: self.cut > 0 || self.starved > 0, ..View::default() };
        let focused = focus.and_then(|focus| self.items.iter().position(|item| item.target == Some(focus)));
        let offsets = self.offsets(focused.filter(|_| scrolls.focus != focus), scrolls);
        scrolls.focus = focus;
        let mut full = visible(panel).is_none() || pen.surface(around, &PANEL, Role::Panel, false).is_none();
        let mut whole = Whole::default();
        let mut inside: Vec<Inside> = Vec::with_capacity(self.items.len());
        for (i, item) in self.items.iter().enumerate() {
            let on_panel = Inside { up: 0.0, clip: panel, scrolled: false, ground: Role::Panel };
            let within = item.parent.and_then(|parent| inside.get(parent)).copied().unwrap_or(on_panel);
            let Inside { up, clip, scrolled, ground } = within;
            let [rect, content] = [item.rect, item.content].map(|rect| moved(rect, up));
            if item.target.is_some() && i >= whole.end {
                let Level { solid, ink, hits, .. } = &pen.level;
                let [solid, ink, hits, targets] = [solid.len(), ink.len(), hits.len(), view.targets.len()];
                whole = Whole { end: item.end, solid, ink, hits, targets };
            }
            let mut shown = None;
            if !item.starved && visible(intersect(reach(item, rect, content), clip)).is_some() {
                pen.clip = clip;
                if full {
                    view.cut = true;
                } else if pen.draw(item, rect, content, ground, focused == Some(i)).is_some() {
                    shown = visible(intersect(rect, clip));
                } else {
                    (full, view.cut) = (true, true);
                    if i < whole.end {
                        pen.level.solid.truncate(whole.solid);
                        pen.level.ink.truncate(whole.ink);
                        pen.level.hits.truncate(whole.hits);
                        view.targets.iter_mut().skip(whole.targets).for_each(|(_, shown)| *shown = None);
                    }
                }
            }
            let covers = matches!(item.what, What::Box(surface) if surface.fill.or(surface.border).is_some());
            let holds = item.target.is_some() || covers;
            if let Some(rect) = shown.filter(|_| holds) {
                pen.level.hits.push((rect, item.target));
            }
            if let Some(target) = item.target {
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
                    within
                }
                (What::Scroll, Some(node)) => {
                    if let Some(rect) = visible(intersect(rect, clip)).filter(|_| !item.starved) {
                        view.scrolls.push((node, rect));
                    }
                    let up = up + offsets.get(i).copied().unwrap_or_default();
                    Inside { up, clip: intersect(clip, rect), scrolled: true, ground }
                }
                // What is on a surface, or in something to press, is not drawn beside it.
                (What::Box(surface), _) => Inside {
                    clip: if holds { intersect(clip, rect) } else { clip },
                    ground: surface.fill.unwrap_or(ground),
                    ..within
                },
                _ => within,
            });
        }
        view.levels.push(pen.level);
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
            let row = rows.find_map(|(i, item)| match item.target {
                Some(Target::Row { index, .. }) if item.selected => Some((range.start + i, index)),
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
fn reach(item: &Item, rect: Rect, content: Rect) -> Rect {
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

/// `rect` with each side `by` nearer its middle.
fn inset([[left, top], [right, bottom]]: Rect, by: f32) -> Rect {
    [[left + by, top + by], [right - by, bottom - by]]
}

/// `rect` moved up by `up`.
fn moved([[left, top], [right, bottom]]: Rect, up: f32) -> Rect {
    [[left, top - up], [right, bottom - up]]
}

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
