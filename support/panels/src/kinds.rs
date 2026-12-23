//! What each kind of S4's widgets is made of: boxes on their surfaces, texts and
//! icons, in scrolls ([`What`]). A kind that takes more than a few lines has a file
//! of its own here, and needs nothing of the layout or the drawing.
//!
//! `s4.column`, `s4.row`, `s4.scroll`, a column clipped to its box, `s4.text`, plain,
//! a link not followable, and larger as a `header` or `title`, `s4.button` and
//! `s4.listbox` are themselves so far. Any other widget is a column of its kind, faint,
//! its text, if it has one, and what is in it.
//!
//! Dropped: a scroll's `axis` (all scroll down) and `follow`, the height of a list's
//! rows' own scroll, and any widget's props but its text, as `s4.tabs`' `labels`.

use s4_protocol::{CoreWidget, LayoutSpec, Length, Value, WidgetInstance, spatial};
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentage, Overflow, Size, Style};

use crate::{
    Icon, Role,
    layout::{At, Item, MAX_DEPTH, Metrics, Tree, What},
};

mod button;
mod listbox;

/// Headings and kind tags, at their sizes in ems of the body.
const HEADING: f32 = 1.4;
const TAG: f32 = 0.7;
/// What is pressed or chosen: its height, at least, and what is above and below its
/// text, in lines, so that one line of text is in its middle; what is either side, in
/// `ch`; and what is between an icon and its text, in ems.
const PRESSED_LINES: f32 = 1.5;
const PRESSED_ABOVE: f32 = (PRESSED_LINES - 1.0) / 2.0;
const PRESSED_BESIDE: f32 = 1.25;
const ICON_GAP: f32 = 0.35;

impl Tree {
    /// Adds `node`, `at` its place, and what is in it. None if it is past the limits.
    pub fn node(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        if at.depth > MAX_DEPTH {
            self.cut += 1;
            return None;
        }
        let Some(kind) = CoreWidget::from_type(&node.kind) else {
            let volume = node.kind.major() == spatial::MAJOR && node.kind.as_str() == spatial::VOLUME;
            return if volume { self.volume(node, at) } else { self.other(node, at) };
        };
        match kind {
            CoreWidget::Column => self.column(node, FlexDirection::Column, at),
            CoreWidget::Row => self.column(node, FlexDirection::Row, at),
            CoreWidget::Scroll => {
                let inside = self.scroll(node, at)?;
                self.children(node, inside)
            }
            CoreWidget::Text if node.children.is_empty() => self.plain(node, at),
            CoreWidget::Button => self.button(node, at),
            CoreWidget::Listbox => self.listbox(node, at),
            CoreWidget::AppShell
            | CoreWidget::Text
            | CoreWidget::Image
            | CoreWidget::Field
            | CoreWidget::Checkbox
            | CoreWidget::Switch
            | CoreWidget::Radio
            | CoreWidget::Slider
            | CoreWidget::Rating
            | CoreWidget::Select
            | CoreWidget::Segmented
            | CoreWidget::Menu
            | CoreWidget::Pagination
            | CoreWidget::Badge
            | CoreWidget::Spinner
            | CoreWidget::Progress
            | CoreWidget::Skeleton
            | CoreWidget::Avatar
            | CoreWidget::Chart
            | CoreWidget::Alert
            | CoreWidget::StatusBar
            | CoreWidget::Separator
            | CoreWidget::Dialog
            | CoreWidget::Drawer
            | CoreWidget::Toast
            | CoreWidget::Popover
            | CoreWidget::Tooltip
            | CoreWidget::FormField
            | CoreWidget::Accordion
            | CoreWidget::Tree
            | CoreWidget::Breadcrumb
            | CoreWidget::Steps
            | CoreWidget::Card
            | CoreWidget::Splitter
            | CoreWidget::Tabs
            | CoreWidget::Table
            | CoreWidget::Term
            | CoreWidget::WindowWorkspace
            | CoreWidget::WindowControls
            | CoreWidget::Window
            | CoreWidget::Video
            | CoreWidget::PushToTalk => self.other(node, at),
        }
    }

    /// A column, or a row, of what is in `node`.
    fn column(&mut self, node: &WidgetInstance, direction: FlexDirection, at: At) -> Option<()> {
        let style = Style { flex_direction: direction, ..self.style(node.layout, at) };
        let item = self.add(Item::new(Some(node.id), What::Box(None)), style, at)?;
        self.children(node, at.inside(item, direction == FlexDirection::Column))
    }

