//! Spatial: what the shell draws in 3D of an app's view, in S4's spatial extension
//! (`s4_protocol::spatial`). Each volume of the view takes a rect of its panel, and
//! its boxes are drawn in front of the panel, within the rect as the eye sees it.
//!
//! [`Volumes`] are what a view keeps of them, on its own thread: a committed
//! document's volumes and their boxes, taken again at each change of the document
//! ([`Volumes::changed`]), and the latest pose of each box from the app's pose
//! flows ([`Volumes::pose`]). Of a box's poses the last counts, and it replaces the
//! box's rest pose until the flow closes ([`Volumes::rest`]), the box leaves the
//! volume, or the box's generation changes, as when its properties change; a new
//! document has no pose. [`Volumes::draw`] fits each volume that shows to its rect
//! and gives each box drawn as a model matrix of the unit cube and a colour. It is
//! made on the view's thread, which knows the rects and the panel, and handed over
//! to the frames, as the view's quads are.
//!
//! **A volume's frame:** its content is the box of its `extent`, in the app's units,
//! centred on the origin, x right, y up and z toward the viewer, right-handed, as
//! glTF has it; a box is the box of its `size` centred on its origin, scaled,
//! turned, then moved by its transform. S4 does not say; this is the frame its
//! builders' defaults assume, a box at rest in the middle of its volume.
//!
//! **The fit:** the eye moves as the head turns about its neck, anywhere within a
//! [`Ball`]; distances are the origin's. A volume's content keeps its shape,
//! scaled alike along each axis, and is not turned: x along the panel's rows, y
//! up its columns, z toward the eye. It is as large as fits the pyramids through
//! its rect from the corners of the box around the ball, along the panel's axes,
//! both its faces, as the rect may be off to a side. Its back is 5 mm in front of
//! the panel, and it is no nearer than half the panel's distance. Whether a point
//! is seen inside a rect's edge is linear in where the eye is, so what is inside
//! from those corners is inside from anywhere in the box. Each bound keeps 1/16
//! of a pixel, for `f32`'s rounding, which holds while a pixel is at least 1/5000
//! of the panel's distance (the ring's is 1/2700), the rect within 4 distances of
//! the origin's axis, and the ball within a quarter of the distance of the
//! origin; other panels are refused, as is a rect narrower than the eye's moves
//! show it. So every box drawn, whatever its pose, is seen inside its rect from
//! anywhere in the ball, in front of the panel, and covers nothing above the
//! panel, such as the chrome.
//!
//! **Containment:** a box whose bounds, turned and scaled as posed, leave its
//! volume's extent is not drawn, and the drawing is cut, as is one whose pose is
//! out of bounds. One with an edge under 10 µm in the world shows no pixel, and is
//! skipped: an app may hide a box so.
//!
//! **The budget:** a drawing places at most [`VIEW_BOXES`] boxes, drawn or not, in
//! the document's order of the volumes that show, and the bounds of those drawn
//! cover at most `FILLS` rects; past either it stops, cut. A volume that does not
//! show costs nothing.
//!
//! **Work:** S4 checked the document and the poses; they are checked again here,
//! and every check fails for NaN. A document is searched 64 deep, for at most 16
//! volumes of 256 boxes, at each change; a chunk of poses looks each up among its
//! volume's boxes; and a drawing places at most 256.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use s4_protocol::{
    DocumentStore, NodeId, WidgetInstance,
    spatial::{
        self, BoxProps, MAX_BOXES_PER_VOLUME, MAX_COORDINATE, MAX_VOLUMES_PER_DOCUMENT, MIN_LENGTH, Transform,
        VolumeProps, poses::Pose,
    },
};

/// A 4×4 matrix, by its columns.
pub type Matrix = [[f32; 4]; 4];
/// A rectangle of a panel, from its top left to its bottom right, in pixels.
pub type Rect = [[f32; 2]; 2];

