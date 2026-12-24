//! The world behind the panels: a floor of hexagons under a sky, and the things on it, drawn by
//! `world.wgsl` first of all, so that nothing of an app's is ever behind it. The shade of leaves
//! sways on the floor, and clouds drift.

use std::{
    f32::consts::{FRAC_PI_2, TAU},
    mem,
    thread::{self, JoinHandle},
    time::Duration,
};

use ash::vk;
use glasses::Quat;
use models::{Detail, Group, Material, Model, Pose, limits};
use scenery::{HIGHEST, HORIZON, LOWEST, TILES, Texture, Textures};
use spatial::Matrix;

use super::{Binding, Draws, Gpu, Mesh, Pipeline, bytes, descriptors, linear, mesh, pipeline, upload};
use crate::{Result, scene::Eye};

const SHADERS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/world.spv"));

/// How high the floor is, below the eyes of someone who sits.
const FLOOR: f32 = -0.95;
/// How far away the floor ends, all but in haze there, and the sky is, in metres.
const FAR: f32 = 60.0;
const SKY: f32 = 70.0;
/// How long the leaves take to sway once, across and away, and how far, of their picture; and
/// how long the clouds take to drift by the whole of theirs.
const SWAYS: [Duration; 2] = [Duration::from_millis(10_500), Duration::from_millis(13_400)];
const SWAY: f32 = 0.012;
const DRIFTS: Duration = Duration::from_secs(625);
/// The colour of a thing's screen, as no view is on it yet.
const DARK: [u8; 3] = [17, 44, 37];
/// How dark the shade under a thing is that stands on the floor; and how high over it one is that
/// has none.
const SHADE: f32 = 0.6;
const HIGH: f32 = 1.5;
/// How large a thing `looks` at the least to be drawn in high detail. A little larger, and one sees
/// its low detail in the glasses; much smaller, and the high one is a waste.
const SMALL: f32 = 0.22;

/// A corner of the floor, or of the sky from the eye, and where in its first picture.
#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    at: [f32; 3],
    uv: [f32; 2],
}

impl Vertex {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Vertex>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Vertex, at)),
            (vk::Format::R32G32_SFLOAT, mem::offset_of!(Vertex, uv)),
        ],
    };
}

/// A corner of a thing, in the world.
#[repr(C)]
#[derive(Clone, Copy)]
struct Corner {
    at: [f32; 3],
    normal: [f32; 3],
    /// Its colour, as open to the light as it is, and as its alpha which of the light's balls it is
    /// lit as.
    colour: [u8; 4],
}

impl Corner {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Corner>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Corner, at)),
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Corner, normal)),
            (vk::Format::R8G8B8A8_UNORM, mem::offset_of!(Corner, colour)),
        ],
    };
}

/// A corner of the shade under a thing: where on the floor, where from the shade's middle, whose
/// edge is 1 away, and how dark that is.
#[repr(C)]
#[derive(Clone, Copy)]
struct Shade {
    at: [f32; 3],
    out: [f32; 2],
    dark: f32,
}

impl Shade {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Shade>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Shade, at)),
            (vk::Format::R32G32_SFLOAT, mem::offset_of!(Shade, out)),
            (vk::Format::R32_SFLOAT, mem::offset_of!(Shade, dark)),
        ],
    };

    /// That of a thing with those corners, round and a little wider than it.
    fn under(corners: &[Corner]) -> [Shade; 4] {
        let [[left, right], [bottom, _], [back, front]] = ends(corners);
        let dark = SHADE * (1.0 - (bottom - FLOOR) / HIGH).clamp(0.0, 1.0);
        [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].map(|out| {
            let [x, z] = [(left, right, out[0]), (back, front, out[1])]
                .map(|(from, to, out)| (from + to) / 2.0 + 0.6 * (to - from) * out);
            Shade { at: [x, FLOOR, z], out, dark }
        })
    }
}

/// What `world.wgsl` is told of a frame, as it lays it out.
#[repr(C)]
struct Told {
    clip: Matrix,
    eye: [f32; 3],
    drift: f32,
    horizon: [f32; 3],
    _pad: f32,
    sway: [f32; 2],
}

