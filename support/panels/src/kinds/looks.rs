//! What the widgets have in common in how they look: sizes, and surfaces. What is chosen
//! looks the same in every widget, and so does what is to be pressed.

use s4_protocol::WidgetInstance;
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentage, Size, Style};

use super::Props;
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::{Does, Press},
};

/// The sizes of headings and of small text, in ems of the body's.
pub(super) const HEADING: f32 = 1.6;
pub(super) const SMALL: f32 = 0.85;

/// How high a control is, at least, in lines: a head points coarsely. What is above and
/// below its text, so that one line of text is in its middle; what is either side, in
/// `ch`; and what is between an icon and its text, in ems.
pub(crate) const CONTROL_LINES: f32 = 2.0;
const ABOVE: f32 = (CONTROL_LINES - 1.0) / 2.0;
pub(super) const BESIDE: f32 = 2.0;
pub(super) const ICON_GAP: f32 = 0.35;

/// The radii of corners, in lines: of a control, which is round at its ends if it is no
/// higher than one is, and of a row.
pub(super) const CONTROL_RADIUS: f32 = CONTROL_LINES / 2.0;
pub(super) const ROW_RADIUS: f32 = 0.4;

/// A control's surface, and that of what is chosen, whatever it is, but for their radii.
pub(super) const CONTROL: Surface = Surface { fill: Some(Role::Raised), border: Some(Role::Border), radius: 0.0 };
pub(super) const CHOSEN: Surface = Surface { border: Some(Role::Accent), ..CONTROL };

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
        let padding = LengthPercentage::length(padding * line);
        let padding = taffy::Rect { left: padding, right: padding, top: padding, bottom: padding };
        (What::Box(Surface { radius: OVER_RADIUS * line, ..OVER }), Style { padding, ..Style::default() })
    }

    /// The style of `node`, a control: its icons and its text across it, in its middle.
    pub(super) fn control(&self, node: &WidgetInstance, at: At) -> Style {
        let Metrics { ch, line, em, .. } = self.metrics;
        let [above, beside] = [ABOVE * line, BESIDE * ch].map(LengthPercentage::length);
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            padding: taffy::Rect { left: beside, right: beside, top: above, bottom: above },
            ..self.style(node.layout, at)
        };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        style.min_size.height = Dimension::length(CONTROL_LINES * line);
        style
    }

    /// Adds the × that asks the app to take `node` away.
    pub(super) fn dismiss(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let line = self.metrics.line;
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
        self.icon(What::Icon(Icon::Cross, Role::Text), close)
    }

    /// Adds an icon, or its room, an em a side.
    pub(super) fn icon(&mut self, icon: What, at: At) -> Option<()> {
        self.add(Item::new(None, icon), square(self.metrics.em), at).map(drop)
    }
}

/// The style of a box `side` pixels a side, whatever room there is.
pub(super) fn square(side: f32) -> Style {
    let side = Dimension::length(side);
    Style { size: Size { width: side, height: side }, flex_shrink: 0.0, ..Style::default() }
}

/// The role of `node`'s text: faint if it is disabled.
pub(super) fn role(node: &WidgetInstance) -> Role {
    if node.flag("disabled") == Some(true) { Role::Faint } else { Role::Text }
}
