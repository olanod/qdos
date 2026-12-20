use s4_protocol::{
    Capabilities, Document, DocumentStore, FiniteF64, Identifier, Length, Limits, MainAlign, NodeId, Route, TypeRef,
    Value, Viewport, WidgetInstance, spatial,
};
use s4_rui::{Id, ListItem, Node, view};

use super::*;
use crate::{
    LINE_HEIGHT,
    layout::{
        CHARS_PER_CELL, DIM, FAINT, LAYOUTS_PER_ITEM, MAX_MEASURED, MAX_NODES, MAX_TEXT, Metrics, TREE_LAYOUTS, Work,
    },
    max_quads, measure, wrap,
};

/// A panel 40 `ch` across and 12 lines down: a `ch` is 16 pixels, a line 31, and the
/// body's em 25.
const VIEWPORT: Viewport = Viewport { columns: 40, rows: 12, pixel_width: 640, pixel_height: 372 };
const WIDTH: f32 = VIEWPORT.pixel_width as f32;
const HEIGHT: f32 = VIEWPORT.pixel_height as f32;
const EM: f32 = 25.0;
const LINE: f32 = 31.0;

/// `root`, as the shell keeps it: committed by S4 under the shell's limits.
fn committed(root: WidgetInstance) -> Document {
    let document =
        Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root: Box::new(root), focus: None };
    let mut store = DocumentStore::new(Limits { max_nodes: 4096, max_depth: 32, ..Limits::default() });
    store.adopt(document).unwrap();
    store.document().unwrap().clone()
}

/// What an app's view of `root` sends.
fn document(root: impl Into<Node<()>>) -> Document {
    committed(s4_rui::View::new(root).into_protocol())
}

fn kind(id: &str) -> TypeRef {
    TypeRef::new(Identifier::new(id).unwrap(), 1).unwrap()
}

fn text(id: NodeId, value: &str) -> WidgetInstance {
    let mut node = WidgetInstance::leaf(id, kind("s4.text"));
    node.props.insert("text".into(), Value::Text(value.into()));
    node
}

/// `document` laid out in `VIEWPORT`.
fn laid_out(document: &Document) -> Layout {
    Layout::new(document, VIEWPORT)
}

/// `layout` drawn with `focus`, for the first time.
fn drawn(layout: &Layout, focus: Option<Target>) -> View {
    layout.draw(focus, &mut Scrolls::default())
}

/// The item showing the text `value`.
fn item<'a>(layout: &'a Layout, value: &str) -> &'a Item {
    layout.items.iter().find(|item| item.what.text().is_some_and(|text| text.text == value)).unwrap()
}

fn rect_of(layout: &Layout, value: &str) -> Rect {
    item(layout, value).rect
}

/// The list the first row in `layout` is of.
fn list_of(layout: &Layout) -> NodeId {
    layout
        .items
        .iter()
        .find_map(|item| match item.what {
            What::Row { list, .. } => Some(list),
            _ => None,
        })
        .unwrap()
}

/// The rows of the view's targets on each of its lines, in the middle.
fn rows(view: &View) -> Vec<u64> {
    (0..VIEWPORT.rows)
        .filter_map(|line| match view.target([WIDTH / 2.0, LINE * (line as f32 + 0.5)]) {
            Some(Target::Row { index, .. }) => Some(index),
            _ => None,
        })
        .collect()
}