/// The world to come behind the panels: its pictures take a while, so a thread computes them.
/// It is only a backdrop: if it can't be made, that is said, and all goes on without.
pub struct Backdrop {
    world: Option<World>,
    textures: Option<JoinHandle<Textures>>,
}

impl Backdrop {
    /// Begins to make it.
    pub fn begin() -> Backdrop {
        let textures = thread::Builder::new().name("backdrop".into()).spawn(Textures::compute);
        let failed = |e: &_| eprintln!("no world behind the panels: no thread for its pictures: {e}");
        Backdrop { world: None, textures: textures.inspect_err(failed).ok() }
    }

    /// Whether it is there, or will be.
    pub fn goes_on(&self) -> bool {
        self.world.is_some() || self.textures.is_some()
    }

    /// The world, of `gpu`, once its pictures are computed: then it uploads them.
    pub fn world(&mut self, gpu: &Gpu) -> Option<&World> {
        if let Some(textures) = self.textures.take_if(|textures| textures.is_finished()) {
            let textures = textures.join().map_err(|_| "computing its pictures failed".into());
            match textures.and_then(|textures| World::new(gpu, &textures, &[])) {
                Ok(world) => self.world = Some(world),
                Err(e) => eprintln!("no world behind the panels: {e}"),
            }
        }
        self.world.as_ref()
    }
}

/// A thing at rest in the world.
pub struct Thing<'a> {
    pub model: &'a Model,
    /// Those that the model names, in its order.
    pub groups: &'a [&'a Group],
    /// Where it stands: as seen from the eye, with y up and what is ahead towards -z.
    pub pose: Pose,
}

/// The world, ready to draw: its sky, its floor, the shade under its things, then these.
pub struct World([Part; 4]);

impl World {
    /// The world with these pictures and things, uploaded. A thing that is not a whole model, or is
    /// one too many for the `limits`, is not drawn, and the log says so.
    pub fn new(gpu: &Gpu, textures: &Textures, things: &[Thing]) -> Result<World> {
        let Textures { tiles, leaves, sky, clouds, light } = textures;
        // SAFETY: the GPU's own; no padding in either, both of floats, and of bytes in fours.
        let [sky_mesh, floor_mesh] = [dome(), floor()]
            .map(|(vertices, triangles)| unsafe { mesh(&gpu.device, &gpu.memory, &vertices, &triangles) });
        let (mut shades, mut meshes, mut left) = (Vec::new(), Vec::new(), limits::WORLD);
        for (nth, thing) in things.iter().enumerate() {
            match thing.placed(nth, &mut left) {
                // SAFETY: as above.
                Ok((corners, triangles)) => unsafe {
                    shades.push(mesh(&gpu.device, &gpu.memory, &Shade::under(&corners), &grid(1, 1))?);
                    meshes.push(mesh(&gpu.device, &gpu.memory, &corners, &triangles)?);
                },
                Err(e) => eprintln!("thing {nth} of the world is not drawn: {e}"),
            }
        }
        let sky_draws = Draws { vertex: c"vs_sky", fragment: c"fs_sky", ..DRAWS };
        let floor_draws = Draws { vertex: c"vs_floor", fragment: c"fs_floor", ..DRAWS };
        let bindings = &[Shade::BINDING];
        let shade_draws = Draws { vertex: c"vs_shade", fragment: c"fs_shade", bindings, blended: true, ..DRAWS };
        let bindings = &[Corner::BINDING];
        let thing_draws = Draws { vertex: c"vs_thing", fragment: c"fs_thing", bindings, closed: true, ..DRAWS };
        Ok(World([
            Part::new(gpu, sky_draws, &[sky, clouds], vec![sky_mesh?])?,
            Part::new(gpu, floor_draws, &[tiles, leaves], vec![floor_mesh?])?,
            // Which has a picture only as each part has.
            Part::new(gpu, shade_draws, &[light], shades)?,
            Part::new(gpu, thing_draws, &[light], meshes)?,
        ]))
    }

