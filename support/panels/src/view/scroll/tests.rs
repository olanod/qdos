use std::ops::Range;

use s4_protocol::{Document, UiEvent, VirtualizationSpec};
use s4_rui::{ButtonVariant, ListItem, MenuItem, Node, ScrollAxis, ScrollFollow, view};

use super::{super::testing::*, *};
use crate::{Key, layout::PILL_QUADS};

/// A list of `total` rows, `rows` of them here, with the one at `selected` selected.
fn listed(rows: Range<u64>, total: u64, selected: Option<u64>) -> Document {
    let items = rows.clone().map(|row| ListItem::new(format!("row {row}"))).collect();
    let mut list = s4_rui::View::new(view::list(items, |_| ()).build()).into_protocol();
    list.props.extend(selected.map(|selected| ("selected".into(), selected.into())));
    list.children[0].virtualization =
        Some(VirtualizationSpec { start: rows.start, total, exact: true, estimated_item_extent: 1.0, epoch: 0 });
    committed(list)
}

/// The pills that show, and whether each goes further.
fn pills(view: &View) -> Vec<(Way, bool)> {
    let goes = |icon: Icon| level(view).ink.iter().any(|quad| quad.uv == icon.uv() && quad.color == Role::Text.color());
    let ways = [(Way::Up, Icon::ChevronUp), (Way::Down, Icon::ChevronDown)];
    let shown = |way| view.targets().iter().any(|(at, shown)| at.part == Part::Scroll(way) && shown.is_some());
    ways.into_iter().filter(|&(way, _)| shown(way)).map(|(way, icon)| (way, goes(icon))).collect()
}

/// The bars that show where rows are not here: left of the pills.
fn bars(view: &View) -> usize {
    let bar = |quad: &&Quad| {
        quad.color == Role::Line.color() && quad.rect[0][0] < WIDTH / 3.0 && quad.rect[1][0] - quad.rect[0][0] > LINE
    };
    level(view).solid.iter().filter(bar).count()
}

/// A pill shows at each edge there is more past, and pressing it scrolls by what shows
/// between the two, less a line. The one at the end stays, dimmed, and does nothing, while
/// the user looks at it.
#[test]
fn a_pill_scrolls_by_a_page() {
    let (layout, mut kept, view) = shown(lines(30));
    assert_eq!(pills(&view), [(Way::Down, true)]);
    let (target, Some([[left, top], [right, bottom]])) = view.targets()[0] else { panic!("{:?}", view.targets()) };
    assert_eq!(view.target([(left + right) / 2.0, (top + bottom) / 2.0]), Some(target));
    assert!(near(right - left, WIDTH) && near(bottom, HEIGHT) && near(bottom - top, STRIP * LINE));
    kept.look_at(Some(target));
    kept.focus_on(Some(target));
    let press = |kept: &mut Kept| {
        let view = layout.draw(kept);
        assert_eq!(layout.key(&view, kept, Key::Enter), None);
        let changed = kept.changed();
        let view = layout.draw(kept);
        assert_in_panel(&view);
        (pills(&view), scrolled(&layout, kept, target.node), changed)
    };
    let page = 12.0 - 2.0 * STRIP - 1.0;
    let (both, at, changed) = press(&mut kept);
    assert!(both == [(Way::Up, true), (Way::Down, true)] && near(at, page) && changed, "{both:?} {at}");
    press(&mut kept);
    let end = (vec![(Way::Up, true), (Way::Down, false)], 18.0);
    let (pills_at_end, at, changed) = press(&mut kept);
    assert!((pills_at_end, at.round()) == end && changed);
    let (pills_at_end, at, changed) = press(&mut kept);
    assert!((pills_at_end, at.round()) == end && !changed, "one press too many");
    let shorter = laid_out(&document(lines(3)));
    assert_eq!(shorter.items[0].node, Some(target.node));
    let mut looks = Kept::default();
    looks.look_at(Some(target));
    assert_eq!(pills(&shorter.draw(&mut looks)), [(Way::Down, false)], "not from under the gaze");
    looks.look_at(None);
    assert!(looks.changed());
    assert_eq!(pills(&shorter.draw(&mut looks)), []);
    kept.look_at(None);
    assert!(kept.changed());
    assert_eq!(pills(&layout.draw(&mut kept)), [(Way::Up, true)]);
    kept.focus_on(Some(Target { part: Part::Scroll(Way::Up), ..target }));
    assert!(near(press(&mut kept).1, 18.0 - page));
}

/// A page ends where the first row to show then shows whole, clear of the pill above it, whichever way and however
/// high the rows are, but at either end of the scroll, and in a row that has most of a page to itself.
#[test]
fn a_page_ends_at_a_row() {
    for (high, gap) in [(2f32, 0.0), (2.0, 0.7), (3.0, 0.5), (3.6, 0.0)] {
        let button = |n| view::button(format!("button {n}"), ()).build().height_units(high.into());
        let rows = (0..40).fold(view::scroll().gap(gap), |rows, n| rows.child(button(n)));
        let (layout, mut kept, _) = shown(rows);
        let node = layout.items[0].node.unwrap();
        for (key, way) in [(Key::PageDown, Way::Down), (Key::PageUp, Way::Up)] {
            for page in 0.. {
                let view = typed(&layout, &mut kept, &[key]);
                if !kept.more(node, way) {
                    assert!(page > 5, "{page}");
                    break;
                }
                let (_, [[_, top], [_, bottom]]) =
                    targets(&view).into_iter().find(|(at, _)| at.part == Part::Whole).unwrap();
                assert!(near(bottom - top, high * LINE) && near(top, STRIP * LINE), "{high} {gap}: {top} {bottom}");
            }
        }
    }
    let tall = |n| view::button(format!("button {n}"), ()).build().height_units(30.0);
    let (layout, mut kept, _) = shown((0..2).fold(view::scroll(), |rows, n| rows.child(tall(n))));
    typed(&layout, &mut kept, &[Key::PageDown]);
    assert_eq!(kept.scrolls[&layout.items[0].node.unwrap()].past, layout.page(&layout.items[0]));
}

/// What is in a scroll is not seen under a pill up or down, nor pressed there: all of its strip is the pill. It fades
/// into the ground of the scroll before that, or if there is none, it ends there, and the strip is of no colour.
#[test]
fn nothing_shows_under_a_pill() {
    let rows = || (0..30).fold(view::scroll(), |rows, n| rows.button(format!("button {n}"), ()));
    let card = || view::card().body(rows().build().height_units(9.0)).build();
    for (page, clear, ground) in [
        (rows().build(), false, Some(Role::Panel)),
        (rows().build(), true, None),
        (view::column().child(card()).into(), true, Some(Role::Surface)),
    ] {
        let layout = laid_out(&document(page));
        let layout = if clear { layout.clear() } else { layout };
        let mut kept = Kept::default();
        let view = typed(&layout, &mut kept, &[Key::PageDown]);
        let (strips, rows): (Vec<_>, Vec<_>) =
            targets(&view).into_iter().partition(|(at, _)| matches!(at.part, Part::Scroll(_)));
        assert!(strips.len() == 2 && rows.len() > 1, "{strips:?} {rows:?}");
        for (target, strip) in strips {
            assert!(rows.iter().all(|&(_, row)| !overlap(row, strip)), "{rows:?} {strip:?}");
            let [[left, top], [right, bottom]] = strip;
            for at in [[left + 1.0, top + 1.0], [right - 1.0, bottom - 1.0]] {
                assert_eq!(view.target(at), Some(target));
            }
            let (ink, solid) = (&level(&view).ink, &level(&view).solid);
            let fills =
                |quad: &&Quad| overlap(quad.rect, strip) && near(quad.rect[1][0] - quad.rect[0][0], right - left);
            let bands: Vec<_> = ink.iter().filter(fills).map(|quad| (quad.color, quad.uv[0][0] < 0.0)).collect();
            match ground.map(Role::color) {
                Some(color) => assert_eq!(bands, [(color, true), (color, false)]),
                None => assert!(bands.is_empty() && !solid[1..].iter().any(|quad| overlap(quad.rect, strip))),
            }
        }
    }
}

