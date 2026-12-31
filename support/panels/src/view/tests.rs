use s4_protocol::{
    Capabilities, CrossAlign, Document, DocumentStore, FiniteF64, Identifier, Length, Limits, MainAlign, NodeId, Route,
    Value, Viewport, WidgetInstance, spatial,
};
use s4_rui::{ButtonVariant, Id, ListItem, MenuItem, Node, view};

use super::{testing::*, *};
use crate::{
    ATLAS, FALL, Key, LINE_HEIGHT,
    kept::Scrolled,
    layout::{CHARS_PER_CELL, Item, LAYOUTS_PER_ITEM, MAX_ITEMS, MAX_MEASURED, MAX_TEXT, Metrics, TREE_LAYOUTS, Work},
    max_quads,
};

/// Text wraps to its box, between words; the quads stay in the panel.
#[test]
fn text_wraps_to_its_box() {
    let words = "the quick brown fox jumps over the lazy dog ".repeat(3);
    let layout = laid_out(&document(view::column().text(words.trim())));
    let [[_, top], [right, bottom]] = rect_of(&layout, words.trim());
    let lines = Weight::Regular.wrap(words.trim(), WIDTH / EM, 0.0).count();
    assert!(lines > 2);
    assert!(near(top, 0.0) && near(bottom, lines as f32 * LINE) && right <= WIDTH);
    let view = drawn(&layout, None);
    assert_in_panel(&view);
    // The panel, and a quad a glyph.
    assert_eq!(all(&view).len(), SURFACE + words.chars().filter(|c| !c.is_whitespace()).count());
}

/// Words that share a row are as high as the width they get makes them, also in a box as wide as something else in it is.
#[test]
fn words_are_as_high_as_their_width_makes_them() {
    let under = |wide| {
        let words = view::column().text("One two three four five six.").build().width_units(0.0).grow(1.0);
        let other = view::column().text("Other").build().width_units(wide);
        let rows = view::column().child(view::row().child(words)).child(view::row().child(other));
        let page = view::column().width_units(20.0).child(rows).text("Under");
        rect_of(&laid_out(&document(view::row().child(page))), "Under")[0][1]
    };
    assert_eq!(under(20.0), under(19.0));

    // And where they are in half of a box, whose own width would be their answer.
    let half = view::column().text("One two three").build().width_fraction(0.5);
    let root = view::column().child(view::row().child(view::column().child(half))).text("Under");
    let layout = laid_out(&document(root));
    let [words, under] = ["One two three", "Under"].map(|says| rect_of(&layout, says));
    assert_eq!(words[1][1], under[0][1]);
}

/// The focus's ring is within its target's box, with a gap between it and the target's
/// own surface; nothing else moves, and what is not focused is drawn as it was.
#[test]
fn the_focus_is_a_ring_within_its_target() {
    let layout = laid_out(&document(view::column().row(|row| row.button("On", ()).button("Other", ()))));
    let on = around(&layout, "On");
    let (without, with) = (drawn(&layout, None), drawn(&layout, on.target()));
    assert_eq!(without.targets(), with.targets());
    let expected = [Role::Panel, Role::Focus, Role::Panel, Role::Muted, Role::Raised, Role::Muted, Role::Raised];
    assert_eq!(fills(&with), expected.map(Role::color));
    let ring: Vec<_> = all(&with).into_iter().filter(|quad| quad.color == Role::Focus.color()).collect();
    assert_eq!(ring.len(), RIM);
    assert!(ring.iter().all(|quad| intersect(quad.rect, on.rect) == quad.rect), "{ring:?} not in {:?}", on.rect);
    let glyphs = |view: &View| {
        let ink = level(view).ink.iter().filter(|quad| quad.color == Role::Text.color());
        ink.copied().collect::<Vec<_>>()
    };
    assert_eq!(glyphs(&without), glyphs(&with));
    // What has no surface, as a row, has the ring on what is behind it.
    let list = view::list(["a", "b"].map(ListItem::new).to_vec(), |_| ()).build();
    let layout = laid_out(&document(list));
    let view = drawn(&layout, around(&layout, "b").target());
    assert_eq!(fills(&view), [Role::Panel, Role::Focus, Role::Panel].map(Role::color));
}

/// On a panel with no ground, what is behind something to press with no fill still shows once that has the focus: all
/// of the ring is at its edge and in its corners. But a button is filled, of one line or more and wherever it is, as
/// its corners are large; and so is what is on a ground, as it may stand out before that.
#[test]
fn the_ring_hides_nothing_behind_what_is_on_no_ground() {
    let command = s4_rui::Command::new("open", "Open", ()).unwrap();
    let area = |text| view::column().text(text).build().width_units(20.0).height_units(2.0).invoke("open").unwrap();
    let ghost = |text| view::button(text, ()).variant(ButtonVariant::Ghost).build();
    let wraps = "Later or never";
    // There it is a little higher than twice its radius, as numbers are rounded.
    let down = view::column().gap(0.0).child(view::column().build().height_units(19.964 / f64::from(LINE)));
    let page = view::column().command(command).unwrap().child(down.child(ghost("Later")));
    let page = page.child(area("Open")).child(view::card().body(area("Within")));
    let layout = laid_out(&document(page.child(ghost(wraps).width_units(8.0))));
    let [[_, top], [_, bottom]] = around(&layout, wraps).rect;
    assert!(bottom - top > 2.5 * LINE && near(around(&layout, "Later").rect[0][1], 19.964));
    // Whether no more is drawn over the middle of it for its focus.
    let is_open = |layout: &Layout, text| {
        let on = around(layout, text);
        let [[left, top], [right, bottom]] = on.rect;
        let middle = [(left + right) / 2.0, (top + bottom) / 2.0];
        let over = |focus| all(&drawn(layout, focus)).iter().filter(|quad| contains(&quad.rect, middle)).count();
        assert!(all(&drawn(layout, on.target())).iter().any(|quad| quad.color == Role::Focus.color()), "{text}");
        over(on.target()) == over(None)
    };
    let open = |layout: &Layout| ["Open", "Within", "Later", wraps].map(|text| is_open(layout, text));
    assert_eq!(open(&layout), [false; 4]);
    assert_eq!(open(&layout.clear()), [true, false, false, false]);
}

/// What is over another view has the surface and the edge of what opens over the rest, and what is
/// on it goes by that.
#[test]
fn what_is_over_another_view_has_an_edge() {
    let layout = laid_out(&document(view::column().button("On", ()))).over(0.0);
    let view = drawn(&layout, around(&layout, "On").target());
    let expected = [Role::Border, Role::Surface, Role::Focus, Role::Surface, Role::Muted, Role::Raised];
    assert_eq!(fills(&view), expected.map(Role::color));
}

/// A round surface's quads are its shape, and nothing else: each point in it shows its
/// border's colour near its edge, and its fill's further in, from a solid quad or from a
/// quarter of the disc, which goes round the corner's centre, and has both. A border fills no more than
/// its rim.
#[test]
fn a_surface_s_quads_are_its_shape() {
    let full = [[0.0; 2], [200.0, 200.0]];
    let shapes = [
        ([[10.0, 20.0], [110.0, 80.0]], 16.0),
        ([[10.0, 20.0], [110.0, 60.0]], 90.0),
        ([[10.0, 20.0], [30.0, 80.0]], 90.0),
        ([[10.0, 20.0], [110.0, 80.0]], 0.0),
        ([[10.0, 20.0], [110.0, 23.0]], 0.0),
    ];
    for ((rect, radius), border) in shapes.into_iter().flat_map(|shape| [(shape, None), (shape, Some(Role::Border))]) {
        let mut pen = Pen {
            level: Level::default(),
            clip: full,
            inked: Vec::new(),
            all_ink: false,
            over_ink: false,
            dimmed: false,
            plated: false,
            bare: false,
            caret: None,
            lines: Vec::new(),
            sight: None,
            more: [false; 2],
            signs: Vec::new(),
            glides: [0.0; 2],
            away: 0.0,
            begins: Begins::default(),
            rising: Vec::new(),
            left: Left { quads: 99, ink: 1e9, solid: 1e9 },
            floor: Left::default(),
            shaded: Left::default(),
        };
        let surface = Surface { fill: Some(Role::Accent), border, radius, ..Surface::default() };
        pen.surface(rect, &surface, Role::Panel, false).unwrap();
        let [[left, top], [right, bottom]] = rect;
        let area = |[[left, top], [right, bottom]]: Rect| (right - left) * (bottom - top);
        let rim = border.map_or(0.0, |_| 2.0 * (right - left + bottom - top) * (BORDER + LAP));
        let laps = 4.0 * (right - left + bottom - top) * LAP;
        assert!(pen.level.solid.iter().map(|quad| area(quad.rect)).sum::<f32>() <= area(rect) + rim + laps);
        let r = radius.min((right - left) / 2.0).min((bottom - top) / 2.0);
        for (x, y) in (0..200).flat_map(|x| (0..200).map(move |y| (x as f32 + 0.5, y as f32 + 0.5))) {
            // How far in the surface's edge the point is: less than 0, outside.
            let [dx, dy] = [(x - left).min(right - x) - r, (y - top).min(bottom - y) - r];
            let inside = if dx < 0.0 && dy < 0.0 { r - dx.hypot(dy) } else { dx.min(dy) + r };
            // As the atlas's disc has it, 24 texels in radius, where the quad samples it.
            let field = |quad: &Quad| {
                let [u, v] = [0, 1].map(|k| {
                    let along = ([x, y][k] - quad.rect[0][k]) / (quad.rect[1][k] - quad.rect[0][k]);
                    let uv = quad.uv[0][k] + along * (quad.uv[1][k] - quad.uv[0][k]);
                    (uv - SOLID[0][k]) * [ATLAS.width, ATLAS.height][k] as f32
                });
                0.5 + 0.5 * (1.0 - u.hypot(v) / 24.0) / FALL
            };
            let on =
                |quads: &[Quad]| quads.iter().filter(|quad| contains(&quad.rect, [x, y])).copied().collect::<Vec<_>>();
            let ink = on(&pen.level.ink).into_iter().rfind(|quad| field(quad) > 0.5);
            let ink = ink.map(|quad| if field(&quad) * 255.0 < quad.inner[3].into() { quad.color } else { quad.inner });
            let shown = ink.or(on(&pen.level.solid).last().map(|quad| quad.color));
            let edge = border.map_or(0.0, |_| BORDER);
            let expected = match inside {
                _ if inside < 0.0 => None,
                _ if inside < edge => border,
                _ => Some(Role::Accent),
            };
            let on_an_edge = inside.abs() < 0.01 || (inside - edge).abs() < 0.05;
            let [shown, expected] = [shown, expected.map(Role::color)].map(|color| color.map(|[rgb @ .., _]| rgb));
            assert!(on_an_edge || shown == expected, "{x} {y} of {rect:?}: {inside} {shown:?}");
        }
    }
}