    /// Records it at `time` for `eye`, whose part of the screen is set.
    ///
    /// # Safety
    /// `commands` are of `gpu`, whose world this is, being recorded in its render pass.
    pub unsafe fn record(&self, gpu: &Gpu, commands: vk::CommandBuffer, eye: &Eye, time: Duration) {
        let (device, graphics) = (&gpu.device, vk::PipelineBindPoint::GRAPHICS);
        let told = told(eye, time);
        for Part { pipeline, pictures, meshes } in &self.0 {
            // SAFETY: as the caller ensures; what it is told is floats only.
            unsafe {
                device.cmd_bind_pipeline(commands, graphics, pipeline.handle);
                device.cmd_bind_descriptor_sets(commands, graphics, pipeline.layout, 0, &[*pictures], &[]);
                device.cmd_push_constants(commands, pipeline.layout, vk::ShaderStageFlags::VERTEX, 0, bytes(&told));
                for mesh in meshes {
                    mesh.bind(device, commands);
                    device.cmd_draw_indexed(commands, mesh.indices, 1, 0, 0, 0);
                }
            }
        }
    }
}

/// How a part of the world is drawn, but for its shaders: over what is, and not blended.
const DRAWS: Draws<'static> = Draws {
    shaders: SHADERS,
    vertex: c"",
    fragment: c"",
    constants: size_of::<Told>(),
    sets: &[],
    bindings: &[Vertex::BINDING],
    closed: false,
    blended: false,
};

/// What of the world is drawn alike.
struct Part {
    pipeline: Pipeline,
    pictures: vk::DescriptorSet,
    meshes: Vec<Mesh>,
}

impl Part {
    /// The part of these pictures and meshes, drawn as `draws` says.
    fn new(gpu: &Gpu, draws: Draws, pictures: &[&Texture], meshes: Vec<Mesh>) -> Result<Part> {
        // SAFETY: valid handles and structures, as in `Gpu::open`.
        unsafe {
            let uploaded = |Texture { size, levels }: &Texture| {
                upload(&gpu.device, &gpu.memory, gpu.queue, gpu.commands, vk::Format::R8G8B8A8_UNORM, *size, levels)
            };
            let views = pictures.iter().map(|&picture| uploaded(picture)).collect::<Result<Vec<_>>>()?;
            let sampler = linear(vk::SamplerAddressMode::REPEAT)
                .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                .max_lod(vk::LOD_CLAMP_NONE);
            let (layout, pictures) = descriptors(&gpu.device, &views, &sampler)?;
            let pipeline = pipeline(&gpu.device, gpu.render_pass, &Draws { sets: &[layout], ..draws })?;
            Ok(Part { pipeline, pictures, meshes })
        }
    }
}

