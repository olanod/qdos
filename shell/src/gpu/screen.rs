//! A small view on a thing's screen. It lies some way behind that, as behind an opening whose corners are as round as
//! the screen's: each eye sees another part of it past the edge. It is drawn as sharp as the panels, over all of the
//! world and under them; only its ground is drawn with the world, on the model's own screen, as that is far cheaper. It
//! shows only while it can be read: from near by, not from far aside, and with the world at rest. Else the model's own
//! screen does.

use std::{array, f32::consts::SQRT_2, sync::Arc};

use models::{Group, Material, Model, Screen};
use panels::{CH, LINE_HEIGHT, Role, SOLID};
use s4_conduit::{
    s4_protocol::{NodeId, Viewport},
    world::ACROSS,
};
use spatial::Matrix;

use super::{Picture, Told, moves::Place, sway::About, world};
use crate::scene::{BODY, Eye, Level, PIXEL, RADIUS, Stand, Went, multiply};

/// How many lines of body text go down a view on a screen at the most, with the fewest characters across: with more of
/// these there are as many more.
const ROWS: u32 = 24;
/// The size of the largest, in text.
pub(crate) const MOST: Viewport =
    Viewport { columns: *ACROSS.end(), rows: rows(*ACROSS.end()), pixel_width: 0, pixel_height: 0 };
/// How far behind the screen the view is, in the view's pixels.
const IN: f32 = 16.0;
/// How far, by its width, it stays from the screen's edge: seen from 30° aside, it is not in the shade of that. What
/// fills it up and down comes nearer to the round corners. Apps go by it too: [`models::screen_around`].
const MARGIN: f32 = 1.0 / 14.0;
/// How many lines there are at the most with so many `columns`.
const fn rows(columns: u32) -> u32 {
    ROWS * columns / *ACROSS.start()
}

/// How far out of the view something stands, to how far it would on a panel: none stands out of the screen.
const FLAT: f32 = 1.0 / 8.0;
/// The colour of what is behind it.
const GROUND: Role = Role::Panel;
/// How large the em of its body text is to look, for the first of it to show, and all of it: in the pixels of a panel
/// that one faces, where it is 24.
const READS: [f32; 2] = [10.0, 14.0];
/// The cosine of how far aside it is seen from, likewise.
const ASIDE: [f32; 2] = [0.25, 0.45];
/// How large a picture is to look to count in full, as the angle that a square one as large takes up.
const LARGE: f32 = 0.066;

/// A screen of a model: the part it is on, and there its middle, the ways to its right, up and out of it, how large it
/// is, and how round its corners are.
#[derive(Clone, Debug, PartialEq)]
pub struct Glass {
    /// Which of the model's screens it is.
    pub(super) screen: u8,
    part: usize,
    middle: [f32; 3],
    axes: [[f32; 3]; 3],
    size: [f32; 2],
    radius: f32,
    /// How many `ch` of body text go across the view.
    columns: u32,
}

impl Glass {
    /// The screen called `name` of this `model`, whose groups these are, if it has one with room for a line of so many
    /// `columns`.
    pub fn of(model: &Model, groups: &[Arc<Group>], name: &str, columns: u32) -> Option<Glass> {
        let nth = model.screens.iter().position(|screen| screen.name == name)?;
        let screen = &model.screens[nth];
        let on = |material| matches!(material, Material::Screen(n) if usize::from(n) == nth);
        let on = || model.groups.iter().zip(groups).filter(|(placed, _)| on(placed.material));
        let length = |side: [f32; 3]| side.iter().map(|c| c * c).sum::<f32>().sqrt();
        let size = [screen.across, screen.down].map(length);
        // Its corners are as round as all of its outline is still within them.
        let corners = on().flat_map(|(_, group)| &group.corners).map(|corner| {
            let at = screen.place(corner.at);
            let [x, y] = [0, 1].map(|n| at[n].min(1.0 - at[n]) * size[n]);
            x + y + (2.0 * x * y).sqrt()
        });
        let radius = corners.fold(size[0].min(size[1]) / 2.0, f32::min);
        let [right, up] = [(screen.across, size[0]), (screen.down, -size[1])].map(|(side, by)| side.map(|c| c / by));
        let out = array::from_fn(|n| right[(n + 1) % 3] * up[(n + 2) % 3] - right[(n + 2) % 3] * up[(n + 1) % 3]);
        let middle = array::from_fn(|n| screen.corner[n] + (screen.across[n] + screen.down[n]) / 2.0);
        let (part, axes) = (on().next()?.0.part.into(), [right, up, out]);
        let glass = Glass { screen: nth as u8, part, middle, axes, size, radius, columns };
        (glass.room().rows > 0).then_some(glass)
    }