/// Scrolls `node` `by` pixels more in `kept`.
fn scroll(kept: &mut Kept, node: NodeId, by: f32) {
    kept.scrolls.get_mut(&node).unwrap().past += f64::from(by);
}

/// What a level nearer the viewer has under a point hides what the panel's has there,
/// and only there; a surface that is no target hides it too.
#[test]
fn a_nearer_level_is_what_is_under_a_point() {
    let layout = laid_out(&document(view::column().button("Under", ()).button("Beside", ())));
    let [under, beside] = ["Under", "Beside"].map(|label| around(&layout, label).target());
    let mut view = drawn(&layout, None);
    let over = Some(whole(99));
    let hits = vec![([[0.0, 0.0], [90.0, 200.0]], None), ([[10.0, 10.0], [50.0, 40.0]], over)];
    view.levels.push(Level { height: 5.0, hits, ..Level::default() });
    let y = [ROW / 2.0, 1.5 * ROW];
    assert_eq!([0, 1].map(|n| view.target([20.0, y[n]])), [over, None]);
    assert_eq!([0, 1].map(|n| view.target([100.0, y[n]])), [under, beside]);
}

/// A disabled button drawn over an enabled one hides it from a point too.
#[test]
fn what_covers_a_target_hides_it() {
    // The first button overflows a column of no height, and the second, after
    // the column, is drawn over it.
    let layout = laid_out(&document(
        view::column()
            .child(view::column().button("Under", ()).build().height_units(0.0))
            .child(view::button("Over", ()).disabled(true)),
    ));
    let (under, over) = (around(&layout, "Under").rect, around(&layout, "Over").rect);
    assert!(intersect(under, over)[1][1] > intersect(under, over)[0][1], "{under:?} {over:?}");
    let view = drawn(&layout, None);
    assert_eq!(view.target([10.0, (over[0][1] + under[1][1]) / 2.0]), None);
    // And in what is drawn: nothing of the first comes after the second's surface.
    let quads = all(&view);
    let last = |role: Role| quads.iter().rposition(|quad| quad.color == role.color()).unwrap();
    let surface = quads.iter().position(|quad| quad.color == Role::Surface.color()).unwrap();
    assert!([Role::Muted, Role::Raised, Role::Text].into_iter().all(|role| last(role) < surface), "{quads:?}");
    assert!(last(Role::Surface) < quads.iter().position(|quad| quad.color == Role::Faint.color()).unwrap());
}

/// A text may draw an em beyond either side of its box, wherever its lines are in it.
#[test]
fn a_text_reaches_an_em_around() {
    for align in [CrossAlign::Start, CrossAlign::End] {
        let layout = laid_out(&document(view::column().child(view::text::<()>("Hay").align(align))));
        let Item { what, rect, content, .. } = item(&layout, "Hay");
        assert_eq!(reach(what, *rect, *content), [[-EM, -EM], [WIDTH + EM, LINE + EM]], "{align:?}");
    }
}

/// Surfaces beside each other, in each other or over a text of a space are solid but for
/// their corners: only what is over ink is blended.
#[test]
fn surfaces_are_solid_unless_over_ink() {
    let rows = view::list(["a", "b"].map(ListItem::new).to_vec(), |_| ()).selected(1).build();
    let space = view::column().text(" ").build().height_units(0.0);
    let buttons = view::row().button("On", ()).button("Off", ());
    let layout = laid_out(&document(view::column().child(space).child(buttons).child(rows)));
    for focus in layout.items.iter().map(Item::target) {
        let view = drawn(&layout, focus);
        assert!(level(&view).ink.iter().all(|quad| quad.uv[0] != quad.uv[1]));
    }
}

/// A label too long for its button, disabled or not, does not show beside it, nor over
/// the next one.
#[test]
fn a_label_stays_in_its_button() {
    for (disabled, role) in [(false, Role::Text), (true, Role::Faint)] {
        let button = |label: &str| view::button(label, ()).disabled(disabled).build().width_units(8.0);
        let labels = ["Save", "Configuration", "Close"];
        let layout = laid_out(&document(labels.into_iter().fold(view::row(), |row, label| row.child(button(label)))));
        let [[left, _], [right, _]] = around(&layout, "Configuration").rect;
        assert!(rect_of(&layout, "Configuration")[1][0] > right);
        let view = drawn(&layout, None);
        let glyphs = level(&view).ink.iter().filter(|quad| quad.color == role.color()).skip("Save".len());
        let (inside, after): (Vec<&Quad>, Vec<&Quad>) = glyphs.partition(|quad| quad.rect[0][0] < right);
        assert!(inside.iter().all(|quad| quad.rect[0][0] >= left && quad.rect[1][0] <= right), "{inside:?}");
        assert_eq!(after.len(), "Close".len());
    }
}

/// The 100 planets of the demo's list, a list taller than the panel, with the 50th
/// selected.
fn planets(selected: u64) -> s4_rui::Node<()> {
    let names: Vec<String> = (0..100).map(|i| format!("Item {i}")).collect();
    view::list(names.iter().map(ListItem::new).collect(), |_| ()).selected(selected).build()
}

/// A list taller than its panel is clipped to the room the panel leaves it, also
/// in a column of its own; it shows its selected row first, then moves only as
/// far as shows the focused one, and stays put when the focus leaves it. What
/// follows it still shows.
#[test]
fn a_tall_list_scrolls_to_its_focus() {
    for document in [
        document(view::column().text("Title").child(planets(50)).text("Selected: Item 50")),
        document(view::column().text("Title").child(view::column().child(planets(50))).text("Selected: Item 50")),
    ] {
        let layout = laid_out(&document);
        let scroll = layout.items.iter().find(|item| item.what == What::Scroll).unwrap();
        assert_eq!(scroll.rect, [[0.0, LINE], [WIDTH, HEIGHT - LINE]]);
        assert_eq!(rect_of(&layout, "Selected: Item 50"), [[0.0, HEIGHT - LINE], [WIDTH, HEIGHT]]);
        let list = list_of(&layout);
        let mut kept = Kept::default();
        let mut shown = |focus| {
            let view = redrawn(&layout, focus, &mut kept);
            assert_in_panel(&view);
            // Nothing of the list is outside it: only the panel's surface, and the texts.
            let quads =
                all(&view).into_iter().filter(|quad| intersect(quad.rect, [[0.0; 2], [WIDTH, HEIGHT]]) == quad.rect);
            let outside = |quad: &Quad| quad.rect[0][1] < LINE - 0.5 || quad.rect[1][1] > HEIGHT - LINE + 0.5;
            assert_eq!(quads.filter(outside).count(), "Title".len() + "Selected:Item50".len());
            rows(&view)
        };
        let row = |index| Some(row(list, index));
        // Ten lines of list, five rows: the selected row is its last clear of what scrolls it.
        assert_eq!(shown(None), [48, 49, 50]);
        assert_eq!(shown(row(80)), [78, 79, 80]);
        assert_eq!(shown(row(79)), [78, 79, 80]);
        assert_eq!(shown(row(3)), [3, 4, 5]);
        assert_eq!(shown(None), [3, 4, 5]);
    }
}