/// Between its two pills a low scroll has room for half of it: in one of four lines for a row of two.
#[test]
fn a_low_scroll_has_room_between_its_pills() {
    for (height, strip) in [(12.0, 2.0), (8.0, 2.0), (6.0, 1.5), (4.0, 1.0), (2.0, 0.5)] {
        let (layout, mut kept, _) = shown(view::column().child(lines(30).height_units(height)));
        let shown = targets(&typed(&layout, &mut kept, &[Key::PageDown]));
        let high = |(_, [[_, top], [_, bottom]]): &(Target, Rect)| near(bottom - top, strip * LINE);
        assert!(shown.len() == 2 && shown.iter().all(high), "{height}: {shown:?}");
    }
}

/// A scroll that shows all there is has no pills, and a low one has pills no higher than a
/// quarter of it each.
#[test]
fn pills_fit_their_scroll() {
    assert_eq!(pills(&shown(lines(12)).2), []);
    let (_, _, view) = shown(view::column().child(lines(12).height_units(2.0)));
    let (_, Some([[_, top], [_, bottom]])) = view.targets()[0] else { panic!("{:?}", view.targets()) };
    assert!(near(top, 1.5 * LINE) && near(bottom, 2.0 * LINE), "{top} {bottom}");
}

/// A scroll goes on only for what shows or is pressed, and then to the end of the padding below
/// that; its pill goes once only empty space is left.
#[test]
fn a_scroll_goes_on_only_for_what_shows() {
    let padded = |rows| view::scroll().child(more_lines(view::column(), rows).padding(1.0));
    assert_eq!(pills(&shown(padded(11)).2), []);
    let (mut layout, _, view) = shown(lines(11).child(view::row().build().height_units(2.0)));
    assert_eq!(pills(&view), []);
    let ring = Surface { border: Some(Role::Border), ..Surface::default() };
    layout.items.last_mut().unwrap().what = What::Box(ring);
    assert_eq!(pills(&layout.draw(&mut Kept::default())), [(Way::Down, true)], "empty, but with a border");
    // Its label is not past the edge, but what can be pressed is.
    let ghost = view::button("Undo", ()).variant(ButtonVariant::Ghost);
    assert_eq!(pills(&shown(lines(10).padding(0.25).child(ghost)).2), [(Way::Down, true)]);
    for (rows, turned, at) in [(12, 1.0, 1.0), (12, 9.0, 2.0), (30, 90.0, 20.0)] {
        let (layout, mut kept, view) = shown(padded(rows));
        assert_eq!(pills(&view), [(Way::Down, true)]);
        view.scroll(&mut kept, [WIDTH / 2.0, LINE], (turned * LINE).into());
        assert_eq!(pills(&layout.draw(&mut kept)), [(Way::Up, true)]);
        assert!(near(scrolled(&layout, &kept, layout.items[0].node.unwrap()), at), "{rows} {turned}");
    }
}

/// A scroll that follows its end shows it in each longer document, however many come; but not once the
/// user scrolled away, be it by a hair and with a longer document before it was drawn so, nor once the
/// focus took it away, until it is back there. One that was gone follows anew.
#[test]
fn a_scroll_follows_its_end() {
    let log =
        |count| laid_out(&document(more_lines(view::scroll().button("First", ()), count).follow(ScrollFollow::End)));
    // The button is two lines high, and twelve show.
    let end = |count: u32| count.saturating_sub(10) as f32;
    let (mut kept, node) = (Kept::default(), log(0).items[0].node.unwrap());
    let at = |kept: &mut Kept, count| {
        let layout = log(count);
        layout.draw(kept);
        scrolled(&layout, kept, node)
    };
    for count in 1..40 {
        assert!(near(at(&mut kept, count), end(count)), "{count}");
    }
    kept.scroll_by(node, Way::Up, 0.5);
    for count in 40..50 {
        assert!(near(at(&mut kept, count), end(39) - 0.5 / LINE) && kept.more(node, Way::Down), "{count}");
    }
    typed(&log(50), &mut kept, &[Key::End]);
    assert!(near(at(&mut kept, 60), end(60)));
    kept.focus_on(log(60).items.iter().find_map(Item::target));
    assert_eq!([60, 70].map(|count| at(&mut kept, count)), [0.0; 2]);
    laid_out(&document(view::column().text("Nothing yet"))).draw(&mut kept);
    assert!(near(at(&mut kept, 70), end(70)));
}

/// Twelve buttons in a row, each wide enough for five to show, in a scroll across.
fn strip() -> s4_rui::NodeBuilder<()> {
    let button = |n: u32| view::button(format!("Bed {n}"), ()).build().width_units(20.0);
    let beds = (0..12).fold(view::row().gap(2.0), |row, n| row.child(button(n)));
    view::scroll().axis(ScrollAxis::Horizontal).child(beds)
}

/// The pills of the scroll `node` that show in `view`, to the left and to the right.
fn sides(view: &View, node: NodeId) -> [Option<Rect>; 2] {
    let shown = |way| view.targets().iter().find(|(at, _)| *at == Target { node, part: Part::Scroll(way) })?.1;
    [Way::Up, Way::Down].map(shown)
}

/// A scroll across is as wide as there is room, wherever it is, and as high as what is in it, which
/// keeps its width. Its pills are at its sides, in the middle, for a page each; what moves the focus shows
/// it clear of them. ← and → go along it from elsewhere; PageDown and the wheel do not.
#[test]
fn a_scroll_across_goes_to_its_sides() {
    let card = view::card().body(strip().build()).build();
    let beside = view::row().text("Beds").child(view::column().child(strip().build()));
    for page in [view::column().child(strip().build()), view::column().child(card), view::column().child(beside)] {
        let layout = laid_out(&document(page));
        let scroll = layout.items.iter().find(|item| item.what == What::Scroll).unwrap();
        let (node, [[left, top], [right, bottom]]) = (scroll.node.unwrap(), scroll.rect);
        assert!(right <= WIDTH && near(bottom - top, ROW), "{:?}", scroll.rect);
        let beds = ["Bed 0", "Bed 11"].map(|bed| around(&layout, bed).rect);
        assert!(
            near(beds[0][1][0] - beds[0][0][0], 20.0 * CH) && near(beds[1][1][0] - left, (12 * 22 - 2) as f32 * CH)
        );

        let mut kept = Kept::default();
        let view = layout.draw(&mut kept);
        let [None, Some(pill)] = sides(&view, node) else { panic!() };
        assert!(pill[1][0] <= right && pill[0][0] > right - 3.0 * LINE && near(pill[0][1] + pill[1][1], top + bottom));
        view.scroll(&mut kept, [left + 1.0, top + 1.0], 50.0);
        typed(&layout, &mut kept, &[Key::PageDown, Key::End]);
        assert_eq!(scrolled(&layout, &kept, node), 0.0);
        let along = |kept: &Kept| kept.scrolls[&node].past;
        assert_eq!(along(&kept), 0.0);

        layout.select(&view, &mut kept, Some(Target { node, part: Part::Scroll(Way::Down) }));
        let view = layout.draw(&mut kept);
        assert_eq!(along(&kept), layout.page(scroll));
        assert!(sides(&view, node).iter().all(Option::is_some) && !view.cut());
        kept.focus_on(None);
        typed(&layout, &mut kept, &[Key::Left]);
        assert!(along(&kept) < layout.page(scroll));

        for bed in ["Bed 11", "Bed 6", "Bed 0"] {
            let target = around(&layout, bed).target().unwrap();
            kept.focus_on(Some(target));
            let view = layout.draw(&mut kept);
            let [[from, _], [to, _]] = view.targets().iter().find(|(at, _)| *at == target).unwrap().1.unwrap();
            let clear = sides(&view, node);
            assert!(near(to - from, 20.0 * CH), "{bed}");
            assert!(clear[0].is_none_or(|pill| pill[1][0] <= from) && clear[1].is_none_or(|pill| to <= pill[0][0]));
        }
        assert_eq!(along(&kept), 0.0);
    }
}

