//! The world behind the panels: a floor of hexagons under a sky, and the things on it, drawn by
//! `world.wgsl` first of all, so that nothing of an app's is ever behind it. The shade of leaves
//! sways on the floor, and clouds drift.

use std::{
    f32::consts::{FRAC_PI_2, TAU},
    ffi::CStr,
    iter, mem,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

use ash::vk;
use glasses::Quat;
use models::{Detail, Group, Material, Model, Placed, Pose, limits};
use scenery::{HIGHEST, HORIZON, LOWEST, TILES, Texture, Textures};
use spatial::Matrix;

use super::{
    Binding, Draws, Gpu, Images, Mesh, Pipeline, STAGES, Staging, bytes, images, linear, mesh,
    picture::{PART, lock},
    pipeline, set_layout, staged,
};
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
/// How long until it is drawn again where nothing else asks for a frame: the clouds and the shade go by
/// a pixel or two at most in that time, and their edges are soft. It is also how it comes to show once
/// it is made, which nothing else tells of.
const AGAIN: Duration = Duration::from_millis(100);
/// The colour of a thing's screen, as no view is on it yet.
const DARK: [u8; 3] = [17, 44, 37];
/// How dark the shade under a thing is that stands on the floor; and how high over it one is that
/// has none.
const SHADE: f32 = 0.6;
const ALOFT: f32 = 1.5;
/// How much of a sphere round the eye the glasses' view is, as a solid angle.
const VIEW: f32 = 0.28;
/// How many views the shades of a world cover before they fade, all of them together: one thing near can
/// have a shade as large as the view. As they are blended, each is drawn in full, whatever is over it: one
/// view of shade takes the A733's GPU 2.3 ms a frame. Reckoned by where the viewer is, not by where they
/// look, so that none goes as they turn their head.
const SHADED: f32 = 1.0;
/// How many more until none is left.
const FADES: f32 = 0.1;
/// How large a thing `looks` at the least to be drawn in high detail: about where the glasses stop
/// showing the difference.
const SMALL: f32 = 0.17;
/// The most things that a world draws, and the most corners and triangles of all of them together.
/// It is an outer limit and no promise of 60 frames a second: five agents of 48,000 triangles take the
/// A733's GPU some 2 ms a frame, but as many that all face the eye, each a few pixels large, take 6, and
/// it has 4 left beside the panels and the rest of a world.
const MOST: [usize; 3] = [32, 40_000, 50_000];
/// How many of the things that a world is given are looked at.
const GIVEN: usize = 64;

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
    color: [u8; 4],
}

