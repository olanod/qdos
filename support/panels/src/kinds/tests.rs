use s4_protocol::{CrossAlign, Document, MainAlign, Route, Value};
use s4_rui::{Node, view};

use super::{looks::TITLE, *};
use crate::{measure, view::testing::*};

/// A column stacks its children and a row sets them across; a text is a line
/// high, a button two, its label in its middle.
#[test]
fn columns_stack_and_rows_go_across() {
    let layout = laid_out(&document(
        view::column().text("qdos demo").row(|row| row.button("OK", ()).text("12").button("+", ())),
    ));
    // A column stretches its children across.
    assert_eq!(rect_of(&layout, "qdos demo"), [[0.0, 0.0], [WIDTH, LINE]]);
    let (minus, label) = (around(&layout, "OK").rect, rect_of(&layout, "OK"));
    assert_eq!(minus[0], [0.0, LINE]);
    let wide = measure("OK") * EM + 2.0 * 2.0 * 16.0;
    assert!(near(minus[1][0], wide) && near(minus[1][1], LINE + ROW), "{minus:?}");
    for side in [0, 1] {
        assert!(near(label[0][side] - minus[0][side], minus[1][side] - label[1][side]), "{label:?} in {minus:?}");
    }
    let count = rect_of(&layout, "12");
    assert_eq!(count[0], [minus[1][0], LINE]);
    assert_eq!(around(&layout, "+").rect[0], [count[1][0], LINE]);
}

/// The rows of one that wraps are as far apart as what is in them, wherever the row is; what is in
/// a column is as many lines apart.
#[test]
fn a_row_that_wraps_reads_as_one() {
    let buttons = || (0..4).fold(view::row().wrap().gap(1.5), |row, n| row.button(format!("Choice {n}"), ()));
    let gap = 1.5 * CH;
    for page in [view::column().child(buttons()).into(), view::app_shell(buttons()).build()] {
        let layout = laid_out(&document(page));
        let [first, second, _, last] = [0, 1, 2, 3].map(|n| around(&layout, &format!("Choice {n}")).rect);
        assert_eq!((second[0][1], last[0][0]), (first[0][1], first[0][0]));
        assert!(near(second[0][0] - first[1][0], gap) && near(last[0][1] - first[1][1], gap), "{first:?} {last:?}");
    }
    let layout = laid_out(&document(view::column().gap(1.5).button("One", ()).button("Two", ())));
    let [one, two] = ["One", "Two"].map(|label| around(&layout, label).rect);
    assert!(near(two[0][1] - one[1][1], 1.5 * LINE));
}

/// Any other widget is a column of its kind, faint, its text, and what is in it.
#[test]
fn other_widgets_fall_back_to_a_column() {
    let bed = view::column().child_in("header", view::text("Kale")).unwrap().text("Sown in May");
    let beds = view::window_workspace().window(view::window("Beds", bed)).build();
    let layout = laid_out(&document(view::column().child(view::window_controls()).child(beds)));
    let texts: Vec<_> = layout
        .items
        .iter()
        .filter_map(|item| item.what.text())
        .map(|text| (text.text.as_str(), text.role, text.size))
        .collect();
    assert_eq!(
        texts,
        [
            ("window-controls", Role::Faint, SMALL * EM),
            ("window-workspace", Role::Faint, SMALL * EM),
            ("window", Role::Faint, SMALL * EM),
            ("Beds", Role::Text, EM),
            ("Kale", Role::Text, HEADING * EM),
            ("Sown in May", Role::Text, EM),
        ]
    );
    assert_in_panel(&drawn(&layout, None));
}

/// A node of a kind that isn't S4's says something to the shell: the rest is laid out as without it,
/// and it is not shown, be it the root.
#[test]
fn a_kind_that_is_not_s4_s_has_no_place() {
    let as_committed = |root: WidgetInstance| {
        let root = Box::new(root);
        // As S4 commits it, once both sides said that they speak the kind.
        laid_out(&Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None })
    };
    let page = |with: bool| {
        let mut children = vec![text(2, "above"), text(3, "below")];
        if with {
            let mut other = WidgetInstance::leaf(4, kind("garden.weather"));
            other.props.insert("label".into(), Value::Text("rain".into()));
            other.children.push(text(5, "in it"));
            children.insert(1, other);
        }
        let mut root = WidgetInstance::leaf(1, kind("s4.column"));
        root.layout.gap = 1.0.try_into().unwrap();
        root.children = children;
        as_committed(root)
    };
    let (with, without) = (page(true), page(false));
    assert_eq!(texts(&with), ["above", "below"]);
    assert_eq!(rect_of(&with, "below"), rect_of(&without, "below"));
    let nothing = as_committed(WidgetInstance::leaf(1, kind("garden.weather")));
    assert!(texts(&nothing).is_empty() && drawn(&nothing, None).targets().is_empty());
}

