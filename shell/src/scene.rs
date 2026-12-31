//! What a frame shows, and the cameras that show it: the head's eye, looking down
//! its -z with its y up, through a perspective of the glasses' field of view; or,
//! on a screen side by side, each of the wearer's two eyes, half their distance
//! apart either side of it along the head's x, looking the same way, each through
//! its half of the screen. The eyes turn with the head about the neck's pivot
//! (`glasses::NECK`), so that near things shift against far ones. The origin is
//! on the pivot's upright axis, at the height of the eye of a head held level,
//! and the ring of panels is centred on it: facing a panel, the head's eye is on
//! the panel's centre line.
//!
//! It shows boxes, drawn lit by `boxes.wgsl`, and quads, built here and drawn by
//! `quads.wgsl` in the shapes of `panels`' atlas: a ring of panels in the world,
//! which stays where it is as the head turns, each showing an app's view, with the
//! boxes of its volumes in front of it, or a line of the shell's own, or nothing at all;
//! a small reticle on the head, which turns with it, as far as what it is on; and last, there too,
//! the marker that the microphone is open. These show over everything.
//! Distances are in metres.
//!
//! The head's eye, between the two, is where the gaze and the panel faced are
//! seen from; `spatial` fits the boxes for wherever either eye may be.

use std::{
    borrow::Cow,
    collections::HashMap,
    f32::consts::{PI, TAU},
    iter, mem, slice,
    sync::{Arc, LazyLock},
    time::Duration,
    vec,
};

use glasses::{NECK, Quat};
use panels::{
    CH, Color, DIP, GOES, LINE_HEIGHT, Motion, Moving, Pictured, Pill, Quad, RIM, RING, Raised, Rect, Role, SWAY,
    SWING, Swipe, TURN, Target, Uv, Way,
};
use s4_conduit::{
    panel,
    s4_protocol::{NodeId, Viewport},
};
use spatial::{Ball, Cuboid, Matrix, Panel, VIEW_BOXES};

use crate::{
    gpu::{MOST, Picture},
    voice::{MARKER_HALF, MARKER_QUADS, Marker},
};

/// The nearest that is drawn, in metres. Nothing is too far.
const NEAR: f32 = 0.1;
/// The panels in the ring around the viewer, the first ahead of where the head faced
/// at the start and the next ones turning left, each as far, with its middle at the eye's height.
/// One that asks for nothing has as many whole pixels as fit 1.2 m by 0.8 m.
pub const PANELS: usize = 8;
pub(crate) const RADIUS: f32 = 2.5;
/// How far right of a panel's middle that of one at the side is, as a part of the way to the next panel:
/// 15°. The panel begins 8° right of what is straight ahead, for half a metre to be free there two
/// metres away, and ends 22° right of it: with the head turned a little an eye, which sees 20° to each
/// side, has all of both.
const ASIDE: f32 = 1.0 / 3.0;
/// How far further up a panel at the top is, or down one at the bottom, in its pixels: it begins 10.9° above what is
/// straight ahead, or ends as far below, and a bar there is 10° up or down, within the picture, which ends at 11.8° on
/// the Air 2 Pro.
const RAISED: f32 = 72.0;
const PANEL_PIXELS: [u32; 2] = [(1.2 / PIXEL) as u32, (0.8 / PIXEL) as u32];
/// A panel's pixel, in metres: about one of the Air 2 Pro's at the ring's distance,
/// where they show 47 pixels a degree.
pub(crate) const PIXEL: f32 = RADIUS * PI / 180.0 / 47.0;
/// How far a panel's middle is from the eye that faces it, 2.42 m.
const FAR: f32 = RADIUS + NECK.to_eye[2];
/// How near a panel's middle comes to the eye before what else would be before it, in metres, and how long it takes. It
/// is assumed that an app has nothing of its world nearer than that: nothing checks it.
const NEAREST: f32 = 1.35;
const COMES: Duration = Duration::from_millis(700);
/// How long it stays there once nothing is near, as something may soon be again.
const STAYS: Duration = Duration::from_millis(1500);
/// How far apart the eyes are, in a panel's pixels, 68: the height of what is half as far as its
/// panel (`panels`' `height.rs`).
const EYES: f32 = NECK.ipd / PIXEL;
/// The size of a view's body text, the em in pixels.
pub(crate) const BODY: f32 = 24.0;
/// The size of a panel that asks for nothing.
pub const VIEWPORT: Viewport = viewport(PANEL_PIXELS);
/// The size of one at the side, on the glasses and of a wide window.
pub const SIDE: Viewport = sized([600, 960]);

/// The sizes of the panels that stand elsewhere: at first those on the glasses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sizes {
    pub side: Viewport,
    /// That of one at the top or the bottom.
    pub top: Viewport,
}

impl Default for Sizes {
    fn default() -> Sizes {
        Sizes { side: SIDE, top: VIEWPORT }
    }
}

impl Sizes {
    /// The size of a panel at `place`.
    pub fn at(self, place: Option<panel::Place>) -> Viewport {
        match place {
            None => VIEWPORT,
            Some(panel::Place::Side) => self.side,
            Some(panel::Place::Top | panel::Place::Bottom) => self.top,
        }
    }
}

/// The size of a panel of so many pixels, all of which is its app's view's, with as many `ch` across
/// and lines down of body text as fit.
const fn viewport([width, height]: [u32; 2]) -> Viewport {
    let (columns, rows) = (width as f32 / (CH * BODY), height as f32 / (LINE_HEIGHT * BODY));
    Viewport { columns: columns as u32, rows: rows as u32, pixel_width: width, pixel_height: height }
}

/// The size of a panel of so many `pixels`, for a constant. It panics at one with room for more text
/// than `VIEWPORT` has, by which `MAX_VERTICES` goes.
pub const fn sized(pixels: [u32; 2]) -> Viewport {
    let size = viewport(pixels);
    assert!(panels::max_quads(size) <= panels::max_quads(VIEWPORT), "a panel has room for too much text");
    size
}

/// The size of the panel of the shell's own menu, for what stands on it.
pub(crate) const MENU: Viewport = sized([600, 900]);
/// How far its upper left corner is left of the middle of the panel ahead, and above it, in pixels: beside that
/// panel, and nearer to it than the next one.
const CORNER: [f32; 2] = [854.0, 494.0];

/// The size of a panel so `wide`, in pixels, with as many whole lines as `high` has room for, but for no more text
/// than `VIEWPORT` has.
pub fn reaching(wide: u32, high: u32) -> Viewport {
    let size = viewport([wide, high]);
    let rows = size.rows.min(VIEWPORT.columns * VIEWPORT.rows / size.columns.max(1));
    Viewport { rows, pixel_height: (rows as f32 * LINE_HEIGHT * BODY).ceil() as u32, ..size }
}

/// What the keys on the screen have of it, for text of the same size.
pub(crate) const PAD: Viewport = {
    let (columns, rows) = (55, 11);
    Viewport {
        columns,
        rows,
        pixel_width: columns * VIEWPORT.pixel_width / VIEWPORT.columns,
        pixel_height: rows * VIEWPORT.pixel_height / VIEWPORT.rows,
    }
};
/// The most quads a panel shows besides an app's view, for which there are at most
/// `panels`' most for `VIEWPORT`, as they go by the text there is room for: the view's chrome.
pub(crate) const CHROME_QUADS: usize = 512;
/// The most vertices a frame draws for each eye: what each panel shows, the keys on the
/// screen, which are over the one view typed in, the shell's own menu, the view on a thing's screen, and what
/// is behind that, the reticle, and the marker of the microphone. About 305,500, 8.6 MB of each
/// display buffer's vertex buffer, which the eyes share.
pub(crate) const MAX_VERTICES: usize = 6
    * (PANELS * (panels::max_quads(VIEWPORT) + CHROME_QUADS)
        + panels::max_quads(PAD)
        + panels::max_quads(MENU)
        + CHROME_QUADS
        + panels::max_quads(MOST)
        + 3
        + MARKER_QUADS);
/// How far past a panel's edge the look turns before another panel is ahead, and
/// how steeply pitched a head holds the panel it had ahead.
const PAST: f32 = 5f32.to_radians();
const STEEP: f32 = 60f32.to_radians();
/// Half the side of the reticle's quad where it is `FAR`; elsewhere it is made to look as large.
/// The quad is 28 of the glasses' pixels across, its ring 19 of them, 0.4°, drawn 2 wide with a
/// pixel of rim either side: a small letter of body text shows in it.
const RETICLE_HALF_SIDE: f32 = 14.0 * PIXEL * FAR / RADIUS;
/// How much higher the reticle is than what it is on, as `panels`' `height.rs` has it: a hair, to
/// be over it.
const HAIR: f32 = 0.2;
/// How far above where the head faces the microphone's marker is on glasses, in a panel's pixels, or below
/// that ([`Scene::marks`]): about 9°, clear of what the reticle is on, and within the
/// picture.
pub(crate) const MARKER_UP: f32 = 410.0;
/// How much nearer to white the face is of what is pressed down.
const LIGHT: f32 = 0.35;
/// The neck's pivot: on the upright axis through the origin, below it by as much
/// as the eye is above the pivot.
const PIVOT: [f32; 3] = [0.0, -NECK.to_eye[1], 0.0];
/// The colour behind all that shows on glasses: nearly black, which lets the room through.
const DARK: [f32; 4] = [0.02, 0.02, 0.08, 1.0];
/// The most boxes a frame draws for each eye, about 25,000 triangles: each view's
/// share, as `spatial` places at most, for each panel.
pub(crate) const MAX_BOXES: usize = PANELS * VIEW_BOXES;

/// How long a pill takes to fade away, or to come back.
pub(crate) const FADES: Duration = Duration::from_millis(200);

/// A box as `boxes.wgsl` reads it, an instance of the unit cube: what takes the
/// cube into the world, and its colour, opaque.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Instance {
    pub model: Matrix,
    pub color: Color,
}

/// A corner of a face of the unit cube, as `boxes.wgsl` reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Point {
    pub at: [f32; 3],
    /// The face's, outwards.
    pub normal: [f32; 3],
}

/// The unit cube: the four corners of each face, with its normal, and its two
/// triangles, each counter-clockwise seen from outside.
pub(crate) const CUBE_POINTS: usize = 24;
pub(crate) const CUBE_INDICES: usize = 36;
pub(crate) static CUBE: LazyLock<([Point; CUBE_POINTS], [u16; CUBE_INDICES])> = LazyLock::new(|| {
    let points = std::array::from_fn(|i| {
        let (axis, sign) = (i / 8, if i % 8 < 4 { 1.0 } else { -1.0 });
        let unit = |axis: usize| -> [f32; 3] { std::array::from_fn(|c| if c == axis % 3 { 1.0 } else { 0.0 }) };
        let normal = unit(axis).map(|c| c * sign);
        // Across and up the face: their cross product is its normal, so its corners
        // go counter-clockwise round it.
        let (across, up) = if sign > 0.0 { (unit(axis + 1), unit(axis + 2)) } else { (unit(axis + 2), unit(axis + 1)) };
        let [a, b] = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]][i % 4];
        Point { at: std::array::from_fn(|c| 0.5 * (normal[c] + a * across[c] + b * up[c])), normal }
    });
    (points, std::array::from_fn(|i| (i / 6 * 4 + [0, 1, 2, 0, 2, 3][i % 6]) as u16))
});

/// A quad's corner, as `quads.wgsl` reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    /// Where, in its draw's space.
    pub at: [f32; 3],
    /// Where in the texture.
    pub uv: [f32; 2],
    pub color: Color,
    /// And further in, as [`Quad::inner`] says.
    pub inner: Color,
}

/// How far something came from as it went over to where it is, in pixels, and since when, by
/// the monotonic clock; or that it did not.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Went {
    pub from: f32,
    pub since: Duration,
}

impl Went {
    /// How much of the way is still to go at `time`, evenly.
    fn to_go(self, time: Duration) -> f32 {
        1.0 - time.saturating_sub(self.since).div_duration_f32(GOES).min(1.0)
    }

    /// How far it still is away at `time`: it slows down towards the end.
    pub fn away(self, time: Duration) -> f32 {
        self.from * self.to_go(time).powi(3)
    }

    /// The same, evenly and in `FADES`, of how much there is to see of a pill.
    fn fades(self, time: Duration) -> f32 {
        self.from * (1.0 - time.saturating_sub(self.since).div_duration_f32(FADES).min(1.0))
    }

    /// The same, but it goes a little past where it goes, and back.
    fn springs(self, time: Duration) -> f32 {
        const SPRING: f32 = 2.2;
        let to_go = self.to_go(time);
        self.from * to_go * to_go * ((SPRING + 1.0) * to_go - SPRING)
    }
}

/// What has a place: the level of a node, what goes over in one, what is to press, and the pills of a
/// scroll.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Of {
    Level(NodeId),
    Going(NodeId),
    Press(Target),
    Pills(NodeId),
}

/// How far in front of the panel a level is, how far from the left what goes over in a node,
/// how far out of its level what is to press, or how much there is to see of pills; and how it came
/// there.
pub(crate) struct Place {
    pub of: Of,
    pub at: f32,
    pub went: Went,
}

/// Has what is elsewhere in `levels`, those `drawn`, than in the `places` it had, go there from
/// `now`, and a level that is new rise from the panel: the places now.
pub(crate) fn go(levels: &mut [Level], drawn: &[panels::Level], places: &[Place], now: Duration) -> Vec<Place> {
    let mut there = Vec::new();
    // How what is `at` a place came there: if it is new, from as far away as `first`; and from
    // no further to the right than `most`.
    let mut came = |of, at, first, most: f32| {
        let went = match places.iter().find(|was| was.of == of) {
            Some(was) if was.at == at => was.went,
            Some(was) => {
                let away = if matches!(of, Of::Pills(_)) { was.went.fades(now) } else { was.went.away(now) };
                Went { from: was.at + away - at, since: now }
            }
            None => Went { from: first, since: now },
        };
        let went = Went { from: went.from.min(most), ..went };
        there.push(Place { of, at, went });
        went
    };
    for (level, on) in levels.iter_mut().zip(drawn) {
        level.rose = on.node.map_or(level.rose, |node| came(Of::Level(node), on.height, -on.height, f32::INFINITY));
        for (moving, goes) in &mut level.moving {
            if let Motion::Goes(node) = moving.motion {
                // Nothing cuts it, so it sets out in its box: to the left it does anyway, as no
                // place is left of a box.
                *goes = came(Of::Going(node), moving.left, 0.0, moving.right);
            }
        }
        // What has the focus comes nearer from where it rests, and what is pressed goes down.
        let rising = on.raised.iter().filter_map(|raised| {
            let went = came(Of::Press(raised.target?), raised.out, raised.rest - raised.out, f32::INFINITY);
            (raised.is_down() || went.away(now) != 0.0).then(|| (raised.clone(), went))
        });
        level.rising = rising.collect();
        for (pill, shows, went) in &mut level.pills {
            *went = came(Of::Pills(pill.scroll), f32::from(*shows), 0.0, f32::INFINITY);
        }
    }
    there
}

/// Where the user looks on a panel, and where they would without the head's tremble, which
/// what goes counter to the head goes by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    pub gaze: [f32; 2],
    pub steady: [f32; 2],
}

/// The look of what does not tremble.
impl From<[f32; 2]> for Aim {
    fn from(gaze: [f32; 2]) -> Aim {
        Aim { gaze, steady: gaze }
    }
}

/// What goes counter to the head, which turns less to reach as far: half as far across it, and
/// two thirds down. Each pixel that the look goes across it, it comes `COUNTER` pixels to meet the
/// look. Once the look leaves it, it stays
/// there, but for what keeps it in sight. It covers what it would on its panel, however far in
/// front of that it is, and so the look meets it there, to a pixel and a half, however the head
/// turns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Counter {
    /// Where its middle rests on its panel, and how far it goes to each side of that.
    pub middle: [f32; 2],
    pub half: [f32; 2],
    /// How far below its middle that of the microphone's marker is, or above if less than 0, if that ever goes with
    /// it.
    pub marker: Option<f32>,
}

/// Across and down: 0 is what stands still. Less down, for a key to be as hard to miss either
/// way, and for all the keys to be in sight from the field over them.
const COUNTER: [f32; 2] = [1.0, 0.5];

/// How far from the look an eye sees, across and down, in pixels: half of the glasses' 1920 by
/// 1080, and a little less.
const SIGHT: [f32; 2] = [940.0, 530.0];
/// How far within that the marker is kept that goes with it, in pixels, and how far the look goes past the middle of the
/// keys before one before the head is on their other side: for it to stay as the head trembles.
const INSIDE: f32 = 30.0;
/// How much of an eye's picture has all of the marker as it comes to the keys on the screen: with `INSIDE` it does.
const WELL: f32 = 0.96;
/// Which part of its way it slows down in, before and past where it would stop at once.
const EASES: f32 = 1.0 / 6.0;

/// `way`, but at most `most` to either side: it slows down to that from so many `pixels` before.
fn eased(way: f32, most: f32, pixels: f32) -> f32 {
    let over = (way.abs() - (most - pixels)).clamp(0.0, 2.0 * pixels);
    (way.abs().min(most + pixels) - over * over / (4.0 * pixels)).copysign(way)
}

impl Counter {
    /// The farthest it goes from where it rests.
    pub fn reach(half: [f32; 2]) -> [f32; 2] {
        let looked = Counter::looked(half);
        std::array::from_fn(|i| COUNTER[i] * looked[i])
    }

    /// How far the look goes on the panel, to go so many `pixels` across it and down.
    pub fn looked(pixels: [f32; 2]) -> [f32; 2] {
        std::array::from_fn(|i| pixels[i] / (1.0 + COUNTER[i]))
    }

    /// Where the user looks on it, from its middle, wherever that is by then.
    pub fn under(&self, aim: Aim) -> [f32; 2] {
        let away = self.away(aim.steady);
        std::array::from_fn(|i| aim.gaze[i] - self.middle[i] - away[i])
    }

    /// How far it is from where it rests as the user looks at `gaze`.
    fn away(&self, gaze: [f32; 2]) -> [f32; 2] {
        let reach = Counter::reach(self.half);
        std::array::from_fn(|i| {
            let (off, pixels) = (gaze[i] - self.middle[i], (EASES * reach[i]).max(1.0));
            let comes = eased(-COUNTER[i] * off, reach[i], pixels);
            let marked = self.marker.filter(|at| i == 1 && at * (comes - off) > 0.0);
            let half = marked.map_or(self.half[i], |at| at.abs() + MARKER_HALF[1] + INSIDE);
            (off + eased(comes - off, SIGHT[i] - half, pixels)).clamp(-reach[i], reach[i])
        })
    }
}