impl Corner {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Corner>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Corner, at)),
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Corner, normal)),
            (vk::Format::R8G8B8A8_UNORM, mem::offset_of!(Corner, color)),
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
        let dark = SHADE * (1.0 - (bottom - FLOOR) / ALOFT).clamp(0.0, 1.0);
        [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].map(|out| {
            let [x, z] = [(left, right, out[0]), (back, front, out[1])]
                .map(|(from, to, out)| (from + to) / 2.0 + 0.6 * (to - from) * out);
            Shade { at: [x, FLOOR, z], out, dark }
        })
    }

    /// How much of a view one with these corners covers at the most, whichever way one looks.
    fn covers([from, .., to]: &[Shade; 4]) -> f32 {
        // The solid angle over the floor between straight below the eye and there.
        let until = |x: f32, z: f32| (x * z / (-FLOOR * (x * x + z * z + FLOOR * FLOOR).sqrt())).atan();
        let ([left, _, back], [right, _, front]) = (from.at, to.at);
        let covers = until(right, front) - until(left, front) - until(right, back) + until(left, back);
        (covers / VIEW).min(1.0)
    }

    /// The same with so many views of shade `left`, less what it covers: past those it fades
    /// over `FADES`, and then there is none, nor any after it. A thing that comes down below
    /// `ALOFT` counts whole at once, as its shade costs, however faint: it may take that of one after it.
    fn fitted(shade: [Shade; 4], left: &mut f32) -> Option<[Shade; 4]> {
        *left -= Shade::covers(&shade);
        let part = (1.0 + *left / FADES).min(1.0);
        (part > 0.0).then(|| shade.map(|corner| Shade { dark: part * corner.dark, ..corner }))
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

/// The world to come behind the panels: it takes a while, so a thread makes it.
/// It is only a backdrop: if it can't be made, that is said, and all goes on without.
pub struct Backdrop {
    world: Option<Arc<World>>,
    made: Option<JoinHandle<Option<World>>>,
}

impl Backdrop {
    /// Begins to make it, for `gpu`.
    pub fn begin(gpu: &Gpu) -> Backdrop {
        let (device, memory, render_pass) = (gpu.device.clone(), gpu.memory, gpu.render_pass);
        let makes = move || {
            // SAFETY: the GPU's own, which is valid for good.
            let world = unsafe { World::new(device, &memory, render_pass, Textures::compute(), &[]) };
            world.inspect_err(|e| eprintln!("no world behind the panels: {e}")).ok()
        };
        let failed = |e: &_| eprintln!("no world behind the panels: no thread to make it: {e}");
        let made = thread::Builder::new().name("backdrop".into()).spawn(makes);
        Backdrop { world: None, made: made.inspect_err(failed).ok() }
    }

    /// How long after a frame with it the next is due: at once as long as each copies a part of it.
    /// None if it isn't there, nor will be.
    pub fn again(&self) -> Option<Duration> {
        match &self.world {
            Some(world) if !world.is_there() => Some(Duration::ZERO),
            world => (world.is_some() || self.made.is_some()).then_some(AGAIN),
        }
    }

    /// The world, once it is made: the frames then copy it to the GPU, and show it once it is there.
    pub fn world(&mut self) -> Option<&Arc<World>> {
        if let Some(made) = self.made.take_if(|made| made.is_finished()) {
            // Its panic is said by itself.
            self.world = made.join().ok().flatten().map(Arc::new);
        }
        self.world.as_ref()
    }
}

/// The shell and its window keep it until they end. They then wait for the thread, up to as long as the
/// making takes, as the driver must not still be at work for it while the process ends.
impl Drop for Backdrop {
    fn drop(&mut self) {
        if let Some(made) = self.made.take() {
            // Its panic is said by itself.
            let _ = made.join();
        }
    }
}

/// A thing at rest in the world.
pub struct Thing<'a> {
    /// As `Model::read` accepted it: only then has each part its parent before it, so that the way up ends.
    pub model: &'a Model,
    /// Those that the model names, in its order, as `Group::read` gave them.
    pub groups: &'a [&'a Group],
    /// Where it stands: as seen from the eye, with y up and what is ahead towards -z.
    pub pose: Pose,
}

/// The world: its sky, its floor, the shade under its things, then these, and what of their pictures is
/// left to copy to the GPU. Dropped, it is destroyed: once no frame uses it (`Used`).
pub struct World {
    device: Arc<ash::Device>,
    layers: Vec<Layer>,
    pictures: Images,
    /// Of the pictures.
    layout: vk::DescriptorSetLayout,
    sampler: vk::Sampler,
    left: Mutex<Vec<Staging>>,
}

impl World {
    /// The world with these pictures, of which nothing is copied yet, and things. A thing is not drawn,
    /// and the log says so, that is not a whole model, is too small or too large, reaches past the sky,
    /// has nothing to be seen, or is one too many.
    ///
    /// # Safety
    /// `device` is valid, `memory` its GPU's, and `render_pass` its.
    pub(super) unsafe fn new(
        device: Arc<ash::Device>,
        memory: &vk::PhysicalDeviceMemoryProperties,
        render_pass: vk::RenderPass,
        Textures { tiles, leaves, sky, clouds, light }: Textures,
        things: &[Thing],
    ) -> Result<World> {
        // As `world.wgsl` has them.
        let pictures = [tiles, leaves, sky, clouds, light];
        // SAFETY: as the caller ensures; no padding in a `Vertex`, nor in a `Shade` or a `Corner`: they
        // are of floats, and of four bytes.
        unsafe {
            let (mut textures, mut left) = (Vec::new(), Vec::new());
            for Texture { size, levels } in pictures {
                let levels: Vec<_> = levels.iter().map(|level| level.as_flattened()).collect();
                let (texture, staging) = staged(&device, memory, vk::Format::R8G8B8A8_UNORM, size, &levels, PART)?;
                textures.push(texture);
                left.push(staging);
            }
            let repeated = linear(vk::SamplerAddressMode::REPEAT);
            let (layout, sampler) = set_layout(&device, textures.len() as u32, &repeated)?;
            let pictures = images(&device, layout, textures).inspect_err(|_| {
                device.destroy_descriptor_set_layout(layout, None);
                device.destroy_sampler(sampler, None);
            })?;
            // Before the rest that may fail, so that all of it goes with it.
            let mut world = World { device, layers: Vec::new(), pictures, layout, sampler, left: Mutex::new(left) };
            let [sky, floor] =
                [dome(), floor()].map(|(corners, triangles)| mesh(&world.device, memory, &corners, &triangles));
            let (shades, things) = world.meshes(memory, things);
            let shaded = Draws { bindings: &[Shade::BINDING], blended: true, ..draws(c"vs_shade", c"fs_shade") };
            let lit = Draws { bindings: &[Corner::BINDING], closed: true, ..draws(c"vs_thing", c"fs_thing") };
            world.add(render_pass, draws(c"vs_sky", c"fs_sky"), vec![sky?])?;
            world.add(render_pass, draws(c"vs_floor", c"fs_floor"), vec![floor?])?;
            world.add(render_pass, shaded, shades)?;
            world.add(render_pass, lit, things)?;
            Ok(world)
        }
    }