/// Text, a heading, and a widget not drawn as itself can be read.
#[test]
fn text_can_be_read() {
    let page = view::column().child_in("header", view::text("Seeds")).unwrap();
    assert_readable(page.text("text").field("Buy twine", |_| ()));
}

/// Each line of a text goes over the room it leaves, as its `align` says; there is none for a
/// line that fills it, nor for a text as wide as itself.
#[test]
fn a_text_s_lines_are_aligned() {
    let h_at = |align: Option<CrossAlign>, row: bool| -> Vec<f32> {
        let text = view::text::<()>("Ha\nHarvest\n");
        let text = align.into_iter().fold(text, |text, align| text.align(align));
        let page = if row { view::row().child(text) } else { view::column().child(text) };
        let view = drawn(&laid_out(&document(page)), None);
        let h = view.levels()[0].ink.iter().filter(|quad| near(quad.uv[1][0], h_uv()) && quad.uv != crate::ROUND);
        h.map(|quad| quad.rect[1][0]).collect()
    };
    let start = h_at(None, false);
    let room = ["Ha", "Harvest"].map(|line| WIDTH - measure(line) * EM);
    for (align, share) in
        [(CrossAlign::Start, 0.0), (CrossAlign::Stretch, 0.0), (CrossAlign::Center, 0.5), (CrossAlign::End, 1.0)]
    {
        let expected = [start[0] + share * room[0], start[1] + share * room[1]];
        let at = h_at(Some(align), false);
        assert!(at.len() == 2 && near(at[0], expected[0]) && near(at[1], expected[1]), "{align:?}: {at:?}");
        let at = h_at(Some(align), true);
        assert!(near(at[1], start[1]) && near(at[0], start[0] + share * (room[0] - room[1])), "{align:?}: {at:?}");
    }
}

/// What is drawn over lines that were moved hides them.
#[test]
fn aligned_lines_are_drawn_over() {
    let solid = |align| {
        let lines = view::column().child(view::text("Hay").align(align)).build().height_units(0.0);
        let button = view::row().justify(MainAlign::Center).button("On", ());
        level(&drawn(&laid_out(&document(view::column().child(lines).child(button))), None)).solid.len()
    };
    // The button is in the middle: over ink, it is all ink.
    assert!(solid(CrossAlign::Center) < solid(CrossAlign::Start));
}

/// A word breaks where it is wider than its box, and in a row it leaves room for the words
/// beside it, which stay whole; all of each is drawn, within its box.
#[test]
fn a_word_wider_than_its_box_is_broken() {
    let word = "https://example.org/seeds/".repeat(8);
    let lines = |name: &str, layout: &crate::Layout| {
        let [from, to] = rect_of(layout, name);
        assert!(from[0] >= 0.0 && to[0] <= WIDTH + 0.01, "{name}: {from:?} {to:?}");
        ((to[1] - from[1]) / (crate::LINE_HEIGHT * EM)).round()
    };
    let glyphs = |layout: &crate::Layout| {
        let view = drawn(layout, None);
        assert!(!view.cut());
        assert_in_panel(&view);
        all(&view).len() - SURFACE
    };
    let layout = laid_out(&document(view::column().text(word.clone())));
    assert!(lines(&word, &layout) > 1.0);
    assert_eq!(glyphs(&layout), word.len());
    let row = view::row().align(CrossAlign::Start).text("Packing").text(word.clone()).text("Harvest");
    let layout = laid_out(&document(row));
    assert_eq!(["Packing", "Harvest"].map(|name| lines(name, &layout)), [1.0; 2]);
    assert!(lines(&word, &layout) > 1.0);
    assert_eq!(glyphs(&layout), word.len() + 14);
}

/// Where the glyph of H ends in the atlas.
fn h_uv() -> f32 {
    crate::quads("H", 1.0, [0.0; 2], [0; 4]).next().unwrap().uv[1][0]
}

