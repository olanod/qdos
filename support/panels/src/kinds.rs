//! What each kind of S4's widgets is made of: boxes on their surfaces, texts and icons,
//! in scrolls ([`What`]). A kind has a line in [`Tree::node`], and one that takes more
//! than a few lines a file of its own here, with its tests, which needs nothing of the
//! drawing. What widgets have in common in how they look is in `looks`.
//!
//! A kind does nothing for the command its node may name (`commands`). [`Tree::add`] has the
//! first item of the node run it, where pressing that would activate the node or do nothing;
//! and be no target while the node or the command is disabled. A kind that does something else
//! when it is pressed keeps that, and reads `disabled` itself; and one whose own press is to
//! activate, as a field's is to type, is named in `commands::walk`, to keep it while only its
//! command is disabled. To draw a node as disabled, a kind asks [`Tree::is_disabled`] before it
//! adds the item; what it will not have pressed at all, it gives to [`Tree::disable`].
//!
//! A widget not drawn as itself yet is a column of its kind's name, faint, its text, if
//! it has one, and what is in it. One of a kind that is neither S4's nor a volume has no place
//! here: it says something to the shell, which offered to take that kind; but for the place of the shell's own menu
//! (`system`).

use s4_protocol::{
    CoreWidget, Insets, LayoutSpec, Length, VirtualizationSpec, WidgetInstance, is_reserved_widget_id, spatial,
};
use taffy::{AlignSelf, Dimension, FlexDirection, FlexWrap, JustifyContent, Overflow, Size, Style};

use crate::{
    Icon, Role, Way, commands,
    layout::{At, Item, Metrics, Motion, Slice, Surface, Tree, What},
    press::Does,
};
use looks::{ABOVE, APART, BESIDE, HEADING, ROW_RADIUS, SMALL, framed, gap, padding, shown_as, square};
pub(crate) use looks::{CONTROL_LINES, OVER};
use props::Props;

mod alert;
mod app_shell;
mod avatar;
mod badge;
mod bar;
mod breadcrumb;
mod button;
mod card;
mod chart;
mod choice;
mod dialog;
mod field;
mod folds;
mod form_field;
mod icons;
mod image;
mod link;
mod listbox;
mod looks;
mod menu;
mod pagination;
mod popover;
mod progress;
mod props;
mod radio;
mod rating;
mod segmented;
mod select;
mod skeleton;
mod slider;
mod splitter;
pub(crate) use splitter::{IN_HAND, RATIO};
mod status_bar;
mod stepper;
mod steps;
mod system;
pub use system::{System, opens_main_menu};
mod tabbed;
mod table;
mod tabs;
mod toast;
mod toggle;

/// How wide a separator is, in pixels: as a border.
const HAIRLINE: f32 = 2.0;

impl Tree {
    /// Adds `node`, `at` its place, and what is in it, unless it is too deep. None once the
    /// layout is full.
    pub fn node(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        if self.too_deep(at) {
            return Some(());
        }
        let at = match self.boxed.take_if(|(boxed, _)| *boxed == node.id) {
            Some((_, style)) => self.group(style, at)?,
            None => at,
        };
        let at = at.zoned(node);
        let item = self.items();
        self.kind(node, at)?;
        self.notice(node, item, at)
    }