    /// How large a view is that has all the room there is.
    pub fn room(&self) -> Viewport {
        let (width, line) = (self.width(), LINE_HEIGHT * BODY);
        let height = self.size[1] / self.pixel() - 2.0 * MARGIN * width;
        let rows = ((height / line) as u32).min(rows(self.columns));
        let height = height.clamp(0.0, (rows + 1) as f32 * line);
        Viewport { columns: self.columns, rows, pixel_width: width as u32, pixel_height: height as u32 }
    }

    fn width(&self) -> f32 {
        self.columns as f32 * CH * BODY
    }

    /// The size of a pixel of the view on it: the view goes across from where the corners at its one side, so far from
    /// the edge, are half round, to there at the other.
    fn pixel(&self) -> f32 {
        let rounds = (2.0 - SQRT_2) * self.radius;
        (self.size[0] - rounds) / (self.width() * (1.0 + SQRT_2 * MARGIN))
    }
}

/// A picture that an app has fill a thing's screen.
#[derive(Clone)]
pub struct Fills {
    /// The thing's.
    pub node: NodeId,
    /// The name of its model's screen.
    pub screen: String,
    /// Once it came.
    pub picture: Option<Arc<Picture>>,
}

/// Where the screen of a thing with a picture is: which of the screens of its model that is, on a part that is at that
/// place.
pub(super) struct On<'a> {
    pub nth: u8,
    screen: &'a Screen,
    place: &'a Place,
}

impl<'a> On<'a> {
    /// The screen of this `name` of the `model` of a thing, whose parts are at these places.
    pub fn of(model: &'a Model, name: &str, places: &'a [Place]) -> Option<On<'a>> {
        let nth = model.screens.iter().position(|screen| screen.name == name)?;
        let on = |material| matches!(material, Material::Screen(n) if usize::from(n) == nth);
        let part = model.groups.iter().find(|placed| on(placed.material))?.part;
        Some(On { nth: nth as u8, screen: &model.screens[nth], place: places.get(usize::from(part))? })
    }

    /// What a world may sway about, if this is on the thing of this `node`: more of it shows the larger it looks to who
    /// is at the world's eye.
    pub fn about(&self, node: NodeId, eyes: &[Eye]) -> About {
        let On { nth, screen: Screen { corner, across, down, .. }, place } = self;
        let middle = place.at(array::from_fn(|n| corner[n] + (across[n] + down[n]) / 2.0));
        let away = dot(middle, middle).sqrt();
        // Its area, as far as that faces them.
        let area = dot(cross(place.along(*across), place.along(*down)), middle) / away;
        let shows = area.max(0.0).sqrt() / away / LARGE;
        About { screen: (node, *nth), middle, shows, in_view: is_in_view(middle, eyes) }
    }
}

/// One that is there, in a frame: on which of the things, and of the screens of that; and how far across it, and how
/// far down, a place in the screen's part is.
pub(super) struct Filled {
    pub thing: usize,
    pub screen: u8,
    pub picture: Arc<Picture>,
    across: [f32; 4],
    down: [f32; 4],
}

