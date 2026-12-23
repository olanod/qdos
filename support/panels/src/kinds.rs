//! What each kind of S4's widgets is made of: boxes on their surfaces, texts and icons,
//! in scrolls ([`What`]). A kind has a line in [`Tree::node`], and one that takes more
//! than a few lines a file of its own here, with its tests, which needs nothing of the
//! drawing. What widgets have in common in how they look is in `looks`.
//!
//! A widget not drawn as itself yet is a column of its kind's name, faint, its text, if
//! it has one, and what is in it.

use s4_protocol::{CoreWidget, LayoutSpec, Length, NodeId, WidgetInstance, spatial};
use taffy::{AlignSelf, Dimension, FlexDirection, JustifyContent, Overflow, Size, Style};

use crate::{
    Icon, Role,
    layout::{At, Item, Surface, Tree, What},
};
use looks::{HEADING, SMALL, TITLE, shown_as};
use props::Props;

mod alert;
mod app_shell;
mod avatar;
mod badge;
mod button;
mod card;
mod form_field;
mod listbox;
mod looks;
mod progress;
mod props;
mod skeleton;
mod status_bar;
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
        let at = at.zoned(node);
        let Some(kind) = CoreWidget::from_type(&node.kind) else {
            let volume = node.kind.major() == spatial::MAJOR && node.kind.as_str() == spatial::VOLUME;
            return if volume { self.volume(node, at) } else { self.other(node, at) };
        };
        match kind {
            CoreWidget::AppShell => self.app_shell(node, at),
            CoreWidget::Column => self.column(node, FlexDirection::Column, at),
            CoreWidget::Row => self.column(node, FlexDirection::Row, at),
            CoreWidget::Scroll => self.container(node, What::Scroll, self.scroll(node, at), at),
            CoreWidget::Text => self.plain(node, at),
            CoreWidget::Image => self.other(node, at),
            CoreWidget::Button => self.button(node, at),
            CoreWidget::Field => self.other(node, at),
            CoreWidget::Checkbox => self.checkbox(node, at),
            CoreWidget::Switch => self.switch(node, at),
            CoreWidget::Radio => self.other(node, at),
            CoreWidget::Slider => self.other(node, at),
            CoreWidget::Rating => self.other(node, at),
            CoreWidget::Select => self.other(node, at),
            CoreWidget::Segmented => self.other(node, at),
            CoreWidget::Menu => self.other(node, at),
            CoreWidget::Pagination => self.other(node, at),
            CoreWidget::Badge => self.badge(node, at),
            CoreWidget::Spinner => self.spinner(node, at),
            CoreWidget::Progress => self.progress(node, at),
            CoreWidget::Skeleton => self.skeleton(node, at),
            CoreWidget::Avatar => self.avatar(node, at),
            CoreWidget::Chart => self.other(node, at),
            CoreWidget::Alert => self.alert(node, at),
            CoreWidget::StatusBar => self.status_bar(node, at),
            CoreWidget::Separator => self.line(Some(node.id), at),
            CoreWidget::Dialog => self.other(node, at),
            CoreWidget::Drawer => self.other(node, at),
            CoreWidget::Toast => self.other(node, at),
            CoreWidget::Popover => self.other(node, at),
            CoreWidget::Tooltip => self.other(node, at),
            CoreWidget::FormField => self.form_field(node, at),
            CoreWidget::Accordion => self.other(node, at),
            CoreWidget::Tree => self.other(node, at),
            CoreWidget::Breadcrumb => self.other(node, at),
            CoreWidget::Steps => self.other(node, at),
            CoreWidget::Card => self.card(node, at),
            CoreWidget::Splitter => self.other(node, at),
            CoreWidget::Tabs => self.other(node, at),
            CoreWidget::Table => self.other(node, at),
            CoreWidget::Listbox => self.listbox(node, at),
            CoreWidget::Term => self.other(node, at),
            CoreWidget::WindowWorkspace => self.other(node, at),
            CoreWidget::WindowControls => self.other(node, at),
            CoreWidget::Window => self.other(node, at),
            CoreWidget::Video => self.other(node, at),
            CoreWidget::PushToTalk => self.other(node, at),
        }
    }

    /// `node`, a box or a scroll set by `style`, and what is in it.
    fn container(&mut self, node: &WidgetInstance, what: What, style: Style, at: At) -> Option<()> {
        let inside = self.add(Item::new(Some(node.id), what), style, at)?;
        self.children(node, inside)
    }

    /// A column, or a row, of what is in `node`.
    fn column(&mut self, node: &WidgetInstance, direction: FlexDirection, at: At) -> Option<()> {
        let style = Style { flex_direction: direction, ..self.style(node.layout, at) };
        self.container(node, What::Box(Surface::default()), style, at)
    }

    /// The style of `node`, a scroll, as S4's native client has it: it takes no more than
    /// its parent gives it, and if it grows with no size of its own, it grows from nothing,
    /// so as not to push its parent open. What is in it starts at its top, so that all of
    /// it can be scrolled to. Its `axis`, as all scroll down, and its `follow` are dropped.
    fn scroll(&self, node: &WidgetInstance, at: At) -> Style {
        let mut style = Style { justify_content: Some(JustifyContent::FLEX_START), ..self.style(node.layout, at) };
        style.overflow.y = Overflow::Hidden;
        if node.layout.grow.get() > 0.0 && node.layout.width == Length::Auto && node.layout.height == Length::Auto {
            style.flex_basis = Dimension::length(0.0);
        }
        style
    }

    /// A text: a heading if it is a header, and larger than the rest if it is a title.
    fn plain(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        if !node.children.is_empty() {
            return self.other(node, at);
        }
        let size = match node.slot.as_ref().map(|slot| slot.as_str()) {
            Some("header") => HEADING,
            Some("title") => TITLE,
            _ => 1.0,
        };
        self.said(node, size, Role::Text, at)
    }

    /// A text of `size`, in ems of the body's, in the colour of `role`, or faint if disabled.
    fn said(&mut self, node: &WidgetInstance, size: f32, role: Role, at: At) -> Option<()> {
        let text = self.text(node.text("text").unwrap_or_default(), size * self.metrics.em, shown_as(node, role));
        self.add(Item::new(Some(node.id), text), self.style(node.layout, at), at).map(drop)
    }

    /// What is in `node`'s slot `name`, if anything is: a text as `size` and `role` have it,
    /// and anything else as itself.
    fn slot(&mut self, node: &WidgetInstance, name: &str, size: f32, role: Role, at: At) -> Option<()> {
        let Some(part) = node.slot(name) else { return Some(()) };
        match CoreWidget::from_type(&part.kind) {
            Some(CoreWidget::Text) if part.children.is_empty() => self.said(part, size, role, at),
            _ => self.node(part, at),
        }
    }

    /// A line across a column, or down a row, as long as there is room: a separator, whose own
    /// size is dropped, or a part of a widget.
    fn line(&mut self, node: Option<NodeId>, at: At) -> Option<()> {
        let style = Style {
            min_size: Size::from_lengths(HAIRLINE, HAIRLINE),
            align_self: Some(AlignSelf::STRETCH),
            flex_shrink: 0.0,
            ..Style::default()
        };
        let line = What::Box(Surface { fill: Some(Role::Raised), ..Surface::default() });
        self.add(Item::new(node, line), style, at).map(drop)
    }

    /// An open ring, a line high, as one that turns: it stands still, as nothing moves yet.
    fn spinner(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let seat = self.seat(node, at)?;
        self.icon_of(What::Icon(Icon::CircleOpen, Role::Accent), self.metrics.line, seat)
    }

    /// A volume, which keeps its size where there is no room.
    fn volume(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let style = Style { flex_shrink: 0.0, ..self.style(node.layout, at) };
        self.add(Item::new(Some(node.id), What::Volume), style, at).map(drop)
    }

    /// A widget not drawn as itself: its kind, faint, then its text and what is in it. A
    /// password is not shown, and any other prop is dropped.
    fn other(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let what = What::Box(Surface::default());
        let inside = self.add(Item::new(Some(node.id), what), self.style(node.layout, at), at)?;
        let kind = CoreWidget::from_type(&node.kind);
        let password = kind == Some(CoreWidget::Field) && node.text("type") == Some("password");
        let mut names = ["text", "label", "title", "value", "alt"].into_iter();
        let shown = names.find_map(|name| node.text(name).filter(|_| !(password && name == "value")));
        let tag = kind.map_or(node.kind.as_str(), |kind| kind.name());
        let tag = self.text(tag, SMALL * self.metrics.em, Role::Faint);
        self.part(tag, inside)?;
        if let Some(shown) = shown {
            let shown = self.text(shown, self.metrics.em, shown_as(node, Role::Text));
            self.part(shown, inside)?;
        }
        self.children(node, inside)
    }

    /// Adds what is in `node`, `at` their place. None once the layout is full.
    fn children(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        node.children.iter().try_for_each(|child| self.node(child, at))
    }

    /// Adds `what`, a part of a widget with no node of its own.
    fn part(&mut self, what: What, at: At) -> Option<()> {
        self.add(Item::new(None, what), self.style(LayoutSpec::default(), at), at).map(drop)
    }
}

#[cfg(test)]
mod tests;
