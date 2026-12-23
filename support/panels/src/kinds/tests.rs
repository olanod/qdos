use s4_protocol::{CrossAlign, Value, WidgetInstance};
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

/// Any other widget is a column of its kind, faint, its text, and what is in it;
/// a password is not shown.
#[test]
fn other_widgets_fall_back_to_a_column() {
    let mut password = WidgetInstance::leaf(9, kind("s4.field"));
    password.props.insert("value".into(), Value::Text("hunter2".into()));
    password.props.insert("type".into(), Value::Text("password".into()));
    let mut root = s4_rui::View::new(
        view::column()
            .child(view::menu("Wi-Fi", Vec::new(), |_| ()))
            .child(view::dialog().header(view::text("Dialog")).body(view::text("Body")).build()),
    )
    .into_protocol();
    root.children.push(password);
    let layout = laid_out(&committed(root));
    let texts: Vec<_> = layout
        .items
        .iter()
        .filter_map(|item| item.what.text())
        .map(|text| (text.text.as_str(), text.role, text.size))
        .collect();
    assert_eq!(
        texts,
        [
            ("menu", Role::Faint, SMALL * EM),
            ("Wi-Fi", Role::Text, EM),
            ("dialog", Role::Faint, SMALL * EM),
            ("Dialog", Role::Text, HEADING * EM),
            ("Body", Role::Text, EM),
            ("field", Role::Faint, SMALL * EM),
        ]
    );
    assert_in_panel(&drawn(&layout, None));
}

/// Text, a heading, and a widget not drawn as itself can be read.
#[test]
fn text_can_be_read() {
    let dialog = view::dialog().header(view::text("Dialog")).body(view::text("Body"));
    assert_readable(view::column().text("text").child(dialog.build()));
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
