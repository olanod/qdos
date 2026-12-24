//! `s4.splitter`: its two sides, each with its share of the room, and a line between. On that is a
//! grip, which takes the line in hand ([`hand`](crate::hand)); once it is set, the layout is made again with
//! what the user gave ([`Layout::is_stale`](crate::Layout::is_stale)). A side is as narrow as its share,
//! whatever is in it. But it is at least as high as what is in it, unless that scrolls, so that nothing is
//! lost where the height goes by what is there.

use s4_protocol::{NodeId, WidgetInstance};
use taffy::{AlignItems, Dimension, FlexDirection, Size, Style};

use super::{HAIRLINE, Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::{Does, Press, Step},
};

/// The action that gives the first side's share.
pub(crate) const RATIO: &str = "ratio";
/// How much a step of the line gives a side, of all there is: as a key does in S4's own client.
const STEP: f64 = 0.05;
/// What the shares of both sides sum to as they grow by them. Once one is as small as it may be, the other
/// takes all the rest only if its own is 1 at least.
const WHOLE: f32 = 100.0;
/// The value that a line is drawn by while it is in hand: no share is one.
pub(crate) const IN_HAND: f64 = f64::INFINITY;
/// How large each of the two icons on a grip is, in lines.
const GRIP_ICON: f32 = 0.7;

impl Tree {
    pub(super) fn splitter(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, .. } = self.metrics;
        let down = node.text("axis") == Some("col");
        let (along, across, icons) = if down {
            (FlexDirection::Column, FlexDirection::Row, [Icon::ChevronUp, Icon::ChevronDown])
        } else {
            (FlexDirection::Row, FlexDirection::Column, [Icon::ChevronLeft, Icon::ChevronRight])
        };
        let style =
            Style { flex_direction: along, gap: gap(APART * ch, BY_LINE * line), ..self.style(node.layout, at) };
        let inside = self.add(Item::new(Some(node.id), ROOM), at.fill(style), at)?;
        let min = node.number("min").unwrap_or_default().clamp(0.0, 0.5);
        let said = node.number(RATIO).unwrap_or(0.5);
        let now = self.given.get(&node.id).copied().unwrap_or(said);
        self.shares.push((node.id, said, now));
        let ratio = now.clamp(min, 1.0 - min);
        let step = Step { by: RATIO, min, max: 1.0 - min, every: STEP, fine: None, whole: false };
        node.children.iter().zip([ratio, 1.0 - ratio]).enumerate().try_for_each(|(index, (side, share))| {
            if index > 0 {
                // Its value is here and not at the root, for the sides not to go by it.
                let between = Item { value: Some((RATIO, Some(said))), ..Item::new(Some(node.id), ROOM) };
                let style = Style {
                    flex_direction: across,
                    align_items: Some(AlignItems::CENTER),
                    gap: gap(APART * ch, APART * ch),
                    flex_shrink: 0.0,
                    ..Style::default()
                };
                let between = self.add(between, style, inside)?;
                self.half(between)?;
                self.grip(node.id, step, icons, along, between)?;
                self.half(between)?;
            }
            let mut style = Style {
                flex_direction: FlexDirection::Column,
                flex_grow: WHOLE * share as f32,
                flex_basis: Dimension::length(0.0),
                ..Style::default()
            };
            style.min_size.width = Dimension::length(0.0);
            let side_at = self.add(Item::new(None, What::Clip), style, inside)?;
            self.node(side, side_at)
        })
    }

    /// Adds what takes the line of the splitter `node`, which goes by such a `step`: a round button with
    /// `icons` for the ways that the line goes, one after the other `along` these.
    fn grip(&mut self, node: NodeId, step: Step, icons: [Icon; 2], along: FlexDirection, at: At) -> Option<()> {
        let line = self.metrics.line;
        let press = Some(Press::new(node, Part::Whole, Does::Hold(step)));
        let button = Surface { radius: CONTROL_RADIUS * line, ..BUTTON };
        let grip = lit(What::Box(button), What::Box(Surface { fill: Some(Role::Accent), border: None, ..button }));
        let style = Style { flex_direction: along, ..centred(CONTROL_LINES * line) };
        let grip = self.add(Item { press, ..grip }, style, at)?;
        icons.into_iter().try_for_each(|icon| {
            let [text, on] = [Role::Text, Role::OnAccent].map(|role| What::Icon(icon, role));
            self.add(lit(text, on), square(GRIP_ICON * line), grip).map(drop)
        })
    }

    /// Adds the line from the grip on it to its end, where there is room for any.
    fn half(&mut self, at: At) -> Option<()> {
        let style = Style { flex_grow: 1.0, min_size: Size::from_lengths(HAIRLINE, HAIRLINE), ..Style::default() };
        let [line, on] =
            [Role::Line, Role::Accent].map(|role| What::Box(Surface { fill: Some(role), ..Surface::default() }));
        self.add(lit(line, on), style, at).map(drop)
    }
}

