//! The place that an app gives the shell's own menu in its main menu, `qdos.system`: a tile to press, as a card is,
//! with the signs of what is so of the system ([`System`]), of which the app isn't told, over its name. And the dot on
//! the button that opens the app's main menu, as something there needs notice.

use s4_protocol::{Icon, UiEvent, WidgetInstance};
use taffy::{
    AlignContent, AlignItems, Dimension, FlexDirection, FlexWrap, LengthPercentage, LengthPercentageAuto, Position,
    Size, Style,
};

use super::{icons, looks::*};
use crate::{
    Part, Role, View,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::{Does, Press},
};

/// The kind of the place.
pub(super) const SYSTEM: &str = "qdos.system";
/// The command that opens the app's main menu, by its id.
const MAIN_MENU: &str = "qdos.menu";
/// What the place is called there.
const NAME: &str = "System";
/// What is above and below what is in the place, in lines, which is its corners' radius too, and either side, in `ch`.
const PADDING: [f32; 2] = [0.4, 0.5];
/// How wide the dot is, and how far from the button's upper and right edge, in lines.
const DOT: f32 = 0.5;
const INSET: f32 = 0.1;

/// What the place of the shell's own menu shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct System {
    pub signs: [Option<Icon>; 3],
    /// Whether something of it needs notice.
    pub needs_notice: bool,
    /// The room it has while it is open, beside the tabs that its place is among, instead of the app's page: how
    /// wide at least, in `ch`, and how high, in lines.
    pub room: Option<[f32; 2]>,
}

/// Whether `event` is a press of the button that opens the app's main menu.
pub fn opens_main_menu(event: &UiEvent) -> bool {
    matches!(event, UiEvent::Invoke { command, .. } if command.as_str() == MAIN_MENU)
}

impl Tree {
    /// The place, unless the shell has no menu of its own.
    pub(super) fn place_of_system(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Some(signs) = self.signs() else { return Some(()) };
        let Metrics { ch, line, em, .. } = self.metrics;
        let [above, beside] = PADDING;
        let style = Style {
            flex_direction: FlexDirection::Column,
            align_items: Some(AlignItems::CENTER),
            padding: padding(beside * ch, above * line),
            ..self.style(node.layout, at)
        };
        let place = Item {
            press: Some(Press::new(node.id, Part::Whole, Does::System)),
            ..Item::new(Some(node.id), What::Box(Surface { radius: above * line, ..PLATE }))
        };
        let inside = self.add(place, style, at)?;
        // One alone is as large as an icon that heads a card, in as high a line. More have room beside each other.
        let side = if signs.len() > 1 { TITLE } else { HEADING } * em;
        let mut style = Style { align_items: Some(AlignItems::CENTER), ..Style::default() };
        style.gap.width = LengthPercentage::length(ICON_GAP * em);
        style.min_size.height = Dimension::length(HEADING * line);
        let row = self.group(style, inside)?;
        signs.into_iter().try_for_each(|sign| self.icon(What::Icon(sign, Role::Text), side, row))?;
        let name = self.text(NAME, SMALL * em, Role::Muted);
        self.part(name, inside)
    }

    /// The place among the tabs of a popover (`tabbed`), a box in `style` whose signs have a `role`: they are alone
    /// there. While its menu is open a press on it is one beside that, which closes it.
    pub(super) fn system_in_strip(&mut self, node: &WidgetInstance, tab: (What, Style, Role), at: At) -> Option<()> {
        let Some(signs) = self.signs() else { return Some(()) };
        let em = self.metrics.em;
        let (what, mut style, role) = tab;
        style.gap = gap(ICON_GAP * em, ICON_GAP * em);
        (style.flex_wrap, style.align_content) = (FlexWrap::Wrap, Some(AlignContent::CENTER));
        let press = Press::new(node.id, Part::Whole, Does::System);
        let press = Some(press).filter(|_| self.system_room().is_none());
        let inside = self.add(Item { press, ..Item::new(Some(node.id), what) }, style, at)?;
        // Two are beside each other, and a third under them.
        let side = if signs.len() > 1 { TITLE } else { HEADING };
        signs.into_iter().try_for_each(|sign| self.icon(What::Icon(sign, role), side * em, inside))
    }

    /// How wide and how high a room the shell's own menu is to have, if it is open.
    pub(super) fn system_room(&self) -> Option<[f32; 2]> {
        self.system?.room
    }