    /// Whether all of it is copied: it can be drawn.
    pub fn is_there(&self) -> bool {
        lock(&self.left).is_empty()
    }

    /// Records in `commands` that as much of it is copied as there is of `most` bytes, which it takes
    /// from those. It is copied only once these are `submitted`.
    ///
    /// # Safety
    /// `commands` are of its device, being recorded outside a render pass, and submitted before any
    /// others that use it.
    pub(super) unsafe fn copy(&self, commands: vk::CommandBuffer, most: &mut u64) {
        // SAFETY: as the caller ensures.
        lock(&self.left).iter_mut().for_each(|left| unsafe { left.copy(commands, most) });
    }

    /// Told that the commands which copy are submitted. What it was copied from, of the pictures that
    /// are now there: no longer to be used once they are done.
    pub(super) fn submitted(&self) -> Vec<Staging> {
        lock(&self.left).extract_if(.., Staging::submitted).collect()
    }

    /// Records it at `time` for `eye`, whose part of the screen is set.
    ///
    /// # Safety
    /// It is there, and `commands` are of its device, being recorded in its render pass.
    pub(super) unsafe fn record(&self, commands: vk::CommandBuffer, eye: &Eye, time: Duration) {
        let (device, graphics) = (&self.device, vk::PipelineBindPoint::GRAPHICS);
        let told = told(eye, time);
        for Layer { pipeline, meshes } in &self.layers {
            // SAFETY: as the caller ensures; what it is told is floats only.
            unsafe {
                device.cmd_bind_pipeline(commands, graphics, pipeline.handle);
                device.cmd_bind_descriptor_sets(commands, graphics, pipeline.layout, 0, &[self.pictures.set], &[]);
                device.cmd_push_constants(commands, pipeline.layout, STAGES, 0, bytes(&told));
                for mesh in meshes {
                    mesh.bind(commands);
                    device.cmd_draw_indexed(commands, mesh.indices, 1, 0, 0, 0);
                }
            }
        }
    }

    /// The meshes of the shades under these things, and those of the things. One that can't be made
    /// costs its thing alone.
    ///
    /// # Safety
    /// As `new` says.
    unsafe fn meshes(&self, memory: &vk::PhysicalDeviceMemoryProperties, things: &[Thing]) -> (Vec<Mesh>, Vec<Mesh>) {
        if things.len() > GIVEN {
            eprintln!("{} things are given for the world: none past {GIVEN} is drawn", things.len());
        }
        let (mut shades, mut meshes, mut left, mut unshaded) = (Vec::new(), Vec::new(), MOST, SHADED);
        for (nth, thing) in things.iter().take(GIVEN).enumerate() {
            // What there is left without it, if all of it is made.
            let (mut less, mut unshaded_less) = (left, unshaded);
            let made = thing.placed(&mut less).and_then(|(corners, triangles)| {
                let under = Shade::under(&corners);
                let shade = (under[0].dark > 0.0).then(|| Shade::fitted(under, &mut unshaded_less));
                if let Some(None) = shade {
                    eprintln!("thing {nth} of the world has no shade: there is too much of it already");
                }
                // SAFETY: as in `new`.
                unsafe {
                    let made = mesh(&self.device, memory, &corners, &triangles)?;
                    let shade = shade.flatten().map(|shade| mesh(&self.device, memory, &shade, &grid(1, 1)));
                    Ok((made, shade.transpose()?))
                }
            });
            match made {
                Ok((mesh, shade)) => {
                    (left, unshaded) = (less, unshaded_less);
                    meshes.push(mesh);
                    shades.extend(shade);
                }
                Err(e) => eprintln!("thing {nth} of the world is not drawn: {e}"),
            }
        }
        (shades, meshes)
    }