/// Focus that follows a point held still, as the gaze does, stays where it is.
#[test]
fn a_target_under_a_point_held_still_stays() {
    let layout = laid_out(&document(view::column().text("Title").child(planets(50)).text("after")));
    let mut kept = Kept::default();
    let gaze = [WIDTH / 2.0, LINE * 5.5];
    let mut focus = None;
    let mut under = Vec::new();
    for _ in 0..4 {
        focus = redrawn(&layout, focus, &mut kept).target(gaze);
        under.push(focus);
    }
    assert!(under[0].is_some() && under.iter().all(|target| *target == under[0]), "{under:?}");
}

/// `count` texts, then a scroll of `inner`.
fn lead(count: usize) -> s4_rui::NodeBuilder<()> {
    (0..count).fold(view::scroll(), |scroll, i| scroll.text(format!("line {i}")))
}

/// Scrolls in scrolls show the focused item, or a list's selected row, the
/// innermost first: an outer one shows the item as it shows in the inner ones.
#[test]
fn a_scroll_in_a_scroll_shows_the_innermost_first() {
    // A list of 5 lines, under 20 texts: from the first drawing its selected row
    // shows, and so does a row focused.
    let layout = laid_out(&document(lead(20).child(planets(50).height_units(5.0)).text("end")));
    let list = list_of(&layout);
    let mut kept = Kept::default();
    let view = layout.draw(&mut kept);
    assert_eq!(rows(&view), [49, 50]);
    let focused = redrawn(&layout, Some(row(list, 10)), &mut kept);
    assert_eq!(rows(&focused), [10, 11]);
    assert_in_panel(&focused);

    // A list with no height of its own: it is the outer scroll that moves.
    let layout = laid_out(&document(lead(1).child(planets(50))));
    let list = list_of(&layout);
    let mut kept = Kept::default();
    assert!(rows(&layout.draw(&mut kept)).contains(&50));
    for index in (0..100).chain((0..100).rev()) {
        let view = redrawn(&layout, Some(row(list, index)), &mut kept);
        assert!(rows(&view).contains(&index), "{index}: {:?}", rows(&view));
    }

    // A button at the end of a scroll, of 4 lines or of no height, in a scroll.
    for height in [Some(4.0), None] {
        let inner =
            (0..30).fold(view::scroll(), |scroll, i| scroll.text(format!("inner {i}"))).button("Deep", ()).build();
        let inner = match height {
            Some(lines) => inner.height_units(lines),
            None => inner,
        };
        let layout = laid_out(&document(lead(5).child(inner).text("end")));
        let view = drawn(&layout, around(&layout, "Deep").target());
        let deep = view.targets().iter().find(|(target, _)| !matches!(target.part, crate::Part::Scroll(_)));
        let Some((_, Some([[_, top], [_, bottom]]))) = deep else { panic!("{:?}", view.targets()) };
        assert!(0.0 <= *top && *bottom <= HEIGHT && near(bottom - top, ROW), "{top} {bottom}");
    }
}

/// A target taller than its scroll, focused, moves it as little as fills it but for its
/// pills: it stays under a point held still.
#[test]
fn a_tall_target_fills_its_scroll() {
    let tall = view::button("Tall", ()).build().height_units(30.0);
    let layout = laid_out(&document(lead(5).child(tall).text("end")));
    let tall = around(&layout, "Tall").target().unwrap();
    let mut kept = Kept::default();
    let gaze = [EM, HEIGHT - 3.0 * LINE];
    assert_eq!(layout.draw(&mut kept).target(gaze), Some(tall));
    let view = redrawn(&layout, Some(tall), &mut kept);
    assert_eq!([gaze, [EM, 3.0 * LINE]].map(|at| view.target(at)), [Some(tall); 2]);
    // Focused again from below it, it stays as it was.
    scroll(&mut kept, layout.items[0].node.unwrap(), 10.0 * LINE);
    let view = redrawn(&layout, None, &mut kept);
    assert_eq!(redrawn(&layout, Some(tall), &mut kept).targets(), view.targets());
}

/// The scrolls move to show the focus only when it changes, so that the user may
/// scroll; and a list follows the app's selected row when the focus is not in it.
#[test]
fn scrolls_move_when_the_focus_or_the_selection_does() {
    let layout = laid_out(&document(view::column().text("Title").child(planets(50))));
    let list = list_of(&layout);
    let mut kept = Kept::default();
    let view = redrawn(&layout, Some(row(list, 50)), &mut kept);
    // The user scrolls down 3 rows, then past the end.
    assert_eq!(rows(&view), [47, 48, 49, 50]);
    scroll(&mut kept, list, 3.0 * ROW);
    assert_eq!(rows(&layout.draw(&mut kept)), [50, 51, 52, 53]);
    scroll(&mut kept, list, 1e9);
    assert_eq!(rows(&layout.draw(&mut kept)), (95..=99).collect::<Vec<_>>());
    // The app selects row 5.
    let layout = laid_out(&document(view::column().text("Title").child(planets(5))));
    assert_eq!(rows(&redrawn(&layout, None, &mut kept)), [5, 6, 7, 8]);
}

/// A scroll's content starts at its top, whatever it justifies, so that all of
/// it can be reached.
#[test]
fn a_scroll_starts_at_its_top() {
    let scroll = (0..30).fold(view::scroll().justify(MainAlign::End), |scroll, i| scroll.text(format!("line {i}")));
    let layout = laid_out(&document(scroll));
    assert_eq!(rect_of(&layout, "line 0")[0], [0.0, 0.0]);
}

/// A quad is cut to its clip, its rectangle of the atlas with it.
#[test]
fn a_clipped_quad_keeps_its_shape() {
    let quad = Quad::new([[0.0, 0.0], [10.0, 20.0]], [[0.5, 0.0], [1.0, 1.0]], [255; 4]);
    let cut = clipped(quad, [[5.0, -5.0], [100.0, 15.0]]).unwrap();
    assert_eq!(cut.rect, [[5.0, 0.0], [10.0, 15.0]]);
    assert_eq!(cut.uv, [[0.75, 0.0], [1.0, 0.75]]);
    assert_eq!(clipped(quad, [[10.0, 0.0], [20.0, 20.0]]), None);
    assert_eq!(clipped(quad, [[f32::NAN, 0.0], [20.0, 20.0]]).map(|quad| quad.rect), Some([[0.0, 0.0], [10.0, 20.0]]));
}

/// A page of cards in a card, with alerts in one, is drawn whole, down to what it ends with.
#[test]
fn cards_in_cards_are_drawn_whole() {
    let alert = |n| view::alert(view::text("The soil is dry")).title(view::text(format!("Bed {n}"))).build();
    let alerts = (0..5).fold(view::column(), |column, n| column.child(alert(n)));
    let section = view::card().header(view::text("Alerts")).body(alerts).build();
    let page = view::column().child(section).row(|row| row.button("Water all", ()).button("Later", ()));
    let view = Layout::new(&document(view::card().header(view::text("Garden")).body(page).build()), SHELL);
    let view = drawn(&view, None);
    assert!(!view.cut());
    assert!(view.targets().len() == 2 && view.targets().iter().all(|(_, shown)| shown.is_some()));
}

/// A clear panel draws all but its own surface, and what is on it is what covers it.
#[test]
fn a_clear_panel_is_what_stands_on_it() {
    let card = view::card().header(view::text("Garden")).body(view::button("Water", ())).build();
    let layout = laid_out(&document(view::column().padding(1.0).child(card)));
    let [all, clear] = [layout.clone(), layout.clone().clear()].map(|layout| drawn(&layout, None));
    let [all, clear] = [&all, &clear].map(|view| &view.levels()[0]);
    assert!(all.solid.ends_with(&clear.solid) && all.ink.ends_with(&clear.ink));
    let grounds =
        |level: &Level| level.solid.iter().chain(&level.ink).filter(|quad| quad.color == Role::Panel.color()).count();
    assert_eq!([grounds(all), grounds(clear)].map(|count| count > 0), [true, false]);
    assert_eq!(clear.covers().next(), Some(item(&layout, "Garden").parent.map(|at| layout.items[at].rect).unwrap()));
}