/// Every quad is in the panel, and there are no more than `max_quads`.
fn assert_in_panel(view: &View) {
    assert!(view.quads().len() <= max_quads(VIEWPORT));
    for Quad { rect: [[left, top], [right, bottom]], .. } in view.quads() {
        assert!(0.0 <= *left && left < right && *right <= WIDTH, "{left} {right}");
        assert!(0.0 <= *top && top < bottom && *bottom <= HEIGHT, "{top} {bottom}");
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// A column stacks its children and a row sets them across; a text is a line
/// high, a button a line and a half, padded a `ch` either side.
#[test]
fn columns_stack_and_rows_go_across() {
    let layout =
        laid_out(&document(view::column().text("qdos demo").row(|row| row.button("−", ()).text("12").button("+", ()))));
    // A column stretches its children across.
    assert_eq!(rect_of(&layout, "qdos demo"), [[0.0, 0.0], [WIDTH, LINE]]);
    let minus = rect_of(&layout, "−");
    assert_eq!(minus[0], [0.0, LINE]);
    assert!(near(minus[1][0], measure("−") * EM + 32.0) && near(minus[1][1], 2.5 * LINE), "{minus:?}");
    let count = rect_of(&layout, "12");
    assert_eq!(count[0], [minus[1][0], LINE]);
    assert_eq!(rect_of(&layout, "+")[0], [count[1][0], LINE]);
}

/// Text wraps to its box, between words; the quads stay in the panel.
#[test]
fn text_wraps_to_its_box() {
    let words = "the quick brown fox jumps over the lazy dog ".repeat(3);
    let layout = laid_out(&document(view::column().text(words.trim())));
    let [[_, top], [right, bottom]] = rect_of(&layout, words.trim());
    let lines = wrap(words.trim(), WIDTH / EM).count();
    assert!(lines > 2);
    assert!(near(top, 0.0) && near(bottom, lines as f32 * LINE) && right <= WIDTH);
    let view = drawn(&layout, None);
    assert_in_panel(&view);
    // The panel, and a quad a glyph.
    assert_eq!(view.quads().len(), 1 + words.chars().filter(|c| !c.is_whitespace()).count());
}

/// A list's rows are a line each, indented, in order; the selected row has a
/// mark, and each row is a target at its index.
#[test]
fn a_list_is_rows_with_a_mark_on_the_selected() {
    let items = ["Mercury", "Venus", "Earth"].map(ListItem::new).to_vec();
    let layout =
        laid_out(&document(view::column().text("Planets").child(view::list(items, |_| ()).selected(1).build())));
    for (index, name) in ["Mercury", "Venus", "Earth"].into_iter().enumerate() {
        assert_eq!(rect_of(&layout, name)[0], [0.0, LINE * (1 + index) as f32]);
    }
    let view = drawn(&layout, None);
    assert_in_panel(&view);
    let marks: Vec<_> = view.quads().iter().filter(|quad| quad.uv == DISC).collect();
    let [Quad { rect: [[x, y], _], .. }] = marks[..] else { panic!("{marks:?}") };
    assert!(*x < 2.0 * 16.0 && (2.0 * LINE..3.0 * LINE).contains(y));
    let list = list_of(&layout);
    assert_eq!(rows(&view), [0, 1, 2]);
    let targets: Vec<_> = view.targets().iter().map(|&(target, _)| target).collect();
    assert_eq!(targets, (0..3).map(|index| Target::Row { list, index }).collect::<Vec<_>>());
}

/// Buttons are targets where they show, but for a disabled one, which is dimmed;
/// focus outlines one.
#[test]
fn enabled_buttons_are_targets() {
    let layout =
        laid_out(&document(view::row().button("On", ()).child(view::button("Off", ()).disabled(true)).text("x")));
    let (on, off) = (item(&layout, "On"), item(&layout, "Off"));
    let on_target = Target::Button(on.node.unwrap());
    let middle = |[[left, _], [right, _]]: Rect| [(left + right) / 2.0, LINE];
    let view = drawn(&layout, None);
    assert_eq!(view.target(middle(on.rect)), Some(on_target));
    assert_eq!(view.target(middle(off.rect)), None);
    assert_eq!(view.targets(), [(on_target, Some(on.rect))]);
    let fills =
        |view: &View| view.quads().iter().filter(|quad| quad.uv == SOLID).map(|quad| quad.color).collect::<Vec<_>>();
    assert_eq!(fills(&view), [PANEL, BUTTON, DISABLED]);
    let labels = |color| view.quads().iter().filter(|quad| quad.uv != SOLID && quad.color == color).count();
    assert_eq!((labels(TEXT), labels(DIM)), (2 + 1, 3));
    assert_eq!(fills(&drawn(&layout, Some(on_target))), [PANEL, FOCUS, BUTTON, DISABLED]);
}

/// A layout has its buttons and rows as targets; the focus enters a list at its
/// selected row, or else its first.
#[test]
fn a_list_is_entered_at_its_selected_row() {
    let rows = |selected: Option<u64>| {
        let list = view::list((0..3).map(|i| ListItem::new(format!("row {i}"))).collect(), |_| ());
        match selected {
            Some(selected) => list.selected(selected).build(),
            None => list.build(),
        }
    };
    for (selected, entered) in [(Some(2), 2), (None, 0)] {
        let layout = laid_out(&document(view::column().button("On", ()).child(rows(selected))));
        let (list, on) = (list_of(&layout), item(&layout, "On").node.unwrap());
        assert_eq!(layout.entry(list), Some(Target::Row { list, index: entered }));
        assert!(layout.has(Target::Button(on)) && layout.has(Target::Row { list, index: 1 }));
        assert!(!layout.has(Target::Row { list, index: 3 }) && !layout.has(Target::Button(list)));
        assert_eq!(layout.entry(on), None);
    }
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
    let (under, over) = (rect_of(&layout, "Under"), rect_of(&layout, "Over"));
    assert!(intersect(under, over)[1][1] > intersect(under, over)[0][1], "{under:?} {over:?}");
    let view = drawn(&layout, None);
    assert_eq!(view.target([10.0, (over[0][1] + under[1][1]) / 2.0]), None);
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
        let mut scrolls = Scrolls::default();
        let mut shown = |focus| {
            let view = layout.draw(focus, &mut scrolls);
            assert_in_panel(&view);
            // No glyph of the list is outside it.
            let glyphs = view.quads().iter().filter(|quad| quad.uv != SOLID);
            let outside = |quad: &&Quad| quad.rect[0][1] < LINE - 0.5 || quad.rect[1][1] > HEIGHT - LINE + 0.5;
            assert_eq!(glyphs.filter(outside).count(), "Title".len() + "Selected:Item50".len());
            rows(&view)
        };
        let row = |index| Some(Target::Row { list, index });
        // Ten lines of list: the selected row is its last.
        assert_eq!(shown(None), (41..=50).collect::<Vec<_>>());
        assert_eq!(shown(row(80)), (71..=80).collect::<Vec<_>>());
        assert_eq!(shown(row(75)), (71..=80).collect::<Vec<_>>());
        assert_eq!(shown(row(3)), (3..=12).collect::<Vec<_>>());
        assert_eq!(shown(None), (3..=12).collect::<Vec<_>>());
    }
}

/// Focus that follows a point held still, as the gaze does, stays where it is.
#[test]
fn a_target_under_a_point_held_still_stays() {
    let layout = laid_out(&document(view::column().text("Title").child(planets(50)).text("after")));
    let mut scrolls = Scrolls::default();
    let gaze = [WIDTH / 2.0, LINE * 5.5];
    let mut focus = None;
    let mut under = Vec::new();
    for _ in 0..4 {
        focus = layout.draw(focus, &mut scrolls).target(gaze);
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
    let mut scrolls = Scrolls::default();
    let view = layout.draw(None, &mut scrolls);
    assert_eq!(rows(&view), (46..=50).collect::<Vec<_>>());
    let focused = layout.draw(Some(Target::Row { list, index: 10 }), &mut scrolls);
    assert_eq!(rows(&focused), (10..=14).collect::<Vec<_>>());
    assert_in_panel(&focused);

    // A list with no height of its own: it is the outer scroll that moves.
    let layout = laid_out(&document(lead(1).child(planets(50))));
    let list = list_of(&layout);
    let mut scrolls = Scrolls::default();
    assert!(rows(&layout.draw(None, &mut scrolls)).contains(&50));
    for index in (0..100).chain((0..100).rev()) {
        let view = layout.draw(Some(Target::Row { list, index }), &mut scrolls);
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
        let deep = Target::Button(item(&layout, "Deep").node.unwrap());
        let view = drawn(&layout, Some(deep));
        let [(_, Some([[_, top], [_, bottom]]))] = view.targets()[..] else { panic!("{:?}", view.targets()) };
        assert!(0.0 <= top && bottom <= HEIGHT && near(bottom - top, 1.5 * LINE), "{top} {bottom}");
    }
}

/// A target taller than its scroll, focused, moves it as little as fills it: it
/// stays under a point held still.
#[test]
fn a_tall_target_fills_its_scroll() {
    let tall = view::button("Tall", ()).build().height_units(30.0);
    let layout = laid_out(&document(lead(5).child(tall).text("end")));
    let tall = Target::Button(item(&layout, "Tall").node.unwrap());
    let mut scrolls = Scrolls::default();
    let gaze = [WIDTH / 2.0, HEIGHT - LINE];
    assert_eq!(layout.draw(None, &mut scrolls).target(gaze), Some(tall));
    let view = layout.draw(Some(tall), &mut scrolls);
    assert_eq!([view.target(gaze), view.target([WIDTH / 2.0, 1.0])], [Some(tall); 2]);
    // Focused again from below it, it stays as it was.
    scrolls.scroll(layout.items[0].node.unwrap(), 10.0 * LINE);
    let view = layout.draw(None, &mut scrolls);
    assert_eq!(layout.draw(Some(tall), &mut scrolls).targets(), view.targets());
}

/// The scrolls move to show the focus only when it changes, so that the user may
/// scroll; and a list follows the app's selected row when the focus is not in it.
#[test]
fn scrolls_move_when_the_focus_or_the_selection_does() {
    let layout = laid_out(&document(view::column().text("Title").child(planets(50))));
    let list = list_of(&layout);
    let mut scrolls = Scrolls::default();
    let row = Some(Target::Row { list, index: 50 });
    let view = layout.draw(row, &mut scrolls);
    let [(node, [[_, top], [_, bottom]])] = view.scrolls()[..] else { panic!("{:?}", view.scrolls()) };
    assert_eq!((node, top, bottom), (list, LINE, HEIGHT));
    // The user scrolls down 3 lines, then past the end.
    scrolls.scroll(list, 3.0 * LINE);
    assert_eq!(rows(&layout.draw(row, &mut scrolls)), (43..=53).collect::<Vec<_>>());
    scrolls.scroll(list, 1e9);
    assert_eq!(rows(&layout.draw(row, &mut scrolls)), (89..=99).collect::<Vec<_>>());
    scrolls.scroll(list, f32::NAN);
    assert_eq!(rows(&layout.draw(row, &mut scrolls)), (89..=99).collect::<Vec<_>>());
    // The app selects row 5.
    let layout = laid_out(&document(view::column().text("Title").child(planets(5))));
    assert_eq!(rows(&layout.draw(None, &mut scrolls)), (5..=15).collect::<Vec<_>>());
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
    let quad = Quad { rect: [[0.0, 0.0], [10.0, 20.0]], uv: [[0.5, 0.0], [1.0, 1.0]], color: TEXT };
    let cut = clipped(quad, [[5.0, -5.0], [100.0, 15.0]]).unwrap();
    assert_eq!(cut.rect, [[5.0, 0.0], [10.0, 15.0]]);
    assert_eq!(cut.uv, [[0.75, 0.0], [1.0, 0.75]]);
    assert_eq!(clipped(quad, [[10.0, 0.0], [20.0, 20.0]]), None);
    assert_eq!(clipped(quad, [[f32::NAN, 0.0], [20.0, 20.0]]).map(|quad| quad.rect), Some([[0.0, 0.0], [10.0, 20.0]]));
}

/// No more than `max_quads` are made, whatever a document holds, and the view says
/// it was cut; an item that does not fit is left out whole: a button shows with
/// its label, or not at all, and is a target only if it shows.
#[test]
fn the_quads_are_capped() {
    assert_eq!(max_quads(VIEWPORT), 2 * 40 * 12 + 64);
    let layout = laid_out(&document((0..12).fold(view::column(), |column, _| column.text("i".repeat(200)))));
    let view = drawn(&layout, None);
    assert_eq!(view.quads().len(), max_quads(VIEWPORT));
    assert!(view.cut());
    assert_in_panel(&view);

    let label = "abcdefghijklmnopqrstuvwxyzabcdefghij";
    let buttons = (0..12).fold(view::column(), |column, _| column.button(label, ()));
    let mut layout = laid_out(&document(buttons));
    assert!(!drawn(&layout, None).cut());
    layout.max_quads = 200;
    let view = drawn(&layout, None);
    assert!(view.cut());
    let shown = view.targets().iter().filter(|(_, rect)| rect.is_some()).count();
    let fills = view.quads().iter().filter(|quad| quad.color == BUTTON).count();
    assert!(0 < shown && shown < 12 && shown == fills, "{shown} {fills}");
    assert_eq!(view.quads().len(), 1 + shown * (1 + label.len()));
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
            .child(view::checkbox("Wi-Fi", true, |_| ()))
            .child(view::card().header(view::text("Card")).body(view::text("Body")).build()),
    )
    .into_protocol();
    root.children.push(password);
    let layout = laid_out(&committed(root));
    let texts: Vec<_> = layout
        .items
        .iter()
        .filter_map(|item| item.what.text())
        .map(|text| (text.text.as_str(), text.color, text.size))
        .collect();
    assert_eq!(
        texts,
        [
            ("checkbox", FAINT, 0.7 * EM),
            ("Wi-Fi", TEXT, EM),
            ("card", FAINT, 0.7 * EM),
            ("Card", TEXT, 1.4 * EM),
            ("Body", TEXT, EM),
            ("field", FAINT, 0.7 * EM),
        ]
    );
    assert_in_panel(&drawn(&layout, None));
}

/// The app's focus, on a full document, is a target if it names one: on a list,
/// its selected row, or else its first.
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
    let b = item(&layout, "B").node;
    assert_eq!(layout.focus(), None);
    document.focus = b;
    assert_eq!(laid_out(&document).focus(), b.map(Target::Button));
    let lists: Vec<_> = layout.items.iter().filter(|item| item.what == What::Scroll).map(|item| item.node).collect();
    let [Some(selected), Some(first)] = lists[..] else { panic!("{lists:?}") };
    document.focus = Some(selected);
    assert_eq!(laid_out(&document).focus(), Some(Target::Row { list: selected, index: 1 }));
    document.focus = Some(first);
    assert_eq!(laid_out(&document).focus(), Some(Target::Row { list: first, index: 0 }));
    document.focus = Some(document.root.id);
    assert_eq!(laid_out(&document).focus(), None);
}