/// A separator is a thin line across a column, and down a row, whatever is beside it.
#[test]
fn a_separator_goes_across_a_column_and_down_a_row() {
    let row = view::row().text("Cut\nCopy").child(view::separator()).text("Paste");
    let layout = laid_out(&document(view::column().text("Edit").child(view::separator()).child(row)));
    let [_, [cut, bottom]] = rect_of(&layout, "Cut\nCopy");
    assert_eq!(
        filled_with(&layout, Role::Line),
        [[[0.0, LINE], [WIDTH, LINE + HAIRLINE]], [[cut, LINE + HAIRLINE], [cut + HAIRLINE, bottom]]]
    );
    let lines = || view::column::<()>().text("Edit").child(view::separator()).text("Paste");
    assert_readable(lines().child(view::card().body(lines()).build()));
}

/// A separator is as long as the app says, if it does, and still a thin line where it grows
/// or is padded.
#[test]
fn a_separator_has_the_app_s_length() {
    let separator = view::separator().width_units(10.0).padding(1.0).grow(1.0);
    let layout = laid_out(&document(view::column().text("Edit").child(separator).text("Paste")));
    assert_eq!(filled_with(&layout, Role::Line), [[[0.0, LINE], [160.0, LINE + HAIRLINE]]]);
}

/// A spinner is as high as the text beside it, and can be seen.
#[test]
fn a_spinner_is_as_high_as_a_line() {
    let row = || view::row::<()>().child(view::spinner()).text("Connecting");
    let layout = laid_out(&document(view::column().child(row())));
    let spinner = layout.items.iter().find(|item| matches!(item.what, What::Icon(..))).unwrap();
    assert_eq!(spinner.rect, [[0.0; 2], [LINE; 2]]);
    assert_eq!(rect_of(&layout, "Connecting")[0], [LINE, 0.0]);
    assert_eq!(marks(&layout)[0], Mark::Icon(Icon::CircleOpen, Role::Accent));
    assert_readable(row());
}

/// Text looks as its slot has it however deep it is there, and what is outside it does not.
#[test]
fn a_slot_s_look_goes_as_deep_as_its_text() {
    let deep = |text| view::column().row(|row| row.text(text));
    let card = view::card().header(deep("Rain")).body(deep("Due on Monday")).footer(deep("Radar"));
    let layout = laid_out(&document(view::column().child(card.build()).child(deep("After"))));
    let looks = ["Rain", "Due on Monday", "Radar", "After"].map(|text| {
        let text = item(&layout, text).what.text().unwrap();
        (text.size, text.role)
    });
    assert_eq!(looks, [(TITLE * EM, Role::Text), (EM, Role::Muted), (SMALL * EM, Role::Muted), (EM, Role::Text)]);
}

/// Each kind to press is all in the box it has where there is little room, beside a text in a
/// row, and in a column that does not stretch it.
#[test]
fn kinds_fit_where_they_are_not_stretched() {
    let kinds: [fn() -> Node<()>; 11] = [
        || view::radio(vec!["Mercury", "Venus"], 0, |_| ()),
        || view::segmented(["Mercury", "Venus"], 0, |_| ()),
        || view::tabs(vec!["Mercury", "Venus"], 0, view::text("Hot"), |_| ()).build(),
        || view::slider(0.0, 1.0, 0.5, 0.0, |_| ()),
        || view::rating(10, 5, |_| ()),
        || view::pagination(20, 10, |_| ()),
        || view::accordion().section("Mercury", true, view::text("Hot"), ()).build(),
        || view::tree().node(view::tree_item("Mercury", ())).build(),
        || view::breadcrumb("Mercury", ()).crumb("Venus", ()).build(),
        || view::steps(1).step("Mercury", ()).step("Venus", ()).step("Earth", ()).build(),
        || view::splitter(view::text("Mercury"), view::text("Venus"), 0.5, 0.1, |_| ()).build(),
    ];
    for (nth, kind) in kinds.into_iter().enumerate() {
        let row = view::row().text("The planets there are").child(kind());
        let column = view::column().align(CrossAlign::Start).child(kind());
        for (root, place) in [(row, "row"), (column, "column")] {
            let layout = laid_out(&document(view::column().child(root.build().width_units(24.0))));
            assert!(!drawn(&layout, None).cut());
            for item in &layout.items {
                let [[left, _], [right, bottom]] = item.rect;
                let around = item.parent.map_or([[0.0, 0.0], [WIDTH, HEIGHT]], |parent| layout.items[parent].rect);
                let inside = left >= around[0][0] - 1.0 && right <= around[1][0] + 1.0 && bottom <= around[1][1] + 1.0;
                assert!(inside, "{nth} in a {place}: {item:?} in {around:?}");
            }
        }
    }
}
