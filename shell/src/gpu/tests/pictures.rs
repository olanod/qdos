//! Pictures of views, drawn on a panel as the glasses show it, a pixel of the panel to
//! a pixel, and of all that the wearer sees, for someone to look at:
//! `pictures/<name>.png` in the target folder.

use std::io::BufWriter;

use glasses::NECK;
use panels::{Key, SWING};
use qdos::wifi::Failure::{NotHeard, OnlyWpa2, WrongPassword};
use s4_conduit::{
    Bytes, panel,
    s4_protocol::{CrossAlign, MainAlign, VirtualizationSpec},
    s4_rui::{
        ButtonVariant, ChartKind, ChartSeries, Command, Field, ListItem, MenuItem, Node, NodeBuilder, Picture,
        ScrollAxis, Side, SortDirection, TableCell, TableRow, TextVariant, Tone, view,
    },
};
use speech::Language;

use super::*;
use crate::{
    gpu,
    scene::{Marks, Went, tests::panel},
    views::{
        Views,
        tests::{
            asks, at_rest, bar, benches, drawn_as, heard, keys_lost, low_menu, menu, sound_menu, stopped, tapped,
            typed, typing, wifi_menu,
        },
    },
    voice::Marker,
};

/// A picture's size: the panel, what is above it, and a margin around both.
const SIZE: [u32; 2] = [1388, 1008];
/// How far below its top the panel is, and how much of a frame's lower half is under a
/// picture, for the reticle, which is in the frame's middle, to stay out of it.
const ABOVE: f32 = 100.0;
const BELOW: u32 = 64;

/// One picture a line, by name: its view, which of the view's targets has the focus, if
/// any, and the keys typed there.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn views_are_drawn_as_pictures() {
    let (card, gpu) = open();
    let views = [
        ("accordion", drawn_as(accordion(), None)),
        ("accordion-focused", drawn_as(accordion(), Some(2))),
        ("alerts", drawn_as(alerts(), None)),
        ("app-shell", drawn_as(app(1), None)),
        ("app-shell-long", drawn_as(app(6), None)),
        ("avatars", avatars()),
        ("avatars-large", large_avatars()),
        ("badges", drawn_as(badges(), None)),
        ("buttons", drawn_as(buttons(), None)),
        ("buttons-focused", drawn_as(buttons(), Some(0))),
        ("buttons-primary-focused", drawn_as(buttons(), Some(1))),
        ("cards", drawn_as(cards(), None)),
        ("chart-bars", drawn_as(bars(), None)),
        ("chart-dialog", drawn_as(harvest(), None)),
        ("chart-lines", drawn_as(lines(), None)),
        ("chart-series", drawn_as(many_series(), None)),
        ("chart-small", drawn_as(small_charts(), None)),
        ("choices", drawn_as(choices(), None)),
        ("chosen", chosen(None)),
        ("chosen-focused", chosen(Some(1))),
        ("chosen-beside-focused", chosen(Some(0))),
        ("chosen-row-focused", chosen(Some(3))),
        ("chosen-tight-focused", chosen(Some(5))),
        ("commands-focused", drawn_as(beds(), Some(0))),
        ("commands-row-focused", drawn_as(beds(), Some(2))),
        ("commands-text-focused", drawn_as(beds(), Some(4))),
        ("controls-wrapped", drawn_as(narrow(), None)),
        ("dialog", drawn_as(bench(), None)),
        ("dialog-high", drawn_as(terms(), None)),
        ("dialog-aside", aside(drawn_as(bench(), None))),
        ("dialog-field-typed", typed(lend(), Some(1), &"Robin".chars().map(Key::Char).collect::<Vec<_>>())),
        ("dialog-select-open", typed(lend(), Some(2), &[Key::Enter, Key::Down])),
        ("drawer", drawn_as(tray(), None)),
        ("drawer-aside", aside(drawn_as(tray(), None))),
        ("form", drawn_as(form(), None)),
        ("form-checks", drawn_as(checks(), None)),
        ("form-checks-focused", drawn_as(checks(), Some(2))),
        ("form-typed", typed(order(), None, &ORDER[..5])),
        ("form-stepped", typed(order(), None, &ORDER)),
        ("fields", drawn_as(fields(), None)),
        ("fields-focused", drawn_as(fields(), Some(0))),
        ("fields-selected", typed(fields(), Some(0), &[Key::Select])),
        ("fields-typed", typed(fields(), Some(0), &typing("Robin"))),
        ("fields-heard", heard(fields(), 1, "and the last of the")),
        ("fields-heard-full", heard(field_full(), 0, "Keep the rest for next year.")),
        ("fields-heard-long", heard(fields(), 2, "which is dry in winter")),
        ("fields-invalid-typed", typed(fields(), Some(1), &[Key::Backspace])),
        ("fields-long-typed", typed(fields(), Some(2), &[Key::Select])),
        ("fields-scrolled", typed(long_form(), None, &[&[Key::Tab; 9][..], &[Key::Char('8')]].concat())),
        ("notes", drawn_as(notes(), None)),
        ("notes-all", typed(notes(), Some(0), &[Key::All])),
        (
            "notes-typed",
            typed(notes(), Some(0), &[&[Key::Select, Key::Enter][..], &typing("Feed the worms.")].concat()),
        ),
        (
            "notes-heard",
            heard(
                notes(),
                1,
                "And those from the neighbours, if they do well this summer and there is room for them by the wall",
            ),
        ),
        ("notes-long-typed", typed(notes(), Some(1), &[Key::Select, Key::Up, Key::Up])),
        ("fields-password-typed", typed(fields(), Some(3), &[Key::Left, Key::Left])),
        ("images", images()),
        ("images-across", among_others(None, &[])),
        ("images-across-paged", among_others(Some(9), &[Key::Right; 3])),
        ("images-searched", among_others(Some(0), &[Key::Enter, Key::Char('b'), Key::Char('e')])),
        ("images-split", among_others(Some(4), &[Key::Enter, Key::Right, Key::Enter])),
        ("images-line-in-hand", among_others(Some(4), &[Key::Enter, Key::Right, Key::Right, Key::Right])),
        ("links", drawn_as(links(), None)),
        ("links-focused", drawn_as(links(), Some(0))),
        ("list", drawn_as(list(12, 2), None)),
        ("list-focused", drawn_as(list(12, 2), Some(4))),
        ("list-scrolled", drawn_as(list(40, 30), Some(24))),
        ("list-end", drawn_as(list(40, 39), Some(40))),
        ("list-paged-to-its-end", typed(list(40, 0), Some(40), &[Key::Enter; 6])),
        ("list-waiting", typed(lazy(), None, &[Key::PageDown; 8])),
        ("list-in-a-page", typed(guide(), Some(4), &[Key::Down; 3])),
        ("menu", typed(seeds(), Some(0), &[Key::Enter, Key::Down])),
        ("menu-aside", aside(typed(seeds(), Some(0), &[Key::Enter]))),
        ("others", drawn_as(others(), None)),
        ("pagination", drawn_as(pagination(), None)),
        ("pagination-focused", drawn_as(pagination(), Some(9))),
        ("popover", drawn_as(trip(), Some(1))),
        ("popover-aside", aside(drawn_as(trip(), Some(1)))),
        ("select", typed(sowing(), Some(1), &[Key::Enter, Key::Down])),
        ("select-aside", aside(typed(sowing(), Some(1), &[Key::Enter]))),
        ("progress", drawn_as(progress(), None)),
        ("radio", drawn_as(radio(), None)),
        ("radio-focused", drawn_as(radio(), Some(2))),
        ("rating", drawn_as(rating(), None)),
        ("segmented", drawn_as(segmented(), None)),
        ("segmented-focused", drawn_as(segmented(), Some(1))),
        ("separators", drawn_as(separators(), None)),
        ("skeletons", drawn_as(skeletons(), None)),
        ("sliders", drawn_as(sliders(), None)),
        ("sliders-focused", drawn_as(sliders(), Some(3))),
        ("splitter", drawn_as(splitter(), None)),
        ("splitter-in-hand", typed(splitter(), Some(4), &[Key::Enter, Key::Right, Key::Right])),
        ("status-bars", drawn_as(status_bars(), None)),
        ("table", drawn_as(table(2, vec![]), None)),
        ("table-focused", drawn_as(table(0, vec![]), Some(1))),
        ("table-scrolled", drawn_as(table(30, vec![]), Some(30))),
        ("table-shares", drawn_as(table(2, vec![3.0, 1.0, 1.0, 2.0]), Some(5))),
        ("table-wide", drawn_as(wide_table(), None)),
        ("tabs", drawn_as(tabs(), None)),
        ("tabs-focused", drawn_as(tabs(), Some(11))),
        ("text", drawn_as(text(), None)),
        ("text-aligned", drawn_as(aligned_text(), None)),
        ("text-long-words", drawn_as(long_words(), None)),
        ("tight", drawn_as(tight(), None)),
        ("toggles", drawn_as(toggles(), None)),
        ("toggles-checkbox-focused", drawn_as(toggles(), Some(0))),
        ("toggles-switch-focused", drawn_as(toggles(), Some(3))),
        ("trails", drawn_as(trails(), None)),
        ("trails-focused", drawn_as(trails(), Some(1))),
        ("tree", drawn_as(tree(), None)),
        ("tree-focused", drawn_as(tree(), Some(4))),
        ("volume", at_rest().0),
    ];
    for (name, shown) in views {
        // All that came has come, and a turn and a swing begin.
        picture(&card, &gpu, name, shown, SWING.as_secs_f32());
    }
    for (name, time) in [("moving", 0.0), ("moving-on", 0.2), ("moving-further", 0.5)] {
        picture(&card, &gpu, name, drawn_as(moving(), None), time);
    }
    // On its way to what was chosen last.
    for (name, page, one) in [("segmented-going", segmented(), 6), ("tabs-going", tabs(), 8)] {
        picture(&card, &gpu, name, typed(page, Some(one), &[Key::Enter]), 0.03);
    }
    for (name, share) in [("pills", 1.0), ("pills-going", 0.5), ("pills-gone", 0.0)] {
        picture(&card, &gpu, name, faded(typed(almanac(), None, &[Key::Right]), share), 0.0);
    }
    let ahead = |shown| std::array::from_fn(|panel| (panel == 0).then(|| Shown::clone(&shown)));
    let seen = |name, panels: &_| seen(&card, &gpu, name, Quat::IDENTITY, panels);
    seen("seen-nothing", &Views::default().shown());
    seen("seen-buttons", &ahead(drawn_as(buttons(), None)));
    seen("seen-stopped", &ahead(stopped()));
    seen("seen-keys-lost", &ahead(keys_lost()));
}