/// So many cards in a row, each with a button and a little narrower than the scroll across that they are in,
/// under a title.
fn cards(count: u32) -> Node<()> {
    let card = |n: u32| {
        let body = view::column().child(view::text(format!("Bed {n}"))).child(view::button(format!("Sow {n}"), ()));
        view::card().body(body.build()).build().width_units(32.0)
    };
    let row = (0..count).fold(view::row().gap(1.0), |row, n| row.child(card(n)));
    view::column().text("Beds").child(view::scroll().axis(ScrollAxis::Horizontal).child(row)).into()
}

/// The scroll in `cards`, and the cards.
fn paged(layout: &Layout) -> (&Item, Vec<Rect>) {
    let at = layout.items.iter().position(|item| item.what == What::Scroll).unwrap();
    (&layout.items[at], layout.pages(at).into_iter().map(|(_, rect)| rect).collect())
}

/// A card that peeks at a scroll's side is dimmed, and one target from its top to its bottom, whose select
/// has it show whole, with the one before it peeking at the other side. What moves the focus into it does too.
#[test]
fn a_page_that_peeks_is_one_target() {
    let (layout, mut kept, _) = shown(cards(2));
    let (scroll, pages) = paged(&layout);
    let (node, [[left, _], [right, _]]) = (scroll.node.unwrap(), scroll.rect);
    let sow = |n: u32| around(&layout, &format!("Sow {n}")).target().unwrap();
    let ways = [Way::Up, Way::Down].map(|way| Target { node, part: Part::Scroll(way) });
    // Its border at least.
    let dims = |view: &View| all(view).iter().any(|quad| quad.color == Role::Border.dimmed());
    let check = |view: &View, at: usize, kept: &Kept| {
        let past = kept.scrolls[&node].past as f32;
        let [[from, top], [to, bottom]] = pages[at];
        assert!(from - past >= left - 0.1 && to - past <= right + 0.1, "{at}: {past}");
        for (way, x, there) in [(ways[0], left + 2.0, at > 0), (ways[1], right - 2.0, at < 1)] {
            for y in [top + 2.0, (top + bottom) / 2.0, bottom - 2.0] {
                assert_eq!(view.target([x, y]) == Some(way), there, "{at}: {x} {y}");
            }
            assert_eq!(view.is_page(way), there);
        }
        assert!((0..2).all(|n| view.shows(sow(n)) == (n as usize == at)) && dims(view));
    };
    check(&layout.draw(&mut kept), 0, &kept);
    for (way, at) in [(1, 1), (0, 0)] {
        let view = layout.draw(&mut kept);
        assert_eq!(layout.select(&view, &mut kept, Some(ways[way])), None);
        check(&layout.draw(&mut kept), at, &kept);
    }
    for at in [1, 0] {
        kept.focus_on(Some(sow(at)));
        check(&layout.draw(&mut kept), at as usize, &kept);
    }
    let one = shown(cards(1)).2;
    assert!(!dims(&one) && !ways.iter().any(|&way| one.is_page(way)));
}

/// Cards of which several show whole at once are no pages: what shows of the one that is cut can be pressed, and
/// the pills go on by all that shows.
#[test]
fn small_cards_are_no_pages() {
    let tile = |n: u32| view::card().body(view::button(format!("Bed {n}"), ()).build()).build().width_units(10.0);
    let row = (0..10).fold(view::row().gap(1.0), |row, n| row.child(tile(n)));
    let (layout, mut kept, view) = shown(view::scroll().axis(ScrollAxis::Horizontal).child(row));
    let scroll = layout.items.iter().find(|item| item.what == What::Scroll).unwrap();
    let node = scroll.node.unwrap();
    assert!([0, 2, 3].map(|n| view.shows(around(&layout, &format!("Bed {n}")).target().unwrap())) == [true; 3]);
    assert!(!all(&view).iter().any(|quad| quad.color == Role::Border.dimmed()));
    layout.select(&view, &mut kept, Some(Target { node, part: Part::Scroll(Way::Down) }));
    layout.draw(&mut kept);
    assert_eq!(kept.scrolls[&node].past, layout.page(scroll));
}

/// Each scroll across says whether it has more to either side, for a swipe that has nothing to do there to be
/// another's.
#[test]
fn a_scroll_across_says_where_it_has_more() {
    let (layout, mut kept, mut view) = shown(cards(2));
    let across = |view: &View| level(view).across().map(|(_, more)| more).collect::<Vec<_>>();
    assert_eq!(across(&view), [[false, true]]);
    let [x, y] = paged(&layout).1[0][0].map(|side| side + 2.0);
    layout.swipe(&view, &mut kept, [x, y], Way::Down);
    view = layout.draw(&mut kept);
    assert_eq!(across(&view), [[true, false]]);
    assert_eq!(across(&shown(cards(1)).2), [[false; 2]]);
    assert_eq!(across(&shown(lines(30)).2), [[false; 2]; 0]);
}

/// While none shows whole, as after the panel's size changed, each is used as it shows, and the pill still
/// goes on.
#[test]
fn no_page_peeks_while_none_is_whole() {
    let (layout, mut kept, _) = shown(cards(2));
    let node = paged(&layout).0.node.unwrap();
    let down = Target { node, part: Part::Scroll(Way::Down) };
    kept.scrolls.get_mut(&node).unwrap().past = 250.0;
    let view = layout.draw(&mut kept);
    assert!(view.shows(around(&layout, "Sow 1").target().unwrap()) && !view.is_page(down));
    layout.select(&view, &mut kept, Some(down));
    assert!(layout.draw(&mut kept).is_page(Target { node, part: Part::Scroll(Way::Up) }));
}

/// Of three each shows whole in turn, by a pill, by an arrow, and as the focus goes into it. The one after the second is out of sight then, so its target is only the
/// pill there.
#[test]
fn each_of_three_pages_shows_whole() {
    let (layout, mut kept, mut view) = shown(cards(3));
    let node = paged(&layout).0.node.unwrap();
    let ways = [Way::Up, Way::Down].map(|way| Target { node, part: Part::Scroll(way) });
    for (way, at, peek) in [(1, 1, [true, false]), (1, 2, [true, false]), (0, 1, [false, true]), (0, 0, [false, true])]
    {
        layout.select(&view, &mut kept, Some(ways[way]));
        view = layout.draw(&mut kept);
        let shows = |n: u32| view.shows(around(&layout, &format!("Sow {n}")).target().unwrap());
        assert_eq!([0, 1, 2].map(shows), [0, 1, 2].map(|n| n == at), "{at}");
        assert_eq!(ways.map(|way| view.is_page(way)), peek, "{at}");
        let past = kept.scrolls[&node].past;
        // From what is beside it, and from the other side of it.
        kept.focus_on(Some(around(&layout, &format!("Sow {}", 2 * (way ^ 1))).target().unwrap()));
        layout.draw(&mut kept);
        kept.focus_on(Some(around(&layout, &format!("Sow {at}")).target().unwrap()));
        view = layout.draw(&mut kept);
        assert_eq!(kept.scrolls[&node].past, past, "{at}");
        kept.focus_on(None);
    }
    for at in [1, 2] {
        view = typed(&layout, &mut kept, &[Key::Right]);
        assert!(view.shows(around(&layout, &format!("Sow {at}")).target().unwrap()), "{at}");
    }
}