/// A level of what a panel shows, placed in the world: the vertices of its solid
/// quads, and of its ink, over them, where they rest.
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    /// Where the panel stands that it is on, and that one's size.
    pub panel: Stand,
    pub size: Viewport,
    /// Its middle, in the panel's pixels, which comes straight to the eye as it rises.
    pub middle: [f32; 2],
    pub solid: Vec<Vertex>,
    pub ink: Vec<Vertex>,
    /// Which of its quads move, and how each came to where it rests; and how the level came
    /// in front of the panel.
    pub moving: Vec<(Moving, Went)>,
    pub rose: Went,
    /// How far left of where its panel stands it still is, and how far above, as a `Stand` has it, and how that came.
    pub glides: [Went; 2],
    /// Which of its quads are on their way to where they stand out, or back, or pressed.
    pub rising: Vec<(Raised, Went)>,
    /// The pills in its ink, whether each is to be seen, and since when it comes or goes.
    pub pills: Vec<(Pill, bool, Went)>,
    /// The places of pictures in its ink, and each that the app sent.
    pub pictures: Vec<(Pictured, Option<Arc<Picture>>)>,
    /// Where in its ink something goes over a picture before it, by quad.
    pub rounds: Vec<usize>,
    /// Where it is, and what is on it or stands out of it, on the panel, and how high each is.
    pub surfaces: Vec<(Rect, f32)>,
    /// Where what goes across in it shows, on the panel, and whether it has more to its left and to its right.
    pub across: Vec<(Rect, [bool; 2])>,
    /// Where the app is told of swipes, and of which.
    pub swipes: Vec<(Rect, Vec<Swipe>)>,
    /// Where something is that a press is for, or that covers that, in painter's order, and whether that is a field's
    /// text.
    pub presses: Vec<(Rect, bool)>,
    /// How it goes counter to the head, if it does.
    pub(crate) counter: Option<Counter>,
}

impl Level {
    /// Nothing, on `panel`, of this `size`.
    pub fn empty(panel: Stand, size: Viewport) -> Level {
        Level {
            panel,
            size,
            middle: [0.0; 2],
            solid: Vec::new(),
            ink: Vec::new(),
            moving: Vec::new(),
            rose: Went::default(),
            glides: [Went::default(); 2],
            rising: Vec::new(),
            pills: Vec::new(),
            surfaces: Vec::new(),
            pictures: Vec::new(),
            rounds: Vec::new(),
            across: Vec::new(),
            swipes: Vec::new(),
            presses: Vec::new(),
            counter: None,
        }
    }

    /// `level` on `panel`, of this `size`, as far in front of it as its height says, at rest. It
    /// covers what it does in its layout, and so does what stands out of it; but a thing that has
    /// the focus is seen to come nearer.
    pub fn new(panel: Stand, size: Viewport, level: &panels::Level) -> Level {
        let [mut solid, mut ink] = [&level.solid, &level.ink].map(|quads| {
            let mut vertices = placed(panel, size, quads);
            nearer(&mut vertices, panel, level.height);
            vertices
        });
        for raised in &level.raised {
            for (vertices, quads) in [(&mut solid, &raised.solid), (&mut ink, &raised.ink)] {
                if let Some(vertices) = vertices.get_mut(6 * quads.start..6 * quads.end) {
                    nearer(vertices, panel, raised.rest);
                    lift(vertices, panel, size, raised.out - raised.rest, raised.middle);
                }
            }
        }
        let moving = level.moving.iter().map(|moving| (moving.clone(), Went::default())).collect();
        let [[left, top], [right, bottom]] = level.rect;
        let middle = [(left + right) / 2.0, (top + bottom) / 2.0];
        let raised = level.raised.iter().map(|raised| (raised.rect, level.height + raised.height));
        let on = iter::once(level.rect).chain(level.covers()).map(|rect| (rect, level.height));
        let surfaces = on.chain(raised).collect();
        let pictures = level.pictures.iter().map(|pictured| (pictured.clone(), None)).collect();
        let pills = level.pills.iter().map(|pill| (pill.clone(), true, Went::default())).collect();
        let (rounds, across) = (level.rounds.clone(), level.across().collect());
        let swipes = level.swipes().map(|(rect, swipes)| (rect, swipes.to_vec())).collect();
        let empty = Level::empty(panel, size);
        Level { middle, solid, ink, moving, surfaces, pictures, rounds, pills, across, swipes, ..empty }
    }

    /// The `ink` of the marker by these keys, which goes as they do, if this is keys that have it.
    fn marked(&self, ink: &[Quad]) -> Option<Level> {
        let Level { panel, size, middle, rose, glides, counter, .. } = *self;
        let counter = counter?;
        let down = counter.marker?;
        let on_panel = |[x, y]: [f32; 2]| [counter.middle[0] + x, counter.middle[1] + down + y];
        let ink: Vec<_> = ink.iter().map(|quad| Quad { rect: quad.rect.map(on_panel), ..*quad }).collect();
        let mut ink = placed(panel, size, &ink);
        nearer(&mut ink, panel, self.surfaces.first().map_or(0.0, |&(_, height)| height));
        Some(Level { middle, ink, rose, glides, counter: Some(counter), ..Level::empty(panel, size) })
    }

    /// Whether any of it is not at rest at `time`, or a picture on its way: it is otherwise a moment
    /// later.
    fn moves(&self, time: Duration) -> bool {
        self.rose.away(time) != 0.0
            || self.glides(time)
            || self.rising.iter().any(|(_, went)| went.away(time) != 0.0)
            || self.pills.iter().any(|(.., went)| went.fades(time) != 0.0)
            || !self.moving.iter().all(|(moving, went)| rests(moving.motion, *went, time))
            || self.pictures.iter().any(|(_, picture)| picture.as_ref().is_some_and(|picture| picture.comes()))
    }

    /// Whether its panel is still on its way at `time`.
    fn glides(&self, time: Duration) -> bool {
        self.glides.iter().any(|went| went.away(time) != 0.0)
    }

    /// The vertices of its ink, if `blended`, or else of its solid quads, where they are at
    /// `time`, with the head turned as `steady` says: in parts, copied only where they are not
    /// at rest.
    fn parts(&self, blended: bool, time: Duration, steady: Quat) -> Vec<Cow<'_, [Vertex]>> {
        let vertices = if blended { &self.ink } else { &self.solid };
        // How far through each is, as the sine and the cosine of a turn.
        let [turned, (swung, _)] =
            [TURN, SWING].map(|period| (TAU * time.div_duration_f64(period).fract() as f32).sin_cos());
        let (mut parts, mut rest) = (Vec::new(), 0);
        for (moving, went) in &self.moving {
            let quads = if blended { &moving.ink } else { &moving.solid };
            if quads.is_empty() || rests(moving.motion, *went, time) {
                continue;
            }
            let [start, end] = [quads.start, quads.end].map(|quad| 6 * quad);
            // A panic here would end the shell.
            let (Some(still), Some(moved)) = (vertices.get(rest..start), vertices.get(start..end)) else { continue };
            let mut moved = moved.to_vec();
            match moving.motion {
                Motion::Turns => moved.chunks_exact_mut(6).for_each(|quad| turn(quad, turned)),
                Motion::Swings => shift(&mut moved, self.panel, [(moving.left / 2.0).min(SWAY) * swung, 0.0]),
                Motion::Goes(_) => shift(&mut moved, self.panel, [went.away(time), 0.0]),
            }
            parts.extend([Cow::Borrowed(still), Cow::Owned(moved)]);
            rest = end;
        }
        parts.push(Cow::Borrowed(&vertices[rest..]));
        for (raised, went) in &self.rising {
            // What comes up, let go or with the focus, springs a little past where it goes.
            let up = !raised.is_down() && went.from < 0.0;
            let away = if up { went.springs(time) } else { went.away(time) };
            let quads = if blended { &raised.ink } else { &raised.solid };
            if quads.is_empty() || (away == 0.0 && !raised.is_down()) {
                continue;
            }
            let shade = if blended { raised.shade } else { 0 };
            // In rising order, as a cut moves on only what comes after it.
            let [start, shaded, end] =
                [quads.start, quads.start + shade, quads.end].map(|quad| cut(&mut parts, 6 * quad));
            for part in parts.iter_mut().take(end).skip(start) {
                lift(part.to_mut(), self.panel, self.size, away, raised.middle);
            }
            let out = raised.out + away;
            // As much of its shade as it stands out.
            let share = (out / raised.most).clamp(0.0, 1.0);
            for Vertex { color, .. } in parts.iter_mut().take(shaded).skip(start).flat_map(|part| part.to_mut()) {
                color[3] = (f32::from(color[3]) * share) as u8;
            }
            // And as light as it is down from where it rests.
            let light = LIGHT * ((raised.rest - out) / (raised.rest + DIP)).clamp(0.0, 1.0);
            for Vertex { color, inner, .. } in parts.iter_mut().take(end).skip(shaded).flat_map(|part| part.to_mut()) {
                for [rgb @ .., _] in [color, inner] {
                    *rgb = rgb.map(|of| of + (light * f32::from(255 - of)) as u8);
                }
            }
        }
        let rises = self.rose.away(time);
        if rises != 0.0 {
            parts.iter_mut().for_each(|part| come(part.to_mut(), self.panel, self.size, rises, self.middle));
        }
        if let Some(counter) = self.counter
            && let Some(gaze) = look_on(steady, FORWARD, self.panel, self.size)
        {
            let away = counter.away(gaze);
            parts.iter_mut().for_each(|part| shift(part.to_mut(), self.panel, away));
        }
        for (Pill { ink, around, .. }, shows, went) in self.pills.iter().filter(|_| blended) {
            let share = f32::from(*shows) + went.fades(time);
            if share == 1.0 {
                continue;
            }
            let [start, filled, end] = [ink.start, ink.start + around, ink.end].map(|quad| cut(&mut parts, 6 * quad));
            // What is around it goes in the first third, under all of it, and that in the rest.
            for (first, last, much) in [(start, filled, 3.0 * share - 2.0), (filled, end, 1.5 * share)] {
                for vertex in parts.iter_mut().take(last).skip(first).flat_map(|part| part.to_mut()) {
                    vertex.color[3] = (f32::from(vertex.color[3]) * much.clamp(0.0, 1.0)) as u8;
                    if much <= 0.0 {
                        // All in one point, for the GPU to have nothing to blend.
                        vertex.at = [0.0; 3];
                    }
                }
            }
        }
        if self.glides(time) {
            let [left, up] = self.glides.map(|went| went.away(time));
            let turn = Quat::from_rotation_vector([0.0, left, 0.0]);
            for Vertex { at, .. } in parts.iter_mut().flat_map(|part| part.to_mut()) {
                let [x, y, z] = turn.rotate(*at);
                *at = [x, y + up, z];
            }
        }
        parts
    }
}

/// Whether `clip` puts this place so far from the middle of its picture at the most, 1 being the edge.
fn within_sight(clip: &Matrix, [x, y, z]: [f32; 3], edge: f32) -> bool {
    let [x, y, w] = [0, 1, 3].map(|row| clip[0][row] * x + clip[1][row] * y + clip[2][row] * z + clip[3][row]);
    x.abs().max(y.abs()) <= edge * w
}

/// Whether what has this `motion`, and `went` over so, is where it rests at `time`.
fn rests(motion: Motion, went: Went, time: Duration) -> bool {
    matches!(motion, Motion::Goes(_)) && went.away(time) == 0.0
}

/// Has a part of `parts` begin `at` so many vertices from the first: which.
fn cut(parts: &mut Vec<Cow<[Vertex]>>, mut at: usize) -> usize {
    for n in 0..parts.len() {
        if at == 0 {
            return n;
        }
        if at < parts[n].len() {
            let rest = match &mut parts[n] {
                Cow::Borrowed(part) => {
                    let (before, after) = part.split_at(at);
                    *part = before;
                    Cow::Borrowed(after)
                }
                Cow::Owned(part) => Cow::Owned(part.split_off(at)),
            };
            parts.insert(n + 1, rest);
            return n + 1;
        }
        at -= parts[n].len();
    }
    parts.len()
}

/// Parts of vertices, taken from the first on: each vertex is copied once at the most, however many cuts
/// there are, and none of a part that is taken whole.
struct Taken<'a> {
    parts: vec::IntoIter<Cow<'a, [Vertex]>>,
    /// The one being taken, and how many of it are taken.
    part: Cow<'a, [Vertex]>,
    at: usize,
    /// How many are taken of all.
    all: usize,
}

impl<'a> Taken<'a> {
    fn new(parts: Vec<Cow<'a, [Vertex]>>) -> Taken<'a> {
        Taken { parts: parts.into_iter(), part: Cow::default(), at: 0, all: 0 }
    }

    /// Takes what is left before the vertex `end`.
    fn to(&mut self, end: usize) -> impl Iterator<Item = Cow<'a, [Vertex]>> {
        iter::from_fn(move || {
            let left = end.checked_sub(self.all).filter(|&left| left > 0)?;
            if self.at == self.part.len() {
                (self.part, self.at) = (self.parts.next()?, 0);
            }
            let from = self.at;
            let to = self.part.len().min(from + left);
            self.all += to - from;
            if from == 0 && to == self.part.len() {
                return Some(mem::take(&mut self.part));
            }
            self.at = to;
            Some(match &self.part {
                Cow::Borrowed(part) => Cow::Borrowed(&part[from..to]),
                Cow::Owned(part) => Cow::Owned(part[from..to].to_vec()),
            })
        })
    }
}

/// Moves `vertices` in front of `panel` to its right and down by so many of the pixels that they
/// cover.
fn shift(vertices: &mut [Vertex], panel: Stand, [right, down]: [f32; 2]) {
    let [x, _, z] = across(panel);
    let way = [right * x, -down, right * z].map(|pixels| pixels * PIXEL);
    for Vertex { at, .. } in vertices {
        let from = distance(panel, *at);
        *at = std::array::from_fn(|i| at[i] + way[i] * from);
    }
}

/// Has `vertices` come nearer to the eye that faces their `panel`, so much higher: as much smaller
/// about that eye as they are nearer, so they cover what they did.
fn nearer(vertices: &mut [Vertex], panel: Stand, height: f32) {
    let eye = facing_eye(panel);
    for Vertex { at, .. } in vertices {
        let from = distance(panel, *at);
        let to = higher(from, height);
        *at = std::array::from_fn(|i| eye[i] + (at[i] - eye[i]) * to / from);
    }
}

/// Has `vertices` come straight to that eye, so much higher, as what is on the panel, of this
/// `size`, at `middle` does, in its pixels: as large as they are, and so they cover more.
fn come(vertices: &mut [Vertex], panel: Stand, size: Viewport, height: f32, middle: [f32; 2]) {
    let (eye, middle) = (facing_eye(panel), on_panel(panel, size, middle));
    for Vertex { at, .. } in vertices {
        let from = distance(panel, *at);
        let by = higher(from, height) - from;
        *at = std::array::from_fn(|i| at[i] + (middle[i] - eye[i]) * by);
    }
}

/// Has `vertices` come so much higher: straight to the eye with their `middle`, if they have one,
/// or else as what covers what it did.
fn lift(vertices: &mut [Vertex], panel: Stand, size: Viewport, height: f32, middle: Option<[f32; 2]>) {
    match middle {
        Some(middle) => come(vertices, panel, size, height, middle),
        None => nearer(vertices, panel, height),
    }
}

/// How far what is `far` from the eye is once it is so much higher, both as parts of how far the
/// panel is: heights add up in what one eye sees beside the other, which goes by one over that.
fn higher(far: f32, height: f32) -> f32 {
    1.0 / (1.0 / far + height / EYES)
}

/// How far `at` is from the eye that faces `panel`, as a part of how far the panel is.
fn distance(panel: Stand, at: [f32; 3]) -> f32 {
    (towards(panel, at) + NECK.to_eye[2]) / FAR
}

/// The eye that faces the middle of `panel`.
fn facing_eye(panel: Stand) -> [f32; 3] {
    let [x, _, z] = across(panel);
    [-z, 0.0, x].map(|a| a * NECK.to_eye[2])
}

/// How far `v` goes the way from the origin to the middle of `panel`.
fn towards(panel: Stand, [x, _, z]: [f32; 3]) -> f32 {
    let across = across(panel);
    x * across[2] - z * across[0]
}

/// Turns a `quad`, a square, clockwise round its middle, by an angle of this sine and cosine.
fn turn(quad: &mut [Vertex], (sin, cos): (f32, f32)) {
    let at: [_; 6] = std::array::from_fn(|n| quad[n].at);
    // The corner that each comes to with a quarter of a turn, as `quad` makes them.
    for (n, next) in [5, 0, 1, 5, 1, 2].into_iter().enumerate() {
        quad[n].at = std::array::from_fn(|i| {
            let middle = (at[0][i] + at[2][i]) / 2.0;
            middle + cos * (at[n][i] - middle) + sin * (at[next][i] - middle)
        });
    }
}

/// Where the shell's own menu is to be: on a panel of this size that stands there, in all of it if it is its own, or
/// else in the room that an app's main menu there has for it, beside its tab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub stand: Stand,
    pub size: Viewport,
    pub room: Option<Rect>,
    pub tab: Option<Rect>,
}

impl Spot {
    /// On its own panel, where that [`stands`](Stand::of_menu).
    pub(crate) fn of_menu(nth: usize, over: Option<f32>) -> Spot {
        Spot { stand: Stand::of_menu(nth, over), size: MENU, room: None, tab: None }
    }
}

/// What a panel shows, an app's view or a line of the shell's own, placed in the world:
/// its levels, the nearest the viewer last, and the boxes of the view's volumes; and where its panel
/// is to stand, if not as any other.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub levels: Arc<[Level]>,
    pub boxes: Arc<[Cuboid]>,
    pub place: Option<panel::Place>,
    /// Whether the line of a splitter there goes with the look.
    pub holds_line: bool,
    /// Whether an Escape there does anything ([`panels::Layout::goes_back`]).
    pub goes_back: bool,
    /// Whether a press beside all that shows there closes anything ([`panels::Layout::closes`]).
    pub closes: bool,
    /// Whether what opens the app's main menu is there, which has a place for the shell's own.
    pub has_main_menu: bool,
    /// The room that is there for the shell's own menu, or that this is, in it.
    pub room: Option<Spot>,
}

impl Shown {
    /// The size of its panel, which each of its levels has, if there are any.
    pub fn size(&self) -> Option<Viewport> {
        self.levels.first().map(|level| level.size)
    }

    /// Where the user looks on its panel, as `gaze` has it, if the look does not go past what is there.
    pub fn gaze(&self, orientation: Quat, steady: Quat) -> Option<Aim> {
        let level = self.levels.first()?;
        gaze(orientation, steady, level.panel, level.size).filter(|aim| self.is_on(aim.gaze))
    }

    /// Whether the look comes on anything `at` this point of its panel. It does anywhere, but goes past one with no
    /// surface of its own where nothing stands, unless something is open there, which a press beside it closes, or
    /// the user holds a line, which goes with the look.
    pub fn is_on(&self, at: [f32; 2]) -> bool {
        let mut on = self.levels.iter().flat_map(|level| &level.surfaces);
        let is_open = self.levels.len() > 1;
        !self.has_no_surface() || is_open || self.holds_line || on.any(|(rect, _)| within(*rect, at))
    }

    /// Whether the user types in a field there: the keys on the screen are over it, which go counter to the head.
    pub fn types(&self) -> bool {
        self.levels.last().is_some_and(|level| level.counter.is_some())
    }

    /// Whether something is open there that a press beside it closes wherever that is, also beside its panel: nobody
    /// sees where one with no surface of its own ends.
    pub fn is_open(&self) -> bool {
        self.has_no_surface() && self.closes
    }

    fn has_no_surface(&self) -> bool {
        self.place.is_some_and(panel::Place::is_clear)
    }

    /// Whether something that goes across is `at` this point of its panel, with more that `way`.
    pub fn goes_across(&self, at: [f32; 2], way: Way) -> bool {
        let more = |[left, right]: [bool; 2]| if way == Way::Up { left } else { right };
        self.levels.iter().flat_map(|level| &level.across).any(|&(rect, has)| more(has) && within(rect, at))
    }