/// What moves is told of a level, and how, in the order it is drawn: it alone, and only if
/// all of it shows, wherever it goes, and no more than so many.
#[test]
fn what_moves_is_told() {
    let page = || {
        let page = view::column::<()>().text("Seeds").child(view::spinner()).child(view::progress(Some(0.4)));
        page.child(view::progress(None)).child(view::switch("Heater", true, |_| ()))
    };
    let layout = laid_out(&document(page()));
    let (view, switch) = (drawn(&layout, None), item(&layout, "Heater").parent.unwrap());
    let Level { solid, ink, moving, .. } = level(&view);
    let motions: Vec<_> = moving.iter().map(|moving| moving.motion).collect();
    assert_eq!(motions, [Motion::Turns, Motion::Swings, Motion::Goes(layout.items[switch].node.unwrap())]);
    let quads = |n: usize| (&solid[moving[n].solid.clone()], &ink[moving[n].ink.clone()]);
    let [(none, [icon]), (stretch, ends), (knob, round)] = [0, 1, 2].map(quads) else { panic!("{moving:?}") };
    assert!(none.is_empty() && icon.uv == crate::Icon::CircleOpen.uv());
    assert_eq!([stretch.len() + ends.len(), knob.len() + round.len()], [PILL; 2]);
    // It rests in the middle.
    let middle = (stretch[0].rect[0][0] + stretch[0].rect[1][0]) / 2.0;
    let [first, ..] = ends else { panic!("no ends") };
    assert!(near(middle, WIDTH / 2.0) && near(first.rect[0][0], moving[1].left), "{moving:?}");
    let movers = |page: s4_rui::NodeBuilder<()>| {
        let view = drawn(&laid_out(&document(page)), None);
        view.levels().iter().map(|level| level.moving.len()).collect::<Vec<_>>()
    };
    let (low, narrow) = (view::scroll().height_units(0.5), view::scroll().width_units(0.5));
    assert_eq!([low, narrow].map(|scroll| movers(page().child(scroll.child(view::spinner())))), [[3]; 2]);
    // Of the switch only the track is cut, and not the knob.
    assert_eq!(
        movers(view::column().child(view::scroll().height_units(1.42).child(view::switch("a", true, |_| ())))),
        [0]
    );
    // On all levels together, and on what is on top first.
    let row = |spinners| (0..spinners).fold(view::row(), |row, _| row.child(view::spinner()));
    let page = |rows| (0..rows).fold(view::column(), |column, _| column.child(row(12)));
    let dialog = |body| view::dialog().header(view::text("Seeds")).body(body).build();
    assert_eq!([5, 8].map(|rows| movers(page(rows))), [[60], [MOVERS]]);
    assert_eq!([5, 8].map(|rows| movers(page(rows).child(dialog(row(3))))), [[60, 3], [MOVERS - 3, 3]]);
}

/// The surface of the one chosen of those beside each other moves, under all their labels, and
/// the focus's ring does not.
#[test]
fn what_is_chosen_goes_over_under_the_labels() {
    let segmented = view::segmented(["Oak", "Pine", "Ash"], 2, |_| ());
    let tabs = view::tabs(vec!["Oak", "Pine", "Ash"], 2, view::text("Logs"), |_| ()).build();
    for page in [document(view::column().child(segmented)), document(view::column().child(tabs))] {
        let layout = Layout::new(&page, SHELL);
        let ash = around(&layout, "Ash");
        for focus in [None, ash.target(), around(&layout, "Oak").target()] {
            let view = drawn(&layout, focus);
            let Level { solid, ink, moving, .. } = level(&view);
            let [Moving { solid: middle, ink: ends, motion: Motion::Goes(_), left, .. }] = &moving[..] else {
                panic!("{moving:?}")
            };
            assert!(
                near(*left, ash.rect[0][0]) && ink[..ends.end].iter().all(|quad| is_corner(quad) || is_soft(quad)),
                "{moving:?}"
            );
            let mut quads = solid[middle.clone()].iter().chain(&ink[ends.clone()]);
            assert!(
                quads.clone().all(|quad| [Role::Chosen, Role::Accent].map(Role::color).contains(&quad.color)),
                "{focus:?}"
            );
            // Within the ring, if that is around it.
            let clear = if focus == ash.target() { inset(ash.rect, RING + RING_GAP) } else { ash.rect };
            assert!(quads.all(|quad| intersect(quad.rect, inset(clear, -0.01)) == quad.rect), "{focus:?}");
            let ringed = all(&view).iter().any(|quad| quad.color == Role::Focus.color());
            assert_eq!(ringed, focus.is_some());
        }
    }
    // Also the last, which may end a rounding past the end of all.
    for options in 2..20 {
        let last = view::segmented(vec!["a"; options], options as u32 - 1, |_| ());
        let view = drawn(&laid_out(&document(view::column().child(last))), None);
        let [last] = &level(&view).moving[..] else { panic!("{options}") };
        assert!((0.0..0.01).contains(&last.right), "{options}: {last:?}");
    }
    // With any other motion it is drawn where it is, and stays there.
    let mut layout = laid_out(&document(view::column().child(view::segmented(["Oak", "Ash"], 1, |_| ()))));
    let (ash, chosen) = (item(&layout, "Ash").parent.unwrap(), drawn(&layout, None));
    for motion in [None, Some(Motion::Turns), layout.items[0].node.map(Motion::Goes)] {
        layout.items[ash].motion = motion;
        let view = drawn(&layout, None);
        assert_eq!((fills(&view), all(&view).len()), (fills(&chosen), all(&chosen).len()), "{motion:?}");
        assert!(level(&view).moving.is_empty(), "{motion:?}");
    }
}

/// No more than `max_quads` are made, whatever a document holds, and the view says
/// it was cut; an item that does not fit is left out whole: a button shows with
/// its label, or not at all, and is a target only if it shows.
#[test]
fn the_quads_are_capped() {
    let most = 2 * 40 * 12 + 64;
    assert_eq!(max_quads(VIEWPORT), most + PILL_QUADS);
    let mut layout = laid_out(&document((0..12).fold(view::column(), |column, _| column.text("i".repeat(200)))));
    assert_eq!(layout.max_quads, max_quads(VIEWPORT));
    layout.max_quads = 500 + PILL_QUADS;
    let view = drawn(&layout, None);
    assert_eq!(all(&view).len(), 500);
    assert!(view.cut());
    assert_in_panel(&view);

    let label = "abcdefghijklmnopqrstuvwxyzabcdefghij";
    let buttons = (0..6).fold(view::column(), |column, _| column.button(label, ()));
    let mut layout = laid_out(&document(buttons));
    assert!(!drawn(&layout, None).cut());
    layout.max_quads = 200 + PILL_QUADS;
    let view = drawn(&layout, None);
    assert!(view.cut());
    let shown = view.targets().iter().filter(|(_, shown)| shown.is_some()).count();
    let fills = level(&view).solid.iter().filter(|quad| quad.color == Role::Raised.color()).count();
    assert!(0 < shown && shown < 6 && shown == fills, "{shown} {fills}");
    let shaded = level(&view).ink.iter().filter(|quad| is_soft(quad)).count();
    assert_eq!(all(&view).len(), SURFACE + shaded + shown * (RIMMED + label.len()));
    let targets = |y: u32| view.target([WIDTH / 2.0, y as f32]);
    let mut pressed: Vec<_> = (0..VIEWPORT.pixel_height).filter_map(targets).collect();
    pressed.dedup();
    assert_eq!(pressed.len(), shown);

    // What moves in what is left out is not told of either.
    let switches = (0..12).fold(view::column(), |column, _| column.child(view::switch(label, true, |_| ())));
    let mut layout = laid_out(&document(switches));
    // More of them than a switch has quads, so that one is cut at each, after its knob too.
    for most in 200..260 {
        layout.max_quads = most + PILL_QUADS;
        let view = drawn(&layout, None);
        let shown = view.targets().iter().filter(|(_, shown)| shown.is_some()).count();
        assert!(0 < shown && shown < 12 && level(&view).moving.len() == shown, "{most}: {shown}");
    }
}

/// The surface of the one chosen is drawn whole or not at all, and not once the view is full.
#[test]
fn what_is_chosen_is_drawn_whole_or_not_at_all() {
    let pill = |view: &View| {
        let chosen = |quad: &&Quad| [Role::Chosen, Role::Accent].map(Role::color).contains(&quad.color);
        (all(view).iter().filter(chosen).count(), level(view).moving.len())
    };
    let segmented = || view::segmented(["Oak", "Pine", "Ash"], 2, |_| ());
    let mut layout = laid_out(&document(view::column().child(segmented())));
    let whole = pill(&drawn(&layout, None));
    let pills = (0..60).map(|most| {
        layout.max_quads = most + PILL_QUADS;
        pill(&drawn(&layout, None))
    });
    let pills: Vec<_> = pills.collect();
    assert!(pills.is_sorted() && pills.iter().all(|&pill| pill == (0, 0) || pill == whole), "{pills:?}");
    assert!(pills.contains(&(0, 0)) && pills.contains(&whole));

    // Full of cards in cards, there is room left for less than one more of them.
    let card = |body: Node<()>| view::card().body(body).build().padding(0.5).grow(1.0);
    let cards = |count| (0..count).fold(segmented().into(), |body: Node<()>, _| card(body).into());
    let of = |count| drawn(&laid_out(&document(cards(count))), None);
    assert_eq!(pill(&of(1)), whole);
    let full = of(12);
    assert!(full.cut());
    assert_eq!(pill(&full), (0, 0));
}

