//! An S4 document laid out by taffy's flexbox in a panel's pixels, in S4's units as
//! its native client has them: across, one `ch` of the viewport; down, one line.
//! The tree is built afresh for each revision of the document, as committed, which
//! S4 has checked; the depth, the count of nodes and the text are bounded here as
//! well, and every number is clamped before taffy sees it.
//!
//! Text is cut, in the tree's order, to what a panel could show: each text to a
//! few times the viewport's cells, and all of them to [`MAX_TEXT`] bytes. A text
//! cut ends with `…`, and [`Layout::cut`] counts them; but not a text of one line that
//! ends so where there is no room for all of it.
//!
//! The tree is ours, laid out through taffy's traits, so that its work is bounded.
//! Taffy lays a node out again for each size it is asked about that it has not
//! cached, and deep trees of rows and columns that wrap or grow ask about ever more
//! sizes, in time exponential in the depth. Each node keeps every answer it gave;
//! only questions it has no answer for are charged: at most [`MAX_LAYOUTS`] of them
//! for a node, which also bounds what it keeps, so that no one node takes all of
//! the layout's; and [`LAYOUTS_PER_ITEM`] for each item in all, within
//! [`TREE_LAYOUTS`], so that a revision costs a few frames at most on the board.
//! At most [`MAX_MEASURED`] bytes of text are wrapped. A node asked for more is starved:
//! it and what is in it show nothing, and a view drawn of the layout says that content
//! was left out.
//!
//! A `spatial.volume` is a box of its width and height, which S4 checked are units
//! or a fraction. It is no wider than there is room, as a volume that doesn't show whole
//! shows nothing. It keeps its height; what is in it is fitted to its rect, never squeezed.
//! The boxes in it are not laid out: the shell draws them in 3D on its rect. A
//! fraction of a parent whose size is not definite is 0: such a volume is empty.
//!
//! In a row that doesn't wrap, a volume or a picture (`s4.image`) with anything beside it takes two
//! thirds of the panel's width at most, and gives way once all of that has, till it is as wide as two
//! lines are high. In a column that is in a row, it shares the room as the column does.
//!
//! What opens over the rest, as a dialog, is laid out on its own once the rest is, in the
//! panel ([`over`](crate::over)).
//!
//! What each kind of widget is made of is in [`kinds`](crate::kinds).

use std::{
    collections::BTreeMap,
    fmt, iter,
    ops::{Range, RangeInclusive},
    time::Duration,
};

use s4_protocol::{
    CrossAlign, Document, DocumentStore, FiniteF64, LayoutSpec, Length, MainAlign, NavigationMode, NodeId, PictureRef,
    Viewport, WidgetInstance,
};
use taffy::{
    AlignItems, AvailableSpace, CacheTree, Dimension, FlexDirection, FlexWrap, JustifyContent, Layout as Placed,
    LayoutFlexboxContainer, LayoutInput, LayoutOutput, LayoutPartialTree, LengthPercentage, RunMode, Size, Style,
    TraversePartialTree, compute_cached_layout, compute_flexbox_layout, compute_leaf_layout, compute_root_layout,
};

use crate::{
    CUT, Icon, Kept, LINE_HEIGHT, Part, Rect, Role, Target, Way, Weight,
    commands::{self, Commands},
    height,
    kinds::{RATIO, System},
    measure,
    over::{EDGE, Over},
    press::{Does, Press, Swipe},
    view::shifted,
};

/// The deepest a tree is followed, S4's own ceiling, and the most items laid out:
/// four for each node of the largest document an app may send.
pub(crate) const MAX_DEPTH: usize = 64;
pub(crate) const MAX_ITEMS: usize = 1 << 14;
/// How many times at most a node is laid out for a size it has no answer for; how
/// many such layouts are made for each item of a layout, and at most in all; and
/// the most bytes of text measured in a layout.
pub(crate) const MAX_LAYOUTS: u32 = 256;
pub(crate) const LAYOUTS_PER_ITEM: usize = 16;
pub(crate) const TREE_LAYOUTS: Range<usize> = 1 << 13..3 << 14;
pub(crate) const MAX_MEASURED: usize = 1 << 20;
/// The most bytes of text a layout keeps, in all, and how many characters a text
/// keeps for each cell of the viewport, more than a panel shows.
pub(crate) const MAX_TEXT: usize = MAX_MEASURED / 16;
pub(crate) const CHARS_PER_CELL: usize = 4;
/// The most units a length, a gap or a padding has, more than a panel holds, and
/// the largest growth; and the most pixels a panel or a text has either way.
const MAX_UNITS: f32 = 4096.0;
const MAX_PIXELS: f32 = 1_048_576.0;
/// What text is wrapped to beyond its box, which is as wide as it measured, in
/// pixels, so that rounding does not wrap it again.
const SLACK: f32 = 1e-3;
/// How narrow what is beside a volume or a picture may make it: as wide as so many lines are high.
const NARROWEST: f32 = 2.0;
/// How much of the panel's width it takes at most with anything beside it: not of its row, which
/// may be only as wide as what is in it.
const MOST: f32 = 2.0 / 3.0;
/// How many times as fast as a volume or a picture what is beside it gives way. That has no small
/// `flex_shrink` itself, as where those of a row sum to less than 1 they give way only in part.
const YIELDS: f32 = 1e6;
/// The widest a word is, in ems, for which a text asks for room enough not to break it. A longer one, as the name of a
/// network may be, leaves room for a button beside it where a popover is only so wide.
const LONG_WORD: f32 = 10.0;

/// An app's document laid out in a panel, once for each revision of it and each share the user
/// gives a splitter's side, to be drawn ([`Layout::draw`]).
#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub(crate) items: Vec<Item>,
    /// The panel, from (0, 0) to its size in pixels, and the most quads drawn of it.
    pub(crate) panel: Rect,
    pub(crate) max_quads: usize,
    /// How far it is itself in front of the panel, if it is over another (`height.rs`).
    pub height: f32,
    /// Whether the panel has no surface of its own.
    pub(crate) clear: bool,
    /// How high a line is, in pixels.
    pub(crate) line: f32,
    /// Which document it is of, and the node that one puts the focus on, if any.
    pub(crate) version: Version,
    pub(crate) asked: Option<NodeId>,
    /// Each splitter, with the share of its first side that the app said, and the one it has here, as it was
    /// said or given: it may be out of bounds.
    pub(crate) shares: Vec<(NodeId, f64, f64)>,
    /// What the place of the shell's own menu shows here, if it has one.
    pub(crate) system: Option<System>,
    /// The item that has the page, or its room, if its place is among the tabs beside that (`kinds/tabbed.rs`).
    pub(crate) by_system: Option<usize>,
    /// The item that is the app's bar, if any says so (`kinds/bar.rs`).
    pub(crate) bar: Option<usize>,
    /// The nodes that are told of swipes, and of which.
    pub(crate) swipes: BTreeMap<NodeId, Vec<Swipe>>,
    /// How many texts and nodes were cut or have no room, and how many items starved: a view drawn
    /// says that content was left out ([`crate::View::cut`]).
    pub(crate) cut: usize,
    pub(crate) starved: usize,
}