    /// Adds the layer of these meshes, drawn as `draws` says.
    ///
    /// # Safety
    /// As `new` says.
    unsafe fn add(&mut self, render_pass: vk::RenderPass, draws: Draws, meshes: Vec<Mesh>) -> Result<()> {
        // SAFETY: as the caller ensures.
        let pipeline = unsafe { pipeline(&self.device, render_pass, &Draws { sets: &[self.layout], ..draws })? };
        self.layers.push(Layer { pipeline, meshes });
        Ok(())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // SAFETY: they are its own, and not in use.
        unsafe {
            for Layer { pipeline: Pipeline { layout, handle }, .. } in &self.layers {
                self.device.destroy_pipeline(*handle, None);
                self.device.destroy_pipeline_layout(*layout, None);
            }
            self.device.destroy_descriptor_set_layout(self.layout, None);
            self.device.destroy_sampler(self.sampler, None);
        }
    }
}

/// How a layer of the world is drawn by these shaders: over what is, not blended, and without depth.
const fn draws(vertex: &'static CStr, fragment: &'static CStr) -> Draws<'static> {
    let constants = size_of::<Told>();
    let bindings = &[Vertex::BINDING];
    Draws { shaders: SHADERS, vertex, fragment, constants, sets: &[], bindings, closed: false, blended: false }
}

/// What of the world is drawn alike.
struct Layer {
    pipeline: Pipeline,
    meshes: Vec<Mesh>,
}

impl Thing<'_> {
    /// Its corners in the world, and the triangles between them. With so many things, corners and
    /// triangles `left`, what it takes of these is gone. It is at rest, and in low detail where it
    /// looks small, or there is no room for more. What there is no room for is refused before any of
    /// its corners is placed.
    fn placed(&self, left: &mut [usize; 3]) -> Result<(Vec<Corner>, Vec<u16>)> {
        self.model.check(self.groups)?;
        let Pose { at, turn, scale } = self.pose;
        if !at.iter().all(|c| c.is_finite()) || !turn.iter().map(|c| c * c).sum::<f32>().is_normal() {
            return Err("it is nowhere, or faces nowhere".into());
        }
        if !scale.iter().all(|scale| limits::SCALE.contains(scale)) {
            return Err("it is too small or too large".into());
        }
        let takes = [Detail::High, Detail::Low].map(|detail| {
            self.groups_in(detail).fold([1, 0, 0], |[things, corners, triangles], (_, group)| {
                [things, corners + group.corners.len(), triangles + group.triangles.len()]
            })
        });
        if takes.iter().all(|[.., triangles]| *triangles == 0) {
            return Err("nothing of it is to be seen".into());
        }
        let fits = |takes: [usize; 3]| takes[2] > 0 && takes.iter().zip(&*left).all(|(takes, left)| takes <= left);
        let (corners, triangles) = match takes.map(fits) {
            [false, false] => return Err("there is no room for it".into()),
            [true, false] => self.in_detail(Detail::High)?,
            [false, true] => self.in_detail(Detail::Low)?,
            [true, true] => {
                let low = self.in_detail(Detail::Low)?;
                if looks(&low.0) < SMALL { low } else { self.in_detail(Detail::High)? }
            }
        };
        for (left, takes) in left.iter_mut().zip([1, corners.len(), triangles.len() / 3]) {
            *left -= takes;
        }
        Ok((corners, triangles))
    }

    /// The groups that it has in this detail, and how its model places each.
    fn groups_in(&self, detail: Detail) -> impl Iterator<Item = (&Placed, &Group)> {
        let groups = self.model.groups.iter().zip(self.groups.iter().copied());
        groups.filter(move |(placed, _)| placed.detail == detail)
    }

    /// The corners and triangles that it has in this detail. It ends at the first corner past the sky.
    fn in_detail(&self, detail: Detail) -> Result<(Vec<Corner>, Vec<u16>)> {
        let within = |at: [f32; 3]| at.iter().map(|c| c * c).sum::<f32>() < SKY * SKY;
        let (mut corners, mut triangles) = (Vec::new(), Vec::new());
        for (placed, group) in self.groups_in(detail) {
            let first = corners.len() as u16;
            triangles.extend(group.triangles.iter().flatten().map(|corner| first + corner));
            let ball = match placed.material {
                Material::Satin => 0,
                Material::Metal => 1,
                Material::Glows | Material::Screen(_) => 2,
            };
            // In its own part's pose, those of the parts it moves with, and the thing's.
            let part = |n: u8| self.model.parts.get(usize::from(n));
            let parts = iter::successors(part(placed.part), |of| of.parent.and_then(part));
            let place = Place::of(parts.map(|part| &part.rest).chain([&self.pose]));
            for corner in &group.corners {
                let [r, g, b] = match placed.material {
                    Material::Satin | Material::Metal => {
                        corner.color.map(|c| (u16::from(c) * (128 + u16::from(corner.open) / 2) / 255) as u8)
                    }
                    Material::Glows => corner.color,
                    Material::Screen(_) => DARK,
                };
                let at = place.at(corner.at);
                if !within(at) {
                    return Err("it reaches past the sky".into());
                }
                corners.push(Corner { at, normal: place.faces(corner.normal), color: [r, g, b, ball] });
            }
        }
        Ok((corners, triangles))
    }
}

