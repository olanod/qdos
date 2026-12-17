//! An app with a view for the shell to show: a title, a count with − and +
//! buttons, a list, and the item selected in it.

use std::os::fd::{FromRawFd, OwnedFd};

use qdos::{CONNECTION_FD, System};
use s4_conduit::s4_rui::{App, Cx, ListItem, View, ViewContext, view};

const ITEMS: [&str; 12] =
    ["Mercury", "Venus", "Earth", "Mars", "Ceres", "Jupiter", "Saturn", "Uranus", "Neptune", "Pluto", "Haumea", "Eris"];

#[derive(Default)]
struct Demo {
    count: i64,
    selected: u64,
}

#[derive(Clone)]
enum Msg {
    Add(i64),
    Select(u64),
}

impl App for Demo {
    type Message = Msg;

    fn view(&self, _context: &ViewContext) -> View<Msg> {
        let items = ITEMS.iter().copied().map(ListItem::new).collect();
        let selected = ITEMS.get(self.selected as usize).unwrap_or(&"none");
        View::new(
            view::column()
                .text("qdos demo")
                .row(|row| row.button("−", Msg::Add(-1)).text(self.count.to_string()).button("+", Msg::Add(1)))
                .child(view::list(items, Msg::Select).selected(self.selected).build())
                .text(format!("Selected: {selected}")),
        )
    }

    fn update(&mut self, msg: Msg, _cx: &mut Cx<Msg>) {
        match msg {
            Msg::Add(n) => self.count = self.count.saturating_add(n),
            Msg::Select(i) => self.selected = i,
        }
    }
}

fn main() {
    // SAFETY: the system starts each app with its connection at CONNECTION_FD.
    let system = System::connect(unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) });
    if let Err(e) = system.map_err(Into::into).and_then(|system| s4_conduit::serve(system, "shell", Demo::default())) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