impl Filled {
    /// The `picture` on this screen of that `thing`. It fills that from the middle: what is past it, as it has another
    /// shape there, is left out.
    pub fn on(thing: usize, &On { nth, screen, place }: &On, picture: Arc<Picture>) -> Filled {
        let sides = [screen.across, screen.down];
        // As large as the screen is in the world by now.
        let sizes = sides.map(|side| place.along(side)).map(|side| dot(side, side).sqrt());
        let scale = [sizes[0] / picture.of.width as f32, sizes[1] / picture.of.height as f32];
        let shows = scale.map(|by| by / scale[0].max(scale[1]));
        let [across, down] = [0, 1].map(|n| {
            let [x, y, z] = sides[n].map(|c| c * shows[n] / dot(sides[n], sides[n]));
            [x, y, z, (1.0 - shows[n]) / 2.0 - dot([x, y, z], screen.corner)]
        });
        Filled { thing, screen: nth, picture, across, down }
    }

    /// What `world.wgsl` is told of it, as the world is told this.
    pub fn told(&self, world: &world::Told) -> Hung {
        let (&world::Told { clip, eye, gone, horizon: [r, g, b], .. }, &Filled { across, down, .. }) = (world, self);
        Hung { clip, eye, gone, horizon: [r, g, b, 1.0], across, down }
    }
}

/// What `world.wgsl` is told of a picture, as it lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Hung {
    clip: Matrix,
    eye: [f32; 3],
    gone: f32,
    horizon: [f32; 4],
    across: [f32; 4],
    down: [f32; 4],
}

/// Where someone looks on the view on a screen: in its pixels, and on which one ([`Small::nth`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Looked {
    pub at: [f32; 2],
    pub nth: u64,
}

/// What shows on the screen of a thing.
#[derive(Clone)]
pub struct Small {
    /// The thing's.
    pub node: NodeId,
    pub glass: Glass,
    /// Which of all there were it is, by what there is to press: a frame may show the last one for a while.
    pub nth: u64,
    /// As on a panel straight ahead.
    levels: Arc<[Level]>,
}

impl Small {
    /// The `nth` view, of these `levels`, which are on none's plate, on the `glass` of the thing of this `node`.
    pub fn new(node: NodeId, glass: Glass, nth: u64, levels: &[panels::Level]) -> Small {
        let (ahead, room) = (Stand::default(), glass.room());
        let levels = levels.iter().map(|level| {
            // What is pressed is lighter, as on a panel, and at once.
            let down = level.raised.iter().filter(|raised| raised.is_down());
            let rising = down.map(|raised| (raised.clone(), Went::default())).collect();
            Level { rising, ..Level::new(ahead, room, &soft(level)) }
        });
        Small { node, nth, levels: levels.collect(), glass }
    }

    /// Where it is, on the part of the thing's model that is at this place.
    pub(super) fn at(self: &Arc<Self>, places: &[Place], shows: f32) -> Option<Opening> {
        let Glass { part, middle, axes, size, radius, .. } = &self.glass;
        let place = places.get(*part)?;
        // How large the metres of a panel are there.
        let scale = self.glass.pixel() / PIXEL;
        let [right, up, out] = axes;
        let origin = array::from_fn(|n| middle[n] - out[n] * scale * FLAT * Opening::AT);
        Some(Opening {
            small: self.clone(),
            origin: place.at(origin),
            axes: [(right, 1.0), (up, 1.0), (out, FLAT)].map(|(axis, by)| place.along(axis.map(|c| c * scale * by))),
            size: size.map(|side| side / scale),
            radius: radius / scale,
            shows,
        })
    }
}

/// The `level` with its solid quads a pixel larger all around, and in place of where they sample the atlas how large
/// they were: `quads.wgsl` has their edges fade by that, as they are seen aslant and move by parts of a pixel.
fn soft(level: &panels::Level) -> panels::Level {
    let mut level = level.clone();
    let quads = level.solid.iter_mut().chain(&mut level.ink).filter(|quad| quad.uv == SOLID);
    for quad in quads {
        let [[left, top], [right, bottom]] = quad.rect;
        quad.rect = [[left - 1.0, top - 1.0], [right + 1.0, bottom + 1.0]];
        quad.uv = [[2.0 + right - left, 2.0 + bottom - top]; 2];
    }
    level
}

