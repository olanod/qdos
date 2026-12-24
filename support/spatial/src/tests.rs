use std::f64::consts::{PI, TAU};

use s4_protocol::{Capabilities, Document, Limits, Route};
use s4_rui::{App, Cx, Id, Runtime, View, ViewContext, spatial::Cuboid as Built, view};

use super::*;

/// xorshift64, from a fixed seed.
fn randoms() -> impl FnMut() -> u64 {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    }
}

/// From 0 to 1.
fn unit(random: &mut impl FnMut() -> u64) -> f64 {
    (random() >> 11) as f64 / (1u64 << 53) as f64
}

fn between(random: &mut impl FnMut() -> u64, from: f64, to: f64) -> f64 {
    from + (to - from) * unit(random)
}

/// A unit quaternion, about evenly spread.
fn rotation(random: &mut impl FnMut() -> u64) -> [f64; 4] {
    let q: [f64; 4] = std::array::from_fn(|_| between(random, -1.0, 1.0));
    let norm = q.iter().map(|t| t * t).sum::<f64>().sqrt().max(1e-9);
    q.map(|t| t / norm)
}

/// The panels of the shell's ring, 2.5 m away, 1292 by 861 pixels of about 0.93 mm.
const RADIUS: f64 = 2.5;
const PIXELS: [f32; 2] = [1292.0, 861.0];
const PIXEL: f64 = RADIUS * PI / 180.0 / 47.0;
/// Where the ring's eyes may be: 11.45 cm about a pivot 7.5 cm below the origin,
/// as the shell's neck turns them.
const TURNING: Ball = Ball { centre: [0.0, -0.075, 0.0], radius: 0.1145 };
/// An eye that does not move, at the origin.
const STILL: Ball = Ball { centre: [0.0; 3], radius: 0.0 };

/// The panel `n` turns of an eighth to the left, seen from `TURNING`.
fn ring(n: usize) -> Panel {
    let (sin, cos) = (n as f64 * TAU / 8.0).sin_cos();
    let [half_width, half_height] = PIXELS.map(|side| f64::from(side) * PIXEL / 2.0);
    let top_left = [-sin * RADIUS - cos * half_width, half_height, -cos * RADIUS + sin * half_width];
    Panel {
        top_left: top_left.map(|t| t as f32),
        across: [cos as f32, 0.0, -sin as f32],
        down: [0.0, -1.0, 0.0],
        pixel: PIXEL as f32,
        eye: TURNING,
    }
}

/// A panel facing the origin, turned any way, `distance` away, off its middle by
/// as much again either way, its pixels from 1/5000 to 1/500 of its distance; seen
/// from a ball within a quarter of the distance of the origin, or a still eye.
fn panel(random: &mut impl FnMut() -> u64) -> Panel {
    let [across, up, toward] = turned(rotation(random).map(|t| t as f32)).map(|axis| axis.map(f64::from));
    let distance = between(random, 0.3, 6.0);
    let pixel = distance * between(random, 2.01e-4, 2e-3);
    let off = [between(random, -1.0, 1.0), between(random, -1.0, 1.0)].map(|t| t * distance);
    let top_left: [f64; 3] = std::array::from_fn(|i| {
        -distance * toward[i]
            + (off[0] - f64::from(PIXELS[0]) * pixel / 2.0) * across[i]
            + (off[1] + f64::from(PIXELS[1]) * pixel / 2.0) * up[i]
    });
    let [x, y, z, _] = rotation(random);
    let (far, radius) = (between(random, 0.0, 0.124), between(random, 0.0, 0.124));
    let centre = [x, y, z].map(|t| (t * far * distance) as f32);
    let eye = if random().is_multiple_of(4) { STILL } else { Ball { centre, radius: (radius * distance) as f32 } };
    Panel {
        top_left: top_left.map(|t| t as f32),
        across: across.map(|t| t as f32),
        down: up.map(|t| -t as f32),
        pixel: pixel as f32,
        eye,
    }
}