/// The most boxes a drawing of a view places, drawn or not, which bounds its work:
/// for a ring of 8 panels, at most 2048 boxes a frame, about 25,000 triangles.
/// What the GPU fills is bounded by `FILLS`.
pub const VIEW_BOXES: usize = 256;
/// How many rects the bounds of a view's boxes cover at most, in all, as each
/// shows on its rect: a box whose bounds cover its volume's face counts 1. Six,
/// as a panel's quads cover the panel at most (`panels`' `MAX_PANELS_FILLED`), so
/// that an app cannot have the GPU fill a rect hundreds of times; a scene of boxes
/// side by side, a few deep, is well within.
const FILLS: f32 = 6.0;
/// How far in front of its panel a volume's content stays at least, in metres.
/// Depth, NEAR / d with NEAR 0.1 m, is of floats or 24 bits: a step of it at 2.5 m
/// is less than a hundredth of a millimetre, so the content is well before the panel.
const MARGIN: f32 = 0.005;
/// The nearest a volume's content comes, in parts of its panel's distance.
const NEAREST: f32 = 0.5;
/// What each bound of the fit keeps, in the panel's pixels: about 0.06 mm on the
/// ring's.
const SLACK: f32 = 1.0 / 16.0;
/// The least a pixel is of its panel's distance, the farthest a rect is from the
/// origin's axis, and the eye's ball from the origin, in distances, for the slack
/// to hold `f32`'s rounding. The ball is then well before the content.
const MIN_PIXEL: f32 = 1.0 / 5000.0;
const MAX_OFF: f32 = 4.0;
const MAX_EYE: f32 = 0.25;
/// The shortest edge of a box drawn, in metres: the inverse of a model's 3×3,
/// which turns its normals, is not finite in `f32` for a box much smaller, which
/// would show no pixel anyway.
const MIN_EDGE: f32 = 1e-5;
/// How far from units at right angles a panel's axes may be.
const SQUARE: f32 = 1e-6;
/// The deepest a document is searched for volumes, S4's own ceiling.
const MAX_DEPTH: usize = 64;

/// A box to draw: the unit cube, from -0.5 to 0.5 along each axis, as `model` takes
/// it into the world, in an RGB colour.
#[derive(Debug, PartialEq)]
pub struct Cuboid {
    pub model: Matrix,
    pub rgb: [u8; 3],
}

/// The geometry a view's volumes are fitted to: where the panel is, and where the
/// eye may be. In metres: its top left, the units along its rows, to the right,
/// and down its columns, at right angles, and the side of its pixel. A panel faces
/// the origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    pub top_left: [f32; 3],
    pub across: [f32; 3],
    pub down: [f32; 3],
    pub pixel: f32,
    pub eye: Ball,
}

/// Anywhere within `radius` of `centre`, in metres: where the eye, or each of two,
/// may be as the head turns about its neck. An eye that does not move has a
/// radius of 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ball {
    pub centre: [f32; 3],
    pub radius: f32,
}

/// What a view draws of its volumes: the boxes, and whether any was left out.
#[derive(Debug, Default, PartialEq)]
pub struct Drawn {
    pub boxes: Vec<Cuboid>,
    pub cut: bool,
}

/// A view's volumes, in the order of its document's tree, and the boxes in each,
/// at rest or posed.
#[derive(Debug, Default)]
pub struct Volumes {
    document: u64,
    volumes: Vec<Volume>,
}

#[derive(Debug)]
struct Volume {
    node: NodeId,
    extent: [f32; 3],
    boxes: Vec<Solid>,
}

/// A box of a volume, the generation of its node, and its pose, if it has one.
#[derive(Debug)]
struct Solid {
    node: NodeId,
    generation: u64,
    size: [f32; 3],
    rgb: [u8; 3],
    rest: Transform,
    pose: Option<Transform>,
}

