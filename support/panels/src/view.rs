//! A [`Layout`] drawn: quads in the panel's pixels, and where its targets and
//! scrolls show. The shell draws a layout again when it, the focus or a scroll
//! changes.
//!
//! What each kind of widget is made of is in [`kinds`](crate::kinds); here are only
//! surfaces, texts and icons, and in [`plot`] charts' values. A `spatial.volume` draws
//! nothing: its rect is where the shell draws its boxes, in 3D, if all of it shows and
//! nothing is over it ([`View::volumes`]).
//!
//! A view is drawn in levels, each on a plane of its own: the panel's, and one for each
//! thing that is over the rest ([`over`](crate::over)), kept within the panel. A level's
//! solid quads are drawn first, then its ink over them all: texts, icons and round
//! corners, which the GPU samples and blends, at over ten times the cost of a solid quad.
//! So a surface over ink, as where one overlaps another, is all ink too, to hide it: what
//! is in a surface keeps clear of its corners, to be cheap.
//!
//! Content is clipped to the panel and to the scrolls it is in, and only what shows
//! is made. How far each scroll is scrolled is kept from one drawing to the next
//! ([`Kept`]), as the user scrolls it and as it moves to show the focus ([`scroll`]). At
//! most [`max_quads`](crate::max_quads) are drawn, covering at most `MAX_PANELS_INKED` and
//! `MAX_PANELS_FILLED` times the panel's area, and the work stops there: a text shows as
//! far as it fits, what can be pressed whole or not at all. Text is walked up to the
//! clip's right, so a drawing walks at most the layout's text, `MAX_TEXT` bytes. A target
//! shows where it is drawn, and a point finds what is drawn on top there.

mod plot;
mod raised;
mod rounds;
mod scroll;

use std::{collections::BTreeMap, mem, ops::Range};

use s4_protocol::{NodeId, PictureRef};

use crate::{
    CUT, Color, Icon, Kept, LINE_HEIGHT, Part, Quad, ROUND, Rect, Role, SOLID, Swipe, Target, Way, Weight, glyph,
    height,
    kinds::{IN_HAND, OVER},
    layout::{Disc, Field, Holds, Item, Layout, Motion, PILL_QUADS, Picture, Stands, Surface, Text, What},
    lines, measure,
    over::{EDGE, GAP, Over, Stand},
    quads,
    role::dimmed,
    typing::{self, Begins, Caret},
};

pub use raised::Raised;
use raised::Rising;

/// How many times its panel's area a view's ink and its solid quads cover at most,
/// each in all, so that a hostile document cannot have the GPU fill the panel
/// hundreds of times. A panel full of text is inked less than once, and filled once
/// by its background; what is on surfaces in surfaces, a few times.
const MAX_PANELS_INKED: f32 = 2.0;
const MAX_PANELS_FILLED: f32 = 6.0;
/// How much ink is kept for the pills of scrolls, which may take of the rest too.
const PANELS_OF_PILLS: f32 = 0.25;
/// How much ink may be drawn before what stands out has no shade: a view so full does without,
/// rather than without what comes last in it. Half of its quads may, too.
const PANELS_SHADED: f32 = 0.5;

/// How far beyond the panel its own surface goes, in pixels, so that a view that leaves no room
/// around its text has it clear of the edge and of the round corners.
pub const MARGIN: f32 = 24.0;
/// The panel's own surface; how wide borders are, and the focus's ring and the gap in it; all in
/// pixels. The ring is within its target's box, whose own surface is drawn smaller for it, so that
/// neither the layout nor what is around it changes.
const PANEL: Surface = Surface { fill: Some(Role::Panel), radius: 24.0, ..Surface::NONE };
/// The same of one that is over another: that of what opens over the rest.
const PANEL_OVER: Surface = Surface { radius: PANEL.radius, ..OVER };
pub(crate) const BORDER: f32 = 2.0;
const RING: f32 = 3.0;
const RING_GAP: f32 = 2.0;
/// The radius from which on a ring is filled, whatever is behind it: its corners are in any case, up to their curve,
/// and those of a button, whose radius is half the height of one line of it, would be large marks.
const TOO_ROUND: f32 = 16.0;
/// How wide the frame of a chosen card, row or column is, in pixels; and the room around what is in
/// it, with the focus's ring outside the frame and a gap inside.
pub(crate) const FRAME: f32 = 3.0 * BORDER;
pub(crate) const FRAMED: f32 = RING + RING_GAP + FRAME + RING_GAP;
/// How wide a field's caret is, in pixels, and how far along the field it is, of its width, once it went
/// out of sight and there is more text after it than shows; how far a press at an edge has the field's one line
/// go on, of that width; the role of a placeholder; and what shows for a character of a password.
const CARET: f32 = 3.0;
const CARET_AT: f32 = 0.75;
const GOES_ON: f32 = 0.75;
const PLACEHOLDER: Role = Role::Muted;
const DOT: &str = "•";
/// The tab on an edge that a field's text goes on past, in lines: how long it is where there are many lines and where
/// there is one, how far it stands out to either side of the border, and how large its icon is; and how far outside the
/// border a press is on that edge.
const TAB: f32 = 3.0;
const TAB_ACROSS: f32 = 1.5;
const TAB_OUT: f32 = 0.44;
const TAB_ICON: f32 = 0.75;
const EDGE_OUT: f32 = 0.5;
/// The role of the words heard so far, and how far under the top of its line what underlines them
/// is, in ems, and how high, in pixels.
const HEARD: Role = Role::Muted;
const UNDER: f32 = 1.1;
const UNDERLINE: f32 = 2.0;
/// How high a disc's initials are set, of its height: 12 of S4's 32 pixels.
const INITIALS: f32 = 3.0 / 8.0;
/// How far past its room something may be, in pixels, as rounding leaves it there.
const ROUNDING: f32 = 1.0;
/// How far the parts of a surface go over each other, in pixels, so that rounding
/// leaves no seam between them.
const LAP: f32 = 1.0;
/// The most items of a view that move, those on top first: each is copied for every frame, by
/// the one thread that draws all views, and must be in time for the display. Those past it
/// stand still, or are at once where they go; 64 is already more than anyone looks at.
const MOVERS: usize = 64;

/// What a view draws on one plane.
#[derive(Clone, Debug, Default)]
pub struct Level {
    /// How far the plane is in front of the panel (`height.rs`). Its quads are to
    /// cover what they do in the layout, as much smaller as they are nearer: so what is under a
    /// point of the panel goes by no height.
    pub height: f32,
    /// Where it is laid out, unless it is the panel's own.
    pub rect: Rect,
    /// The node it is of, unless it is the panel's own.
    pub node: Option<NodeId>,
    /// Its opaque quads, all sampling the atlas at [`SOLID`], in painter's order; and
    /// those drawn over them all, blended, in painter's order, some of them opaque.
    pub solid: Vec<Quad>,
    pub ink: Vec<Quad>,
    /// Which of them move, in the order they are in.
    pub moving: Vec<Moving>,
    /// Which of them stand out of it, those in others first.
    pub raised: Vec<Raised>,
    /// The pictures in its ink, in the order they are in.
    pub pictures: Vec<Pictured>,
    /// Where in its ink something goes over a picture before it, or may: from one of these indexes
    /// to the next, all other ink may be drawn before all pictures, whatever their order.
    pub rounds: Vec<usize>,
    /// The pills of its scrolls across, in the order they are in.
    pub pills: Vec<Pill>,
    /// What is under a point, in painter's order: targets, each with the surfaces in it,
    /// and the surfaces that cover them.
    hits: Vec<(Rect, Option<Target>)>,
    /// Where scrolls show, each after the one it is in, and of one that goes across whether it has more to its
    /// left and to its right.
    scrolls: Vec<(Rect, NodeId, Option<[bool; 2]>)>,
    /// Where nodes show that are told of swipes, and of which, each after those it is in.
    swipes: Vec<(Rect, NodeId, Vec<Swipe>)>,
    /// The edges that the text goes on past of the field that the user is typing in.
    edges: Vec<Edge>,
}

/// An edge of a field that its text goes on past.
#[derive(Clone, Debug)]
struct Edge {
    way: Way,
    /// The field.
    target: Target,
    /// Where a press has the text go on: from the text to half a line outside the field's border.
    strip: Rect,
    /// Where its sign is on that, which nothing else there is over.
    tab: Rect,
}

impl Level {
    /// What is at a point, if anything is: a target, or nothing to press; and the edge of a field there, which gives
    /// way to anything else to press, but not where its sign is.
    fn on(&self, at: [f32; 2]) -> Option<(Option<Target>, Option<Way>)> {
        let hit = self.hits.iter().rfind(|(rect, _)| contains(rect, at)).map(|&(_, target)| target);
        let gives_way = |edge: &Edge| hit.flatten().is_some_and(|target| target != edge.target);
        let is_on = |edge: &&Edge| contains(if gives_way(edge) { &edge.tab } else { &edge.strip }, at);
        match self.edges.iter().find(is_on) {
            Some(edge) => Some((Some(edge.target), Some(edge.way))),
            None => hit.map(|target| (target, None)),
        }
    }

    /// What is under a point, as [`Level::hits`], and where a press has a field's text go on, as nothing to press.
    pub fn presses(&self) -> impl Iterator<Item = (Rect, Option<Target>)> {
        self.hits.iter().copied().chain(self.edges.iter().map(|edge| (edge.strip, None)))
    }