    /// The signs of what is so, if the shell has a menu of its own.
    fn signs(&self) -> Option<Vec<crate::Icon>> {
        Some(self.system?.signs.into_iter().flatten().filter_map(|sign| icons::named(sign.name())).collect())
    }

    /// Adds the dot to `node`, whose first item is `item`, if it is the button of the main menu and something needs
    /// notice.
    pub(super) fn notice(&mut self, node: &WidgetInstance, item: usize, at: At) -> Option<()> {
        let opens = node.interaction.invoke.as_ref().is_some_and(|command| command.as_str() == MAIN_MENU);
        if !self.system.is_some_and(|system| system.needs_notice) || !opens || item >= self.items() {
            return Some(());
        }
        let [side, inset] = [DOT, INSET].map(|lines| lines * self.metrics.line);
        let dot = What::Box(Surface { fill: Some(Role::Danger), radius: side / 2.0, ..Surface::default() });
        let [auto, inset] = [LengthPercentageAuto::auto(), LengthPercentageAuto::length(inset)];
        let style = Style {
            position: Position::Absolute,
            inset: taffy::Rect { left: auto, right: inset, top: inset, bottom: auto },
            size: Size { width: Dimension::length(side), height: Dimension::length(side) },
            ..Style::default()
        };
        self.add(Item::new(None, dot), style, at.on(item)).map(drop)
    }
}

impl View {
    /// Takes it that what `does` this shows.
    pub(crate) fn has(&mut self, does: &Does) {
        self.main_menu |= matches!(does, Does::Run { command, .. } if command.as_str() == MAIN_MENU);
        self.system |= *does == Does::System;
    }

    /// Whether the button that opens the app's main menu shows, though something may be over it.
    pub fn has_main_menu(&self) -> bool {
        self.main_menu
    }

    /// Whether the place for the shell's own menu does.
    pub fn has_system(&self) -> bool {
        self.system
    }
}

#[cfg(test)]
pub(super) mod tests {
    use s4_protocol::{Document, Route, Viewport};
    use s4_rui::{Command, Node, extension, view};

    use super::*;
    use crate::{Kept, Key, Layout, Rect, view::testing::*};

    const SIGNS: [Option<Icon>; 3] = [Some(Icon::WifiOff), None, Some(Icon::MicrophoneOff)];

    fn place() -> Node<()> {
        extension::node(SYSTEM, 1).unwrap().into()
    }

    fn button(disabled: bool) -> Node<()> {
        let menu = Command::new(MAIN_MENU, "Menu", ()).unwrap();
        let button: Node<()> = view::button("Garden", ()).disabled(disabled).into();
        button.command(menu).unwrap().invoke(MAIN_MENU).unwrap()
    }

    /// `root` laid out as the system is so.
    pub(crate) fn of(root: impl Into<Node<()>>, system: Option<System>) -> (Layout, Kept) {
        in_panel(VIEWPORT, root, system)
    }

    /// The same in a panel of this size.
    pub(crate) fn in_panel(size: Viewport, root: impl Into<Node<()>>, system: Option<System>) -> (Layout, Kept) {
        let mut kept = Kept::default();
        system.into_iter().for_each(|system| kept.shows_system(system));
        // Without S4's look at it, which takes the place only from an app that it is offered.
        let (route, root) = (Route::root(), Box::new(s4_rui::View::new(root).into_protocol()));
        let document = Document { document: 1, route, revision: 1, input_ack: 0, root, focus: None };
        (Layout::kept(&document, size, &kept), kept)
    }

    /// The place shows the signs and its name, and a press of it says so to the shell and sends nothing. It is not
    /// there if the shell has no menu.
    #[test]
    fn the_place_is_the_shells() {
        let page = || view::column().child(place());
        let (layout, mut kept) = of(page(), Some(System { signs: SIGNS, ..System::default() }));
        let view = layout.draw(&mut kept);
        let [(target, Some(_))] = view.targets()[..] else { panic!("{:?}", view.targets()) };
        let shows = [Icon::WifiOff, Icon::SoundOff, Icon::MicrophoneOff].map(|sign| icons::named(sign.name()).unwrap());
        assert_eq!(shows.map(|sign| icons(&view, sign).len()), [1, 0, 1]);
        assert_eq!(texts(&layout), [NAME]);
        assert!(view.has_system());
        assert_eq!(kept.asks_system(), None);
        for by_key in [true, false] {
            kept.focus_on(Some(target));
            assert_eq!(kept.report(), None, "the app isn't told that they are on it");
            let sent = match by_key {
                true => layout.key(&view, &mut kept, Key::Enter),
                false => layout.select(&view, &mut kept, Some(target)),
            };
            assert_eq!((sent, kept.asks_system(), kept.asks_system()), (None, Some(target), None));
        }
        let (layout, mut kept) = of(page(), None);
        let view = layout.draw(&mut kept);
        assert!(view.targets().is_empty() && !view.has_system());
        assert!(shows.iter().all(|&sign| icons(&view, sign).is_empty()) && texts(&layout).is_empty());
    }

