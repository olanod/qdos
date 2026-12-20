//! An S4 document laid out by taffy's flexbox in a panel's pixels, in S4's units as
//! its native client has them: across, one `ch` of the viewport; down, one line.
//! The tree is built afresh for each revision of the document, as committed, which
//! S4 has checked; the depth, the count of nodes and the text are bounded here as
//! well, and every number is clamped before taffy sees it.
//!
//! Text is cut, in the tree's order, to what a panel could show: each text to a
//! few times the viewport's cells, and all of them to [`MAX_TEXT`] bytes. A text
//! cut ends with `…`, and [`Layout::cut`] counts them.
//!
//! The tree is ours, laid out through taffy's traits, so that its work is bounded.
//! Taffy lays a node out again for each size it is asked about that it has not
//! cached, and deep trees of rows and columns that wrap or grow ask about ever more
//! sizes, in time exponential in the depth. Each node keeps every answer it gave;
//! only questions it has no answer for are charged: at most [`MAX_LAYOUTS`] of them
//! for a node, which also bounds what it keeps, so that no one node takes all of
//! the layout's; and [`LAYOUTS_PER_ITEM`] for each item in all, within
//! [`TREE_LAYOUTS`], so that a revision costs a few frames at most on the board.
//! At most [`MAX_MEASURED`] bytes of text are wrapped. A node asked for more is starved: it and what is in it show
//! nothing, and a view drawn of the layout says that content was left out.
//!
//! A `spatial.volume` is a box of its width and height, which S4 checked are units
//! or a fraction, and which it keeps where there is no room: it does not shrink.
//! The boxes in it are not laid out: the shell draws them in 3D on its rect. A
//! fraction of a parent whose size is not definite is 0: such a volume is empty.
//!
//! Dropped: a scroll's `axis` (all scroll down) and `follow`, the height of a list's
//! rows' own scroll, and any widget's props but its text, as `s4.tabs`' `labels`.

use std::ops::Range;

use s4_protocol::{
    CoreWidget, CrossAlign, Document, FiniteF64, Integer, LayoutSpec, Length, MainAlign, NodeId, Value, Viewport,
    WidgetInstance, spatial,
};
use taffy::{
    AlignItems, AvailableSpace, CacheTree, Dimension, FlexDirection, FlexWrap, JustifyContent, Layout as Placed,
    LayoutFlexboxContainer, LayoutInput, LayoutOutput, LayoutPartialTree, LengthPercentage, Overflow, RunMode, Size,
    Style, TraversePartialTree, compute_cached_layout, compute_flexbox_layout, compute_leaf_layout,
    compute_root_layout,
};

use crate::{Color, LINE_HEIGHT, Rect, wrap};

/// The deepest a tree is followed, S4's own ceiling, and the most nodes laid out.
const MAX_DEPTH: usize = 64;
pub(crate) const MAX_NODES: usize = 8192;
/// How many times at most a node is laid out for a size it has no answer for; how
/// many such layouts are made for each item of a layout, and at most in all; and
/// the most bytes of text measured in a layout.
pub(crate) const MAX_LAYOUTS: u32 = 256;
pub(crate) const LAYOUTS_PER_ITEM: usize = 16;
pub(crate) const TREE_LAYOUTS: Range<usize> = 1 << 13..1 << 15;
pub(crate) const MAX_MEASURED: usize = 1 << 20;
/// The most bytes of text a layout keeps, in all, and how many characters a text
/// keeps for each cell of the viewport, more than a panel shows.
pub(crate) const MAX_TEXT: usize = MAX_MEASURED / 16;
pub(crate) const CHARS_PER_CELL: usize = 4;
/// What ends a text that was cut.
const CUT: &str = "…";
/// The most units a length, a gap or a padding has, more than a panel holds, and
/// the largest growth; and the most pixels a panel or a text has either way.
const MAX_UNITS: f32 = 4096.0;
const MAX_PIXELS: f32 = 1_048_576.0;
/// Headings and kind tags, at their sizes in ems of the body.
const HEADING: f32 = 1.4;
const TAG: f32 = 0.7;
/// A button's height, at least, in lines, and its padding either side, in `ch`.
const BUTTON_LINES: f32 = 1.5;
const BUTTON_PADDING: f32 = 1.0;
/// A list row's indent, in `ch`, where its selected mark is.
const ROW_INDENT: f32 = 2.0;
/// What text is wrapped to beyond its box, which is as wide as it measured, in
/// pixels, so that rounding does not wrap it again.
const SLACK: f32 = 1e-3;