    /// Where the look comes on something, in no matter which order: on what it could press, or on a surface.
    pub fn covers(&self) -> impl Iterator<Item = Rect> {
        self.presses().map(|(rect, _)| rect)
    }

    /// Where its scrolls across show, and whether each has more to its left and to its right.
    pub fn across(&self) -> impl Iterator<Item = (Rect, [bool; 2])> {
        self.scrolls.iter().filter_map(|&(rect, _, more)| Some((rect, more?)))
    }

    /// Where the app is told of swipes, and of which.
    pub fn swipes(&self) -> impl Iterator<Item = (Rect, &[Swipe])> {
        self.swipes.iter().map(|(rect, _, swipes)| (*rect, &swipes[..]))
    }
}

/// Quads of a level that move together, by index: solid ones, and ink. They move in the box
/// they are in, which shows whole: they are drawn where they rest.
#[derive(Clone, Debug, PartialEq)]
pub struct Moving {
    pub solid: Range<usize>,
    pub ink: Range<usize>,
    pub motion: Motion,
    /// How far they are from the left of that box, in pixels: the place of what goes over, and
    /// the room of what swings; what turns needs none.
    pub left: f32,
    /// And from its right: how far to that side what goes over may come from.
    pub right: f32,
}

/// A pill of the scroll across of this node, all of it ink: for who draws the view to fade it while the user
/// is elsewhere ([`Layout::attended`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Pill {
    pub scroll: NodeId,
    pub ink: Range<usize>,
    /// How many of its ink, the first, are the shade around it and the focus's ring. The rest is over them at
    /// its round ends, and so must stay until they are gone.
    pub around: usize,
    pub rect: Rect,
}

/// A picture of a level, which is not in the atlas: who draws the view draws the one or the other.
#[derive(Clone, Debug, PartialEq)]
pub struct Pictured {
    pub of: PictureRef,
    /// The ink in its place until it is there, by index. The quad after that is that place, whose `uv`
    /// goes from 0 to 1 across it and down, and whose colour the picture's is multiplied by.
    pub instead: Range<usize>,
    /// The size of its place, though less of that may show, and the radius of its corners, in pixels. The
    /// picture fills it from the middle: what is past it, as it has another shape, is left out.
    pub size: [f32; 2],
    pub radius: f32,
}

/// A layout drawn.
#[derive(Debug, Default)]
pub struct View {
    levels: Vec<Level>,
    targets: Vec<(Target, Option<Rect>)>,
    /// The volumes that show whole, and where.
    volumes: Vec<(NodeId, Rect)>,
    /// The targets that pages which peek are (`scroll.rs`).
    pages: Vec<Target>,
    caret: Option<Rect>,
    /// The lines of each field that shows.
    lines: Vec<(NodeId, Vec<Line>)>,
    sight: Option<Rect>,
    /// How much further on the text of that field shows than where it glides to, in pixels.
    pub(crate) away: f32,
    cut: bool,
    /// Whether the button that opens the app's main menu shows, and where the place for the shell's own does
    /// (`kinds/system.rs`).
    pub(crate) main_menu: bool,
    pub(crate) system: Option<Rect>,
    bar: Option<Rect>,
    room: Option<Rect>,
}

impl Field {
    /// How wide this character of its text shows, in ems.
    fn wide(&self, c: char) -> f32 {
        if self.holds == Holds::Secret { measure(DOT) } else { glyph(c).advance }
    }
}

impl View {
    /// What it draws, the level nearest the viewer last.
    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    /// Every target, level by level in the order of the tree, and where it shows, if it
    /// does; none does under what is over all else. After all that is in a scroll come the
    /// pills it has, and after the sides of a splitter its grip, while the line is not where it is laid out.
    pub fn targets(&self) -> &[(Target, Option<Rect>)] {
        &self.targets
    }

    /// Where the room for the shell's own menu is, while that is open and has one ([`Layout::has_room`]) that is as
    /// wide as it is to be.
    pub fn room(&self) -> Option<Rect> {
        self.room
    }

    /// Whether `target` shows, in part at least.
    pub(crate) fn shows(&self, target: Target) -> bool {
        self.targets.iter().any(|&(at, shown)| at == target && shown.is_some())
    }

    /// The target that shows where the user looks `at` the panel, if any, on whichever level.
    pub fn target(&self, at: [f32; 2]) -> Option<Target> {
        self.levels.iter().rev().find_map(|level| level.on(at))?.0
    }

    /// Which way a press there has the text go on of the field that the user is typing in, if it does.
    pub fn edge(&self, at: [f32; 2]) -> Option<Way> {
        self.levels.iter().rev().find_map(|level| level.on(at))?.1
    }

    /// How far a press there has the field's one line go on, in pixels, to the left if negative.
    pub(crate) fn goes_on(&self, at: [f32; 2]) -> Option<f32> {
        let [[left, _], [right, _]] = self.sight.filter(|[[left, _], _]| left.is_finite())?;
        let by = GOES_ON * (right - left);
        self.edge(at).map(|way| if way == Way::Up { -by } else { by })
    }

    /// Whether the open `popover`, or what is over that, is `at` this point of the panel.
    pub(crate) fn is_on(&self, popover: NodeId, at: [f32; 2]) -> bool {
        let mut on = self.levels.iter().skip_while(|level| level.node != Some(popover)).flat_map(|level| &level.hits);
        on.any(|(rect, _)| contains(rect, at))
    }

    /// Whether `target` shows as more than a pill does: as all that is seen of a page at its scroll's side.
    pub fn is_page(&self, target: Target) -> bool {
        self.pages.contains(&target)
    }

    /// Scrolls the innermost scroll down with more that way, where the user looks `at` the panel, `by`
    /// so many pixels: down, or up if negative, as a mouse's wheel does. The focus stays. None
    /// scrolls that is under an open menu, popover or dialog.
    pub fn scroll(&self, kept: &mut Kept, at: [f32; 2], by: f64) {
        let way = if by < 0.0 { Way::Up } else { Way::Down };
        if let Some(node) = self.innermost(kept, at, way, false) {
            kept.scroll_by(node, way, by.abs());
        }
    }

    /// The innermost scroll with more that `way`, of those across or of the others, where the user looks `at`
    /// the panel.
    pub(crate) fn innermost(&self, kept: &Kept, at: [f32; 2], way: Way, is_across: bool) -> Option<NodeId> {
        let goes = |&&(rect, node, across): &&(Rect, NodeId, Option<_>)| {
            across.is_some() == is_across && contains(&rect, at) && kept.more(node, way)
        };
        let scroll = self.levels.iter().rev().find_map(|level| level.scrolls.iter().rfind(goes));
        scroll.map(|&(_, node, _)| node)
    }

    /// The innermost node that is told of this `swipe` of those `at` this point of the panel.
    pub(crate) fn swiped(&self, at: [f32; 2], swipe: Swipe) -> Option<NodeId> {
        let is_told = |(rect, _, swipes): &&(Rect, NodeId, Vec<Swipe>)| contains(rect, at) && swipes.contains(&swipe);
        let node = self.levels.iter().rev().find_map(|level| level.swipes.iter().rfind(is_told));
        node.map(|&(_, node, _)| node)
    }

    /// The volumes on the panel whose rects show whole, not cut by it or a scroll, with
    /// nothing over them, in the order of the tree, and where, less what rounding leaves past the
    /// edge: for the shell to draw their boxes. One that shows in part has none, as one scrolled out;
    /// one that is empty, or that the panel cuts, not a scroll, is left out ([`View::cut`]).
    pub fn volumes(&self) -> &[(NodeId, Rect)] {
        &self.volumes
    }

    /// The line that the caret is on, as far as it shows, if the user is typing in a field.
    pub fn caret(&self) -> Option<Rect> {
        self.caret
    }

    /// Where the app's bar is, if it shows, or would if it weren't left out ([`Kept::leave_out_bar`]).
    pub fn bar(&self) -> Option<Rect> {
        self.bar
    }

    /// The byte of `text`, which shows in `field`, the node `node`, that the caret goes before for a press at this
    /// point of the panel, if the field shows.
    pub(crate) fn place(&self, node: NodeId, field: &Field, text: &str, at: [f32; 2]) -> Option<usize> {
        let (_, lines) = self.lines.iter().find(|(of, _)| *of == node)?;
        let ([x, y], is_across) = (at, field.holds != Holds::Lines);
        let is_past = self.is_past(at) && lines.iter().any(|line| line.goes_on);
        // Past an edge the text goes on from where it glides to, and all else is where it is seen.
        let away = if is_past { self.away } else { 0.0 };
        let y = if is_across { y } else { y - away };
        let (line, _) = self.line_at(node, y)?;
        // Past an edge it is one that is out of sight, though part of its character shows.
        let further = match line.rect {
            _ if !is_past || !is_across => 0.0,
            [[left, _], _] if x < left => -away - field.size / 2.0,
            _ => -away + field.size / 2.0,
        };
        let along = (x + further - line.rect[0][0] + line.past) / field.size;
        Some(lines::nearest(text, &line.text, along, |c| field.wide(c)))
    }