fn dot64(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `panel`'s top left, its units across, up and toward the origin, and its
/// distance from the origin; in f64.
fn frame64(panel: &Panel) -> ([f64; 3], [[f64; 3]; 3], f64) {
    let wide = |v: [f32; 3]| v.map(f64::from);
    let (top_left, across, up) = (wide(panel.top_left), wide(panel.across), wide(panel.down).map(|t| -t));
    let toward = cross64(across, up);
    (top_left, [across, up, toward], -dot64(toward, top_left))
}

/// Where an eye at `eye` sees `point` on `panel`, in its pixels, how far in front
/// of the panel it is, in metres, and its distance from the origin in parts of
/// the panel's, both along the panel's normal; in f64.
fn seen(panel: &Panel, eye: [f64; 3], point: [f64; 3]) -> ([f64; 2], f64, f64) {
    let (top_left, [across, up, toward], distance) = frame64(panel);
    let [depth, eye_depth] = [point, eye].map(|at| -dot64(toward, at));
    let k = (distance - eye_depth) / (depth - eye_depth);
    let on: [f64; 3] = std::array::from_fn(|i| eye[i] + (point[i] - eye[i]) * k - top_left[i]);
    let pixel = f64::from(panel.pixel);
    ([dot64(on, across) / pixel, -dot64(on, up) / pixel], distance - depth, depth / distance)
}

/// The corners of the box around `panel`'s ball, along the panel's axes: from
/// them, as the fit has it, a point is seen inside a rect only if it is from
/// anywhere in the box, and so in the ball.
fn eyes(panel: &Panel) -> [[f64; 3]; 8] {
    let (_, axes, _) = frame64(panel);
    let (centre, radius) = (panel.eye.centre.map(f64::from), f64::from(panel.eye.radius));
    std::array::from_fn(|n| {
        let signs: [f64; 3] = std::array::from_fn(|axis| if n >> axis & 1 == 1 { radius } else { -radius });
        std::array::from_fn(|i| centre[i] + (0..3).map(|axis| signs[axis] * axes[axis][i]).sum::<f64>())
    })
}

/// The corners of the unit cube as `model` takes them, in f64.
fn corners(model: &Matrix) -> impl Iterator<Item = [f64; 3]> + '_ {
    (0..8).map(move |n| {
        let at = [n & 1, n >> 1 & 1, n >> 2 & 1].map(|bit| if bit == 1 { 0.5 } else { -0.5 });
        std::array::from_fn(|row| {
            let column = |i: usize| f64::from(model[i][row]);
            column(3) + at[0] * column(0) + at[1] * column(1) + at[2] * column(2)
        })
    })
}

/// Asserts that `model` keeps the unit cube's handedness, and that each of its
/// corners is at least `MARGIN` in front of `panel`, no nearer than `NEAREST` of
/// its distance, and seen inside `rect` from each of `eyes`: so from anywhere in
/// the panel's ball.
fn assert_inside(model: &Matrix, panel: &Panel, rect: Rect) {
    let [c0, c1, c2] = [0, 1, 2].map(|i| [0, 1, 2].map(|row| f64::from(model[i][row])));
    assert!(dot64(c0, cross64(c1, c2)) > 0.0, "{model:?} is mirrored");
    let [[left, top], [right, bottom]] = rect.map(|corner| corner.map(f64::from));
    for corner in corners(model) {
        for eye in eyes(panel) {
            let ([x, y], before, part) = seen(panel, eye, corner);
            let inside = (left..=right).contains(&x) && (top..=bottom).contains(&y);
            assert!(inside, "{corner:?} from {eye:?} at {x}, {y} out of {rect:?}");
            assert!(before >= f64::from(MARGIN) && part >= f64::from(NEAREST) - 1e-6, "{corner:?}: {before} m, {part}");
        }
    }
}

/// A random length in S4's bounds, about `around` and up to 1000 times less.
fn length(random: &mut impl FnMut() -> u64, around: f32) -> f32 {
    let length = f64::from(around) * 10f64.powf(between(random, -3.0, 0.2));
    (length as f32).clamp(MIN_LENGTH, MAX_COORDINATE)
}

/// For any panel in range, rect, extent and pose in S4's bounds, each box placed
/// is seen inside its rect from anywhere in its eye's ball, and in front of its
/// panel: the extent whole, boxes against its faces, and boxes posed at random, of
/// which many are placed.
#[test]
fn every_box_placed_is_seen_inside_its_rect_in_front_of_its_panel() {
    let mut random = randoms();
    let (mut fitted, mut placed, mut boxes) = (0, 0, 0);
    for case in 0..4000 {
        let panel = if case % 4 == 0 { ring(case / 4 % 8) } else { panel(&mut random) };
        let [left, top] = [between(&mut random, -200.0, 1200.0), between(&mut random, -200.0, 800.0)];
        let size = [between(&mut random, 1.0, 1300.0), between(&mut random, 1.0, 900.0)];
        let rect = [[left, top], [left + size[0], top + size[1]]].map(|corner| corner.map(|t| t as f32));
        // Extents of any shape, or nearer a cube.
        let spread = if case % 2 == 0 { (-4.0, 6.0) } else { (-1.0, 1.0) };
        let extent: [f32; 3] = std::array::from_fn(|_| 10f64.powf(between(&mut random, spread.0, spread.1)) as f32);
        let Some(fit) = Fit::new(&panel, rect, extent) else { continue };
        fitted += 1;
        assert_inside(&fit.place(extent, &Transform::IDENTITY).unwrap().0, &panel, rect);
        for face in 0..6 {
            let mut translation = [0.0; 3];
            translation[face / 2] = extent[face / 2] / 4.0 * if face % 2 == 0 { 1.0 } else { -1.0 };
            let pose = Transform { translation, ..Transform::IDENTITY };
            assert_inside(&fit.place(extent.map(|side| side / 2.0), &pose).unwrap().0, &panel, rect);
        }
        for _ in 0..16 {
            let size = extent.map(|side| length(&mut random, side));
            let near_unit = 1.0 + between(&mut random, -0.009, 0.009);
            let pose = Transform {
                translation: extent.map(|side| (f64::from(side) * between(&mut random, -0.5, 0.5)) as f32),
                rotation: rotation(&mut random).map(|t| (t * near_unit) as f32),
                scale: std::array::from_fn(|_| 10f64.powf(between(&mut random, -1.0, 0.3)) as f32),
            };
            assert!(pose.is_valid(), "{pose:?}");
            boxes += 1;
            if let Some((model, _)) = fit.place(size, &pose) {
                placed += 1;
                assert_inside(&model, &panel, rect);
            }
        }
    }
    assert!(fitted > 3800 && placed > boxes / 5, "{fitted} fitted, {placed} of {boxes} placed");
}