    /// The same, as its kind has it.
    fn kind(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Some(kind) = CoreWidget::from_type(&node.kind) else {
            let volume = node.kind.major() == spatial::MAJOR && node.kind.as_str() == spatial::VOLUME;
            return if volume {
                self.volume(node, at)
            } else if is_reserved_widget_id(node.kind.as_str()) {
                self.other(node, at)
            } else if node.kind.as_str() == system::SYSTEM {
                self.place_of_system(node, at)
            } else if node.kind.as_str() == bar::BAR {
                self.bar = self.surface_around(at);
                Some(())
            } else {
                Some(())
            };
        };
        let swipes = commands::swipes(node);
        if !swipes.is_empty() {
            self.swipes.insert(node.id, swipes);
        }
        match kind {
            CoreWidget::AppShell => self.app_shell(node, at),
            CoreWidget::Column => self.column(node, FlexDirection::Column, at),
            CoreWidget::Row => self.column(node, FlexDirection::Row, at),
            CoreWidget::Scroll => {
                let follows = match node.text("follow") {
                    Some("start") => Some(Way::Up),
                    Some("end") => Some(Way::Down),
                    _ => None,
                };
                let across = goes_across(node);
                let slice = self.slice(node).filter(|_| !across);
                let scroll = Item { slice, across, follows, ..Item::new(Some(node.id), What::Scroll) };
                let inside = self.add(scroll, self.scroll(node, at), at)?;
                self.children(node, inside)
            }
            CoreWidget::Text => self.plain(node, at),
            CoreWidget::Image => self.image(node, at),
            CoreWidget::Button => self.button(node, at),
            CoreWidget::Field => self.field(node, at),
            CoreWidget::Checkbox => self.checkbox(node, None, at),
            CoreWidget::Switch => self.switch(node, None, at),
            CoreWidget::Radio => self.radio(node, at),
            CoreWidget::Slider => self.slider(node, at),
            CoreWidget::Rating => self.rating(node, at),
            CoreWidget::Select => self.select(node, at),
            CoreWidget::Segmented => self.segmented(node, at),
            CoreWidget::Menu => self.menu(node, at),
            CoreWidget::Pagination => self.pagination(node, at),
            CoreWidget::Badge => self.badge(node, at),
            CoreWidget::Spinner => self.spinner(node, at),
            CoreWidget::Progress => self.progress(node, at),
            CoreWidget::Skeleton => self.skeleton(node, at),
            CoreWidget::Avatar => self.avatar(node, at),
            CoreWidget::Chart => self.chart(node, at),
            CoreWidget::Alert => self.alert(node, at),
            CoreWidget::StatusBar => self.status_bar(node, at),
            CoreWidget::Separator => self.line(Some(node), at),
            CoreWidget::Dialog => self.dialog(node, at),
            CoreWidget::Drawer => self.drawer(node, at),
            CoreWidget::Toast => self.toast(node, at),
            CoreWidget::Popover => self.popover(node, at),
            CoreWidget::Tooltip => self.tooltip(node, at),
            CoreWidget::FormField => self.form_field(node, at),
            CoreWidget::Accordion => self.accordion(node, at),
            CoreWidget::Tree => self.tree(node, at),
            CoreWidget::Breadcrumb => self.breadcrumb(node, at),
            CoreWidget::Steps => self.steps(node, at),
            CoreWidget::Card => self.card(node, at),
            CoreWidget::Splitter => self.splitter(node, at),
            CoreWidget::Tabs => self.tabs(node, at),
            CoreWidget::Table => self.table(node, at),
            CoreWidget::Listbox => self.listbox(node, at),
            CoreWidget::Term => self.other(node, at),
            CoreWidget::WindowWorkspace => self.other(node, at),
            CoreWidget::WindowControls => self.other(node, at),
            CoreWidget::Window => self.other(node, at),
            CoreWidget::Video => self.other(node, at),
            CoreWidget::PushToTalk => self.other(node, at),
        }
    }

    /// A column, or a row, of what is in `node`, framed if it is the chosen one of several. One that
    /// may be that, or names a command, has a list's row's corners, and the room around what is in
    /// it, for the focus's ring to be clear of that, unless the app gives it a padding: one of zero
    /// is none given.
    fn column(&mut self, node: &WidgetInstance, direction: FlexDirection, at: At) -> Option<()> {
        let (mut surface, mut style) = (Surface::default(), self.directed(node.layout, direction, at));
        if node.interaction.invoke.is_some() || node.flag("selected").is_some() {
            let Metrics { ch, line, .. } = self.metrics;
            surface.radius = ROW_RADIUS * line;
            if node.layout.padding == Insets::default() {
                style.padding = padding(BESIDE * ch, ABOVE * line);
            }
        }
        framed(node, &mut surface, &mut style);
        let inside = self.add(Item::new(Some(node.id), What::Box(surface)), style, at)?;
        self.children(node, inside)
    }

    /// `layout`'s style for a column, or for a row. S4 has one gap, and a row's is in `ch` down
    /// too: the rows of one that wraps are as far apart as what is in them, and read as one. That
    /// is less than the lines S4 counts for them, so nothing is higher than an app expects.
    fn directed(&self, layout: LayoutSpec, flex_direction: FlexDirection, at: At) -> Style {
        let mut style = Style { flex_direction, ..self.style(layout, at) };
        if flex_direction == FlexDirection::Row {
            style.gap.height = style.gap.width;
        }
        style
    }

    /// `layout`'s style for a row of controls that wraps: they are as far apart, both ways, as the
    /// focus's ring around one needs, and a gap that the app gives is dropped.
    fn apart(&self, layout: LayoutSpec, at: At) -> Style {
        let apart = APART * self.metrics.ch;
        let row = Style { flex_direction: FlexDirection::Row, flex_wrap: FlexWrap::Wrap, ..self.style(layout, at) };
        Style { gap: gap(apart, apart), ..row }
    }

    /// The style of `node`, a scroll, set as S4's native client sets it: it takes no more
    /// than its parent gives it, and if it grows with no size of its own, it grows from
    /// nothing, so as not to push its parent open. What is in it starts at its top, so that
    /// all of it can be scrolled to. One that goes across is as high as what is in it.
    fn scroll(&self, node: &WidgetInstance, at: At) -> Style {
        let mut style = Style { justify_content: Some(JustifyContent::FLEX_START), ..self.style(node.layout, at) };
        if goes_across(node) {
            style.overflow.x = Overflow::Hidden;
        } else {
            style.overflow.y = Overflow::Hidden;
        }
        if node.layout.grow.get() > 0.0 && node.layout.width == Length::Auto && node.layout.height == Length::Auto {
            style.flex_basis = Dimension::length(0.0);
        }
        style
    }