    /// Whether this point is beside the `text` that shows in `field`, the node `node`: past the end of its line, or
    /// above or below them all, by more than half an em, or a whole one.
    pub(crate) fn is_beside(&self, node: NodeId, field: &Field, text: &str, [x, y]: [f32; 2]) -> bool {
        self.line_at(node, y).is_some_and(|(line, off)| {
            let wide: f32 = text.get(line.text.clone()).unwrap_or_default().chars().map(|c| field.wide(c)).sum();
            off > field.size || x - line.rect[0][0] + line.past > (wide + 0.5) * field.size
        })
    }

    /// The line of the field `node` that is nearest to so far down the panel, and how far off it is.
    fn line_at(&self, node: NodeId, y: f32) -> Option<(&Line, f32)> {
        let (_, lines) = self.lines.iter().find(|(of, _)| *of == node)?;
        let off = |line: &Line| (line.rect[0][1] - y).max(y - line.rect[1][1]);
        lines.iter().map(|line| (line, off(line))).min_by(|(_, a), (_, b)| a.total_cmp(b))
    }

    /// Whether this point of the panel is past an edge that the text of the field that the user is typing in goes on
    /// over, if it is longer: above or below its lines, or at an end of its one line.
    pub fn is_past(&self, at: [f32; 2]) -> bool {
        self.sight.is_some_and(|sight| !contains(&sight, at))
    }

    /// Whether anything was left out: a text cut, an item starved in the layout, what was past
    /// the bounds of what is drawn, or what has no room where it is and no scroll brings. The
    /// chrome may say so.
    pub fn cut(&self) -> bool {
        self.cut
    }
}

/// A line of a field: one drawn, or the next over those or under them, which a press past the edge is on.
#[derive(Debug)]
struct Line {
    rect: Rect,
    /// How far it is moved left there, in pixels, and whether a press past an edge of the field has it move.
    past: f32,
    goes_on: bool,
    /// Which bytes of what shows in the field are on it.
    text: Range<usize>,
}

/// A level as it is drawn, clipped to `clip`, and what is left to draw of its view.
struct Pen {
    level: Level,
    clip: Rect,
    /// Where ink is: a rectangle for each text, and for each other quad. A surface over
    /// any is ink too, as that ink would show over it.
    inked: Vec<Rect>,
    /// Whether all that is drawn is to be ink, and whether the surface being drawn is over any.
    all_ink: bool,
    over_ink: bool,
    /// Whether what is drawn is under what is over all else.
    dimmed: bool,
    /// Whether it is on a plate, and whether it is on no ground at all.
    plated: bool,
    bare: bool,
    /// The line drawn that the caret is on.
    caret: Option<Rect>,
    /// The lines of the last field drawn.
    lines: Vec<Line>,
    /// What is not past an edge of that field's text ([`View::is_past`]).
    sight: Option<Rect>,
    /// Whether there is more of that before what shows, and after it.
    more: [bool; 2],
    /// The sign of each edge of the level, and what it stands out with, until all else is drawn: it is over what comes
    /// after the field too.
    signs: Vec<(Vec<Quad>, Vec<Raised>)>,
    /// From where the text of that field shows, or is to; from where it glides there, and how much of the way is left
    /// ([`Kept::text_glides`]); and so how much further on it is now.
    begins: Begins,
    glides: [f32; 2],
    away: f32,
    /// What stands out of the level and is not all drawn yet, each in those before it.
    rising: Vec<Rising>,
    left: Left,
    /// How much of that is to stay: what is kept for the pills of scrolls, for a view that is
    /// full to scroll all the same.
    floor: Left,
    /// And how much for a shade to be drawn.
    shaded: Left,
}

/// What is left to draw: quads, and the area of ink and of solid quads, in pixels.
#[derive(Clone, Copy, Default)]
struct Left {
    quads: usize,
    ink: f32,
    solid: f32,
}

impl Left {
    /// Takes a quad of this area of `ink`, or of what is `solid`, if the `floor` stays; or
    /// else nothing.
    fn spend(&mut self, ink: f32, solid: f32, floor: Left) -> Option<()> {
        let left = Left { quads: self.quads.checked_sub(1)?, ink: self.ink - ink, solid: self.solid - solid };
        let stays = left.quads >= floor.quads && left.ink >= floor.ink && left.solid >= floor.solid;
        if !stays {
            return None;
        }
        *self = left;
        Some(())
    }
}

impl Pen {
    fn color(&self, role: Role) -> Color {
        if self.dimmed { role.dimmed() } else { role.color() }
    }

    /// Draws `what`, its box at `rect` and inside its padding `content`, on what is
    /// filled with `ground`. None once the view is full.
    fn draw(&mut self, what: &What, rect: Rect, content: Rect, ground: Role, focused: bool) -> Option<()> {
        match what {
            // A field's text is not the layout's to say.
            What::Clip | What::Scroll | What::Volume(_) | What::Field(_) => {
                self.surface(rect, &Surface::default(), ground, focused)
            }
            What::Box(surface) => self.surface(rect, surface, ground, focused),
            What::Text(text) => self.text(text, content, ground),
            What::Plot(plot) => self.plot(plot, content, ground),
            What::Disc(disc) => self.disc(disc, rect, ground, focused),
            What::Picture(picture) => self.picture(picture, rect, ground, focused),
            What::Icon(icon, role) => self.mark(Quad::new(rect, icon.uv(), self.color(*role))),
        }
    }

    /// Draws `text`, that of `field`, in `rect`, with the words `heard` in it so far, and the `caret`,
    /// if it is there. A line is moved left as it was before while that has the caret in sight, for a press to have
    /// it where it was made; and else as far as shows the caret, and what is after it. With no caret it shows from
    /// its start, cut.
    fn field(
        &mut self,
        field: &Field,
        text: &str,
        caret: Option<Caret>,
        heard: Range<usize>,
        rect: Rect,
    ) -> Option<()> {
        let &Field { size, role, holds, .. } = field;
        let (shown, role) = match role {
            _ if !text.is_empty() => (text, role),
            Role::Faint => (field.placeholder.as_str(), role),
            _ => (field.placeholder.as_str(), PLACEHOLDER),
        };
        let at = caret.map(|caret| typing::caret(text, caret.after));
        let marks = Marks { selected: caret.map_or(0..0, |caret| typing::marked(text, caret)), heard };
        if holds == Holds::Lines {
            return self.field_lines(shown, field.width, (size, role), at, marks, rect);
        }
        let dots = holds == Holds::Secret && !text.is_empty();
        let masked = |text: &str| if dots { DOT.repeat(text.chars().count()) } else { text.into() };
        let shows_at = |at| masked(text.get(..at).unwrap_or(text)).len();
        let marks = Marks { selected: shows_at(marks.selected.start)..shows_at(marks.selected.end), ..marks };
        let at = at.map(|at| measure(&masked(text.get(..at).unwrap_or_default())) * size);
        let shown = masked(shown);
        let shown = match Weight::Regular.cut(&shown, field.width) {
            Some(kept) if at.is_none() => [kept, CUT].concat(),
            _ => shown,
        };
        let width = rect[1][0] - rect[0][0];
        let beyond = (measure(&shown) * size + CARET - width).max(0.0);
        let past = at.map_or(0.0, |at| {
            let was = self.begins.past.clamp(0.0, beyond);
            let is_in_sight = was <= at && at + CARET <= was + width + ROUNDING;
            if is_in_sight { was } else { (at - CARET_AT * width).clamp(0.0, beyond) }
        });
        let mut seen = past;
        if at.is_some() {
            (self.begins.past, self.caret) = (past, Some(intersect(rect, self.clip)));
            let [[left, _], [right, _]] = rect;
            seen += self.glide(past, [[left - CARET - 1.0, f32::NEG_INFINITY], [right + CARET, f32::INFINITY]]);
        }
        let is_longer = at.is_some() && beyond > 0.0;
        self.lines.push(Line { rect, past: seen, goes_on: is_longer, text: 0..text.len() });
        self.sight = is_longer.then_some([[rect[0][0], f32::NEG_INFINITY], [rect[1][0], f32::INFINITY]]).or(self.sight);
        if at.is_some() {
            self.more = [past > 0.0, past + ROUNDING < beyond];
        }
        self.line(&shown, (size, role), seen, at, marks, rect)
    }

    /// Has the text that goes `to` there show on its way, if it glides, in no more than its `room`: how much further
    /// on that is.
    fn glide(&mut self, to: f32, room: Rect) -> f32 {
        let [from, left] = self.glides;
        self.away = left * (from - to);
        if self.away != 0.0 {
            self.clip = intersect(self.clip, room);
        }
        self.away
    }

