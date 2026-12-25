//! An app with a view for the shell to show: a title, a count with − and +
//! buttons, a list, the item selected in it, and a box in 3D, which its pose flow
//! turns, at an angle from the time elapsed, and ‹ and › move. A count is unsaved: it asks
//! before its window is closed over one. It asks the user for a text file, and says how long
//! that is. A switch asks for a world behind the panels, if the demo may have one, with a globe in
//! it that buttons move and turn. A button has the item selected said aloud, if the demo may speak.

mod globe;

use std::{
    f32::consts::PI,
    f64::consts::TAU,
    os::fd::{FromRawFd, OwnedFd},
    sync::Arc,
    time::Instant,
};

use qdos::{
    CONNECTION_FD, System,
    files::{Chosen, Endings, NoFile},
};
use s4_conduit::{
    CLOSE, Error, Files, Host, Kept, Said, Voice, keep_sound,
    models::Pose,
    s4_protocol::CrossAlign,
    s4_rui::{
        App, BuildError, Command, Cx, Effect, EffectOutput, Id, ListItem, NodeBuilder, Subscriptions, View,
        ViewContext,
        spatial::{self, Transform},
        view,
    },
    say,
    world::{Body, FLOOR, thing, world},
};

const ITEMS: [&str; 12] =
    ["Mercury", "Venus", "Earth", "Mars", "Ceres", "Jupiter", "Saturn", "Uranus", "Neptune", "Pluto", "Haumea", "Eris"];

/// The volume's extent, in the app's units, and the box's side and colour.
const EXTENT: [f32; 3] = [6.0, 4.0, 2.0];
const SIDE: f32 = 1.0;
const ORANGE: u32 = 0xe6_8c3c;
/// How far a press of ‹ or › moves the box, and the most steps it goes either
/// way: its corners are at most √3/2 of its side from its middle, however it
/// turns, so 2 units off the middle it stays within the extent, which goes 3.
const STEP: f32 = 0.5;
const STEPS: i8 = 4;
/// How often the box turns, in ms, and how fast, in radians a second, about an
/// axis, a unit, that shows the eye its faces in turn.
const TICK: u32 = 16;
const SPEED: f64 = 1.0;
const AXIS: [f32; 3] = [0.36, 0.8, 0.48];
/// How far a press moves the globe, in metres, and the most steps it goes either way; and how many
/// presses turn it once round.
const PUSH: f32 = 0.25;
const PUSHES: i8 = 6;
const TURNS: u8 = 12;

struct Demo {
    count: i64,
    /// Whether it asks the user about the count, to end.
    asks: bool,
    selected: u64,
    /// Where the box is, in steps from the middle; whether the shell took its pose
    /// flow; and since when it turns.
    at: i8,
    flowing: bool,
    start: Instant,
    /// Whether it has a world, and the globe in that: its files, where it is, in steps from beside the
    /// panel, and how far it is turned.
    world: bool,
    globe: Body,
    pushed: i8,
    turned: u8,
    /// What it asks for a file by, and what it says of the last.
    files: Files,
    file: String,
    /// What came of the last text it had said.
    said: Option<Said>,
}

#[derive(Clone)]
enum Msg {
    Add(i64),
    Select(u64),
    Move(i8),
    Flowing(bool),
    Turn,
    World(bool),
    Push(i8),
    TurnGlobe,
    Open,
    Opened(Result<Arc<Chosen>, NoFile>),
    Say,
    Said(Said),
    Kept(Kept),
    Close,
    Stay,
    End,
}

fn volume_id() -> Id {
    Id::root("demo").child("volume")
}

fn cube_id() -> Id {
    volume_id().child("box")
}

impl Demo {
    fn says(&self) -> String {
        format!("{} is selected.", ITEMS.get(self.selected as usize).unwrap_or(&"Nothing"))
    }

    /// The world, and the globe in it, on the floor to the right.
    fn outside(&self) -> Result<NodeBuilder<Msg>, BuildError> {
        let (sin, cos) = (PI * f32::from(self.turned) / f32::from(TURNS)).sin_cos();
        let at = [1.5 + PUSH * f32::from(self.pushed), FLOOR, -2.0];
        let globe = thing(&self.globe, Pose { at, turn: [0.0, sin, 0.0, cos], ..Pose::IDENTITY })?;
        Ok(world()?.child(globe))
    }
}

impl App for Demo {
    type Message = Msg;