/// A cube's volume in the middle of a ring's panel, seen by an eye that does not
/// move, fills its rect's height, the side it is short of, its back just before
/// the panel. Seen from a turning eye's ball, it is a little smaller, and fills
/// the height as seen from a corner of the box around the ball.
#[test]
fn a_volume_fills_its_rect_on_its_short_side() {
    let rect = [[346.0, 230.0], [946.0, 630.0]];
    // The highest and lowest its corners are seen, in pixels, from `eye`.
    let extremes = |panel: &Panel, model: &Matrix, eye: [f64; 3]| {
        let ys = corners(model).map(|corner| seen(panel, eye, corner).0[1]);
        ys.fold((f64::MIN, f64::MAX), |(high, low), y| (high.max(y), low.min(y)))
    };
    let fitted =
        |panel: &Panel| Fit::new(panel, rect, [2.0; 3]).unwrap().place([2.0; 3], &Transform::IDENTITY).unwrap();
    let still = Panel { eye: STILL, ..ring(0) };
    let (model, covers) = fitted(&still);
    assert_inside(&model, &still, rect);
    assert_eq!(covers, 1.0);
    let (high, low) = extremes(&still, &model, [0.0; 3]);
    assert!((low - 230.0 - 1.0 / 16.0).abs() < 0.01 && (630.0 - 1.0 / 16.0 - high).abs() < 0.01, "{low} {high}");
    let back = corners(&model).map(|corner| seen(&still, [0.0; 3], corner).1).fold(f64::MAX, f64::min);
    assert!((back - f64::from(MARGIN) - PIXEL / 16.0).abs() < 1e-5, "{back}");
    // From a turning eye: from some corner of the box around its ball, the cube
    // reaches the rect's top or bottom.
    let panel = ring(0);
    let (turning, _) = fitted(&panel);
    assert_inside(&turning, &panel, rect);
    let side = |model: &Matrix| dot64([0, 1, 2].map(|i| f64::from(model[0][i])), [1.0, 0.0, 0.0]);
    let shrunk = side(&turning) / side(&model);
    assert!((0.9..0.95).contains(&shrunk), "{shrunk}");
    let reach = eyes(&panel).map(|eye| {
        let (high, low) = extremes(&panel, &turning, eye);
        (low - 230.0 - 1.0 / 16.0).min(630.0 - 1.0 / 16.0 - high)
    });
    let nearest = reach.into_iter().fold(f64::MAX, f64::min);
    assert!(nearest.abs() < 0.01, "{nearest}");
    // A rect narrower than the eye's moves show it fits nothing.
    let narrow = [[600.0, 230.0], [600.5, 630.0]];
    assert!(Fit::new(&still, narrow, [1.0; 3]).is_some() && Fit::new(&panel, narrow, [1.0; 3]).is_none());
}

/// What is in a volume keeps its shape in a rect of any other: it is smaller, not squeezed.
#[test]
fn a_volume_is_not_squeezed_in_a_narrow_rect() {
    let sides = [600.0, 100.0].map(|width| {
        let rect = [[400.0, 230.0], [400.0 + width, 630.0]];
        let (model, _) = Fit::new(&ring(0), rect, [2.0; 3]).unwrap().place([2.0; 3], &Transform::IDENTITY).unwrap();
        let [x, y, z] = [0, 1, 2].map(|i| dot([0, 1, 2].map(|n| model[i][n]), [0, 1, 2].map(|n| model[i][n])).sqrt());
        assert!((x / y - 1.0).abs() < 1e-3 && (x / z - 1.0).abs() < 1e-3, "{x} {y} {z}");
        x
    });
    assert!(sides[1] < sides[0] / 3.0, "{sides:?}");
}