    /// Draws as many lines of `text`, `width` ems wide, as `rect` has room for, of a size and a
    /// role, from the first, the last cut if there are more; or if the caret is there, before the
    /// byte `at`, on as many as show whole of `rect`: from the same as before if the one with it is
    /// among those, or else those around it; with the `marks` on them.
    fn field_lines(
        &mut self,
        text: &str,
        width: f32,
        look: (f32, Role),
        at: Option<usize>,
        marks: Marks,
        rect: Rect,
    ) -> Option<()> {
        let ([[left, top], [right, _]], high) = (rect, LINE_HEIGHT * look.0);
        let [[_, from], [_, to]] = if at.is_some() { intersect(rect, self.clip) } else { rect };
        let above = ((from - top - LAP) / high).ceil() as usize;
        let fit = (((to - top + LAP) / high) as usize).saturating_sub(above).max(1);
        let lines: Vec<_> = lines::of(text, width).collect();
        let caret_on = at.map(|at| lines::on(&lines, at));
        let last = lines.len().saturating_sub(fit);
        let first = caret_on.map_or(0, |on| {
            let was = lines::on(&lines, self.begins.line).min(last);
            if (was..was + fit).contains(&on) { was } else { on.saturating_sub(fit / 2).min(last) }
        });
        let place = |nth: usize| {
            let y = top + (above as f32 + nth as f32 - first as f32) * high;
            [[left, y], [right, y + high]]
        };
        let (mut shows, mut away) = (first..first + fit, 0.0);
        if let Some(on) = caret_on {
            let past = first as f32 * high;
            self.begins = Begins { past, line: lines.get(first).map_or(0, |line| line.start), above };
            self.caret = Some(intersect(place(on), self.clip));
            let [[_, top], _] = place(first);
            let sight = [[f32::NEG_INFINITY, top], [f32::INFINITY, top + fit as f32 * high]];
            (self.more, self.sight) = ([first > 0, first < last], (last > 0).then_some(sight));
            away = self.glide(past, sight);
            // No more than rounding leaves of a line is none.
            let [from, to] = [LAP, fit as f32 * high - LAP].map(|at| (past + away + at) / high);
            shows = from as usize..to.ceil() as usize;
        }
        let place = |nth: usize| shifted(place(nth), [0.0, away]);
        // Of where it shows and of where it goes, and the next over those and under them.
        let near = first.min(shows.start).saturating_sub(1)..shows.end.max(first + fit) + 1;
        let near = lines.iter().enumerate().take(near.end).skip(near.start);
        let goes_on = at.is_some() && last > 0;
        self.lines.extend(near.map(|(nth, line)| Line { rect: place(nth), past: 0.0, goes_on, text: line.clone() }));
        for (nth, line) in lines.into_iter().enumerate().take(shows.end).skip(shows.start) {
            let on_line = |Range { start, end }: &Range<usize>| {
                let [start, end] = [start, end].map(|at| at.clamp(&line.start, &line.end) - line.start);
                start..end
            };
            let marks = Marks { selected: on_line(&marks.selected), heard: on_line(&marks.heard) };
            let before = at.filter(|_| caret_on == Some(nth)).and_then(|at| text.get(line.start..at));
            let before = before.map(|before| measure(before).min(width) * look.0);
            let rest = text.get(line.start..).filter(|_| at.is_none() && nth + 1 == fit);
            let kept = rest.and_then(|rest| Weight::Regular.cut(rest, width)).map(|kept| [kept, CUT].concat());
            let shown = kept.as_deref().or(text.get(line.clone())).unwrap_or_default();
            self.line(shown, look, 0.0, before, marks, place(nth))?;
        }
        Some(())
    }

    /// Draws `text`, of a size and a role, on the line `rect`, moved left by `past`, and the
    /// caret, if it is there, `at` pixels along it. Only the characters that show whole are
    /// drawn, with the `marks` on them.
    fn line(
        &mut self,
        text: &str,
        (size, role): (f32, Role),
        past: f32,
        at: Option<f32>,
        marks: Marks,
        rect: Rect,
    ) -> Option<()> {
        let [[left, top], [right, bottom]] = rect;
        if !marks.selected.is_empty() {
            let along = |at| left - past + measure(text.get(..at).unwrap_or(text)) * size;
            let [from, to] = [marks.selected.start, marks.selected.end].map(|at| along(at).clamp(left, right));
            self.solid([[from, top], [to, bottom]], self.color(Role::Chosen))?;
        }
        let (mut pen, mut underlined, before) = (left - past, None, self.level.ink.len());
        let under = top + UNDER * size;
        for (at, c) in text.char_indices() {
            let from = pen;
            pen += glyph(c).advance * size;
            if from > left - LAP && pen < right + LAP {
                let mut role = role;
                if marks.heard.contains(&at) {
                    let [start, _] = underlined.unwrap_or([from; 2]);
                    (role, underlined) = (HEARD, Some([start, pen]));
                }
                quads(c.encode_utf8(&mut [0; 4]), size, [from, top], self.color(role))
                    .try_for_each(|quad| self.ink(quad))?;
            }
        }
        if self.level.ink.len() > before {
            self.inked.push(intersect(rect, self.clip));
        }
        if let Some([from, to]) = underlined {
            self.solid([[from, under], [to, under + UNDERLINE]], self.color(HEARD))?;
        }
        let Some(at) = at else { return Some(()) };
        // Clear of the first character and of the last, and between two others.
        let back = match at {
            0.0 => CARET + 1.0,
            _ if at < measure(text) * size => CARET / 2.0,
            _ => 0.0,
        };
        let from = left - past + at - back;
        self.solid([[from, top], [from + CARET, bottom]], self.color(Role::Focus))
    }

    /// Draws the sign of an edge at `rect`, with its icon, for lines so high: lit while the user looks at that edge, as
    /// the page is flat under the keys and so nothing in it could come nearer. None once the view is full.
    fn tab(&mut self, rect: Rect, icon: Icon, line: f32, is_lit: bool) -> Option<()> {
        let (fill, border) = if is_lit { (Role::Chosen, Role::Focus) } else { (Role::Raised, Role::Muted) };
        let [[left, top], [right, bottom]] = rect;
        let surface = Surface { fill: Some(fill), border: Some(border), radius: line, ..Surface::default() };
        let middle = [(left + right) / 2.0, (top + bottom) / 2.0];
        self.all_ink = true;
        let drawn = self.surface(rect, &surface, fill, false);
        self.all_ink = false;
        drawn?;
        self.mark(Quad::new(inset([middle; 2], -TAB_ICON * line / 2.0), icon.uv(), self.color(Role::Text)))
    }

    /// Draws `surface` at `rect`: its coats, each over the last and as far within it
    /// as that one is to show. If `focused`, the focus's ring is the first, whatever
    /// else it has.
    fn surface(&mut self, rect: Rect, surface: &Surface, ground: Role, focused: bool) -> Option<()> {
        let &Surface { fill, border, framed, radius, ringed, .. } = surface;
        let radius = if focused { radius.max(ringed) } else { radius };
        let ring = |role| focused.then_some(role);
        let fill = fill.or(border.map(|_| ground));
        // Most boxes only hold others: these need not look for ink under them.
        if fill.is_none() && !focused {
            return Some(());
        }
        let border = (border, if framed { FRAME } else { BORDER });
        let coats = [(ring(Role::Focus), RING), (ring(ground), RING_GAP), border, (fill, 0.0)];
        // With no ground, what is behind a box with no fill still shows in the ring.
        let is_open = self.bare && fill.is_none() && radius < TOO_ROUND;
        self.goes_over(rect);
        let (mut within, mut has_corners) = (0.0, false);
        let mut coats = coats.into_iter().filter_map(|(role, width)| Some((role?, width))).peekable();
        while let Some((role, width)) = coats.next() {
            let (rect, radius) = (inset(rect, within), radius - within);
            let rim = (coats.peek().is_some() || is_open).then_some(width);
            // The corners of two coats at once cost the GPU half of what they do one over the other.
            let (radius, color) = (rounded(rect, radius), self.color(role));
            let disc = Quad::new(rect, ROUND, color);
            let next = coats.peek().filter(|_| !has_corners);
            let both = next.and_then(|&(next, _)| disc.with_inner(self.color(next), width, radius));
            let corners = (!has_corners).then_some(both.unwrap_or(disc));
            self.round(rect, radius, rim, color, corners)?;
            (within, has_corners) = (within + width, both.is_some());
        }
        Some(())
    }

    /// Draws `disc` in the square `rect`, and its photo, or until that is there its initials in its middle.
    fn disc(&mut self, disc: &Disc, rect: Rect, ground: Role, focused: bool) -> Option<()> {
        let [[left, top], [right, bottom]] = rect;
        let ([x, y], radius) = ([(left + right) / 2.0, (top + bottom) / 2.0], (right - left) / 2.0);
        let surface = Surface { fill: Some(Role::Raised), border: disc.ring, radius, ..Surface::default() };
        self.surface(rect, &surface, ground, focused)?;
        let size = INITIALS * 2.0 * radius;
        let at = [x - measure(&disc.initials) * size / 2.0, y - LINE_HEIGHT * size / 2.0];
        let instead = self.level.ink.len();
        quads(&disc.initials, size, at, self.color(Role::Text)).try_for_each(|quad| self.mark(quad))?;
        let Some(photo) = disc.photo else { return Some(()) };
        let rim = focus_rim(focused) + if disc.ring.is_some() { BORDER } else { 0.0 };
        self.pictured(photo, instead, inset(rect, rim), radius - rim)
    }