/// The keys on the screen as an eye sees them, each with the head turned so many degrees to the
/// left and up, once these were pressed by a name, or by a password, and the last still down or not; and
/// as the user speaks, as loud as that the last times.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_keys_are_drawn_as_pictures() {
    let (card, gpu) = open();
    let typed = ["Shift", "G", "r", "e"];
    for (name, field, labels, levels, down, [left, up]) in [
        ("keys-open", 0, &[][..], &[][..], false, [0.0, 4.0]),
        ("keys-from-the-field", 0, &typed, &[], false, [10.0, 4.0]),
        ("keys-words", 0, &typed, &[], false, [0.0, 1.0]),
        ("keys-capitals", 0, &["Shift", "Shift", "G", "R"], &[], false, [2.0, -1.0]),
        ("keys-down", 0, &typed, &[], true, [2.0, -1.0]),
        ("keys-left", 0, &typed, &[], false, [4.6, 0.0]),
        ("keys-middle", 0, &typed, &[], false, [0.0, -1.0]),
        ("keys-right", 0, &typed, &[], false, [-4.6, -1.0]),
        ("keys-signs", 0, &["o", "123"], &[], false, [1.0, 0.0]),
        ("keys-speak-spanish", 0, &["EN"], &[], false, [2.0, -1.5]),
        ("keys-hears-quiet", 0, &[], &[45, 60, 50, 45, 55, 50, 48], false, [2.0, -1.5]),
        ("keys-hears-no-more", 0, &["Speak", "Speak"], &[], false, [2.0, -1.5]),
        ("keys-hears-next", 0, &["Speak", "Speak", "Speak"], &[], false, [2.0, -1.5]),
        ("keys-hears-loud", 0, &[], &[120, 190, 235, 160, 90, 180, 215], false, [2.6, -3.0]),
        ("keys-hears-spanish", 0, &["EN"], &[90, 140, 200, 230, 150, 110, 60], true, [2.0, -1.5]),
        ("keys-hears-from-the-field", 0, &[], &[120, 190, 235, 160, 90, 180, 215], false, [3.0, 5.0]),
        ("keys-hears-above", 0, &[], &[120, 190, 235, 160, 90, 180, 215], false, [0.0, 14.0]),
        ("keys-hears-below", 0, &[], &[120, 190, 235, 160, 90, 180, 215], false, [0.0, -16.0]),
        ("keys-password", 1, &["b"], &[], false, [0.0, -1.5]),
        ("keys-over-dialog", 1, &["b", "e"], &[], false, [0.0, -1.5]),
    ] {
        let turn = |v: [f32; 3]| Quat::from_rotation_vector(v.map(f32::to_radians));
        let orientation = turn([0.0, left, 0.0]) * turn([up, 0.0, 0.0]);
        let shown = tapped(field, labels, levels, down, orientation);
        let panels = std::array::from_fn(|panel| (panel == 0).then(|| shown.clone()));
        let (mut target, pixel) = buffer(&card, &gpu, 1920, 1080);
        let mut scene = scene(orientation, None, &panels, &[]);
        if let Some(&level) = levels.last() {
            let marker = Marker::Listens { language: Language::ENGLISH, level, hint: false };
            scene.marks(marker, panels[0].as_ref(), [1920, 1080], &mut Marks::default());
        }
        drawn(gpu.draw(&mut target, &scene, None).unwrap());
        write(name, [1920, 1080], pixel);
    }
}

/// A thing straight ahead, farther than the panels, as an eye sees it with the head turned so many
/// degrees to the left: behind the view of an app as any other, beside one at the side, and as a field of
/// that is typed in.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_view_at_the_side_is_drawn_as_pictures() {
    let (card, gpu) = open();
    let thing = [cuboid([0.0, 0.0, -3.0], Quat::IDENTITY, [0.7; 3], [230, 150, 40])];
    let aside = Some(panel::Place::Side);
    for (name, place, picked, left) in [
        ("side-not", None, false, 0.0),
        ("side", aside, false, 0.0),
        ("side-turned", aside, false, -5f32),
        ("side-faced", aside, false, -15.0),
        ("side-typed-in", aside, true, -15.0),
    ] {
        let shown = asks(place, picked);
        let panels = std::array::from_fn(|panel| (panel == 0).then(|| shown.clone()));
        let orientation = Quat::from_rotation_vector([0.0, left.to_radians(), 0.0]);
        seen_with(&card, &gpu, name, orientation, &panels, &[&thing]);
    }
}

/// The same thing behind two cards beside each other at the top: with the first whole, on the way to the
/// second, and with that.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn pages_are_drawn_as_pictures() {
    let (card, gpu) = open();
    let thing = [cuboid([0.0, 0.0, -3.0], Quat::IDENTITY, [0.7; 3], [230, 150, 40])];
    for (name, left) in [("pages-first", None), ("pages-between", Some(0.4)), ("pages-second", Some(0.0))] {
        let shown = benches(left);
        let panels = std::array::from_fn(|panel| (panel == 0).then(|| shown.clone()));
        seen_with(&card, &gpu, name, Quat::IDENTITY, &panels, &[&thing]);
    }
}

/// The same thing behind a bar at the top, or the bottom, with a card in front of it, and with a menu open.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_bar_at_an_edge_is_drawn_as_pictures() {
    let (card, gpu) = open();
    let thing = [cuboid([0.0, 0.0, -3.0], Quat::IDENTITY, [0.7; 3], [230, 150, 40])];
    for (name, place, pressed) in [
        ("top-menu", panel::Place::Top, 0),
        ("top-card", panel::Place::Top, 1),
        ("bottom-menu", panel::Place::Bottom, 0),
        ("bottom-card", panel::Place::Bottom, 1),
    ] {
        let shown = bar(place, pressed);
        let panels = std::array::from_fn(|panel| (panel == 0).then(|| shown.clone()));
        seen_with(&card, &gpu, name, Quat::IDENTITY, &panels, &[&thing]);
    }
}

/// The shell's own menu, closed and open, beside a page.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_menu_is_drawn_as_pictures() {
    let (card, gpu) = open();
    let [width, height] = [1920, 1080];
    let (mut target, pixel) = buffer(&card, &gpu, width, height);
    let panels = std::array::from_fn(|panel| (panel == 0).then(|| drawn_as(beds(), None)));
    let mut menus = Vec::new();
    for (name, open, listens, keys) in [
        ("closed", false, Some(true), &[][..]),
        ("closed-muted", false, Some(false), &[]),
        ("open", true, Some(true), &[]),
        ("open-muted", true, Some(false), &[]),
        ("no-microphone", true, None, &[]),
        ("sleep", true, Some(true), &[Key::Tab, Key::Tab, Key::Enter]),
        ("restart", true, Some(true), &[Key::Tab, Key::Tab, Key::Tab, Key::Enter]),
        ("off", true, Some(true), &[Key::Tab, Key::Tab, Key::Tab, Key::Tab, Key::Enter]),
    ] {
        menus.push((name, (menu(open, listens, keys), false)));
    }
    let list = [Key::Tab, Key::Enter, Key::Tab];
    let picks = |tabs, typed| [&list[..], &vec![Key::Tab; tabs], &[Key::Enter], &typing(typed), &[Key::Enter]].concat();
    for (name, open, connected, keys, why) in [
        ("offline", false, false, vec![], NotHeard),
        ("wifi", true, true, vec![], NotHeard),
        ("wifi-list", true, true, list.to_vec(), NotHeard),
        ("wifi-known", true, true, [&list[..], &[Key::Enter]].concat(), NotHeard),
        ("wifi-form", true, true, picks(1, "seven"), NotHeard),
        ("wifi-wrong", true, true, picks(1, "seven brown hens"), WrongPassword),
        ("wifi-changed", true, true, picks(1, "seven brown hens"), OnlyWpa2),
        ("wifi-another", true, true, picks(4, ""), NotHeard),
    ] {
        menus.push((name, wifi_menu(open, connected, &keys, why)));
    }
    menus.push(("sound", (sound_menu(true, false, &[Key::Tab, Key::Tab, Key::Tab]), false)));
    menus.push(("sound-muted", (sound_menu(true, true, &[]), false)));
    menus.push(("closed-sound-muted", (sound_menu(false, true, &[]), false)));
    menus.push(("closed-battery-low", (low_menu(false), false)));
    menus.push(("closed-battery-empty", (low_menu(true), false)));
    for (name, (menu, alone)) in menus {
        let mut scene = Scene { menu: &menu.levels, ..scene(Quat::IDENTITY, None, &panels, &[]) };
        if alone {
            scene.leaves_menu();
        }
        drawn(gpu.draw(&mut target, &scene, None).unwrap());
        write(&format!("menu-{name}"), [width, height], &pixel);
    }
}