impl Thing<'_> {
    /// Its corners in the world, and the triangles between them, as the `nth` thing, with so many
    /// corners and triangles `left`: what it takes of these is gone. It is at rest, and in low
    /// detail where it looks small, as far as it has both.
    fn placed(&self, nth: usize, left: &mut [usize; 2]) -> Result<(Vec<Corner>, Vec<u16>)> {
        self.model.check(self.groups)?;
        let [high, low] = [Detail::High, Detail::Low].map(|detail| self.in_detail(detail));
        let small = high.0.is_empty() || !low.0.is_empty() && looks(&low.0) < SMALL;
        let (corners, triangles) = if small { low } else { high };
        let within = |corner: &Corner| corner.at.iter().map(|c| c * c).sum::<f32>() < SKY * SKY;
        if !corners.iter().all(within) {
            return Err("it reaches past the sky".into());
        }
        if triangles.is_empty() {
            return Err("nothing of it is to be seen".into());
        }
        let takes = [corners.len(), triangles.len() / 3];
        let rest = [0, 1].map(|n| left[n].checked_sub(takes[n]));
        let ([Some(corners_left), Some(triangles_left)], true) = (rest, nth < limits::THINGS) else {
            return Err("with it there would be too many things, corners or triangles".into());
        };
        *left = [corners_left, triangles_left];
        Ok((corners, triangles))
    }

    /// The corners and triangles that it has in this detail.
    fn in_detail(&self, detail: Detail) -> (Vec<Corner>, Vec<u16>) {
        let Thing { model, groups, pose } = self;
        let shown = model.groups.iter().zip(*groups).filter(|(placed, _)| placed.detail == detail);
        let (mut corners, mut triangles) = (Vec::new(), Vec::new());
        for (placed, group) in shown {
            let first = corners.len() as u16;
            triangles.extend(group.triangles.iter().flatten().map(|corner| first + corner));
            let ball = match placed.material {
                Material::Satin => 0,
                Material::Metal => 1,
                Material::Glows | Material::Screen(_) => 2,
            };
            for corner in &group.corners {
                let (mut at, mut normal, mut part) = (corner.at, corner.normal, Some(placed.part));
                while let Some(models::Part { parent, rest, .. }) =
                    part.and_then(|part| model.parts.get(usize::from(part)))
                {
                    (at, normal, part) = (moved(rest, at), faced(rest, normal), *parent);
                }
                let [r, g, b] = match placed.material {
                    Material::Satin | Material::Metal => {
                        corner.color.map(|c| (u16::from(c) * (128 + u16::from(corner.open) / 2) / 255) as u8)
                    }
                    Material::Glows => corner.color,
                    Material::Screen(_) => DARK,
                };
                corners.push(Corner { at: moved(pose, at), normal: faced(pose, normal), colour: [r, g, b, ball] });
            }
        }
        (corners, triangles)
    }
}

/// The least and the most of these corners along each axis.
fn ends(corners: &[Corner]) -> [[f32; 2]; 3] {
    [0, 1, 2].map(|axis| {
        let along = corners.iter().map(|corner| corner.at[axis]);
        along.fold([f32::MAX, f32::MIN], |[low, high], at| [low.min(at), high.max(at)])
    })
}

/// How large what has these corners looks from the eye, about: its longest side to its distance.
fn looks(corners: &[Corner]) -> f32 {
    let ends = ends(corners);
    let longest = ends.map(|[low, high]| high - low).into_iter().fold(0.0, f32::max);
    longest / ends.map(|[low, high]| (low + high) / 2.0).iter().map(|c| c * c).sum::<f32>().sqrt()
}

/// Where `pose` has what is `at` in it, and which way it has what faces `normal`.
fn moved(pose: &Pose, at: [f32; 3]) -> [f32; 3] {
    let turned = turn(pose).rotate([0, 1, 2].map(|n| pose.scale[n] * at[n]));
    [0, 1, 2].map(|n| pose.at[n] + turned[n])
}

fn faced(pose: &Pose, normal: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = turn(pose).rotate([0, 1, 2].map(|n| normal[n] / pose.scale[n]));
    let length = (x * x + y * y + z * z).sqrt();
    [x / length, y / length, z / length]
}

fn turn(&Pose { turn: [x, y, z, w], .. }: &Pose) -> Quat {
    Quat { w, x, y, z }.normalized()
}

/// How the world is at `time`, seen by `eye`.
fn told(eye: &Eye, time: Duration) -> Told {
    let through = |period: Duration| time.div_duration_f64(period).fract() as f32;
    let sway = SWAYS.map(|period| SWAY * (TAU * through(period)).sin());
    Told { clip: eye.world, eye: eye.at, drift: through(DRIFTS), horizon: HORIZON, _pad: 0.0, sway }
}

/// The floor: rings round the viewer, closer together near by, as the haze is reckoned at their
/// corners.
fn floor() -> (Vec<Vertex>, Vec<u16>) {
    let (rings, around) = (32, 72);
    let vertices = (0..=rings).flat_map(|ring| {
        (0..=around).map(move |n| {
            let (sin, cos) = (TAU * n as f32 / around as f32).sin_cos();
            let out = FAR * (ring as f32 / rings as f32).powi(3);
            let [x, z] = [out * cos, out * sin];
            Vertex { at: [x, FLOOR, z], uv: [x / TILES[0], z / TILES[1]] }
        })
    });
    (vertices.collect(), grid(around, rings))
}