    /// Draws `picture` at `rect`, and what is in its place until it is there, all of it ink: a
    /// surface, and its alt in the middle. The focus's ring is within `rect`, and the picture, whole, as
    /// large as fits in what that leaves.
    fn picture(&mut self, picture: &Picture, rect: Rect, ground: Role, focused: bool) -> Option<()> {
        let &Picture { of, radii: [radius, plated], ref alt, .. } = picture;
        let shorter = (rect[1][0] - rect[0][0]).min(rect[1][1] - rect[0][1]);
        // A small one stays more square than round.
        let radius = if self.plated { plated } else { radius }.min(shorter / 6.0);
        self.surface(rect, &Surface { radius, ..Surface::default() }, ground, focused)?;
        let rim = focus_rim(focused);
        let (rect, radius) = (inset(rect, rim), (radius - rim).max(0.0));
        let [[left, top], [right, bottom]] = rect;
        let instead = self.level.ink.len();
        self.over_ink = true;
        let color = self.color(Role::Raised);
        self.round(rect, rounded(rect, radius), None, color, Some(Quad::new(rect, ROUND, color)))?;
        let aside = (bottom - top - alt.lines.len() as f32 * alt.line_height()) / 2.0;
        self.text(alt, [[left, top + aside], [right, bottom - aside]], Role::Raised)?;
        self.pictured(of, instead, picture.within(rect), radius)
    }

    /// Adds the picture `of` at `rect`, its corners round by `radius`, in place of the ink from `instead`
    /// on, as much of it as shows. None once the view is full.
    fn pictured(&mut self, of: PictureRef, instead: usize, rect: Rect, radius: f32) -> Option<()> {
        let color = if self.dimmed { dimmed([255; 4]) } else { [255; 4] };
        let place = Quad::new(rect, [[0.0; 2], [1.0; 2]], color);
        let Some(place) = clipped(place, self.clip) else { return Some(()) };
        // Only the one or the other is drawn.
        let covered: f32 = self.level.ink.iter().skip(instead).map(|quad| area(quad.rect)).sum();
        self.left.spend((area(place.rect) - covered).max(0.0), 0.0, self.floor)?;
        self.inked.push(place.rect);
        let ([[left, top], [right, bottom]], instead) = (rect, instead..self.level.ink.len());
        self.level.pictures.push(Pictured { of, instead, size: [right - left, bottom - top], radius });
        self.level.ink.push(place);
        Some(())
    }

    /// Finds whether what is drawn next, in `rect`, is over ink.
    fn goes_over(&mut self, rect: Rect) {
        let shown = intersect(rect, self.clip);
        self.over_ink =
            self.all_ink || self.inked.iter().any(|&ink| visible(intersect(inset(ink, LAP), shown)).is_some());
    }

    /// Fills `rect`, its corners round by `radius`: down its middle, either side between the
    /// corners, and the corners, quarters of this `disc`, unless the last coat's have this one's in
    /// them. If the next coat is to cover all but its `rim`, that
    /// wide, only the rim's strips are filled, and the corners.
    fn round(&mut self, rect: Rect, radius: f32, rim: Option<f32>, color: Color, disc: Option<Quad>) -> Option<()> {
        let [[left, top], [right, bottom]] = rect;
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
        let Some(disc) = disc else { return Some(()) };
        for (y, [from_y, to_y]) in [(from_y, [top, from_y + LAP]), (to_y, [to_y - LAP, bottom])] {
            for (x, [from_x, to_x]) in [from_x, to_x].into_iter().zip(sides) {
                let disc = Quad { rect: inset([[x, y]; 2], -radius), ..disc };
                if let Some(corner) = clipped(disc, [[from_x, from_y], [to_x, to_y]]) {
                    self.mark(corner)?;
                }
            }
        }
        Some(())
    }

    /// Draws `text`'s lines down `rect`, on what is filled with `ground`, its icon before the first,
    /// each as far over in it as it is aligned: only the lines and glyphs in the clip are made, walked
    /// up to its right. None once the view is full.
    fn text(&mut self, text: &Text, [[left, top], [right, _]]: Rect, ground: Role) -> Option<()> {
        // On what is chosen neither could be read.
        let role = match text.role {
            Role::Muted | Role::Accent if ground == Role::Chosen => Role::Text,
            role => role,
        };
        let from = |wide: f32| left + text.before * (right - left - wide).max(0.0);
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
            let (color, icon) = (self.color(role), text.icon.filter(|_| line == 0));
            let lead = icon.map_or(0.0, |_| text.lead() * text.size);
            let left = from(lead + text.weight.measure(at) * text.size);
            if let Some(icon) = icon {
                let above = line_top + (line_height - text.size) / 2.0;
                let rect = [[left, above], [left + text.size, above + text.size]];
                self.ink(Quad::new(rect, text.weight.uv(icon.uv()), color))?;
            }
            let glyphs = text.weight.quads(at, text.size, [left + lead, line_top], color);
            for glyph in glyphs.take_while(|&Quad { rect: [[glyph_left, _], _], .. }| glyph_left < clip_right) {
                self.ink(glyph)?;
            }
        }
        // A text of spaces covers nothing.
        if self.level.ink.len() > before {
            // The widest line goes over the least, and no other further to either side.
            let left = from(text.widest);
            let end = [left + text.widest, top + text.lines.len() as f32 * line_height];
            self.inked.push(intersect([[left, top], end], self.clip));
        }
        Some(())
    }

    /// Adds a solid quad, `rect` of `color`, as much of it as shows; or as ink, over ink.
    /// None once the view is full: of quads, or of the area they fill.
    fn solid(&mut self, rect: Rect, color: Color) -> Option<()> {
        let quad = Quad::new(rect, SOLID, color);
        if self.over_ink {
            return self.mark(quad);
        }
        let Some(quad) = clipped(quad, self.clip) else { return Some(()) };
        self.left.spend(0.0, area(quad.rect), self.floor)?;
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
        self.ink_above(quad, self.floor)
    }

    /// The same, but as much as the `floor` is to stay.
    fn ink_above(&mut self, quad: Quad, floor: Left) -> Option<()> {
        let Some(quad) = clipped(quad, self.clip) else { return Some(()) };
        self.left.spend(area(quad.rect), 0.0, floor)?;
        self.level.ink.push(quad);
        Some(())
    }
}

/// `radius`, or as much of it as the corners of `rect` have room for.
fn rounded([[left, top], [right, bottom]]: Rect, radius: f32) -> f32 {
    radius.min((right - left) / 2.0).min((bottom - top) / 2.0).max(0.0)
}

fn area([[left, top], [right, bottom]]: Rect) -> f32 {
    (right - left) * (bottom - top)
}

/// How the items in an item are drawn: how far to the left and up they are moved, their clip, and what of
/// it no pill up or down is over, the room they have, past which nothing brings what is there, what the pills
/// of those around leave free, how much of its scroll a pill in there takes at most, what is behind them, and
/// whether that is bare of any ground, the value they go by, if any, what one presses there, if anything, the
/// target that the page is which they are in, if that peeks ([`scroll`]), and whether they are on a plate.
#[derive(Clone, Copy)]
struct Inside {
    gone: [f32; 2],
    clip: Rect,
    seen: Rect,
    room: Rect,
    free: Rect,
    pill: f32,
    ground: Role,
    bare: bool,
    value: Option<f64>,
    target: Option<Target>,
    peeks: Option<Target>,
    plated: bool,
}

/// What is drawn on a text that is typed in, by the bytes in it: brighter behind what is `selected`, and the
/// words `heard` so far quieter and underlined.
struct Marks {
    selected: Range<usize>,
    heard: Range<usize>,
}

impl Inside {
    /// The same within `rect`, which cuts what is in it.
    fn cut_to(self, rect: Rect) -> Inside {
        let [clip, seen, room] = [self.clip, self.seen, self.room].map(|all| intersect(all, rect));
        Inside { clip, seen, room, ..self }
    }
}

/// How much was drawn before what is drawn whole or not at all, as something to press.
#[derive(Default)]
struct Before {
    solid: usize,
    ink: usize,
    moving: usize,
    raised: usize,
    pictures: usize,
    rising: usize,
    hits: usize,
    edges: usize,
    targets: usize,
}

impl Before {
    fn now(pen: &Pen, view: &View) -> Before {
        let Level { solid, ink, moving, raised, pictures, hits, edges, .. } = &pen.level;
        Before {
            solid: solid.len(),
            ink: ink.len(),
            moving: moving.len(),
            raised: raised.len(),
            pictures: pictures.len(),
            rising: pen.rising.len(),
            hits: hits.len(),
            edges: edges.len(),
            targets: view.targets.len(),
        }
    }

    /// Takes back what was drawn since: none of its targets show.
    fn restore(&self, pen: &mut Pen, view: &mut View) {
        pen.level.solid.truncate(self.solid);
        pen.level.ink.truncate(self.ink);
        pen.level.moving.truncate(self.moving);
        pen.level.raised.truncate(self.raised);
        pen.level.pictures.truncate(self.pictures);
        pen.rising.truncate(self.rising);
        pen.level.hits.truncate(self.hits);
        pen.level.edges.truncate(self.edges);
        pen.signs.truncate(self.edges);
        view.targets.iter_mut().skip(self.targets).for_each(|(_, shown)| *shown = None);
    }
}

impl Layout {
    /// Draws the layout with the focus and the scrolls where `kept` has them, gone on with
    /// if the layout is a newer one, and scrolled to what is to show (`scroll`). Keeps how
    /// far each scroll is now.
    pub fn draw(&self, kept: &mut Kept) -> View {
        self.searched(kept).drawn(kept, false)
    }

    /// The same of all that is in it, with each scroll where it goes.
    pub(crate) fn drawn_there(&self, kept: &mut Kept) -> View {
        let view = self.drawn(kept, true);
        // Nobody has seen it.
        kept.redraw = true;
        view
    }

