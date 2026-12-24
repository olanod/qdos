//! What the widgets have in common in how they look: sizes, and surfaces. What is chosen
//! looks the same in every widget, and so does what is to be pressed.

use s4_protocol::{Insets, LayoutSpec, WidgetInstance};
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentage, Size, Style};

use super::Props;
use crate::{
    Icon, Part, Role, Weight,
    layout::{At, Item, Metrics, Stands, Surface, Tree, What},
    press::{Does, Press},
    view::FRAMED,
};

/// The sizes of headings, of the titles in a page, and of small text, in ems of the body's.
pub(super) const HEADING: f32 = 1.6;
pub(super) const TITLE: f32 = 1.25;
pub(super) const SMALL: f32 = 0.85;

/// How high a control is, at least, in lines: a head points coarsely. What is above and
/// below its text, so that one line of text is in its middle; what is either side, in
/// `ch`; and what is between an icon and its text, in ems.
pub(crate) const CONTROL_LINES: f32 = 2.0;
pub(super) const ABOVE: f32 = (CONTROL_LINES - 1.0) / 2.0;
pub(super) const BESIDE: f32 = 2.0;
pub(super) const ICON_GAP: f32 = 0.35;
/// How wide a bar is, or the text of a field, with nothing to say so, in `ch`.
pub(super) const WIDE: f32 = 24.0;

/// What is either side of the text of a control that is one of many in a row, in `ch`; and
/// what is between two of them, for the focus's ring around one to keep off the next.
pub(super) const NARROW_BESIDE: f32 = 0.75;
pub(super) const APART: f32 = 0.5;

/// What is above and below a line between parts, in lines.
pub(super) const BY_LINE: f32 = 0.5;

/// The radii of corners, in lines: of a control, which is round at its ends if it is no
/// higher than one is, and of a row.
pub(super) const CONTROL_RADIUS: f32 = CONTROL_LINES / 2.0;
pub(super) const ROW_RADIUS: f32 = 0.4;

/// A control's surface, that of one to press, which stands out, that of what is chosen, whatever
/// it is, and that of what asks for little notice, as one that is disabled; but for their radii.
pub(super) const CONTROL: Surface = Surface { fill: Some(Role::Raised), border: Some(Role::Border), ..Surface::NONE };
pub(super) const BUTTON: Surface = Surface { border: Some(Role::Muted), stands: Stands::Press, ..CONTROL };
pub(super) const CHOSEN: Surface = Surface { fill: Some(Role::Chosen), border: Some(Role::Accent), ..Surface::NONE };
pub(super) const QUIET: Surface = Surface { fill: Some(Role::Surface), ..Surface::NONE };
/// The surface of what only shows, as a card: quiet, and a plate.
pub(super) const PLATE: Surface = Surface { border: Some(Role::Border), stands: Stands::Plate, ..QUIET };
/// A plate's radius and what is above and below what is in it, in lines, and beside it, in `ch`.
pub(super) const PLATE_RADIUS: f32 = 0.6;
const PLATE_ABOVE: f32 = 0.75;
const PLATE_BESIDE: f32 = 1.5;

/// The surface of what opens over the rest, but for its radius; and its radius and what is
/// around what is in it, in lines, but for lists of rows and what is only read.
pub(crate) const OVER: Surface = Surface { border: Some(Role::Border), ..QUIET };
const OVER_RADIUS: f32 = 0.8;
pub(super) const OVER_PADDING: f32 = 1.0;

/// Nothing, where something may be: its room.
pub(super) const ROOM: What = What::Box(Surface::NONE);

/// Puts `node` in a frame if it says it is the chosen one of several, and gives it room for that if
/// it says whether it is, so that nothing moves as another is chosen. Its `surface` is not filled as
/// that of other things chosen: what the app puts in it may be too faint to read there.
pub(super) fn framed(node: &WidgetInstance, surface: &mut Surface, style: &mut Style) {
    let Some(chosen) = node.flag("selected") else { return };
    style.padding = style.padding.map(|side| LengthPercentage::length(side.into_raw().value().max(FRAMED)));
    if chosen {
        (surface.border, surface.framed) = (Some(Role::Accent), true);
    }
}

impl Tree {
    /// What opens over the rest, but for lists of rows, and its style, with so many lines of
    /// `padding` around what is in it.
    pub(super) fn over(&self, padding: f32) -> (What, Style) {
        let line = self.metrics.line;
        let style = Style { padding: self::padding(padding * line, padding * line), ..Style::default() };
        (What::Box(Surface { radius: OVER_RADIUS * line, ..OVER }), style)
    }

