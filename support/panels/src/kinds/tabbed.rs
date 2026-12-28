//! What a popover holds that has tabs at its edge, `qdos.tabbed`: a row of a page, a column of the tabs, and the word
//! that says so. The tabs are a strip along the popover's right edge, as high as that and darker, with the open one's
//! ground that of the page, so that it runs into it. They stand at its lower end, near the hand that holds a phone, and
//! the place of the shell's own menu may be among them. There is no × then: an Escape still has the app take it away.

use s4_protocol::{CoreWidget, LayoutSpec, WidgetInstance};
use taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentageAuto, Position, Size, Style};

use super::{Props, looks::*, popover, system::SYSTEM};
use crate::{
    Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    over::{Over, While},
    press::{Does, Press},
    view::BORDER,
};

const TABBED: &str = "qdos.tabbed";
/// How wide each tab is, in `ch`, and how high, in lines, and that at least, with little room: 48 dp on most phones.
const TAB: [f32; 2] = [5.3, 2.9];
const LEAST: f32 = CONTROL_LINES;
/// What is above the tabs and under them, in lines: the corners' round.
const ENDS: f32 = 0.45;

/// The page and the column of tabs that `node` is, the content of a popover, if it says so.
pub(super) fn of(node: &WidgetInstance) -> Option<(&WidgetInstance, &WidgetInstance)> {
    let [page, tabs, says] = node.children.as_slice() else { return None };
    let is_row = CoreWidget::from_type(&node.kind) == Some(CoreWidget::Row);
    (is_row && says.kind.as_str() == TABBED).then_some((page, tabs))
}

impl Tree {
    /// Adds what the popover `node` holds beside its `trigger`: a `page` with `tabs`.
    pub(super) fn tabbed(
        &mut self,
        node: &WidgetInstance,
        (page, tabs): (&WidgetInstance, &WidgetInstance),
        trigger: At,
    ) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let (surface, style) = self.over(0.0);
        let radius = if let What::Box(surface) = &surface { surface.radius - BORDER } else { 0.0 };
        let over = Item { over: Some(Over::Beside(While::There)), ..Item::new(Some(node.id), surface) };
        let style = Style { padding: padding(BORDER, BORDER), align_items: Some(AlignItems::STRETCH), ..style };
        let inside = self.add(over, style, trigger)?;
        let around = OVER_PADDING * line - BORDER;
        let mut style = Style { flex_grow: 1.0, padding: padding(around, around), ..Style::default() };
        style.min_size.width = Dimension::length(0.0);
        style.max_size.width = Dimension::length(popover::WIDE * ch + 2.0 * around);
        let around = self.group(style, inside)?;
        let has_system = tabs.children.iter().any(|tab| tab.kind.as_str() == SYSTEM);
        self.by_system = self.items().checked_sub(1).filter(|_| has_system).or(self.by_system);
        let room = self.system_room().filter(|_| has_system);
        match room {
            Some([wide, high]) => {
                // As wide as the page that it is there for, if that says so: nothing is in it that could.
                let mut style = self.style(page.layout, around);
                style.size.height = Dimension::length(high * line);
                style.min_size = Size { width: Dimension::length(wide * ch), height: Dimension::length(0.0) };
                self.add(Item::new(None, ROOM), style, around)?;
            }
            None => self.node(page, around.look(1.0, Role::Text))?,
        }