/// Writes what an eye of a wearer whose head `orientation` turns sees of `panels` as the
/// picture `name`.
fn seen(card: &OwnedFd, gpu: &Gpu, name: &str, orientation: Quat, panels: &Panels) {
    seen_with(card, gpu, name, orientation, panels, &[]);
}

/// The same, and of these `boxes`.
fn seen_with(card: &OwnedFd, gpu: &Gpu, name: &str, orientation: Quat, panels: &Panels, boxes: &[&[Cuboid]]) {
    let [width, height] = [1920, 1080];
    let (mut target, pixel) = buffer(card, gpu, width, height);
    drawn(gpu.draw(&mut target, &scene(orientation, None, panels, boxes), None).unwrap());
    write(name, [width, height], pixel);
}

/// The hours of a workshop: `more` rows after the first, and columns by `shares`, or as wide
/// as what is in them.
fn table(more: u64, shares: Vec<f64>) -> Node<()> {
    let row = |name: &str, place: &str, hours: &str, (state, tone): (&str, _)| {
        TableRow::new(vec![
            TableCell::text(name),
            TableCell::text(place),
            TableCell::text(hours),
            TableCell::badge(state, tone),
        ])
    };
    let (done, going) = (("Done", Tone::Success), ("Under way", Tone::Info));
    let mut rows = vec![
        row("Bookshelf", "Library", "12.5", done),
        row("Garden bench, with a back and room for four", "Garden", "31", going),
        row("Lamp", "Hall", "2.25", ("Waits for wood", Tone::Warn)),
        row("Picture frames", "Hall", "4", done),
    ];
    rows.extend((0..more).map(|n| row(&format!("Drawer {n}"), "Kitchen", "1.5", ("Planned", Tone::Neutral))));
    let table = view::table(vec!["Work", "Place", "Hours", "State"], rows, |_| (), |_| ());
    let table = table.selected(1).sort(1, SortDirection::Asc).col_widths(shares);
    page("Workshop").child(table.build()).text("Under it").into()
}

/// As many columns as a panel has room for, and long words in them.
fn wide_table() -> Node<()> {
    let days = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let cols: Vec<_> = ["Plant"].into_iter().chain(days).chain(["Notes"]).collect();
    let row = |plant: &str, note: &str| {
        let water = days.iter().enumerate().map(|(n, _)| if n % 3 == 0 { "0.5 l" } else { "—" });
        TableRow::new([plant].into_iter().chain(water).chain([note]).map(TableCell::text).collect())
    };
    let rows =
        vec![row("Basil", "By the window, and never in the cold"), row("Tomatoes", "Tie them up"), row("Mint", "")];
    page("Watering").child(view::table(cols, rows, |_| (), |_| ()).build()).into()
}

fn text() -> Node<()> {
    let long = "A panel of text wraps to its width, and is drawn from one atlas at every size: 0O 1lI, “quotes”, \
                café, naïve — and … • ×. ";
    view::column()
        .padding(1.0)
        .gap(1.0)
        .child_in("header", view::text("A header"))
        .unwrap()
        .child(view::text(long.repeat(5)))
        .into()
}

/// Texts of several lines, and a link, at the start, in the middle and at the end.
fn aligned_text() -> Node<()> {
    let story = "The beans were sown in May, along the wall, and came up in a week.";
    let cards = [("Start", CrossAlign::Start), ("Center", CrossAlign::Center), ("End", CrossAlign::End)];
    let row = cards.into_iter().fold(view::row().gap(1.0), |row, (name, align)| {
        let link = view::link("The whole story", "s4:/beans").align(align);
        let body = view::column().gap(0.5).child(view::text(story).align(align)).child(link);
        let card = view::card().header(view::text(name).align(align)).body(body);
        row.child(card.build().grow(1.0).width_units(20.0))
    });
    page("Three beds")
        .child(row)
        .child(view::text("Seeds for next year\nare on the shelf").align(CrossAlign::Center))
        .into()
}

/// Words wider than the card, the row and the column of a table that they are in.
fn long_words() -> Node<()> {
    let address = "https://example.org/library/seeds/beans/climbing/sown-in-may/along-the-wall";
    let card = |name, text| {
        let card = view::card().header(view::text(name)).body(view::text(text)).build();
        card.grow(1.0).width_units(20.0)
    };
    let hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    page("Seeds")
        .row(|row| row.gap(1.0).child(card("Address", address)).child(card("Fingerprint", hash)))
        .row(|row| row.gap(1.0).text("Beans").text(format!("{address}/{hash}")).text("Harvested in September"))
        .into()
}

fn buttons() -> Node<()> {
    use ButtonVariant::{Danger, Ghost, Primary, Secondary};
    let variants = [("Secondary", Secondary), ("Primary", Primary), ("Danger", Danger), ("Ghost", Ghost)];
    let button = |name, variant, state| {
        let button = view::button(name, ()).variant(variant);
        match state {
            "selected" => button.selected(true),
            "disabled" => button.disabled(true),
            "expanded" => button.expanded(true),
            "collapsed" => button.expanded(false),
            _ => button,
        }
    };
    let states = ["plain", "selected", "disabled", "expanded", "collapsed"].map(|state| {
        let row = view::row().gap(1.0);
        variants.into_iter().fold(row, |row, (name, variant)| row.child(button(name, variant, state)))
    });
    states
        .into_iter()
        .fold(view::column().padding(1.0).gap(1.0), |column, row| column.child(row))
        .child(["−", "+", "‹", "›", "i", "OK"].iter().fold(view::row().gap(1.0), |row, name| row.button(*name, ())))
        .into()
}

fn list(count: u64, selected: u64) -> Node<()> {
    let row = |n| match n {
        3 => ListItem::new("A row whose text is long enough to wrap to a second line, ".repeat(3)),
        _ => ListItem::new(format!("Row {n}")),
    };
    let rows = (0..count).map(row).collect();
    let list = view::list(rows, |_| ()).selected(selected).build();
    view::column().padding(1.0).gap(1.0).text("A list").child(list).text("Under it").into()
}

/// Texts side by side, more than show, and beside them what else one may look at.
fn almanac() -> Node<()> {
    let work = "Weed the beds by the wall, water them before noon, and open the frames while it is mild. Sow what the \
                jars by the door say, a hand deep, and keep the rest for the neighbours.";
    let months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October"];
    let month = |month| page(month).text(work).build().width_units(24.0);
    let months = months.into_iter().fold(view::row().gap(2.0), |row, name| row.child(month(name)));
    let text = view::scroll().axis(ScrollAxis::Horizontal).child(months);
    let today = page("Today").text("Mild, no wind").button("Open the frames", ()).build().width_units(24.0);
    let year = page("Through the year").child(text).build().grow(1.0).width_units(24.0);
    view::row().child(year).child(today).into()
}

/// `shown` with its pills on their way out, so much of them still there.
fn faded(mut shown: Shown, share: f32) -> Shown {
    let mut levels = shown.levels.to_vec();
    for (_, shows, went) in levels.iter_mut().flat_map(|level| &mut level.pills) {
        (*shows, *went) = (false, Went { from: share, since: Duration::ZERO });
    }
    shown.levels = levels.into();
    shown
}

/// A list in a page, both with more than shows.
fn guide() -> Node<()> {
    let beds = (1..=20).map(|n| ListItem::new(format!("Bed {n}"))).collect();
    let beds = view::list(beds, |_| ()).build().height_units(15.0);
    let page = (1..=9).fold(view::scroll(), |page, n| page.text(format!("Step {n}: water by hand.")));
    let page = (10..=30).fold(page.child(beds), |page, n| page.text(format!("Step {n}: weed.")));
    view::column().padding(1.0).child(page).into()
}

/// Rows of buttons, of which the document has the first 64.
fn lazy() -> Node<()> {
    let rows = VirtualizationSpec { start: 0, total: 5000, exact: true, estimated_item_extent: 1.0, epoch: 0 };
    let row = |n| view::row().gap(1.0).button("Open", ()).text(format!("Packet {n} of the seed library")).into();
    let seeds = view::scroll().gap(0.5).virtualize(rows, move |range| range.map(row).collect());
    view::column().padding(1.0).gap(1.0).text("Seeds").child(seeds).into()
}

/// More in each part of a dialog than it has room for.
fn terms() -> Node<()> {
    let title = "Clear the bench before the evening class comes in and needs it? ".repeat(9);
    let days = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let footer = days.iter().fold(view::column().gap(0.5), |column, day| column.button(format!("On {day}"), ()));
    let body = view::text("Its tools go back to the wall, each to its own hook. ".repeat(40));
    let dialog = view::dialog().header(view::text(title)).body(body).footer(footer);
    page("Workshop").child(dialog.build()).into()
}

/// A dialog over buttons and a list.
fn bench() -> Node<()> {
    let body = "The six tools on it go back to their drawers. What is drying under the clamps stays where it is, and \
                shows on the shelf list until someone takes it.";
    let footer = view::row().gap(1.0).button("Keep them out", ());
    let footer = footer.child(view::button("Clear it", ()).variant(ButtonVariant::Primary));
    let ask = view::dialog().header(view::text("Clear the bench?")).body(view::text(body)).footer(footer);
    let page = page("Workshop");
    let tools = ["Clamps", "Plane", "Chisels", "Marking gauge", "Mallet", "Saw", "Square", "Rasp"].map(ListItem::new);
    page.child(view::row().gap(1.0).button("Clear the bench…", ()).button("Lend a tool", ()))
        .child(view::list(tools.to_vec(), |_| ()).selected(2).build())
        .child(ask.build())
        .into()
}