/// Poses, each in the next, as one: where they have the origin, the axes from there, and which way
/// they have what faces along each.
struct Place {
    origin: [f32; 3],
    axes: [[f32; 3]; 3],
    facing: [[f32; 3]; 3],
}

impl Place {
    fn of<'a>(poses: impl Iterator<Item = &'a Pose>) -> Place {
        let axes = Quat::IDENTITY.columns();
        poses.fold(Place { origin: [0.0; 3], axes, facing: axes }, |Place { origin, axes, facing }, pose| {
            let Pose { at, turn: [x, y, z, w], scale } = *pose;
            let turn = Quat { w, x, y, z }.normalized();
            let turned = |v: [f32; 3]| turn.rotate([0, 1, 2].map(|n| scale[n] * v[n]));
            let origin = turned(origin);
            Place {
                origin: [0, 1, 2].map(|n| at[n] + origin[n]),
                axes: axes.map(turned),
                facing: facing.map(|v| turn.rotate([0, 1, 2].map(|n| v[n] / scale[n]))),
            }
        })
    }

    fn at(&self, at: [f32; 3]) -> [f32; 3] {
        let from = along(&self.axes, at);
        [0, 1, 2].map(|n| self.origin[n] + from[n])
    }

    fn faces(&self, normal: [f32; 3]) -> [f32; 3] {
        let faces = along(&self.facing, normal);
        let length = faces.iter().map(|c| c * c).sum::<f32>().sqrt();
        faces.map(|c| c / length)
    }
}

/// So far along each of these axes.
fn along(axes: &[[f32; 3]; 3], [x, y, z]: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|n| x * axes[0][n] + y * axes[1][n] + z * axes[2][n])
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