    /// Whether the app is told of this `swipe` where it begins `at` this point of its panel. One sideways is never for
    /// what something that goes across is in: it is for that alone, also at its end or as all of it shows, so that it
    /// does the same wherever that is by then.
    pub fn is_swiped(&self, at: [f32; 2], swipe: Swipe) -> bool {
        let Some(level) = self.front(at) else { return false };
        let is_sideways = matches!(swipe, Swipe::Left | Swipe::Right);
        let goes_across = is_sideways && level.across.iter().any(|(rect, _)| within(*rect, at));
        !goes_across && level.swipes.iter().any(|(rect, of)| within(*rect, at) && of.contains(&swipe))
    }

    /// Whether a press `at` this point of its panel is on the text of a field, and not where it has that go on.
    pub fn is_text(&self, at: [f32; 2]) -> bool {
        let on = self.front(at).and_then(|level| level.presses.iter().rfind(|(rect, _)| within(*rect, at)));
        on.is_some_and(|&(_, is_text)| is_text)
    }

    /// The front one of its levels that are `at` this point of its panel.
    fn front(&self, at: [f32; 2]) -> Option<&Level> {
        self.levels.iter().rev().find(|level| level.surfaces.iter().any(|(rect, _)| within(*rect, at)))
    }

    /// How far in front of its panel what shows is that the user looks at by `aim`, in pixels
    /// between the eyes.
    fn height(&self, aim: Aim) -> f32 {
        let nearest = |level: &Level| {
            let away = level.counter.map_or([0.0; 2], |counter| counter.away(aim.steady));
            let at = std::array::from_fn(|i| aim.gaze[i] - away[i]);
            level.surfaces.iter().filter(|(rect, _)| within(*rect, at)).map(|&(_, height)| height).reduce(f32::max)
        };
        self.levels.iter().rev().find_map(nearest).unwrap_or(0.0)
    }

    /// Whether it is `other`, and not another handed over since.
    pub fn is(&self, other: &Shown) -> bool {
        Arc::ptr_eq(&self.levels, &other.levels) && Arc::ptr_eq(&self.boxes, &other.boxes)
    }
}

/// Whether `at` is in this rectangle.
fn within([from, to]: Rect, at: [f32; 2]) -> bool {
    (0..2).all(|i| (from[i]..to[i]).contains(&at[i]))
}

/// Where the marker was in the last frame, for it not to go to and fro as the head trembles: by the keys on the screen,
/// as it is once it is well in sight there and as long as it is at all; and if not, below where the head faces.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Marks {
    by_keys: bool,
    low: bool,
}

/// The microphone's marker, placed.
pub enum Marked {
    /// By the keys on the screen, as a part of them.
    ByKeys(Box<Level>),
    /// Where the head faces, and so in its frame.
    Ahead(Vec<Vertex>),
}

impl Marked {
    /// This `marker` with its middle so far right of where the head faces, and above it, in the pixels of the panel
    /// faced.
    pub fn ahead(marker: Marker, middle: [f32; 2]) -> Marked {
        Marked::Ahead(before(&marker.ink(), middle))
    }
}

/// Quads a frame draws at once, all of a kind; in the head's frame, or the world's; over all boxes, however near
/// those are, or not; their vertices in parts.
#[derive(Debug)]
pub(crate) struct Run<'a> {
    pub kind: Kind<'a>,
    pub on_head: bool,
    pub over_boxes: bool,
    pub parts: Vec<Cow<'a, [Vertex]>>,
}

/// What quads are: opaque, blended in the shapes of the atlas, or a picture in a place of a size, with
/// corners of a radius, in a panel's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind<'a> {
    Solid,
    Ink,
    Picture { picture: &'a Picture, size: [f32; 2], radius: f32 },
}

/// An eye a frame is drawn for: its part of the screen, the whole height of it,
/// from `x` and `width` across, in pixels; where it is in the world; and what takes the
/// panels, the world behind them, and the head's frame, to its clip space.
#[derive(Debug)]
pub struct Eye {
    pub x: u32,
    pub width: u32,
    pub at: [f32; 3],
    pub world: Matrix,
    pub world_behind: Matrix,
    pub on_head: Matrix,
}

/// What a frame shows.
pub struct Scene<'a> {
    /// When it is, by the monotonic clock, for what moves.
    pub time: Duration,
    /// What turns the head's frame into the world's; and that without the head's tremble, for
    /// what goes counter to the head.
    pub orientation: Quat,
    pub steady: Quat,
    /// The field of view across the diagonal of each eye's part of the screen, in
    /// radians.
    pub fov: f32,
    /// The size of a screen side by side, a half to each eye, if any: a screen of
    /// another size is one picture to both.
    pub stereo: Option<[u32; 2]>,
    /// How far right of the middle and up, in halves of each eye's part of the screen, what is
    /// straight ahead shows, as a lens shifts it: of the panels, and of the world behind them.
    pub shift: [f32; 2],
    pub shift_behind: [f32; 2],
    /// How many times as far apart the two eyes are for the panels, and for what is on the head, as `Nearer` has it.
    pub apart: f32,
    /// How who looks at it leans, for the world to sway, if it is to: not in glasses, where the eyes see how deep it is.
    pub leans: Option<Leans>,
    /// What each panel that shows anything shows.
    pub world: Vec<&'a [Level]>,
    /// What the shell's own menu shows, over all of that.
    pub menu: &'a [Level],
    /// The boxes in it, in parts: each view's, once its panel is where it stands.
    pub boxes: Vec<&'a [Cuboid]>,
    /// The colour behind it all, and how far ahead of the eyes the reticle is, if it shows.
    pub background: [f32; 4],
    pub reticle: Option<f32>,
    /// What says that the microphone is open, if anything is to.
    pub marker: Option<Marked>,
}

/// How who looks into a window leans.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Leans {
    /// So far right, and up, each 1 at the most, or as far the other way.
    To([f32; 2]),
    /// As they do: what is under a finger stays there.
    Holds,
}

/// Whether the panels are at `NEAREST` in glasses, so that nothing of the world behind them is nearer than they are, or
/// on their way there or back. Only the two eyes see it, as they are taken to be further apart for the panels: each
/// panel is as large as before, and the look is on the same place of it.
#[derive(Default)]
pub struct Nearer {
    is: bool,
    /// When something was near last.
    last: Duration,
    /// Since when, and how much of the way there it was then.
    since: Duration,
    from: f32,
}

impl Nearer {
    /// How many times as far apart the eyes are at `time`, as something `is_near` or not.
    pub fn apart(&mut self, time: Duration, is_near: bool) -> f32 {
        if is_near {
            self.last = time;
        }
        let is = is_near || self.is && time.saturating_sub(self.last) < STAYS;
        if self.is != is {
            *self = Nearer { is, since: time, from: self.part(time), ..*self };
        }
        1.0 + (FAR / NEAREST - 1.0) * self.part(time)
    }

    /// How much of the way there it is: it begins and ends slowly.
    fn part(&self, time: Duration) -> f32 {
        let gone = time.saturating_sub(self.since).div_duration_f32(COMES).min(1.0);
        self.from + (f32::from(u8::from(self.is)) - self.from) * gone * gone * (3.0 - 2.0 * gone)
    }
}

/// The reticle on its way over things: it is on the nearest one along the look, for two eyes to
/// see it as one with that. It glides from one to the next, for users saw one that jumps, or is
/// at another depth than what it is on, as beside the page, not as moving over it. Over no panel
/// it stays as far as it was.
pub struct Reticle {
    /// The panel it is on, and how far in front of that; or none of these, on a screen in the world.
    on: Option<Option<(Stand, f32)>>,
    /// How far ahead of the eyes it is, in metres, and how it came there.
    far: f32,
    went: Went,
}

impl Default for Reticle {
    fn default() -> Reticle {
        Reticle { on: None, far: FAR, went: Went::default() }
    }
}

impl Reticle {
    /// How far ahead of the eyes it is in `scene`, on what is `shown` where the head looks; or if the look goes past
    /// that, on a screen `behind`, so far away.
    pub fn at(&mut self, scene: &Scene, shown: Option<&Shown>, behind: Option<f32>) -> f32 {
        let on = shown.and_then(|shown| {
            let aim = shown.gaze(scene.orientation, scene.steady)?;
            Some((shown.levels.first()?.panel, shown.height(aim) + HAIR))
        });
        let far = on.map(|(panel, height)| {
            // From the eye along the look, to the plane that is so high over the panel.
            let there = higher(1.0, height) - distance(panel, eye(scene.orientation));
            there * FAR / towards(panel, scene.orientation.rotate(FORWARD))
        });
        let on = on.map(Some).or(behind.map(|_| None));
        if let Some(there) = far.or(behind) {
            if self.on != on {
                self.went = Went { from: self.far - there, since: scene.time };
            }
            self.far = there + self.went.away(scene.time);
        }
        self.on = on;
        self.far
    }
}

/// The reticle, a ring ahead of the eyes to look through, over its rim, which is dark for
/// the ring to show on what is bright.
static RETICLE: LazyLock<Vec<Vertex>> = LazyLock::new(|| {
    let top_left = [-RETICLE_HALF_SIDE, RETICLE_HALF_SIDE, -FAR];
    let (across, down) = ([2.0 * RETICLE_HALF_SIDE, 0.0, 0.0], [0.0, -2.0 * RETICLE_HALF_SIDE, 0.0]);
    [(Role::Panel, RIM), (Role::Focus, RING)]
        .map(|(role, uv)| quad(top_left, across, down, [role.color(); 2], uv))
        .concat()
});

impl<'a> Scene<'a> {
    /// Leaves nothing of any app in it: the shell's own menu shows alone.
    pub fn leaves_menu(&mut self) {
        self.world.clear();
        self.boxes.clear();
    }

    /// Leaves nothing in it but the background.
    pub fn leaves_background(&mut self) {
        self.leaves_menu();
        (self.menu, self.reticle, self.marker) = (&[], None, None);
    }

    /// From where in the world the head looks, and which way.
    pub fn look(&self) -> [[f32; 3]; 2] {
        looks(self.orientation, FORWARD)
    }

    /// The scene of what is `shown` on each panel at `time`, seen as `orientation` turns the
    /// head, through `fov`, by both eyes side by side on a screen of the size `stereo`, if
    /// any: over the dark of glasses, with the reticle as far as a panel faced. The head does not
    /// tremble.
    pub fn new(
        time: Duration,
        orientation: Quat,
        fov: f32,
        stereo: Option<[u32; 2]>,
        shown: &'a [Option<Shown>; PANELS],
    ) -> Scene<'a> {
        let glides = |shown: &Shown| shown.levels.first().is_some_and(|level| level.glides(time));
        let boxes = |shown: &'a Shown| if glides(shown) { &[] } else { &shown.boxes[..] };
        let (world, boxes) = shown.iter().flatten().map(|shown| (&shown.levels[..], boxes(shown))).unzip();
        Scene {
            time,
            orientation,
            steady: orientation,
            fov,
            stereo,
            shift: [0.0; 2],
            shift_behind: [0.0; 2],
            apart: 1.0,
            leans: None,
            world,
            menu: &[],
            boxes,
            background: DARK,
            reticle: Some(FAR),
            marker: None,
        }
    }
}

impl Scene<'_> {
    /// The pictures in it that apps sent, each with its panel's place among those that show anything.
    pub(crate) fn pictures(&self) -> impl Iterator<Item = (usize, &Arc<Picture>)> {
        let levels =
            self.world.iter().enumerate().flat_map(|(panel, levels)| levels.iter().map(move |level| (panel, level)));
        levels.flat_map(|(panel, level)| {
            level.pictures.iter().filter_map(move |(_, picture)| Some((panel, picture.as_ref()?)))
        })
    }

    /// Whether anything in it moves by the time, or is on its way, and so is otherwise in a frame after
    /// it.
    pub fn moves(&self) -> bool {
        self.world.iter().copied().flatten().chain(self.menu).any(|level| level.moves(self.time))
    }

    /// The boxes a frame draws, in the world, of at most `MAX_BOXES`: a bound of
    /// the frame's own, on top of the share `spatial` gives each view.
    pub(crate) fn instances(&self) -> impl Iterator<Item = Instance> {
        let boxes = self.boxes.iter().copied().flatten().take(MAX_BOXES);
        boxes.map(|&Cuboid { model, rgb: [r, g, b] }| Instance { model, color: [r, g, b, 255] })
    }

    /// The quads a frame draws over the boxes, in order: every panel's, the menu's, then the reticle and the
    /// marker, if they show.
    pub(crate) fn runs(&self) -> Vec<Run<'_>> {
        let [mut runs, menu] = [&self.world[..], &[self.menu]].map(|levels| runs(levels, self.time, self.steady));
        runs.extend(menu.into_iter().map(|run| Run { over_boxes: true, ..run }));
        let reticle = self.reticle.map(|ahead| {
            // As large to the eye, however far.
            let placed = |vertex: &Vertex| Vertex { at: vertex.at.map(|at| at * ahead / FAR), ..*vertex };
            RETICLE.iter().map(placed).collect()
        });
        let ahead = match &self.marker {
            Some(Marked::ByKeys(level)) => {
                let on = self::runs(&[slice::from_ref(level)], self.time, self.steady);
                runs.extend(on.into_iter().map(|run| Run { over_boxes: true, ..run }));
                None
            }
            Some(Marked::Ahead(marker)) => Some(marker.into()),
            None => None,
        };
        let parts: Vec<_> = reticle.into_iter().chain(ahead).collect();
        if !parts.is_empty() {
            runs.push(Run { kind: Kind::Ink, on_head: true, over_boxes: false, parts });
        }
        runs
    }

    /// Has this `marker` of the microphone show on a screen `size` of glasses, before what is `shown` on the panel
    /// ahead: by the keys on the screen, as a part of them, while each eye sees all of it there; or else above where
    /// the head faces, or below that if those keys are above, or without any a panel at the top. It goes by where it
    /// `was`, and tells that.
    pub fn marks(&mut self, marker: Marker, shown: Option<&Shown>, size: [u32; 2], was: &mut Marks) {
        let ahead = |low| Marked::ahead(marker, [0.0, if low { -MARKER_UP } else { MARKER_UP }]);
        let ink = marker.ink();
        let Some(marked) = shown.and_then(|shown| shown.levels.iter().find_map(|level| level.marked(&ink))) else {
            *was = Marks { by_keys: false, low: shown.is_some_and(|shown| shown.place == Some(panel::Place::Top)) };
            self.marker = Some(ahead(was.low));
            return;
        };
        let (ink, edge) = (marked.parts(true, self.time, self.steady).concat(), if was.by_keys { 1.0 } else { WELL });
        let sees = |eye: &Eye| ink.iter().all(|vertex| within_sight(&eye.world, vertex.at, edge));
        was.by_keys = self.eyes(size).iter().all(sees);
        if let Some((gaze, keys)) = look_on(self.steady, FORWARD, marked.panel, marked.size).zip(marked.counter) {
            let below = gaze[1] - keys.middle[1] - keys.away(gaze)[1];
            was.low = below > if was.low { -INSIDE } else { INSIDE };
        }
        self.marker = Some(if was.by_keys { Marked::ByKeys(Box::new(marked)) } else { ahead(was.low) });
    }

    /// The eyes a screen `size` shows: side by side if it is of the size `stereo`,
    /// the left eye's on its left half and the right eye's on its right, each
    /// where `NECK.eyes` has it from the head's eye along the head's x; or else the
    /// head's, on all of it.
    pub fn eyes(&self, size: [u32; 2]) -> Vec<Eye> {
        let asides: &[f32] = if self.stereo == Some(size) { &NECK.eyes() } else { &[0.0] };
        let [width, height] = [size[0] / asides.len() as u32, size[1]];
        let eyes = (0..).zip(asides).map(|(n, &aside)| {
            let clips = |aside| self.clips(aside, width as f32 / height as f32);
            let [world, on_head] = clips(self.apart * aside).map(|clip| shifted(clip, self.shift));
            let world_behind = shifted(clips(aside)[0], self.shift_behind);
            let (head, right) = (eye(self.orientation), self.orientation.rotate([aside, 0.0, 0.0]));
            Eye { x: n * width, width, at: std::array::from_fn(|i| head[i] + right[i]), world, world_behind, on_head }
        });
        eyes.collect()
    }

    /// What takes the world, and what takes the head's frame, to the clip space of
    /// the eye `aside` along the head's x from the head's eye, on a part of the
    /// screen `aspect` wide for 1 high: the head's at the nearest depth, 1, its
    /// depth its w, so that the reticle shows over all the world.
    fn clips(&self, aside: f32, aspect: f32) -> [Matrix; 2] {
        // The head's frame from the eye, then its perspective.
        let from_eye = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [-aside, 0.0, 0.0, 1.0]];
        let projection = multiply(&projection(self.fov, aspect), &from_eye);
        // The world from the head's eye, turned into the head's frame: by the
        // orientation's inverse, whose columns are its rows.
        let [x, y, z] = self.orientation.columns();
        let [a, b, c] = self.orientation.conjugate().rotate(eye(self.orientation)).map(|t| -t);
        let view = [[x[0], y[0], z[0], 0.0], [x[1], y[1], z[1], 0.0], [x[2], y[2], z[2], 0.0], [a, b, c, 1.0]];
        [multiply(&projection, &view), projection.map(|[x, y, _, w]| [x, y, w, w])]
    }
}

/// The quads of what each panel shows, as they are at `time`, with the head turned as `steady` says, in order: of each
/// level, every panel's solid ones, then every panel's ink. No panel is in front of another, so only a panel's own
/// levels need be in order, and a frame has two runs for each level of the panel with the most, not of every panel.
///
/// The pictures that are there are drawn over the ink, in place of what was there instead of them: one run for each
/// picture of a size, wherever it is. Only where something goes over a picture ([`panels::Level::rounds`]) do ink and
/// pictures begin anew.
pub(crate) fn runs<'a>(world: &[&'a [Level]], time: Duration, steady: Quat) -> Vec<Run<'a>> {
    let most = world.iter().map(|levels| levels.len()).max().unwrap_or(0);
    let mut runs = Vec::new();
    for nth in 0..most {
        let levels = || world.iter().filter_map(|levels| levels.get(nth));
        let parts = levels().flat_map(|level| level.parts(false, time, steady)).collect();
        runs.push(Run { kind: Kind::Solid, on_head: false, over_boxes: false, parts });
        let mut taken: Vec<_> = levels()
            .map(|level| {
                let parts = Taken::new(level.parts(true, time, steady));
                (parts, level.pictures.iter().peekable(), level.rounds.iter())
            })
            .collect();
        for _ in 0..=levels().map(|level| level.rounds.len()).max().unwrap_or(0) {
            let (mut ink, mut pictures, mut alike) = (Vec::new(), Vec::<Run>::new(), HashMap::new());
            for (parts, places, rounds) in &mut taken {
                let round = rounds.next().copied().unwrap_or(usize::MAX);
                while let Some((Pictured { instead, size, radius, .. }, picture)) =
                    places.next_if(|(place, _)| place.instead.end < round)
                {
                    let [start, end, after] = [instead.start, instead.end, instead.end + 1].map(|quad| 6 * quad);
                    let Some(picture) = picture.as_ref().filter(|picture| picture.is_there()) else {
                        // What is instead of it shows, and its own quad is left out.
                        ink.extend(parts.to(end));
                        parts.to(after).for_each(drop);
                        continue;
                    };
                    // That is left out, and its own quad is the picture's.
                    ink.extend(parts.to(start));
                    parts.to(end).for_each(drop);
                    let key = (picture.of.digest, size.map(f32::to_bits), radius.to_bits());
                    let run = *alike.entry(key).or_insert_with(|| {
                        let kind = Kind::Picture { picture, size: *size, radius: *radius };
                        pictures.push(Run { kind, on_head: false, over_boxes: false, parts: Vec::new() });
                        pictures.len() - 1
                    });
                    pictures[run].parts.extend(parts.to(after));
                }
                ink.extend(parts.to(round.saturating_mul(6)));
            }
            runs.push(Run { kind: Kind::Ink, on_head: false, over_boxes: false, parts: ink });
            runs.append(&mut pictures);
        }
    }
    runs
}