/// The colours of text: near white, dimmed when disabled, and faint for a kind's
/// tag. The glasses add light, so black is see-through.
pub(crate) const TEXT: Color = [235, 235, 240, 255];
pub(crate) const DIM: Color = [120, 120, 128, 255];
pub(crate) const FAINT: Color = [96, 104, 120, 255];

/// What a user can press: an enabled button, or a list's row, at its index in the
/// list's whole collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Button(NodeId),
    Row { list: NodeId, index: u64 },
}

impl Target {
    /// What a user presses on `item`, if anything.
    pub(crate) fn of(item: &Item) -> Option<Self> {
        match item.what {
            What::Button { enabled: true, .. } => item.node.map(Target::Button),
            What::Row { list, index, .. } => Some(Target::Row { list, index }),
            _ => None,
        }
    }
}

/// An app's document laid out in a panel, once for each revision of it, to be
/// drawn ([`Layout::draw`]).
#[derive(Debug, Default)]
pub struct Layout {
    pub(crate) items: Vec<Item>,
    /// The panel, from (0, 0) to its size in pixels, and the most quads drawn of it.
    pub(crate) panel: Rect,
    pub(crate) max_quads: usize,
    focus: Option<Target>,
    /// How many texts were cut, and how many items starved: a view drawn says that
    /// content was left out ([`crate::View::cut`]).
    pub(crate) cut: usize,
    pub(crate) starved: usize,
}

/// What laying a document out took: the layouts taffy made of its nodes, and the
/// bytes of text it measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Work {
    pub layouts: usize,
    pub measured: usize,
}

impl Layout {
    /// `document` in a panel of `viewport`, its columns and lines and its size in
    /// pixels, the root filling it; empty if the viewport is.
    pub fn new(document: &Document, viewport: Viewport) -> Self {
        Self::with_work(document, viewport).0
    }

    /// The layout of `document` in `viewport`, and what it took.
    pub(crate) fn with_work(document: &Document, viewport: Viewport) -> (Self, Work) {
        let Some(metrics) = Metrics::new(viewport) else { return Default::default() };
        let cells = (viewport.columns as usize).saturating_mul(viewport.rows as usize);
        let mut tree = Tree {
            items: Vec::new(),
            nodes: Vec::new(),
            metrics,
            max_chars: cells.saturating_mul(CHARS_PER_CELL),
            text_left: MAX_TEXT,
            cut: 0,
            layouts_left: 0,
            work: Work::default(),
        };
        tree.node(&document.root, None, At { depth: 0, in_scroll: false, vertical: true });
        if let Some(root) = tree.nodes.first_mut() {
            root.style.size =
                Size { width: Dimension::length(metrics.width), height: Dimension::length(metrics.height) };
        }
        tree.layouts_left =
            tree.items.len().saturating_mul(LAYOUTS_PER_ITEM).clamp(TREE_LAYOUTS.start, TREE_LAYOUTS.end);
        let available =
            Size { width: AvailableSpace::Definite(metrics.width), height: AvailableSpace::Definite(metrics.height) };
        compute_root_layout(&mut tree, taffy::NodeId::from(0usize), available);
        let Tree { mut items, nodes, cut, work, .. } = tree;
        // Each item is placed in its parent, which is before it, and its text
        // wrapped to its box. One starved, or in one, is an empty box at its
        // parent's corner.
        for (i, Node { placed, starved, .. }) in nodes.iter().enumerate() {
            let parent = items.get(i).and_then(|item| item.parent).and_then(|parent| items.get(parent));
            let ([x, y], parent_starved) = parent.map_or(([0.0; 2], false), |parent| (parent.rect[0], parent.starved));
            let Some(item) = items.get_mut(i) else { break };
            item.starved = *starved || parent_starved;
            if item.starved {
                (item.rect, item.content) = ([[x, y]; 2], [[x, y]; 2]);
                continue;
            }
            let [left, top] = [x + placed.location.x, y + placed.location.y];
            let [right, bottom] = [left + placed.size.width, top + placed.size.height];
            let padding = placed.padding;
            item.rect = [[left, top], [right, bottom]];
            item.content = [[left + padding.left, top + padding.top], [right - padding.right, bottom - padding.bottom]];
            let width = item.content[1][0] - item.content[0][0];
            if let Some(text) = item.what.text_mut() {
                text.wrap(width);
            }
        }
        let starved = items.iter().filter(|item| item.starved).count();
        let focus = document.focus.and_then(|node| {
            let (i, item) = items.iter().enumerate().find(|(_, item)| item.node == Some(node))?;
            Target::of(item).or_else(|| first_row(&items, i))
        });
        let (panel, max_quads) = ([[0.0; 2], [metrics.width, metrics.height]], max_quads(viewport));
        (Self { items, panel, max_quads, focus, cut, starved }, work)
    }