/// A volume's x goes right along its panel, its y up and its z toward the eye, and
/// a quarter turn about z takes its x to its y.
#[test]
fn a_volume_s_x_is_right_its_y_up_and_its_z_toward_the_eye() {
    let (panel, rect, extent) = (ring(0), [[346.0, 230.0], [946.0, 630.0]], [2.0; 3]);
    let fit = Fit::new(&panel, rect, extent).unwrap();
    let placed = |pose: Transform| fit.place([0.5; 3], &pose).unwrap().0;
    let middle = placed(Transform::IDENTITY)[3];
    for (axis, translation) in [[0.5, 0.0, 0.0], [0.0, 0.5, 0.0], [0.0, 0.0, 0.5]].into_iter().enumerate() {
        let at = placed(Transform { translation, ..Transform::IDENTITY })[3];
        for (i, (at, middle)) in at.iter().zip(middle).enumerate().take(3) {
            let moved = at - middle;
            assert!(if i == axis { moved > 1e-3 } else { moved.abs() < 1e-6 }, "{axis} {i}: {moved}");
        }
    }
    let quarter = placed(Transform { rotation: [0.0, 0.0, 0.5f32.sqrt(), 0.5f32.sqrt()], ..Transform::IDENTITY });
    let [[ax, ay, ..], [bx, by, ..], ..] = quarter;
    assert!(ay > 1e-3 && ax.abs() < 1e-6 && bx < -1e-3 && by.abs() < 1e-6, "{quarter:?}");
}

/// A box that leaves its volume's extent, as posed, or whose pose is out of
/// bounds, is not placed; one too small to show is placed, and does not show.
#[test]
fn a_box_out_of_its_extent_is_not_placed_and_one_too_small_does_not_show() {
    let (panel, rect, extent) = (ring(0), [[100.0, 100.0], [500.0, 400.0]], [4.0, 3.0, 2.0]);
    let fit = Fit::new(&panel, rect, extent).unwrap();
    let at = |translation, scale| Transform { translation, scale, ..Transform::IDENTITY };
    assert!(fit.place([1.0; 3], &at([1.5, 1.0, 0.5], [1.0; 3])).is_some());
    assert!(fit.place([1.0; 3], &at([1.6, 1.0, 0.5], [1.0; 3])).is_none());
    assert!(fit.place([1.0; 3], &at([0.0; 3], [1.0, 1.0, 2.01])).is_none());
    assert!(fit.place([1.0; 3], &at([f32::NAN, 0.0, 0.0], [1.0; 3])).is_none());
    // Turned a quarter about z, its 4 across stand 4 high, out of 3.
    let quarter = Transform { rotation: [0.0, 0.0, 0.5f32.sqrt(), 0.5f32.sqrt()], ..Transform::IDENTITY };
    assert!(fit.place([4.0, 1.0, 1.0], &quarter).is_none());
    assert!(fit.place([2.9, 1.0, 1.0], &quarter).is_some());
    let (tiny, _) = fit.place([MIN_LENGTH; 3], &at([0.0; 3], [spatial::MIN_SCALE; 3])).unwrap();
    assert!(!shows(&tiny) && shows(&fit.place([0.01; 3], &Transform::IDENTITY).unwrap().0));
}

/// A float from `random`: any bits, or one of the edges of f32.
fn float(random: &mut impl FnMut() -> u64) -> f32 {
    let edges =
        [0.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN, f32::MIN_POSITIVE, 1e-30, 1e30];
    match random() % 4 {
        0 => f32::from_bits(random() as u32),
        1 => edges[random() as usize % edges.len()],
        _ => between(random, -2000.0, 2000.0) as f32,
    }
}