/// The app's focus, on a full document, is a target if it names one: on a list,
/// its selected row, or else its first, where the focus enters it.
#[test]
fn the_app_s_focus_is_a_target() {
    let items = || ["Mercury", "Venus"].map(ListItem::new).to_vec();
    let mut document = document(
        view::column()
            .button("A", ())
            .button("B", ())
            .child(view::list(items(), |_| ()).selected(1).build())
            .child(view::list(items(), |_| ()).build()),
    );
    let layout = laid_out(&document);
    let focus = |document: &Document| {
        let mut kept = Kept::default();
        laid_out(document).draw(&mut kept);
        kept.focus()
    };
    let b = around(&layout, "B").node;
    assert_eq!(focus(&document), None);
    document.focus = b;
    assert_eq!(focus(&document), b.map(whole));
    let lists: Vec<_> = layout.items.iter().filter(|item| item.what == What::Scroll).map(|item| item.node).collect();
    let [Some(selected), Some(first)] = lists[..] else { panic!("{lists:?}") };
    document.focus = Some(selected);
    assert_eq!(focus(&document), Some(row(selected, 1)));
    document.focus = Some(first);
    assert_eq!(focus(&document), Some(row(first, 0)));
    document.focus = Some(document.root.id);
    assert_eq!(focus(&document), None);
    // A list is a group, and so entered alone, though it is in a composite and says none.
    let list = &mut document.root.children[2];
    let (zone, inner) = (list.interaction.navigation.take(), list.clone());
    (list.id, list.kind, list.children) = (99, document.root.kind.clone(), vec![inner]);
    list.interaction.navigation = zone;
    assert_eq!(laid_out(&document).press(row(selected, 1)).unwrap().group, selected);
    let has = |target| layout.press(target).is_some();
    assert!(has(row(selected, 1)) && has(row(first, 0)) && !has(row(first, 2)) && !has(whole(first)));
}

/// In a scroll, a row's texts shrink across, so that they wrap.
#[test]
fn text_in_a_row_in_a_scroll_wraps() {
    let long = "The quick brown fox jumps over the lazy dog. ".repeat(6);
    let layout = laid_out(&document(view::scroll().row(|row| row.text("Label:").text(long.trim())).button("OK", ())));
    let [[_, top], [right, bottom]] = rect_of(&layout, long.trim());
    assert!(right <= WIDTH && bottom - top > 2.0 * LINE, "{right} {top} {bottom}");
    assert_eq!(around(&layout, "OK").rect[0][1], bottom);
}

/// With no document, only the panel shows.
#[test]
fn no_document_shows_the_panel() {
    let view = drawn(&Layout::empty(VIEWPORT), None);
    assert_eq!((fills(&view), all(&view).len(), view.cut()), (vec![Role::Panel.color()], SURFACE, false));
}

/// An empty viewport is an empty layout.
#[test]
fn an_empty_viewport_shows_nothing() {
    let document = document(view::column().text("x"));
    for viewport in [
        Viewport { columns: 0, ..VIEWPORT },
        Viewport { rows: 0, ..VIEWPORT },
        Viewport { pixel_width: 0, ..VIEWPORT },
        Viewport { pixel_height: 0, ..VIEWPORT },
    ] {
        let view = Layout::new(&document, viewport).draw(&mut Kept::default());
        assert!(all(&view).is_empty() && view.target([0.0; 2]).is_none());
    }
}

/// A text is cut to what a panel of its viewport could ever show, and ends with
/// `…`; the view says it was cut.
#[test]
fn a_text_is_cut_to_what_a_panel_shows() {
    let layout = laid_out(&document(view::column().text("é".repeat(100_000))));
    let cells = (VIEWPORT.columns * VIEWPORT.rows) as usize;
    let text = &layout.items.iter().find_map(|item| item.what.text()).unwrap().text;
    assert_eq!(text.chars().count(), CHARS_PER_CELL * cells + 1);
    assert!(text.ends_with("é…"));
    assert!(drawn(&layout, None).cut());
    assert!(!drawn(&laid_out(&document(view::column().text("é"))), None).cut());
}

/// What is past an edge of where it has room is left out if no scroll brings it, as none does
/// sideways, and the view says so; but not of empty space, as around the label of a button with no
/// surface.
#[test]
fn what_has_no_room_is_left_out() {
    let cut = |page: s4_rui::NodeBuilder<()>| shown(page).2.cut();
    let column = |count| more_lines(view::column(), count);
    assert!(cut(column(13)) && !cut(column(12)));
    let row = || (0..12).fold(view::row(), |row, n| row.button(format!("Bed {n}"), ()));
    assert!(cut(row()) && cut(view::scroll().child(row())) && !cut(row().wrap()));
    assert!(!cut(view::scroll().child(column(13))) && !cut(column(11).padding(1.0)));
    // Past the first edge, up and aside.
    assert!(cut(column(13).justify(MainAlign::End)) && cut(row().justify(MainAlign::End)));
    let ghost = || view::button("Undo", ()).variant(ButtonVariant::Ghost);
    assert!(!cut(column(10).padding(0.25).child(ghost())) && cut(column(11).padding(0.25).child(ghost())));
}

/// What a box cuts, or brings past the edge, is left out too:
/// - a text past its own box, as high as its row, or past a card of a set height, but not one under
///   an empty box that is too wide;
/// - a text at the end or in the middle of a box that is too wide, but not one at its start, nor
///   one wider than its box, which starts where that does;
/// - what is too wide for a scroll;
/// - what opens from inside a scroll and is too high for the panel, but not what is only wider than
///   the scroll.
#[test]
fn what_goes_on_past_a_box_is_left_out() {
    let cut = |page: s4_rui::NodeBuilder<()>| shown(page).2.cut();
    let text = |lines| view::text(vec!["Beans"; lines].join("\n"));
    assert!(cut(view::row().child(text(13))) && !cut(view::row().child(text(12))));
    let card = |high: f64| view::card().body(text(5)).build().height_units(high);
    assert!(cut(view::column().child(card(4.0))) && !cut(view::column().child(card(9.0))));
    let aligned = |align, wide: f64| view::text("Beans").align(align).width_units(wide);
    for (align, wide, lost) in [
        (CrossAlign::Start, 60.0, false),
        (CrossAlign::End, 60.0, true),
        (CrossAlign::Center, 100.0, true),
        (CrossAlign::Center, 0.5, false),
    ] {
        assert_eq!(cut(view::column().child(aligned(align, wide))), lost, "{align:?} in {wide}");
        let scroll = view::scroll().child(view::column().child(aligned(align, wide)));
        assert_eq!(cut(view::column().child(scroll)), lost, "{align:?} in {wide}, in a scroll");
    }
    let empty = view::column().build().width_units(90.0);
    assert!(!cut(view::column().child(empty).text("Beans")));
    let scroll = |buttons| {
        let row = (0..buttons).fold(view::row(), |row, n| row.button(format!("Bed {n}"), ()));
        view::row().child(view::scroll().child(row).build().width_units(20.0))
    };
    assert!(cut(scroll(5)) && !cut(scroll(2)));
    let opened = |count| {
        let content = more_lines(view::column().width_units(24.0), count);
        let popover = view::popover(view::button("Beds", ())).content(content).on_dismiss(());
        view::row().child(more_lines(view::scroll().child(popover.build()), 20).build().width_units(20.0))
    };
    assert!(cut(opened(13)) && !cut(opened(5)));
}

/// All the texts of a layout are cut to `MAX_TEXT` bytes, in the tree's order: a
/// long article loses its end, and the rest lays out.
#[test]
fn a_long_article_loses_its_end() {
    let paragraph = "lorem ipsum dolor sit amet ".repeat(38);
    let count = MAX_TEXT / paragraph.len() + 40;
    let article = (0..count).fold(view::scroll(), |scroll, _| scroll.text(paragraph.as_str()));
    let layout = laid_out(&document(article));
    let texts: Vec<_> =
        layout.items.iter().filter_map(|item| item.what.text()).map(|text| text.text.as_str()).collect();
    let whole = texts.iter().take_while(|text| **text == paragraph).count();
    assert_eq!(whole, MAX_TEXT / paragraph.len());
    assert!(texts[whole..].iter().all(|text| text.ends_with('…')));
    assert_eq!(layout.starved, 0);
    assert!(drawn(&layout, None).cut());
}