impl Volumes {
    /// Takes the volumes of the document `documents` holds again, as far as the
    /// limits go; none before its first. A volume or a box whose properties do not
    /// read is left out. A box keeps its pose while it is in the same document and
    /// volume, of the same generation.
    pub fn changed(&mut self, documents: &DocumentStore) {
        let Some(document) = documents.document() else {
            *self = Self::default();
            return;
        };
        // The poses, by box, with the volume and the generation they came at.
        let mut posed: Vec<(NodeId, NodeId, u64, Transform)> = Vec::new();
        if self.document == document.document {
            for volume in &self.volumes {
                let boxes = volume.boxes.iter();
                posed.extend(boxes.filter_map(|solid| Some((solid.node, volume.node, solid.generation, solid.pose?))));
            }
        }
        posed.sort_unstable_by_key(|&(node, ..)| node);
        let mut found = Vec::new();
        volumes_in(&document.root, 0, &mut found);
        let volumes = found.into_iter().filter_map(|volume| {
            let VolumeProps { extent } = VolumeProps::read(volume).ok()?;
            let boxes = volume.children.iter().take(MAX_BOXES_PER_VOLUME).filter(|child| is(child, spatial::BOX));
            let boxes = boxes.filter_map(|child| {
                let BoxProps { size, color, transform } = BoxProps::read(child).ok()?;
                let [_, r, g, b] = color.to_be_bytes();
                let generation = documents.generation(child.id)?;
                let kept = posed.binary_search_by_key(&child.id, |&(node, ..)| node).ok().and_then(|at| posed.get(at));
                let pose = kept.filter(|&&(_, was, then, _)| (was, then) == (volume.id, generation));
                let pose = pose.map(|&(.., pose)| pose);
                Some(Solid { node: child.id, generation, size, rgb: [r, g, b], rest: transform, pose })
            });
            Some(Volume { node: volume.id, extent, boxes: boxes.collect() })
        });
        *self = Volumes { document: document.document, volumes: volumes.collect() };
    }

    /// Takes `poses`, of boxes of `volume`, in order: a pose of any other node is
    /// skipped.
    pub fn pose(&mut self, volume: NodeId, poses: &[Pose]) {
        let Some(volume) = self.volumes.iter_mut().find(|held| held.node == volume) else { return };
        for &Pose { node, transform } in poses {
            if let Some(solid) = volume.boxes.iter_mut().find(|solid| solid.node == node) {
                solid.pose = Some(transform);
            }
        }
    }

    /// Puts `volume`'s boxes at rest, as its flow closed.
    pub fn rest(&mut self, volume: NodeId) {
        for held in self.volumes.iter_mut().filter(|held| held.node == volume) {
            held.boxes.iter_mut().for_each(|solid| solid.pose = None);
        }
    }

    /// The boxes of the volumes `shown`, by node, each with its rect on `panel`,
    /// within the budget.
    pub fn draw(&self, shown: &[(NodeId, Rect)], panel: &Panel) -> Drawn {
        let mut drawn = Drawn::default();
        let (mut placed, mut filled) = (0, 0.0);
        for volume in &self.volumes {
            let Some(&(_, rect)) = shown.iter().find(|(node, _)| *node == volume.node) else { continue };
            let Some(fit) = Fit::new(panel, rect, volume.extent) else {
                drawn.cut |= !volume.boxes.is_empty();
                continue;
            };
            for solid in &volume.boxes {
                if placed >= VIEW_BOXES {
                    drawn.cut = true;
                    return drawn;
                }
                placed += 1;
                let Some((model, covers)) = fit.place(solid.size, &solid.pose.unwrap_or(solid.rest)) else {
                    drawn.cut = true;
                    continue;
                };
                filled += covers;
                if filled > FILLS {
                    drawn.cut = true;
                    return drawn;
                }
                if shows(&model) {
                    drawn.boxes.push(Cuboid { model, rgb: solid.rgb });
                }
            }
        }
        drawn
    }
}

fn is(node: &WidgetInstance, kind: &str) -> bool {
    node.kind.major() == spatial::MAJOR && node.kind.as_str() == kind
}

/// Adds the volumes in the tree of `node`, `depth` deep, to `found`, up to the
/// limits.
fn volumes_in<'a>(node: &'a WidgetInstance, depth: usize, found: &mut Vec<&'a WidgetInstance>) {
    if found.len() >= MAX_VOLUMES_PER_DOCUMENT || depth > MAX_DEPTH {
        return;
    }
    if is(node, spatial::VOLUME) {
        found.push(node);
    } else {
        for child in &node.children {
            volumes_in(child, depth + 1, found);
        }
    }
}

/// Whether every edge of the box `model` takes the unit cube to is long enough to
/// show.
fn shows(model: &Matrix) -> bool {
    let [c0, c1, c2, _] = model;
    [c0, c1, c2].iter().all(|&&[x, y, z, _]| dot([x, y, z], [x, y, z]) >= MIN_EDGE * MIN_EDGE)
}

/// A volume fitted to its rect: its extent, and what takes its units into the
/// world, its axes and where its middle is.
#[derive(Debug)]
struct Fit {
    extent: [f32; 3],
    axes: [[f32; 3]; 3],
    origin: [f32; 3],
}