/// No panel, rect, extent, size or pose, however wrong, panics or makes a matrix
/// that is not finite; and a panel out of range has no fit.
#[test]
fn no_input_panics_or_makes_a_matrix_not_finite() {
    let mut random = randoms();
    let floats = |random: &mut _, n: usize| -> Vec<f32> { (0..n).map(|_| float(random)).collect() };
    for case in 0..50_000 {
        let mut panel = ring(case % 8);
        let wild = floats(&mut random, 14);
        let pick = random();
        if pick & 16 == 16 {
            panel.eye.centre = [wild[10], wild[11], wild[12]];
        }
        if pick & 32 == 32 {
            panel.eye.radius = wild[13];
        }
        if pick & 1 == 1 {
            panel.top_left = [wild[0], wild[1], wild[2]];
        }
        if pick & 2 == 2 {
            panel.across = [wild[3], wild[4], wild[5]];
        }
        if pick & 4 == 4 {
            panel.down = [wild[6], wild[7], wild[8]];
        }
        if pick & 8 == 8 {
            panel.pixel = wild[9];
        }
        let values = floats(&mut random, 20);
        let rect = [[values[0], values[1]], [values[2], values[3]]];
        let extent = [values[4], values[5], values[6]];
        let size = [values[7], values[8], values[9]];
        let pose = Transform::from_array(std::array::from_fn(|i| values[10 + i]));
        if let Some(fit) = Fit::new(&panel, rect, extent) {
            assert!(fit.axes.iter().chain([&fit.origin]).flatten().all(|t| t.is_finite()), "{fit:?}");
            for pose in [pose, Transform::IDENTITY] {
                if let Some((model, covers)) = fit.place(size, &pose) {
                    assert!(model.as_flattened().iter().all(|t| t.is_finite()) && covers.is_finite(), "{model:?}");
                }
            }
        }
    }
    // A panel behind the origin, through it, or too near; of pixels too small;
    // with axes not units at right angles; seen from a ball reaching past a
    // quarter of its distance, of a radius below 0 or not a number; a rect far off
    // the origin's axis, or empty; an extent empty or too large.
    let square = [[0.0; 2], [100.0; 2]];
    let mut panels = [Panel { eye: STILL, ..ring(0) }; 9];
    panels[0].top_left[2] = 2.5;
    panels[1].top_left[2] = 0.0;
    panels[2].top_left[2] = -0.009;
    panels[3].pixel = 2.5 / 5001.0;
    panels[4].down = [1e-5, -1.0, 0.0];
    panels[5].eye = Ball { centre: [0.0, 0.0, -0.3], radius: 0.33 };
    panels[6].eye = Ball { centre: [0.0, 0.0, 0.7], radius: 0.0 };
    panels[7].eye.radius = -0.01;
    panels[8].eye.radius = f32::NAN;
    assert!(
        Fit::new(&Panel { eye: Ball { centre: [0.0, 0.0, -0.3], radius: 0.3 }, ..ring(0) }, square, [1.0; 3]).is_some()
    );
    for panel in panels {
        assert!(Fit::new(&panel, square, [1.0; 3]).is_none(), "{panel:?}");
    }
    let far = 5.0 * 2.5 / PIXEL as f32;
    for rect in
        [[[100.0; 2], [100.0; 2]], [[100.0; 2], [100.1; 2]], [[200.0; 2], [100.0; 2]], [[far; 2], [far + 10.0; 2]]]
    {
        assert!(Fit::new(&ring(0), rect, [1.0; 3]).is_none(), "{rect:?}");
    }
    for extent in [[0.0, 1.0, 1.0], [1.0, f32::NAN, 1.0], [1.0, 1.0, 2e6]] {
        assert!(Fit::new(&ring(0), square, extent).is_none(), "{extent:?}");
    }
}

/// An app that shows what `view` makes.
struct Shows<F>(F);

impl<F: Fn() -> View<()> + 'static> App for Shows<F> {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        (self.0)()
    }

    fn update(&mut self, (): (), _cx: &mut Cx<()>) {}
}

/// The document's root of the view `view` makes, in a session with the spatial
/// extension.
fn root(view: impl Fn() -> View<()> + 'static) -> WidgetInstance {
    let mut runtime = Runtime::new(Shows(view));
    let flows = vec![spatial::pose_flow()];
    runtime.set_capabilities(&Capabilities {
        extensions: spatial::widget_types().to_vec(),
        flows,
        ..Default::default()
    });
    runtime.document()
}

/// The shell's documents, as S4 commits them, each at the next revision, and a
/// view's volumes of them, taken at each.
struct Session {
    store: DocumentStore,
    revision: u64,
    volumes: Volumes,
}

impl Session {
    fn new() -> Self {
        let store = DocumentStore::with_extensions(Limits::default(), spatial::widget_types().to_vec());
        Session { store, revision: 0, volumes: Volumes::default() }
    }

    /// Commits `root` as the document `document`.
    fn show(&mut self, document: u64, root: WidgetInstance) {
        self.revision += 1;
        let (revision, root) = (self.revision, Box::new(root));
        self.store
            .adopt(Document { document, route: Route::root(), revision, input_ack: 0, root, focus: None })
            .unwrap();
        self.volumes.changed(&self.store);
    }

    /// Where each box drawn is, with volumes `0..shown` at `RECT`.
    fn drawn(&self, shown: u64) -> Vec<[f32; 3]> {
        let drawn = self.volumes.draw(&shown_at(shown), &ring(PANEL));
        drawn.boxes.iter().map(|Cuboid { model, .. }| [model[3][0], model[3][1], model[3][2]]).collect()
    }
}

fn volume_id(n: u64) -> Id {
    Id::root("scene").child("volume").key(n)
}