/// `depth` rows and columns in turn, each with `text` and the next, wrapping or
/// growing as asked: what makes taffy alone take time exponential in the depth.
fn deep(depth: u64, wrap: bool, grow: bool, text: &str) -> WidgetInstance {
    chain(depth, wrap, grow, text, self::text(1000, text))
}

/// `deep`'s chain, with `innermost` at its bottom.
fn chain(depth: u64, wrap: bool, grow: bool, text: &str, innermost: WidgetInstance) -> WidgetInstance {
    (1..depth).rev().fold(innermost, |inner, level| {
        let mut node = WidgetInstance::leaf(level, kind(if level % 2 == 0 { "s4.row" } else { "s4.column" }));
        node.layout.wrap = wrap;
        node.layout.grow = FiniteF64::new(if grow { 1.0 } else { 0.0 }).unwrap();
        node.children.extend([self::text(2000 + level, text), inner]);
        node
    })
}

/// A column of a text, an empty one and a row, each as long, padded, spaced and
/// growing as S4 allows.
fn huge() -> WidgetInstance {
    let mut root = WidgetInstance::leaf(1, kind("s4.column"));
    let most = FiniteF64::new(1_000_000.0).unwrap();
    for (mut child, id) in [text(0, "wide"), text(0, ""), WidgetInstance::leaf(0, kind("s4.row"))].into_iter().zip(2..)
    {
        child.id = id;
        (child.layout.width, child.layout.height) = (Length::Units(most), Length::Units(most));
        (child.layout.gap, child.layout.padding.left, child.layout.grow) = (most, most, most);
        root.children.push(child);
    }
    root
}

/// A scroll of 400 rows of 4 texts: 2001 nodes.
fn wide() -> WidgetInstance {
    let mut root = WidgetInstance::leaf(1, kind("s4.scroll"));
    root.children.extend((0..400u64).map(|row| {
        let mut node = WidgetInstance::leaf(10 + row * 10, kind("s4.row"));
        node.children.extend((1..5).map(|cell| text(10 + row * 10 + cell, &format!("cell {row}.{cell}"))));
        node
    }));
    root
}

/// A wrapping row of `count` empty texts.
fn flat(count: u64) -> WidgetInstance {
    let mut root = WidgetInstance::leaf(1, kind("s4.row"));
    root.layout.wrap = true;
    root.children.extend((2..2 + count).map(|id| text(id, "")));
    root
}

/// A scroll of `count` boxes 0 high, each holding a button as wide as the shell's panel
/// and three times as high: each is drawn over the last, and scrolled by a panel, none has
/// a corner where it shows.
fn stacked(count: u64) -> WidgetInstance {
    let mut root = WidgetInstance::leaf(1, kind("s4.scroll"));
    root.children.extend((0..count).map(|n| {
        let mut button = WidgetInstance::leaf(10 + 2 * n + 1, kind("s4.button"));
        button.props.insert("label".into(), Value::Text(String::new()));
        let [columns, rows] = [SHELL.columns, 3 * SHELL.rows].map(|units| FiniteF64::new(units.into()).unwrap());
        (button.layout.width, button.layout.height) = (Length::Units(columns), Length::Units(rows));
        let mut flat = WidgetInstance::leaf(10 + 2 * n, kind("s4.column"));
        flat.layout.height = Length::Units(FiniteF64::new(0.0).unwrap());
        flat.children.push(button);
        flat
    }));
    root
}

/// `stacked`, of as many boxes that each hold a panel full of large text.
fn inked(count: u64) -> WidgetInstance {
    let mut root = stacked(count);
    let line = "W".repeat(30) + "\n";
    for flat in &mut root.children {
        let mut heading = text(flat.children[0].id, &line.repeat(20));
        heading.slot = Some(Identifier::new("header").unwrap());
        flat.children = vec![heading];
    }
    root
}

/// The area `view`'s ink covers, in all, and that of its solid quads, in the panels of
/// `viewport` they fill.
fn panels_covered(view: &View, viewport: Viewport) -> [f32; 2] {
    let area = |Quad { rect: [[left, top], [right, bottom]], .. }: &Quad| (right - left) * (bottom - top);
    let panel = viewport.pixel_width as f32 * viewport.pixel_height as f32;
    [&level(view).ink, &level(view).solid].map(|quads| quads.iter().map(area).sum::<f32>() / panel)
}

/// `deep`'s chain, growing, over a row of `count` short texts: many items, each
/// asked many sizes.
fn over_wide(depth: u64, count: u64) -> WidgetInstance {
    let mut row = WidgetInstance::leaf(5000, kind("s4.row"));
    row.layout.grow = FiniteF64::new(1.0).unwrap();
    row.children.extend((5001..5001 + count).map(|id| text(id, "ab cd")));
    chain(depth, false, true, "x y", row)
}

/// The work of laying a document out is bounded however it is shaped: no node
/// is laid out more than `MAX_LAYOUTS` times, the layout no more than
/// `TREE_LAYOUTS` allow, and no more than `MAX_MEASURED` bytes are measured. Of the
/// documents S4 commits, these starve: trees of rows and columns 32 deep that wrap,
/// with long text, or that both wrap and grow; and thousands of items each asked many sizes. Drawn, no document
/// makes more than `max_quads`, nor inks more than `MAX_PANELS_INKED` times the panel,
/// nor fills more than `MAX_PANELS_FILLED`: a stack of buttons that fill it is cut, and so
/// is one of large text.
#[test]
fn hostile_documents_are_bounded() {
    let long = "lorem ipsum dolor sit amet ".repeat(40);
    let mut beside = deep(32, true, true, &long);
    beside.children.extend((5000..9000).map(|id| text(id, "x")));
    // Whether each starves in the small panel, and in the shell's.
    let documents = [
        (huge(), [false, false]),
        (wide(), [false, false]),
        (flat(4000), [false, false]),
        (deep(30, false, false, "x"), [false, false]),
        (deep(32, false, true, "x y"), [false, false]),
        (deep(32, false, true, &long), [false, false]),
        (deep(32, true, false, &long), [true, true]),
        (deep(32, true, true, "x y"), [true, true]),
        (deep(32, true, true, &long), [true, true]),
        (over_wide(2, 3900), [false, false]),
        (over_wide(12, 3900), [false, true]),
        (beside, [true, true]),
        (stacked(1000), [false, false]),
        (inked(20), [false, false]),
    ];
    for (root, starves) in documents {
        let document = committed(root);
        for (viewport, starves) in [VIEWPORT, SHELL].into_iter().zip(starves) {
            let (layout, Work { layouts, measured }) = Layout::with_work(&document, viewport, &Kept::default());
            let most = (layout.items.len() * LAYOUTS_PER_ITEM).clamp(TREE_LAYOUTS.start, TREE_LAYOUTS.end);
            assert!(layouts <= most && measured <= MAX_MEASURED, "{layouts} layouts, {measured} bytes");
            assert_eq!(
                layout.starved > 0,
                starves,
                "{} items, {layouts} layouts, {measured} bytes",
                layout.items.len()
            );
            assert!(layout.items.iter().filter(|item| item.starved).all(|item| visible(item.rect).is_none()));
            let view = layout.draw(&mut Kept::default());
            assert!(all(&view).len() <= max_quads(viewport));
            let [inked, filled] = panels_covered(&view, viewport);
            assert!(inked <= MAX_PANELS_INKED && filled <= MAX_PANELS_FILLED, "{inked} {filled}");
        }
    }
    let covered = |root: WidgetInstance, scrolled| {
        let (node, layout) = (root.id, Layout::new(&committed(root), SHELL));
        let mut kept = Kept::default();
        kept.scrolls.insert(node, Scrolled { past: scrolled, ..Scrolled::default() });
        let view = layout.draw(&mut kept);
        assert!(view.cut());
        assert!(view.targets().iter().any(|(at, shown)| at.node == node && shown.is_some()), "it still scrolls");
        panels_covered(&view, SHELL)
    };
    let ([_, filled], [inked, _]) = (covered(stacked(1000), SHELL.pixel_height.into()), covered(inked(20), 0.0));
    assert!(filled > MAX_PANELS_FILLED - 1.0 && inked > MAX_PANELS_INKED - PANELS_OF_PILLS - 0.1, "{filled} {inked}");
}

/// A panel full of text, and buttons, one focused, is not cut for the area it
/// covers.
#[test]
fn a_full_panel_is_drawn_whole() {
    let line = "Wm".repeat(SHELL.columns as usize / 2);
    // Each takes two lines, as the buttons do.
    let texts = (0..SHELL.rows / 2 - 1).fold(view::column(), |column, _| column.text(line.as_str()));
    let buttons = (0..8).fold(view::row(), |row, n| row.button(format!("button {n}"), ()));
    let layout = Layout::new(&document(texts.child(buttons)), SHELL);
    let button = layout.items.iter().find_map(Item::target);
    let view = drawn(&layout, button);
    let [inked, filled] = panels_covered(&view, SHELL);
    assert!(!view.cut() && inked < MAX_PANELS_INKED / 2.0 && filled < MAX_PANELS_FILLED / 2.0, "{inked} {filled}");
}

