//! What the crate's tests share: documents laid out and drawn, and what is in them. A
//! kind's tests start with its texts and icons being readable ([`assert_readable`]).

use s4_protocol::{
    Document, DocumentStore, Identifier, Limits, NodeId, Route, TypeRef, UiEvent, Value, Viewport, WidgetInstance,
};
use s4_rui::{Node, Tone, view};

use super::*;
use crate::{Icon, Key, Part, layout::Item, max_quads};

/// A panel 40 `ch` across and 12 lines down: a `ch` is 16 pixels, a line 31, and the
/// body's em 25.
pub(crate) const VIEWPORT: Viewport = Viewport { columns: 40, rows: 12, pixel_width: 640, pixel_height: 372 };
pub(crate) const WIDTH: f32 = VIEWPORT.pixel_width as f32;
pub(crate) const HEIGHT: f32 = VIEWPORT.pixel_height as f32;
pub(crate) const EM: f32 = 25.0;
pub(crate) const CH: f32 = WIDTH / VIEWPORT.columns as f32;
pub(crate) const LINE: f32 = 31.0;
/// How high a button and a list's row are.
pub(crate) const ROW: f32 = 2.0 * LINE;

/// Every tone a widget may have.
pub(crate) const TONES: [Tone; 5] = [Tone::Neutral, Tone::Info, Tone::Success, Tone::Warn, Tone::Danger];

/// The shell's panel: 1.2 m by 0.8 m at 2.5 m, at 47 pixels a degree, its body
/// text 24 pixels to an em.
pub(crate) const SHELL: Viewport = Viewport { columns: 83, rows: 28, pixel_width: 1292, pixel_height: 861 };

