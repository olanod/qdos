//! The world behind the panels: a floor of hexagons under a sky, drawn by `world.wgsl` first of
//! all, and without depth, so that nothing of an app's is ever behind it. The shade of leaves
//! sways on the floor, and clouds drift.

use std::{
    f32::consts::{FRAC_PI_2, TAU},
    ffi::CStr,
    mem,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

use ash::vk;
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

/// A corner of the floor, or of the sky from the eye, and where in its first picture.
#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    at: [f32; 3],
    uv: [f32; 2],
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
            let world = unsafe { World::new(device, &memory, render_pass, Textures::compute()) };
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

/// The world: its sky, then its floor, and what of their pictures is left to copy to the GPU. Dropped,
/// it is destroyed: once no frame uses it (`Used`).
pub struct World {
    device: Arc<ash::Device>,
    parts: Vec<Part>,
    /// Of the pictures of each part.
    layout: vk::DescriptorSetLayout,
    sampler: vk::Sampler,
    left: Mutex<Vec<Staging>>,
}

impl World {
    /// The world with these pictures, of which nothing is copied yet.
    ///
    /// # Safety
    /// `device` is valid, `memory` its GPU's, and `render_pass` its.
    unsafe fn new(
        device: Arc<ash::Device>,
        memory: &vk::PhysicalDeviceMemoryProperties,
        render_pass: vk::RenderPass,
        Textures { tiles, leaves, sky, clouds }: Textures,
    ) -> Result<World> {
        // SAFETY: as the caller ensures.
        unsafe {
            let (layout, sampler) = set_layout(&device, 2, &linear(vk::SamplerAddressMode::REPEAT))?;
            // Before what may fail, so that all of it goes with it.
            let mut world = World { device, parts: Vec::new(), layout, sampler, left: Mutex::default() };
            world.add(memory, render_pass, [c"vs_sky", c"fs_sky"], [sky, clouds], dome())?;
            world.add(memory, render_pass, [c"vs_floor", c"fs_floor"], [tiles, leaves], floor())?;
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
        for Part { pipeline, pictures, mesh } in &self.parts {
            // SAFETY: as the caller ensures; what it is told is floats only.
            unsafe {
                device.cmd_bind_pipeline(commands, graphics, pipeline.handle);
                device.cmd_bind_descriptor_sets(commands, graphics, pipeline.layout, 0, &[pictures.set], &[]);
                device.cmd_push_constants(commands, pipeline.layout, STAGES, 0, bytes(&told));
                mesh.bind(commands);
                device.cmd_draw_indexed(commands, mesh.indices, 1, 0, 0, 0);
            }
        }
    }

    /// Adds the part that those vertex and fragment shaders draw, of two pictures and a mesh.
    ///
    /// # Safety
    /// As `new` says.
    unsafe fn add(
        &mut self,
        memory: &vk::PhysicalDeviceMemoryProperties,
        render_pass: vk::RenderPass,
        [vertex, fragment]: [&CStr; 2],
        pictures: [Texture; 2],
        (corners, triangles): (Vec<Vertex>, Vec<u16>),
    ) -> Result<()> {
        let device = &self.device;
        let bindings = [Binding {
            stride: size_of::<Vertex>(),
            rate: vk::VertexInputRate::VERTEX,
            attributes: &[
                (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Vertex, at)),
                (vk::Format::R32G32_SFLOAT, mem::offset_of!(Vertex, uv)),
            ],
        }];
        let mut textures = Vec::new();
        // SAFETY: as the caller ensures; no padding in a `Vertex`, which is of floats.
        unsafe {
            for Texture { size, levels } in pictures {
                let levels: Vec<_> = levels.iter().map(|level| level.as_flattened()).collect();
                let (texture, left) = staged(device, memory, vk::Format::R8G8B8A8_UNORM, size, &levels, PART)?;
                textures.push(texture);
                lock(&self.left).push(left);
            }
            let pictures = images(device, self.layout, textures)?;
            let mesh = mesh(device, memory, &corners, &triangles)?;
            let draws = Draws {
                shaders: SHADERS,
                vertex,
                fragment,
                constants: size_of::<Told>(),
                sets: &[self.layout],
                bindings: &bindings,
                closed: false,
                blended: false,
            };
            let pipeline = pipeline(device, render_pass, &draws)?;
            self.parts.push(Part { pipeline, pictures, mesh });
        }
        Ok(())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // SAFETY: they are its own, and not in use.
        unsafe {
            for Part { pipeline: Pipeline { layout, handle }, .. } in &self.parts {
                self.device.destroy_pipeline(*handle, None);
                self.device.destroy_pipeline_layout(*layout, None);
            }
            self.device.destroy_descriptor_set_layout(self.layout, None);
            self.device.destroy_sampler(self.sampler, None);
        }
    }
}

/// A part of the world, and what it is drawn with.
struct Part {
    pipeline: Pipeline,
    pictures: Images,
    mesh: Mesh,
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
mod tests {
    use super::*;

    /// How many of the leaves' pictures there are to a metre of the floor, and of the clouds' to
    /// a turn round the sky, as `world.wgsl` has them.
    const LEAVES: f32 = 0.17;
    const CLOUDS: f32 = 3.0;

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