/// A swipe over the scroll goes on by a page, and does nothing at the end or beside it.
#[test]
fn a_swipe_goes_on_by_a_page() {
    let (layout, mut kept, mut view) = shown(cards(2));
    let (scroll, pages) = paged(&layout);
    let (node, [x, y]) = (scroll.node.unwrap(), pages[0][0].map(|side| side + 2.0));
    let end = f64::from(pages[1][1][0] - scroll.rect[1][0]);
    for (at, way, past) in [
        ([x, 2.0], Way::Down, 0.0),
        ([x, y], Way::Up, 0.0),
        ([x, y], Way::Down, end),
        ([x, y], Way::Down, end),
        ([x, y], Way::Up, 0.0),
    ] {
        layout.swipe(&view, &mut kept, at, way);
        view = layout.draw(&mut kept);
        assert!((kept.scrolls[&node].past - past).abs() < 0.1, "{at:?} {way:?}");
    }
    assert_eq!(kept.focus(), None);
}

/// One across is drawn on its way from where it was seen to where it goes, if that is asked for, also as it
/// goes back before it was there.
#[test]
fn one_across_glides() {
    let (layout, mut kept, _) = shown(cards(2));
    let (scroll, pages) = paged(&layout);
    let (node, [x, y]) = (scroll.node.unwrap(), pages[0][0].map(|side| side + 2.0));
    let end = pages[1][1][0] - scroll.rect[1][0];
    let first = Target { node, part: Part::Scroll(Way::Up) };
    // How far it is seen to be, by where the first card ends, as that is left.
    let seen = |kept: &mut Kept| {
        let view = layout.draw(kept);
        let page = level(&view).hits.iter().find(|(_, target)| *target == Some(first)).unwrap().0;
        pages[0][1][0] - page[1][0]
    };
    let swipe = |kept: &mut Kept, way| layout.swipe(&layout.draw(kept), kept, [x, y], way);
    swipe(&mut kept, Way::Down);
    assert!(near(seen(&mut kept), end) && !kept.is_on_way() && kept.sets_out().is_none(), "it jumps");
    swipe(&mut kept, Way::Up);
    layout.draw(&mut kept);

    kept.glides(0.0);
    swipe(&mut kept, Way::Down);
    assert!(near(seen(&mut kept), 0.0) && kept.is_on_way());
    assert!(kept.sets_out() == Some(GOES) && kept.sets_out().is_none());
    kept.glides(0.25);
    assert!(kept.changed() && near(seen(&mut kept), 0.75 * end));
    // Back, and on again at once, from where it is.
    swipe(&mut kept, Way::Up);
    layout.draw(&mut kept);
    swipe(&mut kept, Way::Down);
    assert!(near(seen(&mut kept), 0.75 * end) && kept.sets_out().is_some());
    kept.glides(0.5);
    assert!(near(seen(&mut kept), 0.875 * end));
    kept.glides(0.0);
    assert!(near(seen(&mut kept), end) && !kept.is_on_way());
    kept.glides(0.0);
    assert!(!kept.changed());
}

/// How far a list that fills the panel is seen to be scrolled, in rows: by the one in its middle.
fn seen(view: &View) -> f32 {
    let at = view.target([WIDTH / 3.0, HEIGHT / 2.0]).unwrap();
    let bottom = targets(view).into_iter().find(|(target, _)| *target == at).unwrap().1[1][1];
    row_of(at) + 1.0 - bottom / ROW
}

fn row_of(target: Target) -> f32 {
    let Part::Item(row) = target.part else { panic!("{target:?}") };
    row as f32
}

/// A list, its node, and what is kept of it as it has shown and is to glide.
fn glides(document: &Document) -> (Layout, NodeId, Kept) {
    let (layout, mut kept) = (laid_out(document), Kept::default());
    layout.draw(&mut kept);
    kept.glides(0.0);
    let list = list_of(&layout);
    (layout, list, kept)
}

/// A page is drawn on its way down, and the next goes on from where that goes, but is seen to from where it is; what is
/// pressed meanwhile is what is seen there.
#[test]
fn one_down_glides() {
    let (layout, list, mut kept) = glides(&listed(0..60, 60, None));
    let down = Target { node: list, part: Part::Scroll(Way::Down) };
    let page = |kept: &mut Kept| {
        layout.select(&layout.draw(kept), kept, Some(down));
        let (view, scroll) = (layout.draw(kept), &kept.scrolls[&list]);
        let to = scroll.item as f32 + scroll.past as f32 / ROW;
        assert_eq!(kept.sets_out(), Some(GLIDES));
        (seen(&view), to)
    };
    let (at, first) = page(&mut kept);
    assert!(near(at, 0.0) && first >= 3.0, "{at} {first}");
    kept.glides(0.5);
    let view = layout.draw(&mut kept);
    assert!(kept.is_on_way() && near(seen(&view), first / 2.0), "{}", seen(&view));
    let (at, second) = page(&mut kept);
    assert!(near(at, first / 2.0) && second >= first + 3.0, "{at} {second}");
    kept.glides(0.5);
    let view = layout.draw(&mut kept);
    assert!(near(seen(&view), (at + second) / 2.0) && kept.sets_out().is_none(), "{}", seen(&view));
    kept.glides(0.0);
    assert!(near(seen(&layout.draw(&mut kept)), second) && !kept.is_on_way());
    kept.glides(0.0);
    assert!(!kept.changed());
    // What is pressed on the way back is what is seen there.
    layout.select(&layout.draw(&mut kept), &mut kept, Some(Target { part: Part::Scroll(Way::Up), ..down }));
    layout.draw(&mut kept);
    kept.glides(0.9);
    let view = layout.draw(&mut kept);
    let on = view.target([WIDTH / 3.0, HEIGHT - 1.5 * ROW]).unwrap();
    assert!(near(row_of(on), (seen(&view) + HEIGHT / ROW - 1.5).floor()), "{on:?}");
    layout.select(&view, &mut kept, Some(on));
    assert_eq!(kept.focus(), Some(on));
}

/// One with room for all that is in it stays, though another beside it glides, and is not on its way.
#[test]
fn one_that_shows_all_stays() {
    let [few, many] = ["few", "many"].map(|name| more_lines(view::scroll(), 3).text(name));
    let across = view::scroll().axis(ScrollAxis::Horizontal).text("across");
    let (few, many) = (few.height_units(8.0), more_lines(many, 30).height_units(6.0));
    let (layout, mut kept, _) = shown(view::column().child(few).child(across).child(many));
    let scrolls: Vec<_> = layout.items.iter().filter(|item| item.what == What::Scroll).collect();
    let [_, _, many] = scrolls[..] else { panic!("{scrolls:?}") };
    kept.glides(0.0);
    layout.draw(&mut kept);
    assert!(!kept.is_on_way() && !kept.changed());
    let down = Target { node: many.node.unwrap(), part: Part::Scroll(Way::Down) };
    layout.select(&layout.draw(&mut kept), &mut kept, Some(down));
    layout.draw(&mut kept);
    assert!(kept.is_on_way());
    let away = |scroll: &&Item| kept.scrolls[&scroll.node.unwrap()].away != 0.0;
    assert_eq!(scrolls.iter().map(away).collect::<Vec<_>>(), [false, false, true]);
}

/// The focus is in sight while an arrow is held, half of it at least, and each goes on from the last. What the first
/// goes on to comes into sight with the steps of that, as does what one pressed at rest does.
#[test]
fn a_held_arrow_keeps_the_focus_in_sight() {
    let (layout, list, mut kept) = glides(&listed(0..60, 60, None));
    kept.focus_on(Some(row(list, 0)));
    for (key, rows) in [(Key::Down, (1..60).collect::<Vec<_>>()), (Key::Up, (0..59).rev().collect())] {
        for at in rows {
            let view = layout.draw(&mut kept);
            layout.key(&view, &mut kept, key);
            assert_eq!(kept.focus(), Some(row(list, at)));
            let was_on_way = kept.is_on_way();
            for left in [1.0, 0.6, 0.3] {
                if left < 1.0 && kept.is_on_way() {
                    kept.glides(left);
                }
                let view = layout.draw(&mut kept);
                let shows = targets(&view).into_iter().find(|(target, _)| *target == row(list, at));
                let high = shows.map_or(0.0, |(_, [[_, top], [_, bottom]])| bottom - top);
                assert!(!was_on_way || high >= 0.49 * ROW, "{key:?} {at} {left}: {high}");
            }
        }
        kept.glides(0.0);
        layout.draw(&mut kept);
    }
}