/// A picture `width` by `height` pixels large: the start of a PNG, which says so.
pub(crate) fn png([width, height]: [u32; 2]) -> s4_rui::Picture {
    let sides = [width, height].map(u32::to_be_bytes).concat();
    s4_rui::Picture::png([b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR", &sides[..]].concat()).unwrap()
}

/// `root`, as the shell keeps it: committed by S4 under the shell's limits.
pub(crate) fn committed(root: WidgetInstance) -> Document {
    let document =
        Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root: Box::new(root), focus: None };
    let mut store = DocumentStore::new(Limits { max_nodes: 4096, max_depth: 32, ..Limits::default() });
    store.adopt(document).unwrap();
    store.document().unwrap().clone()
}

/// `document` as the shell has it, of `revision`, the last event the app had being
/// `input_ack`.
pub(crate) fn stored(document: &Document, revision: u64, input_ack: u64) -> DocumentStore {
    let mut store = DocumentStore::new(Limits::default());
    store.adopt(Document { revision, input_ack, ..document.clone() }).unwrap();
    store
}

/// What an app's view of `root` sends.
pub(crate) fn document(root: impl Into<Node<()>>) -> Document {
    committed(s4_rui::View::new(root).into_protocol())
}

pub(crate) fn kind(id: &str) -> TypeRef {
    TypeRef::new(Identifier::new(id).unwrap(), 1).unwrap()
}

pub(crate) fn text(id: NodeId, value: &str) -> WidgetInstance {
    let mut node = WidgetInstance::leaf(id, kind("s4.text"));
    node.props.insert("text".into(), Value::Text(value.into()));
    node
}

/// `document` laid out in `VIEWPORT`.
pub(crate) fn laid_out(document: &Document) -> Layout {
    Layout::new(document, VIEWPORT)
}

/// `layout` drawn with `focus`, for the first time.
pub(crate) fn drawn(layout: &Layout, focus: Option<Target>) -> View {
    redrawn(layout, focus, &mut Kept::default())
}

/// `layout` drawn with the focus moved to `focus`, and else as `kept` has it.
pub(crate) fn redrawn(layout: &Layout, focus: Option<Target>, kept: &mut Kept) -> View {
    kept.focus_on(focus);
    layout.draw(kept)
}

/// `layout` drawn after each of `keys`, none of which sends anything, the last time.
pub(crate) fn typed(layout: &Layout, kept: &mut Kept, keys: &[Key]) -> View {
    let mut view = layout.draw(kept);
    for &key in keys {
        assert_eq!(layout.key(&view, kept, key), None);
        view = layout.draw(kept);
    }
    view
}

/// `root` laid out, and drawn.
pub(crate) fn shown(root: impl Into<Node<()>>) -> (Layout, Kept, View) {
    let (layout, mut kept) = (laid_out(&document(root)), Kept::default());
    let view = layout.draw(&mut kept);
    (layout, kept, view)
}

/// An app's view, used as it is on a panel: the app answers nothing, but to [`Used::refuse`].
pub(crate) struct Used<M> {
    app: s4_rui::View<M>,
    document: Document,
    pub layout: Layout,
    pub kept: Kept,
    sent: u64,
}

impl<M: Clone + 'static> Used<M> {
    /// The view of what `root` gives, laid out.
    pub fn new<N: Into<Node<M>>>(root: impl Fn() -> N) -> Self {
        let document = committed(s4_rui::View::new(root()).into_protocol());
        let layout = laid_out(&document);
        Self { app: s4_rui::View::new(root()), document, layout, kept: Kept::default(), sent: 0 }
    }

    /// It as it shows now.
    pub fn view(&mut self) -> View {
        self.layout.draw(&mut self.kept)
    }

    /// Types `key`: what the app is told, if anything is sent, which it must understand.
    pub fn key(&mut self, key: Key) -> Option<M> {
        let event = sends(&self.layout, &mut self.kept, key, self.sent + 1)?;
        self.told(event)
    }

    /// Presses what is `on` a target, or on nothing: what the app is told, as by a key.
    pub fn select(&mut self, on: Option<Target>) -> Option<M> {
        let view = self.view();
        let event = self.layout.select(&view, &mut self.kept, on);
        let event = reported(&self.layout, &mut self.kept, event, self.sent + 1)?;
        self.told(event)
    }

    /// Presses `at` this point of the panel, beside all that is to press: what the app is told.
    pub fn beside(&mut self, at: [f32; 2]) -> Option<M> {
        let view = self.view();
        assert_eq!(view.target(at), None);
        let event = self.layout.beside(&view, &self.kept, at)?;
        self.told(event)
    }

    /// Swipes so `at` this point of the panel: what the app is told.
    pub fn swipe(&mut self, at: [f32; 2], swipe: Swipe) -> Option<M> {
        let view = self.view();
        let event = self.layout.swiped(&view, at, swipe)?;
        self.told(event)
    }

    /// Presses its target at `index`, in the order of the tree, and has no focus then: what the
    /// app is told, as by a key.
    pub fn press(&mut self, index: usize) -> Option<M> {
        let target = self.view().targets()[index].0;
        self.kept.focus_on(Some(target));
        let told = self.key(Key::Enter);
        self.kept.focus_on(None);
        told
    }

    /// The app has had the first `events` that were sent, and takes none of them.
    pub fn refuse(&mut self, events: u64) {
        self.kept.settle(&stored(&self.document, 1, events));
    }

    fn told(&mut self, event: UiEvent) -> Option<M> {
        self.sent += 1;
        Some(self.app.dispatch(event.clone()).unwrap_or_else(|| panic!("{event:?}")))
    }
}

/// What the app is sent, as the event `sequence`, by `key` in `layout` as `kept` has it, but
/// where the focus is.
pub(crate) fn sends(layout: &Layout, kept: &mut Kept, key: Key, sequence: u64) -> Option<UiEvent> {
    let view = layout.draw(kept);
    let event = layout.key(&view, kept, key);
    reported(layout, kept, event, sequence)
}

/// What the app is sent as the event `sequence`, `event` or else what `kept` is to report of
/// `layout`.
fn reported(layout: &Layout, kept: &mut Kept, mut event: Option<UiEvent>, sequence: u64) -> Option<UiEvent> {
    while let Some(report) = kept.report() {
        kept.sent(&report, sequence, layout);
        event = event.or(Some(report).filter(|report| !matches!(report, UiEvent::Focus { .. })));
    }
    event
}

/// What is pressed as a whole, as a button, of `node`; and the row of `list` at `index`.
pub(crate) fn whole(node: NodeId) -> Target {
    Target { node, part: Part::Whole }
}

