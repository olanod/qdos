//! A stress draw for the shell: a view of a volume of 256 boxes, 16 by 16, which
//! its pose flow turns each its own way at each tick. The `stress` distro runs it
//! eight times, a view on each panel: the most boxes the shell's GPU draws, by the
//! way any app's boxes go, so the board measures the frames under them. A view
//! thread may do more for an app that floods it; this is not that.

use std::{
    f64::consts::TAU,
    os::fd::{FromRawFd, OwnedFd},
    time::Instant,
};

use qdos::{CONNECTION_FD, System};
use s4_conduit::s4_rui::{
    App, Cx, Effect, Id, Subscriptions, View, ViewContext,
    spatial::{Transform, cuboid_at, volume_at},
    view,
};

/// The grid's side, in boxes; the volume's extent, of a room 1.5 by 1 by 4 for
/// each box; and a box's side, which keeps it in its room however it turns.
const SIDE: usize = 16;
const EXTENT: [f32; 3] = [24.0, 16.0, 4.0];
const CUBE: f32 = 0.4;
/// How often the boxes turn, in ms: as often as S4's pacing lets a pose flow go
/// for 256 boxes, 4 chunks at 120 chunks a second.
const TICK: u32 = 34;

/// The volume of the grid, and since when it turns.
struct Grid {
    start: Instant,
}

fn volume_id() -> Id {
    Id::root("stress").child("volume")
}

fn cube_id(n: usize) -> Id {
    volume_id().child("box").key(n as u64)
}

/// Box `n` at rest, in the middle of its room.
fn rest(n: usize) -> Transform {
    let [x, y] = [n % SIDE, n / SIDE].map(|at| at as f32 + 0.5 - SIDE as f32 / 2.0);
    let [width, height, _] = EXTENT.map(|side| side / SIDE as f32);
    Transform { translation: [x * width, y * height, 0.0], ..Transform::IDENTITY }
}

/// Box `n` turned `turn` radians, and a tenth more for each box before it.
fn turned(n: usize, turn: f32) -> Transform {
    let (sin, cos) = ((turn + n as f32 * 0.1) / 2.0).sin_cos();
    Transform { rotation: [0.6 * sin, 0.8 * sin, 0.0, cos], ..rest(n) }
}

impl App for Grid {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        let cubes = (0..SIDE * SIDE).map(|n| {
            let (column, row) = ((n % SIDE) as u32, (n / SIDE) as u32);
            let rgb = (64 + 12 * column) << 16 | (64 + 12 * row) << 8 | 160;
            cuboid_at(cube_id(n), [CUBE; 3], rgb).transform(rest(n))
        });
        let grid = volume_at(volume_id(), EXTENT).width_fraction(1.0).height_fraction(1.0).cuboids(cubes);
        View::new(view::column().child(grid.fallback(view::text("A stress draw"))))
    }

    fn start(&mut self, cx: &mut Cx<()>) {
        cx.effect(Effect::pose_flow("turn", volume_id(), |_| ()));
    }

    /// Turns the boxes, a radian a second, at the app's time.
    fn update(&mut self, (): (), cx: &mut Cx<()>) {
        let time = self.start.elapsed();
        let turn = (time.as_secs_f64() % TAU) as f32;
        cx.send_poses(volume_id(), time, (0..SIDE * SIDE).map(|n| (cube_id(n), turned(n, turn))));
        cx.skip_redraw();
    }

    fn subscriptions(&self) -> Subscriptions<()> {
        Subscriptions::new().timer("tick", TICK, |_| ())
    }
}

fn main() {
    // SAFETY: the system starts each app with its connection at CONNECTION_FD.
    let system = System::connect(unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) });
    let grid = Grid { start: Instant::now() };
    if let Err(e) = system.map_err(Into::into).and_then(|system| s4_conduit::serve(system, "shell", grid)) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