        let dark = |radius| What::Box(Surface { fill: Some(Role::Panel), radius, ..Surface::NONE });
        let mut style = Style {
            flex_direction: FlexDirection::Column,
            justify_content: Some(JustifyContent::FLEX_END),
            flex_shrink: 0.0,
            padding: padding(0.0, ENDS * line),
            ..self.style(LayoutSpec::default(), inside)
        };
        style.size.width = Dimension::length(TAB[0] * ch);
        let mut strip = self.add(Item::new(Some(tabs.id), dark(radius)), style, inside)?;
        // Only the corners at the popover's edge are round.
        let mut inset = taffy::Rect::zero();
        inset.right = LengthPercentageAuto::length(radius);
        self.add(Item::new(None, dark(0.0)), Style { position: Position::Absolute, inset, ..Style::default() }, strip)?;
        strip.group = Some(tabs.id);
        tabs.children.iter().try_for_each(|tab| self.tab(tab, room.is_some(), radius, strip))
    }

    /// Adds a `tab` of a strip with corners of this `radius`: the open one is that of the shell's own menu while that
    /// `shows_system`, and else the one that says so.
    fn tab(&mut self, tab: &WidgetInstance, shows_system: bool, radius: f32, at: At) -> Option<()> {
        let is_system = tab.kind.as_str() == SYSTEM;
        let is_open = if shows_system { is_system } else { tab.flag("selected") == Some(true) };
        let mut style = Style {
            align_items: Some(AlignItems::CENTER),
            justify_content: Some(JustifyContent::CENTER),
            ..Style::default()
        };
        style.size.height = Dimension::length(TAB[1] * self.metrics.line);
        style.min_size.height = Dimension::length(LEAST * self.metrics.line);
        let what = What::Box(Surface { fill: is_open.then_some(Role::Surface), ringed: radius, ..Surface::NONE });
        let role = if is_open { Role::Accent } else { Role::Muted };
        if is_system {
            return self.system_in_strip(tab, (what, style, role), at);
        }
        let press = Press::new(tab.id, Part::Whole, Does::Activate).selected(is_open);
        let tab_at = self.add(Item { press: Some(press), ..Item::new(Some(tab.id), what) }, style, at)?;
        self.children(tab, tab_at.look(HEADING, role))
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Icon as Sign, UiEvent, Viewport};
    use s4_rui::{Node, NodeBuilder, extension, view};

    use super::{
        super::system::{
            System,
            tests::{in_panel, of},
        },
        *,
    };
    use crate::{Icon, Kept, Key, Layout, Rect, view::testing::*};

    const SIGNS: [Option<Sign>; 3] = [Some(Sign::WifiOff), Some(Sign::SoundOff), Some(Sign::MicrophoneOff)];

    fn word(name: &str) -> NodeBuilder<()> {
        extension::node(name, 1).unwrap()
    }

    /// A popover under a line, whose page is so large, with two tabs, the first the open one, and the system's place.
    fn popover([wide, high]: [f64; 2]) -> Node<()> {
        with_page(view::column().text("Beans").build().width_units(wide).height_units(high))
    }

    fn with_page(page: Node<()>) -> Node<()> {
        let tab = |icon, is_open| {
            view::column().child(view::text("").icon(icon)).on_press("Tab", ()).selected(is_open).build()
        };
        let tabs = view::column().child(tab(Sign::Map, true)).child(tab(Sign::Person, false)).child(word(SYSTEM));
        let content = view::row().child(page).child(tabs).child(word(TABBED));
        let popover = view::popover(view::text("Garden")).content(content).on_dismiss(());
        view::column().child(popover.build()).into()
    }

    fn laid(page: [f64; 2], signs: [Option<Sign>; 3]) -> (Layout, Kept) {
        of(popover(page), Some(System { signs, ..System::default() }))
    }

    /// Where the popover is, its page, the strip, and each tab.
    fn rects(layout: &Layout) -> (Rect, Rect, Rect, Vec<Rect>) {
        let over = layout.items.iter().find(|item| item.over.is_some()).unwrap().rect;
        let presses = layout.items.iter().filter(|item| item.press.is_some()).map(|item| item.rect);
        (over, around(layout, "Beans").rect, filled_with(layout, Role::Panel)[0], presses.collect())
    }

    /// The tabs are at the popover's right edge, all along it, and under each other at its lower end; the open one's
    /// ground is the page's, and its sign has the accent.
    #[test]
    fn the_tabs_are_a_strip_at_the_edge() {
        let (layout, mut kept) = laid([20.0, 8.0], [SIGNS[0], None, None]);
        let (over, page, strip, tabs) = rects(&layout);
        assert_eq!(
            [strip[0][1], strip[1][0], strip[1][1]],
            [over[0][1] + BORDER, over[1][0] - BORDER, over[1][1] - BORDER]
        );
        assert!(near(page[1][0] - page[0][0], 20.0 * CH) && page[1][0] < strip[0][0] && page[1][1] < strip[1][1]);
        let [open, other, system] = tabs[..] else { panic!("{tabs:?}") };
        assert!(tabs.iter().all(|tab| [tab[0][0], tab[1][0]] == [strip[0][0], strip[1][0]]), "{tabs:?} {strip:?}");
        assert!(
            near(open[1][1] - open[0][1], TAB[1] * LINE) && open[1][1] == other[0][1] && other[1][1] == system[0][1]
        );
        assert!(system[1][1] < strip[1][1] && strip[1][1] - system[1][1] < LINE);
        assert_eq!(filled_with(&layout, Role::Surface), [over, open]);
        let marks = marks(&layout);
        let sign =
            |icon| marks.iter().find_map(|mark| matches!(mark, Mark::Icon(of, _) if *of == icon).then_some(*mark));
        assert_eq!(sign(Icon::WifiOff), Some(Mark::Icon(Icon::WifiOff, Role::Muted)));
        let roles = layout.items.iter().filter_map(|item| item.what.text().filter(|text| text.icon.is_some()));
        assert_eq!(roles.map(|text| text.role).collect::<Vec<_>>(), [Role::Accent, Role::Muted]);
        assert_in_panel(&layout.draw(&mut kept));
    }

    /// The focus's ring on a tab is round at its corners, as the popover is that it is at the edge of.
    #[test]
    fn a_tab_s_ring_is_round() {
        let (layout, mut kept) = laid([20.0, 8.0], SIGNS);
        for (target, _) in layout.draw(&mut kept).targets().to_vec() {
            kept.focus_on(Some(target));
            let quads = all(&layout.draw(&mut kept));
            // One that is square has no corners.
            assert!(quads.iter().filter(|quad| quad.color == Role::Focus.color()).count() >= RIM);
        }
    }

    /// A press on a tab tells the app, but on the system's place the shell; Tab stops at them once, and the arrows go
    /// between them. There is no ×, and an Escape has the app take the popover away, wherever the focus is.
    #[test]
    fn a_tab_is_pressed_and_an_escape_dismisses() {
        let (layout, mut kept) = laid([20.0, 8.0], SIGNS);
        let mut key = |key| layout.key(&layout.draw(&mut kept), &mut kept, key);
        let is_dismiss = |event| matches!(event, Some(UiEvent::Action { name, .. }) if name.as_str() == "s4.dismiss");
        assert!(is_dismiss(key(Key::Escape)));
        assert_eq!(key(Key::Tab), None);
        assert!(matches!(key(Key::Enter), Some(UiEvent::Invoke { .. })));
        assert_eq!([Key::Down, Key::Down].map(&mut key), [None, None]);
        assert!(is_dismiss(key(Key::Escape)));
        assert_eq!(key(Key::Enter), None);
        assert!(kept.asks_system().is_some());
        assert!(layout.items.iter().filter_map(|item| item.press.as_ref()).all(|press| press.does != Does::Dismiss));
    }

    /// Where there is little room, the page is less wide and the tabs less high, and all of them are there. However
    /// much is so of the system, its signs are in its tab, and without a menu of the shell's there is none.
    #[test]
    fn the_tabs_keep_their_place() {
        for (page, signs) in [([60.0, 4.0], SIGNS), ([20.0, 30.0], SIGNS), ([20.0, 2.0], [SIGNS[0], SIGNS[1], None])] {
            let (layout, _) = laid(page, signs);
            let (over, _, strip, tabs) = rects(&layout);
            let is_in =
                |inner: Rect, outer: Rect| (0..2).all(|n| outer[0][n] <= inner[0][n] && inner[1][n] <= outer[1][n]);
            assert!(is_in(over, [[0.0; 2], [WIDTH, HEIGHT]]) && is_in(strip, over), "{over:?} {strip:?}");
            assert!(tabs.len() == 3 && tabs.iter().all(|&tab| is_in(tab, strip)), "{page:?}: {tabs:?} {strip:?}");
            assert!(tabs.iter().all(|tab| tab[1][1] - tab[0][1] >= ROW), "{tabs:?}");
            let icons = layout.items.iter().filter(|item| matches!(item.what, What::Icon(..)));
            assert!(icons.clone().count() >= 2 && icons.clone().all(|icon| is_in(icon.rect, tabs[2])), "{signs:?}");
        }
        assert_eq!(rects(&of(popover([20.0, 8.0]), None).0).3.len(), 2);
    }

    /// While the shell's own menu is open it has a room as wide as the page was, in its place, and its tab is the open
    /// one. What is to stand in that room does, on another panel of the size.
    #[test]
    fn the_shells_menu_has_a_room_beside_the_tabs() {
        let (_, page, _, tabs) = rects(&laid([20.0, 5.0], SIGNS).0);
        let system = System { signs: SIGNS, room: Some([12.0, 8.0]), ..System::default() };
        let (layout, mut kept) = of(popover([20.0, 5.0]), Some(system));
        let view = layout.draw(&mut kept);
        let room = view.room().unwrap();
        let [from, to] = view.levels()[1].rect;
        assert!((0..2).all(|n| from[n] < room[0][n] && room[1][n] < to[n]), "it is where the popover opens");
        let wide = |at: Rect| [at[0][0], at[1][0]];
        assert!(wide(room) == wide(page) && near(room[1][1] - room[0][1], 8.0 * LINE), "{room:?}");
        let presses: Vec<_> = layout.items.iter().filter_map(|item| item.press.as_ref()).collect();
        assert!(
            presses.len() == tabs.len() && presses.iter().all(|press| press.selected == (press.does == Does::System))
        );
        let tab = view.system().unwrap();
        assert!(room[1][0] < tab[0][0] && tab[1][0] < to[0], "{tab:?}");
        assert!(!marks(&layout).iter().any(|mark| matches!(mark, Mark::Text("Beans", ..))));
        let icons = layout.items.iter().filter_map(|item| match item.what {
            What::Icon(_, role) => Some(role),
            _ => None,
        });
        assert!(icons.eq([Role::Accent; 3]));
        // It is wide enough, also where what is in the page makes that wide; but there is none where it can't be.
        let pages = [|| view::text("Beans"), || view::row().text("Beans").build().width_fraction(1.0)];
        for page in pages {
            let [room, none] = [VIEWPORT.columns, 12].map(|columns| {
                let size = Viewport { columns, pixel_width: columns * CH as u32, ..VIEWPORT };
                let (layout, mut kept) = in_panel(size, with_page(page()), Some(system));
                layout.draw(&mut kept).room()
            });
            assert!(
                room.is_some_and(|room| near(room[1][0] - room[0][0], 12.0 * CH)) && none.is_none(),
                "{room:?} {none:?}"
            );
        }
        // Without such tabs there is none.
        let (without, mut kept) = of(view::column().child(word(SYSTEM)), Some(system));
        assert_eq!(without.draw(&mut kept).room(), None);

        let mut kept = Kept::default();
        kept.stands_within(Some(room));
        let document = document(view::column().child(view::text("Peas").grow(1.0)));
        assert_eq!(rect_of(&Layout::kept(&document, VIEWPORT, &kept), "Peas"), room);
    }

    /// Elsewhere than in a popover it is a row, as where the word isn't known.
    #[test]
    fn a_word_in_the_wrong_place_says_nothing() {
        let row = |says: Option<Node<()>>| -> Node<()> {
            let row = view::row().child(view::text("Beans")).child(view::column().text("Tab"));
            says.into_iter().fold(row, NodeBuilder::child).into()
        };
        let [with, without] = [Some(word(TABBED).into()), None].map(|says| of(row(says), None).0);
        assert_eq!(marks(&with), marks(&without));
    }
}