/// Where `panel`, of this `size`, is in the world, for `spatial` to fit its view's volumes to it,
/// and where the eye may be as the head turns about the neck's pivot.
pub fn panel(panel: Stand, size: Viewport) -> Panel {
    let (top_left, across) = (top_left(panel, size), across(panel));
    let eye = Ball { centre: PIVOT, radius: NECK.reach() };
    Panel { top_left, across, down: [0.0, -1.0, 0.0], pixel: PIXEL, eye }
}

/// Where the eye is, as `orientation` turns the head about the neck's pivot.
fn eye(orientation: Quat) -> [f32; 3] {
    let [x, y, z] = NECK.eye(orientation);
    [PIVOT[0] + x, PIVOT[1] + y, PIVOT[2] + z]
}

/// `quads`, in the pixels of `panel`, from the top left of its `size`, placed on it in the world.
pub fn placed(panel: Stand, size: Viewport, quads: &[Quad]) -> Vec<Vertex> {
    let across = across(panel);
    let placed = quads.iter().flat_map(|&Quad { rect: [[left, top], [right, bottom]], slant, uv, color, inner }| {
        let top_left = on_panel(panel, size, [left, top]);
        let [mut right, mut down] = [right - left, slant[0]].map(|by| across.map(|a| a * by * PIXEL));
        (right[1], down[1]) = (right[1] - slant[1] * PIXEL, (top - bottom) * PIXEL);
        quad(top_left, right, down, [color, inner], uv)
    });
    placed.collect()
}

/// `quads`, in a panel's pixels around their middle, placed in the world straight ahead of a head that isn't turned.
pub(crate) fn straight_ahead(quads: &[Quad]) -> Vec<Vertex> {
    let eye = eye(Quat::IDENTITY);
    let mut placed = before(quads, [0.0; 2]);
    placed.iter_mut().for_each(|vertex| vertex.at = std::array::from_fn(|i| eye[i] + vertex.at[i]));
    placed
}

/// The field of view that has so many pixels across it, of a panel `straight_ahead`.
pub(crate) fn fov_of(pixels: f32) -> f32 {
    2.0 * (pixels * PIXEL / 2.0 / FAR).atan()
}

/// `quads`, in a panel's pixels around their `middle`, which is so many of them right of where the head
/// faces, and above it: placed in the head's frame, as far as the middle of the panel faced.
fn before(quads: &[Quad], [right, up]: [f32; 2]) -> Vec<Vertex> {
    let placed = quads.iter().flat_map(|&Quad { rect: [from, to], uv, color, inner, .. }| {
        let top_left = [(right + from[0]) * PIXEL, (up - from[1]) * PIXEL, -FAR];
        quad(top_left, [(to[0] - from[0]) * PIXEL, 0.0, 0.0], [0.0, (from[1] - to[1]) * PIXEL, 0.0], [color, inner], uv)
    });
    placed.collect()
}

/// The panel the head faces, as `orientation` turns it, after `was`, of those `shown`: the one that the
/// eyes look on, at the side or not. Or if they look on none, the one whose middle, by its usual place, is
/// nearest in yaw to that, but `was` until the look is `PAST` beyond its edge, or while the head is pitched
/// more than `STEEP` up or down, as when looking at a keyboard, where yaw means little.
pub fn ahead(orientation: Quat, was: usize, shown: &[Option<Shown>; PANELS]) -> usize {
    let looked_on = |shown: &Option<Shown>| shown.as_ref()?.gaze(orientation, orientation);
    if let Some(panel) = shown.iter().position(|shown| looked_on(shown).is_some()) {
        return panel;
    }
    let [x, _, z] = orientation.rotate([0.0, 0.0, -1.0]);
    if x.hypot(z) < STEEP.cos() {
        return was;
    }
    // The middle of panel n is towards (-sin, 0, -cos) of n turns of a panel's.
    let turns = (-x).atan2(-z) / (TAU / PANELS as f32);
    let from_was = (turns - was as f32 + PANELS as f32 / 2.0).rem_euclid(PANELS as f32) - PANELS as f32 / 2.0;
    if from_was.abs() <= 0.5 + PAST / (TAU / PANELS as f32) {
        return was;
    }
    (turns.round() as i32).rem_euclid(PANELS as i32) as usize
}

/// Where the eyes look in the head's frame.
const FORWARD: [f32; 3] = [0.0, 0.0, -1.0];

/// From where in the world the head's eye looks, as `orientation` turns the head, and `towards` what in its frame,
/// as long as 1.
pub fn looks(orientation: Quat, towards: [f32; 3]) -> [[f32; 3]; 2] {
    let long = towards.iter().map(|c| c * c).sum::<f32>().sqrt();
    [eye(orientation), orientation.rotate(towards.map(|c| c / long))]
}

/// Where the eyes look on `panel`, of this `size`, as `orientation` turns the head, and `steady`
/// without its tremble: under the reticle; none if the look misses the panel.
pub fn gaze(orientation: Quat, steady: Quat, panel: Stand, size: Viewport) -> Option<Aim> {
    let gaze = gaze_towards(orientation, FORWARD, panel, size)?;
    Some(Aim { gaze, steady: look_on(steady, FORWARD, panel, size).unwrap_or(gaze) })
}

/// Where the eye, as `orientation` turns the head, looks on `panel`, in its pixels from the top left
/// of its `size`, if it looks towards `look`, in the head's frame; none if the look misses the
/// panel. What is in front of the panel is taken to be where it covers that: so an eye sees it
/// that faces the panel's middle, and any other but for a few pixels.
pub fn gaze_towards(orientation: Quat, look: [f32; 3], panel: Stand, size: Viewport) -> Option<[f32; 2]> {
    let within = |at: &[f32; 2]| at.iter().zip(pixels(size)).all(|(at, side)| (0.0..side).contains(at));
    look_on(orientation, look, panel, size).filter(within)
}

/// The same on the plane of `panel`, on it or beside it; none if the look goes away from it.
fn look_on(orientation: Quat, look: [f32; 3], panel: Stand, size: Viewport) -> Option<[f32; 2]> {
    let (look, eye) = (orientation.rotate(look), eye(orientation));
    let (top_left, across) = (top_left(panel, size), across(panel));
    // The panel's plane is `RADIUS` that way from the origin: a look that goes away misses it.
    let towards = |v| towards(panel, v);
    if towards(look) <= 0.0 {
        return None;
    }
    let distance = RADIUS - towards(eye);
    let off: [f32; 3] = std::array::from_fn(|i| eye[i] + look[i] * distance / towards(look) - top_left[i]);
    Some([(off[0] * across[0] + off[2] * across[2]) / PIXEL, -off[1] / PIXEL])
}

/// How many pixels `size` is across and down.
pub fn pixels(size: Viewport) -> [f32; 2] {
    [size.pixel_width as f32, size.pixel_height as f32]
}

/// Where the middle of a panel stands in the ring, turned to the user: how far left of the first one, in radians,
/// and how far above the eye's height, in metres.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stand {
    pub left: f32,
    pub up: f32,
}

impl Stand {
    /// That of the `nth` panel at `place`: at the side it is to the right of its usual one, at the top above it, and at
    /// the bottom under it.
    pub fn new(nth: usize, place: Option<panel::Place>) -> Stand {
        let (aside, up) = match place {
            None => (0.0, 0.0),
            Some(panel::Place::Side) => (ASIDE, 0.0),
            Some(panel::Place::Top) => (0.0, RAISED * PIXEL),
            Some(panel::Place::Bottom) => (0.0, -RAISED * PIXEL),
        };
        Stand { left: (nth as f32 - aside) * TAU / PANELS as f32, up }
    }

    /// That of the shell's own menu, beside the `nth` panel of those that stand as any; or before that, with its middle
    /// so far left as `over` says, if it is in sight there.
    pub(crate) fn of_menu(nth: usize, over: Option<f32>) -> Stand {
        let ([left, up], [wide, high]) = (CORNER, pixels(MENU));
        let (ahead, most) = (Stand::new(nth, None).left, (left - wide / 2.0) * PIXEL / RADIUS);
        let aside = over.map_or(most, |over| (over - ahead).clamp(-most, most));
        Stand { left: ahead + aside, up: (up - high / 2.0) * PIXEL }
    }

    /// How far left what is `at` this point of a panel there is, of this `size`.
    pub(crate) fn left_of(self, size: Viewport, [x, _]: [f32; 2]) -> f32 {
        self.left + (pixels(size)[0] / 2.0 - x) * PIXEL / RADIUS
    }

    /// How far left of the `other` it is, and how far above it.
    pub(crate) fn off(self, other: Stand) -> [f32; 2] {
        [self.left - other.left, self.up - other.up]
    }
}

/// The way across `panel` to its right, a unit.
fn across(panel: Stand) -> [f32; 3] {
    let (sin, cos) = panel.left.sin_cos();
    [cos, 0.0, -sin]
}

/// The top left of `panel`, of this `size`.
fn top_left(panel: Stand, size: Viewport) -> [f32; 3] {
    let ([x, _, z], [half_width, half_height]) = (across(panel), pixels(size).map(|side| side * PIXEL / 2.0));
    // The middle is `RADIUS` ahead, square to the way across.
    [z * RADIUS - x * half_width, panel.up + half_height, -x * RADIUS - z * half_width]
}

/// Where in the world the pixel of `panel` is that is so far right and down from the top left of
/// its `size`.
fn on_panel(panel: Stand, size: Viewport, [x, y]: [f32; 2]) -> [f32; 3] {
    let (top_left, across) = (top_left(panel, size), across(panel));
    [top_left[0] + x * PIXEL * across[0], top_left[1] - y * PIXEL, top_left[2] + x * PIXEL * across[2]]
}

/// A rectangle from `top_left`, `across` to its right and `down` to its bottom, as
/// two triangles of a colour, and of the inner one, in the shape the atlas's distance field has in `uv`.
fn quad(top_left: [f32; 3], across: [f32; 3], down: [f32; 3], [color, inner]: [Color; 2], uv: Uv) -> [Vertex; 6] {
    let corner = |x: f32, y: f32| Vertex {
        at: std::array::from_fn(|i| top_left[i] + x * across[i] + y * down[i]),
        uv: std::array::from_fn(|i| uv[0][i] + [x, y][i] * (uv[1][i] - uv[0][i])),
        color,
        inner,
    };
    let [bottom_left, bottom_right, top_right, top_left] =
        [corner(0.0, 1.0), corner(1.0, 1.0), corner(1.0, 0.0), corner(0.0, 0.0)];
    [bottom_left, bottom_right, top_right, bottom_left, top_right, top_left]
}

/// The perspective of `fov` across the diagonal of a screen `aspect` wide for 1
/// high, into WGSL's clip space, whose y is up (naga's SPIR-V turns it into
/// Vulkan's): depth is `NEAR` over the distance, 1 at `NEAR` and towards 0 far away.
fn projection(fov: f32, aspect: f32) -> Matrix {
    let half_height = (fov / 2.0).tan() / (1.0 + aspect * aspect).sqrt();
    let (fy, fx) = (1.0 / half_height, 1.0 / (half_height * aspect));
    [[fx, 0.0, 0.0, 0.0], [0.0, fy, 0.0, 0.0], [0.0, 0.0, 0.0, -1.0], [0.0, 0.0, NEAR, 0.0]]
}

/// `clip`, with all that it shows shifted so far right and up.
fn shifted(clip: Matrix, [right, up]: [f32; 2]) -> Matrix {
    clip.map(|[x, y, z, w]| [x + right * w, y + up * w, z, w])
}