    /// The place is as large as the app says, or else as what is in it, which keeps its height whatever is so. In as
    /// narrow a tile as three have beside each other on a phone, all three signs are in it. It is laid out again as
    /// something else is so.
    #[test]
    fn the_place_has_the_size_that_the_app_gives_it() {
        let system = System { signs: SIGNS, ..System::default() };
        let laid = |place: Node<()>, signs| {
            let (layout, _) = of(view::column().child(view::row().child(place)), Some(System { signs, ..system }));
            let tile = layout.items.iter().position(|item| item.press.is_some()).unwrap();
            layout.items[tile..].iter().map(|item| item.rect).collect::<Vec<_>>()
        };
        let size = |[from, to]: Rect| [to[0] - from[0], to[1] - from[1]];
        let all = [Icon::WifiOff, Icon::SoundOff, Icon::MicrophoneOff].map(Some);
        let given = laid(place().width_units(8.0).height_units(3.0), all);
        let [from, to] = given[0];
        assert_eq!(size(given[0]), [8.0 * CH, 3.0 * LINE]);
        let is_in = |[start, end]: &Rect| (0..2).all(|n| from[n] <= start[n] && end[n] <= to[n]);
        assert!(given.len() == 6 && given.iter().all(is_in), "{given:?}");
        let own = [all, SIGNS, [Some(Icon::Wifi), None, None]].map(|signs| size(laid(place(), signs)[0])[1]);
        assert!(own[0] > ROW && own.iter().all(|high| *high == own[0]), "{own:?}");
        let (layout, mut kept) = of(place(), Some(system));
        assert!(!layout.is_stale(&kept));
        kept.shows_system(System { needs_notice: true, ..system });
        assert!(layout.is_stale(&kept));
    }

    /// The button of the main menu has a dot at its corner while something needs notice, and no other has one. It is as
    /// large as without, and pressed there too.
    #[test]
    fn the_main_menus_button_has_the_dot() {
        let page = || view::column().child(view::row().child(button(false)).button("Beds", ()));
        let shown = |needs_notice| {
            let (layout, mut kept) = of(page(), Some(System { signs: SIGNS, needs_notice, room: None }));
            let view = layout.draw(&mut kept);
            (view.targets().to_vec(), filled(&layout), view)
        };
        let ((targets, plain, _), (same, dotted, view)) = (shown(false), shown(true));
        assert_eq!((&targets, dotted.len()), (&same, plain.len() + 1));
        let (menu, Some([from, to])) = targets[0] else { panic!("it doesn't show") };
        let dot = *dotted.iter().find(|rect| !plain.contains(rect)).unwrap();
        assert!(dot[0][0] > (from[0] + to[0]) / 2.0 && dot[0][1] > from[1] && dot[1][0] < to[0], "{dot:?}");
        assert!(dot[1][1] < (from[1] + to[1]) / 2.0, "{dot:?}");
        assert_eq!(view.target([0, 1].map(|n| (dot[0][n] + dot[1][n]) / 2.0)), Some(menu));
    }

    /// The button is there while it can be pressed, also under a dialog, and not as it is scrolled away.
    #[test]
    fn the_main_menus_button_is_there_or_not() {
        let has = |root: Node<()>| {
            let (layout, mut kept) = of(root, None);
            layout.draw(&mut kept).has_main_menu()
        };
        let page = |disabled| view::column().text("Beans").child(button(disabled));
        let dialog = view::dialog().header(view::text("Sure?")).body(view::text("It can't be undone."));
        assert!(has(page(false).into()) && has(page(false).child(dialog.build()).into()));
        assert!(!has(page(true).into()) && !has(view::column().button("Garden", ()).into()));
        let scroll = |lines| view::scroll().child(lines).height_units(10.0).into();
        assert!(has(scroll(more_lines(view::column().child(button(false)), 40))));
        assert!(!has(scroll(more_lines(view::column(), 40).child(button(false)))));
    }
}