    /// The same of all that is in it, with each scroll on its way, or `there`.
    fn drawn(&self, kept: &mut Kept, there: bool) -> View {
        kept.go_on(self);
        let area = area(self.panel);
        let around = inset(self.panel, -MARGIN);
        let focused = kept.focus().and_then(|focus| self.items.iter().position(|item| item.target() == Some(focus)));
        let offsets = self.offsets(focused, kept, there);
        kept.drawn(self);
        // More than there is, if there are to be no shades.
        let shaded = if kept.unshaded { f32::INFINITY } else { MAX_PANELS_INKED - PANELS_SHADED };
        let (stands, more) = self.stands(kept);
        let mut drawing = Drawing {
            layout: self,
            focused: focused.filter(|_| !kept.hides_focus),
            kept,
            offsets,
            pen: Pen {
                level: Level::default(),
                clip: around,
                inked: Vec::new(),
                all_ink: false,
                over_ink: false,
                dimmed: stands.first().is_some_and(|panel| panel.under),
                plated: false,
                bare: false,
                caret: None,
                lines: Vec::new(),
                sight: None,
                more: [false; 2],
                signs: Vec::new(),
                begins: kept.typing.begins,
                glides: [0.0; 2],
                away: 0.0,
                rising: Vec::new(),
                left: Left { quads: self.max_quads, ink: MAX_PANELS_INKED * area, solid: MAX_PANELS_FILLED * area },
                floor: Left { quads: PILL_QUADS, ink: PANELS_OF_PILLS * area, solid: 0.0 },
                shaded: Left { quads: self.max_quads / 2, ink: shaded * area, solid: 0.0 },
            },
            view: View { cut: self.cut > 0 || self.starved > 0 || more, ..View::default() },
            full: false,
            inside: vec![None; self.items.len()],
            peeking: self.peeking(kept),
            early: None,
            aside: 0..0,
            lines: self.moved_lines(kept),
            in_hand: false,
        };
        let (surface, ground) = self.ground();
        drawing.full = visible(self.panel).is_none() || drawing.pen.surface(around, surface, ground, false).is_none();
        stands.into_iter().for_each(|stand| drawing.level(stand));
        let mut left = MOVERS;
        for level in drawing.view.levels.iter_mut().rev() {
            level.moving.truncate(left);
            left -= level.moving.len();
        }
        let (Pen { caret, sight, begins, away, .. }, view) = (drawing.pen, drawing.view);
        kept.typing.begins = begins;
        if away == 0.0 {
            kept.text_stays();
        }
        View { caret, sight, away, ..view }
    }

    /// The surface that all is on, and what that is filled with: the ground of what is on it, which one
    /// that is clear has only for the gap in the focus's ring.
    fn ground(&self) -> (&'static Surface, Role) {
        match self.height > 0.0 {
            _ if self.clear => (&Surface::NONE, Role::Panel),
            true => (&PANEL_OVER, Role::Surface),
            false => (&PANEL, Role::Panel),
        }
    }
}

/// A layout as it is drawn.
struct Drawing<'a> {
    layout: &'a Layout,
    kept: &'a Kept,
    /// The item with the focus, and how far each scroll is scrolled, by item.
    focused: Option<usize>,
    offsets: Vec<f64>,
    pen: Pen,
    view: View,
    /// Whether the view is full: nothing more is drawn.
    full: bool,
    /// How what is in each item drawn is drawn.
    inside: Vec<Option<Inside>>,
    /// The pages that do not show whole, by index, each with the target it is (`scroll.rs`).
    peeking: BTreeMap<usize, Target>,
    /// The item whose surface is drawn, and it not yet, by index.
    early: Option<usize>,
    /// The items beside the text that the user types in, as a × is, while that goes on past them: they aren't drawn, so
    /// that no press that is to have it go on is on them.
    aside: Range<usize>,
    /// The splitters whose line has moved, and by how much of their room; and whether what is drawn is of the
    /// one in hand.
    lines: Vec<(NodeId, f32)>,
    in_hand: bool,
}

