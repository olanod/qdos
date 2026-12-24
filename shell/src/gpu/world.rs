//! The world behind the panels: a floor of hexagons under a sky, drawn by `world.wgsl` first of
//! all, and without depth, so that nothing of an app's is ever behind it. The shade of leaves
//! sways on the floor, and clouds drift.

use std::{
    f32::consts::{FRAC_PI_2, TAU},
    ffi::CStr,
    mem,
    thread::{self, JoinHandle},
    time::Duration,
};

use ash::vk;
use scenery::{HIGHEST, HORIZON, LOWEST, TILES, Texture, Textures};
use spatial::Matrix;

use super::{
    Binding, Draws, Gpu, Mesh, Pipeline, STAGES, bytes, descriptor_set, linear, mesh, pipeline, set_layout, upload,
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
            match textures.and_then(|textures| World::new(gpu, &textures)) {
                Ok(world) => self.world = Some(world),
                Err(e) => eprintln!("no world behind the panels: {e}"),
            }
        }
        self.world.as_ref()
    }
}

/// The world, ready to draw: its sky, then its floor.
pub struct World([Part; 2]);

impl World {
    /// The world with these pictures, uploaded.
    pub fn new(gpu: &Gpu, Textures { tiles, leaves, sky, clouds }: &Textures) -> Result<World> {
        let sky = Part::new(gpu, [c"vs_sky", c"fs_sky"], [sky, clouds], dome())?;
        Ok(World([sky, Part::new(gpu, [c"vs_floor", c"fs_floor"], [tiles, leaves], floor())?]))
    }

    /// Records it at `time` for `eye`, whose part of the screen is set.
    ///
    /// # Safety
    /// `commands` are of `gpu`, whose world this is, being recorded in its render pass.
    pub unsafe fn record(&self, gpu: &Gpu, commands: vk::CommandBuffer, eye: &Eye, time: Duration) {
        let (device, graphics) = (&gpu.device, vk::PipelineBindPoint::GRAPHICS);
        let told = told(eye, time);
        for Part { pipeline, pictures, mesh } in &self.0 {
            // SAFETY: as the caller ensures; what it is told is floats only.
            unsafe {
                device.cmd_bind_pipeline(commands, graphics, pipeline.handle);
                device.cmd_bind_descriptor_sets(commands, graphics, pipeline.layout, 0, &[*pictures], &[]);
                device.cmd_push_constants(commands, pipeline.layout, STAGES, 0, bytes(&told));
                mesh.bind(device, commands);
                device.cmd_draw_indexed(commands, mesh.indices, 1, 0, 0, 0);
            }
        }
    }
}

/// A part of the world, and what it is drawn with.
struct Part {
    pipeline: Pipeline,
    pictures: vk::DescriptorSet,
    mesh: Mesh,
}

impl Part {
    /// The part that those vertex and fragment shaders draw, of two pictures and a mesh.
    fn new(
        gpu: &Gpu,
        [vertex, fragment]: [&CStr; 2],
        pictures: [&Texture; 2],
        (corners, triangles): (Vec<Vertex>, Vec<u16>),
    ) -> Result<Part> {
        let bindings = [Binding {
            stride: size_of::<Vertex>(),
            rate: vk::VertexInputRate::VERTEX,
            attributes: &[
                (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Vertex, at)),
                (vk::Format::R32G32_SFLOAT, mem::offset_of!(Vertex, uv)),
            ],
        }];
        // SAFETY: valid handles and structures, as in `Gpu::open`.
        unsafe {
            let uploaded = |Texture { size, levels }: &Texture| {
                let levels: Vec<_> = levels.iter().map(|level| level.as_flattened()).collect();
                upload(&gpu.device, &gpu.memory, gpu.queue, gpu.commands, vk::Format::R8G8B8A8_UNORM, *size, &levels)
            };
            let views = [uploaded(pictures[0])?, uploaded(pictures[1])?];
            let layout = set_layout(&gpu.device, 2, &linear(vk::SamplerAddressMode::REPEAT))?;
            let (_, pictures) = descriptor_set(&gpu.device, layout, &views)?;
            let draws = Draws {
                shaders: SHADERS,
                vertex,
                fragment,
                constants: size_of::<Told>(),
                sets: &[layout],
                bindings: &bindings,
                closed: false,
                blended: false,
            };
            let pipeline = pipeline(&gpu.device, gpu.render_pass, &draws)?;
            Ok(Part { pipeline, pictures, mesh: mesh(&gpu.device, &gpu.memory, &corners, &triangles)? })
        }
    }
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