fn box_id(volume: u64, n: u64) -> Id {
    volume_id(volume).child("box").key(n)
}

/// A box of `volume`, `n` of its boxes, of side `side`, at rest at `z`.
fn cube(volume: u64, n: u64, size: [f32; 3], z: f32) -> Built<()> {
    let rest = Transform { translation: [0.0, 0.0, z], ..Transform::IDENTITY };
    s4_rui::spatial::cuboid_at(box_id(volume, n), size, 0x3366ff).transform(rest)
}

/// Volumes `0..` of `counts[n]` boxes each, of extent 4 by 3 by 2, after a text.
fn of_counts(counts: &'static [u64]) -> WidgetInstance {
    root(move || {
        let volumes = counts.iter().zip(0..).map(|(&count, n)| {
            let boxes = (0..count).map(move |i| cube(n, i, [0.5; 3], 0.0));
            s4_rui::spatial::volume_at(volume_id(n), [4.0, 3.0, 2.0]).cuboids(boxes)
        });
        View::new(volumes.fold(view::column().text("volumes"), |column, volume| column.child(volume)))
    })
}

const PANEL: usize = 1;
const RECT: Rect = [[100.0, 100.0], [700.0, 500.0]];

/// Volumes `0..n` shown, each at `RECT`.
fn shown_at(n: u64) -> Vec<(NodeId, Rect)> {
    (0..n).map(|n| (volume_id(n).as_raw(), RECT)).collect()
}

/// Where a box is at `x` across in a volume of 4 by 3 by 2 at `RECT`.
fn at(x: f32) -> [f32; 3] {
    let fit = Fit::new(&ring(PANEL), RECT, [4.0, 3.0, 2.0]).unwrap();
    sum([fit.origin, fit.to_world([x, 0.0, 0.0])])
}

/// A document's volumes, in the order of the tree, have their extents and their
/// boxes, at rest, with their sizes, colours and generations.
#[test]
fn volumes_are_taken_from_a_committed_document() {
    let mut session = Session::new();
    session.volumes.changed(&session.store);
    assert!(session.volumes.volumes.is_empty());
    session.show(
        7,
        root(|| {
            let turned = Transform { rotation: [0.0, 0.6, 0.0, 0.8], ..Transform::IDENTITY };
            let first = s4_rui::spatial::volume_at(volume_id(0), [4.0, 3.0, 2.0])
                .cuboid(s4_rui::spatial::cuboid_at(box_id(0, 0), [1.0, 2.0, 0.5], 0x12_3456))
                .cuboid(s4_rui::spatial::cuboid_at(box_id(0, 1), [1.0; 3], 0xff_0000).transform(turned));
            let second = s4_rui::spatial::volume_at(volume_id(1), [1.0; 3]);
            View::new(view::column().text("before").row(|row| row.child(first)).child(second))
        }),
    );
    let volumes = &session.volumes;
    assert_eq!(volumes.document, 7);
    let [first, second] = &volumes.volumes[..] else { panic!("{volumes:?}") };
    assert_eq!((first.node, first.extent), (volume_id(0).as_raw(), [4.0, 3.0, 2.0]));
    assert_eq!((second.node, second.extent, second.boxes.len()), (volume_id(1).as_raw(), [1.0; 3], 0));
    let [a, b] = &first.boxes[..] else { panic!("{first:?}") };
    assert_eq!(
        (a.node, a.size, a.rgb, a.rest),
        (box_id(0, 0).as_raw(), [1.0, 2.0, 0.5], [0x12, 0x34, 0x56], Transform::IDENTITY)
    );
    assert_eq!((b.node, b.rgb, b.rest.rotation), (box_id(0, 1).as_raw(), [255, 0, 0], [0.0, 0.6, 0.0, 0.8]));
    assert_eq!(Some(a.generation), session.store.generation(a.node));
    // Without the extension, the app shows its fallback, and there is no volume.
    let mut plain = DocumentStore::new(Limits::default());
    let fallback = s4_rui::View::new(view::column().child(s4_rui::spatial::volume_at::<()>(volume_id(0), [1.0; 3])));
    let root = Box::new(fallback.into_protocol());
    plain.adopt(Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None }).unwrap();
    session.volumes.changed(&plain);
    assert!(session.volumes.volumes.is_empty());
}

