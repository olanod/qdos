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
//! is made. How far each scroll is scrolled is kept from one drawing to the next
//! ([`Kept`]), as the user scrolls it and as it moves to show the focus ([`scroll`]). At
//! most [`max_quads`](crate::max_quads) are drawn, covering at most `MAX_PANELS_INKED` and
//! `MAX_PANELS_FILLED` times the panel's area, and the work stops there: a text shows as
//! far as it fits, what can be pressed whole or not at all. Text is walked up to the
//! clip's right, so a drawing walks at most the layout's text, `MAX_TEXT` bytes. A target
//! shows where it is drawn, and a point finds what is drawn on top there.

mod scroll;

use std::mem;

use s4_protocol::NodeId;

use crate::{
    Color, Kept, Quad, ROUND, Rect, Role, SOLID, Target, glyph,
    layout::{CUT, Field, Layout, PILL_QUADS, Surface, Text, What},
    measure, quads, typing,
};

/// How many times its panel's area a view's ink and its solid quads cover at most,
/// each in all, so that a hostile document cannot have the GPU fill the panel
/// hundreds of times. A panel full of text is inked less than once, and filled once
/// by its background; what is on surfaces in surfaces, a few times.
const MAX_PANELS_INKED: f32 = 2.0;
const MAX_PANELS_FILLED: f32 = 6.0;
/// How much of each is kept for the pills of scrolls, which may take of the rest too.
const PANELS_OF_PILLS: f32 = 0.25;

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
/// How wide a field's caret is, in pixels, and how far along the field it is, of its width,
/// while there is more text after it than shows; the role of a placeholder; and what shows for
/// a character of a password.
const CARET: f32 = 3.0;
const CARET_AT: f32 = 0.75;
const PLACEHOLDER: Role = Role::Muted;
const DOT: &str = "•";
/// How far the parts of a surface go over each other, in pixels, so that rounding
/// leaves no seam between them.
const LAP: f32 = 1.0;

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
    /// What is under a point, in painter's order: targets, each with the surfaces in it,
    /// and the surfaces that cover them.
    hits: Vec<(Rect, Option<Target>)>,
}

/// A layout drawn.
#[derive(Debug, Default)]
pub struct View {
    levels: Vec<Level>,
    targets: Vec<(Target, Option<Rect>)>,
    /// The volumes that show whole, and where.
    volumes: Vec<(NodeId, Rect)>,
    cut: bool,
}

impl View {
    /// What it draws, the level nearest the viewer last.
    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    /// Every target, in the order of the tree, and where it shows, if it does; and after
    /// all that is in a scroll, the pills it has.
    pub fn targets(&self) -> &[(Target, Option<Rect>)] {
        &self.targets
    }

    /// Whether `target` shows, in part at least.
    pub(crate) fn shows(&self, target: Target) -> bool {
        self.targets.iter().any(|&(at, shown)| at == target && shown.is_some())
    }