    /// What is in `rows` of a collection, if it is of one.
    fn slice(&self, rows: &WidgetInstance) -> Option<Slice> {
        let VirtualizationSpec { start, total, estimated_item_extent, epoch, .. } = rows.virtualization?;
        let height = estimated_item_extent as f32 * self.metrics.line;
        Some(Slice { node: rows.id, epoch, start, total, height })
    }

    /// A text, faint if it is disabled; or a link if it has an address, or names a command. Its
    /// `align` is that of its lines.
    fn plain(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        if !node.children.is_empty() {
            return self.other(node, at);
        }
        let href = node.text("href").map(|href| Does::Follow(href.into()));
        if let Some(does) = href.or(node.interaction.invoke.as_ref().map(|_| Does::Activate)) {
            return self.link(node, does, at);
        }
        let text = self.said(node, at.size * self.metrics.em, shown_as(node, at.role), node.layout.align);
        self.add(Item::new(Some(node.id), text), self.style(node.layout, at), at).map(drop)
    }

    /// What is in `node`'s slot `name`, if anything is, its text of `size`, in ems, and `role`.
    fn slot(&mut self, node: &WidgetInstance, name: &str, size: f32, role: Role, at: At) -> Option<()> {
        node.child_in(name).map_or(Some(()), |child| self.node(child, at.look(size, role)))
    }

    /// A line across a column, or down a row, as long as there is room unless it is a
    /// separator, `node`, with a size: the node's padding and its growing are dropped, as they
    /// would make it thick.
    fn line(&mut self, node: Option<&WidgetInstance>, at: At) -> Option<()> {
        let style = Style {
            size: node.map_or(Size::auto(), |node| self.style(node.layout, at).size),
            min_size: Size::from_lengths(HAIRLINE, HAIRLINE),
            align_self: Some(AlignSelf::STRETCH),
            flex_shrink: 0.0,
            ..Style::default()
        };
        let line = What::Box(Surface { fill: Some(Role::Line), ..Surface::default() });
        self.add(Item::new(node.map(|node| node.id), line), style, at).map(drop)
    }

    /// An open ring, a line high, that turns.
    fn spinner(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let seat = self.seat(node, at)?;
        let ring = Item::new(None, What::Icon(Icon::CircleOpen, Role::Accent));
        self.add(Item { motion: Some(Motion::Turns), ..ring }, square(self.metrics.line), seat).map(drop)
    }

    /// A volume, no wider than there is room, and as high as it is to be. Its padding is dropped:
    /// its size has it, and nothing is laid out in a volume for it to be around.
    fn volume(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let mut style = Style { padding: taffy::Rect::zero(), ..self.style(node.layout, at) };
        let mut own = 0.0;
        if matches!(node.layout.width, Length::Units(_)) {
            own = style.size.width.value();
            style.size.width = Dimension::auto();
            if at.vertical {
                // A column would stretch it. In a row it has no most here, so that one that grows may.
                style.max_size.width = Dimension::length(own);
            }
        }
        if at.vertical {
            style.flex_shrink = 0.0;
        }
        self.add(Item::new(Some(node.id), What::Volume(own)), style, at).map(drop)
    }

    /// A widget not drawn as itself: its kind, faint, then its text and what is in it. Any
    /// other prop is dropped.
    fn other(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let what = What::Box(Surface::default());
        let inside = self.add(Item::new(Some(node.id), what), self.style(node.layout, at), at)?;
        let kind = CoreWidget::from_type(&node.kind);
        let mut names = ["text", "label", "title", "value", "alt"].into_iter();
        let shown = names.find_map(|name| node.text(name));
        let tag = kind.map_or(node.kind.as_str(), |kind| kind.name());
        let tag = self.text(tag, SMALL * self.metrics.em, Role::Faint);
        self.part(tag, inside)?;
        if let Some(shown) = shown {
            let shown = self.text(shown, at.size * self.metrics.em, shown_as(node, at.role));
            self.part(shown, inside)?;
        }
        self.children(node, inside)
    }

    /// Adds what is in `node`, `at` their place, a header as a heading. None once the
    /// layout is full.
    fn children(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        node.children.iter().try_for_each(|child| {
            self.node(child, if child.slot() == Some("header") { at.look(HEADING, Role::Text) } else { at })
        })
    }

    /// Adds a box set by `style`, a part of a widget that only groups others.
    fn group(&mut self, style: Style, at: At) -> Option<At> {
        self.add(Item::new(None, What::Box(Surface::default())), style, at)
    }

    /// Adds `what`, a part of a widget with no node of its own.
    fn part(&mut self, what: What, at: At) -> Option<()> {
        self.add(Item::new(None, what), self.style(LayoutSpec::default(), at), at).map(drop)
    }
}

/// Whether `node`, a scroll, scrolls across.
fn goes_across(node: &WidgetInstance) -> bool {
    node.text("axis") == Some("horizontal")
}

#[cfg(test)]
mod tests;
