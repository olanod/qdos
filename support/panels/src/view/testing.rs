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
pub(crate) const LINE: f32 = 31.0;
/// How high a button and a list's row are.
pub(crate) const ROW: f32 = 2.0 * LINE;

/// Every tone a widget may have.
pub(crate) const TONES: [Tone; 5] = [Tone::Neutral, Tone::Info, Tone::Success, Tone::Warn, Tone::Danger];

/// The shell's panel: 1.2 m by 0.8 m at 2.5 m, at 47 pixels a degree, its body
/// text 24 pixels to an em.
pub(crate) const SHELL: Viewport = Viewport { columns: 83, rows: 28, pixel_width: 1292, pixel_height: 861 };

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

/// An app's view, used by the keys; the app answers nothing.
pub(crate) struct Used<M> {
    app: s4_rui::View<M>,
    pub layout: Layout,
    pub kept: Kept,
}

impl<M: Clone + 'static> Used<M> {
    /// The view of what `root` gives, laid out.
    pub fn new<N: Into<Node<M>>>(root: impl Fn() -> N) -> Self {
        let layout = laid_out(&committed(s4_rui::View::new(root()).into_protocol()));
        Self { app: s4_rui::View::new(root()), layout, kept: Kept::default() }
    }

    /// It as it shows now.
    pub fn view(&mut self) -> View {
        self.layout.draw(&mut self.kept)
    }

    /// Types `key`: what the app is told, if anything is sent, which it must understand.
    pub fn key(&mut self, key: Key) -> Option<M> {
        let view = self.view();
        let event = self.layout.key(&view, &mut self.kept, key)?;
        self.told(event)
    }

    /// Presses what is `on` a target, or on nothing: what the app is told, as by a key.
    pub fn select(&mut self, on: Option<Target>) -> Option<M> {
        let view = self.view();
        let event = self.layout.select(&view, &mut self.kept, on)?;
        self.told(event)
    }

    fn told(&self, event: UiEvent) -> Option<M> {
        Some(self.app.dispatch(event.clone()).unwrap_or_else(|| panic!("{event:?}")))
    }
}

/// The target that who looks straight at `at` sees there in `view`, if any.
pub(crate) fn target_at(view: &View, at: [f32; 2]) -> Option<Target> {
    view.target(Gaze { at, nearer: [0.0; 2] })
}

/// The message the app of `root` gets as the target `n` of it is pressed.
pub(crate) fn pressed<M: Clone + 'static, N: Into<Node<M>>>(root: impl Fn() -> N, n: usize) -> Option<M> {
    let app = || s4_rui::View::new(root());
    let (layout, mut kept) = (laid_out(&committed(app().into_protocol())), Kept::default());
    let (target, _) = layout.draw(&mut kept).targets()[n];
    let view = redrawn(&layout, Some(target), &mut kept);
    app().dispatch(layout.key(&view, &mut kept, Key::Enter)?)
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

/// What shows of an item: a surface, its fill and its border; an icon; or a text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mark<'a> {
    Surface(Option<Role>, Option<Role>),
    Icon(Icon, Role),
    Text(&'a str, Role),
}

/// What shows of `layout`, in order: a kind's tests have it for how the kind looks.
pub(crate) fn marks(layout: &Layout) -> Vec<Mark<'_>> {
    let marks = layout.items.iter().filter_map(|item| match &item.what {
        What::Box(Surface { fill: None, border: None, .. }) | What::Clip | What::Scroll | What::Volume => None,
        What::Box(Surface { fill, border, .. }) => Some(Mark::Surface(*fill, *border)),
        What::Icon(icon, role) => Some(Mark::Icon(*icon, *role)),
        What::Text(text) => Some(Mark::Text(&text.text, text.role)),
    });
    marks.collect()
}

/// A plate, as [`marks`] has it.
pub(crate) const A_PLATE: Mark = Mark::Surface(Some(Role::Surface), Some(Role::Raised));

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
        .filter_map(|y| match target_at(view, [EM, y as f32 + 0.5]) {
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

/// Every quad is in the panel, but for those of its own surface, drawn first, which goes
/// around it, and there are no more than `max_quads`; the solid ones are opaque.
pub(crate) fn assert_in_panel(view: &View) {
    assert!(all(view).len() <= max_quads(VIEWPORT));
    for (nth, Level { solid, ink, .. }) in view.levels().iter().enumerate() {
        assert!(solid.iter().all(|quad| quad.uv == [SOLID[0]; 2] && quad.color[3] == u8::MAX));
        for (quads, own) in [(solid, 3), (ink, 4)] {
            for (n, &Quad { rect, .. }) in quads.iter().enumerate() {
                let around = if nth == 0 && n < own { MARGIN } else { 0.0 };
                assert!(visible(rect).is_some(), "{rect:?}");
                assert_eq!(intersect(rect, inset([[0.0; 2], [WIDTH, HEIGHT]], -around)), rect);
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

/// Whether `quad` is of the atlas's disc, but for rounding: a corner.
pub(crate) fn is_corner(quad: &Quad) -> bool {
    intersect(quad.uv, inset(ROUND, -1e-4)) == quad.uv
}

/// The quads of a surface with no border: down its middle and either side, and its
/// corners; of a pill, which has no sides; and of a pill's border.
pub(crate) const SURFACE: usize = 3 + 4;
pub(crate) const PILL: usize = 1 + 4;
pub(crate) const RIM: usize = 2 + 4;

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
        let (corners, marks): (Vec<&Quad>, Vec<&Quad>) = ink.iter().partition(|quad| is_corner(quad));
        assert!(!marks.is_empty());
        let middle = |[[left, top], [right, bottom]]: Rect| [(left + right) / 2.0, (top + bottom) / 2.0];
        let line = Role::Line.color();
        for (n, quad) in solid.iter().enumerate().filter(|(_, quad)| quad.color == line) {
            let mut under = solid[..n].iter().rev().filter(|quad| quad.color != line);
            let ground = under.find(|under| contains(&under.rect, middle(quad.rect))).unwrap().color;
            assert!(contrast(line, ground) >= 2.0, "a line on {ground:?}");
        }
        for Quad { rect, color, .. } in marks {
            // In a pill's round end, or else on what is solid.
            let middle = middle(*rect);
            let mut under = corners.iter().copied().rev().chain(solid.iter().rev());
            let ground = under.find(|quad| contains(&quad.rect, middle)).unwrap().color;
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
pub(crate) fn more_lines(scroll: s4_rui::NodeBuilder<()>, count: u32) -> s4_rui::NodeBuilder<()> {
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