/// In a scroll, a row's texts shrink across, so that they wrap.
#[test]
fn text_in_a_row_in_a_scroll_wraps() {
    let long = "The quick brown fox jumps over the lazy dog. ".repeat(6);
    let layout = laid_out(&document(view::scroll().row(|row| row.text("Label:").text(long.trim())).button("OK", ())));
    let [[_, top], [right, bottom]] = rect_of(&layout, long.trim());
    assert!(right <= WIDTH && bottom - top > 2.0 * LINE, "{right} {top} {bottom}");
    assert_eq!(rect_of(&layout, "OK")[0][1], bottom);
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
        let view = Layout::new(&document, viewport).draw(None, &mut Scrolls::default());
        assert!(view.quads().is_empty() && view.target([0.0, 0.0]).is_none());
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

/// The shell's panel: 1.2 m by 0.8 m at 2.5 m, at 47 pixels a degree, its body
/// text 24 pixels to an em.
const SHELL: Viewport = Viewport { columns: 83, rows: 28, pixel_width: 1292, pixel_height: 861 };

/// A scroll of `count` boxes 0 high, each holding a button as large as the shell's
/// panel: each button is drawn over the last, all where the scroll shows.
fn stacked(count: u64) -> WidgetInstance {
    let mut root = WidgetInstance::leaf(1, kind("s4.scroll"));
    root.children.extend((0..count).map(|n| {
        let mut button = WidgetInstance::leaf(10 + 2 * n + 1, kind("s4.button"));
        button.props.insert("label".into(), Value::Text("press".into()));
        let [columns, rows] = [SHELL.columns, SHELL.rows].map(|units| FiniteF64::new(units.into()).unwrap());
        (button.layout.width, button.layout.height) = (Length::Units(columns), Length::Units(rows));
        let mut flat = WidgetInstance::leaf(10 + 2 * n, kind("s4.column"));
        flat.layout.height = Length::Units(FiniteF64::new(0.0).unwrap());
        flat.children.push(button);
        flat
    }));
    root
}

/// The area `view`'s quads cover, in all, in the panels of `viewport` they fill.
fn panels_filled(view: &View, viewport: Viewport) -> f32 {
    let area =
        view.quads().iter().map(|Quad { rect: [[left, top], [right, bottom]], .. }| (right - left) * (bottom - top));
    area.sum::<f32>() / (viewport.pixel_width as f32 * viewport.pixel_height as f32)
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
/// documents S4 commits, these starve: trees of rows and columns 32 deep that
/// wrap or grow, with long text, in a small panel, or that both wrap and grow with
/// long text; and thousands of items each asked many sizes. Drawn, no document
/// makes more than `max_quads`, nor covers more than `MAX_PANELS_FILLED` times the
/// panel: a stack of panel-sized buttons is cut.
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
        (deep(32, false, true, &long), [true, false]),
        (deep(32, true, false, &long), [true, false]),
        (deep(32, true, true, "x y"), [false, false]),
        (deep(32, true, true, &long), [true, true]),
        (over_wide(2, 3900), [true, true]),
        (over_wide(12, 3900), [true, true]),
        (beside, [true, true]),
        (stacked(1000), [false, false]),
    ];
    for (root, starves) in documents {
        let document = committed(root);
        for (viewport, starves) in [VIEWPORT, SHELL].into_iter().zip(starves) {
            let (layout, Work { layouts, measured }) = Layout::with_work(&document, viewport);
            let most = (layout.items.len() * LAYOUTS_PER_ITEM).clamp(TREE_LAYOUTS.start, TREE_LAYOUTS.end);
            assert!(layouts <= most && measured <= MAX_MEASURED, "{layouts} layouts, {measured} bytes");
            assert_eq!(
                layout.starved > 0,
                starves,
                "{} items, {layouts} layouts, {measured} bytes",
                layout.items.len()
            );
            assert!(layout.items.iter().filter(|item| item.starved).all(|item| visible(item.rect).is_none()));
            let view = layout.draw(None, &mut Scrolls::default());
            assert!(view.quads().len() <= max_quads(viewport));
            assert!(panels_filled(&view, viewport) <= MAX_PANELS_FILLED);
        }
    }
    let view = Layout::new(&committed(stacked(1000)), SHELL).draw(None, &mut Scrolls::default());
    assert!(view.cut() && panels_filled(&view, SHELL) > MAX_PANELS_FILLED - 1.0, "{}", panels_filled(&view, SHELL));
}