    /// The target the app puts the focus on, if any: on a list, its selected row,
    /// or else its first. The shell adopts it at a view's first layout and once
    /// the document moves its focus to a node; the user's keys move it from there.
    pub fn focus(&self) -> Option<Target> {
        self.focus
    }

    /// Whether `target` is one of the layout's.
    pub fn has(&self, target: Target) -> bool {
        self.items.iter().any(|item| Target::of(item) == Some(target))
    }

    /// Where the focus enters the list `list`: its selected row, or else its
    /// first; none if it has no row.
    pub fn entry(&self, list: NodeId) -> Option<Target> {
        let at = self.items.iter().position(|item| item.node == Some(list))?;
        first_row(&self.items, at)
    }
}

/// The most quads any panel draws.
pub const MAX_QUADS: usize = 1 << 16;
/// The quads a panel draws for itself and its marks and boxes, beyond its glyphs.
const CHROME_QUADS: usize = 64;

/// The most quads drawn of a panel of `viewport`: two a cell, more glyphs than
/// show, and the panel's own, at most [`MAX_QUADS`]. The shell sizes its buffers
/// for it.
pub const fn max_quads(viewport: Viewport) -> usize {
    let cells = (viewport.columns as usize).saturating_mul(viewport.rows as usize);
    let quads = cells.saturating_mul(2).saturating_add(CHROME_QUADS);
    if quads < MAX_QUADS { quads } else { MAX_QUADS }
}

/// The row of the list `items[list]` that is selected, or else its first.
fn first_row(items: &[Item], list: usize) -> Option<Target> {
    let item = items.get(list)?;
    let of = |row: &&Item| matches!(row.what, What::Row { list, .. } if Some(list) == item.node);
    let rows = items.get(list + 1..item.end)?.iter().filter(of);
    let selected = rows.clone().find(|row| matches!(row.what, What::Row { selected: true, .. }));
    selected.or(rows.clone().next()).and_then(Target::of)
}

/// A viewport's sizes in pixels: a `ch`, a line, and the em of its body text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Metrics {
    pub width: f32,
    pub height: f32,
    pub ch: f32,
    pub line: f32,
    pub em: f32,
}

impl Metrics {
    /// None unless the viewport has columns, lines and pixels.
    pub fn new(Viewport { columns, rows, pixel_width, pixel_height }: Viewport) -> Option<Self> {
        let [width, height] = [pixel_width, pixel_height].map(|pixels| (pixels as f32).min(MAX_PIXELS));
        let (ch, line) = (width / columns as f32, height / rows as f32);
        (ch.is_finite() && line.is_finite() && ch > 0.0 && line > 0.0).then_some(Self {
            width,
            height,
            ch,
            line,
            em: line / LINE_HEIGHT,
        })
    }
}

/// Text set at a size, the em in pixels, and once laid out, its lines.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Text {
    pub text: String,
    pub size: f32,
    pub color: Color,
    /// Its lines, by where they are in it, and the widest, in pixels.
    pub lines: Vec<Range<usize>>,
    pub widest: f32,
}