/// How the world is at `time`, seen by `eye`.
fn told(eye: &Eye, time: Duration) -> Told {
    let through = |period: Duration| time.div_duration_f64(period).fract() as f32;
    let sway = SWAYS.map(|period| SWAY * (TAU * through(period)).sin());
    Told { clip: eye.world_behind, eye: eye.at, drift: through(DRIFTS), horizon: HORIZON, _pad: 0.0, sway }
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
    use models::Part;

    use super::*;
    use crate::scene::{CUBE, Point};

    /// How many of the leaves' pictures there are to a metre of the floor, and of the clouds' to
    /// a turn round the sky, as `world.wgsl` has them.
    const LEAVES: f32 = 0.17;
    const CLOUDS: f32 = 3.0;

    /// The colour of a `cube`.
    pub const RED: [u8; 3] = [200, 30, 30];

    /// A red cube, 1 m wide, on a part that is 1 m above the model's own.
    pub fn cube(material: Material, detail: Detail) -> (Model, Group) {
        let (points, triangles) = &*CUBE;
        let corner = |&Point { at, normal }| models::Corner { at, normal, color: RED, open: 255 };
        let triangles = triangles.chunks_exact(3).map(|corners| [corners[0], corners[1], corners[2]]).collect();
        let group = Group { corners: points.iter().map(corner).collect(), triangles };
        let part = |parent, up| Part { parent, rest: Pose { at: [0.0, up, 0.0], ..Pose::IDENTITY }, role: None };
        let parts = vec![part(None, 0.0), part(Some(0), 1.0)];
        let groups = vec![Placed { group: [0; 32], part: 1, material, detail }];
        (Model { parts, groups, screens: vec![], clips: vec![] }, group)
    }

    /// A thing that has both details is drawn in high while it looks large, by its size as by its
    /// distance, and in low from further on, or where there is no room for the high; one with a single
    /// detail is drawn in that.
    #[test]
    fn a_thing_that_looks_small_is_in_low_detail() {
        let (high, group) = cube(Material::Satin, Detail::High);
        let mut both = high.clone();
        both.groups.push(Placed { detail: Detail::Low, ..both.groups[0] });
        // The low one of a single triangle, so that it is told apart.
        let low = Group { corners: group.corners.clone(), triangles: group.triangles[..1].to_vec() };
        let triangles = |model: &Model, groups: &[&Group], away: f32, size: f32, room: usize| {
            let pose = Pose { at: [0.0, -size, -away], scale: [size; 3], ..Pose::IDENTITY };
            Thing { model, groups, pose }.placed(&mut [1, 100, room]).unwrap().1.len() / 3
        };
        assert_eq!([5.0, 7.0].map(|away| triangles(&both, &[&group, &low], away, 1.0, 12)), [12, 1]);
        assert_eq!([5.0, 7.0].map(|away| triangles(&both, &[&group, &low], 2.0 * away, 2.0, 12)), [12, 1]);
        assert_eq!(triangles(&both, &[&group, &low], 5.0, 1.0, 11), 1);
        assert_eq!(triangles(&high, &[&group], 7.0, 1.0, 12), 12);
    }

    /// A thing is where its pose has it, its parts where they rest, and faces as it is turned. It
    /// takes itself, its corners and its triangles of what is left, and one that there is no room for, that
    /// has no size, that reaches past the sky, or of which nothing is to be seen, is refused and takes none.
    #[test]
    fn a_thing_is_placed_or_refused() {
        let (model, group) = cube(Material::Metal, Detail::Low);
        // A quarter turn to the left, and twice as large.
        let turn = [0.0, 0.5f32.sqrt(), 0.0, 0.5f32.sqrt()];
        let pose = Pose { at: [3.0, 0.0, -5.0], turn, scale: [2.0; 3] };
        let thing = Thing { model: &model, groups: &[&group], pose };
        let mut left = [3, 60, 30];
        let (corners, triangles) = thing.placed(&mut left).unwrap();
        assert_eq!((corners.len(), triangles.len(), left), (24, 36, [2, 36, 18]));
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        for (corner, from) in corners.iter().zip(&group.corners) {
            let ([x, y, z], [i, j, k]) = (from.at, from.normal);
            assert!(near(corner.at, [3.0 + 2.0 * z, 2.0 + 2.0 * y, -5.0 - 2.0 * x]), "{:?}", corner.at);
            assert!(
                near(corner.normal, [k, j, -i]) && corner.color[..3] == RED && corner.color[3] == 1,
                "{:?}",
                corner.normal
            );
        }
        let refused = |thing: &Thing, mut left| {
            let before = left;
            assert!(thing.placed(&mut left).is_err());
            assert_eq!(left, before);
        };
        for left in [[0, 36, 18], [2, 23, 18], [2, 36, 11]] {
            refused(&thing, left);
        }
        refused(&Thing { pose: Pose { at: [0.0, 0.0, -SKY], ..pose }, ..thing }, left);
        refused(&Thing { pose: Pose { scale: [2.0, 0.0, 2.0], ..pose }, ..thing }, left);
        refused(&Thing { pose: Pose { turn: [0.0; 4], ..pose }, ..thing }, left);
        refused(&Thing { pose: Pose { at: [0.0, f32::NAN, 0.0], ..pose }, ..thing }, left);
        refused(&Thing { groups: &[], ..thing }, left);
        let nothing = Model { groups: vec![], ..model.clone() };
        refused(&Thing { model: &nothing, groups: &[], pose }, left);
    }

    /// However unevenly poses scale what is in them, a surface faces straight away from itself.
    #[test]
    fn a_surface_faces_away_from_itself() {
        let poses = [([0.1, 0.4, -0.2, 0.9], [3.0, 0.5, 1.0]), ([0.6, 0.0, 0.3, 0.7], [0.2, 1.0, 5.0])]
            .map(|(turn, scale)| Pose { at: [1.0, 2.0, 3.0], turn, scale });
        let place = Place::of(poses.iter());
        let facing = place.faces([0.6, 0.0, 0.8]);
        let product = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        for on_it in [[0.8, 0.0, -0.6], [0.0, 1.0, 0.0]] {
            assert!(product(along(&place.axes, on_it), facing).abs() < 1e-5);
        }
        assert!(
            (product(facing, facing) - 1.0).abs() < 1e-5 && product(along(&place.axes, [0.6, 0.0, 0.8]), facing) > 0.0
        );
    }

    /// The shade under a thing on the floor is as dark as any, and there is none under a high one.
    #[test]
    fn the_shade_is_under_its_thing() {
        let (model, group) = cube(Material::Satin, Detail::High);
        let shade = |up| {
            let thing =
                Thing { model: &model, groups: &[&group], pose: Pose { at: [2.0, up, -6.0], ..Pose::IDENTITY } };
            Shade::under(&thing.placed(&mut MOST.clone()).unwrap().0)
        };
        // Its underside is half a metre above the model's origin.
        let on_floor = shade(FLOOR - 0.5);
        let middle = [0, 1, 2].map(|n| on_floor.iter().map(|corner| corner.at[n]).sum::<f32>() / 4.0);
        assert!((middle[0] - 2.0).abs() < 1e-5 && middle[1] == FLOOR && (middle[2] + 6.0).abs() < 1e-5);
        assert!(on_floor.iter().all(|corner| (corner.dark - SHADE).abs() < 1e-5));
        assert!(shade(FLOOR + 2.0).iter().all(|corner| corner.dark == 0.0));
    }

    /// A shade covers more of a view the nearer it is, and never more than all of it.
    #[test]
    fn a_shade_covers_a_part_of_the_view() {
        // That of a thing so wide, so far away.
        let shade = |wide: f32, away: f32| {
            let at =
                |x: f32, z: f32| Corner { at: [x * wide, FLOOR, z * wide - away], normal: [0.0; 3], color: [0; 4] };
            Shade::under(&[at(-0.5, -0.5), at(0.5, 0.5)])
        };
        let covers = |wide, away| Shade::covers(&shade(wide, away));
        // A small one: its size, as slanted and as far away as it is.
        let small = 0.12f32.powi(2) * -FLOOR / (9.0 + FLOOR * FLOOR).powf(1.5) / VIEW;
        assert!((covers(0.1, 3.0) / small - 1.0).abs() < 0.01);
        assert!(covers(0.5, 2.0) > 2.0 * covers(0.5, 3.0));
        assert!(covers(8.0, 0.0) == 1.0 && covers(100.0, 20.0) == 1.0);
    }

    /// The shades of a world cover so much at the most: one of the whole view is there in full, one that
    /// passes it goes, as do all after it, and none goes at once.
    #[test]
    fn the_shades_are_bounded() {
        let shade = |wide: f32, away: f32| {
            [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].map(|out: [f32; 2]| Shade {
                at: [wide * out[0], FLOOR, wide * out[1] - away],
                out,
                dark: SHADE,
            })
        };
        let dark = |left: &mut f32, wide| Shade::fitted(shade(wide, 2.0), left).map_or(0.0, |shade| shade[0].dark);
        // As that of an agent some 1.2 m away, which has the whole view and all of its shade.
        let near = shade(0.8, 1.2);
        assert!(Shade::covers(&near) == 1.0 && Shade::fitted(near, &mut { SHADED }).unwrap()[0].dark == SHADE);
        let mut left = SHADED;
        assert_eq!([8.0, 8.0, 0.1].map(|wide| dark(&mut left, wide)), [SHADE, 0.0, 0.0]);
        let covers = Shade::covers(&shade(0.2, 2.0));
        let [whole, half, hardly] = [0.0, 0.5, 0.99].map(|past| dark(&mut (covers - past * FADES), 0.2) / SHADE);
        assert!(whole > 0.999 && (half - 0.5).abs() < 1e-3 && hardly > 0.0 && hardly < 0.02);
    }

    /// What moves goes on as smoothly after a month as at first, and by as little: less than
    /// 5 mm of the floor and a fiftieth of a degree of the sky from a window's picture to its next.
    #[test]
    fn it_moves_slowly_and_smoothly() {
        let [world, world_behind, on_head] = Default::default();
        let eye = Eye { x: 0, width: 1, at: [0.0; 3], world, world_behind, on_head };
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