/// A panel full of text, and buttons, one focused, is not cut for the area it
/// covers.
#[test]
fn a_full_panel_is_drawn_whole() {
    let line = "Wm".repeat(SHELL.columns as usize / 2);
    let texts = (0..SHELL.rows - 4).fold(view::column(), |column, _| column.text(line.as_str()));
    let buttons = (0..8).fold(view::row(), |row, n| row.button(format!("button {n}"), ()));
    let layout = Layout::new(&document(texts.child(buttons)), SHELL);
    let button = layout.items.iter().find_map(Target::of);
    let view = layout.draw(button, &mut Scrolls::default());
    let filled = panels_filled(&view, SHELL);
    assert!(!view.cut() && filled < MAX_PANELS_FILLED / 2.0, "{filled}");
}

/// Short text in rows and columns 30 deep all shows, in a panel large enough.
#[test]
fn deep_short_text_all_shows() {
    let viewport = Viewport { columns: 400, rows: 100, pixel_width: 6400, pixel_height: 3100 };
    let layout = Layout::new(&committed(deep(30, false, false, "x")), viewport);
    assert_eq!(layout.starved, 0);
    assert_eq!(drawn(&layout, None).quads().len(), 1 + 30);
}

/// A document S4 would not commit still lays out, bounded: kinds it does not know,
/// trees deeper than it allows, and more nodes.
#[test]
fn uncommitted_documents_do_not_panic() {
    let mut root = WidgetInstance::leaf(1, kind("s4.not-a-widget"));
    root.props.insert("label".into(), Value::Text("odd".into()));
    let chain = (3..1000).fold(text(2, "deep"), |chain, id| {
        let mut node = WidgetInstance::leaf(id, kind("s4.column"));
        node.children.push(chain);
        node
    });
    root.children.push(chain);
    root.children.extend((1000..11_000).map(|id| text(id, "many")));
    let document =
        Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root: Box::new(root), focus: None };
    let layout = laid_out(&document);
    assert!(layout.items.len() <= MAX_NODES);
    let view = drawn(&layout, None);
    assert_in_panel(&view);
    assert!(view.quads().iter().any(|quad| quad.color == FAINT));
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
    assert_eq!(view.quads().len(), 1 + "top".len());
    assert!(!view.cut() && view.targets().is_empty());
}