/// A dialog to fill in.
fn lend() -> Node<()> {
    let days = view::select(["A day", "A week", "Until spring"], 1, false, |_| ());
    let name = view::form_field(view::field("", |_| ()).placeholder("As your neighbours know you"));
    let body = view::column().gap(1.0).child(name.label(view::text("Your name")));
    let body = body.child(view::form_field(days).label(view::text("For how long")));
    let footer = view::button("Lend it", ()).variant(ButtonVariant::Primary);
    let ask = view::dialog().header(view::text("Lend the plane")).body(body).footer(view::row().child(footer));
    page("Workshop").child(ask.build()).into()
}

/// A menu over a list.
fn seeds() -> Node<()> {
    let export = vec![MenuItem::item("As text"), MenuItem::item("As a table")];
    let items = vec![
        MenuItem::item("New packet").shortcut("Ctrl N"),
        MenuItem::item("Find").shortcut("Ctrl F"),
        MenuItem::separator(),
        MenuItem::disabled("Undo").shortcut("Ctrl Z"),
        MenuItem::submenu("Export", export),
    ];
    let packets = ["Broad bean", "Beetroot", "Chard", "Nasturtium", "Borage", "Leek", "Kale", "Sorrel", "Squash"];
    let bar = view::row().gap(1.0).child(view::menu("Packets", items, |_| ())).button("Sow", ());
    let page = page("Seed library");
    page.child(bar).child(view::list(packets.map(ListItem::new).to_vec(), |_| ()).build()).into()
}

/// Two selects, and buttons under them.
fn sowing() -> Node<()> {
    let select = |name, options: &[&str], index| {
        let options = options.iter().copied();
        view::row().gap(1.0).align(CrossAlign::Center).text(name).child(view::select(options, index, false, |_| ()))
    };
    let page = page("Sow a packet");
    page.child(select("Seed", &["Chard", "Borage", "Leek"], 0))
        .child(select("Soil", &["Clay", "Loam", "Sand", "Peat"], 1))
        .child(view::row().gap(1.0).button("Sow", ()).button("Keep for spring", ()))
        .into()
}

/// A drawer over a list, and a toast.
fn tray() -> Node<()> {
    let tools = ["Clamps", "Plane", "Chisels", "Marking gauge", "Mallet"].map(ListItem::new);
    let body = view::column().gap(1.0).text("Steel, 25 mm wide.").text("Last sharpened in March.");
    let tray = view::drawer(Side::Right).header(view::text("Chisel")).body(body).footer(view::button("Lend it", ()));
    let page = page("Workshop");
    page.child(view::list(tools.to_vec(), |_| ()).selected(2).build())
        .child(tray.build())
        .child(view::toast(view::text("The clamps are back")).build())
        .into()
}

/// A popover, a tooltip and two toasts.
fn trip() -> Node<()> {
    let page = page("A trip to the coast");
    let tides = view::popover(view::button("Tides", ())).content(view::text("Low at 7:40, and at 20:05."));
    let pack = view::tooltip(view::button("Pack", ())).content(view::text("What is not in the bag yet"));
    page.child(view::row().gap(36.0).child(tides.build()).child(pack.build()))
        .child(view::toast(view::text("The train leaves at 9:12 now")).build())
        .child(view::toast(view::text("Rain gear taken out")).action(view::button("Undo", ())).build())
        .into()
}

/// Fields under labels, and one beside a button.
fn fields() -> Node<()> {
    let field = |value: &str| view::field(value, |_| ());
    let labelled = |label: &str, field: Node<()>| view::form_field(field).label(view::text(label));
    let invalid = labelled("What you bring", field("Tomatoes, 2019").into()).invalid(true);
    let long = "The beans are in the jar by the window, and the squash is in a paper bag on the shelf over it";
    let search = view::row().gap(1.0).child(field("").placeholder("Find a seed").grow(1.0));
    view::column()
        .padding(1.0)
        .gap(1.0)
        .child(labelled("Your name", field("").placeholder("As your neighbours know you").into()))
        .child(invalid.error(view::text("Seeds of 2019 no longer grow")))
        .child(labelled("Where it was kept", field(long).width_units(40.0).into()))
        .child(labelled("Password", field("beanstalk").password().into()))
        .child(labelled("Member number", field("2041").disabled(true).into()))
        .child(search.child(view::button("Search", ())))
        .into()
}

/// A field with room for one more word.
fn field_full() -> Node<()> {
    let notes = view::field("Sow. ".repeat(818), |_| ()).width_units(40.0);
    page("Garden notes").child(view::form_field(notes).label(view::text("This week"))).into()
}

/// Fields of several lines: one with room, one with more in it than shows, and one empty.
fn notes() -> Node<()> {
    let area = |value: &str| view::field(value, |_| ()).multiline();
    let labelled = |label: &str, field: Field<()>| view::form_field(field).label(view::text(label));
    let long = "Sow the beans once the last frost is over, a hand apart and two fingers deep, in rows that \
                run north to south, so that all of them have the sun.\nWater them in the morning, at the root \
                and not on the leaves, and less after rain, or the snails come for what is left of them by the \
                next day.\nKeep some for next year.";
    let empty = area("").placeholder("Anything your neighbours should know");
    page("Garden notes")
        .child(labelled("This week", area("Turn the compost.\nMend the fence by the gate.")))
        .child(labelled("Beans", area(long)))
        .child(labelled("Anything else", empty))
        .into()
}

/// More fields than show.
fn long_form() -> Node<()> {
    let bed = |n| {
        let field = view::field("", |_| ()).placeholder("How many seeds");
        view::form_field(field).label(view::text(format!("Bed {n}"))).build()
    };
    let beds = (1..=12).fold(view::scroll().gap(1.0), |beds, n| beds.child(bed(n)));
    view::column().padding(1.0).child(beds).into()
}

fn toggles() -> Node<()> {
    let both = [true, false].map(|on| {
        let state = if on { "on" } else { "off" };
        (
            view::checkbox(format!("A checkbox that is {state}"), on, |_| ()),
            view::switch(format!("A switch that is {state}"), on, |_| ()),
        )
    });
    let [(checked, on), (unchecked, off)] = both;
    let column = view::column().padding(1.0).child(checked).child(unchecked).child(on).child(off);
    column
        .child(view::checkbox("A long label wraps to the width there is, beside its mark. ".repeat(3), true, |_| ()))
        .into()
}

fn others() -> Node<()> {
    view::column()
        .padding(1.0)
        .gap(1.0)
        .child(view::window_controls())
        .child(view::window_workspace().window(view::window("Beds", view::text("Kale, sown in May"))).build())
        .into()
}

/// Buttons with too little room: narrower than their labels, or one over another.
fn tight() -> Node<()> {
    let button = |name: &str, width| view::button(name, ()).build().width_units(width);
    let row =
        ["Save", "Configuration", "Close"].into_iter().fold(view::row(), |row, name| row.child(button(name, 8.0)));
    let under = |height| view::column().button("Under, enabled", ()).build().height_units(height);
    let over = |name| view::button(name, ()).disabled(true);
    view::column()
        .padding(1.0)
        .gap(1.0)
        .child(row)
        .child(button("Settings a b c", 7.0))
        .child(view::column().child(under(0.0)).child(over("Over, disabled")))
        .child(view::column().child(under(0.75)).child(over("Half over, disabled")))
        .into()
}

/// `shown` as from 35° to its right, for its levels to be seen apart.
fn aside(mut shown: Shown) -> Shown {
    let turn = Quat::from_rotation_vector([0.0, -35f32.to_radians(), 0.0]);
    let z = panel(0).top_left[2];
    let mut levels = shown.levels.to_vec();
    for vertex in levels.iter_mut().flat_map(|level| level.solid.iter_mut().chain(&mut level.ink)) {
        let [x, y, far] = vertex.at;
        let [x, _, out] = turn.rotate([x, 0.0, far - z]);
        vertex.at = [x, y, z + out];
    }
    shown.levels = levels.into();
    shown
}

/// A column as an app's page is: a title, and what is under it.
fn page(title: &str) -> NodeBuilder<()> {
    view::column().padding(1.0).gap(1.0).child_in("header", view::text(title)).unwrap()
}

fn links() -> Node<()> {
    page("Trip to the coast")
        .text("The train leaves at nine, from the second platform.")
        .child(view::link("What to pack", "s4:/packing"))
        .child(view::link("Where we stay", "s4:/house"))
        .row(|row| row.align(CrossAlign::Center).text("Too early?").child(view::link("Later trains", "s4:/trains")))
        .into()
}

fn separators() -> Node<()> {
    let tools = view::row().gap(1.0).button("Undo", ()).button("Redo", ()).child(view::separator()).button("Share", ());
    page("Workshop log")
        .text("Two shelves were built on Monday, and the first coat of paint is dry.")
        .child(view::separator())
        .text("Wood is due on Thursday: there is nothing to buy before then.")
        .child(view::separator())
        .child(tools)
        .into()
}

fn badges() -> Node<()> {
    let row = |name: &'static str, label: &'static str, tone| {
        let row = view::row().gap(2.0).align(CrossAlign::Center);
        row.child(view::text::<()>(name).width_units(22.0)).child(view::badge(label, tone))
    };
    let tags = ["Linux", "macOS", "Windows", "Android"];
    page("Workshop")
        .child(tags.into_iter().fold(view::row().gap(1.0), |row, tag| row.child(view::badge(tag, Tone::Neutral))))
        .child(view::separator())
        .child(row("Heater", "4.2 kW", Tone::Neutral))
        .child(row("Water pump", "Healthy", Tone::Success))
        .child(row("Firmware", "Update ready", Tone::Info))
        .child(row("Battery", "Low", Tone::Warn))
        .child(row("Garage door", "Offline", Tone::Danger))
        .row(|row| row.gap(1.0).button("Inspect", ()).child(view::badge("3 new", Tone::Info)))
        .into()
}

