//! What the widgets have in common in how they look: sizes, and surfaces. What is chosen
//! looks the same in every widget, and so does what is to be pressed.

use s4_protocol::{Insets, WidgetInstance};
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentage, Size, Style};

use super::Props;
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::{Does, Press},
};

/// The sizes of headings, of the titles in a page, and of small text, in ems of the body's.
pub(super) const HEADING: f32 = 1.6;
pub(super) const TITLE: f32 = 1.25;
pub(super) const SMALL: f32 = 0.85;

/// How high a control is, at least, in lines: a head points coarsely. What is above and
/// below its text, so that one line of text is in its middle; what is either side, in
/// `ch`; and what is between an icon and its text, in ems.
pub(crate) const CONTROL_LINES: f32 = 2.0;
const ABOVE: f32 = (CONTROL_LINES - 1.0) / 2.0;
pub(super) const BESIDE: f32 = 2.0;
pub(super) const ICON_GAP: f32 = 0.35;
/// How wide a bar is with nothing to say so, in `ch`.
pub(super) const WIDE: f32 = 24.0;

/// The radii of corners, in lines: of a control, which is round at its ends if it is no
/// higher than one is, and of a row.
pub(super) const CONTROL_RADIUS: f32 = CONTROL_LINES / 2.0;
pub(super) const ROW_RADIUS: f32 = 0.4;

/// A control's surface, and that of what is chosen, whatever it is, but for their radii.
pub(super) const CONTROL: Surface = Surface { fill: Some(Role::Raised), border: Some(Role::Border), radius: 0.0 };
pub(super) const CHOSEN: Surface = Surface { border: Some(Role::Accent), ..CONTROL };
/// The surface of what only shows, as a card: quieter, and with a quieter border.
pub(super) const PLATE: Surface = Surface { fill: Some(Role::Surface), border: Some(Role::Raised), radius: 0.0 };
/// A plate's radius and what is above and below what is in it, in lines, and beside it, in `ch`.
const PLATE_RADIUS: f32 = 0.6;
const PLATE_ABOVE: f32 = 0.75;
const PLATE_BESIDE: f32 = 1.5;

/// The surface of what opens over the rest, but for its radius; and its radius and what is
/// around what is in it, in lines, but for lists of rows and what is only read.
pub(super) const OVER: Surface = Surface { fill: Some(Role::Surface), border: Some(Role::Border), radius: 0.0 };
const OVER_RADIUS: f32 = 0.8;
pub(super) const OVER_PADDING: f32 = 1.0;

/// Nothing, where something may be: its room.
pub(super) const ROOM: What = What::Box(Surface { fill: None, border: None, radius: 0.0 });

impl Tree {
    /// What opens over the rest, but for lists of rows, and its style, with so many lines of
    /// `padding` around what is in it.
    pub(super) fn over(&self, padding: f32) -> (What, Style) {
        let line = self.metrics.line;
        let style = Style { padding: self::padding(padding * line, padding * line), ..Style::default() };
        (What::Box(Surface { radius: OVER_RADIUS * line, ..OVER }), style)
    }

    /// The style of `node`, a control: its icons and its text across it, in its middle.
    pub(super) fn control(&self, node: &WidgetInstance, at: At) -> Style {
        let Metrics { ch, line, em, .. } = self.metrics;
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            padding: padding(BESIDE * ch, ABOVE * line),
            ..self.style(node.layout, at)
        };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        style.min_size.height = Dimension::length(CONTROL_LINES * line);
        style
    }

    /// Adds the × that asks the app to take `node` away.
    pub(super) fn dismiss(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let close = Item {
            press: Some(Press::new(node.id, Part::Whole, Does::Dismiss)),
            ..Item::new(Some(node.id), What::Box(Surface { radius: CONTROL_RADIUS * line, ..CONTROL }))
        };
        let style = Style {
            align_items: Some(AlignItems::CENTER),
            justify_content: Some(JustifyContent::CENTER),
            ..square(CONTROL_LINES * line)
        };
        let close = self.add(close, style, at)?;
        self.icon(What::Icon(Icon::Cross, Role::Text), em, close)
    }

    /// Adds a box for `node`, a line high at least, where what is put keeps its own size, at
    /// its start and in the middle of its height, however its parent stretches it, and no wider
    /// than its parent.
    pub(super) fn seat(&mut self, node: &WidgetInstance, at: At) -> Option<At> {
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            ..self.style(node.layout, at)
        };
        style.min_size.height = Dimension::length(self.metrics.line);
        style.max_size.width = Dimension::percent(1.0);
        self.add(Item::new(Some(node.id), What::Box(Surface::default())), style, at)
    }

    /// Adds the plate `node` is, set by `style`, padded as a plate if the app does not say how,
    /// and no wider than its parent. Its corners are only as round as its padding keeps what
    /// is in it clear of them.
    pub(super) fn plate(&mut self, node: &WidgetInstance, mut style: Style, at: At) -> Option<At> {
        let Metrics { ch, line, .. } = self.metrics;
        let Insets { top, right, bottom, left } = node.layout.padding;
        let mut radius = PLATE_RADIUS * line;
        if node.layout.padding == Insets::default() {
            style.padding = padding(PLATE_BESIDE * ch, PLATE_ABOVE * line);
        } else {
            let [beside, above] = [left.min(right), top.min(bottom)].map(|side| side.get() as f32);
            radius = radius.min((beside * ch).max(above * line));
        }
        style.max_size.width = Dimension::percent(1.0);
        self.add(Item::new(Some(node.id), What::Box(Surface { radius, ..PLATE })), style, at)
    }

    /// Adds an icon, or its room, `side` pixels a side.
    pub(super) fn icon(&mut self, icon: What, side: f32, at: At) -> Option<()> {
        self.add(Item::new(None, icon), square(side), at).map(drop)
    }
}

/// The style of a box `side` pixels a side, whatever room there is.
pub(super) fn square(side: f32) -> Style {
    let side = Dimension::length(side);
    Style { size: Size { width: side, height: side }, flex_shrink: 0.0, ..Style::default() }
}

/// What is either side of what is in a box, and above and below it, in pixels.
pub(super) fn padding(beside: f32, above: f32) -> taffy::Rect<LengthPercentage> {
    let [beside, above] = [beside, above].map(LengthPercentage::length);
    taffy::Rect { left: beside, right: beside, top: above, bottom: above }
}

/// What is between what is in a box, across and down, in pixels.
pub(super) fn gap(beside: f32, above: f32) -> Size<LengthPercentage> {
    Size { width: LengthPercentage::length(beside), height: LengthPercentage::length(above) }
}

/// The role of `node`'s text: `role`, or faint if it is disabled.
pub(super) fn shown_as(node: &WidgetInstance, role: Role) -> Role {
    if node.flag("disabled") == Some(true) { Role::Faint } else { role }
}

/// The icon and the colour of `node`'s tone, if it has one and it is not neutral. To warn and
/// to tell of danger have the same colour, and each an icon of its own.
pub(super) fn tone(node: &WidgetInstance) -> Option<(Icon, Role)> {
    match node.text("tone")? {
        "info" => Some((Icon::CircleInfo, Role::Muted)),
        "success" => Some((Icon::CircleCheck, Role::Accent)),
        "warn" => Some((Icon::TriangleAlert, Role::Danger)),
        "danger" => Some((Icon::CircleCross, Role::Danger)),
        _ => None,
    }
}