/// One that goes far is at once a page from there; the wheel's goes at once, and so does what comes to where the
/// user is.
#[test]
fn no_more_than_a_page_glides() {
    let (layout, list, mut kept) = glides(&listed(0..60, 60, None));
    kept.focus_on(Some(row(list, 0)));
    let view = typed(&layout, &mut kept, &[Key::End]);
    let page = HEIGHT / ROW;
    assert!(near(seen(&view), 60.0 - 2.0 * page) && kept.sets_out() == Some(GLIDES), "{}", seen(&view));
    kept.glides(0.5);
    // More came before it: what is seen stays so, and goes on.
    let layout = laid_out(&listed(10..70, 70, None));
    let view = layout.draw(&mut kept);
    assert!(near(seen(&view), 60.0 - 1.5 * page), "{}", seen(&view));
    kept.glides(0.0);
    let view = layout.draw(&mut kept);
    view.scroll(&mut kept, [WIDTH / 2.0, HEIGHT / 2.0], f64::from(-2.0 * ROW));
    let view = layout.draw(&mut kept);
    assert!(near(seen(&view), 58.0 - page) && !kept.is_on_way(), "{}", seen(&view));
}

/// One in a scroll down goes to its sides wherever that is, and what opens in it is at what opened it,
/// from whichever side that came into view, but no nearer to the panel's edge than anything opens.
#[test]
fn a_scroll_across_in_one_down() {
    let menu = view::menu("More", vec![MenuItem::item("Water"), MenuItem::item("Weed")], |_| ());
    let bed = |n: u32| view::button(format!("Bed {n}"), ()).build().width_units(20.0);
    let beds = (0..4).fold(view::row(), |row, n| row.child(bed(n))).child(menu);
    let beds = (4..8).fold(beds, |row, n| row.child(bed(n)));
    let strip = view::scroll().axis(ScrollAxis::Horizontal).child(beds).build();
    let layout = laid_out(&document(more_lines(more_lines(view::scroll(), 20).child(strip), 40)));
    let [first, last, more, water] =
        ["Bed 0", "Bed 7", "More", "Water"].map(|text| around(&layout, text).target().unwrap());
    let scrolls: Vec<_> = layout.items.iter().filter(|item| item.what == What::Scroll).take(2).collect();
    for from in [first, last] {
        let mut kept = Kept::default();
        kept.focus_on(Some(from));
        layout.draw(&mut kept);
        kept.focus_on(Some(more));
        let view = typed(&layout, &mut kept, &[Key::Enter]);
        assert!(scrolls.iter().all(|scroll| sides(&view, scroll.node.unwrap()).iter().all(Option::is_some)));
        let shown = |of: Target| view.targets().iter().find(|(at, _)| *at == of).unwrap().1.unwrap();
        let ([[left, _], [right, _]], [[water, _], [end, _]]) = (shown(more), shown(water));
        assert!(0.0 < left && right < WIDTH && !view.cut());
        if from == first {
            assert!(water < left && right < end && end < WIDTH, "{left}..{right}, {water}..{end}");
        } else {
            assert!((left..left + LINE).contains(&water), "{left}..{right}, {water}..{end}");
        }
    }
}

/// The pill of a scroll across under the strip of the one around it is not there for ← and →.
#[test]
fn a_pill_under_a_strip_takes_no_key() {
    for (above, goes) in [(8, true), (10, false)] {
        let (layout, mut kept, _) = shown(more_lines(more_lines(view::scroll(), above).child(strip()), 40));
        let across = layout.items.iter().filter(|item| item.what == What::Scroll).nth(1).unwrap().node.unwrap();
        typed(&layout, &mut kept, &[Key::Right]);
        assert_eq!(kept.scrolls[&across].past > 0.0, goes, "{above}");
    }
}

/// One across may follow its end, and have scrolls down in it, each with its own pills and keys.
#[test]
fn a_scroll_across_around_ones_down() {
    let down = |_| more_lines(view::scroll(), 40).build().width_units(50.0);
    let lists = (0..3).map(down).fold(view::row().gap(2.0), |row, list| row.child(list));
    let page = view::scroll().axis(ScrollAxis::Horizontal).follow(ScrollFollow::End).child(lists);
    let layout = laid_out(&document(view::column().child(page)));
    let scrolls: Vec<_> = layout.items.iter().filter(|item| item.what == What::Scroll).collect();
    let [across, .., last] = scrolls.iter().map(|scroll| scroll.node.unwrap()).collect::<Vec<_>>()[..] else {
        panic!()
    };
    let mut kept = Kept::default();
    let view = layout.draw(&mut kept);
    assert_in_panel(&view);
    assert!(matches!(sides(&view, across), [Some(_), None]) && matches!(sides(&view, last), [None, Some(_)]));
    assert!(!view.cut());
    kept.focus_on(Some(Target { node: last, part: Part::Scroll(Way::Down) }));
    let past = |kept: &Kept| [kept.scrolls[&across].past, scrolled(&layout, kept, last).into()];
    let [end, _] = past(&kept);
    typed(&layout, &mut kept, &[Key::PageDown]);
    assert!(past(&kept)[0] == end && past(&kept)[1] > 0.0);
    let down = past(&kept)[1];
    typed(&layout, &mut kept, &[Key::Left]);
    assert!(past(&kept)[0] < end && past(&kept)[1] == down);
}

/// A page with too much in it is cut at its end, and what is around a scroll across stays as high as that.
#[test]
fn nothing_lies_over_a_scroll_across() {
    let card = view::card().body(strip().build()).build();
    let page = more_lines(view::column().child(card).child(view::button("After", ())), 40);
    let layout = laid_out(&document(page));
    let [bed, after] = ["Bed 0", "After"].map(|text| around(&layout, text).rect);
    assert!(near(bed[1][1] - bed[0][1], ROW) && bed[1][1] < after[0][1], "{bed:?} {after:?}");
}

/// The app is told once the scroll of a collection follows its end no more, though all that shows is
/// here, and once it does again; and not that it does at first, as it said so.
#[test]
fn the_app_is_told_whether_a_scroll_follows() {
    let log = |total: u64| {
        let mut root = s4_rui::View::new(lines(60).follow(ScrollFollow::End)).into_protocol();
        root.virtualization =
            Some(VirtualizationSpec { start: total - 60, total, exact: true, estimated_item_extent: 1.0, epoch: 0 });
        laid_out(&committed(root))
    };
    let (layout, mut kept) = (log(1000), Kept::default());
    layout.draw(&mut kept);
    assert_eq!(kept.report(), None);
    for (key, layout, follows, shows) in
        [(Key::PageUp, log(1000), false, 981..=992), (Key::End, log(1009), true, 997..=1008)]
    {
        typed(&layout, &mut kept, &[key]);
        let told = kept.report().unwrap();
        let UiEvent::Scrolled { follow, first, last, .. } = told else { panic!("{told:?}") };
        assert_eq!((follow, first..=last), (follows, shows));
        kept.sent(&told, 1, &layout);
        assert_eq!(kept.report(), None);
    }
}

/// Once there is less in a scroll, it goes back up as far as shows the end of that, or all of it.
#[test]
fn a_scroll_with_less_in_it_goes_back_up() {
    let (long, mut kept, _) = shown(lines(40));
    let node = long.items[0].node.unwrap();
    for (count, at) in [(20, 8.0), (8, 0.0)] {
        typed(&long, &mut kept, &[Key::End]);
        let shorter = laid_out(&document(lines(count)));
        let view = shorter.draw(&mut kept);
        assert!(near(scrolled(&shorter, &kept, node), at) && view.targets().len() == usize::from(at > 0.0), "{count}");
    }
}