fn progress() -> Node<()> {
    let task = |name: &'static str, value: Option<f32>| {
        let share = value.map_or("Waiting".into(), |value| format!("{:.0}%", 100.0 * value));
        let names = view::row().justify(MainAlign::SpaceBetween).text(name).text(share);
        view::column().child(names).child(view::progress(value))
    };
    let tasks = [
        ("Workshop log", Some(1.0)),
        ("Tool shelf", Some(0.62)),
        ("Road trip", Some(0.01)),
        ("Evening jazz", Some(0.0)),
        ("Seed library", None),
    ];
    let page =
        tasks.into_iter().fold(page("Downloading 5 folders"), |page, (name, value)| page.child(task(name, value)));
    page.row(|row| row.gap(1.0).text("In a row").child(view::progress(Some(0.4))).text("8 MB left")).into()
}

fn skeletons() -> Node<()> {
    page("Workshop log")
        .child(view::skeleton(3))
        .child(view::separator())
        .row(|row| row.gap(2.0).child(view::avatar("Ivy", Tone::Neutral, None)).child(view::skeleton(2)))
        .into()
}

fn moving() -> Node<()> {
    let row = || view::row().gap(1.0).align(CrossAlign::Center);
    page("Music player")
        .child(row().child(view::spinner()).text("Connecting to the speaker…"))
        .child(row().button("Cancel", ()).child(view::spinner()))
        .child(view::progress(None))
        .child(row().child(view::progress(None)).text("Reading the seed library"))
        .into()
}

/// Avatars, two of them with a photo, of which the last's did not come.
fn avatars() -> Shown {
    let [there, not_yet] = [face([400, 300], [0.55, 0.3, 0.2]), face([300, 400], [0.2, 0.2, 0.25])];
    let person = |name: &'static str, does: &'static str, tone, photo| {
        let row = view::row().gap(1.5).align(CrossAlign::Center);
        row.child(view::avatar(name, tone, photo)).column(|column| column.text(name).text(does))
    };
    let page = page("Contacts")
        .child(person("Ada Moss", "On the phone", Tone::Success, Some(&there)))
        .child(person("Nina Brook", "Keeps the tools", Tone::Neutral, None))
        .child(person("Sam Carter", "Brings the wood", Tone::Info, None))
        .child(person("Tom", "Left the group", Tone::Danger, Some(&not_yet)));
    sent(drawn_as(page, None), &[there])
}

/// A photo of someone in its middle, whose `hair` is of that colour, before a hedge.
fn face(size: [u32; 2], hair: [f32; 3]) -> Picture {
    let short = size[0].min(size[1]) as f32;
    painted(size, |at| {
        let [x, y] = [0, 1].map(|n| (at[n] - 0.5) * size[n] as f32 / short);
        let [r, g, b] = if (x.abs() - 0.08).hypot(y + 0.03) < 0.02 {
            [0.1; 3]
        } else if (x / 0.18).hypot((y + 0.02) / 0.22) < 1.0 && y > -0.14 {
            [0.9, 0.72, 0.6]
        } else if (x / 0.23).hypot((y + 0.06) / 0.25) < 1.0 {
            hair
        } else if (x / 0.38).hypot((y - 0.5) / 0.26) < 1.0 {
            [0.8, 0.8, 0.75]
        } else {
            let leaf = 0.1 * (40.0 * x).sin() * (37.0 * y).cos();
            [0.3 + leaf, 0.5 + leaf, 0.3]
        };
        [r, g, b, 1.0]
    })
}

/// Images, all of whose files came but the last's: as large as their pixels, in a row, of a height the
/// app gives, one of them see-through, and in a box of another shape.
fn images() -> Shown {
    let beans = painted([480, 270], |[x, y]| {
        let pole = (x - 0.5).abs() < 0.01 || (x - 0.5 - 0.05 * (30.0 * y).sin()).abs() < 0.008;
        if pole { [0.25, 0.45, 0.2, 1.0] } else { [0.55 + 0.4 * y, 0.75 + 0.1 * x, 0.9 - 0.5 * y, 1.0] }
    });
    let peas = painted([640, 480], |[x, y]| {
        let pea = (0..5).any(|n| ((x - 0.18 - 0.16 * n as f32) * 4.0).hypot((y - 0.5) * 3.0) < 0.3);
        if pea { [0.6, 0.85, 0.3, 1.0] } else { [0.2, 0.4 + 0.2 * x, 0.2, 1.0] }
    });
    // Its clear pixels are red, which is not to show.
    let leek = painted([120, 480], |[x, y]| {
        let wide = if y < 0.5 { 0.12 + 0.6 * (0.5 - y) } else { 0.12 };
        let inside = (10.0 * (wide - (x - 0.5).abs())).clamp(0.0, 1.0);
        if inside > 0.0 { [y, 0.5 + 0.5 * y, 0.3 + 0.7 * y * y, inside] } else { [1.0, 0.0, 0.0, 0.0] }
    });
    let chard = painted([16, 16], |[x, y]| [x, 0.5, y, 1.0]);
    let garden = painted([1200, 200], |[x, y]| {
        let bed = (12.0 * x).fract() > 0.15 && (3.0 * y).fract() > 0.2;
        if bed { [0.25, 0.35 + 0.4 * x, 0.2, 1.0] } else { [0.5, 0.4, 0.3, 1.0] }
    });
    let bed = |name: &str, alt: &str, picture: &Picture| {
        let what = view::column().gap(0.5).child(view::image(alt, picture).height_units(4.0)).text(name);
        view::card().body(what).build()
    };
    let page = page("What grew this summer")
        .row(|row| {
            let row = row.gap(1.5).child(view::image("Beans climbing a pole, in flower", &beans));
            row.column(|column| column.text("The beans came first, in the last week of May.").text("Sown on 28 April."))
        })
        .row(|row| {
            let row = row.gap(1.0).child(bed("Peas", "Peas in their pods", &peas));
            let row = row.child(bed("Leek", "A leek", &leek)).child(bed("Chard", "Chard", &chard));
            row.child(view::image("The whole garden from above", &garden).width_units(24.0).height_units(6.0))
        });
    sent(drawn_as(page, None), &[beans, peas, leek, chard])
}

/// Pictures under what opens over them, in both sides of a splitter, and in a scroll across, whose arrows
/// are over them: once `keys` were typed from the target at `focus`.
fn among_others(focus: Option<usize>, keys: &[Key]) -> Shown {
    let beds = [0.2, 0.5, 0.8].map(|red| painted([160, 90], move |[x, y]| [red, 0.3 + 0.5 * x, 0.6 * y, 1.0]));
    let bed = |nth: usize| view::image("A bed", &beds[nth % 3]);
    let card = |nth: usize| {
        let what = view::column().gap(0.5).child(bed(nth).width_units(20.0).height_units(5.0));
        view::card().body(what.button(format!("Bed {}", nth + 1), ())).build().width_units(24.0)
    };
    let side = |nth, field: Field<()>| {
        let about = view::text("By the wall").variant(TextVariant::Strong);
        view::column().gap(0.5).child(about).child(bed(nth).height_units(5.0)).child(field)
    };
    let [seeds, search] = [side(0, view::field("12", |_| ()).number()), side(1, view::search("Peas", |_| ()))];
    let row = (0..9).fold(view::row().gap(1.0), |row, nth| row.child(card(nth)));
    let page = view::column()
        .gap(1.0)
        .child(view::select(["Beans", "Beetroot", "Chard", "Cabbage", "Leek"], 0, true, |_| ()))
        .child(view::splitter(seeds, search, 0.5, 0.1, |_| ()).build())
        .child(view::scroll().axis(ScrollAxis::Horizontal).child(row));
    sent(typed(page, focus, keys), &beds)
}

/// A PNG of so many pixels, each of the red, green, blue and alpha that `colour` has where that is, from
/// 0 to 1 across and down.
pub fn painted(size: [u32; 2], colour: impl Fn([f32; 2]) -> [f32; 4]) -> Picture {
    let mut file = Vec::new();
    let mut png = png::Encoder::new(&mut file, size[0], size[1]);
    png.set_color(png::ColorType::Rgba);
    let at = |n: u32, side: u32| (n as f32 + 0.5) / side as f32;
    let pixels = (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| [at(x, size[0]), at(y, size[1])]));
    let bytes: Vec<u8> = pixels.flat_map(|at| colour(at).map(|c| (255.0 * c + 0.5) as u8)).collect();
    png.write_header().unwrap().write_image_data(&bytes).unwrap();
    Picture::png(file).unwrap()
}

/// What is `shown` once the files of `pictures` came.
fn sent(shown: Shown, pictures: &[Picture]) -> Shown {
    let pictures: Vec<_> = pictures
        .iter()
        .map(|picture| Arc::new(gpu::Picture::new(picture.reference(), Bytes(picture.bytes().to_vec())).unwrap()))
        .collect();
    let mut levels = shown.levels.to_vec();
    for (place, picture) in levels.iter_mut().flat_map(|level| &mut level.pictures) {
        *picture = pictures.iter().find(|picture| picture.of == place.of).cloned();
    }
    Shown { levels: levels.into(), ..shown }
}