impl Drawing<'_> {
    /// Draws the level `stand`, unless what it is beside is not drawn or does not show.
    fn level(&mut self, stand: Stand) {
        let targets = self.view.targets.len();
        self.pen.dimmed = stand.under;
        self.pen.level.height = stand.height;
        let mut placed = None;
        if let Some((at, item)) = stand.root.and_then(|at| Some((at, self.layout.items.get(at)?))) {
            let Some(place) = self.place(item) else { return };
            self.pen.level.node = item.node;
            self.pen.level.rect = shifted(item.rect, place.gone);
            // Its boxes may stand further out than the level, which an eye aside sees aside.
            let shows = inset(self.pen.level.rect, -self.layout.line);
            self.view.volumes.retain(|&(_, volume)| visible(intersect(volume, shows)).is_none());
            // What opens is a plate itself.
            placed = Some((at, Inside { plated: true, ..place }));
        }
        self.items(stand, 0..self.layout.items.len(), placed);
        let mut level = mem::take(&mut self.pen.level);
        for (sign, out) in self.pen.signs.drain(..) {
            let ink = level.ink.len()..level.ink.len() + sign.len();
            level.ink.extend(sign);
            level.raised.extend(out.into_iter().map(|on| Raised { solid: 0..0, ink: ink.clone(), shade: 0, ..on }));
        }
        level.rounds = rounds::rounds(&level);
        self.pen.inked.clear();
        if stand.under {
            self.view.volumes.clear();
        }
        if !stand.answers() {
            level.hits.clear();
            level.scrolls.clear();
            level.swipes.clear();
            self.view.targets.iter_mut().skip(targets).for_each(|(_, shown)| *shown = None);
        } else if matches!(stand.over, Some(Over::Beside(_))) {
            // It would stay open, unseen, once what it is beside is scrolled away.
            for under in &mut self.view.levels {
                under.scrolls.clear();
                under.swipes.clear();
            }
        }
        self.view.levels.push(level);
    }

    /// How `item`, which is over the rest, is drawn: beside what it is in, where that
    /// shows, if it does, under it if there is room, or else above it, or else where there is.
    fn place(&self, item: &Item) -> Option<Inside> {
        let Inside { clip, seen, room, free, pill, target, peeks, .. } = self.on_panel();
        let on_panel = Inside { clip, seen, room, free, pill, target, peeks, ..self.around(item) };
        let Some(Over::Beside(_)) = item.over else { return Some(Inside { gone: [0.0; 2], ..on_panel }) };
        let Inside { gone, clip, .. } = (*self.inside.get(item.parent?)?)?;
        let beside = shifted(self.layout.items.get(item.parent?)?.rect, gone);
        let [[left, top], [_, bottom]] = visible(intersect(beside, clip)).map(|_| beside)?;
        let [[start, from], [end, to]] = item.rect;
        let [[leftmost, least], [rightmost, most]] = inset(self.layout.panel, EDGE * self.layout.line);
        // As `Over::place` has it in the layout, before any scroll.
        let x = left.min(rightmost - (end - start)).max(leftmost.min(left));
        let (gap, high) = (GAP * self.layout.line, to - from);
        let y = match [bottom + gap, top - gap - high] {
            [under, _] if under + high <= most => under,
            [_, above] if above >= least => above,
            _ => most - high,
        };
        Some(Inside { gone: [start - x, from - y], ..on_panel })
    }

    /// How what is around `item` has it drawn.
    fn around(&self, item: &Item) -> Inside {
        item.parent.and_then(|parent| *self.inside.get(parent)?).unwrap_or_else(|| self.on_panel())
    }

    /// How what is in nothing is drawn.
    fn on_panel(&self) -> Inside {
        let clip = self.layout.panel;
        let pill = f32::INFINITY;
        let (surface, ground) = self.layout.ground();
        let (gone, room, free) = ([0.0; 2], clip, clip);
        let bare = surface == &Surface::NONE;
        let seen = clip;
        // With no surface to end at, what stands at its edge has its shade and the focus's ring on that side too.
        let clip = if bare { inset(clip, -MARGIN) } else { clip };
        Inside {
            gone,
            clip,
            seen,
            room,
            free,
            pill,
            ground,
            bare,
            value: None,
            target: None,
            peeks: None,
            plated: false,
        }
    }

    /// Draws the `part` of the items that is on `stand`, the root of either, if it has one, as `placed` says.
    fn items(&mut self, stand: Stand, part: Range<usize>, placed: Option<(usize, Inside)>) {
        let layout = self.layout;
        let (mut before, mut pressed_end) = (Before::default(), 0);
        // The scrolls that what is drawn is in, and the lines that have moved of the splitters that it is in, for
        // what goes over all that is in those; and where the last such line ends.
        let (mut open, mut line_end): (Vec<usize>, _) = (Vec::new(), 0);
        // What is left out as the app's bar.
        let mut bar = 0..0;
        for (i, item) in layout.on(stand).filter(|(i, _)| part.contains(i)) {
            if i < line_end {
                continue;
            }
            self.close(stand, &mut open, i);
            let placed = placed.filter(|&(root, _)| root == i).map(|(_, place)| place);
            if placed.is_none()
                && let Some(within) = self.moved_line(item)
            {
                open.push(i);
                line_end = item.end;
                if let Some(at) = self.inside.get_mut(i) {
                    *at = Some(within);
                }
                continue;
            }
            let within = placed.unwrap_or_else(|| self.around(item));
            let early = self.early.take_if(|&mut early| early == i).is_some();
            let Inside { gone, clip, room, ground, .. } = within;
            let peeks = within.peeks.or_else(|| self.peeking.get(&i).copied());
            self.pen.dimmed = stand.under || peeks.is_some();
            let target = item.target();
            let value = self.kept.value(item).unwrap_or(within.value);
            let value = if self.in_hand { Some(IN_HAND) } else { value };
            let here = peeks.or(target).or(within.target.filter(|_| !item.disabled));
            let within = Inside { value, target: here, peeks, ..within };
            let what = item.turned_on(within.value).unwrap_or(&item.what);
            let [rect, content] = [item.rect, item.content].map(|rect| shifted(rect, gone));
            // A disc and a picture are pressed where they show.
            let rect = match what {
                What::Disc(_) => squared(rect),
                What::Picture(picture) => picture.within(rect),
                _ => rect,
            };
            // Of the box around a label, which may be pressed, nothing is missing as long as all of the
            // label is there: so only what is seen counts here, while a scroll goes on for that too.
            let seen = visible(what.text().map_or(rect, |text| written(text, content))).filter(|_| !what.is_room());
            self.view.cut |= seen.is_some_and(|seen| intersect(seen, inset(room, -ROUNDING)) != seen);
            let inner = i < pressed_end;
            // What is in one that goes around others may show with some of them.
            if target.is_some_and(|target| target.part != Part::Around) && !inner {
                (before, pressed_end) = (Before::now(&self.pen, &self.view), item.end);
            }
            let drawn = [self.pen.level.solid.len(), self.pen.level.ink.len()];
            let mut shown = None;
            if layout.bar == Some(i) {
                self.view.bar = visible(intersect(rect, clip));
                if self.kept.leaves_out_bar {
                    bar = i..item.end;
                }
            }
            let is_left_out = item.starved || self.aside.contains(&i) || bar.contains(&i);
            if !is_left_out && visible(intersect(reach(what, rect, content), clip)).is_some() {
                if layout.is_room(i) {
                    // What is in it is as wide as it is to be at least.
                    let [from, to] = intersect(content, clip);
                    let is_wide = |[[left, _], [right, _]]: Rect| right - left <= to[0] - from[0] + ROUNDING;
                    self.view.room = layout.items.get(i + 1).filter(|item| is_wide(item.rect)).map(|_| content);
                }
                (self.pen.clip, self.pen.plated, self.pen.bare) = (clip, within.plated, within.bare);
                let raised = self.stands_out(i, item, what, rect, within, inner).filter(|_| !self.full);
                // One whose surface is drawn has its shade.
                let shaded = match what {
                    What::Box(surface) if !early => Some((rect, surface.radius)),
                    _ => None,
                };
                let raised = raised.map(|raised| self.pen.rise(raised, shaded));
                self.pen.rising.extend(raised.map(|raised| Rising { at: i, end: item.end, raised }));
                let ringed = self.ringed(i);
                let mut draw = || match (what, item.node) {
                    (What::Field(field), Some(node)) => {
                        let (text, caret, heard) = self.kept.shown(node, field);
                        self.pen.glides = self.kept.text_glides(node, &text, caret);
                        let drawn = self.pen.field(field, &text, caret, heard, rect);
                        self.view.lines.push((node, mem::take(&mut self.pen.lines)));
                        drawn
                    }
                    _ if early => Some(()),
                    _ => self.pen.draw(what, rect, content, ground, ringed),
                };
                if self.full {
                    self.view.cut = true;
                } else if draw().is_some() && self.edges(stand, i, item, within).is_some() {
                    shown = visible(intersect(rect, within.seen));
                } else {
                    (self.full, self.view.cut) = (true, true);
                    if i < pressed_end {
                        before.restore(&mut self.pen, &mut self.view);
                    }
                }
            }
            if let Some(motion) = item.motion.filter(|_| shown.is_some() && target.is_none()) {
                self.moves(item, motion, drawn, within);
            }
            let covers = matches!(what, What::Box(surface) if surface.fill.or(surface.border).is_some());
            // Nothing in it can be pressed.
            let shows = shown.filter(|_| peeks.is_none());
            if let Some((node, swipes)) = item.node.and_then(|node| layout.swipes.get_key_value(&node))
                && let Some(rect) = shows
            {
                self.pen.level.swipes.push((rect, *node, swipes.clone()));
            }
            let holds = target.is_some() || covers;
            if let Some(rect) = shown.filter(|_| holds || item.disabled) {
                self.pen.level.hits.push((rect, within.target));
                self.view.pages.extend(peeks);
            }
            self.view.targets.extend(target.map(|target| (target, shows)));
            if let Some((press, at)) = item.press.as_ref().zip(shows) {
                self.view.has(&press.does, at);
            }
            let inside = match (what, item.node) {
                (What::Volume(_), Some(node)) => {
                    let whole = |clip| visible(rect).is_some() && is_whole(rect, clip);
                    if !item.starved && whole(clip) && stand.root.is_none() && peeks.is_none() {
                        self.view.volumes.push((node, intersect(rect, clip)));
                    } else if !whole(room) || stand.root.is_some() {
                        // Cut where no scroll brings it, or empty; or on a level that is in
                        // front, as a volume's boxes stand on the panel.
                        self.view.cut = true;
                    }
                    within
                }
                (What::Scroll, _) => {
                    open.push(i);
                    let offset = self.offsets.get(i).copied().unwrap_or_default() as f32;
                    let inside = self.layout.within(item, offset, within, self.kept);
                    let shows = visible(intersect(rect, within.seen)).zip(item.node).filter(|_| peeks.is_none());
                    let more = |node| item.across.then(|| [Way::Up, Way::Down].map(|way| self.kept.more(node, way)));
                    self.pen.level.scrolls.extend(shows.map(|(rect, node)| (rect, node, more(node))));
                    inside
                }
                (What::Clip, _) => within.cut_to(rect),
                // What is on a surface, or in something to press, is not drawn beside it.
                (What::Box(surface), _) => Inside {
                    plated: within.plated || surface.stands == Stands::Plate,
                    ground: surface.fill.unwrap_or(ground),
                    bare: within.bare && !covers,
                    ..if holds { within.cut_to(rect) } else { within }
                },
                _ => within,
            };
            if item.value.is_some() {
                self.chosen(i, item, inside);
            }
            if let Some(at) = self.inside.get_mut(i) {
                *at = Some(inside);
            }
        }
        self.close(stand, &mut open, part.end);
    }

    /// Adds the edges that the text goes on past in the `item` at `at`, if that is the field that the user is typing
    /// in, and draws their signs. None once the view is full.
    fn edges(&mut self, stand: Stand, at: usize, item: &Item, within: Inside) -> Option<()> {
        let (layout, more) = (self.layout, mem::take(&mut self.pen.more));
        let over = item.parent.and_then(|parent| layout.items.get(parent));
        let (What::Field(field), Some(over), Some(target), Some(sight)) =
            (&item.what, over, within.target, self.pen.sight.filter(|_| stand.answers()))
        else {
            return Some(());
        };
        let around = self.around(over);
        // Clear of the pills of the scrolls that it is in, but past the sides of those; and on the panel itself as far
        // as its own surface goes.
        let ([[_, top], [_, bottom]], [from, to]) = (around.seen, layout.panel);
        let out = |at: f32, edge: f32| if at == edge { MARGIN } else { 0.0 };
        let [[left, _], [right, _]] = inset(around.seen, -MARGIN);
        let clip = [[left, top - out(top, from[1])], [right, bottom + out(bottom, to[1])]];
        let is_across = field.holds != Holds::Lines;
        // Of one line, all is turned over: from the left to the right is down.
        let turned = |rect: Rect| if is_across { rect.map(|[x, y]| [y, x]) } else { rect };
        let shows = intersect(shifted(over.rect, around.gone), clip);
        let ([[left, top], [right, bottom]], [[_, from], [_, to]]) = (turned(shows), turned(sight));
        if is_across && more[1] {
            self.aside = at + 1..over.end;
        }
        let line = LINE_HEIGHT * field.size;
        let (out, long) = (EDGE_OUT * line, if is_across { TAB_ACROSS } else { TAB });
        let icons = if is_across {
            [Icon::ChevronLeft, Icon::ChevronRight]
        } else {
            [Icon::ChevronUp, Icon::ChevronDown]
        };
        let ends = [(Way::Up, top, [top - out, from]), (Way::Down, bottom, [to, bottom + out])];
        let (middle, half) = ((left + right) / 2.0, (long * line).min(right - left) / 2.0);
        for (((way, on, [start, end]), icon), _) in ends.into_iter().zip(icons).zip(more).filter(|&(_, more)| more) {
            let tab = turned([[middle - half, on - TAB_OUT * line], [middle + half, on + TAB_OUT * line]]);
            // None, where the field is cut right at a line.
            if let Some(strip) = visible(intersect(turned([[left, start], [right, end]]), clip)) {
                let drawn = self.pen.level.ink.len();
                self.pen.clip = clip;
                self.pen.tab(tab, icon, line, self.kept.looks_past() == Some(way))?;
                let sign = self.pen.level.ink.split_off(drawn);
                // The innermost first, as all that stands out is.
                let out = self.pen.rising.iter().rev().map(|rising| rising.raised.clone()).collect();
                self.pen.level.edges.push(Edge { way, target, strip, tab: intersect(tab, strip) });
                self.pen.signs.push((sign, out));
            }
        }
        Some(())
    }

    /// How `item` is drawn if it is a line that has moved: where it is now.
    fn moved_line(&self, item: &Item) -> Option<Inside> {
        let &(_, by) = self.lines.iter().find(|&&(splitter, _)| item.is_line_of(splitter))?;
        let (down, room) = self.layout.sides(item)?;
        let around = self.around(item);
        let [x, y] = around.gone;
        let gone = if down { [x, y - by * room] } else { [x - by * room, y] };
        Some(Inside { gone, ..around })
    }

    /// Draws the line at `at`, which has moved, as `within` says, over both sides of its splitter.
    fn line(&mut self, stand: Stand, at: usize, item: &Item, within: Inside) {
        let over = shifted(item.rect, within.gone);
        self.view.volumes.retain(|&(_, volume)| visible(intersect(volume, over)).is_none());
        self.in_hand = item.node.is_some_and(|node| self.kept.holds_line_of(node));
        self.items(stand, at..item.end, Some((at, within)));
        self.in_hand = false;
    }

    /// Draws the surface of the one chosen of those in the `item` at `at`, if it is to go over
    /// from one to another: before them all, to pass under their labels, and apart from the
    /// focus's ring, which stays. One that does not show is left out, as anything is.
    fn chosen(&mut self, at: usize, item: &Item, within: Inside) {
        let Some(motion) = item.node.map(Motion::Goes) else { return };
        let items = self.layout.items.iter().enumerate().take(item.end).skip(at);
        let mut going = items.filter(|(_, one)| one.press.is_some() && one.motion == Some(motion) && !one.starved);
        let one = going.find_map(|(n, one)| match one.turned_on(within.value)? {
            What::Box(surface) => Some((n, one, *surface)),
            _ => None,
        });
        let (Some((n, one, surface)), false) = (one, self.full) else { return };
        let (mut rect, mut radius) = (shifted(one.rect, within.gone), surface.radius);
        if visible(intersect(rect, within.clip)).is_none() {
            return;
        }
        self.early = Some(n);
        let before = Before::now(&self.pen, &self.view);
        (self.pen.clip, self.pen.bare) = (within.clip, within.bare);
        let raised = self.stands_out(n, one, &What::Box(surface), rect, within, false);
        let draw = || {
            let raised = raised.map(|raised| self.pen.rise(raised, Some((rect, radius))));
            if self.ringed(n) {
                self.pen.surface(rect, &Surface { radius, ..Surface::default() }, within.ground, true)?;
                (rect, radius) = (inset(rect, RING + RING_GAP), radius - RING - RING_GAP);
            }
            let drawn = [self.pen.level.solid.len(), self.pen.level.ink.len()];
            self.pen.surface(rect, &Surface { radius, ..surface }, within.ground, false)?;
            raised.into_iter().for_each(|raised| self.pen.risen(raised));
            Some(drawn)
        };
        match draw() {
            Some(drawn) => self.moves(one, motion, drawn, within),
            None => {
                (self.full, self.view.cut) = (true, true);
                before.restore(&mut self.pen, &mut self.view);
            }
        }
    }

    /// Whether the item `at` has the focus's ring.
    fn ringed(&self, at: usize) -> bool {
        self.focused == Some(at) && self.kept.rings_focus()
    }

    /// Has what `item` drew, since the level had `drawn` so many solid quads and ink, move by
    /// `motion`, if it shows whole, and so does the box it is in, `within` its own. What comes
    /// over that box is ink, as it may be over what moves there.
    fn moves(&mut self, item: &Item, motion: Motion, drawn: [usize; 2], Inside { gone, clip, .. }: Inside) {
        let Some(around) = item.parent.and_then(|parent| self.layout.items.get(parent)) else { return };
        let Level { solid, ink, moving, .. } = &mut self.pen.level;
        let (solid, ink) = (drawn[0]..solid.len(), drawn[1]..ink.len());
        let [own, box_around] = [item.rect, around.rect].map(|rect| shifted(rect, gone));
        let whole = [own, box_around].iter().all(|&rect| is_whole(rect, clip));
        if (solid.is_empty() && ink.is_empty()) || !whole {
            return;
        }
        let left = item.rect[0][0] - around.rect[0][0];
        let right = (around.rect[1][0] - item.rect[1][0]).max(0.0);
        moving.push(Moving { solid, ink, motion, left, right });
        self.pen.inked.push(box_around);
    }

    /// Ends the scrolls of `open`, and the splitters of its lines, that end before the item `at`: draws what
    /// is over them.
    fn close(&mut self, stand: Stand, open: &mut Vec<usize>, at: usize) {
        let items = &self.layout.items;
        let goes_on = |one: usize| {
            let item = items.get(one)?;
            let all = if item.what == What::Scroll { item } else { items.get(item.parent?)? };
            (all.end > at).then_some(())
        };
        while let Some(one) = open.pop_if(|&mut one| goes_on(one).is_none()) {
            self.pen.all_risen(Some(one), at);
            let (Some(item), Some(&Some(within))) = (self.layout.items.get(one), self.inside.get(one)) else {
                continue;
            };
            if item.what != What::Scroll {
                self.line(stand, one, item, within);
                continue;
            }
            self.pen.clip = within.clip;
            self.pen.dimmed = stand.under || within.peeks.is_some();
            if !self.full && self.layout.bars(one, item, within, &mut self.pen).is_none() {
                (self.full, self.view.cut) = (true, true);
            }
            // Those in a page that is only there to be seen do nothing.
            if within.peeks.is_some() {
                continue;
            }
            let (around, pen) = (self.around(item), &mut self.pen);
            let floor = mem::take(&mut pen.floor);
            self.view.cut |= self.layout.pills(item, within, around, pen, &mut self.view, self.kept).is_none();
            pen.floor = floor;
        }
        self.pen.all_risen(None, at);
    }
}