/// The dome of the sky, from the eye, closer near the horizon.
fn dome() -> (Vec<Vertex>, Vec<u16>) {
    let (up, across) = (24, 64);
    let vertices = (0..=up).flat_map(|row| {
        (0..=across).map(move |column| {
            let (turned, part) = (column as f32 / across as f32, row as f32 / up as f32);
            let rise = LOWEST + part * part * (FRAC_PI_2 - LOWEST);
            let ((sin, cos), (y, out)) = ((TAU * turned).sin_cos(), rise.sin_cos());
            // Clear of the picture's edges, over which it would go on.
            let v = ((HIGHEST - rise) / (HIGHEST - LOWEST)).clamp(0.004, 0.996);
            Vertex { at: [out * sin, y, -out * cos].map(|c| SKY * c), uv: [turned, v] }
        })
    });
    (vertices.collect(), grid(across, up))
}

/// The triangles of a grid of `across` by `up` cells, whose vertices are row by row.
fn grid(across: usize, up: usize) -> Vec<u16> {
    let cells = (0..up).flat_map(|row| (0..across).map(move |column| (row * (across + 1) + column) as u16));
    let next = across as u16 + 1;
    cells.flat_map(|at| [at, at + 1, at + next + 1, at, at + next + 1, at + next]).collect()
}

#[cfg(test)]
pub(super) mod tests {
    use models::{Part, Placed};

    use super::*;
    use crate::scene::{CUBE, Point};

    /// How many of the leaves' pictures there are to a metre of the floor, and of the clouds' to
    /// a turn round the sky, as `world.wgsl` has them.
    const LEAVES: f32 = 0.17;
    const CLOUDS: f32 = 3.0;

    const REST: Pose = Pose { at: [0.0; 3], turn: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };

    /// A red cube, 1 m wide, on a part that is 1 m above the model's own.
    pub fn cube(material: Material, detail: Detail) -> (Model, Group) {
        let (points, triangles) = &*CUBE;
        let corner = |&Point { at, normal }| models::Corner { at, normal, color: [200, 30, 30], open: 255 };
        let triangles = triangles.chunks_exact(3).map(|corners| [corners[0], corners[1], corners[2]]).collect();
        let group = Group { corners: points.iter().map(corner).collect(), triangles };
        let part = |parent, up| Part { parent, rest: Pose { at: [0.0, up, 0.0], ..REST }, role: None };
        let parts = vec![part(None, 0.0), part(Some(0), 1.0)];
        let groups = vec![Placed { group: [0; 32], part: 1, material, detail }];
        (Model { parts, groups, screens: vec![], clips: vec![] }, group)
    }

    /// A thing that has both details is drawn in high while it looks large, by its size as by its
    /// distance, and in low from further on; one with a single detail is drawn in that.
    #[test]
    fn a_thing_that_looks_small_is_in_low_detail() {
        let (high, group) = cube(Material::Satin, Detail::High);
        let mut both = high.clone();
        both.groups.push(Placed { detail: Detail::Low, ..both.groups[0] });
        // The low one of a single triangle, so that it is told apart.
        let low = Group { corners: group.corners.clone(), triangles: group.triangles[..1].to_vec() };
        let triangles = |model: &Model, groups: &[&Group], away: f32, size: f32| {
            let pose = Pose { at: [0.0, -size, -away], scale: [size; 3], ..REST };
            Thing { model, groups, pose }.placed(0, &mut [100; 2]).unwrap().1.len() / 3
        };
        assert_eq!([4.0, 5.0].map(|away| triangles(&both, &[&group, &low], away, 1.0)), [12, 1]);
        assert_eq!([4.0, 5.0].map(|away| triangles(&both, &[&group, &low], 2.0 * away, 2.0)), [12, 1]);
        assert_eq!(triangles(&high, &[&group], 5.0, 1.0), 12);
    }