/// Of a list with a slice of its rows here, bars show where the others will be, and the list
/// stays at its rows as they come. The app is told what shows once the end of the slice is
/// near, once, and again once other rows show.
#[test]
fn a_list_goes_on_past_its_slice() {
    let document = listed(0..30, 1000, None);
    let (layout, mut kept) = (laid_out(&document), Kept::default());
    let view = layout.draw(&mut kept);
    assert_eq!((rows(&view), kept.report()), ((0..=4).collect(), None), "more are here than show");
    let view = typed(&layout, &mut kept, &[Key::PageDown; 9]);
    let Some(told) = kept.report() else { panic!("{:?}", kept.scrolls) };
    let UiEvent::Scrolled { item, offset, first, last, epoch, .. } = told else { panic!("{told:?}") };
    let shown = rows(&view);
    assert!(shown.first() == Some(&(first + 1)) && shown.last() == Some(&29) && last > 29, "{told:?} {shown:?}");
    assert!((item, epoch) == (first, 0) && (0.0..2.0).contains(&offset), "{told:?}");
    assert_eq!(bars(&view) as u64, last - 29, "{told:?}");
    for input_ack in [0, 1] {
        kept.sent(&told, 1, &layout);
        assert_eq!(kept.report(), None, "told");
        kept.received(&stored(&document, 2, input_ack));
        assert_eq!(kept.report().is_some(), input_ack == 0, "the list changed before the app had it");
    }
    // The slice around them comes: the same rows show, where they were.
    let next = laid_out(&listed(10..60, 1000, None));
    let view = next.draw(&mut kept);
    assert_eq!((rows(&view), bars(&view), kept.report()), ((first + 1..last).collect(), 0, None));
    // Back before it, there are bars above; and at the end of all, below nothing.
    let view = typed(&next, &mut kept, &[Key::PageUp; 6]);
    assert!(bars(&view) > 0 && matches!(kept.report(), Some(UiEvent::Scrolled { first: ..10, .. })));
    let view = typed(&next, &mut kept, &[Key::End]);
    assert!(rows(&view).is_empty() && bars(&view) == 6);
    let Some(UiEvent::Scrolled { first: 994, last: 999, .. }) = kept.report() else { panic!("{:?}", kept.report()) };
    let last = laid_out(&listed(940..1000, 1000, None));
    assert_eq!(rows(&last.draw(&mut kept)), (995..=999).collect::<Vec<_>>());
}

/// Wherever a list is, rows or bars show, also where fewer are here than would.
#[test]
fn a_short_slice_leaves_nothing_blank() {
    for slice in [0..3, 500..502, 997..1000] {
        let (layout, mut kept) = (laid_out(&listed(slice.clone(), 1000, None)), Kept::default());
        for key in [Key::PageDown, Key::PageUp, Key::PageUp, Key::Home, Key::PageDown, Key::End, Key::PageUp] {
            let view = typed(&layout, &mut kept, &[key]);
            assert!(rows(&view).len() + bars(&view) >= 4, "{key:?} {slice:?}: {:?} {}", rows(&view), bars(&view));
        }
        typed(&layout, &mut kept, &[Key::End]);
        let Some(UiEvent::Scrolled { first: 994, last: 999, .. }) = kept.report() else { panic!("{slice:?}") };
    }
}

/// The focus stays with its list as its row leaves the slice, on a pill that goes on, so
/// that the list still scrolls and an arrow goes to a row that shows; if it has none, the
/// focus is gone.
#[test]
fn the_focus_stays_with_its_list() {
    let around = |list: Document| {
        let mut root = s4_rui::View::new(view::column().child(lines(30).height_units(4.0)).build()).into_protocol();
        root.children.push(*list.root);
        laid_out(&committed(root))
    };
    let (mut layout, mut kept) = (around(listed(0..60, 1000, None)), Kept::default());
    let list = list_of(&layout);
    kept.focus_on(Some(row(list, 2)));
    for (keys, slice, way) in [
        ([Key::PageDown; 20], 40..100, Way::Down),
        ([Key::PageUp; 20], 0..60, Way::Down),
        ([Key::End; 20], 940..1000, Way::Up),
    ] {
        typed(&layout, &mut kept, &keys);
        layout = around(listed(slice, 1000, None));
        layout.draw(&mut kept);
        assert_eq!(kept.focus(), Some(Target { node: list, part: Part::Scroll(way) }));
        let was = kept.scrolls[&list].item;
        typed(&layout, &mut kept, &[Key::Enter]);
        assert_ne!(kept.scrolls[&list].item, was);
        let view = typed(&layout, &mut kept, &[Key::Down]);
        assert!(kept.focus().is_some_and(|focus| matches!(focus.part, Part::Item(_)) && view.shows(focus)));
        kept.focus_on(layout.items.iter().rev().find_map(Item::target));
    }
    let (three, mut kept) = (laid_out(&listed(0..3, 3, None)), Kept::default());
    redrawn(&three, Some(row(list_of(&three), 2)), &mut kept);
    laid_out(&listed(0..2, 2, None)).draw(&mut kept);
    assert_eq!(kept.focus(), None);
    // One that is no part of a collection is just gone.
    let button = |has: bool| {
        let scroll = lines(30);
        laid_out(&document(if has { scroll.button("Gone", ()) } else { scroll }))
    };
    let (layout, mut kept) = (button(true), Kept::default());
    redrawn(&layout, layout.items.iter().find_map(Item::target), &mut kept);
    button(false).draw(&mut kept);
    assert_eq!(kept.focus(), None);
}

/// What the user looks at stays under the gaze as it gets the focus, and as the app selects
/// it, near a pill too.
#[test]
fn what_is_looked_at_stays() {
    let mut kept = Kept::default();
    let layout = laid_out(&listed(0..40, 40, Some(20)));
    let (list, view) = (list_of(&layout), layout.draw(&mut kept));
    let shown = rows(&view);
    for at in [shown[0], shown[shown.len() - 1]] {
        kept.look_at(Some(row(list, at)));
        kept.focus_on(Some(row(list, at)));
        assert!(kept.changed());
        assert_eq!(rows(&layout.draw(&mut kept)), shown);
        let layout = laid_out(&listed(0..40, 40, Some(at)));
        assert_eq!(rows(&layout.draw(&mut kept)), shown);
    }
    // Once it was scrolled from under the gaze, it is shown as any.
    kept.focus_on(None);
    assert!(!rows(&typed(&layout, &mut kept, &[Key::Home])).contains(&shown[0]));
    kept.focus_on(Some(row(list, shown[0])));
    kept.look_at(None);
    assert!(rows(&layout.draw(&mut kept)).contains(&shown[0]));
}

/// The targets that show, and where.
fn targets(view: &View) -> Vec<(Target, Rect)> {
    view.targets().iter().filter_map(|&(target, shown)| Some((target, shown?))).collect()
}

/// Whether one lies on the other, by more than rounding makes.
fn overlap(one: Rect, other: Rect) -> bool {
    visible(inset(intersect(one, other), 0.5)).is_some()
}

/// The pills of a scroll in another and the other's never lie on each other, and who pages
/// the other from above it down past it, or back up, comes by its pill that way, wherever
/// the pages end; also where the inner one is the higher.
#[test]
fn nested_pills_are_apart() {
    let past = |lines: f32| Scrolled { past: f64::from(lines * LINE), ..Scrolled::default() };
    for (height, inner) in [(12.0, 7.0), (12.0, 5.0), (12.0, 10.0), (6.0, 10.0), (6.0, 5.0)] {
        let scroll = more_lines(view::scroll(), 9).child(lines(30).height_units(inner));
        let (layout, mut kept, _) = shown(view::column().child(more_lines(scroll, 9).height_units(height)));
        // The innermost is the last.
        let outer = layout.items.iter().filter(|item| item.what == What::Scroll).nth_back(1).unwrap();
        let (outer, page) = (outer.node.unwrap(), layout.page(outer));
        let most = (18.0 + inner - height) as f32;
        for (way, tenth) in [Way::Down, Way::Up].into_iter().flat_map(|way| (0..90).map(move |tenth| (way, tenth))) {
            let from = tenth as f32 / 10.0;
            kept.scrolls.values_mut().for_each(|scroll| *scroll = past(5.0));
            kept.scrolls.insert(outer, past(if way == Way::Down { from } else { most - from }));
            let mut had = false;
            for _ in 0..20 {
                let shown = targets(&layout.draw(&mut kept));
                for (at, (_, rect)) in shown.iter().enumerate() {
                    assert!(shown[at + 1..].iter().all(|(_, other)| !overlap(*rect, *other)), "{shown:?}");
                }
                had |= shown.iter().any(|(at, _)| at.node != outer && at.part == Part::Scroll(way));
                kept.scroll_by(outer, way, page);
            }
            assert!(had, "{way:?} from {from}, {inner} in {height}");
        }
    }
}