/// Nor is one full of small buttons for the quads they take, or their round ends' ink,
/// nor one of a list as long as a document holds for the layouts it takes.
#[test]
fn many_buttons_and_rows_are_drawn_whole() {
    let line = |_| (0..14).fold(view::row(), |row, _| row.button("ab", ()));
    let buttons = (0..14).map(line).fold(view::column(), |column, row| column.child(row));
    let view = Layout::new(&document(buttons), SHELL).draw(&mut Kept::default());
    assert!(!view.cut() && view.targets().iter().all(|(_, shown)| shown.is_some()));
    let rows: Vec<_> = (0..4000).map(|row| ListItem::new(format!("row {row}"))).collect();
    let list = Layout::new(&document(view::list(rows, |_| ()).selected(3999).build()), SHELL);
    assert_eq!((list.cut, list.starved), (0, 0));
}

/// Short text in rows and columns 30 deep all shows, in a panel large enough.
#[test]
fn deep_short_text_all_shows() {
    let viewport = Viewport { columns: 400, rows: 100, pixel_width: 6400, pixel_height: 3100 };
    let layout = Layout::new(&committed(deep(30, false, false, "x")), viewport);
    assert_eq!(layout.starved, 0);
    assert_eq!(all(&drawn(&layout, None)).len(), SURFACE + 30);
}

/// A document S4 would not commit still lays out, bounded: kinds it does not know,
/// trees deeper than it allows, and more nodes.
#[test]
fn uncommitted_documents_do_not_panic() {
    let mut root = WidgetInstance::leaf(1, kind("s4.not-a-widget"));
    root.props.insert("label".into(), Value::Text("odd".into()));
    root.children.push((3..200).fold(text(2, "deep"), |chain, id| {
        let mut node = WidgetInstance::leaf(id, kind("s4.column"));
        node.children.push(chain);
        node
    }));
    let raw = |root| Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
    root.children.push(text(1000, "after"));
    let layout = laid_out(&raw(Box::new(root.clone())));
    // Only what is too deep is left out: what comes after it is laid out.
    assert!(layout.cut == 1 && layout.items.len() < 100 && rect_of(&layout, "after")[0][1] > 0.0);
    root.children.extend((1001..1001 + MAX_ITEMS as u64).map(|id| text(id, "many")));
    let layout = laid_out(&raw(Box::new(root)));
    assert_eq!(layout.items.len(), MAX_ITEMS);
    let view = drawn(&layout, None);
    assert_in_panel(&view);
    assert!(view.cut() && level(&view).ink.iter().any(|quad| quad.color == Role::Faint.color()));
}

/// A text with a height of its own is as high as it says, in a scroll that measures what
/// is in it; and one in more lines than it could be has the height of those it is in.
#[test]
fn a_text_s_height_is_its_own() {
    let mut sized = text(3, &"lorem ipsum dolor sit amet ".repeat(4));
    sized.layout.height = Length::Units(FiniteF64::new(1.25).unwrap());
    sized.layout.grow = FiniteF64::new(2.0).unwrap();
    let mut scroll = WidgetInstance::leaf(2, kind("s4.scroll"));
    scroll.children.push(sized);
    let mut root = WidgetInstance::leaf(1, kind("s4.column"));
    root.children.push(scroll);
    let layout = laid_out(&committed(root));
    assert_eq!(layout.items[1].rect, [[0.0, 0.0], [WIDTH, 1.25 * LINE]]);
    let narrow = view::button("Settings a b c", ()).build().width_units(3.0);
    let layout = laid_out(&document(view::column().child(narrow)));
    let (button, label) = (around(&layout, "Settings a b c").rect, item(&layout, "Settings a b c"));
    let lines = label.what.text().unwrap().lines.len() as f32;
    assert!(lines > 1.0 && near(label.rect[1][1] - label.rect[0][1], lines * LINE), "{label:?}");
    assert!(near(button[1][1] - button[0][1], (lines + 1.0) * LINE), "{button:?}");
}

/// The metrics are a viewport's: a `ch` across and a line down, the em a line's.
#[test]
fn the_metrics_are_the_viewport_s() {
    let metrics = Metrics::new(VIEWPORT).unwrap();
    assert_eq!([metrics.ch, metrics.line], [16.0, LINE]);
    assert!(near(metrics.em, EM) && near(metrics.em * LINE_HEIGHT, LINE));
}

/// What an app's view of what `root` makes sends a shell that speaks S4's spatial
/// extension, committed.
fn spatial_document(root: impl Fn() -> Node<()> + 'static) -> Document {
    struct Shows<F>(F);
    impl<F: Fn() -> Node<()> + 'static> s4_rui::App for Shows<F> {
        type Message = ();
        fn view(&self, _context: &s4_rui::ViewContext) -> s4_rui::View<()> {
            s4_rui::View::new((self.0)())
        }
        fn update(&mut self, (): (), _cx: &mut s4_rui::Cx<()>) {}
    }
    let mut runtime = s4_rui::Runtime::new(Shows(root));
    let flows = vec![spatial::pose_flow()];
    runtime.set_capabilities(&Capabilities {
        extensions: spatial::widget_types().to_vec(),
        flows,
        ..Default::default()
    });
    let root = Box::new(runtime.document());
    let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
    let mut store = DocumentStore::with_extensions(Limits::default(), spatial::widget_types().to_vec());
    store.adopt(document).unwrap();
    store.document().unwrap().clone()
}

/// The test's volume `n`, of a box.
fn volume(n: u64) -> s4_rui::spatial::Volume<()> {
    let id = Id::root("panels").key(n);
    s4_rui::spatial::volume_at(id, [1.0; 3]).cuboid(s4_rui::spatial::cuboid_at(id.child("box"), [1.0; 3], 0))
}

fn volume_node(n: u64) -> NodeId {
    Id::root("panels").key(n).as_raw()
}

/// A volume is a box of its width and height, in `ch` and lines or parts of its
/// parent's, which draws nothing, nor do its boxes. Its rect shows whole.
#[test]
fn a_volume_is_a_rect_of_its_size_that_draws_nothing() {
    let document = spatial_document(|| {
        let column = view::column().text("top").child(volume(0).width_units(10.0).height_units(4.0));
        column.child(volume(1).width_fraction(0.5).height_fraction(0.25)).into()
    });
    let view = drawn(&laid_out(&document), None);
    let below = 5.0 * LINE;
    let rects = [[[0.0, LINE], [160.0, below]], [[0.0, below], [WIDTH / 2.0, below + HEIGHT / 4.0]]];
    assert_eq!(view.volumes(), [(volume_node(0), rects[0]), (volume_node(1), rects[1])]);
    // The panel, and the glyphs of "top".
    assert_eq!(all(&view).len(), SURFACE + "top".len());
    assert!(!view.cut() && view.targets().is_empty());
}

/// A volume shows whole in a panel that is narrower than it, as high as it was, and takes two thirds of
/// the panel at most with anything beside it in a row: 40 columns by 14 lines, in 600 pixels.
#[test]
fn a_volume_is_narrower_where_there_is_less_room() {
    fn wide(n: u64) -> s4_rui::spatial::Volume<()> {
        volume(n).width_units(40.0).height_units(14.0)
    }
    fn small() -> Node<()> {
        volume(0).width_units(10.0).height_units(14.0).build()
    }
    const LONG: &str = "Beans climb, peas climb, and marrows creep along the ground beside them. ";
    let pages: [(fn() -> Node<()>, _); 12] = [
        (|| view::column().child(wide(0)).into(), 600.0),
        (|| view::row().child(wide(0)).into(), 600.0),
        (|| view::row().text(LONG).child(wide(0)).into(), 400.0),
        (|| view::row().text(LONG).child(small()).into(), 162.0),
        (|| view::row().text(LONG).child(volume(0).width_fraction(1.0).height_units(14.0)).into(), 400.0),
        // As wide as it is to be in a row that is only as wide as what is in it, and with a padding.
        (|| view::row().row(|row| row.text("Peas").child(small())).text("Beans").into(), 162.0),
        (|| view::row().text("Peas").child(small().padding(1.0)).into(), 162.0),
        // One that grows takes all there is, or its two thirds.
        (|| view::row().child(small().grow(1.0)).into(), 600.0),
        (|| view::row().text("Peas").child(small().grow(1.0)).into(), 400.0),
        (|| view::row().child(wide(0)).child(wide(1)).into(), 300.0),
        (|| view::row().wrap().text("Peas").child(wide(0)).into(), 600.0),
        // In a column of its own, beside others.
        (|| view::row().button("Peas", ()).column(|column| column.child(wide(0)).text("Below")).into(), 482.0),
    ];
    for (i, (page, width)) in pages.into_iter().enumerate() {
        let viewport = Viewport { columns: 37, rows: 20, pixel_width: 600, pixel_height: 620 };
        let view = drawn(&Layout::new(&spatial_document(page), viewport), None);
        assert!(!view.cut() && !view.volumes().is_empty(), "{i}: {:?}", view.volumes());
        for (_, [from, to]) in view.volumes() {
            assert!((to[0] - from[0] - width).abs() < 1.0, "{i}: {from:?} to {to:?}");
            assert!(to[0] <= 601.0 && (to[1] - from[1] - 14.0 * LINE).abs() < 1.0, "{i}: {from:?} to {to:?}");
        }
    }
}