pub(crate) fn row(list: NodeId, index: u64) -> Target {
    Target { node: list, part: Part::Item(index) }
}

/// The item showing the text `value`.
pub(crate) fn item<'a>(layout: &'a Layout, value: &str) -> &'a Item {
    layout.items.iter().find(|item| item.what.text().is_some_and(|text| text.text == value)).unwrap()
}

pub(crate) fn rect_of(layout: &Layout, value: &str) -> Rect {
    item(layout, value).rect
}

/// The boxes that are filled, each before what is in it.
pub(crate) fn filled(layout: &Layout) -> Vec<Rect> {
    let filled = |item: &&Item| matches!(item.what, What::Box(Surface { fill: Some(_), .. }));
    layout.items.iter().filter(filled).map(|item| item.rect).collect()
}

/// The boxes that are filled with `role`.
pub(crate) fn filled_with(layout: &Layout, role: Role) -> Vec<Rect> {
    let filled = |item: &&Item| matches!(item.what, What::Box(Surface { fill, .. }) if fill == Some(role));
    layout.items.iter().filter(filled).map(|item| item.rect).collect()
}

/// What shows of an item: a surface, its fill and its border; an icon; a text; a
/// disc, its initials and its ring; or the alt of a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mark<'a> {
    Surface(Option<Role>, Option<Role>),
    Icon(Icon, Role),
    Text(&'a str, Role),
    Disc(&'a str, Option<Role>),
    Picture(&'a str),
}

/// What shows of `layout`, in order: a kind's tests have it for how the kind looks.
pub(crate) fn marks(layout: &Layout) -> Vec<Mark<'_>> {
    let marks = layout.items.iter().filter_map(|item| match &item.what {
        What::Box(Surface { fill: None, border: None, .. })
        | What::Clip
        | What::Scroll
        | What::Volume(_)
        | What::Plot(_) => None,
        What::Box(Surface { fill, border, .. }) => Some(Mark::Surface(*fill, *border)),
        What::Icon(icon, role) => Some(Mark::Icon(*icon, *role)),
        What::Text(text) => Some(Mark::Text(&text.text, text.role)),
        What::Field(field) => Some(Mark::Text(&field.value, field.role)),
        What::Disc(disc) => Some(Mark::Disc(&disc.initials, disc.ring)),
        What::Picture(picture) => Some(Mark::Picture(&picture.alt.text)),
    });
    marks.collect()
}

/// A plate, as [`marks`] has it.
pub(crate) const A_PLATE: Mark = Mark::Surface(Some(Role::Surface), Some(Role::Border));

/// All the texts of `layout`, in the order of the tree.
pub(crate) fn texts(layout: &Layout) -> Vec<&str> {
    layout.items.iter().filter_map(|item| Some(item.what.text()?.text.as_str())).collect()
}

/// The button or the row that the text `value` is in.
pub(crate) fn around<'a>(layout: &'a Layout, value: &str) -> &'a Item {
    &layout.items[item(layout, value).parent.unwrap()]
}

/// The list the first row in `layout` is of.
pub(crate) fn list_of(layout: &Layout) -> NodeId {
    layout
        .items
        .iter()
        .find_map(|item| match item.target() {
            Some(Target { node, part: Part::Item(_) }) => Some(node),
            _ => None,
        })
        .unwrap()
}

/// The rows of the view that show at their start, in part at least, from the top down.
pub(crate) fn rows(view: &View) -> Vec<u64> {
    let mut rows: Vec<u64> = (0..VIEWPORT.pixel_height)
        .filter_map(|y| match view.target([EM, y as f32 + 0.5]) {
            Some(Target { part: Part::Item(index), .. }) => Some(index),
            _ => None,
        })
        .collect();
    rows.dedup();
    rows
}

/// The one level of `view`.
pub(crate) fn level(view: &View) -> &Level {
    let [level] = view.levels() else { panic!("{:?}", view.levels()) };
    level
}

/// All the quads of `view`, as they are drawn over each other.
pub(crate) fn all(view: &View) -> Vec<Quad> {
    view.levels().iter().flat_map(|Level { solid, ink, .. }| solid.iter().chain(ink).copied()).collect()
}