    /// A scroll with `node`'s layout, as S4's native client has it, and where what is in
    /// it goes: it takes no more than its parent gives it, and if it grows with no size
    /// of its own, it grows from nothing, so as not to push its parent open. What is in
    /// it starts at its top, so that all of it can be scrolled to.
    fn scroll(&mut self, node: &WidgetInstance, at: At) -> Option<At> {
        let mut style = Style { justify_content: Some(JustifyContent::FLEX_START), ..self.style(node.layout, at) };
        style.overflow.y = Overflow::Hidden;
        if node.layout.grow.get() > 0.0 && node.layout.width == Length::Auto && node.layout.height == Length::Auto {
            style.flex_basis = Dimension::length(0.0);
        }
        let scroll = self.add(Item::new(Some(node.id), What::Scroll), style, at)?;
        Some(At { in_scroll: true, ..at.inside(scroll, true) })
    }

    /// A text, a heading if it is a header or a title.
    fn plain(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let heading = matches!(node.slot.as_ref().map(|slot| slot.as_str()), Some("header" | "title"));
        let size = if heading { HEADING * self.metrics.em } else { self.metrics.em };
        let text = self.text(text(node, "text").unwrap_or_default(), size, role(node));
        self.add(Item::new(Some(node.id), text), self.style(node.layout, at), at).map(|_| ())
    }

    /// A volume, which keeps its size where there is no room.
    fn volume(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let style = Style { flex_shrink: 0.0, ..self.style(node.layout, at) };
        self.add(Item::new(Some(node.id), What::Volume), style, at).map(|_| ())
    }

    /// Any other widget: its kind, faint, then its text and what is in it. A password
    /// is not shown.
    fn other(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let item = self.add(Item::new(Some(node.id), What::Box(None)), self.style(node.layout, at), at)?;
        let (kind, inside) = (CoreWidget::from_type(&node.kind), at.inside(item, true));
        let password = kind == Some(CoreWidget::Field) && text(node, "type") == Some("password");
        let mut names = ["text", "label", "title", "value", "alt"].into_iter();
        let shown = names.find_map(|name| text(node, name).filter(|_| !(password && name == "value")));
        let tag = kind.map_or(node.kind.as_str(), |kind| kind.name());
        let tag = self.text(tag, TAG * self.metrics.em, Role::Faint);
        self.part(tag, inside)?;
        if let Some(shown) = shown {
            let shown = self.text(shown, self.metrics.em, role(node));
            self.part(shown, inside)?;
        }
        self.children(node, inside)
    }

    /// The style of `node`, to be pressed: icons and text across it, in its middle.
    fn pressed(&self, node: &WidgetInstance, at: At) -> Style {
        let Metrics { ch, line, em, .. } = self.metrics;
        let [above, beside] = [PRESSED_ABOVE * line, PRESSED_BESIDE * ch].map(LengthPercentage::length);
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            padding: taffy::Rect { left: beside, right: beside, top: above, bottom: above },
            ..self.style(node.layout, at)
        };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        style
    }

    /// Adds what is in `node`, `at` their place. None once past the limits.
    fn children(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        node.children.iter().try_for_each(|child| self.node(child, at))
    }

    /// Adds `what`, a part of a widget with no node of its own.
    fn part(&mut self, what: What, at: At) -> Option<()> {
        self.add(Item::new(None, what), self.style(LayoutSpec::default(), at), at).map(|_| ())
    }

    /// Adds `icon`, an em a side, or as much room for none.
    fn icon(&mut self, icon: Option<Icon>, role: Role, at: At) -> Option<()> {
        let what = icon.map_or(What::Box(None), |icon| What::Icon(icon, role));
        let side = Dimension::length(self.metrics.em);
        let style = Style { size: Size { width: side, height: side }, flex_shrink: 0.0, ..Style::default() };
        self.add(Item::new(None, what), style, at).map(|_| ())
    }
}

/// `node`'s text prop `name`, if it has one.
fn text<'a>(node: &'a WidgetInstance, name: &str) -> Option<&'a str> {
    match node.props.get(name) {
        Some(Value::Text(text)) => Some(text),
        _ => None,
    }
}

/// `node`'s prop `name`, yes or no, if it has one.
fn flag(node: &WidgetInstance, name: &str) -> Option<bool> {
    match node.props.get(name) {
        Some(Value::Bool(flag)) => Some(*flag),
        _ => None,
    }
}

/// The role of `node`'s text: muted if it is disabled.
fn role(node: &WidgetInstance) -> Role {
    if flag(node, "disabled") == Some(true) { Role::Muted } else { Role::Text }
}