/// The view on a screen in a frame: how the space of its levels lies in the world, and the opening before it, whose
/// size is in that space.
#[derive(Clone)]
pub(super) struct Opening {
    small: Arc<Small>,
    origin: [f32; 3],
    axes: [[f32; 3]; 3],
    size: [f32; 2],
    radius: f32,
    shows: f32,
}

impl Opening {
    /// Where the opening is in the space of the levels, down its z.
    const AT: f32 = IN * PIXEL / FLAT - RADIUS;

    /// What a world may sway about: as much of it shows as who is at the world's eye can read of it.
    pub fn about(&self, eyes: &[Eye]) -> About {
        let middle = [0, 1, 2].map(|n| self.origin[n] + Opening::AT * self.axes[2][n]);
        let shows = self.reads(self.within([0.0; 3]));
        About { screen: self.screen(), middle, shows, in_view: is_in_view(middle, eyes) }
    }

    /// This, where `place` takes it.
    pub fn taken(self, place: &Place) -> Opening {
        Opening { origin: place.at(self.origin), axes: self.axes.map(|axis| place.along(axis)), ..self }
    }

    /// Where `at` in the world is in the space of the levels.
    fn within(&self, at: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = self.axes;
        let from = array::from_fn(|n| at[n] - self.origin[n]);
        let whole = dot(x, cross(y, z));
        [cross(y, z), cross(z, x), cross(x, y)].map(|across| dot(across, from) / whole)
    }

    /// How much of it shows to an eye `at` a place in the space of its levels.
    fn shows(&self, at: [f32; 3]) -> f32 {
        self.shows * self.reads(at)
    }

    /// How much of it that can read, of 1.
    fn reads(&self, at: [f32; 3]) -> f32 {
        let from = [at[0], at[1], (at[2] - Opening::AT) * FLAT];
        let away = dot(from, from).sqrt();
        let share = |is: f32, [first, all]: [f32; 2]| {
            let share = ((is - first) / (all - first)).clamp(0.0, 1.0);
            share * share * (3.0 - 2.0 * share)
        };
        let em = BODY * RADIUS / away;
        share(em, READS) * share(from[2] / away, ASIDE)
    }

    /// Where who looks from a place in the world this way, as long as 1, looks on the view, and how far away that is;
    /// if they look through the opening, and it shows. Beside the view, which lies deeper, that is its nearest pixel.
    pub fn looked_on(&self, [from, towards]: [[f32; 3]; 2]) -> Option<(Looked, f32)> {
        let eye = self.within(from);
        let ahead = self.within(array::from_fn(|n| from[n] + towards[n]));
        let way: [f32; 3] = array::from_fn(|n| ahead[n] - eye[n]);
        let to = |z: f32| {
            let far = (z - eye[2]) / way[2];
            ([0, 1].map(|n| eye[n] + far * way[n]), far)
        };
        let (through, _) = to(Opening::AT);
        let beyond = [0, 1].map(|n| (through[n].abs() - self.size[n] / 2.0 + self.radius).max(0.0));
        let is_in = way[2] < 0.0 && self.shows(eye) > 0.5 && beyond[0].hypot(beyond[1]) <= self.radius;
        let room = self.small.glass.room();
        let ([x, y], far) = to(-RADIUS);
        let on = |side: u32, by: f32| (side as f32 / 2.0 + by / PIXEL).clamp(0.0, side as f32 - 1.0);
        let at = [on(room.pixel_width, x), on(room.pixel_height, -y)];
        is_in.then_some((Looked { at, nth: self.small.nth }, far))
    }

    /// What it shows, in levels.
    pub fn levels(&self) -> &[Level] {
        &self.small.levels
    }

    /// The node of its thing, and which of the screens of that it is on.
    pub fn screen(&self) -> (NodeId, u8) {
        (self.small.node, self.small.glass.screen)
    }