    /// The target that shows at `point`, in the panel's pixels, if any.
    pub fn target(&self, point: [f32; 2]) -> Option<Target> {
        let mut hits = self.levels.iter().rev().flat_map(|level| level.hits.iter().rev());
        hits.find(|(rect, _)| contains(rect, point)).and_then(|&(_, target)| target)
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

/// A level as it is drawn, clipped to `clip`, and what is left to draw of its view.
struct Pen {
    level: Level,
    clip: Rect,
    /// Where ink is: a rectangle for each text, and for each other quad. A surface over
    /// any is ink too, as that ink would show over it.
    inked: Vec<Rect>,
    /// Whether the surface being drawn is over ink.
    over_ink: bool,
    left: Left,
    /// How much of that is to stay: what is kept for the pills of scrolls, for a view that is
    /// full to scroll all the same.
    floor: Left,
}

/// What is left to draw: quads, and the area of ink and of solid quads, in pixels.
#[derive(Default)]
struct Left {
    quads: usize,
    ink: f32,
    solid: f32,
}

impl Left {
    /// Takes a quad of this area of `ink`, or of what is `solid`, if the `floor` stays; or
    /// else nothing.
    fn spend(&mut self, ink: f32, solid: f32, floor: &Left) -> Option<()> {
        let left = Left { quads: self.quads.checked_sub(1)?, ink: self.ink - ink, solid: self.solid - solid };
        let stays = left.quads >= floor.quads && left.ink >= floor.ink && left.solid >= floor.solid;
        if !stays {
            return None;
        }
        *self = left;
        Some(())
    }
}

/// `text`, or if it is wider than `width`, in ems, its start and `CUT`.
fn cut(text: String, width: f32) -> String {
    if measure(&text) <= width {
        return text;
    }
    let mut room = width - measure(CUT);
    let fits = |c: &char| {
        room -= glyph(*c).advance;
        room >= 0.0
    };
    text.chars().take_while(fits).chain(CUT.chars()).collect()
}

impl Pen {
    /// Draws `what`, its box at `rect` and inside its padding `content`, on what is
    /// filled with `ground`. None once the view is full.
    fn draw(&mut self, what: &What, rect: Rect, content: Rect, ground: Role, focused: bool) -> Option<()> {
        match what {
            // A field's text is not the layout's to say.
            What::Scroll | What::Volume | What::Field(_) => Some(()),
            What::Box(surface) => self.surface(rect, surface, ground, focused),
            What::Text(text) => self.text(text, content[0]),
            What::Icon(icon, role) => self.mark(Quad { rect, uv: icon.uv(), color: role.color() }),
        }
    }

    /// Draws `text`, that of `field`, in `rect`, a line high, and the caret, if it is there,
    /// before its last `caret` bytes: moved left as far as shows it, and what is after it.
    /// Only the characters that show whole are drawn; with no caret, those from its start.
    fn field(&mut self, field: &Field, text: &str, caret: Option<usize>, rect: Rect) -> Option<()> {
        let &Field { size, role, secret, .. } = field;
        let [[left, top], [right, bottom]] = rect;
        let masked = |text: &str| if secret { DOT.repeat(text.chars().count()) } else { text.into() };
        let wide = |text: &str| measure(text) * size;
        let at = caret.map(|after| wide(&masked(text.get(..typing::caret(text, after)).unwrap_or_default())));
        let (text, role) = match role {
            _ if !text.is_empty() => (masked(text), role),
            Role::Faint => (field.placeholder.clone(), role),
            _ => (field.placeholder.clone(), PLACEHOLDER),
        };
        let text = if at.is_none() { cut(text, (right - left) / size) } else { text };
        let beyond = (wide(&text) + CARET - (right - left)).max(0.0);
        let past = at.map_or(0.0, |at| (at - CARET_AT * (right - left)).clamp(0.0, beyond));
        let (mut pen, before) = (left - past, self.level.ink.len());
        for c in text.chars() {
            let from = pen;
            pen += glyph(c).advance * size;
            if from > left - LAP && pen < right + LAP {
                quads(c.encode_utf8(&mut [0; 4]), size, [from, top], role.color())
                    .try_for_each(|quad| self.ink(quad))?;
            }
        }
        if self.level.ink.len() > before {
            self.inked.push(intersect(rect, self.clip));
        }
        let Some(at) = at else { return Some(()) };
        // Clear of the first character and of the last, and between two others.
        let back = match at {
            0.0 => CARET + 1.0,
            _ if at < wide(&text) => CARET / 2.0,
            _ => 0.0,
        };
        let from = left - past + at - back;
        self.solid([[from, top], [from + CARET, bottom]], Role::Focus.color())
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
        let mut coats = coats.into_iter().filter_map(|(role, width)| Some((role?, width))).peekable();
        while let Some((role, width)) = coats.next() {
            let rim = coats.peek().map(|_| width);
            self.round(inset(rect, within), radius - within, rim, role)?;
            within += width;
        }
        Some(())
    }

    /// Fills `rect`, its corners round by `radius`, or as far as its size allows: down
    /// its middle, either side between the corners, and the corners, quarters of the
    /// atlas's disc. If the next coat is to cover all but its `rim`, that wide, only the
    /// rim's strips are filled, and the corners.
    fn round(&mut self, rect: Rect, radius: f32, rim: Option<f32>, role: Role) -> Option<()> {
        let ([[left, top], [right, bottom]], color) = (rect, role.color());
        let radius = radius.min((right - left) / 2.0).min((bottom - top) / 2.0).max(0.0);
        let [[from_x, from_y], [to_x, to_y]] = inset(rect, radius);
        let sides = [[left, from_x + LAP], [to_x - LAP, right]];
        let (rows, columns) = match rim.and_then(|rim| visible(inset(rect, rim + LAP))) {
            Some([[in_left, in_top], [in_right, in_bottom]]) => {
                ([[top, in_top], [in_bottom, bottom]], [[left, in_left], [in_right, right]])
            }
            // The second row is empty.
            None => ([[top, bottom], [bottom, bottom]], sides),
        };
        for [from, to] in rows {
            self.solid([[from_x, from], [to_x, to]], color)?;
        }
        // The corners lap over all there is between them if it is that little.
        for [from, to] in columns.into_iter().filter(|_| to_y - from_y > LAP) {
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
        self.left.spend(0.0, area(quad.rect), &self.floor)?;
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
        self.left.spend(area(quad.rect), 0.0, &self.floor)?;
        self.level.ink.push(quad);
        Some(())
    }
}

fn area([[left, top], [right, bottom]]: Rect) -> f32 {
    (right - left) * (bottom - top)
}

/// How the items in an item are drawn: how far up they are moved, their clip, whether they
/// are in a scroll, from where to where down the panel the pills of those around leave free,
/// how high a pill in there is at most, what is behind them, the value they go by, if any,
/// and what one presses there, if anything.
#[derive(Clone, Copy)]
struct Inside {
    up: f32,
    clip: Rect,
    scrolled: bool,
    free: [f32; 2],
    pill: f32,
    ground: Role,
    value: Option<f64>,
    target: Option<Target>,
}

/// How much was drawn before something to press, which is drawn whole or not at all.
#[derive(Default)]
struct Before {
    solid: usize,
    ink: usize,
    hits: usize,
    targets: usize,
}

impl Before {
    fn now(pen: &Pen, view: &View) -> Before {
        let Level { solid, ink, hits, .. } = &pen.level;
        Before { solid: solid.len(), ink: ink.len(), hits: hits.len(), targets: view.targets.len() }
    }

    /// Takes back what was drawn since: none of its targets show.
    fn restore(&self, pen: &mut Pen, view: &mut View) {
        pen.level.solid.truncate(self.solid);
        pen.level.ink.truncate(self.ink);
        pen.level.hits.truncate(self.hits);
        view.targets.iter_mut().skip(self.targets).for_each(|(_, shown)| *shown = None);
    }
}

impl Layout {
    /// Draws the layout with the focus and the scrolls where `kept` has them, gone on with
    /// if the layout is a newer one, and scrolled to what is to show ([`scroll`]). Keeps how
    /// far each scroll is now.
    pub fn draw(&self, kept: &mut Kept) -> View {
        kept.go_on(self);
        let panel = self.panel;
        let [[_, top], [_, bottom]] = panel;
        let area = area(panel);
        let around = inset(panel, -MARGIN);
        let mut pen = Pen {
            level: Level::default(),
            clip: around,
            inked: Vec::new(),
            over_ink: false,
            left: Left { quads: self.max_quads, ink: MAX_PANELS_INKED * area, solid: MAX_PANELS_FILLED * area },
            floor: Left { quads: PILL_QUADS, ink: PANELS_OF_PILLS * area, solid: PANELS_OF_PILLS * area },
        };
        let mut view = View { cut: self.cut > 0 || self.starved > 0, ..View::default() };
        let focused = kept.focus().and_then(|focus| self.items.iter().position(|item| item.target() == Some(focus)));
        let offsets = self.offsets(focused, kept);
        kept.drawn(self);
        let mut full = visible(panel).is_none() || pen.surface(around, &PANEL, Role::Panel, false).is_none();
        let (mut before, mut pressed_end) = (Before::default(), 0);
        let mut inside: Vec<Inside> = Vec::with_capacity(self.items.len());
        let on_panel = Inside {
            up: 0.0,
            clip: panel,
            scrolled: false,
            free: [top, bottom],
            pill: f32::INFINITY,
            ground: Role::Panel,
            value: None,
            target: None,
        };
        // The scrolls that what is drawn is in, for what goes over all that is in them.
        let mut open: Vec<usize> = Vec::new();
        for i in 0..=self.items.len() {
            let ends = |&mut scroll: &mut usize| self.items.get(scroll).is_none_or(|scroll| scroll.end <= i);
            while let Some(scroll) = open.pop_if(ends) {
                let (Some(item), Some(&within)) = (self.items.get(scroll), inside.get(scroll)) else { continue };
                pen.clip = within.clip;
                if !full && self.bars(scroll, item, within, &mut pen).is_none() {
                    (full, view.cut) = (true, true);
                }
                let around = item.parent.and_then(|parent| inside.get(parent)).copied().unwrap_or(on_panel);
                let floor = mem::take(&mut pen.floor);
                view.cut |= self.pills(item, within, around, &mut pen, &mut view, kept).is_none();
                pen.floor = floor;
            }
            let Some(item) = self.items.get(i) else { break };
            let within = item.parent.and_then(|parent| inside.get(parent)).copied().unwrap_or(on_panel);
            let Inside { up, clip, scrolled, ground, .. } = within;
            let target = item.target();
            let value = kept.value(item).unwrap_or(within.value);
            let within = Inside { value, target: target.or(within.target), ..within };
            let on = item.on.as_ref().filter(|(on, _)| within.value.is_some_and(|value| on.contains(&value)));
            let what = on.map_or(&item.what, |(_, what)| what);
            let [rect, content] = [item.rect, item.content].map(|rect| moved(rect, up));
            if target.is_some() && i >= pressed_end {
                (before, pressed_end) = (Before::now(&pen, &view), item.end);
            }
            let mut shown = None;
            if !item.starved && visible(intersect(reach(what, rect, content), clip)).is_some() {
                pen.clip = clip;
                let mut draw = || match (what, item.node) {
                    (What::Field(field), Some(node)) => {
                        pen.field(field, kept.text(node, &field.value), kept.caret(node), rect)
                    }
                    _ => pen.draw(what, rect, content, ground, focused == Some(i)),
                };
                if full {
                    view.cut = true;
                } else if draw().is_some() {
                    shown = visible(intersect(rect, clip));
                } else {
                    (full, view.cut) = (true, true);
                    if i < pressed_end {
                        before.restore(&mut pen, &mut view);
                    }
                }
            }
            let covers = matches!(what, What::Box(surface) if surface.fill.or(surface.border).is_some());
            let holds = target.is_some() || covers;
            if let Some(rect) = shown.filter(|_| holds) {
                pen.level.hits.push((rect, within.target));
            }
            view.targets.extend(target.map(|target| (target, shown)));
            inside.push(match (what, item.node) {
                (What::Volume, Some(node)) => {
                    if !item.starved && visible(rect).is_some_and(|rect| intersect(rect, clip) == rect) {
                        view.volumes.push((node, rect));
                    } else if !scrolled || visible(rect).is_none() {
                        // Cut by the panel rather than scrolled, or empty.
                        view.cut = true;
                    }
                    within
                }
                (What::Scroll, _) => {
                    open.push(i);
                    self.within(item, offsets.get(i).copied().unwrap_or_default() as f32, within, kept)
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
}

/// Where `what`, its box at `rect` and inside its padding `content`, may draw: its
/// box, and its text, which may go beyond it, with an em around for its glyphs.
fn reach(what: &What, rect: Rect, content: Rect) -> Rect {
    let Some(text) = what.text() else { return rect };
    let ([[left, top], [right, bottom]], [[from_x, from_y], _]) = (rect, content);
    let height = text.lines.len() as f32 * text.line_height();
    let [to_x, to_y] = [from_x + text.widest + text.size, from_y + height + text.size];
    [[left.min(from_x - text.size), top.min(from_y - text.size)], [right.max(to_x), bottom.max(to_y)]]
}

/// `quad` cut to `clip`, its rectangle of the atlas cut with it; None if none of
/// it is in the clip. One that isn't cut stays as it is, with no rounding.
fn clipped(quad: Quad, clip: Rect) -> Option<Quad> {
    let Quad { rect, uv, color } = quad;
    let cut = visible(intersect(rect, clip))?;
    if cut == rect {
        return Some(quad);
    }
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