/// The colours of `view`'s surfaces, each over the last.
pub(crate) fn fills(view: &View) -> Vec<Color> {
    let mut fills: Vec<_> = level(view).solid.iter().map(|quad| quad.color).collect();
    fills.dedup();
    fills
}

/// Where `view` shows `icon`.
pub(crate) fn icons(view: &View, icon: Icon) -> Vec<Rect> {
    level(view).ink.iter().filter(|quad| is_of(quad, icon.uv())).map(|quad| quad.rect).collect()
}

/// How many round shapes `view` has of `role`, by their four corners.
pub(crate) fn discs(view: &View, role: Role) -> usize {
    level(view).ink.iter().filter(|quad| is_corner(quad) && quad.color == role.color()).count() / 4
}

/// Where `view` has the accent, all of it: around the one that is chosen, or on what is lit.
pub(crate) fn accented(view: &View) -> Rect {
    let accented = all(view).into_iter().filter(|quad| quad.color == Role::Accent.color());
    let around = |[a, b]: Rect, [c, d]: Rect| [[a[0].min(c[0]), a[1].min(c[1])], [b[0].max(d[0]), b[1].max(d[1])]];
    accented.map(|quad| quad.rect).reduce(around).unwrap()
}

/// Every quad is in the panel, but for those of its own surface, drawn first, which goes
/// around it, and there are no more than `max_quads`; the solid ones are opaque.
pub(crate) fn assert_in_panel(view: &View) {
    assert!(all(view).len() <= max_quads(VIEWPORT));
    for (nth, Level { solid, ink, pictures, .. }) in view.levels().iter().enumerate() {
        // Each is in the ink after what is in its place, which is all its own.
        assert!(
            pictures.iter().all(|Pictured { instead, .. }| instead.start <= instead.end && instead.end < ink.len())
        );
        assert!(pictures.is_sorted_by(|last, next| last.instead.end < next.instead.start));
        assert!(solid.iter().all(|quad| quad.uv == [SOLID[0]; 2] && quad.color[3] == u8::MAX));
        for (quads, own) in [(solid, 3), (ink, 4)] {
            for (n, &Quad { rect, slant: [right, down], .. }) in quads.iter().enumerate() {
                let around = if nth == 0 && n < own { MARGIN } else { 0.0 };
                assert!(visible(rect).is_some(), "{rect:?}");
                // It goes as far beyond its rectangle as it slants.
                for by in [[0.0; 2], [right, 0.0], [0.0, down]] {
                    let rect = rect.map(|[x, y]| [x + by[0], y + by[1]]);
                    assert_eq!(intersect(rect, inset([[0.0; 2], [WIDTH, HEIGHT]], -around)), rect);
                }
            }
        }
    }
}