impl Text {
    fn new(text: String, size: f32, color: Color) -> Self {
        Text { text, size, color, lines: Vec::new(), widest: 0.0 }
    }

    /// The height of one of its lines, in pixels.
    pub fn line_height(&self) -> f32 {
        LINE_HEIGHT * self.size
    }

    /// Its line `line`, if it has one.
    pub fn line(&self, line: usize) -> Option<&str> {
        self.lines.get(line).and_then(|range| self.text.get(range.clone()))
    }

    /// Wraps it to `width` pixels, as it shows.
    fn wrap(&mut self, width: f32) {
        let start = self.text.as_ptr().addr();
        let lines = wrap(&self.text, (width + SLACK) / self.size);
        let (lines, widest) = lines.fold((Vec::new(), 0.0f32), |(mut lines, widest), line| {
            let from = line.text.as_ptr().addr().saturating_sub(start);
            lines.push(from..from.saturating_add(line.text.len()));
            (lines, widest.max(line.width))
        });
        (self.lines, self.widest) = (lines, widest * self.size);
    }

    /// How wide and how high it is in the width `available`.
    fn measure(&self, available: AvailableSpace) -> Size<f32> {
        let width = match available {
            AvailableSpace::Definite(width) => width.max(0.0),
            AvailableSpace::MinContent => 0.0,
            AvailableSpace::MaxContent => f32::INFINITY,
        };
        let lines = wrap(&self.text, width / self.size);
        let (lines, widest) = lines.fold((0, 0.0f32), |(lines, widest), line| (lines + 1, widest.max(line.width)));
        let [width, height] = [widest * self.size, lines as f32 * self.line_height()].map(|t| t.min(MAX_PIXELS));
        Size { width, height }
    }
}

/// What an item of a layout shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum What {
    /// A column, a row, or a widget shown as a column: nothing of its own.
    Box,
    /// A column, or a list, whose children are clipped to it and scrolled.
    Scroll,
    /// A volume, whose boxes the shell draws in 3D.
    Volume,
    Text(Text),
    Button {
        label: Text,
        enabled: bool,
    },
    /// A list's row, at its index in the list's whole collection.
    Row {
        list: NodeId,
        index: u64,
        text: Text,
        selected: bool,
    },
}

impl What {
    /// The text it shows, and is measured as, if any.
    pub fn text(&self) -> Option<&Text> {
        match self {
            What::Text(text) | What::Button { label: text, .. } | What::Row { text, .. } => Some(text),
            What::Box | What::Scroll | What::Volume => None,
        }
    }

    fn text_mut(&mut self) -> Option<&mut Text> {
        match self {
            What::Text(text) | What::Button { label: text, .. } | What::Row { text, .. } => Some(text),
            What::Box | What::Scroll | What::Volume => None,
        }
    }
}

/// One item of a layout, in the order of the tree, each before what is in it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    /// The node of the document it shows, if it is not a part of one.
    pub node: Option<NodeId>,
    pub what: What,
    /// The item it is in, and one past the last item in it.
    pub parent: Option<usize>,
    pub end: usize,
    /// Its box, and the box inside its padding, in the panel's pixels before any
    /// scroll.
    pub rect: Rect,
    pub content: Rect,
    pub starved: bool,
}

/// `node`'s text prop `name`, if it has one.
fn text<'a>(node: &'a WidgetInstance, name: &str) -> Option<&'a str> {
    match node.props.get(name) {
        Some(Value::Text(text)) => Some(text),
        _ => None,
    }
}

/// Where a node is: how deep, whether in a scroll, at any depth, and whether its
/// parent sets its children down.
#[derive(Clone, Copy)]
struct At {
    depth: usize,
    in_scroll: bool,
    vertical: bool,
}

impl At {
    /// Where a child of a node here is, if the node is a scroll, and sets its
    /// children down.
    fn child(self, scroll: bool, vertical: bool) -> Self {
        At { depth: self.depth + 1, in_scroll: self.in_scroll || scroll, vertical }
    }
}