/// A view draws its first 256 boxes, in the order of its volumes that show; past
/// those, or with boxes in a volume whose rect fits nothing, the drawing is cut; a
/// volume that does not show costs nothing; a box too small to show is skipped.
#[test]
fn a_view_draws_its_first_boxes_of_the_volumes_that_show() {
    let mut session = Session::new();
    session.show(1, of_counts(&[200, 100, 30]));
    let (volumes, panel) = (&session.volumes, ring(PANEL));
    let count = |shown: &[(NodeId, Rect)]| {
        let drawn = volumes.draw(shown, &panel);
        (drawn.boxes.len(), drawn.cut)
    };
    assert_eq!(count(&shown_at(3)), (VIEW_BOXES, true));
    assert_eq!(count(&shown_at(1)), (200, false));
    assert_eq!(count(&shown_at(3)[1..]), (130, false));
    assert_eq!(count(&[]), (0, false));
    assert_eq!(count(&[(volume_id(2).as_raw(), [[100.0; 2], [100.0; 2]])]), (0, true));
    // The most a document holds: 16 volumes of 256 boxes.
    session.show(1, of_counts(&[256; 16]));
    assert_eq!(session.volumes.volumes.iter().map(|volume| volume.boxes.len()).sum::<usize>(), 16 * 256);
    let drawn = session.volumes.draw(&shown_at(16), &panel);
    assert_eq!((drawn.boxes.len(), drawn.cut), (VIEW_BOXES, true));
    for Cuboid { model, rgb } in &drawn.boxes {
        assert_inside(model, &panel, RECT);
        assert_eq!(*rgb, [0x33, 0x66, 0xff]);
    }
    // A box scaled to nothing, beside one that shows.
    let hidden = Transform { scale: [spatial::MIN_SCALE; 3], ..Transform::IDENTITY };
    session.show(
        1,
        root(move || {
            let tiny = s4_rui::spatial::cuboid_at(box_id(0, 0), [MIN_LENGTH; 3], 0).transform(hidden);
            let volume = s4_rui::spatial::volume_at(volume_id(0), [4.0, 3.0, 2.0])
                .cuboid(tiny)
                .cuboid(cube(0, 1, [1.0; 3], 0.0));
            View::new(view::column().child(volume))
        }),
    );
    let drawn = session.volumes.draw(&shown_at(1), &panel);
    assert_eq!((drawn.boxes.len(), drawn.cut), (1, false));
}

/// The bounds of a view's boxes cover at most 6 rects: of 256 slabs that each cover
/// their volume's face, 6 are drawn, and the drawing is cut.
#[test]
fn a_view_s_boxes_fill_at_most_six_rects() {
    let mut session = Session::new();
    session.show(
        1,
        root(|| {
            let slabs = (0..256).map(|n| cube(0, n, [4.0, 3.0, 1.0 / 256.0], -1.0 + (n as f32 + 0.5) / 128.0));
            View::new(view::column().child(s4_rui::spatial::volume_at(volume_id(0), [4.0, 3.0, 2.0]).cuboids(slabs)))
        }),
    );
    let drawn = session.volumes.draw(&shown_at(1), &ring(PANEL));
    assert_eq!((drawn.boxes.len(), drawn.cut), (6, true));
}

/// One volume with a box at rest at 1 across.
fn one_box() -> WidgetInstance {
    root(|| {
        let rest = Transform { translation: [1.0, 0.0, 0.0], ..Transform::IDENTITY };
        let cube = s4_rui::spatial::cuboid_at(box_id(0, 0), [0.5; 3], 0x3366ff).transform(rest);
        View::new(view::column().child(s4_rui::spatial::volume_at(volume_id(0), [4.0, 3.0, 2.0]).cuboid(cube)))
    })
}

fn pose(node: Id, x: f32) -> Pose {
    Pose { node: node.as_raw(), transform: Transform { translation: [x, 0.0, 0.0], ..Transform::IDENTITY } }
}

/// A box rests where its transform puts it; of its poses, the last counts, until
/// the volume's flow closes. A pose of a node that is no box of the volume is
/// skipped; one out of bounds or out of the extent leaves the box out.
#[test]
fn the_last_pose_of_a_box_counts_until_its_flow_closes() {
    let mut session = Session::new();
    session.show(1, one_box());
    assert_eq!(session.drawn(1), [at(1.0)]);
    let (volume, cube) = (volume_id(0).as_raw(), box_id(0, 0));
    session.volumes.pose(volume, &[pose(cube, -1.0), pose(cube, 0.5)]);
    assert_eq!(session.drawn(1), [at(0.5)]);
    session.volumes.pose(volume, &[pose(cube, -0.5)]);
    assert_eq!(session.drawn(1), [at(-0.5)]);
    // Of another volume, or of a node that is no box of this one: skipped.
    session.volumes.pose(volume_id(1).as_raw(), &[pose(cube, 0.0)]);
    session.volumes.pose(volume, &[pose(Id::root("nothing"), 0.0), pose(volume_id(0), 0.0)]);
    assert_eq!(session.drawn(1), [at(-0.5)]);
    // Out of bounds, or out of the extent: the box is left out.
    let mut wild = pose(cube, 0.0);
    wild.transform.rotation[3] = 1.1;
    for posed in [wild, pose(cube, 1.9)] {
        session.volumes.pose(volume, &[posed]);
        assert_eq!(session.volumes.draw(&shown_at(1), &ring(PANEL)), Drawn { boxes: Vec::new(), cut: true });
    }
    // The flow of another volume closes, then the box's.
    session.volumes.rest(volume_id(1).as_raw());
    session.volumes.pose(volume, &[pose(cube, 0.25)]);
    assert_eq!(session.drawn(1), [at(0.25)]);
    session.volumes.rest(volume);
    assert_eq!(session.drawn(1), [at(1.0)]);
}