pub(crate) fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// How bright `color` is, as WCAG has it.
pub(crate) fn luminance([r, g, b, _]: Color) -> f32 {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

pub(crate) fn contrast(a: Color, b: Color) -> f32 {
    let [a, b] = [a, b].map(luminance);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Whether `quad` shows what is at `uv` in the atlas, or a part of it, but for rounding.
fn is_of(quad: &Quad, uv: Rect) -> bool {
    intersect(quad.uv, inset(uv, -1e-4)) == quad.uv
}

/// Whether `quad` is of the atlas's disc: a corner.
pub(crate) fn is_corner(quad: &Quad) -> bool {
    is_of(quad, ROUND)
}

/// Whether `quad` is of a shade: soft, its `uv` below zero, or zero at the atlas's edge.
pub(crate) fn is_soft(quad: &Quad) -> bool {
    quad.uv.concat().iter().all(|at| *at <= 0.0)
}

/// The quads of a surface with no border: down its middle and either side, and its
/// corners; of a pill, which has no sides; of a pill's border; and of a pill with one, whose corners have both.
pub(crate) const SURFACE: usize = 3 + 4;
pub(crate) const PILL: usize = 1 + 4;
pub(crate) const RIM: usize = 2 + 4;
pub(crate) const RIMMED: usize = RIM + PILL - 4;
/// And those of the shade around what stands out: two less around a pill.
pub(crate) const SHADED: usize = 4 + 4;

/// Every text and icon of `root` has a contrast of at least 4.5 to 1 with what it is
/// drawn on, and every line and track of 2 to 1, whatever has the focus, and all of it
/// shows; and wherever one looks on what can be pressed, a target is found. A kind has it
/// hold for its every state.
pub(crate) fn assert_readable(root: impl Into<Node<()>>) {
    assert_document_readable(&document(root));
}

pub(crate) fn assert_document_readable(document: &Document) {
    let layout = Layout::new(document, SHELL);
    let focuses = layout.items.iter().map(Item::target).filter(Option::is_some);
    for focus in [None].into_iter().chain(focuses) {
        assert_view_readable(&drawn(&layout, focus));
    }
}

/// So can what is in `view`, but for what is dimmed.
pub(crate) fn assert_view_readable(view: &View) {
    assert!(!view.cut());
    let dimmed = |level: &&Level| level.solid[0].color == Role::Panel.dimmed();
    for Level { solid, ink, hits, .. } in view.levels().iter().skip_while(dimmed) {
        let (corners, marks): (Vec<&Quad>, Vec<&Quad>) =
            ink.iter().filter(|quad| !is_soft(quad)).partition(|quad| is_corner(quad));
        assert!(!marks.is_empty());
        let middle = |[[left, top], [right, bottom]]: Rect| [(left + right) / 2.0, (top + bottom) / 2.0];
        let line = Role::Line.color();
        for (n, quad) in solid.iter().enumerate().filter(|(_, quad)| quad.color == line) {
            let mut under = solid[..n].iter().rev().filter(|quad| quad.color != line);
            let ground = under.find(|under| contains(&under.rect, middle(quad.rect))).unwrap().color;
            assert!(contrast(line, ground) >= 2.0, "a line on {ground:?}");
        }
        for Quad { rect, slant, color, .. } in marks {
            // In a pill's round end, past its edge, or else on what is solid.
            let [x, y] = middle(*rect);
            let middle = [x + slant[0] / 2.0, y + slant[1] / 2.0];
            let mut under = corners.iter().copied().rev().chain(solid.iter().rev());
            let ground = under.find(|quad| contains(&quad.rect, middle)).unwrap().inner;
            assert!(contrast(*color, ground) >= 4.5, "{color:?} on {ground:?}: {}", contrast(*color, ground));
        }
        for &([[left, top], [right, bottom]], _) in hits.iter().filter(|(_, target)| target.is_some()) {
            for (x, y) in (0..40).flat_map(|x| (0..12).map(move |y| (x as f32 + 0.5, y as f32 + 0.5))) {
                let point = [left + (right - left) * x / 40.0, top + (bottom - top) * y / 12.0];
                let hit = hits.iter().rfind(|(rect, _)| contains(rect, point));
                assert!(hit.is_some_and(|(_, target)| target.is_some()), "nothing to press at {point:?}");
            }
        }
    }
}

/// `count` lines of text at the end of `scroll`.
pub(crate) fn more_lines<M>(scroll: s4_rui::NodeBuilder<M>, count: u32) -> s4_rui::NodeBuilder<M> {
    (0..count).fold(scroll, |scroll, n| scroll.text(format!("line {n}")))
}

/// A scroll of `count` lines of text.
pub(crate) fn lines(count: u32) -> s4_rui::NodeBuilder<()> {
    more_lines(view::scroll(), count)
}

/// How many lines the scroll `node`, which has all there is of what is in it, is scrolled.
pub(crate) fn scrolled(layout: &Layout, kept: &Kept, node: NodeId) -> f32 {
    let is = |item: &Item| item.what == What::Scroll && item.node == Some(node);
    let (at, scroll) = (layout.items.iter().position(is).unwrap(), &kept.scrolls[&node]);
    let mut inside = layout.items.iter().filter(|item| item.parent == Some(at));
    let first = inside.nth(scroll.item as usize).unwrap().rect[0][1] - layout.items[at].content[0][1];
    (first + scroll.past as f32) / LINE
}