/// One revision of a document: the document's id, which another in its place has not, and
/// the revision.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Version {
    pub document: u64,
    pub revision: u64,
}

impl Version {
    /// Whether `node` means in `documents` what it did in this one. If not, S4 has the app drop
    /// what was sent at it.
    pub fn means_the_same(self, node: NodeId, documents: &DocumentStore) -> bool {
        documents.document().is_some_and(|document| document.document == self.document)
            && documents.generation(node).is_some_and(|generation| generation <= self.revision)
    }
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
        Self::kept(document, viewport, &Kept::default())
    }

    /// The same, with the lines of its splitters where the user moved them, as `kept` has it.
    pub fn kept(document: &Document, viewport: Viewport, kept: &Kept) -> Self {
        Self::with_work(document, viewport, kept).0
    }

    /// Whether the line of a splitter is to be elsewhere, or the place of the shell's own menu is to show something
    /// else, as `kept` has it now: the layout is then to be made again.
    pub fn is_stale(&self, kept: &Kept) -> bool {
        let given = kept.shares();
        self.system != kept.system
            || self.shares.iter().any(|(node, said, share)| given.get(node).unwrap_or(said) != share)
    }

    /// Whether there is a room here for the shell's own menu while that is open: its place is among tabs, beside a
    /// page.
    pub fn has_room(&self) -> bool {
        self.by_system.is_some()
    }

    /// Whether the item `i` is that room, while it is open.
    pub(crate) fn is_room(&self, i: usize) -> bool {
        self.by_system == Some(i) && self.system.is_some_and(|system| system.room.is_some())
    }

    /// The layout of no document in a panel of `viewport`: the panel alone.
    pub fn empty(viewport: Viewport) -> Self {
        let Some(Metrics { width, height, line, .. }) = Metrics::new(viewport) else { return Self::default() };
        Self { panel: [[0.0; 2], [width, height]], max_quads: max_quads(viewport), line, ..Self::default() }
    }

    /// The layout of `document` in `viewport`, and what it took.
    pub(crate) fn with_work(document: &Document, viewport: Viewport, kept: &Kept) -> (Self, Work) {
        let Some(metrics) = Metrics::new(viewport) else { return Default::default() };
        let cells = (viewport.columns as usize).saturating_mul(viewport.rows as usize);
        let mut tree = Tree {
            items: Vec::new(),
            nodes: Vec::new(),
            unstyled: Style::DEFAULT,
            metrics,
            commands: commands::named(&document.root),
            given: kept.shares(),
            shares: Vec::new(),
            system: kept.system,
            by_system: None,
            bar: None,
            boxed: None,
            swipes: BTreeMap::new(),
            max_chars: cells.saturating_mul(CHARS_PER_CELL),
            text_left: MAX_TEXT,
            cut: 0,
            layouts_left: 0,
            work: Work::default(),
        };
        let root = At {
            parent: None,
            depth: 0,
            in_scroll: [false; 2],
            vertical: true,
            aligned: false,
            group: None,
            size: 1.0,
            role: Role::Text,
            one_line: false,
            invalid: false,
        };
        tree.node(&document.root, root);
        tree.close();
        tree.share_rows();
        if let Some(root) = tree.nodes.first_mut() {
            root.style.size =
                Size { width: Dimension::length(metrics.width), height: Dimension::length(metrics.height) };
            if let Some([[left, top], [right, bottom]]) = kept.within {
                let [right, bottom] = [metrics.width - right, metrics.height - bottom];
                root.style.padding = taffy::Rect { left, right, top, bottom }.map(LengthPercentage::length);
            }
        }
        tree.layouts_left =
            tree.items.len().saturating_mul(LAYOUTS_PER_ITEM).clamp(TREE_LAYOUTS.start, TREE_LAYOUTS.end);
        let available =
            Size { width: AvailableSpace::Definite(metrics.width), height: AvailableSpace::Definite(metrics.height) };
        compute_root_layout(&mut tree, taffy::NodeId::from(0usize), available);
        tree.lay_out_overs();
        let Tree { mut items, nodes, shares, by_system, bar, swipes, cut, work, .. } = tree;
        // Each item is placed in its parent, which is before it, and its text
        // wrapped to its box. One starved, or in one, is an empty box at its
        // parent's corner.
        let mut corner = metrics.height - EDGE * metrics.line;
        for (i, Node { placed, starved, .. }) in nodes.iter().enumerate() {
            let parent = items.get(i).and_then(|item| item.parent).and_then(|parent| items.get(parent));
            let (around, parent_starved) =
                parent.map_or(([[0.0; 2]; 2], false), |parent| (parent.rect, parent.starved));
            let Some(item) = items.get_mut(i) else { break };
            item.starved = *starved || parent_starved;
            let Size { width, height } = placed.size;
            let [x, y] = item.over.map_or(around[0], |over| over.place(placed.size, around, &mut corner, &metrics));
            if item.starved {
                (item.rect, item.content) = ([[x, y]; 2], [[x, y]; 2]);
                continue;
            }
            let [left, top] = [x + placed.location.x, y + placed.location.y];
            let [right, bottom] = [left + width, top + height];
            let padding = placed.padding;
            item.rect = [[left, top], [right, bottom]];
            item.content = [[left + padding.left, top + padding.top], [right - padding.right, bottom - padding.bottom]];
            let width = item.content[1][0] - item.content[0][0];
            match &mut item.what {
                What::Text(text) => text.wrap(width),
                What::Field(field) => field.width = (width + SLACK) / field.size,
                What::Picture(picture) => picture.wrap(item.rect),
                _ => {}
            }
        }
        let starved = items.iter().filter(|item| item.starved).count();
        // Under a pixel wide or high, by more than rounding takes off one.
        let thin = |[[left, top], [right, bottom]]: Rect| (right - left).min(bottom - top) < 0.99;
        // Whether what is in an item has no room there.
        let squeezed = |&(i, item): &(usize, &Item)| match &item.what {
            What::Plot(plot) => plot.squeezed(item.content),
            What::Picture(picture) => thin(picture.within(item.rect)),
            What::Scroll => item.end > i + 1 && thin(item.rect),
            _ => false,
        };
        let cut = cut + items.iter().enumerate().filter(squeezed).count();
        let version = Version { document: document.document, revision: document.revision };
        let (system, asked) = (kept.system, document.focus);
        let max_quads = kept.within.map_or(usize::MAX, |[from, to]| {
            let [columns, rows] = [(to[0] - from[0]) / metrics.ch, (to[1] - from[1]) / metrics.line].map(|n| n as u32);
            max_quads(Viewport { columns, rows, ..viewport })
        });
        let empty = Self::empty(viewport);
        let max_quads = empty.max_quads.min(max_quads);
        (Self { items, version, asked, shares, system, by_system, bar, swipes, cut, starved, max_quads, ..empty }, work)
    }

    /// What the user can press, as `kept` has what opens open, in the order of the tree.
    pub(crate) fn presses(&self, kept: &Kept) -> Vec<&Press> {
        self.live(&self.stands(kept).0).into_iter().filter_map(|(_, item)| item.press.as_ref()).collect()
    }

    /// Whether pressing `target` only tells the app of that, as a button does: it gives no value, opens nothing, and
    /// is no field.
    pub fn is_button(&self, target: Target) -> bool {
        let does = self.press(target).map(|press| &press.does);
        matches!(does, Some(Does::Activate | Does::Run { .. } | Does::Follow(_))) && !self.is_field(target)
    }

    /// What there is to press in `items`, by index, whether the user can get at it or not.
    pub(crate) fn presses_in(&self, items: Range<usize>) -> impl Iterator<Item = &Press> + Clone {
        self.items.get(items).into_iter().flatten().filter_map(|item| item.press.as_ref())
    }

    /// What pressing `target` does, if it is one of the layout's.
    pub(crate) fn press(&self, target: Target) -> Option<&Press> {
        self.items.iter().filter_map(|item| item.press.as_ref()).find(|press| press.target == target)
    }

    /// The item at `at`, and those it is in, from the innermost out.
    pub(crate) fn around(&self, at: usize) -> impl Iterator<Item = &Item> {
        iter::successors(self.items.get(at), |item| self.items.get(item.parent?))
    }

    /// The index of the item that is `target`, or that is the scroll it scrolls.
    pub(crate) fn place(&self, target: Target) -> Option<usize> {
        self.items.iter().position(|item| item.is(target))
    }

    /// The value that `node` shows, if any.
    pub(crate) fn value(&self, node: NodeId, kept: &Kept) -> Option<f64> {
        self.items.iter().filter(|item| item.node == Some(node)).find_map(|item| kept.value(item))?
    }

    /// The same, to be drawn over what is `on` so far in front of the panel, as a level says it: with
    /// the surface and the edge of what opens over the rest.
    pub fn over(self, on: f32) -> Layout {
        Layout { height: height::MOST.min(on + height::KEYS), ..self }
    }

    /// The same, on a panel with no surface of its own: only what stands on it is drawn, and what is behind
    /// shows between that. So it is with one that is [`over`](Layout::over) the rest.
    pub fn clear(self) -> Layout {
        Layout { clear: true, ..self }
    }

    /// The same with its toasts in the upper left corner, each under the last: a bar is at the lower edge.
    pub fn toasts_at_top(mut self) -> Layout {
        let [_, [_, height]] = self.panel;
        let toasts = self.items.iter().enumerate().filter(|(_, item)| item.over == Some(Over::Corner));
        // Each is as far from that edge as it was from the other.
        let gone = |[[_, top], [_, bottom]]: Rect| top + bottom - height;
        let toasts: Vec<_> = toasts.map(|(at, item)| (at..item.end, gone(item.rect))).collect();
        for (toast, up) in toasts {
            for item in self.items.get_mut(toast).into_iter().flatten() {
                [item.rect, item.content] = [item.rect, item.content].map(|rect| shifted(rect, [0.0, up]));
            }
        }
        self
    }

    /// Whether what is typed with the focus on `target` goes in it.
    pub fn is_field(&self, target: Target) -> bool {
        self.field(target).is_some()
    }

    /// Whether `target` is a field for a password.
    pub fn is_password(&self, target: Target) -> bool {
        self.field(target).is_some_and(|field| field.holds == Holds::Secret)
    }

    /// Whether the user types on, as `kept` has it, in a field that this layout has no more: what
    /// they type is for nothing in it.
    pub fn field_gone(&self, kept: &Kept) -> bool {
        kept.typing() && !kept.focus().is_some_and(|focus| self.is_field(focus))
    }

    /// The field that `target` is the box of, if it is one's.
    pub(crate) fn field(&self, target: Target) -> Option<&Field> {
        let at = self.place(target)?;
        let mut inside = self.items.iter().take(self.items.get(at)?.end).skip(at);
        inside.find_map(|item| match &item.what {
            What::Field(field) if item.parent == Some(at) => Some(field),
            _ => None,
        })
    }

    /// Where the focus enters `node`, a group or what has targets of its own: its selected
    /// target, or else its first, if any. A node is a group before it is one with targets: so a
    /// table is entered at its rows, and its headers, targets of its own in another group, not.
    pub(crate) fn entry(&self, node: NodeId, kept: &Kept) -> Option<Target> {
        let presses = self.presses(kept);
        let enter = |of: fn(&Press) -> NodeId| first(presses.iter().copied().filter(move |press| of(press) == node));
        enter(|press| press.group).or_else(|| enter(|press| press.target.node))
    }
}