pub(crate) fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    b.map(|column| std::array::from_fn(|row| (0..4).map(|k| a[k][row] * column[k]).sum()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{collections::HashSet, f32::consts::FRAC_PI_4};

    use panels::{MARGIN, SOLID};
    use s4_conduit::s4_protocol::PictureRef;

    use speech::Language;

    use crate::{keymap::Keymap, pad::Pad, voice::tests::markers};

    /// Nothing, on the first panel, which asks for nothing.
    impl Default for Level {
        fn default() -> Level {
            Level::empty(Stand::default(), VIEWPORT)
        }
    }

    /// Where the panel of this number stands that asks for no place.
    impl From<usize> for Stand {
        fn from(nth: usize) -> Stand {
            Stand::new(nth, None)
        }
    }

    /// Where `panel` stands at the side.
    pub(crate) fn aside(panel: usize) -> Stand {
        Stand::new(panel, Some(panel::Place::Side))
    }

    /// `placed`, on a panel that asks for nothing.
    pub(crate) fn placed(panel: impl Into<Stand>, quads: &[Quad]) -> Vec<Vertex> {
        super::placed(panel.into(), VIEWPORT, quads)
    }

    /// `panel`, of one that asks for nothing.
    pub(crate) fn panel(panel: usize) -> Panel {
        super::panel(panel.into(), VIEWPORT)
    }

    /// `on_panel`, of one that asks for nothing.
    fn on_panel(panel: usize, at: [f32; 2]) -> [f32; 3] {
        super::on_panel(panel.into(), VIEWPORT, at)
    }

    /// A box in the world: the unit cube scaled by `size`, turned by `rotation`, and
    /// moved to `at`.
    pub(crate) fn cuboid(at: [f32; 3], rotation: Quat, size: [f32; 3], rgb: [u8; 3]) -> Cuboid {
        let [x, y, z] = rotation.columns();
        let column = |[a, b, c]: [f32; 3], scale: f32| [a * scale, b * scale, c * scale, 0.0];
        let model = [column(x, size[0]), column(y, size[1]), column(z, size[2]), [at[0], at[1], at[2], 1.0]];
        Cuboid { model, rgb }
    }

    /// Where `clip` puts `point`: its x and y on the screen, from -1 to 1 with y
    /// up, its depth, and whether it is in front.
    fn shown(clip: &Matrix, [x, y, z]: [f32; 3]) -> ([f32; 3], bool) {
        let [cx, cy, cz, w] =
            std::array::from_fn(|row| clip[0][row] * x + clip[1][row] * y + clip[2][row] * z + clip[3][row]);
        ([cx / w, cy / w, cz / w], w > 0.0)
    }

    /// Where the head looks on `panel`, as `orientation` turns it.
    fn gaze(orientation: Quat, panel: usize) -> Option<[f32; 2]> {
        super::gaze(orientation, orientation, panel.into(), VIEWPORT).map(|aim| aim.gaze)
    }

    /// Whether one place on a panel is the other.
    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.05)
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
        a.iter().zip(b).map(|(a, b)| a * b).sum()
    }

    fn minus(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| a[i] - b[i])
    }

    fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    }

    /// `v` turned by the 3×3 of `columns`, which the 4th row of each pads.
    fn turned(columns: &[[f32; 4]], v: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|row| columns.iter().zip(v).map(|(column, v)| column[row] * v).sum())
    }

    /// Where `model` puts `point`.
    fn moved(model: &Matrix, point: [f32; 3]) -> [f32; 3] {
        let turned = turned(&model[..3], point);
        std::array::from_fn(|row| turned[row] + model[3][row])
    }

    const FOV: f32 = glasses::MODELS[0].fov;
    const ASPECT: f32 = 16.0 / 9.0;
    /// The Air 2 Pro's screen, of one picture and side by side.
    const MONO: [u32; 2] = [1920, 1080];
    const STEREO: [u32; 2] = [3840, 1080];

    static NOTHING: [Option<Shown>; PANELS] = [const { None }; PANELS];

    /// A scene of nothing, seen through the Air 2 Pro as `orientation` turns the
    /// head: by both eyes side by side on a screen of `STEREO`.
    fn looking(orientation: Quat) -> Scene<'static> {
        Scene::new(Duration::ZERO, orientation, FOV, Some(STEREO), &NOTHING)
    }

    /// On the glasses what is black shows the room, so nothing behind what they show is
    /// brighter than nearly that.
    #[test]
    fn glasses_show_the_room_behind_it_all() {
        let [red, green, blue, _] = looking(Quat::IDENTITY).background;
        assert!(red.max(green).max(blue) <= 0.1, "{red} {green} {blue}");
    }

    /// The one eye of a screen of one picture, seen from as `orientation` turns
    /// the head.
    fn one(orientation: Quat) -> Eye {
        let mut eyes = looking(orientation).eyes(MONO);
        assert_eq!(eyes.len(), 1);
        eyes.remove(0)
    }

    /// The eye `aside` along the head's x from the head's eye, as `orientation`
    /// turns the head.
    fn eye_at(orientation: Quat, aside: f32) -> [f32; 3] {
        let [x, y, z] = NECK.to_eye;
        let from_pivot = orientation.rotate([x + aside, y, z]);
        std::array::from_fn(|i| PIVOT[i] + from_pivot[i])
    }

    /// How far ahead of the origin the eye is, as the head faces ahead.
    const AHEAD: f32 = -NECK.to_eye[2];

    /// Facing ahead, the eye is ahead of the origin, the first panel is in the
    /// middle, and the screen's corner is half the field of view from it.
    #[test]
    fn ahead_is_the_middle_and_the_corner_half_the_fov_off() {
        assert_eq!(eye(Quat::IDENTITY), [0.0, 0.0, -AHEAD]);
        let Eye { x, width, world, .. } = one(Quat::IDENTITY);
        assert_eq!([x, width], [0, 1920]);
        assert!(near(shown(&world, [0.0, 0.0, -2.5]).0, [0.0, 0.0, NEAR / (2.5 - AHEAD)]));
        let corner = (FOV / 2.0).tan() / (1.0 + ASPECT * ASPECT).sqrt();
        let top_right = shown(&world, [corner * ASPECT, corner, -1.0 - AHEAD]).0;
        assert!(near(top_right, [1.0, 1.0, NEAR]), "{top_right:?}");
        assert!(!shown(&world, [0.0, 0.0, 0.0]).1);
    }

    /// Turned 45° to the left, the second panel is in the middle, and the first to
    /// the right; the reticle stays in the middle, at the nearest depth, as it is
    /// off the middle.
    #[test]
    fn the_world_turns_against_the_head_and_the_reticle_with_it() {
        let Eye { world, on_head, .. } = one(Quat::from_rotation_vector([0.0, FRAC_PI_4, 0.0]));
        let second = [-FRAC_PI_4.sin() * 2.5, 0.0, -FRAC_PI_4.cos() * 2.5];
        assert!(near(shown(&world, second).0, [0.0, 0.0, NEAR / (2.5 - AHEAD)]));
        let ([x, y, _], front) = shown(&world, [0.0, 0.0, -2.5]);
        assert!(x > 1.0 && y.abs() < 1e-4 && front, "{x}");
        assert!(near(shown(&on_head, [0.0, 0.0, -FAR]).0, [0.0, 0.0, 1.0]));
        assert_eq!(shown(&on_head, [0.2, -0.1, -FAR]).0[2], 1.0);
    }

    /// What is straight ahead shows as far from the middle as it is shifted, the panels and the
    /// world behind them each by theirs, and all else moves with it.
    #[test]
    fn a_shift_moves_all_of_the_picture() {
        let plain = one(Quat::IDENTITY);
        assert_eq!(plain.world, plain.world_behind);
        let (shift, shift_behind) = ([0.4, 0.0], [-0.3, 0.2]);
        let eye = &Scene { shift, shift_behind, ..looking(Quat::IDENTITY) }.eyes([1280, 800])[0];
        let plain = &looking(Quat::IDENTITY).eyes([1280, 800])[0];
        for at in [[0.0, 0.0, -FAR], [0.7, -0.4, -1.5]] {
            let ([x, y, _], _) = shown(&plain.world, at);
            for (clip, [right, up]) in [(&eye.world, shift), (&eye.world_behind, shift_behind)] {
                let ([is_x, is_y, _], ahead) = shown(clip, at);
                assert!(ahead && close([is_x, is_y], [x + right, y + up]), "{at:?}: {is_x} {is_y}");
            }
        }
    }

    /// Side by side, each eye has its half of the screen, of the aspect one picture
    /// has, and is the neck's eye moved half the eyes' distance towards its side,
    /// along the head's x however it turns, looking the same way: facing ahead,
    /// the left eye is left of the head's eye. So a point straight ahead shows
    /// right of the middle of the left eye's half and left of the right's, more the
    /// nearer it is: crossed. Nothing is drawn nearer than `NEAR`, from either eye.
    /// A screen of another size, or glasses with no stereo mode, are one picture.
    #[test]
    fn side_by_side_each_eye_sees_from_its_side() {
        let middle = eye(Quat::IDENTITY);
        assert!(near(eye_at(Quat::IDENTITY, -0.05), [middle[0] - 0.05, middle[1], middle[2]]));
        assert_eq!(Scene { stereo: None, ..looking(Quat::IDENTITY) }.eyes(STEREO).len(), 1);
        assert_eq!(looking(Quat::IDENTITY).eyes([3840, 2160]).len(), 1);
        let turns = [[0.0; 3], [0.3, -1.1, 0.2], [0.0, FRAC_PI_4, 0.0], [-0.6, 2.5, 0.4], [0.0, 0.0, 0.5]];
        for orientation in turns.map(Quat::from_rotation_vector) {
            let eyes = looking(orientation).eyes(STEREO);
            let [left_eye, right_eye] = &eyes[..] else { panic!("{eyes:?}") };
            assert_eq!([left_eye.x, left_eye.width, right_eye.x, right_eye.width], [0, 1920, 1920, 1920]);
            // Each eye, in the world, is where its clip puts the eye's own point,
            // and it looks along the head's -z.
            let look = orientation.rotate([0.0, 0.0, -1.0]);
            for (eye, aside) in [left_eye, right_eye].into_iter().zip(NECK.eyes()) {
                let at = eye_at(orientation, aside);
                let ahead = std::array::from_fn(|i| at[i] + look[i]);
                assert!(near(shown(&eye.world, ahead).0, [0.0, 0.0, NEAR]), "{aside}");
                let [x, y, _, w] = std::array::from_fn(|row| {
                    (0..3).map(|i| eye.world[i][row] * at[i]).sum::<f32>() + eye.world[3][row]
                });
                assert!([x, y, w].iter().all(|c| c.abs() < 1e-6), "{aside}: {at:?}");
            }
            // How far right a point straight ahead of the head's eye, `distance`
            // away, shows on each half, from its middle.
            let middle = eye(orientation);
            let x = |eye: &Eye, distance: f32| {
                shown(&eye.world, std::array::from_fn(|i| middle[i] + look[i] * distance)).0[0]
            };
            let (projection, near_by) = (projection(FOV, ASPECT)[0][0], 1.3);
            for distance in [near_by, FAR] {
                let expected = projection * NECK.ipd / 2.0 / distance;
                assert!((x(left_eye, distance) - expected).abs() < 1e-5, "{distance}");
                assert!((x(right_eye, distance) + expected).abs() < 1e-5, "{distance}");
            }
            assert!(x(left_eye, near_by) > x(left_eye, FAR) && x(right_eye, near_by) < x(right_eye, FAR));
        }
    }

    /// Side by side, the reticle shows in each eye's half where the point on the
    /// look from the head's eye at the reticle's distance does, so the eyes meet on
    /// it there; still at the nearest depth. Facing a panel's middle, level, that
    /// point is the panel's middle.
    #[test]
    fn side_by_side_the_reticle_meets_on_the_look() {
        for v in [[0.1, 0.7, 0.0], [0.0, FRAC_PI_4, 0.0], [-0.4, -2.0, 0.1]] {
            let orientation = Quat::from_rotation_vector(v);
            let (middle, look) = (eye(orientation), orientation.rotate([0.0, 0.0, -FAR]));
            let on_look = std::array::from_fn(|i| middle[i] + look[i]);
            for eye in looking(orientation).eyes(STEREO) {
                let ([x, y, depth], _) = shown(&eye.on_head, [0.0, 0.0, -FAR]);
                let ([look_x, look_y, _], _) = shown(&eye.world, on_look);
                assert!(near([x, y, depth], [look_x, look_y, 1.0]), "{v:?} {eye:?}");
                assert!(x.abs() > 1e-3, "{x}");
                assert_eq!(shown(&eye.on_head, [0.2, -0.1, -FAR]).0[2], 1.0);
            }
        }
        for panel in 0..PANELS {
            let facing = Quat::from_rotation_vector([0.0, panel as f32 * TAU / PANELS as f32, 0.0]);
            let middle = on_panel(panel, PANEL_PIXELS.map(|side| side as f32 / 2.0));
            let from_eye = minus(middle, eye(facing));
            assert!((dot(from_eye, from_eye).sqrt() - FAR).abs() < 1e-5, "{panel}");
        }
    }

    /// The camera is the eye, turned about the neck's pivot: whatever way the head
    /// turns, a point shows where the head's frame has it from the eye, so what is
    /// on the look from the eye shows in the middle, at any distance. Turned left,
    /// or down, a near point ahead of the origin shifts further right, or up, than
    /// a far one.
    #[test]
    fn the_eye_turns_about_the_neck_so_near_things_shift_against_far_ones() {
        let clip = |orientation| one(orientation).world;
        let at = |orientation, point| shown(&clip(orientation), point).0;
        let projection = projection(FOV, ASPECT);
        for v in [[0.0, 0.0, 0.0], [0.0, 0.8, 0.0], [-0.5, 0.0, 0.0], [0.3, -2.0, 0.2], [0.0, 3.1, 0.0]] {
            let orientation = Quat::from_rotation_vector(v);
            let (eye, look) = (eye(orientation), orientation.rotate([0.0, 0.0, -1.0]));
            for far in [0.3, 1.5, 2.5, 40.0] {
                let [x, y, _] = at(orientation, std::array::from_fn(|i| eye[i] + look[i] * far));
                assert!(x.abs() < 1e-4 && y.abs() < 1e-4, "{v:?} {far}: {x} {y}");
            }
            // Off the look: where the head's frame has it from the eye.
            for point in [[0.4, -0.3, -1.2], [-0.7, 0.5, -2.0], [0.2, 0.9, 1.5]] {
                let (expected, front) = shown(&projection, orientation.conjugate().rotate(minus(point, eye)));
                let (seen, seen_front) = shown(&clip(orientation), point);
                assert!(front == seen_front && near(seen, expected), "{v:?} {point:?}: {seen:?} {expected:?}");
            }
        }
        // Across the screen, and up it, the near one from the far one.
        let shift = |orientation| {
            let [[x_near, y_near, _], [x_far, y_far, _]] = [0.5, 2.5].map(|far| at(orientation, [0.0, 0.0, -far]));
            [x_near - x_far, y_near - y_far]
        };
        let [right, up] = shift(Quat::from_rotation_vector([0.0, 0.5, 0.0]));
        assert!(right > 0.05 && up.abs() < 1e-4, "{right} {up}");
        let [right, up] = shift(Quat::from_rotation_vector([-0.5, 0.0, 0.0]));
        assert!(up > 0.05 && right.abs() < 1e-4, "{right} {up}");
    }

    /// Each face of the unit cube is a square of its four corners, half a unit out
    /// along its normal, of two triangles that wind counter-clockwise seen from
    /// outside.
    #[test]
    fn the_cube_s_faces_wind_outwards() {
        let (points, triangles) = &*CUBE;
        for face in points.chunks(4) {
            let normal = face[0].normal;
            assert_eq!(normal.iter().map(|c| c.abs()).sum::<f32>(), 1.0, "{face:?}");
            for point in face {
                assert_eq!(point.normal, normal);
                assert!(point.at.iter().all(|c| c.abs() == 0.5), "{point:?}");
                assert_eq!(dot(point.at, normal), 0.5, "{point:?}");
            }
        }
        for triangle in triangles.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|i| points[usize::from(triangle[i])]);
            assert!(triangle.iter().all(|&i| i / 4 == triangle[0] / 4), "{triangle:?}");
            assert_eq!(dot(cross(minus(b.at, a.at), minus(c.at, a.at)), a.normal), 1.0, "{triangle:?}");
        }
    }

    /// A box's model scales the unit cube, turns it and moves it, and the box is
    /// drawn as an instance of the cube by its model and its colour, opaque.
    #[test]
    fn a_box_is_drawn_by_its_model_and_its_colour() {
        let rotation = Quat::from_rotation_vector([0.3, -0.7, 0.2]);
        let (at, size) = ([0.4, -0.2, -2.0], [0.1, 0.5, 2.0]);
        let boxes = [cuboid(at, rotation, size, [255, 51, 0])];
        let scene = Scene { boxes: vec![&boxes], ..looking(Quat::IDENTITY) };
        let instances: Vec<_> = scene.instances().collect();
        assert_eq!(instances, [Instance { model: boxes[0].model, color: [255, 51, 0, 255] }]);
        for Point { at: point, .. } in CUBE.0 {
            let moved = moved(&boxes[0].model, point);
            let [x, y, z] = rotation.rotate(std::array::from_fn(|i| point[i] * size[i]));
            assert!(near(moved, [x + at[0], y + at[1], z + at[2]]), "{moved:?}");
        }
    }

    /// Each view's boxes are drawn in turn, of at most `MAX_BOXES` in all.
    #[test]
    fn a_frame_draws_its_views_boxes_up_to_the_budget() {
        let views: Vec<Vec<Cuboid>> = (0..=PANELS)
            .map(|view| {
                (0..VIEW_BOXES)
                    .map(|n| cuboid([n as f32, view as f32, -2.0], Quat::IDENTITY, [0.1; 3], [0; 3]))
                    .collect()
            })
            .collect();
        let boxes = views.iter().map(Vec::as_slice).collect();
        let scene = Scene { boxes, ..looking(Quat::IDENTITY) };
        let instances: Vec<_> = scene.instances().collect();
        assert_eq!(instances.len(), MAX_BOXES);
        let drawn = views.iter().flatten().zip(&instances);
        assert!(drawn.into_iter().all(|(cuboid, instance)| instance.model == cuboid.model));
    }

    /// The panel `spatial` fits volumes to is where `placed` puts the panel's
    /// pixels, seen from the ball the eyes turn in: each eye is on its sphere, and
    /// the head's eye within it, however the head turns.
    #[test]
    fn a_panel_for_the_volumes_is_where_its_pixels_are() {
        let point = [100.0, 700.0];
        for n in 0..PANELS {
            let Panel { top_left, across, down, pixel, eye: ball } = panel(n);
            assert_eq!((ball.centre, ball.radius), (PIVOT, NECK.reach()));
            for orientation in [[0.0, 3.0, 0.0], [-1.5, 0.0, 0.0], [0.4, 1.0, -0.3]].map(Quat::from_rotation_vector) {
                let from_pivot = |at: [f32; 3]| dot(minus(at, ball.centre), minus(at, ball.centre)).sqrt();
                assert!(from_pivot(eye(orientation)) < ball.radius - 0.004, "{orientation:?}");
                for aside in NECK.eyes() {
                    assert!((from_pivot(eye_at(orientation, aside)) - ball.radius).abs() < 1e-6, "{orientation:?}");
                }
            }
            let at: [f32; 3] =
                std::array::from_fn(|i| top_left[i] + (point[0] * across[i] + point[1] * down[i]) * pixel);
            assert!(near(at, on_panel(n, point)), "{n}: {at:?}");
        }
    }

    /// A quad is two triangles that share its diagonal from its bottom left to its
    /// top right, in the atlas's rectangle from its top left.
    #[test]
    fn a_quad_is_two_triangles_over_its_rectangle() {
        let (color, uv) = ([1, 2, 3, 4], [[0.25, 0.5], [0.75, 1.0]]);
        let vertices = quad([-2.0, 1.0, -1.0], [4.0, 0.0, 0.0], [0.0, -2.0, 0.0], [color; 2], uv);
        let corners = [[-2.0, -1.0], [2.0, -1.0], [2.0, 1.0], [-2.0, -1.0], [2.0, 1.0], [-2.0, 1.0]];
        for (vertex, [x, y]) in vertices.iter().zip(corners) {
            assert!(near(vertex.at, [x, y, -1.0]), "{vertex:?}");
            assert_eq!(vertex.uv, [if x < 0.0 { 0.25 } else { 0.75 }, if y > 0.0 { 0.5 } else { 1.0 }]);
            assert_eq!(vertex.color, color);
        }
    }

    /// Ahead is the panel whose middle is nearest in yaw to the eyes' look,
    /// however the head is pitched, but the one ahead before stays until the
    /// look is 5° past its edge, and while the head is pitched steeply.
    #[test]
    fn ahead_is_the_panel_faced() {
        let turned = |yaw: f32, pitch: f32| {
            let pitch = Quat::from_rotation_vector([pitch.to_radians(), 0.0, 0.0]);
            Quat::from_rotation_vector([0.0, yaw.to_radians(), 0.0]) * pitch
        };
        for (yaw, panel) in [(0.0, 0), (45.0, 1), (-45.0, 7), (-20.0, 0), (180.0, 4), (-170.0, 4)] {
            for (pitch, was) in [(0.0, 0), (30.0, 3), (-55.0, 6), (0.0, 4)] {
                assert_eq!(ahead(turned(yaw, pitch), was, &NOTHING), panel, "{yaw}° {pitch}° after {was}");
            }
        }
        // 22.5° is the edge between the first two; -22.5° between the last and the
        // first; ±157.5° either side of behind.
        let edges = [(26.0, 0, 0), (28.0, 0, 1), (19.0, 1, 1), (17.0, 1, 0), (-26.0, 0, 0), (-28.0, 0, 7)];
        let round = [(-19.0, 7, 7), (-17.0, 7, 0), (170.0, 4, 4), (-155.0, 4, 4), (-151.0, 4, 5), (151.0, 4, 3)];
        for (yaw, was, panel) in edges.into_iter().chain(round) {
            assert_eq!(ahead(turned(yaw, 0.0), was, &NOTHING), panel, "{yaw}° after {was}");
        }
        for pitch in [-65.0, 70.0] {
            assert_eq!(ahead(turned(90.0, pitch), 0, &NOTHING), 0, "{pitch}°");
        }
    }

    /// The head turned so many degrees to the left.
    fn left(degrees: f32) -> Quat {
        Quat::from_rotation_vector([0.0, degrees.to_radians(), 0.0])
    }

    /// What glides from another place in the ring is seen there first, then on its way, and at last where its
    /// panel is; and only then do its boxes show.
    #[test]
    fn a_panel_glides_from_where_it_was() {
        let quads = [Quad::new([[90.0, 50.0], [300.0, 400.0]], SOLID, [255; 4])];
        let (from, to) = (aside(1), Stand::new(1, Some(panel::Place::Top)));
        let glides = from.off(to).map(|from| Went { from, since: GOES });
        let there = placed(to, &quads);
        let level = Level { panel: to, ink: there.clone(), glides, ..Level::default() };
        let boxes = [cuboid([0.0; 3], Quat::IDENTITY, [1.0; 3], [0; 3])].into();
        let mut shown = [const { None }; PANELS];
        shown[1] = Some(Shown { levels: [level].into(), boxes, ..Shown::default() });
        let seen = |time| {
            let scene = Scene::new(time, Quat::IDENTITY, FOV, None, &shown);
            let [_, ink, _] = &scene.runs()[..] else { panic!("{:?}", scene.runs()) };
            (ink.parts.concat(), scene.moves(), scene.instances().count())
        };
        let ((first, moves, boxes), was) = (seen(GOES), placed(aside(1), &quads));
        assert!(moves && boxes == 0 && first.iter().zip(&was).all(|(a, b)| near(a.at, b.at)), "{first:?} {was:?}");
        assert!(seen(GOES * 3 / 2).0 != first && seen(2 * GOES) == (there, false, 1));
    }

    /// The panel at the side leaves free what `panel::Place::Side` says, two metres away, for either eye, and so
    /// does the next one to the left, at its side too; and with the head turned 5° to it, each eye has a
    /// thing there in sight, and all of the panel's surface. Who turns to its middle faces it as any other.
    #[test]
    fn a_panel_at_the_side_leaves_what_is_ahead_free() {
        let [width, height] = pixels(SIDE);
        let edges = [[-MARGIN; 2], [width + MARGIN, height + MARGIN]];
        let [from, to] = edges.map(|at| super::on_panel(aside(0), SIDE, at));
        let across = |eye: &Eye, at| shown(&eye.world, at).0[0];
        let next = super::on_panel(aside(1), SIDE, edges[1]);
        for eye in looking(Quat::IDENTITY).eyes(STEREO) {
            let [left, right] = [-0.8, 0.25].map(|x| across(&eye, [x, 0.0, -2.0]));
            assert!(across(&eye, next) < left && right < across(&eye, from));
        }
        for eye in looking(left(-5.0)).eyes(STEREO) {
            for at in [[-0.25, 0.0, -2.0], from, to] {
                let ([x, y, _], front) = shown(&eye.world, at);
                assert!(front && x.abs() < 1.0 && y.abs() < 1.0, "{at:?}: {x} {y}");
            }
        }
        for panel in 0..PANELS {
            let look = left(45.0 * panel as f32 - 15.0);
            let middle = super::gaze(look, look, aside(panel), SIDE).unwrap().gaze;
            assert!(close(middle, [width / 2.0, height / 2.0]), "{panel}: {middle:?}");
        }
    }

    /// All of `panel` at `place`, with something everywhere on it.
    fn full(panel: usize, place: Option<panel::Place>) -> Shown {
        let size = Sizes::default().at(place);
        let surfaces = vec![([[0.0; 2], pixels(size)], 0.0)];
        let level = Level { surfaces, ..Level::empty(Stand::new(panel, place), size) };
        Shown { levels: [level].into(), place, ..Shown::default() }
    }

    /// Wherever two panels stand, the one looked at is ahead, whatever was; and that is only one, so none is
    /// before another.
    #[test]
    fn a_panel_looked_at_is_ahead() {
        let places = [None, Some(panel::Place::Side), Some(panel::Place::Top), Some(panel::Place::Bottom)];
        let mixes = places.into_iter().flat_map(|one| places.map(|other| [one, other]));
        for ([one, other], next) in mixes.flat_map(|mix| (1..PANELS).map(move |next| (mix, next))) {
            let mut shown = [const { None }; PANELS];
            (shown[0], shown[next]) = (Some(full(0, one)), Some(full(next, other)));
            let pitched = |pitch: f32| Quat::from_rotation_vector([pitch.to_radians(), 0.0, 0.0]);
            let looks = (-180..180).flat_map(|yaw| [-9.0, 0.0, 9.0].map(|pitch| left(yaw as f32) * pitched(pitch)));
            for look in looks {
                let is_on = |&panel: &usize| shown[panel].as_ref().unwrap().gaze(look, look).is_some();
                let looked: Vec<_> = [0, next].into_iter().filter(is_on).collect();
                assert!(looked.len() <= 1, "{one:?} {other:?}: {looked:?}");
                for panel in looked {
                    assert!((0..PANELS).all(|was| ahead(look, was, &shown) == panel), "{one:?} {other:?}: {panel}");
                }
            }
        }
    }

    /// Panels come nearer softly, go back a while after nothing is near any more, and turn on their way without a jump.
    /// They end at `NEAREST`, where the two eyes meet on them, and the head's own eye sees them as before. The world
    /// stays where it is, and one eye sees no difference.
    #[test]
    fn panels_come_nearer_for_two_eyes() {
        let mut nearer = Nearer::default();
        let full = FAR / NEAREST;
        let mut at = |ms, is| nearer.apart(Duration::from_millis(ms), is);
        assert_eq!([at(5000, false), at(6000, true), at(6700, true), at(9000, true)], [1.0, 1.0, full, full]);
        assert_eq!([at(10_499, false), at(10_500, true), at(11_999, false), at(12_000, false)], [full; 4]);
        let back = [at(12_200, false), at(12_200, true), at(12_210, true), at(12_890, true), at(12_900, true)];
        assert!(back[0] < full && back[0] == back[1] && back[1..].is_sorted_by(|a, b| a < b), "{back:?}");
        assert!(back[4] == full && back[2] - back[1] < 0.001, "{back:?}");
        assert_eq!([at(14_400, false), at(15_100, false)], [full, 1.0]);

        let head = Quat::from_rotation_vector([0.1, -0.2, 0.0]);
        let (plain, apart) = (looking(head), Scene { apart: full, ..looking(head) });
        let on_panel = [0.5, 0.3, -FAR];
        let x = |clip: &Matrix| shown(clip, on_panel).0[0];
        let [(left, right), (left_near, right_near)] = [&plain, &apart].map(|scene| {
            let eyes = scene.eyes(STEREO);
            (x(&eyes[0].on_head), x(&eyes[1].on_head))
        });
        assert!((left + right - left_near - right_near).abs() < 1e-5);
        assert!(((left_near - right_near) / (left - right) - full).abs() < 1e-4);
        for (plain, apart) in plain.eyes(STEREO).iter().zip(apart.eyes(STEREO)) {
            assert_eq!((plain.world_behind, plain.at), (apart.world_behind, apart.at));
        }
        assert_eq!(plain.eyes(MONO)[0].world, apart.eyes(MONO)[0].world);
    }

    /// The menu is in sight while the head faces the panel ahead, however near the panels are, all but its sign's outer
    /// end, and not over the middle of that. Wherever the user looks on it, the panel that it is beside stays ahead,
    /// whatever stands beside that.
    #[test]
    fn the_menu_is_beside_the_panel_ahead() {
        let on_menu = |nth, at| super::on_panel(Stand::of_menu(nth, None), MENU, at);
        let scenes = [1.0, FAR / NEAREST].map(|apart| Scene { apart, ..looking(Quat::IDENTITY) });
        for eye in scenes.iter().flat_map(|scene| scene.eyes(STEREO)) {
            let ([x, y, _], front) = shown(&eye.world, on_menu(0, [58.0, 32.0]));
            assert!(front && (-1.0..0.0).contains(&x) && (0.0..1.0).contains(&y), "{x} {y}");
        }
        let [wide, high] = pixels(MENU);
        for place in [None, Some(panel::Place::Side), Some(panel::Place::Top), Some(panel::Place::Bottom)] {
            let shown: [_; PANELS] = std::array::from_fn(|nth| Some(full(nth, place)));
            for (nth, at) in (0..PANELS)
                .flat_map(|nth| [[0.0, 0.0], [116.0, 64.0], [0.0, high], [wide, 0.0], [wide, high]].map(|at| (nth, at)))
            {
                assert_eq!(ahead(facing(on_menu(nth, at)), nth, &shown), nth, "{place:?} {at:?}");
            }
        }
    }

    /// The menu opens over the place that it has in an app's main menu, as far as all of it stays in sight.
    #[test]
    fn the_menu_opens_over_its_place() {
        let at = |x| Stand::new(1, None).left_of(VIEWPORT, [x, 700.0]);
        let middle = Stand::new(1, None).left;
        assert!((at(pixels(VIEWPORT)[0] / 2.0) - middle).abs() < 1e-6);
        let opens = |x| Stand::of_menu(1, Some(at(x)));
        assert!((opens(700.0).left - at(700.0)).abs() < 1e-6 && opens(700.0).up == Stand::of_menu(1, None).up);
        assert_eq!(opens(-900.0), Stand::of_menu(1, None));
        assert!((opens(5000.0).left + Stand::of_menu(1, None).left - 2.0 * middle).abs() < 1e-6);
    }

    /// Whether the marker is above where the head faces, before what is `shown`.
    fn is_up(shown: Option<&Shown>) -> bool {
        let mut scene = looking(Quat::IDENTITY);
        scene.marks(Marker::Opens, shown, STEREO, &mut Marks::default());
        let Some(Marked::Ahead(ink)) = scene.marker else { panic!("it has no keys") };
        ink.iter().all(|vertex| vertex.at[1] > 0.0)
    }

    /// The panel at the top begins where `panel::Place::Top` says, in sight of either eye while the head faces
    /// what is straight ahead, with its app's name, which is on that edge; and ends there. The look that is on
    /// nothing there is on no panel, and the marker is below then.
    #[test]
    fn a_panel_at_the_top_begins_in_sight() {
        let (place, [width, height]) = (Stand::new(0, Some(panel::Place::Top)), pixels(VIEWPORT));
        for eye in looking(Quat::IDENTITY).eyes(STEREO) {
            let ([x, y, _], front) = shown(&eye.world, super::on_panel(place, VIEWPORT, [300.0, -20.0]));
            assert!(front && x.abs() < 1.0 && (0.9..1.0).contains(&y), "{x} {y}");
        }
        let up = |y| {
            let [_, y, z] = minus(super::on_panel(place, VIEWPORT, [width / 2.0, y]), eye(Quat::IDENTITY));
            y.atan2(-z).to_degrees()
        };
        assert!((up(0.0) - 10.9).abs() < 0.1 && (up(height) + 7.8).abs() < 0.1, "{} {}", up(0.0), up(height));
        let (mut at_top, look) = (full(0, Some(panel::Place::Top)), Quat::IDENTITY);
        assert!(at_top.gaze(look, look).is_some());
        at_top.levels = [Level { surfaces: Vec::new(), ..at_top.levels[0].clone() }].into();
        assert!(at_top.gaze(look, look).is_none());
        let markers = [None, Some(&full(0, None)), Some(&at_top)].map(is_up);
        assert_eq!(markers, [true, true, false]);
    }

    /// The panel at the bottom is as far down as that at the top is up: it ends in sight of either eye, with its app's
    /// name, which is on that edge. The marker is above then.
    #[test]
    fn a_panel_at_the_bottom_ends_in_sight() {
        let (place, [width, height]) = (Stand::new(0, Some(panel::Place::Bottom)), pixels(VIEWPORT));
        for eye in looking(Quat::IDENTITY).eyes(STEREO) {
            let ([x, y, _], front) = shown(&eye.world, super::on_panel(place, VIEWPORT, [300.0, height + 20.0]));
            assert!(front && x.abs() < 1.0 && (-1.0..-0.9).contains(&y), "{x} {y}");
        }
        let up = |y| {
            let [_, y, z] = minus(super::on_panel(place, VIEWPORT, [width / 2.0, y]), eye(Quat::IDENTITY));
            y.atan2(-z).to_degrees()
        };
        assert!((up(0.0) - 7.8).abs() < 0.1 && (up(height) + 10.9).abs() < 0.1, "{} {}", up(0.0), up(height));
        assert!(is_up(Some(&full(0, Some(panel::Place::Bottom)))));
    }

    /// The upright head, turned and pitched, whose look from the eye goes through
    /// `target`: found by turning it so again and again, as the eye moves little as
    /// the head turns.
    fn facing(target: [f32; 3]) -> Quat {
        (0..16).fold(Quat::IDENTITY, |orientation, _| {
            let [x, y, z] = minus(target, eye(orientation));
            let pitch = Quat::from_rotation_vector([y.atan2(x.hypot(z)), 0.0, 0.0]);
            Quat::from_rotation_vector([0.0, (-x).atan2(-z), 0.0]) * pitch
        })
    }

    /// The gaze is where the look from the eye meets a panel, at the pixel `placed`
    /// puts there: facing a panel by turning only, its middle; 6 pixels within each
    /// edge, there, and as far past it, none; and none on a panel aside or behind.
    #[test]
    fn the_gaze_is_where_the_look_from_the_eye_meets_a_panel() {
        let [width, height] = PANEL_PIXELS.map(|side| side as f32);
        for panel in 0..PANELS {
            let middle = [width / 2.0, height / 2.0];
            let at = Quat::from_rotation_vector([0.0, panel as f32 * TAU / PANELS as f32, 0.0]);
            assert!(gaze(at, panel).is_some_and(|at| close(at, middle)), "{panel}: {:?}", gaze(at, panel));
            // A quarter turn aside, and behind.
            for other in [2, 4] {
                assert_eq!(gaze(at, (panel + other) % PANELS), None, "{panel}");
            }
            // Left, right, top and bottom.
            let edges = [
                ([6.0, height / 2.0], [-6.0, height / 2.0]),
                ([width - 6.0, height / 2.0], [width + 6.0, height / 2.0]),
                ([width / 2.0, 6.0], [width / 2.0, -6.0]),
                ([width / 2.0, height - 6.0], [width / 2.0, height + 6.0]),
            ];
            for (inside, past) in edges {
                let orientation = facing(on_panel(panel, inside));
                let Some(at) = gaze(orientation, panel) else { panic!("{panel}: {inside:?}") };
                assert!(close(at, inside), "{panel}: {inside:?} {at:?}");
                assert_eq!(gaze(facing(on_panel(panel, past)), panel), None, "{panel}: {past:?}");
            }
        }
    }

    /// No size is made that has room for more text than that of a panel that asks for nothing.
    #[test]
    #[should_panic = "too much text"]
    fn no_panel_has_room_for_more_text() {
        let [width, height] = PANEL_PIXELS;
        sized([width, height + 100]);
    }

    /// The middle of a panel of any size is where that of each other is. So what shows as far from
    /// its middle is at the same place, as it rises and goes counter to the head too; and the look
    /// is on it to its own edges.
    #[test]
    fn a_panel_of_any_size_has_the_same_middle() {
        let by = [[-250.0, 300.0], [-150.0, 420.0]];
        let level = |panel, size| {
            let middle = pixels(size).map(|side| side / 2.0);
            let rect = by.map(|by| std::array::from_fn(|i| middle[i] + by[i]));
            // What rises comes to the eye about a point of it.
            let (quad, middle) = (Quad::new(rect, SOLID, [255; 4]), rect[0]);
            let raised = Raised {
                solid: 0..1,
                ink: 0..0,
                rect,
                height: 5.0,
                shade: 0,
                middle: Some(middle),
                target: None,
                out: 5.0,
                rest: 3.0,
                most: 5.0,
            };
            let mut drawn = panels::Level::default();
            (drawn.height, drawn.rect, drawn.solid, drawn.raised) = (5.0, rect, vec![quad], vec![raised.clone()]);
            let (went, counter) =
                (Went { from: -2.0, since: Duration::ZERO }, Some(Counter { middle, half: [90.0; 2], marker: None }));
            Level { rose: went, rising: vec![(raised, went)], counter, ..Level::new(panel, size, &drawn) }
        };
        for (panel, size) in (0..PANELS).flat_map(|panel| [[600, 960], [600, 700]].map(|size| (panel, sized(size)))) {
            let ahead = Quat::from_rotation_vector([0.0, panel as f32 * TAU / PANELS as f32 + 0.1, 0.0]);
            let height = pixels(size)[1];
            let [is, was] =
                [size, VIEWPORT].map(|size| level(panel.into(), size).parts(false, GOES / 2, ahead).concat());
            assert!(is.iter().zip(&was).all(|(is, was)| near(is.at, was.at)), "{panel}: {is:?} {was:?}");
            for (at, looks) in
                [([4.0, height - 4.0], true), ([-4.0, height - 4.0], false), ([4.0, height + 4.0], false)]
            {
                let head = facing(super::on_panel(panel.into(), size, at));
                let aim = super::gaze(head, head, panel.into(), size);
                assert_eq!(aim.is_some(), looks, "{panel}: {at:?}");
                assert!(aim.is_none_or(|aim| close(aim.gaze, at)), "{panel}: {aim:?}");
            }
        }
    }

    /// The look goes by the head, and without its tremble by the steady one, even where that looks
    /// past the panel's edge; but the head's look alone says whether the panel is looked at.
    #[test]
    fn the_look_is_told_with_the_head_s_tremble_and_without() {
        for [head, steady] in [[[300.0, 200.0], [306.0, 190.0]], [[4.0, 200.0], [-4.0, 203.0]]] {
            let [at, still] = [head, steady].map(|point| facing(on_panel(1, point)));
            let aim = super::gaze(at, still, 1.into(), VIEWPORT).unwrap();
            assert!(close(aim.gaze, head) && close(aim.steady, steady), "{aim:?}");
            assert_eq!(super::gaze(still, at, 1.into(), VIEWPORT).is_some(), steady[0] > 0.0);
        }
    }

    /// The reticle covers the gaze: whichever way the head turns, the pixel of the
    /// gaze shows in the middle of the screen, where the reticle's middle is. Side
    /// by side, both eyes meet on it as far as they do on what is there, or a hair
    /// before that, anywhere on the panel faced, to its edges and corners, however far
    /// in front of the panel that is.
    #[test]
    fn the_reticle_covers_the_gaze() {
        // Every degree round, and pitched a little; and facing each panel's pixels
        // from edge to edge, half a pixel within them, its corners too.
        let round = (-180..180).flat_map(|yaw| {
            [-9.0f32, -8.0, -3.0, 0.0, 6.0, 9.0].map(|pitch| {
                let pitch = Quat::from_rotation_vector([pitch.to_radians(), 0.0, 0.0]);
                (Quat::from_rotation_vector([0.0, (yaw as f32).to_radians(), 0.0]) * pitch, None)
            })
        });
        let [width, height] = PANEL_PIXELS.map(|side| side as f32 - 1.0);
        let across = (0..PANELS).flat_map(|panel| {
            (0..=16).flat_map(move |i| {
                (0..=12).map(move |j| {
                    let point = [0.5 + width * i as f32 / 16.0, 0.5 + height * j as f32 / 12.0];
                    (facing(on_panel(panel, point)), Some(panel))
                })
            })
        });
        let (mut shown_on, mut worst) = (0, 0.0f32);
        for (orientation, panel) in round.chain(across) {
            let Eye { world, on_head, .. } = one(orientation);
            let panel = panel.unwrap_or_else(|| ahead(orientation, 0, &NOTHING));
            let Some(point) = gaze(orientation, panel) else { continue };
            shown_on += 1;
            let ([x, y, _], front) = shown(&world, on_panel(panel, point));
            assert!(front && x.abs() < 1e-3 && y.abs() < 1e-3, "{orientation:?} on {panel}: {x} {y}");
            for height in [0.0, 1.0, 3.0, 5.0, 10.0] {
                let ahead = settled(&mut Reticle::default(), orientation, panel, &over(panel, vec![(WHOLE, height)]));
                let [x, y, _] = shown(&on_head, [0.0, 0.0, -ahead]).0;
                assert!(x.abs() < 1e-6 && y.abs() < 1e-6);
                // How much further right the left eye sees something than the right one, in the
                // glasses' pixels.
                let eyes = looking(orientation).eyes(STEREO);
                let [left, right] = &eyes[..] else { panic!("not two eyes") };
                let apart = |clip: &dyn Fn(&Eye) -> Matrix, at| {
                    (shown(&clip(left), at).0[0] - shown(&clip(right), at).0[0]) * MONO[0] as f32 / 2.0
                };
                let mut on = placed(panel, &[Quad::new([point; 2], SOLID, [0; 4])]);
                nearer(&mut on, panel.into(), height);
                let before = apart(&|eye| eye.on_head, [0.0, 0.0, -ahead]) - apart(&|eye| eye.world, on[0].at);
                worst = worst.max((before - HAIR).abs());
            }
        }
        assert!(shown_on > 2500 && worst < 0.05, "{shown_on}, {worst} px");
    }

    /// All of a panel.
    const WHOLE: Rect = [[0.0; 2], [PANEL_PIXELS[0] as f32, PANEL_PIXELS[1] as f32]];

    /// What shows on `panel` alone: these surfaces, and nothing on them.
    fn over(panel: usize, surfaces: Vec<(Rect, f32)>) -> [Option<Shown>; PANELS] {
        let mut shown: [Option<Shown>; PANELS] = Default::default();
        let level = Level { panel: panel.into(), surfaces, ..Level::default() };
        shown[panel] = Some(Shown { levels: [level].into(), ..Shown::default() });
        shown
    }

    /// On a panel at the side it is as far as on any other.
    #[test]
    fn the_reticle_is_on_a_panel_at_the_side() {
        let far = |place, look| {
            let level = Level { surfaces: vec![([[0.0; 2], pixels(SIDE)], 5.0)], ..Level::empty(place, SIDE) };
            let mut shown = [const { None }; PANELS];
            shown[1] = Some(Shown { levels: [level].into(), ..Shown::default() });
            settled(&mut Reticle::default(), look, 1, &shown)
        };
        for degrees in [-6.0, 0.0, 6.0] {
            let [there, at_side] = [far(1.into(), left(45.0 + degrees)), far(aside(1), left(30.0 + degrees))];
            assert!((there - at_side).abs() < 1e-4 && there < 0.95 * FAR, "{there} {at_side}");
        }
    }

    /// How far ahead `reticle` is once it is where it goes.
    fn settled(reticle: &mut Reticle, orientation: Quat, panel: usize, on: &[Option<Shown>; PANELS]) -> f32 {
        let mut ahead = |time| reticle.at(&Scene { time, ..looking(orientation) }, on[panel].as_ref(), None);
        ahead(Duration::ZERO);
        ahead(GOES)
    }

    /// The reticle goes over to what the look comes on, from as far as it was, and is all but
    /// there in 100 ms; over no panel it stays. It is on the nearest there: what stands out of
    /// what it is on, the first of the levels.
    #[test]
    fn the_reticle_moves_over_what_is_under_it() {
        let point = |x| facing(on_panel(0, [x, 400.0]));
        let card = [[600.0, 300.0], [900.0, 500.0]];
        let button = [[700.0, 350.0], [800.0, 450.0]];
        let shown = over(0, vec![(WHOLE, 0.0), (card, 2.0), (button, 3.0)]);
        let far = |x, height| settled(&mut Reticle::default(), point(x), 0, &over(0, vec![(WHOLE, height)]));
        let (mut reticle, mut now) = (Reticle::default(), Duration::ZERO);
        let mut ahead = |orientation, after| {
            now += Duration::from_millis(after);
            reticle.at(&Scene { time: now, ..looking(orientation) }, shown[0].as_ref(), None)
        };
        ahead(point(500.0), 0);
        let mut was = ahead(point(500.0), 200);
        assert!((was - far(500.0, 0.0)).abs() < 1e-5);
        for (x, height) in [(601.0, 2.0), (701.0, 3.0), (799.0, 3.0), (850.0, 2.0), (950.0, 0.0)] {
            let (there, first) = (far(x, height), ahead(point(x), 200));
            // Along what it is on it goes with the look.
            let from = if x == 799.0 { there } else { was };
            assert!((first - from).abs() < 1e-5, "{x}: {first}, not {from}");
            assert!((ahead(point(x), 100) - there).abs() <= 0.02 * (first - there).abs() + 1e-5, "{x}");
            was = ahead(point(x), 100);
            assert!((was - there).abs() < 1e-5, "{x}: {was}, not {there}");
        }
        assert_eq!([0, 500].map(|after| ahead(point(-50.0), after)), [was; 2]);
        assert!((ahead(point(601.0), 0) - was).abs() < 1e-5);
        // A level over it hides what stands out nearer under that.
        let mut two = over(0, vec![(WHOLE, 0.0), (button, 9.0)]);
        let dialog = Level { surfaces: vec![(card, 5.0)], ..Level::default() };
        let levels = &mut two[0].as_mut().unwrap().levels;
        *levels = levels.iter().cloned().chain([dialog]).collect();
        assert!((settled(&mut Reticle::default(), point(750.0), 0, &two) - far(750.0, 5.0)).abs() < 1e-5);
    }

    /// It goes over to a screen in the world likewise, however far that is, if the look is on no panel.
    #[test]
    fn the_reticle_goes_to_a_screen_in_the_world() {
        let [shown, ..] = over(0, vec![(WHOLE, 0.0)]);
        let (mut reticle, away) = (Reticle::default(), Quat::from_rotation_vector([0.0, PI, 0.0]));
        let mut at =
            |orientation, time, behind| reticle.at(&Scene { time, ..looking(orientation) }, shown.as_ref(), behind);
        let far = at(Quat::IDENTITY, Duration::ZERO, Some(4.0));
        assert!(far < 3.0 && at(away, GOES, Some(4.0)) == far);
        assert!((at(away, 2 * GOES, Some(4.0)) - 4.0).abs() < 0.05);
        assert!((at(away, 4 * GOES, Some(4.1)) - 4.1).abs() < 0.05 && (at(away, 4 * GOES, None) - 4.1).abs() < 0.05);
        assert!((at(away, 5 * GOES, Some(3.0)) - 4.1).abs() < 0.05);
    }

    /// The reticle is over what the look is on in the size that shows, and over nothing beside that.
    #[test]
    fn the_reticle_goes_by_the_size_that_shows() {
        let (size, card) = (sized([600, 700]), [[0.0; 2], [100.0, 700.0]]);
        let mut small = over(0, Vec::new());
        small[0].as_mut().unwrap().levels = [Level { size, surfaces: vec![(card, 5.0)], ..Level::default() }].into();
        for (x, is_on) in [(50.0, true), (-50.0, false)] {
            let point = Quad::new([[x, 350.0]; 2], SOLID, [0; 4]);
            let look = facing(super::placed(0.into(), size, &[point])[0].at);
            let far = settled(&mut Reticle::default(), look, 0, &over(0, vec![(WHOLE, 5.0)]));
            assert_eq!(settled(&mut Reticle::default(), look, 0, &small), if is_on { far } else { FAR });
        }
    }

    /// However far the reticle is, each eye sees it as large.
    #[test]
    fn the_reticle_looks_as_large_however_far() {
        let sides = [2.2, FAR, 2.6].map(|far| {
            let scene = Scene { reticle: Some(far), ..looking(Quat::IDENTITY) };
            let reticle = scene.runs().pop().unwrap().parts.concat();
            let side = |eye: &Eye| {
                let [left, right] = [0, 1].map(|corner| shown(&eye.on_head, reticle[corner].at).0[0]);
                right - left
            };
            scene.eyes(STEREO).iter().map(side).collect::<Vec<_>>()
        });
        assert!(sides.concat().iter().all(|side| (side - sides[1][0]).abs() < 1e-5), "{sides:?}");
    }

    /// The keys on the screen for a field with its top at `top`.
    fn keys(top: f32) -> Level {
        let field = [[64.0, top], [1228.0, top + 62.0]];
        Pad::new(Keymap::default(), field, VIEWPORT, Some(Language::ENGLISH), false).at_rest(0.into())
    }

    /// Has the widest marker show at `time` before these `keys`, if there are any, with the head turned by so many
    /// degrees left and up, and rolled: each eye sees all of it as it is drawn, over all else. How far apart from the
    /// keys it is at least; or if it is by them its middle, on the side away from the field.
    fn marks(keys: Option<&Level>, [left, up, rolled]: [f32; 3], time: Duration, was: &mut Marks) -> f32 {
        let marker = markers().max_by_key(|marker| marker.ink().len()).unwrap();
        let turned = |v: [f32; 3]| Quat::from_rotation_vector(v.map(f32::to_radians));
        let head = turned([0.0, left, 0.0]) * turned([up, 0.0, 0.0]) * turned([0.0, 0.0, rolled]);
        let menu = [Level::default()];
        let mut scene = Scene { time, menu: &menu, ..looking(head) };
        let typing = keys.map(|keys| Shown { levels: [keys.clone()].into(), ..full(0, None) });
        scene.marks(marker, typing.as_ref(), STEREO, was);
        let mut runs = scene.runs();
        let before_head = runs.pop().unwrap();
        assert!(before_head.on_head && before_head.parts.len() == if was.by_keys { 1 } else { 2 });
        let last = if was.by_keys { runs.pop().unwrap() } else { before_head };
        assert!(last.on_head != was.by_keys && last.over_boxes == was.by_keys);
        let (ink, on_head) = (last.parts.last().unwrap().to_vec(), last.on_head);
        assert_eq!(ink.len(), 6 * marker.ink().len());
        let solid = keys.map_or(Vec::new(), |keys| keys.parts(false, time, scene.steady).concat());
        let apart = scene.eyes(STEREO).into_iter().map(|eye| {
            let ends = |clip: &Matrix, of: &[Vertex]| {
                let seen = of.iter().map(|vertex| shown(clip, vertex.at)).filter(|(_, front)| *front);
                seen.fold([[1e9; 2], [-1e9; 2]], |[from, to]: [[f32; 2]; 2], (at, _)| {
                    [std::array::from_fn(|i| from[i].min(at[i])), std::array::from_fn(|i| to[i].max(at[i]))]
                })
            };
            let [from, to] = ends(if on_head { &eye.on_head } else { &eye.world }, &ink);
            let turned = [left, up, rolled];
            assert!(from.into_iter().chain(to).all(|at| at.abs() <= 1.0), "{turned:?} {time:?}: {from:?} {to:?}");
            let [low, high] = ends(&eye.world, &solid);
            if let Some(counter) = keys.and_then(|keys| keys.counter).filter(|_| was.by_keys && rolled == 0.0) {
                // The ends of a panel seen from the side are not level.
                let middle = (from[1] + to[1]) / 2.0;
                return if counter.marker > Some(0.0) { low[1] - middle } else { middle - high[1] };
            }
            (0..2).map(|i| (from[i] - high[i]).max(low[i] - to[i])).fold(-1e9, f32::max)
        });
        apart.fold(1e9, f32::min)
    }

    /// While the user types on the screen, in any field of a panel down to its lowest, each eye sees all of the
    /// microphone's marker wherever they look, and it never lies over the keys. While they look at the field's text or
    /// at the keys it is by those; and as the head trembles it doesn't go to and fro.
    #[test]
    fn the_marker_is_by_the_keys_or_before_the_head() {
        for top in [0.0, 200.0, 350.0, 500.0, pixels(VIEWPORT)[1] - 62.0] {
            let keys = Level { rose: Went::default(), ..keys(top) };
            let [[_, from], [_, to]] = keys.surfaces[0].0;
            let (mut was, mut places) = (Marks::default(), HashSet::new());
            assert_eq!(from > top, keys.counter.unwrap().marker > Some(0.0));
            for (left, rolled) in [(-25.0, 0.0), (-9.0, 0.0), (0.0, 12.0), (4.0, 0.0), (18.0, 0.0)] {
                for up in (-28..28).map(|up| up as f32) {
                    let mut changes = 0;
                    for trembles in [0.0, 0.2, -0.2, 0.4, 0.2, 0.6] {
                        let (last, turned) = (was, [left, up + trembles, rolled]);
                        let apart = marks(Some(&keys), turned, Duration::ZERO, &mut was);
                        assert!(rolled != 0.0 || apart >= 0.0, "{top} {turned:?}: {apart}");
                        let by_keys = was.by_keys;
                        changes += usize::from(last != was);
                        places.insert(by_keys);
                        let head = Quat::from_rotation_vector([0.0, left.to_radians(), 0.0])
                            * Quat::from_rotation_vector([turned[1].to_radians(), 0.0, 0.0]);
                        let looks = gaze(head, 0).filter(|_| left.abs() < 20.0 && rolled == 0.0);
                        let types = looks.is_some_and(|[_, y]| (from.min(top + 20.0)..to.max(top + 42.0)).contains(&y));
                        assert!(by_keys || !types, "{top} {turned:?}");
                    }
                    assert!(changes < 2, "{top} {left} {up}");
                }
            }
            assert_eq!(places.len(), 2);
        }
    }

    /// As the keys come each eye sees all of the marker too, and so it does in the first frame without them.
    #[test]
    fn the_marker_is_in_sight_as_the_keys_come_and_go() {
        for up in [-20.0, -8.0, 0.0, 8.0, 20.0] {
            let (keys, mut was) = (keys(200.0), Marks::default());
            for passed in (0..60).map(|frame| GOES * frame / 50) {
                marks(Some(&keys), [2.0, up, 0.0], keys.rose.since + passed, &mut was);
            }
            assert!(was.by_keys || up != 0.0);
            marks(None, [2.0, up, 0.0], Duration::ZERO, &mut was);
            assert!(!was.by_keys);
        }
    }

    /// The marker goes with the keys as they rise and glide, and is before the head on their other side also where a
    /// panel at the top would have it over them.
    #[test]
    fn the_marker_goes_as_the_keys_do() {
        let [rose, across] = [-2.0, 0.1].map(|from| Went { from, since: GOES });
        let keys = Level { rose, glides: [across, Went::default()], ..keys(200.0) };
        let marked = keys.marked(&Marker::Opens.ink()).unwrap();
        assert!((marked.rose, marked.glides) == (rose, keys.glides));
        assert!(Level::default().marked(&[]).is_none());
        for (up, low) in [(25.0f32, false), (-25.0, true)] {
            let mut scene = looking(Quat::from_rotation_vector([up.to_radians(), 0.0, 0.0]));
            let shown = Shown { levels: [keys.clone()].into(), ..full(0, Some(panel::Place::Top)) };
            let mut marks = Marks::default();
            scene.marks(Marker::Opens, Some(&shown), STEREO, &mut marks);
            assert!(!marks.by_keys && marks.low == low, "{up}");
        }
    }

    /// The marker is over all there is, and the reticle too, wherever the head looks; on glasses each eye
    /// sees all of it, whatever it says, as far off as a panel that it faces.
    #[test]
    fn the_marker_is_over_all_else_wherever_the_head_looks() {
        for (marker, turned, up) in markers().flat_map(|marker| [(marker, 0.0, MARKER_UP), (marker, 1.0, -MARKER_UP)]) {
            let head = Quat::from_rotation_vector([0.3, turned, 0.0]);
            let scene = Scene { marker: Some(Marked::ahead(marker, [0.0, up])), ..looking(head) };
            let last = scene.runs().pop().unwrap();
            assert!(last.on_head && last.parts.len() == 2 && last.parts[1].len() == 6 * marker.ink().len());
            let middles = scene.eyes(STEREO).into_iter().map(|eye| {
                let seen: Vec<_> = last.parts[1].iter().map(|vertex| shown(&eye.on_head, vertex.at).0).collect();
                assert!(seen.iter().all(|at| at[..2].iter().all(|part| part.abs() < 0.98)));
                let across = seen.iter().map(|at| at[0]);
                (across.clone().reduce(f32::min).unwrap() + across.reduce(f32::max).unwrap()) / 2.0
            });
            let panel = super::panel(0.into(), VIEWPORT);
            let ahead = [0.0, 0.0, panel.top_left[2]];
            let faced = looking(Quat::IDENTITY).eyes(STEREO).into_iter().map(|eye| shown(&eye.world, ahead).0[0]);
            assert!(middles.zip(faced).all(|(marker, panel)| (marker - panel).abs() < 1e-3));
        }
    }

    /// The reticle is the ring over its rim, 28 of the glasses' pixels a side at 47 a degree,
    /// ahead of the eyes, as far as the middle of the panel faced.
    #[test]
    fn the_reticle_is_a_ring_over_its_rim_ahead_of_the_eyes() {
        assert_eq!(RETICLE.len(), 12);
        for (mark, (role, uv)) in RETICLE.chunks(6).zip([(Role::Panel, RIM), (Role::Focus, RING)]) {
            for vertex in mark {
                let [x, y, z] = vertex.at;
                assert_eq!([x.abs(), y.abs(), z], [RETICLE_HALF_SIDE, RETICLE_HALF_SIDE, -FAR]);
                assert_eq!(vertex.uv, [uv[usize::from(x > 0.0)][0], uv[usize::from(y < 0.0)][1]]);
                assert_eq!(vertex.color, role.color());
            }
        }
        let side = 2.0 * (RETICLE_HALF_SIDE / FAR).atan().to_degrees() * 47.0;
        assert!((side - 28.0).abs() < 0.1 && (FAR - 2.42).abs() < 0.01, "{side} at {FAR}");
    }

    /// A frame draws level by level, of each the solid quads of every panel, then
    /// their ink, whichever panels have it; and the reticle last, on the head.
    #[test]
    fn a_frame_draws_level_by_level_and_the_reticle_last() {
        let time = Duration::from_secs(9);
        let knob = Moving { solid: 0..1, ink: 0..1, motion: Motion::Goes(7), left: 5.0, right: 5.0 };
        let quads = |panel, uv| placed(panel, &[Quad::new([[0.0; 2], [9.0; 2]], uv, [255; 4])]);
        let level = |panel| Level {
            panel,
            solid: quads(panel, SOLID),
            ink: quads(panel, RING),
            moving: vec![(knob.clone(), Went::default())],
            ..Level::default()
        };
        let views = [vec![level(0.into()), level(0.into())], vec![level(3.into())]];
        let (world, menu) = (views.iter().map(Vec::as_slice).collect(), [level(1.into())]);
        let scene = Scene { world, menu: &menu, time, ..looking(Quat::IDENTITY) };
        let [a, b] = &views;
        let expected = [
            (false, false, vec![&a[0].solid[..], &b[0].solid]),
            (true, false, vec![&a[0].ink, &b[0].ink]),
            (false, false, vec![&a[1].solid]),
            (true, false, vec![&a[1].ink]),
            (false, false, vec![&menu[0].solid]),
            (true, false, vec![&menu[0].ink]),
            (true, true, vec![&RETICLE[..]]),
        ];
        let runs = scene.runs();
        let shown: Vec<_> = runs
            .iter()
            .map(|run| (matches!(run.kind, Kind::Ink), run.on_head, run.parts.iter().map(|part| &part[..]).collect()))
            .collect();
        assert_eq!(shown, expected);
        // Only the menu is before boxes that are nearer.
        let over: Vec<_> = runs.iter().map(|run| run.over_boxes).collect();
        assert_eq!(over, [false, false, false, false, true, true, false]);
        // A knob that is where it went is copied no more.
        assert!(
            runs.iter()
                .filter(|run| !run.on_head)
                .flat_map(|run| &run.parts)
                .all(|part| matches!(part, Cow::Borrowed(_)))
        );
    }

    /// What is in a picture's place shows, and not the picture, which is not there, wherever in its
    /// level's ink they are.
    #[test]
    fn a_picture_that_is_not_there_is_not_drawn() {
        let quad = |x| Quad::new([[x, 0.0], [x + 9.0, 9.0]], RING, [255; 4]);
        let quads: Vec<_> = (0..7).map(|n| quad(n as f32 * 10.0)).collect();
        let of = PictureRef { digest: [7; 32], width: 9, height: 9 };
        let pictures = [0..2, 4..6].map(|instead| (Pictured { of, instead, size: [9.0; 2], radius: 1.0 }, None));
        let level = [Level { ink: placed(0, &quads), pictures: pictures.into(), ..Level::default() }];
        let scene = Scene { world: vec![&level], reticle: None, ..looking(Quat::IDENTITY) };
        let shown: Vec<_> = scene.runs().into_iter().flat_map(|run| run.parts.concat()).collect();
        assert_eq!(shown, placed(0, &[0, 1, 3, 4, 5].map(|n| quads[n])));
        // Also if there is nothing in its place, as of a photo of someone without initials.
        let bare = (Pictured { instead: 2..2, ..level[0].pictures[0].0.clone() }, None);
        let bare = [Level { pictures: vec![bare], ..level[0].clone() }];
        let bare = Scene { world: vec![&bare], reticle: None, ..looking(Quat::IDENTITY) };
        let shown: Vec<_> = bare.runs().into_iter().flat_map(|run| run.parts.concat()).collect();
        assert_eq!(shown, placed(0, &[0, 1, 3, 4, 5, 6].map(|n| quads[n])));
        // Also where some of them are in what moves, and those did move.
        let moving = Moving { solid: 0..0, ink: 1..6, motion: Motion::Turns, left: 5.0, right: 5.0 };
        let moves = [Level { moving: vec![(moving, Went::default())], ..level[0].clone() }];
        let scene = Scene { world: vec![&moves], time: TURN / 3, ..scene };
        let shown: Vec<_> = scene.runs().into_iter().flat_map(|run| run.parts.concat()).collect();
        let all = moves[0].parts(true, scene.time, scene.steady).concat();
        assert!(shown == [&all[..12], &all[18..36]].concat() && shown[6..] != placed(0, &quads[1..6])[..]);
        // In another order than their ink's, and past its end, they end no shell.
        let [first, second] =
            [0..2, 4..90].map(|instead| (Pictured { instead, ..level[0].pictures[0].0.clone() }, None));
        let level = [Level { pictures: vec![second, first], ..level[0].clone() }];
        Scene { world: vec![&level], ..scene }.runs();
    }

    /// The keys on the screen, as they are over a page.
    const KEYS: Counter = Counter { middle: [600.0, 500.0], half: [452.0, 193.0], marker: None };
    /// How high they are there.
    const HIGH: f32 = 2.7;

    /// What goes counter to the head has under the reticle, at each frame, what the shell takes it
    /// that the user looks at, to a pixel and a half, from beyond one end to beyond the other and
    /// as the head trembles, and the reticle is as high as it there alone; it goes no farther than
    /// it is to, whatever the head does.
    #[test]
    fn the_look_meets_what_comes_to_it() {
        let turned = |[yaw, pitch]: [f32; 2]| {
            Quat::from_rotation_vector([0.0, yaw, 0.0]) * Quat::from_rotation_vector([pitch, 0.0, 0.0])
        };
        let mut met = [0.0f32; 2];
        for panel in [0, 3] {
            for (yaw, pitch) in (-25..=25).flat_map(|yaw| [-0.13, -0.03, 0.09].map(|pitch| (yaw as f32 / 100.0, pitch)))
            {
                let ahead = panel as f32 * TAU / PANELS as f32;
                let (orientation, steady) = (turned([ahead + yaw, pitch]), turned([ahead + yaw + 0.01, pitch - 0.005]));
                let [look, still] =
                    [orientation, steady].map(|head| look_on(head, FORWARD, panel.into(), VIEWPORT).unwrap());
                let aim = Aim { gaze: look, steady: still };
                let under = KEYS.under(aim);
                met = [met[0].min(under[0]), met[1].max(under[0])];
                let at: [f32; 2] = std::array::from_fn(|i| KEYS.middle[i] + under[i]);
                let rect = [at.map(|at| at - 9.0), at.map(|at| at + 9.0)];
                let mut solid = placed(panel, &[Quad::new(rect, SOLID, [255; 4])]);
                nearer(&mut solid, panel.into(), HIGH);
                let rect = [-1.0, 1.0].map(|side| std::array::from_fn(|i| KEYS.middle[i] + side * KEYS.half[i]));
                let level = Level {
                    panel: panel.into(),
                    solid,
                    counter: Some(KEYS),
                    surfaces: vec![(rect, HIGH)],
                    ..Level::default()
                };
                let on = (0..2).all(|i| (-KEYS.half[i]..KEYS.half[i]).contains(&under[i]));
                let shown_there = Shown { levels: [level.clone()].into(), ..Shown::default() };
                assert_eq!(shown_there.height(aim), if on { HIGH } else { 0.0 });
                let parts = level.parts(false, Duration::ZERO, steady);
                let ([a, _, b, ..], world) = (&parts[0][..], one(orientation).world) else { panic!() };
                let ([left, top, _], [right, bottom, _]) = (shown(&world, a.at).0, shown(&world, b.at).0);
                let off = [(left + right) / 2.0 * 960.0, (top + bottom) / 2.0 * 540.0];
                assert!(off.iter().all(|off| off.abs() < 1.5), "{panel} {yaw} {pitch}: {off:?}");
            }
        }
        assert!(met[0] < -452.0 && met[1] > 452.0, "{met:?}");
        let [across, down] = Counter::reach(KEYS.half);
        assert_eq!(KEYS.away([600.0, 500.0]), [0.0; 2]);
        assert_eq!(KEYS.away([780.0, 400.0]), [-180.0, 50.0]);
        // Far off it is as near as it goes, and never beyond.
        assert_eq!(KEYS.away([-9e5, 9e5]), [-across, down]);
        for at in (-2000..3000).map(|at| at as f32) {
            let ([x, y], next) = (KEYS.away([at; 2]), KEYS.away([at + 1.0; 2]));
            assert!(x.abs() <= across && y.abs() <= down, "{at}");
            assert!((x - next[0]).abs() <= 1.01 && (y - next[1]).abs() <= 1.01, "{at}");
        }
    }

    /// What moves is where it is by the time, on any panel, among what stands still: an icon
    /// turns clockwise in its place, a stretch swings a little to either side, and what goes
    /// over slows down to where it rests.
    #[test]
    fn quads_move_by_the_time() {
        let quads = [0.0, 100.0, 200.0, 300.0, 400.0].map(|x| Quad::new([[x, 50.0], [x + 20.0, 70.0]], RING, [255; 4]));
        // As a swing begins, and with it a turn, which takes half as long.
        let since = 2000 * SWING;
        let motions = [(Motion::Turns, 30.0), (Motion::Swings, 30.0), (Motion::Swings, 900.0), (Motion::Goes(7), 30.0)];
        let moving = motions.iter().zip(1..).map(|(&(motion, left), n)| {
            (Moving { solid: 0..0, ink: n..n + 1, motion, left, right: 0.0 }, Went { from: -60.0, since })
        });
        let moving: Vec<_> = moving.collect();
        for panel in 0..PANELS {
            let ink = placed(panel, &quads);
            let level = Level { panel: panel.into(), ink, moving: moving.clone(), ..Level::default() };
            // Where the top left corner of each quad is `after` so long, to a tenth of a pixel.
            let corners = |after| {
                let ink = level.parts(true, since + after, Quat::IDENTITY).concat();
                [0, 1, 2, 3, 4].map(|n| {
                    let [x, y, _] = on(panel, ink[6 * n + 5].at);
                    [x, y].map(|at| (10.0 * at).round() / 10.0)
                })
            };
            let start = [0.0, 100.0, 200.0, 300.0, 340.0].map(|x| [x, 50.0]);
            assert_eq!(corners(Duration::ZERO), start, "{panel}");
            let quarter = [[0.0, 50.0], [120.0, 70.0], [215.0, 50.0], [300.0 + SWAY, 50.0], [400.0, 50.0]];
            assert_eq!((corners(TURN / 4)[1], corners(SWING / 4)), ([120.0, 50.0], quarter), "{panel}");
            // Half of the time, and an eighth of the way to go.
            assert_eq!(corners(GOES / 2)[4], [392.5, 50.0], "{panel}");
            let rose = Went { from: -5.0, since };
            // What goes over is at rest once it is there; what turns or swings never is.
            for (moving, rose, moves) in [
                (&moving[..], Went::default(), [true, true]),
                (&moving[3..], Went::default(), [true, false]),
                (&[], rose, [true, false]),
                (&[], Went::default(), [false, false]),
            ] {
                let level = Level { moving: moving.to_vec(), rose, ..Level::default() };
                let at = |time| Scene { world: vec![std::slice::from_ref(&level)], time, ..looking(Quat::IDENTITY) };
                assert_eq!([GOES / 2, GOES].map(|after| at(since + after).moves()), moves, "{moving:?} {rose:?}");
            }
        }
        // It goes fastest in the middle.
        let fastest = SWAY * PIXEL / RADIUS * TAU / SWING.as_secs_f32();
        assert!(fastest.to_degrees() < 5.0, "{}", fastest.to_degrees());
    }

    /// How an eye before the middle of `panel` sees `near`, a quad's vertices, next to `flat`:
    /// how far its middle is off, in the glasses' pixels, how large it is, and how many of the
    /// panel's pixels more are between where the two eyes see it.
    fn beside(panel: usize, flat: &[Vertex], near: &[Vertex]) -> ([f32; 2], f32, f32) {
        let ahead = Quat::from_rotation_vector([0.0, panel as f32 * TAU / PANELS as f32, 0.0]);
        let seen = |eye: &Eye, quad: &[Vertex]| -> ([f32; 2], f32) {
            let at = |n: usize| [0, 1].map(|i| shown(&eye.world, quad[n].at).0[i] * MONO[i] as f32 / 2.0);
            let [left, right, opposite] = [0, 1, 2].map(at);
            ([0, 1].map(|i| (left[i] + opposite[i]) / 2.0), right[0] - left[0])
        };
        let [(was, wide), (is, width)] = [flat, near].map(|quad| seen(&one(ahead), quad));
        let apart = |quad| {
            let [left, right] = &looking(ahead).eyes(STEREO)[..] else { panic!("not two eyes") };
            seen(left, quad).0[0] - seen(right, quad).0[0]
        };
        let pixel = wide * PIXEL / minus(flat[1].at, flat[0].at).iter().map(|a| a * a).sum::<f32>().sqrt();
        ([is[0] - was[0], is[1] - was[1]], width / wide, (apart(near) - apart(flat)) / pixel)
    }

    /// A small quad in the middle of a panel, and near two corners of others.
    fn quads() -> [(usize, Quad); 3] {
        [(0, [646.0, 430.0]), (2, [30.0, 40.0]), (5, [1200.0, 800.0])]
            .map(|(panel, [x, y])| (panel, Quad::new([[x, y], [x + 60.0, y + 20.0]], SOLID, [255; 4])))
    }

    /// What is in front of a panel covers what it does in its layout, for a head that faces the
    /// panel: as many pixels more are between where the two eyes see it as it is high. It rises to
    /// there straight to the eye from the panel, as large as it is, and so ever larger. For a
    /// head that looks at it from elsewhere it is still there but for a few pixels.
    #[test]
    fn what_is_nearer_covers_what_it_did() {
        let since = Duration::from_secs(9);
        for ((panel, quad), height) in quads().into_iter().flat_map(|quad| [(quad, 5.0), (quad, 10.0)]) {
            let mut drawn = panels::Level::default();
            (drawn.height, drawn.rect, drawn.solid) = (height, quad.rect, vec![quad]);
            let level = Level { rose: Went { from: -height, since }, ..Level::new(panel.into(), VIEWPORT, &drawn) };
            for (after, out) in [(Duration::ZERO, 0.0), (GOES / 2, height * 7.0 / 8.0), (GOES, height)] {
                let near = level.parts(false, since + after, Quat::IDENTITY).concat();
                let ([x, y], large, nearer) = beside(panel, &placed(panel, &[quad]), &near);
                assert!(x.hypot(y) < 0.05, "{panel} {out}: {x} {y}");
                assert!((large - (1.0 + out / EYES) / (1.0 + height / EYES)).abs() < 1e-3, "{panel} {out}: {large}");
                assert!((nearer - out).abs() < 0.02, "{panel}: {nearer} for {out}");
            }
            let turned = facing(on_panel(panel, level.middle));
            let middle = std::array::from_fn(|i| (level.solid[0].at[i] + level.solid[2].at[i]) / 2.0);
            let [x, y, _] = shown(&one(turned).world, middle).0;
            let [x, y] = [x * MONO[0] as f32 / 2.0, y * MONO[1] as f32 / 2.0];
            assert!(x.hypot(y) < 3.5, "{panel}: {x} {y}");
        }
    }

    /// What stands out of its level covers what it does there too, but a thing with the focus is
    /// larger, as it comes nearer; a row with it is not. On its way only it is copied, with what
    /// moves in it, and its shade is as strong as it stands out.
    #[test]
    fn what_stands_out_covers_what_it_did() {
        let since = Duration::from_secs(9);
        for ((panel, quad), rest) in quads().into_iter().flat_map(|quad| [(quad, 3.0), (quad, 0.0)]) {
            let beside_it = |x: f32| Quad { rect: quad.rect.map(|[left, top]| [left + x, top]), ..quad };
            let [[left, top], [right, bottom]] = quad.rect;
            let middle = (rest > 0.0).then_some([(left + right) / 2.0, (top + bottom) / 2.0]);
            let (solid, ink) = (0..0, 1..4);
            let (rect, out) = (quad.rect, rest + 2.0);
            let raised = Raised { solid, ink, rect, height: out, shade: 1, middle, target: None, out, rest, most: out };
            let mut drawn = panels::Level::default();
            (drawn.height, drawn.raised) = (5.0, vec![raised.clone()]);
            drawn.ink = [-60.0, 0.0, 0.0, 30.0, 60.0].map(beside_it).to_vec();
            let goes = Motion::Goes(7);
            drawn.moving = vec![Moving { solid: 0..0, ink: 3..4, motion: goes, left: 30.0, right: 30.0 }];
            let mut level = Level::new(panel.into(), VIEWPORT, &drawn);
            assert_eq!(level.surfaces[1..], [(rect, 5.0 + out)]);
            level.moving[0].1 = Went { from: -30.0, since };
            level.rising = vec![(raised, Went { from: -2.0, since })];
            for (after, out, copied) in [(Duration::ZERO, rest, 3), (GOES, rest + 2.0, 0)] {
                let shade = (255.0 * out / (rest + 2.0)).round() as u8;
                let parts = level.parts(true, since + after, Quat::IDENTITY);
                let owned = parts.iter().filter(|part| matches!(part, Cow::Owned(_))).map(|part| part.len());
                assert_eq!(owned.sum::<usize>(), 6 * copied);
                let ink = parts.concat();
                for (n, x, out, alpha) in
                    [(0, -60.0, 0.0, 255), (1, 0.0, out, shade), (2, 0.0, out, 255), (4, 60.0, 0.0, 255)]
                {
                    let near = &ink[6 * n..][..6];
                    let ([x, y], large, nearer) = beside(panel, &placed(panel, &[beside_it(x)]), near);
                    let lifted = if out == 0.0 || rest == 0.0 {
                        1.0
                    } else {
                        (1.0 + (5.0 + out) / EYES) / (1.0 + (5.0 + rest) / EYES)
                    };
                    assert!(x.hypot(y) < 0.05 && (large - lifted).abs() < 1e-3, "{panel} {n}: {x} {y} {large}");
                    assert!((nearer - 5.0 - out).abs() < 0.02 && near[0].color[3] == alpha, "{panel} {n}: {nearer}");
                }
                let scene =
                    Scene { world: vec![std::slice::from_ref(&level)], time: since + after, ..looking(Quat::IDENTITY) };
                assert_eq!(scene.moves(), copied > 0);
            }
        }
    }

    /// A pill fades to nothing and comes back, what is around it first to go and last to come, and else nothing
    /// changes; once it is there or gone, nothing moves. Turned back halfway it goes on from there.
    #[test]
    fn a_pill_fades() {
        let (_, quad) = quads()[0];
        let mut drawn = panels::Level::default();
        drawn.ink = vec![quad; 5];
        drawn.pills = vec![panels::Pill { scroll: 7, ink: 1..4, around: 1, rect: quad.rect }];
        let (drawn, mut places) = ([drawn], Vec::new());
        let mut watched = |shows, now| {
            let mut levels = drawn.each_ref().map(|level| Level::new(0.into(), VIEWPORT, level));
            levels[0].pills[0].1 = shows;
            places = go(&mut levels, &drawn, &places, now);
            levels
        };
        let whole = placed(0, &drawn[0].ink);
        // How much there is of what is around it and of the rest, and whether it goes on.
        let seen = |levels: &[Level; 1], time| {
            let ink = levels[0].parts(true, time, Quat::IDENTITY).concat();
            assert_eq!([&ink[..6], &ink[24..]], [&whole[..6], &whole[24..]]);
            let all = |quads: &[Vertex]| {
                assert!(quads.iter().all(|vertex| vertex.color[3] == quads[0].color[3]));
                let place = if quads[0].color[3] == 0 { [0.0; 3] } else { whole[6].at };
                assert_eq!(quads[0].at, place);
                quads[0].color[3]
            };
            let scene = Scene { world: vec![levels], time, ..looking(Quat::IDENTITY) };
            ([all(&ink[6..12]), all(&ink[12..24])], scene.moves())
        };
        let at = |tenths| FADES * tenths / 10;
        assert_eq!(seen(&watched(true, at(0)), at(0)), ([255, 255], false), "it is there at first");
        let goes = watched(false, at(10));
        let going = [10, 12, 15, 20].map(|tenths| seen(&goes, at(tenths)));
        assert_eq!(going, [([255, 255], true), ([102, 255], true), ([0, 191], true), ([0, 0], false)]);
        let comes = watched(true, at(15));
        assert_eq!([15, 20, 25].map(|tenths| seen(&comes, at(tenths)).0), [[0, 191], [63, 255], [255, 255]]);
    }

    /// What is pressed goes below its level, with no shade, and its face is lighter, and stays so;
    /// let go, it springs up past where it rests, and back.
    #[test]
    fn what_is_pressed_goes_down_and_springs_up() {
        let (rect, rest, most) = ([[600.0, 300.0], [700.0, 340.0]], 3.0, 5.0);
        let quad = Quad::new(rect, SOLID, [100, 100, 100, 200]);
        let mut drawn = panels::Level::default();
        drawn.ink = vec![quad; 2];
        let mut seen = |out, from, after| {
            let (middle, target) = (Some([650.0, 320.0]), None);
            let raised =
                Raised { solid: 0..0, ink: 0..2, rect, height: out, shade: 1, middle, target, out, rest, most };
            drawn.raised = vec![raised.clone()];
            let mut level = Level::new(0.into(), VIEWPORT, &drawn);
            level.rising = vec![(raised, Went { from, since: Duration::ZERO })];
            let ink = level.parts(true, after, Quat::IDENTITY).concat();
            (beside(0, &placed(0, &[quad]), &ink[6..]).2, ink[0].color, ink[6].color)
        };
        let (was, shade, face) = seen(-DIP, most + DIP, Duration::ZERO);
        assert!((was - most).abs() < 0.02 && [shade, face] == [quad.color; 2], "{was} {shade:?} {face:?}");
        for after in [GOES, 9 * GOES] {
            let (down, shade, face) = seen(-DIP, most + DIP, after);
            assert!((down + DIP).abs() < 0.02 && shade[3] == 0 && face == [154, 154, 154, 200], "{down} {face:?}");
        }
        let up = [GOES / 2, GOES].map(|after| seen(most, -DIP - most, after));
        assert!(up[0].0 > most + 0.1 && (up[1].0 - most).abs() < 0.02, "{} {}", up[0].0, up[1].0);
        assert!(up.iter().all(|&(_, shade, face)| [shade, face] == [quad.color; 2]));
    }

    /// A quad that slants has its corners where its slant says, its top left at its
    /// rectangle's.
    #[test]
    fn a_quad_slants() {
        let quad = Quad { slant: [2.0, -8.0], ..Quad::new([[10.0, 20.0], [30.0, 25.0]], SOLID, [0; 4]) };
        let vertices = placed(3, &[quad]);
        let corners = [5, 2, 1, 0].map(|corner| on(3, vertices[corner].at));
        for ([x, y, _], [at_x, at_y]) in corners.iter().zip([[10.0, 20.0], [30.0, 12.0], [32.0, 17.0], [12.0, 25.0]]) {
            assert!((x - at_x).abs() < 0.01 && (y - at_y).abs() < 0.01, "{corners:?}");
        }
    }

    /// Where on `panel` a point is, in its pixels from its top left, and how far in
    /// front of it, in metres.
    pub(crate) fn on(panel: usize, at: [f32; 3]) -> [f32; 3] {
        let (top_left, [x, _, z]) = (top_left(panel.into(), VIEWPORT), across(panel.into()));
        let off: [f32; 3] = std::array::from_fn(|i| at[i] - top_left[i]);
        [(off[0] * x + off[2] * z) / PIXEL, -off[1] / PIXEL, off[0] * -z + off[2] * x]
    }

    /// Of a ring with one view, a frame draws that view alone, its quads where they are in
    /// its panel's pixels, above it too, as chrome is; and of an empty one, the reticle.
    #[test]
    fn an_empty_place_shows_nothing() {
        let reticle = |scene: &Scene| scene.runs().iter().all(|run| run.on_head);
        let mut shown: [Option<Shown>; PANELS] = Default::default();
        assert!(reticle(&Scene::new(Duration::ZERO, Quat::IDENTITY, FOV, None, &shown)));
        let quad = |rect| Quad::new(rect, SOLID, [1, 2, 3, 4]);
        let quads = [quad([[10.0, -40.0], [30.0, -20.0]]), quad([[100.0, 200.0], [300.0, 400.0]])];
        let level = Level { panel: 2.into(), solid: placed(2, &quads), ..Level::default() };
        shown[2] = Some(Shown { levels: [level].into(), ..Shown::default() });
        let scene = Scene::new(Duration::ZERO, Quat::IDENTITY, FOV, None, &shown);
        let [[Level { solid, .. }]] = scene.world[..] else { panic!("{:?}", scene.world) };
        assert_eq!(solid.len(), 6 * quads.len());
        for (vertices, Quad { rect: [top_left, bottom_right], .. }) in solid.chunks(6).zip(&quads) {
            let [[x, y, depth], [right, bottom, _]] = [on(2, vertices[5].at), on(2, vertices[1].at)];
            assert!((x - top_left[0]).abs() < 0.01 && (y - top_left[1]).abs() < 0.01, "{vertices:?}");
            assert!((right - bottom_right[0]).abs() < 0.01 && (bottom - bottom_right[1]).abs() < 0.01, "{vertices:?}");
            assert!(depth.abs() < 1e-5 && vertices.iter().all(|v| v.color == [1, 2, 3, 4]), "{vertices:?}");
        }
    }

    /// An app's view has the whole panel, about 24 pixels to the em of body text.
    #[test]
    fn the_viewport_is_the_panel_in_body_text() {
        let Viewport { columns, rows, pixel_width, pixel_height } = VIEWPORT;
        assert_eq!([columns, rows, pixel_width, pixel_height], [83, 28, 1292, 861]);
        let em = pixel_height as f32 / rows as f32 / LINE_HEIGHT;
        assert!((BODY..BODY * 1.05).contains(&em), "{em}");
    }
}