/// Pressing a pill leaves it where it is, under the gaze, also where the two have little
/// room. With no more that way, there is no strip around it, and what is beside it can be pressed.
#[test]
fn a_press_moves_no_pill() {
    for (height, inner) in [(12.0, 5.0), (12.0, 7.0), (6.0, 10.0)] {
        let scroll = more_lines(view::scroll(), 9).child(lines(30).height_units(inner));
        let (layout, kept, _) = shown(view::column().child(more_lines(scroll, 9).height_units(height)));
        for (scroll, tenth) in kept.scrolls.keys().flat_map(|&scroll| (0..180).map(move |tenth| (scroll, tenth))) {
            let kept = || {
                let past = f64::from(tenth as f32 / 10.0 * LINE);
                let mut kept = Kept::default();
                kept.scrolls.insert(scroll, Scrolled { past, ..Scrolled::default() });
                kept
            };
            let view = layout.draw(&mut kept());
            for (target, rect) in targets(&view).into_iter().filter(|(at, _)| matches!(at.part, Part::Scroll(_))) {
                let mut kept = kept();
                layout.draw(&mut kept);
                kept.look_at(Some(target));
                kept.focus_on(Some(target));
                let after = targets(&typed(&layout, &mut kept, &[Key::Enter]));
                let (_, is) = *after.iter().find(|(at, _)| *at == target).unwrap();
                let middle = [0, 1].map(|n| (rect[0][n] + rect[1][n]) / 2.0);
                assert!(contains(&is, middle), "{target:?} at {rect:?}: {after:?}");
                let Part::Scroll(way) = target.part else { panic!() };
                assert!(is == if kept.more(target.node, way) { rect } else { intersect(is, inset(rect, 0.1)) });
            }
        }
    }
}

/// A key that goes to a row of a list in a page shows it clear of the pills of both.
#[test]
fn no_pill_lies_on_the_focus() {
    for height in [7.0, 10.0, 14.0] {
        let rows = (0..30).map(|row| ListItem::new(format!("row {row}"))).collect();
        let list = view::list(rows, |_| ()).build().height_units(height);
        let page = more_lines(more_lines(view::scroll(), 30).child(list), 30);
        let layout = Layout::new(&document(page), SHELL);
        let (list, mut kept) = (list_of(&layout), Kept::default());
        kept.focus_on(Some(row(list, 0)));
        for key in [[Key::Down; 29], [Key::Up; 29]].concat() {
            let shown = targets(&typed(&layout, &mut kept, &[key]));
            let (_, focus) = shown.iter().find(|(at, _)| Some(*at) == kept.focus()).expect("it shows");
            let on = |(at, rect): &&(Target, Rect)| matches!(at.part, Part::Scroll(_)) && overlap(*rect, *focus);
            assert_eq!(shown.iter().find(on), None, "{:?} in {height}", kept.focus());
        }
    }
}

/// However many scrolls show, each has its pills, and the one around them all still scrolls.
#[test]
fn many_scrolls_have_their_pills() {
    let page = (0..4).fold(lines(5), |page, _| page.child(lines(30).height_units(5.0)));
    let layout = Layout::new(&document(more_lines(page, 30)), SHELL);
    let mut kept = Kept::default();
    layout.draw(&mut kept);
    kept.scrolls.values_mut().for_each(|scroll| scroll.past = f64::from(2.5 * layout.line));
    let view = layout.draw(&mut kept);
    let is_pill = |(at, shown): &&(Target, Option<Rect>)| matches!(at.part, Part::Scroll(_)) && shown.is_some();
    assert_eq!(view.targets().iter().filter(is_pill).count(), 10);
    let outer = layout.items[0].node.unwrap();
    let was = kept.scrolls[&outer].past;
    layout.key(&view, &mut kept, Key::PageDown);
    assert!(kept.scrolls[&outer].past > was);
}

/// A wheel scrolls the innermost scroll under the pointer that has more that way. The
/// focus stays.
#[test]
fn a_wheel_scrolls_what_is_under_it() {
    let page = more_lines(view::scroll().child(lines(10).height_units(4.0)), 30);
    let layout = laid_out(&document(page));
    let [outer, inner] = [0, 1].map(|n| layout.items.iter().filter(|item| item.what == What::Scroll).nth(n).unwrap());
    let ([x, y], below) = (inner.rect[0], [inner.rect[0][0] + LINE, inner.rect[1][1] + LINE]);
    let [on_inner, on_strip] = [2.5, 1.0].map(|lines| [x + LINE, y + lines * LINE]);
    let mut kept = Kept::default();
    let mut turned = |at, lines: f32| {
        let by = f64::from(lines * LINE);
        layout.draw(&mut kept).scroll(&mut kept, at, by);
        layout.draw(&mut kept);
        assert_eq!(kept.focus(), None);
        [outer, inner].map(|scroll| scrolled(&layout, &kept, scroll.node.unwrap()).round())
    };
    assert_eq!(turned(on_inner, 2.0), [0.0, 2.0]);
    assert_eq!(turned(on_inner, 99.0), [0.0, 6.0], "to its end, before the outer one goes on");
    assert_eq!(turned(on_inner, 1.0), [1.0, 6.0]);
    assert_eq!(turned(on_inner, -3.0), [1.0, 3.0]);
    assert_eq!(turned(on_strip, 1.0), [2.0, 3.0], "on the strip of the outer one, over the inner");
    assert_eq!(turned(below, -99.0), [0.0, 3.0]);
    assert_eq!(turned([-LINE; 2], 2.0), [0.0, 3.0], "beside the panel");
}

/// With a menu or a dialog open, nothing under it scrolls, on it or beside it: the menu's
/// button would go, and leave it open unseen.
#[test]
fn a_wheel_scrolls_nothing_under_what_is_open() {
    let menu = view::menu("Tools", vec![MenuItem::item("Plane")], |_| ());
    let dialog = view::dialog::<()>().header(view::text("Sure?")).build();
    for (over, keys) in [(menu, &[Key::Tab, Key::Enter][..]), (dialog, &[])] {
        let layout = laid_out(&document(view::column().child(over).child(lines(30))));
        let mut kept = Kept::default();
        let view = typed(&layout, &mut kept, keys);
        let level = &view.levels()[1];
        let [[left, top], _] = level.hits[0].0;
        for at in [[left + 1.0, top + 1.0], [WIDTH / 2.0, HEIGHT - LINE]] {
            view.scroll(&mut kept, at, 40.0);
        }
        let scroll = layout.items.iter().rfind(|item| item.what == What::Scroll).unwrap();
        assert_eq!(scrolled(&layout, &kept, scroll.node.unwrap()), 0.0, "{keys:?}");
    }
}

/// A tooltip is only read: a wheel over it scrolls what is under it, not what is in it.
#[test]
fn a_wheel_scrolls_through_a_tooltip() {
    let tip = view::tooltip(view::button("Handle", ())).content(lines(10).height_units(4.0)).build();
    let layout = laid_out(&document(more_lines(view::scroll().child(tip), 30)));
    let mut kept = Kept::default();
    let view = typed(&layout, &mut kept, &[Key::Tab]);
    let [[x, y], _] = view.levels()[1].solid[0].rect;
    view.scroll(&mut kept, [x + LINE, y + LINE], LINE.into());
    layout.draw(&mut kept);
    let scrolls = layout.items.iter().filter(|item| item.what == What::Scroll);
    let offsets: Vec<_> = scrolls.map(|item| scrolled(&layout, &kept, item.node.unwrap()).round()).collect();
    assert_eq!(offsets, [1.0, 0.0]);
}