/// Where the focus enters a group of these: the selected one, or else the first.
pub(crate) fn first<'a>(mut presses: impl Iterator<Item = &'a Press> + Clone) -> Option<Target> {
    Some(presses.clone().find(|press| press.selected).or_else(|| presses.next())?.target)
}

/// The most quads any panel draws.
pub const MAX_QUADS: usize = 1 << 16;
/// The quads a panel draws for itself and its marks and boxes, beyond its glyphs; and
/// those kept for the pills of its scrolls, of which one takes 9, or 13 with the focus.
const CHROME_QUADS: usize = 64;
pub(crate) const PILL_QUADS: usize = 128;

/// The most quads drawn of a panel of `viewport`: two a cell, more glyphs than
/// show, and the panel's own, at most [`MAX_QUADS`]. The shell sizes its buffers
/// for it.
pub const fn max_quads(viewport: Viewport) -> usize {
    let cells = (viewport.columns as usize).saturating_mul(viewport.rows as usize);
    let quads = cells.saturating_mul(2).saturating_add(CHROME_QUADS + PILL_QUADS);
    if quads < MAX_QUADS { quads } else { MAX_QUADS }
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
    /// The icon before its first line, as high as its size. No character is one, so that a text
    /// that an app or the user gives can't have it.
    pub icon: Option<Icon>,
    pub weight: Weight,
    pub text: String,
    pub size: f32,
    pub role: Role,
    /// Whether it is one line, which ends with [`CUT`] where there is no room for all of it.
    pub one_line: bool,
    /// How much of the room that a line leaves is before it: none of it, half or all.
    pub before: f32,
    /// Its lines, by where they are in it, and the widest, in pixels.
    pub lines: Vec<Range<usize>>,
    pub widest: f32,
}