/// A node of the tree taffy lays out, at the index of its item.
struct Node {
    style: Style,
    children: Vec<taffy::NodeId>,
    cache: Cache,
    placed: Placed,
    /// How many times it was laid out for a size it had no answer for, and
    /// whether it was asked again past a budget.
    asked: u32,
    starved: bool,
}

/// The items of a layout and the nodes taffy lays out, what is left of the
/// budgets of text and of layouts, and the texts cut.
struct Tree {
    items: Vec<Item>,
    nodes: Vec<Node>,
    metrics: Metrics,
    /// How many characters a text keeps, and how many bytes all that follow.
    max_chars: usize,
    text_left: usize,
    cut: usize,
    layouts_left: usize,
    work: Work,
}

impl Tree {
    /// Adds `node` in the item `parent`, `at` where it is, and what is in it. None
    /// if it is past the limits.
    fn node(&mut self, node: &WidgetInstance, parent: Option<usize>, at: At) -> Option<()> {
        if at.depth > MAX_DEPTH {
            return None;
        }
        let disabled = matches!(node.props.get("disabled"), Some(Value::Bool(true)));
        let mut style = self.style(node.layout, at);
        let Metrics { ch, line, em, .. } = self.metrics;
        let color = if disabled { DIM } else { TEXT };
        let id = Some(node.id);
        let volume = node.kind.major() == spatial::MAJOR && node.kind.as_str() == spatial::VOLUME;
        match (CoreWidget::from_type(&node.kind), node.children.as_slice()) {
            (Some(CoreWidget::Column), _) => self.container(What::Box, style, parent, node, at.child(false, true)),
            (Some(CoreWidget::Row), _) => {
                style.flex_direction = FlexDirection::Row;
                self.container(What::Box, style, parent, node, at.child(false, false))
            }
            (Some(CoreWidget::Scroll), _) => {
                scrolls(&mut style, node);
                self.container(What::Scroll, style, parent, node, at.child(true, true))
            }
            (Some(CoreWidget::Text), []) => {
                let heading = matches!(node.slot.as_ref().map(|slot| slot.as_str()), Some("header" | "title"));
                let size = if heading { HEADING * em } else { em };
                let text = self.text(text(node, "text").unwrap_or_default(), size, color);
                self.add(id, What::Text(text), style, parent).map(|_| ())
            }
            (Some(CoreWidget::Button), _) => {
                style.padding.left = LengthPercentage::length(BUTTON_PADDING * ch);
                style.padding.right = style.padding.left;
                style.min_size.height = Dimension::length(BUTTON_LINES * line);
                let label = self.text(text(node, "label").unwrap_or_default(), em, color);
                self.add(id, What::Button { label, enabled: !disabled }, style, parent).map(|_| ())
            }
            // A list is a scroll of its rows, which are texts, numbered from
            // where its collection starts.
            (Some(CoreWidget::Listbox), [rows]) => {
                let start = rows.virtualization.map_or(0, |rows| rows.start);
                let selected = match node.props.get("selected") {
                    Some(Value::Integer(Integer::Unsigned(selected))) => Some(*selected),
                    _ => None,
                };
                scrolls(&mut style, node);
                let list = self.add(id, What::Scroll, style, parent)?;
                for (row, index) in rows.children.iter().zip(start..=u64::MAX) {
                    let mut style = self.style(row.layout, at.child(true, true));
                    style.padding.left = LengthPercentage::length(ROW_INDENT * ch);
                    let text = self.text(text(row, "text").unwrap_or_default(), em, TEXT);
                    let what = What::Row { list: node.id, index, text, selected: selected == Some(index) };
                    if self.add(Some(row.id), what, style, Some(list)).is_none() {
                        break;
                    }
                }
                self.close(list)
            }
            (None, _) if volume => {
                style.flex_shrink = 0.0;
                self.add(id, What::Volume, style, parent).map(|_| ())
            }
            // Any other widget: its kind, faint, then its text and what is in it.
            // A password is not shown.
            (kind, _) => {
                let item = self.add(id, What::Box, style, parent)?;
                let tag = self.text(kind.map_or(node.kind.as_str(), |kind| kind.name()), TAG * em, FAINT);
                let password = kind == Some(CoreWidget::Field) && text(node, "type") == Some("password");
                let names = ["text", "label", "title", "value", "alt"].into_iter();
                let shown = names.filter(|&name| !(password && name == "value")).find_map(|name| text(node, name));
                let texts = [Some(tag), shown.map(|shown| self.text(shown, em, color))];
                let inside = at.child(false, true);
                let style = self.style(LayoutSpec::default(), inside);
                if texts
                    .into_iter()
                    .flatten()
                    .all(|text| self.add(None, What::Text(text), style.clone(), Some(item)).is_some())
                {
                    self.children(item, node, inside);
                }
                self.close(item)
            }
        }
    }