    /// What `world.wgsl` is told of its ground for `eye`, if that can read it. The ground comes first, and then all
    /// else out of its colour: half see-through, it would show how it is put together.
    pub fn pane(&self, eye: &Eye) -> Option<Pane> {
        let Glass { middle, axes: [right, up, _], size, radius, .. } = self.small.glass;
        let [right, up] = [right, up].map(|way| [way[0], way[1], way[2], -dot(way, middle)]);
        let shows = (2.0 * self.shows(self.within(eye.at))).min(1.0);
        let pane = Pane { clip: eye.world_behind, right, up, size, radius, shows, ground: ground() };
        (shows > 0.0).then_some(pane)
    }

    /// What `quads.wgsl` is told of it for `eye`, once that has its ground.
    pub fn told(&self, eye: &Eye) -> Option<Told> {
        let at = self.within(eye.at);
        let shows = 2.0 * self.shows(at) - 1.0;
        let [x, y, z] = self.axes.map(|[x, y, z]| [x, y, z, 0.0]);
        let [a, b, c] = self.origin;
        let clip = multiply(&eye.world_behind, &[x, y, z, [a, b, c, 1.0]]);
        let Opening { size, radius, .. } = *self;
        (shows > 0.0).then_some(Told { clip, size, radius, shows, eye: at, opening: Opening::AT, ground: ground() })
    }
}

/// What `world.wgsl` is told of the ground of a view, as it lays it out: what takes the world to clip space; how far to
/// the right of the screen's middle, and how far up, a place in its part is; how large the screen is, and how round its
/// corners are; and how much of the ground shows, and its colour.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Pane {
    clip: Matrix,
    right: [f32; 4],
    up: [f32; 4],
    size: [f32; 2],
    radius: f32,
    shows: f32,
    ground: [f32; 4],
}

/// Whether one of these `eyes` sees what is `at` this place in the world.
fn is_in_view(at: [f32; 3], eyes: &[Eye]) -> bool {
    eyes.iter().any(|eye| {
        let to = |n: usize| dot([0, 1, 2].map(|c| eye.world_behind[c][n]), at) + eye.world_behind[3][n];
        let away = to(3);
        away > 0.0 && to(0).abs() < away && to(1).abs() < away
    })
}