/// How wide the focus's ring is around what is `focused`, with the gap within it.
fn focus_rim(focused: bool) -> f32 {
    if focused { RING + RING_GAP } else { 0.0 }
}

/// The largest square in the middle of a rectangle.
fn squared([[left, top], [right, bottom]]: Rect) -> Rect {
    let [x, y] = [(left + right) / 2.0, (top + bottom) / 2.0];
    inset([[x, y]; 2], -(x - left).min(y - top))
}

/// Where `what`, its box at `rect` and inside its padding `content`, may draw: its
/// box, and its text, which may go beyond it, with an em around for its glyphs.
fn reach(what: &What, rect: Rect, content: Rect) -> Rect {
    let Some(text) = what.text() else { return rect };
    let ([[left, top], [right, bottom]], [[from_x, from_y], _]) = (rect, content);
    let [_, [to_x, to_y]] = inset(written(text, content), -text.size);
    [[left.min(from_x - text.size), top.min(from_y - text.size)], [(right + text.size).max(to_x), bottom.max(to_y)]]
}

/// Where the lines of `text` are in its place, `content`.
fn written(text: &Text, [[left, top], [right, _]]: Rect) -> Rect {
    let left = left + text.before * (right - left - text.widest).max(0.0);
    [[left, top], [left + text.widest, top + text.lines.len() as f32 * text.line_height()]]
}

/// `quad` cut to `clip`, its rectangle of the atlas cut with it; None if none of
/// it is in the clip. One that isn't cut stays as it is, with no rounding.
fn clipped(quad: Quad, clip: Rect) -> Option<Quad> {
    let Quad { rect, uv, .. } = quad;
    let cut = visible(intersect(rect, clip))?;
    if cut == rect {
        return Some(quad);
    }
    let ([[left, top], [right, bottom]], [[u, v], [to_u, to_v]]) = (rect, uv);
    let at =
        |[x, y]: [f32; 2]| [u + (to_u - u) * (x - left) / (right - left), v + (to_v - v) * (y - top) / (bottom - top)];
    Some(Quad { rect: cut, uv: cut.map(at), ..quad })
}

/// `rect`, unless it is empty.
pub(crate) fn visible(rect: Rect) -> Option<Rect> {
    let [[left, top], [right, bottom]] = rect;
    (left < right && top < bottom).then_some(rect)
}

fn contains([[left, top], [right, bottom]]: &Rect, [x, y]: [f32; 2]) -> bool {
    (*left..*right).contains(&x) && (*top..*bottom).contains(&y)
}

fn intersect([[left, top], [right, bottom]]: Rect, [[clip_left, clip_top], [clip_right, clip_bottom]]: Rect) -> Rect {
    [[left.max(clip_left), top.max(clip_top)], [right.min(clip_right), bottom.min(clip_bottom)]]
}

/// Whether all of `rect` is in `clip`, but for what rounding leaves.
fn is_whole(rect: Rect, clip: Rect) -> bool {
    let rect = inset(rect, 0.01);
    intersect(rect, clip) == rect
}

/// `rect` with each side `by` nearer its middle.
fn inset([[left, top], [right, bottom]]: Rect, by: f32) -> Rect {
    [[left + by, top + by], [right - by, bottom - by]]
}

/// `rect` moved to the left by `x` and up by `y`.
pub(crate) fn shifted([[left, top], [right, bottom]]: Rect, [x, y]: [f32; 2]) -> Rect {
    [[left - x, top - y], [right - x, bottom - y]]
}

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