/// Volumes 0 and 1 after `text`, the box of colour `rgb` in volume `holder`.
fn scene(rgb: u32, holder: u64, text: &'static str) -> WidgetInstance {
    root(move || {
        let cube = s4_rui::spatial::cuboid_at(box_id(0, 0), [0.5; 3], rgb);
        let volume = |n: u64| s4_rui::spatial::volume_at(volume_id(n), [4.0, 3.0, 2.0]);
        let (first, second) =
            if holder == 0 { (volume(0).cuboid(cube), volume(1)) } else { (volume(0), volume(1).cuboid(cube)) };
        View::new(view::column().text(text).child(first).child(second))
    })
}

/// A pose counts while its box is as it was when the pose came: in the same
/// document, of the same generation, in the same volume; else the box rests, until
/// a pose comes again.
#[test]
fn a_pose_counts_while_its_box_is_the_same() {
    let mut session = Session::new();
    let (volume, cube) = (volume_id(0).as_raw(), box_id(0, 0));
    session.show(1, scene(0x3366ff, 0, "a"));
    session.volumes.pose(volume, &[pose(cube, 0.5)]);
    assert_eq!(session.drawn(2), [at(0.5)]);
    // A change elsewhere keeps the pose.
    session.show(1, scene(0x3366ff, 0, "b"));
    assert_eq!(session.drawn(2), [at(0.5)]);
    // A new colour is a new generation: the box rests, and stays so.
    session.show(1, scene(0x00ff00, 0, "b"));
    assert_eq!(session.drawn(2), [at(0.0)]);
    session.show(1, scene(0x3366ff, 0, "b"));
    assert_eq!(session.drawn(2), [at(0.0)]);
    // Moved to the other volume, it rests there, and back, it still rests.
    session.volumes.pose(volume, &[pose(cube, 0.5)]);
    session.show(1, scene(0x3366ff, 1, "b"));
    assert_eq!(session.drawn(2), [at(0.0)]);
    session.show(1, scene(0x3366ff, 0, "b"));
    assert_eq!(session.drawn(2), [at(0.0)]);
    // Another document has its own boxes, with no pose.
    session.volumes.pose(volume, &[pose(cube, 0.5)]);
    assert_eq!(session.drawn(2), [at(0.5)]);
    session.show(2, scene(0x3366ff, 0, "b"));
    assert_eq!(session.drawn(2), [at(0.0)]);
}

/// Chunks of poses of random bytes, and poses of any node with any floats, do not
/// panic, and every box drawn still shows inside its rect.
#[test]
fn hostile_poses_are_skipped_or_contained() {
    let mut session = Session::new();
    session.show(1, of_counts(&[64, 64]));
    let panel = ring(PANEL);
    let nodes: Vec<NodeId> = (0..2).flat_map(|volume| (0..64).map(move |n| box_id(volume, n).as_raw())).collect();
    let mut random = randoms();
    for _ in 0..5000 {
        let volume = volume_id(random() % 3).as_raw();
        let bytes: Vec<u8> = (0..8 + 48 * (random() % 4)).map(|_| random() as u8).collect();
        let decoded: Vec<Pose> =
            spatial::poses::decode(&bytes).map(|chunk| chunk.poses().collect()).unwrap_or_default();
        let wild: Vec<Pose> = (0..random() % 8)
            .map(|_| {
                let node = if random().is_multiple_of(2) { nodes[random() as usize % nodes.len()] } else { random() };
                let mut transform = Transform {
                    translation: std::array::from_fn(|_| between(&mut random, -2.0, 2.0) as f32),
                    rotation: rotation(&mut random).map(|t| t as f32),
                    scale: std::array::from_fn(|_| between(&mut random, 0.1, 3.0) as f32),
                };
                if random().is_multiple_of(4) {
                    transform = Transform::from_array(std::array::from_fn(|_| float(&mut random)));
                }
                Pose { node, transform }
            })
            .collect();
        session.volumes.pose(volume, &decoded);
        session.volumes.pose(volume, &wild);
        if random().is_multiple_of(64) {
            session.volumes.rest(volume);
        }
        for Cuboid { model, .. } in &session.volumes.draw(&shown_at(2), &panel).boxes {
            assert_inside(model, &panel, RECT);
        }
    }
}