fn ground() -> [f32; 4] {
    GROUND.color().map(|part| f32::from(part) / 255.0)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn cross([a, b, c]: [f32; 3], [x, y, z]: [f32; 3]) -> [f32; 3] {
    [b * z - c * y, c * x - a * z, a * y - b * x]
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        f32::consts::{FRAC_PI_2, FRAC_PI_4, PI},
        time::Duration,
    };

    use glasses::Quat;
    use models::{Corner, Detail, Placed, Pose, Screen, name, screen_around};
    use panels::{Kept, Layout};
    use s4_conduit::{
        s4_protocol::{Document, Route},
        s4_rui::{View, view},
    };

    use super::*;
    use crate::{
        gpu::cube,
        scene::{PANELS, Scene, VIEWPORT, runs},
    };

    /// The screen of a `board`, so large, and the radius of its corners.
    const SIZE: [f32; 2] = [0.9, 0.6];
    const RADIUS: f32 = 0.2;

    /// A red cube, 1 m wide, with a round dark screen on its front, called `front`.
    pub fn board() -> (Model, [Group; 2]) {
        let (mut model, cube) = cube(Material::Satin, Detail::High);
        let [x, y] = SIZE.map(|side| side / 2.0);
        let (up, out) = ([0.0, 0.0, 1.0], 0.51);
        let round = |quarter: usize| {
            let [right, above] = [[1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]][quarter];
            (0..=8).map(move |n| {
                let (sin, cos) = (FRAC_PI_2 * (quarter as f32 + n as f32 / 8.0)).sin_cos();
                [right * (x - RADIUS) + RADIUS * cos, above * (y - RADIUS) + RADIUS * sin, out]
            })
        };
        let corner = |at| Corner { at, normal: up, color: [12, 24, 22], open: 255 };
        let corners: Vec<_> = (0..4).flat_map(round).map(corner).collect();
        let triangles = (1..corners.len() as u16 - 1).map(|n| [0, n, n + 1]).collect();
        let screen = Group { corners, triangles };
        let material = Material::Screen(0);
        model.groups.push(Placed { group: name(&screen.write().unwrap()), material, ..model.groups[0] });
        let (across, down) = ([2.0 * x, 0.0, 0.0], [0.0, -2.0 * y, 0.0]);
        model.screens = vec![Screen { name: "front".into(), corner: [-x, y, out], across, down }];
        (model, [cube, screen])
    }

    fn glass() -> Glass {
        let (model, groups) = board();
        Glass::of(&model, &groups.map(Arc::new), "front", 18).unwrap()
    }

    fn small() -> Arc<Small> {
        let glass = glass();
        let view = Layout::empty(glass.room()).draw(&mut Kept::default());
        Arc::new(Small::new(7, glass, 3, view.levels()))
    }

    /// The view on a board so far ahead of the eye, in the world's metres, turned so far about its middle.
    fn opening(away: f32, turned: f32) -> Opening {
        let small = small();
        let (sin, cos) = (turned / 2.0).sin_cos();
        let middle = Pose { at: [0.0, 0.0, -away], turn: [0.0, sin, 0.0, cos], ..Pose::IDENTITY };
        let on = Pose { at: small.glass.middle.map(|c| -c), ..Pose::IDENTITY };
        let place = Place::new(&middle).of(&on);
        small.at(&[place, place], 1.0).unwrap()
    }

    /// Where the eye looks on it, towards what is so far to the right and up there.
    fn looks(opening: &Opening, away: f32, [right, up]: [f32; 2]) -> Option<([f32; 2], f32)> {
        let long = (right * right + up * up + away * away).sqrt();
        let (looked, far) = opening.looked_on([[0.0; 3], [right, up, -away].map(|c| c / long)])?;
        assert_eq!(looked.nth, 3);
        Some((looked.at, far))
    }

    /// A picture shows the more the larger it looks: as one in a room that one looks into does, not one far away, from
    /// the edge or from behind. The world is to go about its middle, and as with a view that is in view or not.
    #[test]
    fn a_picture_shows_as_large_as_it_looks() {
        let (model, _) = board();
        let scene = Scene::new(Duration::ZERO, Quat::IDENTITY, FRAC_PI_4, None, &[const { None }; PANELS]);
        let eyes = scene.eyes([1280, 800]);
        let about = |away: f32, turned: f32| {
            let (sin, cos) = (turned / 2.0).sin_cos();
            let pose = Pose { at: [0.0, 0.0, -away], turn: [0.0, sin, 0.0, cos], ..Pose::IDENTITY };
            On::of(&model, "front", &[Place::new(&pose); 2]).unwrap().about(7, &eyes)
        };
        let near = about(4.0, 0.0);
        assert_eq!((near.screen, near.middle), ((7, 0), [0.0, 0.0, 0.51 - 4.0]));
        for (away, turned, shows) in [(8.0, 0.0, 1.0..2.0), (45.0, 0.0, 0.0..0.3), (8.0, PI, 0.0..1e-3)] {
            assert!(shows.contains(&about(away, turned).shows), "{away} {turned}: {}", about(away, turned).shows);
        }
        // The same one, as they look past it or behind them, turned to face them.
        for (at, turned, in_view) in
            [([0.0, 0.0, -4.0], 0.0, true), ([4.0, 0.0, -4.0], -0.8, false), ([0.0, 0.0, 4.0], PI, false)]
        {
            let (sin, cos) = (turned / 2.0f32).sin_cos();
            let places = [Place::new(&Pose { at, turn: [0.0, sin, 0.0, cos], ..Pose::IDENTITY }); 2];
            let picture = On::of(&model, "front", &places).unwrap().about(7, &eyes);
            let view = small().at(&places, 1.0).unwrap().about(&eyes);
            assert!(picture.shows > 1.0 && view.shows > 0.6, "{at:?}: {} {}", picture.shows, view.shows);
            assert_eq!((picture.in_view, view.in_view), (in_view, in_view), "{at:?}");
        }
        assert!(about(8.0, 1.0).shows < about(8.0, 0.0).shows && about(8.0, FRAC_PI_2).shows < 0.6);
    }

    /// A model's screen is found by its name, with its size and how round it is; and a view on it has as much room as
    /// there is, with 18 characters across.
    #[test]
    fn a_glass_is_as_the_screen_is() {
        let glass = glass();
        assert!((glass.radius - RADIUS).abs() < 0.01, "{glass:?}");
        assert!(
            glass.size == SIZE && glass.part == 1 && glass.axes == [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
        );
        let room = glass.room();
        assert_eq!(room.columns, 18);
        let tall = [room.pixel_width, room.pixel_height].map(|side| side as f32 * glass.pixel());
        assert!(tall[0] < SIZE[0] - RADIUS / 2.0 && tall[1] < SIZE[1] && tall[1] > 0.7 * SIZE[1], "{tall:?}");
        assert!(room.rows as f32 * LINE_HEIGHT * BODY <= room.pixel_height as f32);
        let (mut model, groups) = board();
        let groups = groups.map(Arc::new);
        assert_eq!(Glass::of(&model, &groups, "back", 18), None);
        // One with no room for a line.
        model.screens[0].down = [0.0, -0.05, 0.0];
        assert_eq!(Glass::of(&model, &groups, "front", 18), None);
    }

    /// A view has the size that an app made the screen around, to about a pixel, however many characters go across.
    /// Twice as many are half as large.
    #[test]
    fn a_view_is_as_large_as_its_screen_was_made_for() {
        for (view, round) in [([0.4, 0.3], 0.0), ([0.4, 0.3], 0.1), ([1.05, 0.7], 0.06), ([0.2, 0.52], 0.02)] {
            let of = |columns| Glass { size: screen_around(view, round), radius: round, columns, ..glass() };
            for columns in [18, 36] {
                let (room, pixel) = (of(columns).room(), of(columns).pixel());
                let is = [room.pixel_width, room.pixel_height].map(|side| side as f32 * pixel);
                let as_said = |n: usize| (is[n] - view[n]).abs() < 1.1 * pixel;
                assert!(as_said(0) && as_said(1), "{is:?} {view:?}");
                assert_eq!(room.columns, columns);
            }
            assert!((IN * of(18).pixel() * 17.0 / view[0] - 1.0).abs() < 0.05);
            assert!((of(36).pixel() * 2.0 / of(18).pixel() - 1.0).abs() < 1e-3);
        }
    }

    /// The look is on the pixel that shows where it goes, and as far as that is; on none past the round edge.
    #[test]
    fn the_look_is_on_what_shows_there() {
        let (opening, glass) = (opening(1.5, 0.0), glass());
        let room = glass.room();
        let middle = [room.pixel_width, room.pixel_height].map(|side| side as f32 / 2.0);
        let deep = IN * glass.pixel();
        let ([x, y], far) = looks(&opening, 1.5, [0.0, 0.0]).unwrap();
        assert!((x - middle[0]).abs() < 0.01 && (y - middle[1]).abs() < 0.01 && (far - 1.5 - deep).abs() < 1e-3);
        let ([x, y], _) = looks(&opening, 1.5, [0.1, 0.05]).unwrap();
        // It goes on behind the opening.
        let on = [0.1, 0.05].map(|by| by * (1.5 + deep) / 1.5 / glass.pixel());
        assert!((x - middle[0] - on[0]).abs() < 0.01 && (y - middle[1] + on[1]).abs() < 0.01, "{x} {y}");
        let [right, up] = SIZE.map(|side| side / 2.0);
        assert!(
            looks(&opening, 1.5, [right - 0.01, 0.0]).is_some() && looks(&opening, 1.5, [0.0, up - 0.01]).is_some()
        );
        for past in [[right + 0.01, 0.0], [0.0, up + 0.01], [right - 0.02, up - 0.02]] {
            assert_eq!(looks(&opening, 1.5, past), None);
        }
    }

    /// Who looks through the opening is always on the view, also from the side, where they see past its edge: on what is
    /// nearest there, as the one of two buttons that is at their height.
    #[test]
    fn no_look_through_the_opening_misses_the_view() {
        let room = glass().room();
        let buttons = view::column().gap(0.0).button("Water", 1).button("Sow", 2);
        let root = Box::new(View::new(buttons).into_protocol());
        let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        let page = Layout::new(&document, room).clear().draw(&mut Kept::default());
        let &(first, Some([[_, top], [_, bottom]])) = &page.targets()[0] else { panic!() };
        let up = (room.pixel_height as f32 / 2.0 - (top + bottom) / 2.0) * glass().pixel();
        for turned in [-0.9f32, 0.0, 0.9] {
            let (opening, (sin, cos)) = (opening(1.5, turned), turned.sin_cos());
            let mut edges = [f32::MAX, f32::MIN];
            for n in -100..=100 {
                let across = 0.6 * n as f32 / 100.0;
                // Along the screen, as it is turned.
                let Some(([x, y], _)) = looks(&opening, 1.5 + across * sin, [across * cos, up]) else { continue };
                assert!((0.0..room.pixel_width as f32).contains(&x) && (0.0..room.pixel_height as f32).contains(&y));
                assert_eq!(page.target([x, y]), Some(first), "{turned}: {x} {y}");
                edges = [edges[0].min(x), edges[1].max(x)];
            }
            assert!(edges[0] < 10.0 && edges[1] > room.pixel_width as f32 - 10.0, "{turned}: {edges:?}");
        }
    }

    /// What is pressed on it is lighter at once.
    #[test]
    fn what_is_pressed_on_it_is_lighter() {
        let glass = glass();
        let root = Box::new(View::new(view::column().button("Water", ())).into_protocol());
        let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        let (layout, mut kept) = (Layout::new(&document, glass.room()).clear(), Kept::default());
        let rests = |view: &panels::View| {
            let small = Small::new(7, glass.clone(), 3, view.levels());
            let runs = runs(&[&small.levels], Duration::ZERO, Quat::IDENTITY);
            let mut vertices = runs.iter().flat_map(|run| &run.parts).flat_map(|part| part.iter());
            vertices.any(|vertex| vertex.color == Role::Raised.color())
        };
        let view = layout.draw(&mut kept);
        layout.select(&view, &mut kept, Some(view.targets()[0].0));
        assert!(rests(&view) && !rests(&layout.draw(&mut kept)));
    }

    /// It can be read from near by and not from afar, nor from far aside or behind: then the look is on none either.
    #[test]
    fn it_shows_to_who_can_read_it() {
        let shows = |away, turned| looks(&opening(away, turned), away, [0.0; 2]).is_some();
        assert!(shows(1.5, 0.0) && shows(1.5, 0.9) && shows(1.5, -0.9));
        assert!(!shows(16.0, 0.0) && !shows(1.5, 1.45) && !shows(1.5, 3.0));
        let nothing = [const { None }; PANELS];
        let scene = Scene::new(Duration::ZERO, Quat::IDENTITY, 0.8, None, &nothing);
        let eye = &scene.eyes([VIEWPORT.pixel_width, VIEWPORT.pixel_height])[0];
        // Its ground comes first, and then what is on it.
        let shares = [8.0, 13.5, 14.5, 18.0].map(|away| {
            let opening = opening(away, 0.0);
            [opening.pane(eye).map(|pane| pane.shows), opening.told(eye).map(|told| told.shows)]
        });
        let [near, [ground, on_it], further, afar] = shares;
        assert!(near == [Some(1.0); 2] && afar == [None; 2], "{shares:?}");
        assert!(ground == Some(1.0) && on_it.is_some_and(|shows| shows < 0.9), "{shares:?}");
        assert!(further[0].is_some_and(|shows| shows < 0.9) && further[1].is_none(), "{shares:?}");
    }
}