    /// The style of a control, its icons and its text across it, in its middle: `layout` is
    /// its node's, or the default one if it is a part of a widget.
    pub(super) fn control(&self, layout: LayoutSpec, at: At) -> Style {
        let Metrics { ch, line, em, .. } = self.metrics;
        let mut style = Style {
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::CENTER),
            padding: padding(BESIDE * ch, ABOVE * line),
            ..self.style(layout, at)
        };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        style.min_size.height = Dimension::length(CONTROL_LINES * line);
        style
    }

    /// Adds the × that asks the app to take `node` away.
    pub(super) fn dismiss(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let radius = CONTROL_RADIUS * self.metrics.line;
        let close = Item {
            press: Some(Press::new(node.id, Part::Whole, Does::Dismiss)),
            ..Item::new(Some(node.id), What::Box(Surface { radius, ..BUTTON }))
        };
        self.icon_control(close, Item::new(None, What::Icon(Icon::Cross, Role::Text)), at)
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
    /// no wider than its parent, and framed if it is chosen. Its corners are only as round as its
    /// padding keeps what is in it clear of them.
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
        let mut surface = Surface { radius, ..PLATE };
        framed(node, &mut surface, &mut style);
        self.add(Item::new(Some(node.id), What::Box(surface)), style, at)
    }

    /// Adds `node`, a button, on `surface`: to press, and where the keys enter its group if it is
    /// `selected`. Where what is on it goes.
    pub(super) fn pressed(
        &mut self,
        node: &WidgetInstance,
        selected: bool,
        surface: Surface,
        style: Style,
        at: At,
    ) -> Option<At> {
        let press = Press::new(node.id, Part::Whole, Does::Activate).selected(selected);
        self.add(Item { press: Some(press), ..Item::new(Some(node.id), What::Box(surface)) }, style, at)
    }

    /// Adds `item`, a box to press, as wide as a control is high, `icon` in its middle.
    pub(super) fn icon_control(&mut self, item: Item, icon: Item, at: At) -> Option<()> {
        let inside = self.add(item, centred(CONTROL_LINES * self.metrics.line), at)?;
        self.add(icon, square(self.metrics.em), inside).map(drop)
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

/// The style of such a box with what is in it in its middle.
pub(super) fn centred(side: f32) -> Style {
    Style { align_items: Some(AlignItems::CENTER), justify_content: Some(JustifyContent::CENTER), ..square(side) }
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

/// The chevron of `node`, a button, if it expands, or the room for one if it is among those
/// that do.
pub(super) fn chevron(node: &WidgetInstance, role: Role) -> Option<What> {
    match (node.flag("has-children"), node.flag("expanded")) {
        (Some(false), _) => Some(ROOM),
        (_, Some(true)) => Some(What::Icon(Icon::ChevronDown, role)),
        (_, Some(false)) => Some(What::Icon(Icon::ChevronRight, role)),
        (_, None) => None,
    }
}

/// The role of `node`'s text: `role`, or faint if it is disabled.
pub(super) fn shown_as(node: &WidgetInstance, role: Role) -> Role {
    if node.flag("disabled") == Some(true) { Role::Faint } else { role }
}

/// The size, the role and the weight that `node`, a text, has by its variant, which is of `size` and
/// `role` with none. The colour of one that is disabled, a link or on a surface of its own stays.
pub(super) fn varied(node: &WidgetInstance, size: f32, role: Role) -> (f32, Role, Weight) {
    let or = |other| if matches!(role, Role::Text | Role::Muted) { other } else { role };
    match node.text("variant") {
        Some("strong") => (size, role, Weight::Strong),
        Some("muted") => (size, or(Role::Muted), Weight::Regular),
        Some("small") => (SMALL * size, or(Role::Muted), Weight::Regular),
        Some("accent") => (size, or(Role::Accent), Weight::Regular),
        _ => (size, role, Weight::Regular),
    }
}

/// The icon and the colour of `node`'s tone, if it has one and it is not neutral.
pub(super) fn tone(node: &WidgetInstance) -> Option<(Icon, Role)> {
    tone_of(node.text("tone")?)
}

/// The icon and the colour of `tone`, if it is not neutral. To warn and to tell of danger have
/// the same colour, and each an icon of its own.
pub(super) fn tone_of(tone: &str) -> Option<(Icon, Role)> {
    match tone {
        "info" => Some((Icon::CircleInfo, Role::Muted)),
        "success" => Some((Icon::CircleCheck, Role::Accent)),
        "warn" => Some((Icon::TriangleAlert, Role::Danger)),
        "danger" => Some((Icon::CircleCross, Role::Danger)),
        _ => None,
    }
}