impl Text {
    pub fn new(text: String, size: f32, role: Role, align: Option<CrossAlign>) -> Self {
        let before = match align {
            None | Some(CrossAlign::Start | CrossAlign::Stretch) => 0.0,
            Some(CrossAlign::Center) => 0.5,
            Some(CrossAlign::End) => 1.0,
        };
        Text {
            icon: None,
            weight: Weight::Regular,
            text,
            size,
            role,
            one_line: false,
            before,
            lines: Vec::new(),
            widest: 0.0,
        }
    }

    /// Whether it is an icon alone, or one character.
    pub fn is_alone(&self) -> bool {
        self.text.chars().count() + usize::from(self.icon.is_some()) == 1
    }

    /// How far into its first line the text starts, in ems.
    pub fn lead(&self) -> f32 {
        lead(self.icon, &self.text)
    }

    /// The height of one of its lines, in pixels.
    pub fn line_height(&self) -> f32 {
        LINE_HEIGHT * self.size
    }

    /// Its line `line`, if it has one.
    pub fn line(&self, line: usize) -> Option<&str> {
        self.lines.get(line).and_then(|range| self.text.get(range.clone()))
    }

    /// Wraps it to `width` pixels, as it shows; or if it is one line, cuts it there, which is
    /// not counted.
    fn wrap(&mut self, width: f32) {
        let mut width = (width + SLACK) / self.size;
        if self.one_line {
            if let Some(kept) = self.weight.cut(&self.text, width - self.lead()) {
                self.text = [kept, CUT].concat();
            }
            width = f32::INFINITY;
        }
        let start = self.text.as_ptr().addr();
        let lines = self.weight.wrap(&self.text, width, self.lead());
        let (lines, widest) = lines.fold((Vec::new(), 0.0f32), |(mut lines, widest), line| {
            let from = line.text.as_ptr().addr().saturating_sub(start);
            lines.push(from..from.saturating_add(line.text.len()));
            (lines, widest.max(line.width))
        });
        (self.lines, self.widest) = (lines, widest * self.size);
    }

    /// How wide and how high it is in the width `available`.
    pub fn measure(&self, available: AvailableSpace) -> Size<f32> {
        let width = match available {
            AvailableSpace::Definite(width) => width.max(0.0),
            AvailableSpace::MinContent => self.weight.widest_word(&self.text, self.lead()).min(LONG_WORD) * self.size,
            AvailableSpace::MaxContent => f32::INFINITY,
        };
        if self.one_line {
            let whole = ((self.lead() + self.weight.measure(&self.text)) * self.size).min(MAX_PIXELS);
            return Size { width: whole.min(width), height: self.line_height() };
        }
        let lines = self.weight.wrap(&self.text, (width + SLACK) / self.size, self.lead());
        let (lines, widest) = lines.fold((0, 0.0f32), |(lines, widest), line| (lines + 1, widest.max(line.width)));
        let [width, height] = [widest * self.size, lines as f32 * self.line_height()].map(|t| t.min(MAX_PIXELS));
        Size { width, height }
    }
}

/// How wide `icon` is before `text`, in ems: itself, and a space if there is any text.
pub(crate) fn lead(icon: Option<Icon>, text: &str) -> f32 {
    icon.map_or(0.0, |_| if text.is_empty() { 1.0 } else { 1.0 + measure(" ") })
}

/// A rectangle with round corners behind what is in a box: what it is filled with,
/// or else see-through; its border, if it has one, within it, and whether that is a
/// frame, which is thicker; its corners' radius, in pixels, as far as its size allows; and how it
/// stands out of what it is on. What is in it keeps off its corners. None, by default.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Surface {
    pub fill: Option<Role>,
    pub border: Option<Role>,
    pub framed: bool,
    pub radius: f32,
    /// The least that is with the focus's ring: for one that is square, but at the round corners of what it is on.
    pub ringed: f32,
    pub stands: Stands,
}

impl Surface {
    /// The default, for constants.
    pub const NONE: Surface =
        Surface { fill: None, border: None, framed: false, radius: 0.0, ringed: 0.0, stands: Stands::Flat };
}

/// How a surface stands out of what it is on (`height.rs`): not, as a plate, or as what is to
/// press.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Stands {
    #[default]
    Flat,
    Plate,
    Press,
}

/// What the user types in: its text in the document, whole, and what shows in place of none;
/// and how it looks.
#[derive(Clone, PartialEq)]
pub(crate) struct Field {
    pub value: String,
    pub placeholder: String,
    pub size: f32,
    pub role: Role,
    pub holds: Holds,
    /// How wide its lines are, in ems, once it is laid out.
    pub width: f32,
}

/// What a field holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Holds {
    Line,
    /// A line for a number, though any text may be in it.
    Number,
    /// A line that shows a dot for each character.
    Secret,
    /// Lines, wrapped, and Enter begins one.
    Lines,
}

impl Holds {
    /// Whether the user can speak there: a password is not to be heard, and what is said comes as words,
    /// which are no number.
    pub fn takes_speech(self) -> bool {
        matches!(self, Holds::Line | Holds::Lines)
    }
}

/// Without its text, which may be a password.
impl fmt::Debug for Field {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Field").field("holds", &self.holds).finish_non_exhaustive()
    }
}

/// A disc with a letter or two in its middle, or a photo in their place once that is there, and how it is
/// ringed, if it is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Disc {
    pub initials: String,
    pub photo: Option<PictureRef>,
    pub ring: Option<Role>,
}

/// A picture, its size where nothing else says one, and the radius of its corners, on the page and on
/// a plate, all in pixels; and what it shows in words.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Picture {
    pub of: PictureRef,
    pub size: [f32; 2],
    pub radii: [f32; 2],
    pub alt: Text,
}

/// How wide what is `own` pixels wide by itself is in the width `available`, where a line is `line` high.
fn fitted(own: f32, available: AvailableSpace, line: f32) -> f32 {
    match available {
        AvailableSpace::Definite(room) => own.min(room.max(0.0)),
        AvailableSpace::MinContent => own.min(NARROWEST * line),
        AvailableSpace::MaxContent => own,
    }
}