/// Avatars in boxes of other sizes, two of them wider or higher than the disc, and some with photos, of
/// other shapes, one of them see-through.
fn large_avatars() -> Shown {
    let [wide, high] = [face([640, 360], [0.55, 0.3, 0.2]), face([240, 480], [0.8, 0.7, 0.4])];
    let leaf = painted([300, 300], |[x, y]| {
        let inside = (30.0 * (0.16 - (x - 0.5).abs() - 0.5 * (y - 0.5).powi(2))).clamp(0.0, 1.0);
        [0.4, 0.8, 0.4, inside]
    });
    let avatar = |name, tone| view::avatar(name, tone, None);
    let keeper = |name: &'static str, does: &'static str, avatar: Node<()>| {
        let who = view::column().gap(0.5).align(CrossAlign::Center).child(avatar).text(name).text(does);
        view::card().body(who).build().grow(1.0).width_units(20.0)
    };
    let page = page("Keepers of the seed library")
        .child(
            view::row()
                .gap(1.0)
                .child(keeper(
                    "Ada Moss",
                    "Beans and peas",
                    view::avatar("Ada Moss", Tone::Success, Some(&wide)).width_units(16.0),
                ))
                .child(keeper(
                    "Nina Brook",
                    "Herbs",
                    view::avatar("Nina Brook", Tone::Neutral, Some(&high)).height_units(8.0),
                ))
                .child(keeper("Tom", "Left the group", avatar("Tom", Tone::Danger).width_fraction(0.5))),
        )
        .row(|row| {
            let row = row.gap(1.0).align(CrossAlign::Center).text("On the shelf today:");
            let row = row.child(avatar("Sam Carter", Tone::Info).width_units(2.0));
            let row = row.child(avatar("Sam Carter", Tone::Info).width_units(4.0));
            let row = row.child(avatar("Sam Carter", Tone::Info).width_units(16.0).height_units(3.0)).text("and Sam");
            row.child(view::avatar("Peas", Tone::Success, Some(&leaf)))
        });
    sent(drawn_as(page, None), &[wide, high, leaf])
}

fn cards() -> Node<()> {
    let folder = |name: &'static str, does: &'static str, badge| {
        let header = view::row().justify(MainAlign::SpaceBetween).align(CrossAlign::Center);
        let header = header.text(name).child(badge);
        view::card().header(header).body(view::text(does)).build().grow(1.0).width_units(24.0)
    };
    let workshop = view::card()
        .header(view::text("Workshop"))
        .body(view::text("Two shelves were built on Monday, and the first coat of paint is dry."))
        .footer(view::row().gap(1.0).button("Open the log", ()).button("Share", ()));
    let download = view::card()
        .header(view::text("Road trip"))
        .body(view::column().gap(0.5).text("Photos and maps of the way").child(view::progress(Some(0.62))))
        .footer(view::text("12 of 20 MB"));
    let working = view::row().gap(1.0).child(view::spinner()).text("Reading the seed library…");
    let loading = view::card().body(view::column().gap(0.5).child(working).child(view::skeleton(2)));
    page("Your folders")
        .child(workshop.build())
        .row(|row| {
            row.gap(1.0)
                .child(folder("Workshop log", "What was made, and when", view::badge("On", Tone::Success)))
                .child(folder("Tool shelf", "Who has which tool, and until when", view::badge("New", Tone::Neutral)))
        })
        .row(|row| row.gap(1.0).child(download.build().grow(1.0)).child(loading.build().grow(1.0)))
        .into()
}

/// Cards and rows that run a command, one with a button in it, and what is disabled.
fn beds() -> Node<()> {
    let command = |id: &str, on| Command::new(id, id, ()).unwrap().enabled(on);
    let card = |name: &'static str, does: &'static str, runs| {
        let water = view::button("Water", ()).disabled(runs == "closed").build();
        let body = view::column().gap(0.5).text(does).child(view::row().child(water));
        let card = view::card().header(view::text(name)).body(body).build();
        card.grow(1.0).width_units(24.0).invoke(runs).unwrap()
    };
    let row = |name: &'static str, does: &'static str| {
        let row = view::row().gap(1.5).align(CrossAlign::Center).invoke("open").unwrap();
        row.child(view::avatar(name, Tone::Neutral, None)).column(|column| column.text(name).text(does))
    };
    page("Beds")
        .command(command("open", true))
        .unwrap()
        .command(command("closed", false))
        .unwrap()
        .row(|row| {
            row.gap(1.0).child(card("Beans", "Sown in May", "open")).child(card("Peas", "Not yet sown", "closed"))
        })
        .child(view::column().child(row("Ada Moss", "Keeps the beans")).child(row("Nina Brook", "Keeps the peas")))
        .child(view::text("All that was sown").invoke("open").unwrap())
        .child(view::text("All that was eaten").invoke("closed").unwrap())
        .into()
}

/// Cards that a press chooses, each a picture over a name, and rows, also with next to no room in
/// them: the second of each is the chosen one. The last card is disabled, which none shows.
fn chosen(focus: Option<usize>) -> Shown {
    let plan = |across: f32, down: f32| {
        painted([480, 270], move |[x, y]| {
            let bed = (across * x).fract() > 0.15 && (down * y).fract() > 0.2;
            if bed { [0.25 + 0.2 * x, 0.35 + 0.35 * y, 0.2, 1.0] } else { [0.5, 0.4, 0.3, 1.0] }
        })
    };
    let plans = [plan(3.0, 2.0), plan(1.0, 4.0), plan(6.0, 3.0)];
    let card = |nth: usize, name: &'static str, about: &'static str| {
        let plan = view::image(name, &plans[nth]).width_units(20.0).height_units(6.0);
        let card = view::card().media(plan).header(view::text(name)).body(view::text(about)).build();
        card.selected(nth == 1).invoke(if nth == 2 { "closed" } else { "open" }).unwrap()
    };
    let row = |name: &'static str, on, padding| {
        let row = view::row().gap(1.5).align(CrossAlign::Center).padding(padding).selected(on).invoke("open").unwrap();
        let about = if on { "Has the key" } else { "Asked for it on Monday" };
        row.child(view::avatar(name, Tone::Neutral, None)).column(|column| column.text(name).text(about))
    };
    let rows = |padding| view::column().child(row("Ada Moss", false, padding)).child(row("Nina Brook", true, padding));
    let command = |id: &str, on| Command::new(id, id, ()).unwrap().enabled(on);
    let page = page("Which garden?").command(command("open", true)).unwrap().command(command("closed", false)).unwrap();
    let cards = view::row().gap(1.5).child(card(0, "Six beds", "For herbs")).child(card(1, "Four rows", "For beans"));
    let page = page.child(cards.child(card(2, "Many small ones", "For salad")));
    sent(drawn_as(page.child(view::row().gap(4.0).child(rows(0.0)).child(rows(0.1))), focus), &plans)
}

/// Bars with their values, bars below zero, and more than there is room for the values of.
fn bars() -> Node<()> {
    let bar = |label: &str, points| view::chart(ChartKind::Bar, vec![ChartSeries::new(label, points)]);
    let rain = [12.0, 0.0, 3.5, 20.0, 8.25, 1.0, 0.5];
    let level = [2.0, 4.5, 1.0, -1.5, -3.0, -0.5, 2.5];
    let steps = (0..60).map(|day| (day * day * 37 % 9000) as f32 + 1500.0);
    page("The week")
        .child(view::row().gap(4.0).child(bar("Rain, in mm", rain.into())).child(bar("Frost, in °C", level.into())))
        .child(bar("Steps a day", steps.collect()))
        .into()
}

/// Lines with a mark for each point, a line of many points, and one of one.
fn lines() -> Node<()> {
    let line = |series| view::chart(ChartKind::Line, series);
    let bed = |name: &str, points: [f32; 8], tone| ChartSeries::new(name, points.into()).tone(tone);
    let beds = vec![
        bed("By the wall", [18.5, 19.0, 21.0, 24.5, 26.0, 25.0, 22.0, 20.0], Tone::Neutral),
        bed("In the open", [12.0, 11.5, 15.0, 19.0, 22.5, 21.0, 17.0, 13.5], Tone::Neutral),
    ];
    let load = (0..2000).map(|n| 40.0 + 25.0 * (n as f32 / 150.0).sin() + (n * n % 17) as f32);
    page("Warmth")
        .child(line(beds))
        .child(
            view::row()
                .gap(4.0)
                .child(line(vec![ChartSeries::new("Load", load.collect())]))
                .child(line(vec![ChartSeries::new("Today", vec![21.0])])),
        )
        .into()
}

/// Bars in a dialog over lines.
fn harvest() -> Node<()> {
    let kilos = ChartSeries::new("Beans, in kg", vec![1.5, 4.0, 6.25, 3.0]);
    let ask = view::dialog().header(view::text("The harvest")).body(view::chart(ChartKind::Bar, vec![kilos]));
    view::column().child(lines()).child(ask.build()).into()
}

/// As many series as S4 has room for, each of its own mark and colour as far as there are.
fn many_series() -> Node<()> {
    let series = (0..16).map(|nth| {
        let points = (0..80).map(|n| nth as f32 * 3.0 + 4.0 * (n as f32 / 9.0 + nth as f32).sin());
        ChartSeries::new(format!("Shelf {}", nth + 1), points.collect())
    });
    page("Sixteen").child(view::chart(ChartKind::Line, series.collect()).grow(1.0)).into()
}

/// Sparklines in a list of what they are of, and charts in small cards.
fn small_charts() -> Node<()> {
    let points =
        |n: usize| (0..24).map(|x| ((x * n) as f32 / 5.0).sin() * n as f32 + x as f32 / 4.0).collect::<Vec<_>>();
    let spark = |name: &str, n, now: &str| {
        let spark = view::chart(ChartKind::Sparkline, vec![ChartSeries::new(name, points(n))]);
        view::row().gap(2.0).align(CrossAlign::Center).text(name).child(spark).text(now)
    };
    let small = |kind, points, lines| {
        let chart = view::chart(kind, vec![ChartSeries::new("Water", points)]).height_units(lines);
        view::card().body(chart).build().grow(1.0)
    };
    let cards = view::row()
        .gap(1.0)
        .child(small(ChartKind::Line, points(3), 5.0))
        .child(small(ChartKind::Bar, vec![3.0, 5.0, 4.0], 5.0))
        .child(small(ChartKind::Bar, points(2), 3.0));
    page("Small").child(spark("Moisture", 1, "42 %")).child(spark("Light", 4, "310 lx")).child(cards).into()
}