impl Fit {
    /// The fit of a volume of `extent` to `rect` on `panel`, as the crate's docs
    /// say; none if the panel's axes are not units at right angles, if it is
    /// behind the origin, too near it, or out of the range the slack holds in, if
    /// the eye's ball is too far from the origin, if the rect or the extent is
    /// empty, or if the rect is too narrow to be seen inside from every corner of
    /// the box around the ball.
    ///
    /// Across and up from where the origin's perpendicular meets the panel, at its
    /// `distance`, the rect is x0 to x1, and likewise up. From an eye at e across
    /// and at a distance d_e, the pyramid at a distance d is L(d) = e + (x0 − e)·k
    /// to R(d) = e + (x1 − e)·k across, with k = (d − d_e)/(distance − d_e): its
    /// edges are lines in d. The content's `back` is at a distance b; at the
    /// `scale` s, its `front` at f = b − s·depth. For a left eye l and a right eye
    /// r, the content fits while s·width ≤ min(R_r(f), R_r(b)) − max(L_l(f), L_l(b)).
    /// Which face is the tighter follows from the sign of the edge's slope, so
    /// both sides are linear in s, and s is at most the least solution over the
    /// pairs of corners; and likewise up.
    fn new(panel: &Panel, rect: Rect, extent: [f32; 3]) -> Option<Self> {
        let Panel { top_left, across, down, pixel, eye: Ball { centre, radius } } = *panel;
        let up = down.map(|t| -t);
        let toward = cross(across, up);
        let vectors = [top_left, across, down, centre];
        let finite = vectors.as_flattened().iter().chain(rect.as_flattened()).all(|t| t.is_finite());
        let square = [dot(across, across) - 1.0, dot(up, up) - 1.0, dot(across, up)].iter().all(|e| e.abs() <= SQUARE);
        let lengths = extent.iter().all(|side| (MIN_LENGTH..=MAX_COORDINATE).contains(side));
        let distance = -dot(toward, top_left);
        let near_origin = radius >= 0.0 && dot(centre, centre).sqrt() + radius <= MAX_EYE * distance;
        if !(finite && square && lengths && near_origin && pixel.is_finite() && pixel >= MIN_PIXEL * distance) {
            return None;
        }
        let [[left, top], [right, bottom]] = rect;
        let [x, y] = [dot(across, top_left), dot(up, top_left)];
        let across_rect = [x + (left + SLACK) * pixel, x + (right - SLACK) * pixel];
        let up_rect = [y - (bottom - SLACK) * pixel, y - (top + SLACK) * pixel];
        let near_axis = across_rect.iter().chain(&up_rect).all(|t| t.abs() <= MAX_OFF * distance);
        let (back, nearest) = (distance - MARGIN - SLACK * pixel, NEAREST * distance);
        if !(near_axis && across_rect[0] < across_rect[1] && up_rect[0] < up_rect[1] && nearest < back) {
            return None;
        }
        let [width, height, depth] = extent;
        // The corners of the box around the eye's ball, across and up, each as
        // [e, d_e]: where it is that way, and its distance.
        let d_e = -dot(toward, centre);
        let corners = |e: f32| {
            [
                [e - radius, d_e - radius],
                [e - radius, d_e + radius],
                [e + radius, d_e - radius],
                [e + radius, d_e + radius],
            ]
        };
        let corners = [corners(dot(across, centre)), corners(dot(up, centre))];
        // The edge of the pyramid from the eye at [e, d_e] through `x` on the
        // panel: how far it comes in a unit of distance, and where it is at the
        // distance `d`.
        let slope = |x: f32, [e, d_e]: [f32; 2]| (x - e) / (distance - d_e);
        let edge = |x: f32, eye @ [e, d_e]: [f32; 2], d: f32| e + slope(x, eye) * (d - d_e);
        let most = |[from, to]: [f32; 2], side: f32, eyes: &[[f32; 2]; 4]| {
            let pairs = eyes.iter().flat_map(|&l| eyes.iter().map(move |&r| (l, r)));
            least(pairs.map(|(l, r)| {
                let room = edge(to, r, back) - edge(from, l, back);
                room / (side + depth * (slope(to, r).max(0.0) - slope(from, l).min(0.0)))
            }))
        };
        let scales = [most(across_rect, width, &corners[0])?, most(up_rect, height, &corners[1])?];
        let scale = least(scales.into_iter().chain([(back - nearest) / depth]))?;
        if scale <= 0.0 {
            return None;
        }
        let front = back - scale * depth;
        // Halfway between the innermost edges, of every eye and at both faces.
        let middle = |[from, to]: [f32; 2], eyes: &[[f32; 2]; 4]| {
            let edges = |x: f32| eyes.iter().flat_map(move |&eye| [front, back].map(|d| edge(x, eye, d)));
            Some((least(edges(to))? - least(edges(from).map(|t| -t))?) / 2.0)
        };
        let [a, b] = [middle(across_rect, &corners[0])?, middle(up_rect, &corners[1])?];
        let origin = sum([scaled(across, a), scaled(up, b), scaled(toward, -(front + back) / 2.0)]);
        let axes = [across, up, toward].map(|axis| scaled(axis, scale));
        axes.iter().chain([&origin]).flatten().all(|t| t.is_finite()).then_some(Fit { extent, axes, origin })
    }