impl Picture {
    /// How large it is where so much is `known` of that, and else `wide`: no style's `aspect_ratio`
    /// says it, as taffy goes by none where it asks for the content's size.
    fn measure(&self, known: Size<Option<f32>>, wide: f32) -> Size<f32> {
        let [own, high] = self.size;
        let width = known.width.or(known.height.map(|height| height * own / high)).unwrap_or(wide);
        Size { width, height: known.height.unwrap_or(width * high / own) }.map(|side| side.min(MAX_PIXELS))
    }

    /// Where it is in `rect`: in the middle, as large as fits.
    pub fn within(&self, [[left, top], [right, bottom]]: Rect) -> Rect {
        let [width, height] = self.size;
        let scale = ((right - left) / width).min((bottom - top) / height).max(0.0) / 2.0;
        let [x, y] = [(left + right) / 2.0, (top + bottom) / 2.0];
        [[x - width * scale, y - height * scale], [x + width * scale, y + height * scale]]
    }

    /// Wraps its alt to where it is in `rect`, but for a margin, and leaves it out unless all of it has
    /// room there, no word broken.
    fn wrap(&mut self, rect: Rect) {
        let line = self.alt.line_height();
        let [[left, top], [right, bottom]] = self.within(rect);
        let [width, height] = [right - left - line, bottom - top - line];
        self.alt.wrap(width.max(0.0));
        if self.alt.weight.widest_word(&self.alt.text, 0.0) * self.alt.size > width
            || self.alt.lines.len() as f32 * line > height
        {
            self.alt.lines.clear();
        }
    }
}

/// The values of a chart.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plot {
    pub form: Form,
    pub series: Vec<Series>,
    /// The em of its labels, in pixels.
    pub size: f32,
}

impl Plot {
    /// The points of all its series.
    pub fn points(&self) -> impl Iterator<Item = &f32> {
        self.series.iter().flat_map(|series| &series.points)
    }

    /// Whether it has points, and hardly a mark has room in `rect`.
    pub fn squeezed(&self, [[left, top], [right, bottom]]: Rect) -> bool {
        !(has_room(left, right) && has_room(top, bottom)) && self.points().next().is_some()
    }
}

/// The radius of what marks a chart's points, in pixels.
pub(crate) const MARK: f32 = 6.0;

/// Whether a mark has room between `from` and `to`, and a few pixels to go: with none, the
/// points of a line would be nowhere.
pub(crate) fn has_room(from: f32, to: f32) -> bool {
    (to - MARK) - (from + MARK) >= 3.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Form {
    /// A line for each series, over each other, on a grid.
    Lines,
    /// The bars of its one series, from zero: with their values, or on a grid.
    Bars,
    /// A line alone, marked where it ends.
    Bare,
}

/// Points evenly apart, and how they look.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Series {
    pub points: Vec<f32>,
    pub role: Role,
    pub shape: Shape,
}

/// What marks points, so that series are told apart by more than their colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shape {
    Disc,
    Square,
    Ring,
}

/// What an item of a layout is: what every kind of widget is made of.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum What {
    /// A box of others, on a surface.
    Box(Surface),
    /// A box whose children are clipped to it: one that ends past it counts as cut.
    Clip,
    /// A box whose children are clipped to it and scrolled.
    Scroll,
    /// A volume, whose boxes the shell draws in 3D: how wide it asks to be, or 0 if that
    /// is a part of its parent's width.
    Volume(f32),
    Text(Text),
    Field(Field),
    /// An icon, as large as its square box.
    Icon(Icon, Role),
    /// A chart's values, as large as its box.
    Plot(Plot),
    /// A disc, as large as fits in its box, in its middle.
    Disc(Disc),
    /// A picture, as large as fits in its box, in its middle.
    Picture(Picture),
}

impl What {
    /// Whether it is only room for others, with nothing to see of its own.
    pub fn is_room(&self) -> bool {
        matches!(self, What::Clip | What::Box(Surface { fill: None, border: None, .. }))
    }

    /// The text it shows, and is measured as, if any.
    pub fn text(&self) -> Option<&Text> {
        match self {
            What::Text(text) => Some(text),
            What::Box(_)
            | What::Clip
            | What::Scroll
            | What::Volume(_)
            | What::Field(_)
            | What::Icon(..)
            | What::Plot(_)
            | What::Disc(_)
            | What::Picture(_) => None,
        }
    }
}

/// Some of a collection's items, one after another: S4's virtualization.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slice {
    /// The node that says so, and which numbering of the items it goes by.
    pub node: NodeId,
    pub epoch: u64,
    /// The index of the first here, and how many there are, here or not.
    pub start: u64,
    pub total: u64,
    /// How high one is, as the app takes it, in pixels.
    pub height: f32,
}

/// How an item moves in the box it is in, by the time: for who draws the view, as neither it
/// nor the layout is made anew for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    /// It turns round its middle, once in [`TURN`]: an icon, as what turns is a square quad.
    Turns,
    /// It goes to and fro around where it rests, once in [`SWING`]: either way half as far as it
    /// is from the left of the box, or [`SWAY`] if that is less.
    Swings,
    /// Once it is further left or right in its box than it was, it goes over from there, in
    /// [`GOES`]. It is known by this node: only one part of a node goes over. On what is to
    /// press, it is the surface of the one chosen that goes over to it, from the one before; this
    /// is the node that holds them all, and nothing else moves there.
    Goes(NodeId),
}

/// How long a turn takes, a way to and fro, and the way over to another place, or up to its
/// level of what opens over the rest.
pub const TURN: Duration = Duration::from_millis(1200);
pub const SWING: Duration = Duration::from_millis(2400);
pub const GOES: Duration = Duration::from_millis(130);
/// And how long the text of a field takes, or a page down, for the eye to follow what it read.
pub(crate) const GLIDES: Duration = Duration::from_millis(250);
/// How far what swings goes at most, in pixels: no faster than 5° a second, to not pull the
/// eye from what one reads.
pub const SWAY: f32 = 80.0;