/// A view that is full scrolls all the same, so that what was left out can be seen.
#[test]
fn a_full_view_scrolls() {
    let mut layout = laid_out(&document(lines(30)));
    layout.max_quads = PILL_QUADS + 20;
    let mut kept = Kept::default();
    let view = layout.draw(&mut kept);
    assert!(view.cut());
    assert_eq!(pills(&view), [(Way::Down, true)]);
    let view = typed(&layout, &mut kept, &[Key::PageDown]);
    assert_eq!(pills(&view), [(Way::Up, true), (Way::Down, true)]);
    assert!(all(&view).len() <= layout.max_quads);
}

/// A list shows the row its app selects, here or not, once: it does not go back to it as it
/// comes into the slice.
#[test]
fn a_list_goes_to_the_row_selected() {
    // One with all its rows here, in a scroll of its own and in one around.
    let items = (0..50).map(|row| ListItem::new(format!("row {row}"))).collect();
    let list = view::list(items, |_| ()).selected(40).build().height_units(8.0);
    let (_, _, view) = shown(more_lines(view::scroll(), 20).child(list));
    assert!(rows(&view).contains(&40), "{:?}", rows(&view));
    let mut kept = Kept::default();
    let view = laid_out(&listed(0..30, 1000, Some(500))).draw(&mut kept);
    assert_eq!((rows(&view), bars(&view)), (vec![], 6));
    let Some(UiEvent::Scrolled { first, last, .. }) = kept.report() else { panic!("{:?}", kept.scrolls) };
    assert!((first..=last).contains(&500));
    let layout = laid_out(&listed(480..530, 1000, Some(500)));
    let view = layout.draw(&mut kept);
    assert_eq!(rows(&view), (first + 1..last).collect::<Vec<_>>(), "the others are under the pills");
    layout.key(&view, &mut kept, Key::Home);
    layout.draw(&mut kept);
    for slice in [0..30, 0..501] {
        assert_eq!(rows(&laid_out(&listed(slice, 1000, Some(500))).draw(&mut kept)), (0..=4).collect::<Vec<_>>());
    }
}

/// However many rows a list says it has, and however high, what shows of it is bounded, and
/// it can be scrolled from end to end.
#[test]
fn hostile_collections_are_bounded() {
    for (rows, total, height) in [
        (0..0, u64::MAX, f64::MAX),
        (0..0, u64::MAX, f64::MIN_POSITIVE),
        (u64::MAX - 3..u64::MAX, u64::MAX, 1.0),
        (7..9, 1 << 32, 1e300),
        (0..0, 0, 1.0),
    ] {
        let mut document = listed(rows, total, Some(total.saturating_sub(1)).filter(|_| total > 0));
        document.root.children[0].virtualization.as_mut().unwrap().estimated_item_extent = height;
        let (layout, mut kept) = (laid_out(&document), Kept::default());
        let mut view = layout.draw(&mut kept);
        for key in [Key::End, Key::PageUp, Key::Home, Key::PageDown, Key::Up, Key::End, Key::Down] {
            assert_eq!(layout.key(&view, &mut kept, key), None);
            view = layout.draw(&mut kept);
            assert!(bars(&view) <= 13, "{}", bars(&view));
            assert_in_panel(&view);
        }
    }
}

/// The user is at each scroll that they look at, or near a pill at a side of, and not at one under a dialog; and
/// at those that the focus is in while they go by the keys, not where the gaze or a select put it.
#[test]
fn the_user_is_at_the_scrolls_they_look_at_or_go_in() {
    let above = || more_lines(view::column(), 4);
    let list = view::list((0..30).map(|row| ListItem::new(format!("row {row}"))).collect(), |_| ()).build();
    let page = above().child(more_lines(view::scroll().child(list.height_units(5.0)), 9).height_units(8.0));
    let (layout, mut kept, view) = shown(page);
    let list = list_of(&layout);
    let page = layout.items.iter().find(|item| item.what == What::Scroll).unwrap().node.unwrap();
    let [both, outer, none] = [vec![page, list], vec![page], vec![]].map(BTreeSet::from_iter);
    let at = |kept: &Kept, line: f32| layout.attended(&view, kept, Some([LINE, line * LINE]));
    assert_eq!([6.0, 10.5, 3.0].map(|line| at(&kept, line)), [both.clone(), outer, none.clone()]);
    for (does, attends) in [(None, &none), (Some(Key::Down), &both), (Some(Key::Select), &none)] {
        match does {
            None => kept.rest_on(row(list, 0)),
            Some(Key::Select) => _ = layout.select(&view, &mut kept, Some(row(list, 1))),
            Some(key) => _ = layout.key(&view, &mut kept, key),
        }
        assert_eq!(layout.attended(&view, &kept, None), *attends, "{does:?}");
    }

    // The menu alone, once it is open, and not the scroll it is in.
    let items = (0..60).map(|n| MenuItem::item(format!("item {n}"))).collect();
    let (layout, mut kept, _) = shown(lines(30).child(view::menu("Tools", items, |_| ())).height_units(8.0));
    let mut goes = |key| {
        let view = typed(&layout, &mut kept, &[key]);
        layout.attended(&view, &kept, None)
    };
    let ([page], [menu]) = (&Vec::from_iter(goes(Key::Tab))[..], &Vec::from_iter(goes(Key::Enter))[..]) else {
        panic!()
    };
    assert!(page != menu);

    let scrolled = |dialog: Option<Node<()>>| {
        let page = above().child(strip());
        let (layout, kept, view) = shown(dialog.into_iter().fold(page, |page, dialog| page.child(dialog)));
        let node = kept.scrolls.keys().next().copied().unwrap();
        let near = [[WIDTH - LINE, 2.5], [WIDTH - LINE, 1.5], [LINE, 2.5]].map(|[x, line]| [x, line * LINE]);
        near.map(|at| layout.attended(&view, &kept, Some(at)).contains(&node))
    };
    assert_eq!(scrolled(None), [true, false, false]);
    let dialog = view::dialog().header(view::text("Sow?")).on_dismiss(()).build();
    assert_eq!(scrolled(Some(dialog.into())), [false; 3]);
}

/// A pill at a side is all ink, which alone fades: first its shade, and its ring if it has the focus,
/// then all of its border and its fill, and its icon.
#[test]
fn a_pill_is_ink_alone() {
    let (layout, mut kept, view) = shown(view::column().child(strip()));
    let target = Target { node: level(&view).pills[0].scroll, part: Part::Scroll(Way::Down) };
    for focused in [false, true] {
        kept.focus_on(focused.then_some(target));
        let view = layout.draw(&mut kept);
        let level = level(&view);
        let [Pill { ink, around, rect, .. }] = &level.pills[..] else { panic!("{:?}", level.pills) };
        assert!(!level.solid.iter().any(|quad| intersect(quad.rect, *rect) == quad.rect));
        let (around, rest) = level.ink[ink.clone()].split_at(*around);
        let (icon, fill) = rest.split_last().unwrap();
        let is = |role: Role| move |quad: &Quad| quad.color == role.color();
        assert!(!around.is_empty() && !around.iter().any(is(Role::Muted)) && !around.iter().any(is(Role::Raised)));
        assert_eq!(around.iter().any(is(Role::Focus)), focused);
        let filled = |quad: &Quad| quad.inner[..3] == Role::Raised.color()[..3];
        assert!(fill.iter().any(filled) && fill.iter().all(|quad| is(Role::Muted)(quad) || filled(quad)));
        assert!(fill.iter().any(is(Role::Muted)) && icon.uv == Icon::ChevronRight.uv());
    }
}