/// A volume that does not show whole has no rect: scrolled out, in part, or wider
/// than its panel.
#[test]
fn a_volume_that_does_not_show_whole_has_no_rect() {
    // 20 lines, then a volume of 4: the panel shows 12.
    // Scrolled out, or in part, it is not cut.
    let layout = laid_out(&spatial_document(|| lead(20).child(volume(0).width_units(10.0).height_units(4.0)).into()));
    let scroll = layout.items[0].node.unwrap();
    let mut scrolls = Scrolls::default();
    let shown = |scrolls: &mut Scrolls| {
        let view = layout.draw(None, scrolls);
        assert!(!view.cut());
        view.volumes().to_vec()
    };
    assert_eq!(shown(&mut scrolls), []);
    scrolls.scroll(scroll, 10.0 * LINE);
    assert_eq!(shown(&mut scrolls), []);
    scrolls.scroll(scroll, 2.0 * LINE);
    let top = 8.0 * LINE;
    assert_eq!(shown(&mut scrolls), [(volume_node(0), [[0.0, top], [160.0, top + 4.0 * LINE]])]);
    // Cut by the panel, or empty, it is left out.
    let wide = spatial_document(|| view::column().child(volume(0).width_units(41.0).height_units(4.0)).into());
    // Under 10 lines of a column of 12, it keeps its 4, past the panel.
    let low = || {
        spatial_document(|| {
            let column = (0..10).fold(view::column(), |column, i| column.text(format!("line {i}")));
            column.child(volume(0).width_units(10.0).height_units(4.0)).into()
        })
    };
    // A fraction of a row's height, which is not definite.
    let empty = spatial_document(|| view::column().row(|row| row.child(volume(0).height_fraction(0.5))).into());
    for document in [wide, low(), empty] {
        let view = drawn(&laid_out(&document), None);
        assert!(view.volumes().is_empty() && view.cut(), "{:?}", view.volumes());
    }
    let low = laid_out(&low());
    let volume = low.items.iter().find(|item| item.what == What::Volume).unwrap();
    assert_eq!(volume.rect, [[0.0, 10.0 * LINE], [160.0, 14.0 * LINE]]);
}