/// What is `off`, and `on` while the line that it is a part of is in hand.
fn lit(off: What, on: What) -> Item {
    Item::turned(off, on, IN_HAND..=IN_HAND)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use s4_protocol::{Document, Value};
    use s4_rui::view;

    use crate::{Kept, Key, Layout, Role, layout::What, view::testing::*};

    /// How wide and how high the scroll at `nth` is.
    fn scroll(layout: &Layout, nth: usize) -> [f32; 2] {
        let mut scrolls = layout.items.iter().filter(|item| item.what == What::Scroll);
        let [[left, top], [right, bottom]] = scrolls.nth(nth).unwrap().rect;
        [right - left, bottom - top]
    }

    /// Two scrolls, side by side or one above the other, the first with a share of `ratio`.
    fn scrolls(ratio: f64, down: bool) -> Document {
        let logs = || more_lines(view::scroll(), 60).build();
        let splitter = view::splitter(logs(), logs(), ratio, 0.1, |_| ());
        document(if down { splitter.vertical().build() } else { splitter.build() })
    }

    /// The sides have their shares of the room, across or down, and what is between them is
    /// the same.
    #[test]
    fn the_sides_have_their_shares() {
        let splitter = || view::splitter(view::text("Sun"), view::text("Moon"), 0.25, 0.1, |_| ());
        for (splitter, axis) in [(splitter(), 0), (splitter().vertical(), 1)] {
            let layout = laid_out(&document(splitter.build()));
            assert_in_panel(&drawn(&layout, None));
            let [sun, moon] = ["Sun", "Moon"].map(|name| around(&layout, name).rect);
            let [first, second] = [sun, moon].map(|side| side[1][axis] - side[0][axis]);
            assert!((first * 3.0 - second).abs() < 4.0, "{sun:?} {moon:?}");
            assert!(near(sun[0][1 - axis], moon[0][1 - axis]) && sun[1][axis] < moon[0][axis]);
        }
    }

    /// The line is where the user set it before the app answers, the same as once it has, and
    /// back where the app has it if that does not take it. The layout is made again only then.
    #[test]
    fn the_line_follows() {
        for (down, axis) in [(false, 0), (true, 1)] {
            let was = scrolls(0.5, down);
            let layout = laid_out(&was);
            let mut kept = Kept::default();
            let grip = Some(whole(was.root.id));
            kept.focus_on(grip);
            typed(&layout, &mut kept, &[Key::Enter, Key::Right]);
            assert!(!layout.is_stale(&kept));
            assert!(sends(&layout, &mut kept, Key::Enter, 1).is_some() && layout.is_stale(&kept));
            let moved = Layout::kept(&was, VIEWPORT, &kept);
            assert!(!moved.is_stale(&kept) && kept.focus() == grip);
            let answered = laid_out(&scrolls(0.55, down));
            assert_eq!([0, 1].map(|nth| scroll(&moved, nth)), [0, 1].map(|nth| scroll(&answered, nth)));
            assert!(scroll(&moved, 0)[axis] > scroll(&layout, 0)[axis] + 10.0);

            kept.settle(&stored(&was, 1, 1));
            assert!(moved.is_stale(&kept) && !layout.is_stale(&kept));
        }
    }

    /// Whether the layout is to be made again is asked as each frame is drawn: of very many splitters
    /// too it is known many times over before one layout is made.
    #[test]
    fn a_line_that_moved_is_found_at_once() {
        let beds = (0..1000).fold(view::scroll(), |beds, _| {
            beds.child(view::splitter(view::text("Sun"), view::text("Moon"), 0.5, 0.1, |_| ()).build())
        });
        let (page, kept) = (document(beds), Kept::default());
        let begun = Instant::now();
        let layout = laid_out(&page);
        let laid_out = begun.elapsed();
        assert_eq!(layout.shares.len(), 1000);
        let begun = Instant::now();
        assert!((0..20).all(|_| !layout.is_stale(&kept)));
        assert!(begun.elapsed() < laid_out, "{:?} {laid_out:?}", begun.elapsed());
    }

    /// What is in the sides goes by its own value, and not by the line's.
    #[test]
    fn the_sides_do_not_go_by_the_ratio() {
        let checked = |ratio| {
            let [on, off] = [true, false].map(|on| view::checkbox("Water", on, |_| ()));
            drawn(&laid_out(&document(view::splitter(on, off, ratio, 0.4, |_| ()).build())), None)
        };
        let [less, more] = [0.4, 0.6].map(|ratio| discs(&checked(ratio), Role::Accent));
        assert!(less == more && less > 0, "{less} {more}");
    }

    /// A side is as wide as its share though what is in it is wider, which is cut there, and
    /// one that scrolls is as high as its share.
    #[test]
    fn the_shares_hold_against_what_is_in_them() {
        let wide = view::button("Water", ()).build().width_units(60.0);
        let layout = laid_out(&document(view::splitter(wide, view::text("Moon"), 0.25, 0.1, |_| ()).build()));
        let view = drawn(&layout, None);
        let (moon, shown) = (around(&layout, "Moon").rect, view.targets()[0].1.unwrap());
        assert!(shown[1][0] < WIDTH / 4.0 && shown[1][0] < moon[0][0] && view.cut(), "{shown:?} {moon:?}");

        let layout = laid_out(&scrolls(0.25, true));
        let view = drawn(&layout, None);
        assert_in_panel(&view);
        let [first, second] = [0, 1].map(|nth| scroll(&layout, nth)[1]);
        assert!((first * 3.0 - second).abs() < 4.0 && !view.cut(), "{first} {second}");
    }

    /// Where a side is as high as what is in it, and so higher than its share, the other has all the rest.
    #[test]
    fn a_side_has_what_the_other_leaves() {
        let room = |ratio| {
            let [beans, leek] = ["Beans", "Leek"].map(|name| view::button(name, ()).build());
            let splitter = view::splitter(beans, leek, ratio, 0.1, |_| ()).vertical().build().height_units(20.0);
            let layout = laid_out(&document(view::column().child(splitter)));
            let line = layout.items.iter().find(|item| item.value.is_some()).unwrap();
            layout.sides(line).unwrap().1
        };
        for ratio in [0.1, 0.2, 0.8, 0.9] {
            assert!((room(ratio) - room(0.5)).abs() < 0.1, "{ratio}: {} {}", room(ratio), room(0.5));
        }
    }

    /// A ratio or a least share that makes no sense is still drawn.
    #[test]
    fn a_senseless_ratio_is_drawn() {
        for (prop, value) in ["ratio", "min"].into_iter().flat_map(|prop| [(prop, f64::MIN), (prop, f64::MAX)]) {
            let mut document = document(view::splitter(view::text("a"), view::text("b"), 0.5, 0.1, |_| ()).build());
            document.root.props.insert(prop.into(), Value::float(value).unwrap());
            let layout = laid_out(&document);
            assert!(!layout.is_stale(&Kept::default()));
            assert_in_panel(&drawn(&layout, None));
        }
    }
}