    /// `text` at `size` in `color`, as much of it as is left to keep, and a panel
    /// could show; cut, it ends with `CUT`.
    fn text(&mut self, text: &str, size: f32, color: Color) -> Text {
        let mut end = text.char_indices().nth(self.max_chars).map_or(text.len(), |(end, _)| end).min(self.text_left);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text_left -= end;
        let kept = text.get(..end).unwrap_or_default();
        if end == text.len() {
            return Text::new(kept.into(), size, color);
        }
        self.cut += 1;
        Text::new([kept, CUT].concat(), size, color)
    }

    /// Adds `node` as a container of its children, which are `inside` it.
    fn container(
        &mut self,
        what: What,
        style: Style,
        parent: Option<usize>,
        node: &WidgetInstance,
        inside: At,
    ) -> Option<()> {
        let item = self.add(Some(node.id), what, style, parent)?;
        self.children(item, node, inside);
        self.close(item)
    }

    /// Adds `node`'s children to `item`, as far as the limits allow.
    fn children(&mut self, item: usize, node: &WidgetInstance, inside: At) {
        for child in &node.children {
            if self.node(child, Some(item), inside).is_none() {
                break;
            }
        }
    }

    /// Adds an item in `parent`, measured as its text if it has one; its children
    /// are those added after it until it is closed. None if the layout is full.
    fn add(&mut self, node: Option<NodeId>, what: What, style: Style, parent: Option<usize>) -> Option<usize> {
        let item = self.items.len();
        if item >= MAX_NODES {
            return None;
        }
        let empty = [[0.0; 2]; 2];
        self.items.push(Item { node, what, parent, end: item + 1, rect: empty, content: empty, starved: false });
        let placed = Placed::with_order(0);
        self.nodes.push(Node {
            style,
            children: Vec::new(),
            cache: Cache::default(),
            placed,
            asked: 0,
            starved: false,
        });
        if let Some(parent) = parent.and_then(|parent| self.nodes.get_mut(parent)) {
            parent.children.push(taffy::NodeId::from(item));
        }
        Some(item)
    }

    /// Ends `item`: what is added next is not in it. A box with a scroll in it may
    /// be smaller than what is in it, as the scroll may: so a scroll takes no more
    /// than the panel leaves it, however deep it is.
    fn close(&mut self, item: usize) -> Option<()> {
        let end = self.items.len();
        let entry = self.items.get_mut(item)?;
        entry.end = end;
        if entry.what == What::Box && self.items.get(item + 1..)?.iter().any(|inside| inside.what == What::Scroll) {
            self.get_mut(taffy::NodeId::from(item))?.style.min_size = Size::from_lengths(0.0, 0.0);
        }
        Some(())
    }