/// One item of a layout, in the order of the tree, each before what is in it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    /// The node of the document it shows, if it is not a part of one.
    pub node: Option<NodeId>,
    pub what: What,
    /// Where it goes if it is over the rest, and not among what is in its parent.
    pub over: Option<Over>,
    /// What a user presses on it, if anything.
    pub press: Option<Press>,
    /// What the document has of the collection it scrolls, if it is a scroll of one: each
    /// item of the layout right in it is one of the collection's, in order.
    pub slice: Option<Slice>,
    /// Whether it scrolls across, and not down, if it is a scroll.
    pub across: bool,
    /// The edge it is kept at as what is in it changes, if it is a scroll that is, until the user
    /// scrolls away from there.
    pub follows: Option<Way>,
    /// The value of its node, which the user gives it: by the action of this name, and
    /// what it is in the document, if it has one yet. What is `on` in the item goes by it,
    /// and no more by that of an item around.
    pub value: Option<(&'static str, Option<f64>)>,
    /// What it is instead, while the value it goes by, as the user last gave it, is one of
    /// these.
    pub on: Option<(RangeInclusive<f64>, What)>,
    /// How it moves, if it does: what is to press does not move itself, see [`Motion::Goes`].
    pub motion: Option<Motion>,
    /// The item it is in, and one past the last item in it.
    pub parent: Option<usize>,
    pub end: usize,
    /// Its box, and the box inside its padding, in the panel's pixels before any
    /// scroll.
    pub rect: Rect,
    pub content: Rect,
    /// Whether it is no target, nor what it is in through it, as its node is disabled.
    pub disabled: bool,
    pub starved: bool,
}

impl Item {
    /// Not placed yet.
    pub fn new(node: Option<NodeId>, what: What) -> Self {
        let empty = [[0.0; 2]; 2];
        Item {
            node,
            what,
            over: None,
            press: None,
            slice: None,
            across: false,
            follows: None,
            value: None,
            on: None,
            motion: None,
            parent: None,
            end: 0,
            rect: empty,
            content: empty,
            disabled: false,
            starved: false,
        }
    }

    /// Not placed yet, a part of its node: `off`, or `on` while the value it goes by is one
    /// of `values`.
    pub fn turned(off: What, on: What, values: RangeInclusive<f64>) -> Self {
        Item { on: Some((values, on)), ..Item::new(None, off) }
    }

    /// What it is instead by `value`, if it is anything else.
    pub fn turned_on(&self, value: Option<f64>) -> Option<&What> {
        self.on.as_ref().filter(|(on, _)| value.is_some_and(|value| on.contains(&value))).map(|(_, what)| what)
    }

    /// Whether it is the line of the splitter `node`, with the grip on it.
    pub fn is_line_of(&self, node: NodeId) -> bool {
        self.node == Some(node) && self.value.is_some_and(|(by, _)| by == RATIO)
    }

    /// Whether it is a scroll across, and whether one down.
    pub fn scrolls(&self) -> [bool; 2] {
        [true, false].map(|across| self.what == What::Scroll && self.across == across)
    }

    /// `rect` as it is to a scroll down, if this one scrolls across: turned over, so that what is along
    /// it goes down; or back.
    pub fn along(&self, rect: Rect) -> Rect {
        if self.across { rect.map(|[x, y]| [y, x]) } else { rect }
    }

    /// The target it is, if any.
    pub fn target(&self) -> Option<Target> {
        self.press.as_ref().map(|press| press.target)
    }

    /// Whether it is `target`, or the scroll that `target` scrolls.
    pub fn is(&self, target: Target) -> bool {
        match target.part {
            Part::Scroll(_) => self.what == What::Scroll && self.node == Some(target.node),
            _ => self.target() == Some(target),
        }
    }
}

/// Where an item goes: the item it is in, how deep, whether in a scroll across and in one
/// down, at any depth, whether its parent sets its children down, and says how they are
/// aligned, the node whose group what is pressed there is of, if not one of its own
/// ([`Press::group`]), how text there looks, unless its widget says otherwise, and whether it
/// is the control of a form's field that is invalid.
#[derive(Clone, Copy)]
pub(crate) struct At {
    parent: Option<usize>,
    depth: usize,
    in_scroll: [bool; 2],
    pub vertical: bool,
    aligned: bool,
    pub group: Option<NodeId>,
    /// In ems of the body's.
    pub size: f32,
    pub role: Role,
    /// Whether each text there is one line, cut where there is no room for all of it.
    one_line: bool,
    pub invalid: bool,
}

impl At {
    /// In this `item`, which is there, beside what is in it.
    pub fn on(self, item: usize) -> At {
        At { parent: Some(item), depth: self.depth + 1, ..self }
    }

    /// `style` of an item as wide as what is in it, as far as there is room, in a column that
    /// does not say how its children are, which else stretches it.
    pub fn hug(self, mut style: Style) -> Style {
        if self.vertical && !self.aligned {
            style.align_self = Some(AlignItems::FLEX_START);
            style.max_size.width = Dimension::percent(1.0);
        }
        style
    }

    /// `style` of an item that is not stretched to its parent's, unless that one says so.
    pub fn unstretched(self, style: Style) -> Style {
        if self.aligned { style } else { Style { align_self: Some(AlignItems::FLEX_START), ..style } }
    }

    /// Here, where a scroll takes the room there is, as if it were in none.
    pub fn unscrolled(self) -> Self {
        At { in_scroll: [false; 2], ..self }
    }

    /// `style` of an item across all the room there is, as its parts have shares of it.
    pub fn fill(self, mut style: Style) -> Style {
        style.align_self = Some(AlignItems::STRETCH);
        if !self.vertical && style.size.width.is_auto() {
            style.flex_grow = style.flex_grow.max(1.0);
        }
        style
    }

    /// Here, in the zone `node` is for the keys, if it is one. In S4's composite all that
    /// is pressed is of its group, one stop for Tab, which the arrows walk; in a region,
    /// and in the document's root whatever it says, each is its own.
    pub fn zoned(self, node: &WidgetInstance) -> Self {
        let group = match node.interaction.navigation.as_ref().map(|zone| zone.mode) {
            Some(NavigationMode::Composite) if self.parent.is_some() => Some(node.id),
            Some(_) => None,
            None => self.group,
        };
        At { group, ..self }
    }

    /// The same place, where text, however deep in what is put there, is of `size` and `role`.
    pub fn look(self, size: f32, role: Role) -> Self {
        At { size, role, ..self }
    }