/// Beside more buttons than there is room for, a volume still shows, as wide as two lines are high,
/// whether its width is its own or a part of the row's.
#[test]
fn a_volume_shows_in_a_row_that_is_too_full() {
    for part in [false, true] {
        let page = move || {
            let volume = if part { volume(0).width_fraction(0.5) } else { volume(0).width_units(10.0) };
            let row = view::row().child(volume.height_units(4.0));
            (0..9).fold(row, |row, _| row.button("Water the beans", ())).into()
        };
        let view = drawn(&laid_out(&spatial_document(page)), None);
        assert_eq!(view.volumes(), [(volume_node(0), [[0.0; 2], [2.0 * LINE, 4.0 * LINE]])]);
    }
}

/// A volume that is a part of what is only as wide as what is in it has no width there, and the view
/// says so, unless the volume is in a row, where it is as wide as two lines are high.
#[test]
fn a_volume_that_is_a_part_of_nothing_is_told() {
    fn half() -> s4_rui::spatial::Volume<()> {
        volume(0).width_fraction(0.5).height_units(4.0)
    }
    let pages: [(fn() -> Node<()>, _); 2] = [
        (|| view::row().column(|column| column.child(half())).text("Peas").into(), None),
        (|| view::row().row(|row| row.child(half()).text("in")).text("out").into(), Some(2.0 * LINE)),
    ];
    for (page, width) in pages {
        let view = drawn(&laid_out(&spatial_document(page)), None);
        assert_eq!(view.volumes().first().map(|(_, [from, to])| to[0] - from[0]), width);
        assert_eq!(view.cut(), width.is_none());
    }
}

/// A volume beside a text shows whole however long the text is, and whatever the row's sums leave in
/// rounding: one narrower than each panel, and two wider.
#[test]
fn a_volume_beside_a_text_of_any_length_shows_whole() {
    for pixel_width in [600, 640, 1292] {
        let viewport = Viewport { columns: pixel_width / 16, rows: 27, pixel_width, pixel_height: 861 };
        for (times, wide) in (1..=30).flat_map(|times| [10, 84, 120].map(|wide| (times, wide))) {
            let page = move || {
                let volume = volume(0).width_units(f64::from(wide)).height_units(4.0);
                view::row().text("Beans climb, peas creep. ".repeat(times)).child(volume).into()
            };
            let view = drawn(&Layout::new(&spatial_document(page), viewport), None);
            let [(_, [_, [right, _]])] = view.volumes()[..] else {
                panic!("{wide} columns beside {times} in {pixel_width}");
            };
            assert!(right <= pixel_width as f32, "{wide} beside {times}: to {right}");
        }
    }
}

/// A volume's boxes may stand further out than a level, so one that any part of a level is
/// over isn't shown; nor is any under what is over all else.
#[test]
fn a_volume_under_a_level_does_not_show() {
    let row = || {
        let sized = |n| volume(n).width_units(8.0).height_units(4.0);
        view::row().child(sized(0)).child(view::text(" ").width_units(20.0)).child(sized(1))
    };
    let menu = || view::menu("Tools", vec![MenuItem::item("Plane")], |_| ());
    let layout = laid_out(&spatial_document(move || view::column().child(menu()).child(row()).into()));
    let mut kept = Kept::default();
    let opener = layout.draw(&mut kept).targets()[0].0;
    let view = redrawn(&layout, Some(opener), &mut kept);
    assert_eq!(view.volumes().len(), 2);
    layout.key(&view, &mut kept, Key::Enter);
    assert_eq!(layout.draw(&mut kept).volumes().iter().map(|(node, _)| *node).collect::<Vec<_>>(), [volume_node(1)]);
    // At the panel's left edge, clear of the dialog, which is over all else.
    let ask = || view::dialog().header(view::text("Sure?")).build().width_units(12.0);
    let page = move |asks: bool| {
        let page = view::column().child(volume(0).width_units(6.0).height_units(2.0));
        if asks { page.child(ask()) } else { page }.into()
    };
    let volumes = [false, true].map(|asks| {
        let view = drawn(&laid_out(&spatial_document(move || page(asks))), None);
        (view.levels().len(), view.volumes().len())
    });
    assert_eq!(volumes, [(1, 1), (2, 0)]);
}

/// What opens under a dialog is dimmed as the panel is, and none of it can be pressed.
#[test]
fn a_level_under_a_dialog_is_dimmed() {
    let open = view::popover(view::button("Tools", ())).content(view::button("Plane", ()));
    let page = view::column().child(open.build()).child(view::dialog().header(view::text("Sure?")).build());
    let (_, _, view) = shown(page);
    let [panel, open, over] = view.levels() else { panic!("{:?}", view.levels()) };
    let bright = |level: &Level| level.ink.iter().map(|quad| luminance(quad.color)).fold(0.0, f32::max);
    assert!(bright(panel) < 0.1 && bright(open) < 0.1 && bright(over) > 0.9);
    let shown: Vec<_> = view.targets().iter().map(|(_, shown)| shown.is_some()).collect();
    assert_eq!(shown, [false, false, false, true]);
}

/// A list newly shown is scrolled to with its selected row, whatever a select before it has.
#[test]
fn a_select_does_not_hide_a_list_s_row() {
    let select = view::select(["a", "b", "c"], 2, false, |_| ());
    let page = (0..20).fold(view::scroll().child(select), |page, n| page.text(format!("line {n}")));
    let (layout, _, view) = shown(page.child(planets(3)));
    let list = layout.items.iter().rev().find(|item| item.what == What::Scroll).unwrap().node.unwrap();
    assert!(view.shows(Target { node: list, part: crate::Part::Item(3) }), "{:?}", view.targets());
}

/// A volume that does not show whole has no rect: scrolled out, in part, or wider
/// than its panel.
#[test]
fn a_volume_that_does_not_show_whole_has_no_rect() {
    // 20 lines, then a volume of 4: the panel shows 12.
    // Scrolled out, or in part, it is not cut.
    let layout = laid_out(&spatial_document(|| lead(20).child(volume(0).width_units(10.0).height_units(4.0)).into()));
    let (node, mut kept) = (layout.items[0].node.unwrap(), Kept::default());
    let shown = |kept: &mut Kept| {
        let view = layout.draw(kept);
        assert!(!view.cut());
        view.volumes().to_vec()
    };
    assert_eq!(shown(&mut kept), []);
    scroll(&mut kept, node, 10.0 * LINE);
    assert_eq!(shown(&mut kept), []);
    scroll(&mut kept, node, 2.0 * LINE);
    let top = 8.0 * LINE;
    assert_eq!(shown(&mut kept), [(volume_node(0), [[0.0, top], [160.0, top + 4.0 * LINE]])]);
    // Cut by the panel, or empty, it is left out.
    // Under 10 lines of a column of 12, it keeps its 4, past the panel.
    let low = || {
        spatial_document(|| {
            let column = (0..10).fold(view::column(), |column, i| column.text(format!("line {i}")));
            column.child(volume(0).width_units(10.0).height_units(4.0)).into()
        })
    };
    // A fraction of a row's height, which is not definite.
    let empty = spatial_document(|| view::column().row(|row| row.child(volume(0).height_fraction(0.5))).into());
    for document in [low(), empty] {
        let view = drawn(&laid_out(&document), None);
        assert!(view.volumes().is_empty() && view.cut(), "{:?}", view.volumes());
    }
    let mut low = laid_out(&low());
    let volume = low.items.iter().find(|item| matches!(item.what, What::Volume(_))).unwrap();
    assert_eq!(volume.rect, [[0.0, 10.0 * LINE], [160.0, 14.0 * LINE]]);
    // Also by less than a pixel, as it shows nothing then; but not by what rounding leaves.
    for (past, shows) in [(0.5, false), (0.005, true)] {
        let volume = low.items.iter_mut().find(|item| matches!(item.what, What::Volume(_))).unwrap();
        volume.rect = [[0.0, 8.0 * LINE + past], [160.0, 12.0 * LINE + past]];
        let view = drawn(&low, None);
        assert_eq!((!view.volumes().is_empty(), view.cut()), (shows, !shows), "{past}");
    }
}
