//! Pictures of views, drawn on a panel as the glasses show it, a pixel of the panel to
//! a pixel, and of all that the wearer sees, for someone to look at:
//! `pictures/<name>.png` in the target folder.

use std::{fs::File, io::BufWriter};

use glasses::NECK;
use panels::Key;
use s4_conduit::{
    s4_protocol::{CrossAlign, MainAlign, VirtualizationSpec},
    s4_rui::{ButtonVariant, ListItem, MenuItem, Node, NodeBuilder, Side, Tone, view},
};

use super::*;
use crate::{
    scene::panel,
    views::{
        Views,
        tests::{at_rest, drawn_as, stopped, typed},
    },
};

/// A picture's size: the panel, what is above it, and a margin around both.
const SIZE: [u32; 2] = [1388, 1008];
/// How far below its top the panel is, and how much of a frame's lower half is under a
/// picture, for the reticle, which is in the frame's middle, to stay out of it.
const ABOVE: f32 = 100.0;
const BELOW: u32 = 64;

/// One picture a line, by name: its view, and which of the view's targets has the
/// focus, if any.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn views_are_drawn_as_pictures() {
    let (card, gpu) = open();
    let views = [
        ("alerts", drawn_as(alerts(), None)),
        ("app-shell", drawn_as(app(1), None)),
        ("app-shell-long", drawn_as(app(6), None)),
        ("avatars", drawn_as(avatars(), None)),
        ("badges", drawn_as(badges(), None)),
        ("buttons", drawn_as(buttons(), None)),
        ("buttons-focused", drawn_as(buttons(), Some(0))),
        ("buttons-primary-focused", drawn_as(buttons(), Some(1))),
        ("cards", drawn_as(cards(), None)),
        ("dialog", drawn_as(bench(), None)),
        ("dialog-high", drawn_as(terms(), None)),
        ("dialog-aside", aside(drawn_as(bench(), None))),
        ("drawer", drawn_as(tray(), None)),
        ("drawer-aside", aside(drawn_as(tray(), None))),
        ("form", drawn_as(form(), None)),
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
        ("popover", drawn_as(trip(), Some(1))),
        ("popover-aside", aside(drawn_as(trip(), Some(1)))),
        ("select", typed(sowing(), Some(1), &[Key::Enter, Key::Down])),
        ("select-aside", aside(typed(sowing(), Some(1), &[Key::Enter]))),
        ("progress", drawn_as(progress(), None)),
        ("separators", drawn_as(separators(), None)),
        ("skeletons", drawn_as(skeletons(), None)),
        ("spinners", drawn_as(spinners(), None)),
        ("status-bars", drawn_as(status_bars(), None)),
        ("text", drawn_as(text(), None)),
        ("tight", drawn_as(tight(), None)),
        ("toggles", drawn_as(toggles(), None)),
        ("toggles-checkbox-focused", drawn_as(toggles(), Some(0))),
        ("toggles-switch-focused", drawn_as(toggles(), Some(3))),
        ("volume", at_rest().0),
    ];
    for (name, shown) in views {
        picture(&card, &gpu, name, shown);
    }
    let ahead = |shown| std::array::from_fn(|panel| (panel == 0).then(|| Shown::clone(&shown)));
    seen(&card, &gpu, "seen-nothing", &Views::default().shown());
    seen(&card, &gpu, "seen-buttons", &ahead(drawn_as(buttons(), None)));
    seen(&card, &gpu, "seen-stopped", &ahead(stopped()));
}

/// Writes what an eye of a wearer who faces the first panel sees of `panels` as the
/// picture `name`.
fn seen(card: &OwnedFd, gpu: &Gpu, name: &str, panels: &Panels) {
    let [width, height] = [1920, 1080];
    let (mut target, pixel) = buffer(card, gpu, width, height);
    drawn(gpu.draw(&mut target, &scene(Quat::IDENTITY, None, panels, &[])).unwrap());
    write(name, [width, height], pixel);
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
        .child(view::slider(0.0, 1.0, 0.4, 0.1, |_| ()))
        .child(view::splitter(view::text("One side"), view::text("The other"), 0.5, 0.2, |_| ()).build())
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

fn spinners() -> Node<()> {
    page("Music player")
        .row(|row| row.gap(1.0).child(view::spinner()).text("Connecting to the speaker…"))
        .row(|row| row.gap(1.0).button("Cancel", ()).child(view::spinner()))
        .child(view::spinner())
        .into()
}

fn avatars() -> Node<()> {
    let person = |name: &'static str, does: &'static str, tone| {
        let row = view::row().gap(1.5).align(CrossAlign::Center);
        row.child(view::avatar(name, tone, None)).column(|column| column.text(name).text(does))
    };
    page("Contacts")
        .child(person("Ada Moss", "On the phone", Tone::Success))
        .child(person("Nina Brook", "Keeps the tools", Tone::Neutral))
        .child(person("Sam Carter", "Brings the wood", Tone::Info))
        .child(person("Tom", "Left the group", Tone::Danger))
        .into()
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

/// Draws `shown` on the first panel, seen from ahead of its middle at the distance a
/// head facing it is, and writes it as the picture `name`.
fn picture(card: &OwnedFd, gpu: &Gpu, name: &str, shown: Shown) {
    let [width, height] = SIZE;
    let frame = [width, 2 * (height + BELOW)];
    let (mut target, pixel) = buffer(card, gpu, frame[0], frame[1]);
    let panel = panel(0);
    let [_, top, z] = panel.top_left;
    // Up, for the panel's top to be `ABOVE` pixels below the frame's.
    let up = (frame[1] as f32 / 2.0 - ABOVE) * panel.pixel - top;
    let mut levels = shown.levels.to_vec();
    levels.iter_mut().flat_map(|level| level.solid.iter_mut().chain(&mut level.ink)).for_each(|v| v.at[1] += up);
    let raised =
        |&Cuboid { model: [x, y, z, [a, b, c, d]], rgb }: &_| Cuboid { model: [x, y, z, [a, b + up, c, d]], rgb };
    let boxes: Vec<_> = shown.boxes.iter().map(raised).collect();
    let far = NECK.to_eye[2] - z;
    let diagonal = (frame[0] as f32).hypot(frame[1] as f32) * panel.pixel;
    let scene = Scene {
        orientation: Quat::IDENTITY,
        fov: 2.0 * (diagonal / 2.0 / far).atan(),
        stereo: None,
        world: vec![&levels],
        boxes: vec![&boxes],
    };
    drawn(gpu.draw(&mut target, &scene).unwrap());
    write(name, SIZE, pixel);
}

/// Writes the picture `name`, of this size and these pixels.
fn write(name: &str, [width, height]: [u32; 2], pixel: impl Fn(u32, u32) -> [u8; 3]) {
    // Beside `deps`, which the test is in.
    let folder = env::current_exe().unwrap().ancestors().nth(3).unwrap().join("pictures");
    fs::create_dir_all(&folder).unwrap();
    let file = BufWriter::new(File::create(folder.join(name).with_extension("png")).unwrap());
    let mut png = png::Encoder::new(file, width, height);
    png.set_color(png::ColorType::Rgb);
    let pixels: Vec<u8> =
        (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).flat_map(|(x, y)| pixel(x, y)).collect();
    png.write_header().unwrap().write_image_data(&pixels).unwrap();
}