    /// The same place, where each text, however deep in what is put there, is one line.
    pub fn one_line(self) -> Self {
        At { one_line: true, ..self }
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
/// budgets of text and of layouts, and the texts and nodes cut.
pub(crate) struct Tree {
    items: Vec<Item>,
    nodes: Vec<Node>,
    /// The style of no node: with the features of taffy that another crate may turn on, no
    /// reference to a constant one lasts.
    unstyled: Style,
    pub metrics: Metrics,
    /// Those not yet given to the first item of the node that names them.
    commands: Commands,
    /// The share the user gave the first side of a splitter, and what each has here (`Layout::shares`).
    pub given: BTreeMap<NodeId, f64>,
    pub shares: Vec<(NodeId, f64, f64)>,
    pub system: Option<System>,
    pub by_system: Option<usize>,
    pub bar: Option<usize>,
    /// A node that is not yet added and goes in a box of its own, and the style of that.
    pub boxed: Option<(NodeId, Style)>,
    pub swipes: BTreeMap<NodeId, Vec<Swipe>>,
    /// How many characters a text keeps, and how many bytes all that follow.
    max_chars: usize,
    text_left: usize,
    pub cut: usize,
    layouts_left: usize,
    work: Work,
}

impl Tree {
    /// `text` at `size` in the colour of `role`, as much of it as [`Tree::bounded`] keeps.
    pub fn text(&mut self, text: &str, size: f32, role: Role) -> What {
        self.aligned(text, size, role, None)
    }

    /// The same, each of its lines moved over the room it leaves, as `align` says.
    pub fn aligned(&mut self, text: &str, size: f32, role: Role, align: Option<CrossAlign>) -> What {
        What::Text(Text::new(self.bounded(text), size, role, align))
    }

    /// As much of `text` as is left to keep, and a panel could show; cut, it ends with `CUT`.
    pub fn bounded(&mut self, text: &str) -> String {
        let mut end = text.char_indices().nth(self.max_chars).map_or(text.len(), |(end, _)| end).min(self.text_left);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text_left -= end;
        let kept = text.get(..end).unwrap_or_default();
        if end == text.len() {
            return kept.into();
        }
        self.cut += 1;
        [kept, CUT].concat()
    }

    /// How many items there are.
    pub fn items(&self) -> usize {
        self.items.len()
    }

    /// The innermost item around this place that shows as a surface, as a card does.
    pub fn surface_around(&self, at: At) -> Option<usize> {
        let mut around = iter::successors(at.parent, |&i| self.items.get(i)?.parent);
        around.find(|&i| match self.items.get(i).map(|item| &item.what) {
            Some(What::Box(surface)) => surface.fill.or(surface.border).is_some(),
            _ => false,
        })
    }

    /// Adds an item `at` its parent's end, measured as its text if it has one: where
    /// what is in it goes. None if the layout is full.
    pub fn add(&mut self, entry: Item, style: Style, at: At) -> Option<At> {
        let mut entry = self.commanded(entry);
        let item = self.items.len();
        if item >= MAX_ITEMS {
            self.cut += 1;
            return None;
        }
        let over = entry.over.is_some();
        let [across, down] = at.in_scroll.map(|in_scroll| in_scroll && !over);
        let is = entry.scrolls();
        let inside = At {
            parent: Some(item),
            depth: at.depth + 1,
            in_scroll: [across || is[0], down || is[1]],
            vertical: style.flex_direction == FlexDirection::Column,
            aligned: style.align_items.is_some(),
            group: at.group.filter(|_| !over),
            ..at
        };
        if let What::Text(text) = &mut entry.what {
            text.one_line = at.one_line;
        }
        let press = entry.press.map(|press| match press.target.part {
            Part::Whole | Part::Around => Press { group: at.group.unwrap_or(press.group), ..press },
            _ => press,
        });
        self.items.push(Item { press, parent: at.parent, end: item + 1, ..entry });
        let placed = Placed::with_order(0);
        self.nodes.push(Node {
            style,
            children: Vec::new(),
            cache: Cache::default(),
            placed,
            asked: 0,
            starved: false,
        });
        if let Some(parent) = at.parent.filter(|_| !over).and_then(|parent| self.nodes.get_mut(parent)) {
            parent.children.push(taffy::NodeId::from(item));
        }
        Some(inside)
    }

    /// `item`, to press as the document says of its node, if it is the first of it and says so
    /// at all: it runs a command where it would activate the node, or do nothing; or, if it is
    /// disabled, neither. What else its kind of widget does, as to open, it still does.
    fn commanded(&mut self, mut item: Item) -> Item {
        let Some(runs) = item.node.and_then(|node| self.commands.remove(&node)) else { return item };
        item.press = match (item.press.take(), runs) {
            (Some(own), runs) if own.does == Does::Activate => runs.map(|runs| Press { does: runs.does, ..own }),
            (own, runs) => own.or(runs),
        };
        // A text that is disabled is as any other.
        item.disabled = item.press.is_none() && item.what.text().is_none();
        item
    }

    /// Has `node`, not yet added, be no target, whatever command it names.
    pub fn disable(&mut self, node: &WidgetInstance) {
        self.commands.insert(node.id, None);
    }

    /// Whether `node`, not yet added, is to be no target, as it is disabled or its command is.
    pub fn is_disabled(&self, node: &WidgetInstance) -> bool {
        self.commands.get(&node.id) == Some(&None)
    }

    /// Whether a node `at` its place is too deep to be added, with all that is in it.
    pub fn too_deep(&mut self, at: At) -> bool {
        let deep = at.depth > MAX_DEPTH;
        self.cut += usize::from(deep);
        deep
    }

    /// Lays out what is over the rest, each no larger than leaves `EDGE` around it, and as
    /// wide as what it is beside at least.
    fn lay_out_overs(&mut self) {
        let Metrics { width, height, line, .. } = self.metrics;
        let [width, height] = [width, height].map(|side| (side - 2.0 * EDGE * line).max(0.0));
        for i in 0..self.items.len() {
            let Some(Item { over: Some(over), parent, .. }) = self.items.get(i) else { continue };
            let beside = parent.filter(|_| matches!(over, Over::Beside(_))).and_then(|parent| self.nodes.get(parent));
            let least = beside.map_or(0.0, |beside| beside.placed.size.width);
            let Some(node) = self.nodes.get_mut(i) else { break };
            node.style.min_size.width = Dimension::length(least.min(width));
            node.style.max_size = Size::from_lengths(width, height);
            let available = Size { width: AvailableSpace::Definite(width), height: AvailableSpace::Definite(height) };
            compute_root_layout(self, taffy::NodeId::from(i), available);
        }
    }

    /// Ends each item after the last in it, once all are added. What has a scroll in it may
    /// be smaller than what is in it, as the scroll may: so a scroll takes no more than the
    /// panel leaves it, however deep it is. One across gives way in its width alone.
    fn close(&mut self) {
        // Whether there are scrolls across in each item, and scrolls down.
        let mut scrolls = vec![[false; 2]; self.items.len()];
        for i in (0..self.items.len()).rev() {
            let (Some(item), Some(&holds)) = (self.items.get(i), scrolls.get(i)) else { continue };
            let (end, parent, over) = (item.end, item.parent, item.over.is_some());
            let ([across, down], is) = (holds, item.scrolls());
            let is_box = matches!(item.what, What::Box(_) | What::Clip);
            if let Some(node) = self.nodes.get_mut(i).filter(|_| is_box || item.what == What::Scroll) {
                let least = &mut node.style.min_size;
                if across || down && is_box {
                    least.width = Dimension::length(0.0);
                }
                if down {
                    least.height = Dimension::length(0.0);
                }
            }
            let Some(parent) = parent else { continue };
            if let (Some(item), Some(holds)) = (self.items.get_mut(parent), scrolls.get_mut(parent)) {
                item.end = item.end.max(end);
                if !over {
                    *holds = [holds[0] || across || is[0], holds[1] || down || is[1]];
                }
            }
        }
    }

    /// Keeps a volume or a picture to two thirds of the panel's width where anything is beside it in a
    /// row, and has that give way before it does. A row that wraps is left alone: what has no room there
    /// goes under the rest.
    fn share_rows(&mut self) {
        // How many are in each item, and whether one of them is such.
        let mut insides = vec![(0, false); self.items.len()];
        for item in self.items.iter().filter(|item| item.over.is_none()) {
            if let Some((count, shares)) = item.parent.and_then(|parent| insides.get_mut(parent)) {
                *count += 1;
                *shares |= matches!(item.what, What::Volume(_) | What::Picture(_));
            }
        }
        let row = |Style { flex_direction, flex_wrap, .. }: &Style| {
            (*flex_direction, *flex_wrap) == (FlexDirection::Row, FlexWrap::NoWrap)
        };
        let (least, most) = (NARROWEST * self.metrics.line, MOST * self.metrics.width);
        let shares = |((count, shares), node): (_, &Node)| count > 1 && shares && row(&node.style);
        let shared: Vec<_> = insides.into_iter().zip(&self.nodes).map(shares).collect();
        for (item, node) in self.items.iter().zip(&mut self.nodes).filter(|(item, _)| item.over.is_none()) {
            if item.parent.and_then(|parent| shared.get(parent)) != Some(&true) {
                continue;
            }
            match item.what {
                What::Volume(own) | What::Picture(Picture { size: [own, _], .. }) => {
                    node.style.max_size.width = Dimension::length(most);
                    // A volume that is a part of the row has no width of its own to keep the least of.
                    if own == 0.0 {
                        node.style.min_size.width = Dimension::length(least);
                    }
                }
                _ => node.style.flex_shrink *= YIELDS,
            }
        }
    }

    /// `layout` as S4's native client has it: a column, its lengths in `ch`
    /// across and lines down. In a scroll down, what is set down does not shrink, but
    /// what is set across does, so that it wraps. In one across, what is set across does not
    /// shrink.
    pub fn style(&self, layout: LayoutSpec, at: At) -> Style {
        let Metrics { ch, line, .. } = self.metrics;
        let units = |value: FiniteF64| (value.get() as f32).clamp(0.0, MAX_UNITS);
        let length = |length: Length, unit: f32| match length {
            Length::Auto => Dimension::auto(),
            Length::Units(value) => Dimension::length(units(value) * unit),
            Length::Fraction(value) => Dimension::percent((value.get() as f32).clamp(0.0, 1.0)),
        };
        let padding = |value: FiniteF64, unit: f32| LengthPercentage::length(units(value) * unit);
        let [across, down] = at.in_scroll;
        Style {
            flex_direction: FlexDirection::Column,
            flex_grow: units(layout.grow),
            flex_shrink: if (at.vertical && down) || (!at.vertical && across) { 0.0 } else { 1.0 },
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
                // What has no room there begins where the room does.
                MainAlign::Center => JustifyContent::SAFE_CENTER,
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

    /// What the item of `node` is.
    fn what(&self, node: taffy::NodeId) -> Option<&What> {
        self.items.get(usize::from(node)).map(|item| &item.what)
    }

    /// The text `node` is measured as, if it is a leaf of text.
    fn text_of(&self, node: taffy::NodeId) -> Option<&Text> {
        self.what(node)?.text()
    }

    fn style_of(&self, node: taffy::NodeId) -> &Style {
        self.get(node).map_or(&self.unstyled, |node| &node.style)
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
        let line = self.metrics.line;
        let leaf = |measure: &dyn Fn(Size<Option<f32>>, AvailableSpace) -> Size<f32>| {
            let measure = |known, available: Size<_>| measure(known, available.width);
            compute_leaf_layout(inputs, self.style_of(id), |_, _| 0.0, measure)
        };
        match self.what(id) {
            Some(What::Text(text)) => leaf(&|_, available| text.measure(available)),
            Some(What::Picture(picture)) => {
                leaf(&|known, available| picture.measure(known, fitted(picture.size[0], available, line)))
            }
            Some(&What::Volume(own)) => leaf(&|known, available| Size {
                width: known.width.unwrap_or(fitted(own, available, line)),
                height: known.height.unwrap_or_default(),
            }),
            _ => compute_flexbox_layout(self, id, inputs),
        }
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
    /// Whether it answers `input` too. A `text`, of this style, is as high as its width
    /// makes it, whatever height there is, unless it has a size of its own. One that had all the
    /// room it wants is the same in a box just as wide; but one that measured no wider in less
    /// room may have been cut in more lines than fit that width, and so may one in a box, whose
    /// width can be that of something else in it.
    fn answers(&self, input: &LayoutInput, text: Option<&Style>) -> bool {
        let (known, available, size) = (input.known_dimensions, input.available_space, self.output.size);
        let any_height = text.is_some_and(|style| style.size == Size::auto());
        let whole = text.is_some() && self.available.width == AvailableSpace::MaxContent;
        (known.width == self.known.width || whole && known.width == Some(size.width))
            && (known.height == self.known.height || known.height == Some(size.height))
            && (known.width.is_some() || self.available.width.is_roughly_equal(available.width))
            && (any_height || known.height.is_some() || self.available.height.is_roughly_equal(available.height))
    }
}

impl Cache {
    fn get(&self, input: &LayoutInput, text: Option<&Style>) -> Option<LayoutOutput> {
        match input.run_mode {
            RunMode::PerformLayout => {
                self.placed.filter(|answer| answer.answers(input, text)).map(|answer| answer.output)
            }
            RunMode::ComputeSize => self
                .sizes
                .iter()
                .find(|answer| answer.answers(input, text))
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
        let Node { cache, style, .. } = self.get(node)?;
        cache.get(inputs, self.text_of(node).map(|_| style))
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