fn alerts() -> Node<()> {
    let alert = |tone, title: &'static str, body: &'static str| {
        view::alert(view::text(body)).title(view::text(title)).tone(tone)
    };
    let actions =
        view::row().gap(1.0).button("Later", ()).child(view::button("Restart", ()).variant(ButtonVariant::Primary));
    page("Home")
        .child(alert(Tone::Success, "Saved", "The trip is on all your devices.").build())
        .child(
            alert(Tone::Info, "An update is ready", "It takes a minute, and nothing you have open is lost.")
                .actions(actions)
                .build(),
        )
        .child(
            alert(
                Tone::Warn,
                "The battery is at 8%",
                "At this pace it lasts another 20 minutes. The music stops first, then the screen dims, and what you \
                 are working on is saved before it goes dark.",
            )
            .build(),
        )
        .child(
            alert(Tone::Danger, "The water pump has stopped", "No water has flowed since 06:40.")
                .actions(view::button("Look", ()))
                .build(),
        )
        .child(
            view::alert(view::text("The garage door is open."))
                .tone(Tone::Warn)
                .actions(view::button("Close it", ()))
                .build(),
        )
        .into()
}

fn status_bars() -> Node<()> {
    let bar = || view::status_bar::<()>().start(view::text("Copying files"));
    page("Seed library")
        .child(bar().center(view::text("3 of 12 seeds")).end(view::text("Saved locally")).build())
        .child(bar().end(view::badge("Offline", Tone::Warn)).build())
        .child(bar().build())
        .child(view::status_bar().end(view::text("14:32")).build())
        .into()
}

/// An app whose content is `logs` cards and an alert.
fn app(logs: usize) -> Node<()> {
    let ghost = |name| view::button(name, ()).variant(ButtonVariant::Ghost);
    let places = ["Log", "Tools", "Materials", "Plans"];
    let navigation = places
        .into_iter()
        .fold(view::column().gap(0.25), |column, name| column.child(ghost(name).selected(name == "Log")));
    let header = view::row().align(CrossAlign::Center).justify(MainAlign::SpaceBetween).text("Workshop").row(|row| {
        row.gap(1.0).child(ghost("Guide")).child(view::button("Finish", ()).variant(ButtonVariant::Primary))
    });
    let log = || view::card().header(view::text("Workshop log")).body(view::text("Two shelves were built on Monday."));
    let logs = (0..logs).fold(view::column().gap(0.75), |column, _| column.child(log().build()));
    let wood = view::alert(view::text("Wood is due on Thursday.")).tone(Tone::Info);
    let content = logs.child(wood.build());
    let navigation = navigation.navigation_region("Places").unwrap().navigation_home().unwrap();
    let footer = view::status_bar().start(view::text("Copying files")).end(view::text("Saved locally"));
    view::app_shell(content).header(header).navigation(navigation).footer(footer.build()).build()
}

fn form() -> Node<()> {
    let field = |label: &'static str, control: Node<()>| view::form_field(control).label(view::text(label));
    let ways = ["Train", "Bus", "Car", "Bike"]
        .into_iter()
        .fold(view::row().gap(1.0), |row, way| row.child(view::button(way, ()).selected(way == "Bus").grow(1.0)));
    let place = |name: &'static str| view::button(name, ()).expanded(false).into();
    page("Your trip")
        .child(field("Travel by", ways.into()).hint(view::text("You can change it later.")).build())
        .child(field("First night", place("Harbour hotel")).error(view::text("Choose one that is not full.")).build())
        .child(
            field("Second night", place("Station hotel"))
                .invalid(true)
                .error(view::text("This hotel is full."))
                .build(),
        )
        .child(
            field("Name", view::field("Ada Moss", |_| ()).into()).hint(view::text("As it is on your ticket.")).build(),
        )
        .into()
}

/// Checkboxes and a switch with what each is for, one of them invalid, in two columns with no
/// gap but what is theirs.
fn checks() -> Node<()> {
    let field = |control: Node<()>, hint: &str| view::form_field(control).hint(view::text(hint));
    let check = |name: &str, on, hint: &str| field(view::checkbox(name, on, |_| ()), hint);
    let column = |fields: [_; 5]| {
        fields.into_iter().fold(view::column().width_units(0.0).grow(1.0), |column, field| column.child(field))
    };
    let kinds = [
        check("Beans", false, "Sow them after the last frost."),
        check("Squash", true, "Each plant needs a metre around it, and more water than you think."),
        check("Peas", true, "They climb, so give them a net."),
        check("Chard", false, "Cut it again and again until winter."),
        check("Radishes", true, "Ready in four weeks.").error(view::text("There are none left.")).invalid(true),
    ];
    let help = [
        check("Weekly letter", false, "What to sow now, on Mondays."),
        field(view::switch("Frost warning", true, |_| ()), "The evening before."),
        check("Swap seeds", true, "Others see what you have left over."),
        check("Share a bed", false, "With a neighbour of your choice."),
        check("Open days", false, "Two in spring and one in autumn."),
    ];
    page("Seed library").child(view::row().gap(2.0).child(column(kinds)).child(column(help))).into()
}

/// What fills in [`order`]: a name typed in its field, then its slider taken up.
const ORDER: [Key; 9] =
    [Key::Tab, Key::Char('P'), Key::Char('e'), Key::Char('a'), Key::Char('s'), Key::Tab, Key::Up, Key::Up, Key::Up];

/// A form with a field and a slider.
fn order() -> Node<()> {
    let labelled = |label: &str, control: Node<()>| view::form_field(control).label(view::text(label));
    page("Order seeds")
        .child(labelled("Which", view::field("", |_| ()).placeholder("Beans, squash…").into()))
        .child(labelled("How many packets", view::slider(0.0, 10.0, 2.0, 1.0, |_| ())).hint(view::text("Ten at most.")))
        .child(view::button("Order", ()).variant(ButtonVariant::Primary))
        .into()
}

/// `control` under its name.
fn named(name: &str, control: impl Into<Node<()>>) -> NodeBuilder<()> {
    view::column().gap(0.5).text(name).child(control)
}

fn radio() -> Node<()> {
    let friends = vec!["Only you", "Your friends", "Anyone with the link, once you have let them in"];
    let kept = vec!["On this device", "On all your devices"];
    page("Privacy")
        .child(named("Who can see your playlists", view::radio(friends, 1, |_| ())))
        .child(named("Where your music is kept", view::radio(kept, 0, |_| ())))
        .into()
}

fn segmented() -> Node<()> {
    page("Workshop")
        .child(named("Wood", view::segmented(["Oak", "Pine", "Birch", "Ash"], 1, |_| ())))
        .child(named("Finish", view::segmented(["Oiled", "Waxed", "Painted"], 0, |_| ())))
        .child(named("Drill speed", view::segmented(["Slow", "Medium", "Fast"], 2, |_| ())))
        .row(|row| {
            let views = view::segmented(["Day", "Week", "Month"], 1, |_| ());
            row.gap(1.0)
                .button("Today", ())
                .child(views)
                .child(view::button("Book", ()).variant(ButtonVariant::Primary))
        })
        .into()
}

fn sliders() -> Node<()> {
    let slider = |name: &'static str, shown: &'static str, slider| {
        let names = view::row().gap(2.0).text(name).child_in("value", view::text(shown)).unwrap();
        view::column().gap(0.5).child(names).child(slider)
    };
    page("Sound and light")
        .child(slider("Volume", "63%", view::slider(0.0, 100.0, 63.0, 1.0, |_| ())))
        .child(slider("Brightness", "5 of 8", view::slider(1.0, 8.0, 5.0, 1.0, |_| ())))
        .child(slider("Balance", "In the middle", view::slider(-1.0, 1.0, 0.0, 0.0, |_| ())))
        .child(slider("Bass", "Off", view::slider(0.0, 1.0, 0.0, 0.1, |_| ())))
        .into()
}

fn rating() -> Node<()> {
    page("How was your trip?")
        .child(named("The hotel", view::rating(5, 4, |_| ())))
        .child(named("The food", view::rating(5, 0, |_| ())))
        .child(named("The way there", view::rating(10, 10, |_| ())))
        .row(|row| row.gap(1.0).child(view::button("Send", ()).variant(ButtonVariant::Primary)).button("Not now", ()))
        .into()
}

fn pagination() -> Node<()> {
    page("Seed library")
        .child(named("Beans", view::pagination(4, 0, |_| ())))
        .child(named("Tomatoes", view::pagination(20, 1, |_| ())))
        .child(named("Flowers", view::pagination(248, 117, |_| ())))
        .child(named("Trees", view::pagination(20, 19, |_| ())))
        .into()
}

fn tabs() -> Node<()> {
    let panel = view::column()
        .gap(1.0)
        .text("The paint is on the top shelf, and the brushes are in the drawer under it.")
        .row(|row| row.gap(1.0).button("Chalk white", ()).button("Moss green", ()).button("Brick red", ()));
    let open = view::tabs(
        vec!["Packing list", "Tickets.pdf", "Untitled"],
        1,
        view::text("Two seats by the window, leaving at 9:40."),
        |_| (),
    );
    page("Workshop")
        .child(view::tabs(vec!["Plans", "Wood", "Tools", "Paint", "Orders"], 3, panel, |_| ()).build().grow(0.0))
        .child(open.on_close(|_| ()).build())
        .into()
}