    /// The model of a box of `size` posed at `pose` in the volume, and how much of
    /// the volume's face its bounds cover; none if the pose is out of bounds, or
    /// its bounds leave the extent.
    fn place(&self, size: [f32; 3], pose: &Transform) -> Option<(Matrix, f32)> {
        if !pose.is_valid() {
            return None;
        }
        let Transform { translation, rotation, scale } = *pose;
        // Its edges in the volume: the rotation's columns, each as long as the
        // box's size and scale that way.
        let ([r0, r1, r2], [s0, s1, s2], [z0, z1, z2]) = (turned(rotation), scale, size);
        let edges = [scaled(r0, s0 * z0), scaled(r1, s1 * z1), scaled(r2, s2 * z2)];
        let reach = sum(edges.map(|edge| edge.map(f32::abs))).map(|t| t / 2.0);
        let inside =
            translation.iter().zip(reach).zip(self.extent).all(|((t, reach), side)| t.abs() + reach <= side / 2.0);
        if !inside {
            return None;
        }
        let [c0, c1, c2] = edges.map(|edge| self.to_world(edge));
        let [x, y, z] = sum([self.origin, self.to_world(translation)]);
        let model =
            [[c0[0], c0[1], c0[2], 0.0], [c1[0], c1[1], c1[2], 0.0], [c2[0], c2[1], c2[2], 0.0], [x, y, z, 1.0]];
        let ([reach_x, reach_y, _], [width, height, _]) = (reach, self.extent);
        let covers = 4.0 * reach_x * reach_y / (width * height);
        (model.as_flattened().iter().all(|t| t.is_finite()) && covers.is_finite()).then_some((model, covers))
    }

    /// `v`, in the volume's units, in the world's.
    fn to_world(&self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        let [a, b, c] = self.axes;
        sum([scaled(a, x), scaled(b, y), scaled(c, z)])
    }
}

/// The columns of the rotation of the quaternion `[x, y, z, w]`, which need not be
/// a unit.
fn turned([x, y, z, w]: [f32; 4]) -> [[f32; 3]; 3] {
    let s = 2.0 / (x * x + y * y + z * z + w * w);
    [
        [1.0 - s * (y * y + z * z), s * (x * y + z * w), s * (x * z - y * w)],
        [s * (x * y - z * w), 1.0 - s * (x * x + z * z), s * (y * z + x * w)],
        [s * (x * z + y * w), s * (y * z - x * w), 1.0 - s * (x * x + y * y)],
    ]
}

fn dot([a, b, c]: [f32; 3], [x, y, z]: [f32; 3]) -> f32 {
    a * x + b * y + c * z
}

fn cross([a, b, c]: [f32; 3], [x, y, z]: [f32; 3]) -> [f32; 3] {
    [b * z - c * y, c * x - a * z, a * y - b * x]
}

/// The least of `values`; none if any is not finite.
fn least(values: impl IntoIterator<Item = f32>) -> Option<f32> {
    values.into_iter().try_fold(f32::INFINITY, |least, t| t.is_finite().then(|| least.min(t)))
}

fn scaled(v: [f32; 3], by: f32) -> [f32; 3] {
    v.map(|t| t * by)
}

fn sum<const N: usize>(vectors: [[f32; 3]; N]) -> [f32; 3] {
    vectors.into_iter().fold([0.0; 3], |[a, b, c], [x, y, z]| [a + x, b + y, c + z])
}

#[cfg(test)]
mod tests;