    /// A thing is where its pose has it, its parts where they rest, and faces as it is turned. It
    /// takes its corners and triangles of what is left, and one that there is no room for, that
    /// reaches past the sky, or of which nothing is to be seen, is refused and takes none.
    #[test]
    fn a_thing_is_placed_or_refused() {
        let (model, group) = cube(Material::Metal, Detail::Low);
        // A quarter turn to the left, and twice as large.
        let turn = [0.0, 0.5f32.sqrt(), 0.0, 0.5f32.sqrt()];
        let pose = Pose { at: [3.0, 0.0, -5.0], turn, scale: [2.0; 3] };
        let thing = Thing { model: &model, groups: &[&group], pose };
        let mut left = [60, 30];
        let (corners, triangles) = thing.placed(0, &mut left).unwrap();
        assert_eq!((corners.len(), triangles.len(), left), (24, 36, [36, 18]));
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        for (corner, from) in corners.iter().zip(&group.corners) {
            let ([x, y, z], [i, j, k]) = (from.at, from.normal);
            assert!(near(corner.at, [3.0 + 2.0 * z, 2.0 + 2.0 * y, -5.0 - 2.0 * x]), "{:?}", corner.at);
            assert!(near(corner.normal, [k, j, -i]) && corner.colour == [200, 30, 30, 1], "{:?}", corner.normal);
        }
        let mut refused = |thing: &Thing, nth| {
            assert!(thing.placed(nth, &mut left).is_err());
            assert_eq!(left, [36, 18]);
        };
        refused(&thing, limits::THINGS);
        refused(&Thing { pose: Pose { at: [0.0, 0.0, -SKY], ..pose }, ..thing }, 0);
        refused(&Thing { groups: &[], ..thing }, 0);
        let nothing = Model { groups: vec![], ..model.clone() };
        refused(&Thing { model: &nothing, groups: &[], pose }, 0);
        thing.placed(1, &mut left).unwrap();
        assert!(thing.placed(2, &mut left).is_err());
    }

    /// The shade under a thing on the floor is as dark as any, and there is none under a high one.
    #[test]
    fn the_shade_is_under_its_thing() {
        let (model, group) = cube(Material::Satin, Detail::High);
        let shade = |up| {
            let thing = Thing { model: &model, groups: &[&group], pose: Pose { at: [2.0, up, -6.0], ..REST } };
            Shade::under(&thing.placed(0, &mut limits::WORLD.clone()).unwrap().0)
        };
        // Its underside is half a metre above the model's origin.
        let on_floor = shade(FLOOR - 0.5);
        let middle = [0, 1, 2].map(|n| on_floor.iter().map(|corner| corner.at[n]).sum::<f32>() / 4.0);
        assert!((middle[0] - 2.0).abs() < 1e-5 && middle[1] == FLOOR && (middle[2] + 6.0).abs() < 1e-5);
        assert!(on_floor.iter().all(|corner| (corner.dark - SHADE).abs() < 1e-5));
        assert!(shade(FLOOR + 2.0).iter().all(|corner| corner.dark == 0.0));
    }

    /// What moves goes on as smoothly after a month as at first, and by as little: less than
    /// 5 mm of the floor and a fiftieth of a degree of the sky from a window's picture to its next.
    #[test]
    fn it_moves_slowly_and_smoothly() {
        let eye = Eye { x: 0, width: 1, at: [0.0; 3], world: Default::default(), on_head: Default::default() };
        for start in [Duration::ZERO, Duration::from_secs(30 * 24 * 3600)] {
            for nth in 0..200 {
                let [now, next] = [nth, nth + 1].map(|nth| told(&eye, start + nth * Duration::from_millis(100)));
                let sways = [0, 1].map(|way| (next.sway[way] - now.sway[way]).abs() / LEAVES);
                assert!(sways.iter().all(|&by| by < 0.005) && sways != [0.0; 2], "{sways:?} m");
                let drifts = (next.drift - now.drift).rem_euclid(1.0) / CLOUDS * 360.0;
                assert!(drifts > 0.0 && drifts < 0.02, "{drifts}°");
            }
        }
    }
}
