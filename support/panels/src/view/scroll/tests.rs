use std::ops::Range;

use s4_protocol::{Document, UiEvent, VirtualizationSpec};
use s4_rui::{ListItem, view};

use super::{super::testing::*, *};
use crate::Key;

/// `count` lines of text at the end of `scroll`.
fn more_lines(scroll: s4_rui::NodeBuilder<()>, count: u32) -> s4_rui::NodeBuilder<()> {
    (0..count).fold(scroll, |scroll, n| scroll.text(format!("line {n}")))
}

fn lines(count: u32) -> s4_rui::NodeBuilder<()> {
    more_lines(view::scroll(), count)
}

/// A list of `total` rows, `rows` of them here, with the one at `selected` selected.
fn part(rows: Range<u64>, total: u64, epoch: u64, selected: Option<u64>) -> Document {
    let items = rows.clone().map(|row| ListItem::new(format!("row {row}"))).collect();
    let mut list = s4_rui::View::new(view::list(items, |_| ()).build()).into_protocol();
    list.props.extend(selected.map(|selected| ("selected".into(), selected.into())));
    list.children[0].virtualization =
        Some(VirtualizationSpec { start: rows.start, total, exact: true, estimated_item_extent: 1.0, epoch });
    committed(list)
}

/// The pills that show, and whether each goes further.
fn pills(view: &View) -> Vec<(Part, bool)> {
    let level = level(view);
    let goes = |uv| level.ink.iter().find(|quad| quad.uv == uv).unwrap().color == Role::Text.color();
    let pills = view.targets().iter().filter(|(target, shown)| target.part.scrolls() && shown.is_some());
    pills
        .map(|(target, _)| match target.part {
            Part::Up => (Part::Up, goes(Icon::ChevronUp.uv())),
            part => (part, goes(Icon::ChevronDown.uv())),
        })
        .collect()
}

/// How many lines of `scroll`, of text or of a list's rows, are past.
fn past(kept: &Kept, scroll: NodeId) -> f32 {
    let scroll = kept.scrolls.get(&scroll).unwrap();
    scroll.item as f32 * 2.0 + scroll.past as f32 / LINE
}

/// The bars that show where rows are not here.
fn bars(view: &View) -> usize {
    let bars = level(view).solid.iter().filter(|quad| quad.color == Role::Raised.color());
    bars.filter(|quad| quad.rect[1][0] - quad.rect[0][0] > 4.0 * LINE).count()
}

/// A pill shows at each edge there is more past, and pressing it scrolls by what shows
/// between the two, less a line. The one at the end stays, dimmed, and does nothing, until
/// the focus is elsewhere.
#[test]
fn a_pill_scrolls_by_a_page() {
    let (layout, mut kept, view) = shown(lines(30));
    assert_eq!(pills(&view), [(Part::Down, true)]);
    let (target, Some([[left, top], [right, bottom]])) = view.targets()[0] else { panic!("{:?}", view.targets()) };
    assert_eq!(view.target([(left + right) / 2.0, (top + bottom) / 2.0]), Some(target));
    assert!(right - left >= 4.0 * LINE - 0.1 && bottom < HEIGHT, "{left} {right} {bottom}");
    kept.focus_on(Some(target));
    let press = |kept: &mut Kept| {
        let view = layout.draw(kept);
        assert_eq!(layout.key(&view, kept, Key::Enter), None);
        let changed = kept.changed();
        let view = layout.draw(kept);
        assert_in_panel(&view);
        (pills(&view), past(kept, target.node), changed)
    };
    let page = 12.0 - 2.0 * 1.8 - 1.0;
    let (both, at, changed) = press(&mut kept);
    assert!(both == [(Part::Up, true), (Part::Down, true)] && near(at, page) && changed, "{both:?} {at}");
    press(&mut kept);
    let end = (vec![(Part::Up, true), (Part::Down, false)], 18.0);
    let (pills_at_end, at, changed) = press(&mut kept);
    assert!((pills_at_end, at.round()) == end && changed);
    let (pills_at_end, at, changed) = press(&mut kept);
    assert!((pills_at_end, at.round()) == end && !changed, "one press too many");
    let up = Target { part: Part::Up, ..target };
    assert_eq!(pills(&redrawn(&layout, Some(up), &mut kept)), [(Part::Up, true)]);
    assert!(near(press(&mut kept).1, 18.0 - page));
}

/// A scroll that shows all there is has no pills, and a low one has pills no higher than a
/// third of it each.
#[test]
fn pills_fit_their_scroll() {
    assert_eq!(pills(&shown(lines(12)).2), []);
    let (_, _, view) = shown(view::column().child(lines(12).height_units(2.0)));
    let (_, Some([[_, top], [_, bottom]])) = view.targets()[0] else { panic!("{:?}", view.targets()) };
    assert!(top > 4.0 / 3.0 * LINE && bottom < 2.0 * LINE, "{top} {bottom}");
}