    /// `node`'s layout as S4's native client has it: a column, its lengths in `ch`
    /// across and lines down. In a scroll, what is set down does not shrink, but
    /// what is set across does, so that it wraps.
    fn style(&self, layout: LayoutSpec, at: At) -> Style {
        let Metrics { ch, line, .. } = self.metrics;
        let units = |value: FiniteF64| (value.get() as f32).clamp(0.0, MAX_UNITS);
        let length = |length: Length, unit: f32| match length {
            Length::Auto => Dimension::auto(),
            Length::Units(value) => Dimension::length(units(value) * unit),
            Length::Fraction(value) => Dimension::percent((value.get() as f32).clamp(0.0, 1.0)),
        };
        let padding = |value: FiniteF64, unit: f32| LengthPercentage::length(units(value) * unit);
        Style {
            flex_direction: FlexDirection::Column,
            flex_grow: units(layout.grow),
            flex_shrink: if at.in_scroll && at.vertical { 0.0 } else { 1.0 },
            flex_wrap: if layout.wrap { FlexWrap::Wrap } else { FlexWrap::NoWrap },
            gap: Size { width: padding(layout.gap, ch), height: padding(layout.gap, line) },
            padding: taffy::Rect {
                left: padding(layout.padding.left, ch),
                right: padding(layout.padding.right, ch),
                top: padding(layout.padding.top, line),
                bottom: padding(layout.padding.bottom, line),
            },
            size: Size { width: length(layout.width, ch), height: length(layout.height, line) },
            align_items: layout.align.map(|align| match align {
                CrossAlign::Start => AlignItems::FLEX_START,
                CrossAlign::Center => AlignItems::CENTER,
                CrossAlign::End => AlignItems::FLEX_END,
                CrossAlign::Stretch => AlignItems::STRETCH,
            }),
            justify_content: layout.justify.map(|justify| match justify {
                MainAlign::Start => JustifyContent::FLEX_START,
                MainAlign::Center => JustifyContent::CENTER,
                MainAlign::End => JustifyContent::FLEX_END,
                MainAlign::SpaceBetween => JustifyContent::SPACE_BETWEEN,
                MainAlign::SpaceAround => JustifyContent::SPACE_AROUND,
            }),
            ..Style::default()
        }
    }

    fn get(&self, node: taffy::NodeId) -> Option<&Node> {
        self.nodes.get(usize::from(node))
    }

    fn get_mut(&mut self, node: taffy::NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(usize::from(node))
    }

    /// The text `node` is measured as, if it is a leaf of text.
    fn text_of(&self, node: taffy::NodeId) -> Option<&Text> {
        self.items.get(usize::from(node))?.what.text()
    }

    fn style_of(&self, node: taffy::NodeId) -> &Style {
        self.get(node).map_or(&Style::DEFAULT, |node| &node.style)
    }

    /// Lays out `id` for a size it has no answer for, unless that would take it
    /// past `MAX_LAYOUTS`, the layout past its layouts, or the bytes measured past
    /// `MAX_MEASURED`: then it is starved, and empty.
    fn lay_out(&mut self, id: taffy::NodeId, inputs: LayoutInput) -> LayoutOutput {
        let measured = self.work.measured.saturating_add(self.text_of(id).map_or(0, |text| text.text.len()));
        let left = self.layouts_left.checked_sub(1);
        let Some(node) = self.get_mut(id) else { return LayoutOutput::HIDDEN };
        node.starved |= node.asked >= MAX_LAYOUTS || left.is_none() || measured > MAX_MEASURED;
        if node.starved {
            return LayoutOutput::HIDDEN;
        }
        node.asked += 1;
        self.layouts_left = left.unwrap_or_default();
        self.work = Work { layouts: self.work.layouts + 1, measured };
        if let (Some(Node { style, .. }), Some(text)) = (self.get(id), self.text_of(id)) {
            return compute_leaf_layout(inputs, style, |_, _| 0.0, |_, available| text.measure(available.width));
        }
        compute_flexbox_layout(self, id, inputs)
    }
}

/// Makes `style`, `node`'s, a scroll's, as S4's native client does: it takes no
/// more than its parent gives it, and if it grows with no size of its own, it
/// grows from nothing, so as not to push its parent open. What is in it starts at
/// its top, so that all of it can be scrolled to.
fn scrolls(style: &mut Style, node: &WidgetInstance) {
    style.overflow.y = Overflow::Hidden;
    style.justify_content = Some(JustifyContent::FLEX_START);
    if node.layout.grow.get() > 0.0 && node.layout.width == Length::Auto && node.layout.height == Length::Auto {
        style.flex_basis = Dimension::length(0.0);
    }
}

/// The answers a node gave: its last layout, and every size it measured as, by
/// taffy's own rule for which answers which. A node is laid out at most
/// `MAX_LAYOUTS` times, so it keeps no more sizes than that.
#[derive(Default)]
struct Cache {
    placed: Option<Answer>,
    sizes: Vec<Answer>,
}