/// The controls that wrap, each with more than there is room for beside each other.
fn narrow() -> Node<()> {
    let days = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"];
    page("Watering")
        .child(named("Day", view::segmented(days, 1, |_| ()).width_units(32.0)))
        .child(named("Bed", view::pagination(248, 117, |_| ()).width_units(24.0)))
        .child(view::steps(1).step("Bed", ()).step("Day", ()).step("Hour", ()).build().width_units(24.0))
        .child(view::breadcrumb("Garden", ()).crumb("Beds", ()).crumb("By the wall", ()).build().width_units(16.0))
        .into()
}

/// Things to choose from, more than there is room for in a row, and few.
fn choices() -> Node<()> {
    let row = |names: &[&'static str], chosen| {
        let names = names.iter().map(|&name| view::button(name, ()).selected(name == chosen));
        names.fold(view::row().wrap().gap(1.0), |row, name| row.child(name)).build()
    };
    let colors = ["Ochre", "Sage", "Porcelain", "Terracotta", "Petrol", "Graphite", "Slate", "Heather", "Oak"];
    let choices = view::accordion()
        .section("Color", true, row(&colors, "Oak"), ())
        .section("Finish", true, row(&["Satin", "Matt", "Waxed"], "Satin"), ())
        .section("Wood: Ash", false, view::text(""), ());
    page("A bench").child(choices.build().width_units(56.0)).into()
}

fn accordion() -> Node<()> {
    let sharing = view::column()
        .gap(1.0)
        .text("Your friends see the playlists you share, and never what you listen to.")
        .row(|row| row.gap(1.0).button("Change what you share", ()).button("Stop", ()));
    page("Help")
        .child(
            view::accordion()
                .section("Can I listen without a network?", false, view::text(""), ())
                .section("Who sees my playlists?", true, sharing.into(), ())
                .section("Where is my music kept?", false, view::text(""), ())
                .section("How do I move to another device?", false, view::text(""), ())
                .build(),
        )
        .into()
}

fn tree() -> Node<()> {
    let item = |name: &'static str| view::tree_item(name, ());
    let beds = [item("Beans.txt"), item("Tomatoes.txt").selected(true), item("Squash.txt")];
    let garden =
        [item("Beds").expanded(true).children(beds), item("Photos").children([item("May.jpg")]), item("Watering.csv")];
    let tree = view::tree()
        .node(item("Garden").expanded(true).children(garden))
        .node(item("House").children([item("Roof.txt")]))
        .node(item("Read me.txt"));
    page("Files").child(tree.build()).into()
}

fn trails() -> Node<()> {
    let steps = |at| view::steps(at).step("Dates", ()).step("Hotel", ()).step("Tickets", ()).step("Pay", ()).build();
    page("A new trip")
        .child(view::breadcrumb("Home", ()).crumb("Trips", ()).crumb("Spring", ()).crumb("Lisbon", ()).build())
        .child(steps(1))
        .text("Choose where you stay.")
        .child(steps(0))
        .child(steps(3))
        .into()
}

fn splitter() -> Node<()> {
    let items = ["Beans", "Tomatoes", "Squash", "Radishes"].map(ListItem::new).to_vec();
    let about = view::column()
        .gap(1.0)
        .text("Tomatoes")
        .text("Sown in March and planted out in May. They want sun, and water at the root in the morning.");
    let notes = view::column().gap(1.0).text("Last watered today at 7:10").button("Water now", ());
    let right = view::splitter(about, notes, 0.6, 0.1, |_| ()).vertical().build();
    page("Beds")
        .child(view::splitter(view::list(items, |_| ()).selected(1).build(), right, 0.35, 0.1, |_| ()).build())
        .into()
}

/// Draws `shown` on the first panel, seen from ahead of its middle at the distance a
/// head facing it is, at `time`, in seconds, and writes it as the picture `name`.
fn picture(card: &OwnedFd, gpu: &Gpu, name: &str, shown: Shown, time: f32) {
    let [width, height] = SIZE;
    let frame = [width, 2 * (height + BELOW)];
    let panel = panel(0);
    let [_, top, z] = panel.top_left;
    let far = NECK.to_eye[2] - z;
    // Up, for the panel's top to be `ABOVE` pixels below the frame's: each as much as is so
    // much to the eye, which so sees all as from ahead of the panel.
    let up = (frame[1] as f32 / 2.0 - ABOVE) * panel.pixel - top;
    let up = |z: f32| up * (NECK.to_eye[2] - z) / far;
    let mut levels = shown.levels.to_vec();
    let vertices = levels.iter_mut().flat_map(|level| level.solid.iter_mut().chain(&mut level.ink));
    vertices.for_each(|vertex| vertex.at[1] += up(vertex.at[2]));
    let raised =
        |&Cuboid { model: [x, y, z, [a, b, c, d]], rgb }: &_| Cuboid { model: [x, y, z, [a, b + up(c), c, d]], rgb };
    let boxes = shown.boxes.iter().map(raised).collect();
    let shown = Shown { levels: levels.into(), boxes, ..Shown::default() };
    let diagonal = (frame[0] as f32).hypot(frame[1] as f32) * panel.pixel;
    let fov = 2.0 * (diagonal / 2.0 / far).atan();
    let draw = |shown: Shown| {
        let (mut target, pixel) = buffer(card, gpu, frame[0], frame[1]);
        let mut panels = Panels::default();
        panels[0] = Some(shown);
        let scene = Scene::new(Duration::from_secs_f32(time), Quat::IDENTITY, fov, None, &panels);
        // Also once the last picture came.
        loop {
            let comes = scene.pictures().any(|(_, picture)| picture.comes());
            drawn(gpu.draw(&mut target, &scene, None).unwrap());
            if !comes {
                break;
            }
        }
        pixel
    };
    let pixel = draw(shown.clone());
    write(name, SIZE, &pixel);
    if shown.levels.iter().any(|level| !level.pictures.is_empty()) {
        // The same as with each picture drawn where it is in its level's ink.
        let mut levels = shown.levels.to_vec();
        for level in &mut levels {
            level.rounds = level.pictures.iter().map(|(place, _)| place.instead.end + 1).collect();
        }
        let in_order = draw(Shown { levels: levels.into(), ..shown });
        let differs =
            (0..width).flat_map(|x| (0..height).map(move |y| (x, y))).find(|&(x, y)| pixel(x, y) != in_order(x, y));
        assert_eq!(differs, None, "{name}: a pixel that its pictures drawn together change");
    }
}

/// Writes the picture `name`, of this size and these pixels.
pub fn write(name: &str, [width, height]: [u32; 2], pixel: impl Fn(u32, u32) -> [u8; 3]) {
    // Beside `deps`, which the test is in.
    let folder = env::current_exe().unwrap().ancestors().nth(3).unwrap().join("pictures");
    fs::create_dir_all(&folder).unwrap();
    let file = BufWriter::new(fs::File::create(folder.join(name).with_extension("png")).unwrap());
    let mut png = png::Encoder::new(file, width, height);
    png.set_color(png::ColorType::Rgb);
    let pixels: Vec<u8> =
        (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).flat_map(|(x, y)| pixel(x, y)).collect();
    png.write_header().unwrap().write_image_data(&pixels).unwrap();
}

/// A page with what stands out, one with the focus, and that pressed: from ahead, and a part
/// of it as each eye sees it.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn what_stands_out_is_drawn_as_pictures() {
    let (card, gpu) = open();
    for (name, keys) in [("raised", &[][..]), ("raised-pressed", &[Key::Enter])] {
        let shown = typed(library(), Some(2), keys);
        picture(&card, &gpu, name, shown.clone(), SWING.as_secs_f32());
        eyes(&card, &gpu, &format!("{name}-eyes"), shown);
    }
}

/// What to look at things that stand out in: cards, with what is to press on them and beside
/// them.
fn library() -> Node<()> {
    let bed = |name: &'static str, about: &'static str, button: &'static str| {
        let row = view::row().gap(1.0).child(view::button(button, ()).variant(ButtonVariant::Primary));
        view::card().header(view::text(name)).body(view::text(about)).footer(row.button("More", ())).build().grow(1.0)
    };
    let rows = ["Beans", "Tomatoes", "Squash"].map(ListItem::new).to_vec();
    page("Seed library")
        .row(|row| row.gap(1.0).button("New packet", ()).button("Find", ()))
        .child(view::row().gap(2.0).child(bed("Beans", "Sow them in May, two to a pole.", "Sow")).child(bed(
            "Tomatoes",
            "Under glass until the nights are warm.",
            "Plant out",
        )))
        .child(view::card().body(view::list(rows, |_| ()).selected(1).build()).build())
        .into()
}

/// Writes a part of what the left eye sees of `shown` on the first panel, ahead, and beside it
/// what the right eye does, each of the glasses' pixels as three by three.
fn eyes(card: &OwnedFd, gpu: &Gpu, name: &str, shown: Shown) {
    let size = [3840, 1080];
    let (mut target, pixel) = buffer(card, gpu, size[0], size[1]);
    let panels = std::array::from_fn(|panel| (panel == 0).then(|| shown.clone()));
    let scene = Scene::new(SWING, Quat::IDENTITY, glasses::MODELS[0].fov, Some(size), &panels);
    drawn(gpu.draw(&mut target, &scene, None).unwrap());
    // Each eye has the panel that much aside.
    let ([width, height], [left, top], aside) = ([330, 300], [335, 300], 65);
    let seen = |x: u32, y: u32| {
        let (x, y) = (x / 3, y / 3);
        pixel(left + x % width + x / width * (1920 - aside), top + y)
    };
    write(name, [6 * width, 3 * height], seen);
}