    fn view(&self, _context: &ViewContext) -> View<Msg> {
        let items = ITEMS.iter().copied().map(ListItem::new).collect();
        let selected = ITEMS.get(self.selected as usize).unwrap_or(&"none");
        let cube = spatial::cuboid_at(cube_id(), [SIDE; 3], ORANGE);
        let volume = spatial::volume_at(volume_id(), EXTENT).cuboid(cube).fallback(view::text("A turning box"));
        let moves = view::row().gap(1.0).button("‹", Msg::Move(-1)).button("›", Msg::Move(1));
        let page = view::column()
            .text("qdos demo")
            .row(|row| {
                let row = row.gap(1.0).align(CrossAlign::Center);
                row.button("−", Msg::Add(-1)).text(self.count.to_string()).button("+", Msg::Add(1))
            })
            .row(|row| {
                let list = view::list(items, Msg::Select).selected(self.selected).build();
                row.child(list).column(|column| column.child(volume).child(moves))
            })
            .row(|row| {
                let row = row.gap(1.0).align(CrossAlign::Center);
                let row = row.text(format!("Selected: {selected}")).button("Say it", Msg::Say);
                match self.said {
                    Some(Said::Refused) => row.text("It can't be said now"),
                    Some(Said::NotKept) => row.text("It is said in a moment"),
                    _ => row,
                }
            })
            .row(|row| row.gap(1.0).align(CrossAlign::Center).button("Open a text file…", Msg::Open).text(&self.file))
            .child(view::switch("A world behind the panels", self.world, Msg::World));
        let page = if self.world {
            let globe = view::row().gap(1.0).align(CrossAlign::Center).text("The globe");
            let globe = globe.button("‹", Msg::Push(-1)).button("›", Msg::Push(1)).button("Turn", Msg::TurnGlobe);
            page.child(globe).child(self.outside().expect("valid kinds"))
        } else {
            page
        };
        if self.count == 0 {
            return View::new(page);
        }
        let close = Command::new(CLOSE, "Close", Msg::Close).expect("a valid id");
        let page = page.command(close).expect("the page's only command");
        if !self.asks {
            return View::new(page);
        }
        let answers = view::row().gap(1.0).button("Stay", Msg::Stay).button("Close", Msg::End);
        let asks = view::dialog().header(view::text("Close the demo?")).body(view::text("Its count will be lost."));
        View::new(page.child(asks.footer(answers).on_dismiss(Msg::Stay).build()))
    }

    fn start(&mut self, cx: &mut Cx<Msg>) {
        let accepted = |output| Msg::Flowing(matches!(output, EffectOutput::Flow { accepted: true, .. }));
        cx.effect(Effect::pose_flow("pose", volume_id(), accepted));
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
        match msg {
            Msg::Add(n) => self.count = self.count.saturating_add(n),
            Msg::Select(i) => self.selected = i,
            Msg::Move(by) => {
                self.at = (self.at + by).clamp(-STEPS, STEPS);
                cx.skip_redraw();
            }
            Msg::Flowing(flowing) => self.flowing = flowing,
            Msg::World(world) => self.world = world,
            Msg::Push(by) => self.pushed = (self.pushed + by).clamp(-PUSHES, PUSHES),
            Msg::TurnGlobe => self.turned = (self.turned + 1) % TURNS,
            Msg::Open => {
                let endings = Endings::new(["txt", "md"]).expect("valid endings");
                cx.effect(self.files.choose(endings, Msg::Opened));
            }
            Msg::Opened(opened) => {
                self.file = match opened {
                    Ok(chosen) => match chosen.file().and_then(|file| file.metadata()) {
                        Ok(file) => format!("{}: {} bytes", &*chosen.name, file.len()),
                        Err(e) => e.to_string(),
                    },
                    Err(NoFile::Cancelled) => return,
                    Err(NoFile::Unreadable) => "This can't be read".into(),
                    Err(NoFile::Elsewhere | NoFile::NoPicker) => "No file can be opened here".into(),
                };
            }
            Msg::Say => {
                cx.effect(say(self.says(), Voice::Plain, Msg::Said).expect("valid names"));
                self.said = None;
            }
            Msg::Said(said) => {
                self.said = Some(said);
                if said == Said::NotKept {
                    cx.effect(keep_sound(self.says(), Voice::Plain, Msg::Kept).expect("valid names"));
                }
            }
            // The item selected by now may be another: then it is that one's turn.
            Msg::Kept(Kept::Yes) => self.update(Msg::Say, cx),
            Msg::Kept(_) => self.said = Some(Said::Refused),
            Msg::Close => self.asks = true,
            Msg::Stay => self.asks = false,
            Msg::End => cx.exit(),
            // The box's pose now, at an angle from the time elapsed.
            Msg::Turn => {
                let time = self.start.elapsed();
                let half = ((time.as_secs_f64() * SPEED) % TAU / 2.0) as f32;
                let (sin, cos) = half.sin_cos();
                let [x, y, z] = AXIS.map(|axis| axis * sin);
                let pose = Transform { translation: [f32::from(self.at) * STEP, 0.0, 0.0], ..Transform::IDENTITY };
                cx.send_poses(volume_id(), time, [(cube_id(), Transform { rotation: [x, y, z, cos], ..pose })]);
                cx.skip_redraw();
            }
        }
    }

    /// The box turns while the shell takes its poses.
    fn subscriptions(&self) -> Subscriptions<Msg> {
        match self.flowing {
            true => Subscriptions::new().timer("tick", TICK, |_| Msg::Turn),
            false => Subscriptions::new(),
        }
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Error> {
    // SAFETY: the system starts each app with its connection at CONNECTION_FD.
    let system = System::connect(unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) })?;
    let host = Host::new(system)?;
    let (files, file) = (host.files(), String::new());
    let start = Instant::now();
    let demo = Demo {
        count: 0,
        asks: false,
        selected: 0,
        at: 0,
        flowing: false,
        start,
        world: false,
        globe: globe::globe().expect("a globe within the limits"),
        pushed: 0,
        turned: 0,
        files,
        file,
        said: None,
    };
    host.serve("shell", demo)
}