/// What taffy asked, and what it was told.
#[derive(Clone, Copy)]
struct Answer {
    known: Size<Option<f32>>,
    available: Size<AvailableSpace>,
    output: LayoutOutput,
}

impl Answer {
    fn answers(&self, input: &LayoutInput) -> bool {
        let (known, available, size) = (input.known_dimensions, input.available_space, self.output.size);
        (known.width == self.known.width || known.width == Some(size.width))
            && (known.height == self.known.height || known.height == Some(size.height))
            && (known.width.is_some() || self.available.width.is_roughly_equal(available.width))
            && (known.height.is_some() || self.available.height.is_roughly_equal(available.height))
    }
}

impl Cache {
    fn get(&self, input: &LayoutInput) -> Option<LayoutOutput> {
        match input.run_mode {
            RunMode::PerformLayout => self.placed.filter(|answer| answer.answers(input)).map(|answer| answer.output),
            RunMode::ComputeSize => self
                .sizes
                .iter()
                .find(|answer| answer.answers(input))
                .map(|answer| LayoutOutput::from_outer_size(answer.output.size)),
            RunMode::PerformHiddenLayout => None,
        }
    }

    fn store(&mut self, input: &LayoutInput, output: LayoutOutput) {
        let answer = Answer { known: input.known_dimensions, available: input.available_space, output };
        match input.run_mode {
            RunMode::PerformLayout => self.placed = Some(answer),
            RunMode::ComputeSize => self.sizes.push(answer),
            RunMode::PerformHiddenLayout => {}
        }
    }
}

impl TraversePartialTree for Tree {
    type ChildIter<'b>
        = std::iter::Copied<std::slice::Iter<'b, taffy::NodeId>>
    where
        Self: 'b;

    fn child_ids(&self, node: taffy::NodeId) -> Self::ChildIter<'_> {
        self.get(node).map_or(&[][..], |node| &node.children).iter().copied()
    }

    fn child_count(&self, node: taffy::NodeId) -> usize {
        self.get(node).map_or(0, |node| node.children.len())
    }

    fn get_child_id(&self, node: taffy::NodeId, index: usize) -> taffy::NodeId {
        // Taffy asks only for the children it was told of; any other is a node of
        // nothing.
        self.get(node).and_then(|node| node.children.get(index)).copied().unwrap_or(taffy::NodeId::from(usize::MAX))
    }
}

impl LayoutPartialTree for Tree {
    type CoreContainerStyle<'b>
        = &'b Style
    where
        Self: 'b;
    type CustomIdent = String;

    fn get_core_container_style(&self, node: taffy::NodeId) -> &Style {
        self.style_of(node)
    }

    fn set_unrounded_layout(&mut self, node: taffy::NodeId, placed: &Placed) {
        if let Some(node) = self.get_mut(node) {
            node.placed = *placed;
        }
    }

    fn compute_child_layout(&mut self, node: taffy::NodeId, inputs: LayoutInput) -> LayoutOutput {
        compute_cached_layout(self, node, inputs, Tree::lay_out)
    }
}

impl CacheTree for Tree {
    fn cache_get(&self, node: taffy::NodeId, inputs: &LayoutInput) -> Option<LayoutOutput> {
        self.get(node)?.cache.get(inputs)
    }

    fn cache_store(&mut self, node: taffy::NodeId, inputs: &LayoutInput, output: LayoutOutput) {
        if let Some(node) = self.get_mut(node) {
            node.cache.store(inputs, output);
        }
    }

    fn cache_clear(&mut self, node: taffy::NodeId) {
        if let Some(node) = self.get_mut(node) {
            node.cache = Cache::default();
        }
    }
}

impl LayoutFlexboxContainer for Tree {
    type FlexboxContainerStyle<'b>
        = &'b Style
    where
        Self: 'b;
    type FlexboxItemStyle<'b>
        = &'b Style
    where
        Self: 'b;

    fn get_flexbox_container_style(&self, node: taffy::NodeId) -> &Style {
        self.style_of(node)
    }

    fn get_flexbox_child_style(&self, node: taffy::NodeId) -> &Style {
        self.style_of(node)
    }
}