/// PageUp and PageDown scroll the innermost scroll around the focus that has more that way,
/// and leave the focus; with no focus, or one in no scroll, the first in the view. The arrows,
/// Home and End scroll with no focus alone.
#[test]
fn keys_scroll() {
    let rows = (0..30).map(|row| ListItem::new(format!("row {row}"))).collect();
    let list = view::list(rows, |_| ()).build().height_units(6.0);
    let outer = more_lines(view::scroll().child(list), 30).height_units(6.0);
    let root = view::column().child(lines(9).height_units(4.0)).child(outer);
    let (layout, mut kept, _) = shown(root.button("Beside", ()));
    let scrolls: Vec<_> = layout.items.iter().filter(|item| item.what == What::Scroll).collect();
    let [texts, outer, list] = [0, 1, 2].map(|n| scrolls[n].node.unwrap());
    let beside = around(&layout, "Beside").target();
    let mut typed = |focus, keys: &[Key]| {
        let mut view = redrawn(&layout, focus, &mut kept);
        for &key in keys {
            assert_eq!(layout.key(&view, &mut kept, key), None);
            view = layout.draw(&mut kept);
        }
        assert_eq!(kept.focus(), focus);
        [texts, outer, list].map(|scroll| past(&kept, scroll).round())
    };
    assert_eq!(typed(None, &[Key::Down]), [2.0, 0.0, 0.0]);
    assert_eq!(typed(beside, &[Key::PageDown; 5]), [5.0, 4.0, 0.0], "the texts to their end, then the next");
    assert_eq!(typed(beside, &[Key::PageUp; 9]), [0.0; 3]);
    let row = Some(row(list, 0));
    let [texts, outer, of_list] = typed(row, &[Key::PageDown]);
    assert!([texts, outer] == [0.0; 2] && of_list > 0.0, "{outer} {of_list}");
    let [.., of_list] = typed(row, &[Key::PageDown; 60]);
    assert_eq!(of_list, 54.0, "to its end, before the outer one goes on");
    assert_eq!(typed(None, &[Key::End; 2]), [5.0, 30.0, 54.0]);
    assert_eq!(typed(None, &[Key::Home; 3]), [0.0; 3]);
}

/// Of a list with a slice of its rows here, bars show where the others will be, and the list
/// stays at its rows as they come. The app is told what shows once the end of the slice is
/// near, once, and again once other rows show.
#[test]
fn a_list_goes_on_past_its_slice() {
    let document = part(0..30, 1000, 0, None);
    let (layout, mut kept) = (laid_out(&document), Kept::default());
    let view = layout.draw(&mut kept);
    assert_eq!((rows(&view), kept.report()), ((0..=5).collect(), None), "more are here than show");
    let paged = |layout: &Layout, kept: &mut Kept, keys: &[Key]| {
        let mut view = layout.draw(kept);
        for &key in keys {
            layout.key(&view, kept, key);
            view = layout.draw(kept);
        }
        view
    };
    let view = paged(&layout, &mut kept, &[Key::PageDown; 8]);
    let Some(told) = kept.report() else { panic!("{:?}", kept.scrolls) };
    let UiEvent::Scrolled { item, offset, first, last, epoch, .. } = told else { panic!("{told:?}") };
    let shown = rows(&view);
    assert!(shown.first() == Some(&first) && shown.last() == Some(&29) && last > 30, "{told:?} {shown:?}");
    assert!((item, epoch) == (first, 0) && (0.0..2.0).contains(&offset), "{told:?}");
    assert_eq!(bars(&view) as u64, last - 29, "{told:?}");
    for input_ack in [0, 1] {
        kept.sent(&told, 1, &stored(&document, 1, 0));
        assert_eq!(kept.report(), None, "told");
        kept.received(&stored(&document, 2, input_ack));
        assert_eq!(kept.report().is_some(), input_ack == 0, "the list changed before the app had it");
    }
    // The slice around them comes: the same rows show, where they were.
    let next = laid_out(&part(10..60, 1000, 0, None));
    let view = next.draw(&mut kept);
    assert_eq!((rows(&view), bars(&view), kept.report()), ((first..=last).collect(), 0, None));
    // Back before it, there are bars above; and at the end of all, below nothing.
    let view = paged(&next, &mut kept, &[Key::PageUp; 6]);
    assert!(bars(&view) > 0 && matches!(kept.report(), Some(UiEvent::Scrolled { first: ..10, .. })));
    let view = paged(&next, &mut kept, &[Key::End]);
    assert!(rows(&view).is_empty() && bars(&view) == 6);
    let Some(UiEvent::Scrolled { first: 994, last: 999, .. }) = kept.report() else { panic!("{:?}", kept.report()) };
    let last = laid_out(&part(940..1000, 1000, 0, None));
    assert_eq!(rows(&last.draw(&mut kept)), (994..=999).collect::<Vec<_>>());
}

/// A list shows the row its app selects, here or not, once: it does not go back to it as it
/// comes into the slice.
#[test]
fn a_list_goes_to_the_row_selected() {
    let mut kept = Kept::default();
    let view = laid_out(&part(0..30, 1000, 0, Some(500))).draw(&mut kept);
    assert_eq!((rows(&view), bars(&view)), (vec![], 6));
    let Some(UiEvent::Scrolled { first, last, .. }) = kept.report() else { panic!("{:?}", kept.scrolls) };
    assert!((first..=last).contains(&500));
    let layout = laid_out(&part(480..530, 1000, 0, Some(500)));
    assert_eq!(rows(&layout.draw(&mut kept)), (first..=last).collect::<Vec<_>>());
    let view = layout.draw(&mut kept);
    layout.key(&view, &mut kept, Key::Home);
    layout.draw(&mut kept);
    for slice in [0..30, 0..501] {
        assert_eq!(rows(&laid_out(&part(slice, 1000, 0, Some(500))).draw(&mut kept)), (0..=5).collect::<Vec<_>>());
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
        let mut document = part(rows, total, 0, Some(total.saturating_sub(1)).filter(|_| total > 0));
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
